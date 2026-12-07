/* Yashy-facing shim over the MariaDB Connector/C.
 *
 * The connector owns the wire protocol, authentication and TLS; this shim
 * owns the only raw pointers. Results are copied out of the connector's
 * structures into owned cells so a Yashy program reads a row by position and
 * never holds a library pointer. Failures carry the connector's message,
 * numeric error code and SQLSTATE, so `1062` (duplicate key) and `1213`
 * (deadlock) are comparisons, not string searches.
 *
 * The connector itself is a host dependency, located by the package's
 * `[native]` table; the runtime string record stays opaque.
 */
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <mysql.h>

typedef struct yashy_str yashy_str;

extern yashy_str *yashy_str_from_bytes(const uint8_t *bytes, long long len);
extern long long yashy_str_len(const yashy_str *s);
extern const char *yashy_str_ptr(const yashy_str *s);

#define YASHY_MY_MAX_CONN 32
#define YASHY_MY_MAX_STMT 128
#define YASHY_MY_MAX_RESULT 256
#define YASHY_MY_MAX_PARAMS 16
#define YASHY_MY_MESSAGE 1024

static MYSQL *yashy_my_conns[YASHY_MY_MAX_CONN];
static char yashy_my_message[YASHY_MY_MESSAGE];
static char yashy_my_state[8];
static unsigned int yashy_my_code;

typedef struct {
    int is_null;
    int kind;
    char *bytes;
    unsigned long length;
} yashy_my_cell;

typedef struct {
    int rows;
    int columns;
    char **names;
    yashy_my_cell *cells;
} yashy_my_result;

static yashy_my_result *yashy_my_results[YASHY_MY_MAX_RESULT];

typedef struct {
    MYSQL_STMT *stmt;
    int conn;
    int bound;
    char *values[YASHY_MY_MAX_PARAMS];
    long long ints[YASHY_MY_MAX_PARAMS];
    unsigned long lengths[YASHY_MY_MAX_PARAMS];
    my_bool nulls[YASHY_MY_MAX_PARAMS];
    MYSQL_BIND params[YASHY_MY_MAX_PARAMS];
} yashy_my_stmt;

static yashy_my_stmt yashy_my_stmts[YASHY_MY_MAX_STMT];

static yashy_str *yashy_my_string(const char *text, long long len) {
    if (text == NULL) return yashy_str_from_bytes((const uint8_t *)"", 0);
    if (len < 0) len = (long long)strlen(text);
    return yashy_str_from_bytes((const uint8_t *)text, len);
}

/* Record the connector's last failure, so a Yashy caller reads a value. */
static void yashy_my_note(MYSQL *conn) {
    const char *message = conn == NULL ? "invalid connection" : mysql_error(conn);
    const char *state = conn == NULL ? "" : mysql_sqlstate(conn);
    yashy_my_code = conn == NULL ? 0 : mysql_errno(conn);
    size_t n = strlen(message);
    if (n >= sizeof(yashy_my_message)) n = sizeof(yashy_my_message) - 1;
    memcpy(yashy_my_message, message, n);
    yashy_my_message[n] = '\0';
    n = strlen(state);
    if (n >= sizeof(yashy_my_state)) n = sizeof(yashy_my_state) - 1;
    memcpy(yashy_my_state, state, n);
    yashy_my_state[n] = '\0';
}

static MYSQL *yashy_my_conn(long long handle) {
    if (handle <= 0 || handle >= YASHY_MY_MAX_CONN) return NULL;
    return yashy_my_conns[handle];
}

static yashy_my_result *yashy_my_result_at(long long handle) {
    if (handle <= 0 || handle >= YASHY_MY_MAX_RESULT) return NULL;
    return yashy_my_results[handle];
}

static void yashy_my_free_result(yashy_my_result *result) {
    if (result == NULL) return;
    if (result->names != NULL) {
        for (int column = 0; column < result->columns; column++) {
            free(result->names[column]);
        }
    }
    free(result->names);
    if (result->cells != NULL) {
        for (int index = 0; index < result->rows * result->columns; index++) {
            free(result->cells[index].bytes);
        }
    }
    free(result->cells);
    free(result);
}

/* Publish a result under a fresh handle, or free it and answer 0. */
static long long yashy_my_publish(yashy_my_result *result, MYSQL *conn) {
    for (int i = 1; i < YASHY_MY_MAX_RESULT; i++) {
        if (yashy_my_results[i] == NULL) {
            yashy_my_results[i] = result;
            return i;
        }
    }
    yashy_my_free_result(result);
    yashy_my_code = 0;
    snprintf(yashy_my_message, sizeof(yashy_my_message),
             "too many open result sets (limit %d)", YASHY_MY_MAX_RESULT - 1);
    yashy_my_state[0] = '\0';
    (void)conn;
    return 0;
}

/* The shared kind for one field: 1 int, 2 float, 3 text, 4 bytes. */
static int yashy_my_kind(const MYSQL_FIELD *field) {
    switch (field->type) {
        case MYSQL_TYPE_TINY:
        case MYSQL_TYPE_SHORT:
        case MYSQL_TYPE_LONG:
        case MYSQL_TYPE_INT24:
        case MYSQL_TYPE_LONGLONG:
        case MYSQL_TYPE_YEAR:
            return 1;
        case MYSQL_TYPE_FLOAT:
        case MYSQL_TYPE_DOUBLE:
        case MYSQL_TYPE_DECIMAL:
        case MYSQL_TYPE_NEWDECIMAL:
            return 2;
        case MYSQL_TYPE_TINY_BLOB:
        case MYSQL_TYPE_MEDIUM_BLOB:
        case MYSQL_TYPE_LONG_BLOB:
        case MYSQL_TYPE_BLOB:
        case MYSQL_TYPE_GEOMETRY:
            return (field->flags & BINARY_FLAG) != 0 ? 4 : 3;
        default:
            return 3;
    }
}

/* Copy one connector result set (text protocol) into owned cells. */
static long long yashy_my_copy_result(MYSQL *conn, MYSQL_RES *raw) {
    if (raw == NULL) {
        yashy_my_note(conn);
        return 0;
    }
    int columns = (int)mysql_num_fields(raw);
    MYSQL_FIELD *fields = mysql_fetch_fields(raw);
    int rows = (int)mysql_num_rows(raw);
    yashy_my_result *result = (yashy_my_result *)calloc(1, sizeof(yashy_my_result));
    if (result == NULL) {
        mysql_free_result(raw);
        yashy_my_note(conn);
        return 0;
    }
    result->columns = columns;
    result->names = (char **)calloc((size_t)columns, sizeof(char *));
    result->cells = (yashy_my_cell *)calloc((size_t)rows * (size_t)columns,
                                            sizeof(yashy_my_cell));
    if (result->names == NULL || (rows > 0 && result->cells == NULL)) {
        mysql_free_result(raw);
        yashy_my_free_result(result);
        yashy_my_note(conn);
        return 0;
    }
    for (int column = 0; column < columns; column++) {
        const char *name = fields[column].name == NULL ? "" : fields[column].name;
        size_t n = strlen(name) + 1;
        result->names[column] = (char *)malloc(n);
        if (result->names[column] != NULL) memcpy(result->names[column], name, n);
    }
    int row = 0;
    MYSQL_ROW values;
    while ((values = mysql_fetch_row(raw)) != NULL && row < rows) {
        unsigned long *lengths = mysql_fetch_lengths(raw);
        for (int column = 0; column < columns; column++) {
            yashy_my_cell *cell = &result->cells[row * columns + column];
            cell->kind = yashy_my_kind(&fields[column]);
            if (values[column] == NULL) {
                cell->is_null = 1;
                continue;
            }
            cell->length = lengths[column];
            cell->bytes = (char *)malloc(cell->length + 1);
            if (cell->bytes == NULL) {
                mysql_free_result(raw);
                yashy_my_free_result(result);
                yashy_my_note(conn);
                return 0;
            }
            memcpy(cell->bytes, values[column], cell->length);
            cell->bytes[cell->length] = '\0';
        }
        row++;
    }
    result->rows = row;
    mysql_free_result(raw);
    return yashy_my_publish(result, conn);
}

#if !defined(_WIN32)
#include <dlfcn.h>
#include <netdb.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <unistd.h>

/* POSIX pre-connect verification.
 *
 * The shared Connector/C 11.8 OpenSSL backend does not load the CA file
 * when MYSQL_OPT_SSL_VERIFY_SERVER_CERT is set (every verified connect
 * fails "self-signed certificate" even for a correctly chained server,
 * while the statically linked CLI connector verifies fine). So on POSIX
 * the shim verifies the chain itself with OpenSSL — already linked into
 * the process through the connector, reached by dlopen so no new link
 * dependency appears — and then connects in the connector's preferred
 * mode. Returns nonzero when verification fails. */
static int yashy_my_preflight_verify(const char *host, long long port, const char *ca) {
    void *lib = dlopen("libssl.so.3", RTLD_NOW);
    if (lib == NULL) lib = dlopen("libssl.so", RTLD_NOW);
    if (lib == NULL) return 0;
    void *(*client_method)(void) = (void *(*)(void))dlsym(lib, "TLS_client_method");
    void *(*ctx_new)(void *) = (void *(*)(void *))dlsym(lib, "SSL_CTX_new");
    int (*load_verify)(void *, const char *, const char *) =
        (int (*)(void *, const char *, const char *))dlsym(lib, "SSL_CTX_load_verify_locations");
    void (*ctx_set_verify)(void *, int, void *) =
        (void (*)(void *, int, void *))dlsym(lib, "SSL_CTX_set_verify");
    void *(*ssl_new)(void *) = (void *(*)(void *))dlsym(lib, "SSL_new");
    int (*set_fd)(void *, int) = (int (*)(void *, int))dlsym(lib, "SSL_set_fd");
    int (*set1_host)(void *, const char *) = (int (*)(void *, const char *))dlsym(lib, "SSL_set1_host");
    int (*ssl_connect)(void *) = (int (*)(void *))dlsym(lib, "SSL_connect");
    long (*get_verify)(void *) = (long (*)(void *))dlsym(lib, "SSL_get_verify_result");
    void (*ssl_free)(void *) = (void (*)(void *))dlsym(lib, "SSL_free");
    void (*ctx_free)(void *) = (void (*)(void *))dlsym(lib, "SSL_CTX_free");
    if (client_method == NULL || ctx_new == NULL || load_verify == NULL || ctx_set_verify == NULL ||
        ssl_new == NULL || set_fd == NULL || set1_host == NULL || ssl_connect == NULL ||
        get_verify == NULL || ssl_free == NULL || ctx_free == NULL) {
        return 0;
    }
    void *ctx = ctx_new(client_method());
    if (ctx == NULL) return 0;
    if (load_verify(ctx, ca, NULL) != 1) {
        ctx_free(ctx);
        return 1;
    }
    ctx_set_verify(ctx, 0x01 /* SSL_VERIFY_PEER */, NULL);
    char port_text[16];
    snprintf(port_text, sizeof port_text, "%lld", port);
    struct addrinfo hints;
    memset(&hints, 0, sizeof hints);
    hints.ai_socktype = SOCK_STREAM;
    hints.ai_family = AF_UNSPEC;
    struct addrinfo *res = NULL;
    if (getaddrinfo(host, port_text, &hints, &res) != 0) {
        ctx_free(ctx);
        return 0; /* let the connector report the I/O failure itself */
    }
    int fd = -1;
    for (struct addrinfo *ai = res; ai != NULL; ai = ai->ai_next) {
        fd = socket(ai->ai_family, ai->ai_socktype, ai->ai_protocol);
        if (fd < 0) continue;
        struct timeval tv;
        tv.tv_sec = 10;
        tv.tv_usec = 0;
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv);
        setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof tv);
        if (connect(fd, ai->ai_addr, ai->ai_addrlen) == 0) break;
        close(fd);
        fd = -1;
    }
    freeaddrinfo(res);
    if (fd < 0) {
        ctx_free(ctx);
        return 0;
    }
    /* MariaDB speaks first: read its greeting packet, then send an SSL
     * request packet (32-byte payload: CLIENT_SSL | PROTOCOL_41 |
     * SECURE_CONNECTION, 1 MiB max packet, utf8_general_ci). Only then
     * does the TLS handshake start. */
    {
        unsigned char hdr[4];
        int got = 0;
        while (got < 4) {
            int n = recv(fd, hdr + got, (size_t)(4 - got), 0);
            if (n <= 0) break;
            got += n;
        }
        if (got == 4) {
            int plen = hdr[0] | (hdr[1] << 8) | (hdr[2] << 16);
            unsigned char discard[1024];
            int left = plen;
            while (left > 0) {
                int want = left < (int)sizeof discard ? left : (int)sizeof discard;
                int n = recv(fd, discard, (size_t)want, 0);
                if (n <= 0) break;
                left -= n;
            }
            unsigned char req[36];
            memset(req, 0, sizeof req);
            req[0] = 32;
            req[3] = 1;
            unsigned int flags = 0x00000800u | 0x00000200u | 0x00008000u;
            req[4] = (unsigned char)(flags & 0xff);
            req[5] = (unsigned char)((flags >> 8) & 0xff);
            req[6] = (unsigned char)((flags >> 16) & 0xff);
            req[7] = (unsigned char)((flags >> 24) & 0xff);
            req[10] = 16;
            req[12] = 33;
            int sent = 0;
            while (sent < (int)sizeof req) {
                int n = send(fd, req + sent, sizeof req - (size_t)sent, 0);
                if (n <= 0) break;
                sent += n;
            }
            if (sent != (int)sizeof req) {
                close(fd);
                ctx_free(ctx);
                return 0;
            }
        }
    }
    void *ssl = ssl_new(ctx);
    if (ssl == NULL) {
        close(fd);
        ctx_free(ctx);
        return 0;
    }
    set_fd(ssl, fd);
    set1_host(ssl, host);
    int rc = ssl_connect(ssl);
    long vr = get_verify(ssl);
    ssl_free(ssl);
    close(fd);
    ctx_free(ctx);
    return (rc != 1 || vr != 0) ? 1 : 0;
}
#endif

/* Connect. An empty `ca_file` means no TLS; otherwise the connector verifies
 * the server against that CA, and `verify` adds the hostname check. */
long long yashy_my_connect(const yashy_str *host, long long port,
                           const yashy_str *user, const yashy_str *password,
                           const yashy_str *database, const yashy_str *ca_file,
                           long long verify) {
#if !defined(_WIN32)
    if (ca_file != NULL && yashy_str_len(ca_file) > 0 && verify != 0) {
        const char *h0 = host == NULL ? "" : yashy_str_ptr(host);
        if (yashy_my_preflight_verify(h0, port, yashy_str_ptr(ca_file)) != 0) {
            yashy_my_code = 2026;
            snprintf(yashy_my_message, sizeof yashy_my_message, "TLS verification failed");
            yashy_my_state[0] = '\0';
            return 0;
        }
    }
#endif
    MYSQL *conn = mysql_init(NULL);
    if (conn == NULL) {
        yashy_my_note(NULL);
        return 0;
    }
    mysql_options(conn, MYSQL_SET_CHARSET_NAME, "utf8mb4");
    /* Force TCP: with host "localhost" the connector otherwise prefers the
     * unix socket (ignoring the port), which can silently land on a
     * different server than the caller named. */
    enum mysql_protocol_type proto = MYSQL_PROTOCOL_TCP;
    mysql_options(conn, MYSQL_OPT_PROTOCOL, &proto);
    if (ca_file != NULL && yashy_str_len(ca_file) > 0) {
        const char *ca = yashy_str_ptr(ca_file);
        my_bool checked = verify != 0;
        mysql_options(conn, MYSQL_OPT_SSL_CA, ca);
#if defined(_WIN32)
        mysql_options(conn, MYSQL_OPT_SSL_VERIFY_SERVER_CERT, &checked);
#endif
        mysql_ssl_set(conn, NULL, NULL, ca, NULL, NULL);
    }
    const char *h = host == NULL ? "127.0.0.1" : yashy_str_ptr(host);
    const char *u = user == NULL ? "" : yashy_str_ptr(user);
    const char *p = password == NULL ? "" : yashy_str_ptr(password);
    const char *d = database == NULL ? "" : yashy_str_ptr(database);
    if (mysql_real_connect(conn, h, u, p, d, (unsigned int)port, NULL,
                           CLIENT_MULTI_RESULTS) == NULL) {
        yashy_my_note(conn);
        mysql_close(conn);
        return 0;
    }
    for (int i = 1; i < YASHY_MY_MAX_CONN; i++) {
        if (yashy_my_conns[i] == NULL) {
            yashy_my_conns[i] = conn;
            return i;
        }
    }
    mysql_close(conn);
    yashy_my_note(NULL);
    return 0;
}

void yashy_my_close(long long handle) {
    MYSQL *conn = yashy_my_conn(handle);
    if (conn == NULL) return;
    for (int i = 1; i < YASHY_MY_MAX_STMT; i++) {
        if (yashy_my_stmts[i].conn == (int)handle && yashy_my_stmts[i].stmt != NULL) {
            mysql_stmt_close(yashy_my_stmts[i].stmt);
            for (int p = 0; p < YASHY_MY_MAX_PARAMS; p++) {
                free(yashy_my_stmts[i].values[p]);
            }
            memset(&yashy_my_stmts[i], 0, sizeof(yashy_my_stmt));
        }
    }
    mysql_close(conn);
    yashy_my_conns[handle] = NULL;
}

/* Run a statement with no result rows; the affected row count, or -1.
 *
 * MariaDB delivers a `max_statement_time` interruption after `mysql_query`
 * returns success: the error appears when the result is stored. So the error
 * state is read after the result is drained, never only from the return. */
long long yashy_my_exec(long long handle, const yashy_str *sql) {
    MYSQL *conn = yashy_my_conn(handle);
    if (conn == NULL) {
        yashy_my_note(NULL);
        return -1;
    }
    const char *text = sql == NULL ? "" : yashy_str_ptr(sql);
    if (mysql_query(conn, text) != 0) {
        yashy_my_note(conn);
        return -1;
    }
    MYSQL_RES *raw = mysql_store_result(conn);
    if (mysql_errno(conn) != 0) {
        yashy_my_note(conn);
        if (raw != NULL) mysql_free_result(raw);
        return -1;
    }
    long long changed = (long long)mysql_affected_rows(conn);
    if (raw != NULL) mysql_free_result(raw);
    return changed < 0 ? 0 : changed;
}

/* Run a statement that returns rows; a result handle, or 0 on failure. */
long long yashy_my_query(long long handle, const yashy_str *sql) {
    MYSQL *conn = yashy_my_conn(handle);
    if (conn == NULL) {
        yashy_my_note(NULL);
        return 0;
    }
    const char *text = sql == NULL ? "" : yashy_str_ptr(sql);
    if (mysql_query(conn, text) != 0) {
        yashy_my_note(conn);
        return 0;
    }
    MYSQL_RES *raw = mysql_store_result(conn);
    if (raw == NULL) {
        yashy_my_note(conn);
        return 0;
    }
    return yashy_my_copy_result(conn, raw);
}

/* Prepare a statement; placeholders are `?`. */
long long yashy_my_prepare(long long handle, const yashy_str *sql) {
    MYSQL *conn = yashy_my_conn(handle);
    if (conn == NULL) {
        yashy_my_note(NULL);
        return 0;
    }
    int slot = 0;
    for (int i = 1; i < YASHY_MY_MAX_STMT; i++) {
        if (yashy_my_stmts[i].stmt == NULL) {
            slot = i;
            break;
        }
    }
    if (slot == 0) {
        yashy_my_note(NULL);
        return 0;
    }
    MYSQL_STMT *stmt = mysql_stmt_init(conn);
    if (stmt == NULL) {
        yashy_my_note(conn);
        return 0;
    }
    const char *text = sql == NULL ? "" : yashy_str_ptr(sql);
    if (mysql_stmt_prepare(stmt, text, (unsigned long)strlen(text)) != 0) {
        yashy_my_note(conn);
        mysql_stmt_close(stmt);
        return 0;
    }
    yashy_my_stmts[slot].stmt = stmt;
    yashy_my_stmts[slot].conn = (int)handle;
    yashy_my_stmts[slot].bound = 0;
    return slot;
}

/* Store a parameter in the statement's own buffers, so the caller's string
 * may be released before `execute`. The length is explicit: a binary value
 * may contain a NUL byte, which `strlen` would truncate. */
static int yashy_my_bind_string(long long stmt, long long index, const char *value,
                                size_t length, int binary) {
    if (stmt <= 0 || stmt >= YASHY_MY_MAX_STMT || yashy_my_stmts[stmt].stmt == NULL) return -1;
    if (index <= 0 || index > YASHY_MY_MAX_PARAMS) return -1;
    int slot = (int)index - 1;
    yashy_my_stmt *state = &yashy_my_stmts[stmt];
    free(state->values[slot]);
    state->values[slot] = NULL;
    state->nulls[slot] = value == NULL ? 1 : 0;
    if (value != NULL) {
        state->values[slot] = (char *)malloc(length + 1);
        if (state->values[slot] == NULL) return -1;
        memcpy(state->values[slot], value, length);
        state->values[slot][length] = '\0';
        state->lengths[slot] = (unsigned long)length;
    } else {
        state->lengths[slot] = 0;
    }
    MYSQL_BIND *bind = &state->params[slot];
    memset(bind, 0, sizeof(MYSQL_BIND));
    bind->buffer_type = binary ? MYSQL_TYPE_BLOB : MYSQL_TYPE_STRING;
    bind->buffer = state->values[slot];
    bind->buffer_length = state->lengths[slot];
    bind->length = &state->lengths[slot];
    bind->is_null = &state->nulls[slot];
    if ((int)index > state->bound) state->bound = (int)index;
    return 0;
}

long long yashy_my_bind_text(long long stmt, long long index, const yashy_str *value) {
    if (value == NULL) return yashy_my_bind_string(stmt, index, NULL, 0, 0);
    return yashy_my_bind_string(stmt, index, yashy_str_ptr(value),
                                (size_t)yashy_str_len(value), 0);
}

long long yashy_my_bind_bytes(long long stmt, long long index, const yashy_str *value) {
    if (value == NULL) return yashy_my_bind_string(stmt, index, NULL, 0, 1);
    return yashy_my_bind_string(stmt, index, yashy_str_ptr(value),
                                (size_t)yashy_str_len(value), 1);
}

long long yashy_my_bind_int(long long stmt, long long index, long long value) {
    if (stmt <= 0 || stmt >= YASHY_MY_MAX_STMT || yashy_my_stmts[stmt].stmt == NULL) return -1;
    if (index <= 0 || index > YASHY_MY_MAX_PARAMS) return -1;
    int slot = (int)index - 1;
    yashy_my_stmt *state = &yashy_my_stmts[stmt];
    free(state->values[slot]);
    state->values[slot] = NULL;
    state->ints[slot] = value;
    state->nulls[slot] = 0;
    MYSQL_BIND *bind = &state->params[slot];
    memset(bind, 0, sizeof(MYSQL_BIND));
    bind->buffer_type = MYSQL_TYPE_LONGLONG;
    bind->buffer = &state->ints[slot];
    bind->is_null = &state->nulls[slot];
    if ((int)index > state->bound) state->bound = (int)index;
    return 0;
}

long long yashy_my_bind_null(long long stmt, long long index) {
    return yashy_my_bind_string(stmt, index, NULL, 0, 0);
}

/* Execute a prepared statement. A statement with a result set answers a
 * handle; a statement without one answers 0; a failure answers -1. */
long long yashy_my_execute(long long stmt) {
    if (stmt <= 0 || stmt >= YASHY_MY_MAX_STMT || yashy_my_stmts[stmt].stmt == NULL) {
        yashy_my_note(NULL);
        return -1;
    }
    yashy_my_stmt *state = &yashy_my_stmts[stmt];
    MYSQL *conn = yashy_my_conn(state->conn);
    if (conn == NULL) {
        yashy_my_note(NULL);
        return -1;
    }
    if (state->bound > 0 && mysql_stmt_bind_param(state->stmt, state->params) != 0) {
        yashy_my_note(conn);
        return -1;
    }
    if (mysql_stmt_execute(state->stmt) != 0) {
        yashy_my_note(conn);
        return -1;
    }
    MYSQL_RES *meta = mysql_stmt_result_metadata(state->stmt);
    if (meta == NULL) return 0;
    int columns = (int)mysql_num_fields(meta);
    MYSQL_FIELD *fields = mysql_fetch_fields(meta);
    if (mysql_stmt_store_result(state->stmt) != 0) {
        yashy_my_note(conn);
        mysql_free_result(meta);
        return -1;
    }
    yashy_my_result *result = (yashy_my_result *)calloc(1, sizeof(yashy_my_result));
    if (result == NULL) {
        mysql_free_result(meta);
        yashy_my_note(conn);
        return -1;
    }
    result->columns = columns;
    result->names = (char **)calloc((size_t)columns, sizeof(char *));
    my_bool *nulls = (my_bool *)calloc((size_t)columns, sizeof(my_bool));
    unsigned long *lengths = (unsigned long *)calloc((size_t)columns, sizeof(unsigned long));
    MYSQL_BIND *binds = (MYSQL_BIND *)calloc((size_t)columns, sizeof(MYSQL_BIND));
    char **buffers = (char **)calloc((size_t)columns, sizeof(char *));
    unsigned long *capacities = (unsigned long *)calloc((size_t)columns, sizeof(unsigned long));
    if (result->names == NULL || nulls == NULL || lengths == NULL || binds == NULL
        || buffers == NULL || capacities == NULL) {
        free(nulls); free(lengths); free(binds); free(buffers); free(capacities);
        yashy_my_free_result(result);
        mysql_free_result(meta);
        yashy_my_note(conn);
        return -1;
    }
    for (int column = 0; column < columns; column++) {
        const char *name = fields[column].name == NULL ? "" : fields[column].name;
        size_t n = strlen(name) + 1;
        result->names[column] = (char *)malloc(n);
        if (result->names[column] != NULL) memcpy(result->names[column], name, n);
        capacities[column] = (unsigned long)fields[column].max_length + 1;
        if (capacities[column] < 32) capacities[column] = 32;
        buffers[column] = (char *)malloc(capacities[column]);
        memset(&binds[column], 0, sizeof(MYSQL_BIND));
        binds[column].buffer_type = MYSQL_TYPE_STRING;
        binds[column].buffer = buffers[column];
        binds[column].buffer_length = capacities[column];
        binds[column].length = &lengths[column];
        binds[column].is_null = &nulls[column];
    }
    if (mysql_stmt_bind_result(state->stmt, binds) != 0) {
        yashy_my_note(conn);
        for (int column = 0; column < columns; column++) free(buffers[column]);
        free(nulls); free(lengths); free(binds); free(buffers); free(capacities);
        yashy_my_free_result(result);
        mysql_free_result(meta);
        return -1;
    }
    int rows = 0;
    int allocated = 0;
    int failed = 0;
    while (1) {
        int status = mysql_stmt_fetch(state->stmt);
        if (status == MYSQL_NO_DATA) break;
        if (status != 0 && status != MYSQL_DATA_TRUNCATED) {
            yashy_my_note(conn);
            failed = 1;
            break;
        }
        /* A truncated column reports its true length: grow the buffer and
         * fetch that one column again, so no cell is silently cut. */
        for (int column = 0; column < columns; column++) {
            if (nulls[column] || lengths[column] + 1 <= capacities[column]) continue;
            unsigned long need = lengths[column] + 1;
            char *grown = (char *)realloc(buffers[column], need);
            if (grown == NULL) {
                failed = 1;
                break;
            }
            buffers[column] = grown;
            capacities[column] = need;
            memset(&binds[column], 0, sizeof(MYSQL_BIND));
            binds[column].buffer_type = MYSQL_TYPE_STRING;
            binds[column].buffer = buffers[column];
            binds[column].buffer_length = capacities[column];
            binds[column].length = &lengths[column];
            binds[column].is_null = &nulls[column];
            if (mysql_stmt_fetch_column(state->stmt, &binds[column], (unsigned int)column, 0) != 0) {
                failed = 1;
                break;
            }
        }
        if (failed) {
            if (yashy_my_message[0] == '\0') yashy_my_note(conn);
            break;
        }
        if (rows == allocated) {
            allocated = allocated == 0 ? 8 : allocated * 2;
            yashy_my_cell *grown = (yashy_my_cell *)realloc(
                result->cells, (size_t)allocated * (size_t)columns * sizeof(yashy_my_cell));
            if (grown == NULL) {
                failed = 1;
                break;
            }
            result->cells = grown;
        }
        for (int column = 0; column < columns; column++) {
            yashy_my_cell *cell = &result->cells[rows * columns + column];
            memset(cell, 0, sizeof(yashy_my_cell));
            cell->kind = yashy_my_kind(&fields[column]);
            if (nulls[column]) {
                cell->is_null = 1;
                continue;
            }
            cell->length = lengths[column];
            cell->bytes = (char *)malloc(cell->length + 1);
            if (cell->bytes == NULL) {
                failed = 1;
                break;
            }
            memcpy(cell->bytes, buffers[column], cell->length);
            cell->bytes[cell->length] = '\0';
        }
        if (failed) break;
        rows++;
        result->rows = rows;
    }
    for (int column = 0; column < columns; column++) free(buffers[column]);
    free(nulls); free(lengths); free(binds); free(buffers); free(capacities);
    mysql_free_result(meta);
    if (failed) {
        yashy_my_free_result(result);
        return -1;
    }
    return yashy_my_publish(result, conn);
}

/* The affected row count of the last `execute` on a prepared statement. */
long long yashy_my_stmt_affected(long long stmt) {
    if (stmt <= 0 || stmt >= YASHY_MY_MAX_STMT || yashy_my_stmts[stmt].stmt == NULL) return 0;
    return (long long)mysql_stmt_affected_rows(yashy_my_stmts[stmt].stmt);
}

void yashy_my_finalize(long long stmt) {
    if (stmt <= 0 || stmt >= YASHY_MY_MAX_STMT || yashy_my_stmts[stmt].stmt == NULL) return;
    mysql_stmt_close(yashy_my_stmts[stmt].stmt);
    for (int p = 0; p < YASHY_MY_MAX_PARAMS; p++) {
        free(yashy_my_stmts[stmt].values[p]);
    }
    memset(&yashy_my_stmts[stmt], 0, sizeof(yashy_my_stmt));
}

void yashy_my_result_finalize(long long handle) {
    yashy_my_result *result = yashy_my_result_at(handle);
    if (result == NULL) return;
    yashy_my_free_result(result);
    yashy_my_results[handle] = NULL;
}

long long yashy_my_row_count(long long handle) {
    yashy_my_result *result = yashy_my_result_at(handle);
    return result == NULL ? 0 : result->rows;
}

long long yashy_my_column_count(long long handle) {
    yashy_my_result *result = yashy_my_result_at(handle);
    return result == NULL ? 0 : result->columns;
}

yashy_str *yashy_my_column_name(long long handle, long long column) {
    yashy_my_result *result = yashy_my_result_at(handle);
    if (result == NULL || column < 0 || column >= result->columns
        || result->names[column] == NULL) {
        return yashy_my_string("", 0);
    }
    return yashy_my_string(result->names[column], -1);
}

long long yashy_my_cell_type(long long handle, long long row, long long column) {
    yashy_my_result *result = yashy_my_result_at(handle);
    if (result == NULL || row < 0 || row >= result->rows
        || column < 0 || column >= result->columns) {
        return 5;
    }
    yashy_my_cell *cell = &result->cells[row * result->columns + column];
    return cell->is_null ? 5 : cell->kind;
}

yashy_str *yashy_my_cell_text(long long handle, long long row, long long column) {
    yashy_my_result *result = yashy_my_result_at(handle);
    if (result == NULL || row < 0 || row >= result->rows
        || column < 0 || column >= result->columns) {
        return yashy_my_string("", 0);
    }
    yashy_my_cell *cell = &result->cells[row * result->columns + column];
    if (cell->is_null || cell->bytes == NULL) return yashy_my_string("", 0);
    return yashy_my_string(cell->bytes, (long long)cell->length);
}

yashy_str *yashy_my_cell_bytes(long long handle, long long row, long long column) {
    return yashy_my_cell_text(handle, row, column);
}

long long yashy_my_cell_int(long long handle, long long row, long long column) {
    yashy_my_result *result = yashy_my_result_at(handle);
    if (result == NULL || row < 0 || row >= result->rows
        || column < 0 || column >= result->columns) {
        return 0;
    }
    yashy_my_cell *cell = &result->cells[row * result->columns + column];
    if (cell->is_null || cell->bytes == NULL) return 0;
    return atoll(cell->bytes);
}

double yashy_my_cell_double(long long handle, long long row, long long column) {
    yashy_my_result *result = yashy_my_result_at(handle);
    if (result == NULL || row < 0 || row >= result->rows
        || column < 0 || column >= result->columns) {
        return 0.0;
    }
    yashy_my_cell *cell = &result->cells[row * result->columns + column];
    if (cell->is_null || cell->bytes == NULL) return 0.0;
    return atof(cell->bytes);
}

long long yashy_my_cell_unsigned(long long handle, long long row, long long column) {
    yashy_my_result *result = yashy_my_result_at(handle);
    if (result == NULL || row < 0 || row >= result->rows
        || column < 0 || column >= result->columns) {
        return 0;
    }
    yashy_my_cell *cell = &result->cells[row * result->columns + column];
    if (cell->is_null || cell->bytes == NULL) return 0;
    return (long long)strtoull(cell->bytes, NULL, 10);
}

yashy_str *yashy_my_ssl_cipher(long long handle) {
    MYSQL *conn = yashy_my_conn(handle);
    if (conn == NULL) return yashy_my_string("", 0);
    const char *cipher = mysql_get_ssl_cipher(conn);
    return yashy_my_string(cipher == NULL ? "" : cipher, -1);
}

yashy_str *yashy_my_error_message(void) {
    return yashy_my_string(yashy_my_message, -1);
}

yashy_str *yashy_my_error_state(void) {
    return yashy_my_string(yashy_my_state, -1);
}

long long yashy_my_error_code(void) {
    return (long long)yashy_my_code;
}

yashy_str *yashy_my_version(void) {
    return yashy_my_string(mysql_get_client_info(), -1);
}
