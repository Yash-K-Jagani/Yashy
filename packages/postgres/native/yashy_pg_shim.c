/* Yashy-facing shim over libpq.
 *
 * PostgreSQL's client library owns sockets, TLS and the wire protocol; this
 * shim owns the only raw pointers and maps a result into the shared `db`
 * model's tags. A Yashy program sees integer handles and strings, and every
 * failure carries the server's message and SQLSTATE, so a caller can tell a
 * unique violation from a serialization failure without parsing text.
 *
 * The library itself is the host's libpq, located by the package's
 * `[native]` table; only the headers are vendored, so the ABI this shim
 * compiles against is pinned to the release named in VENDOR.md. The runtime
 * string record stays opaque: its layout lives in runtime.c.
 */
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <libpq-fe.h>

typedef struct yashy_str yashy_str;

extern yashy_str *yashy_str_from_bytes(const uint8_t *bytes, long long len);
extern long long yashy_str_len(const yashy_str *s);
extern const char *yashy_str_ptr(const yashy_str *s);

#define YASHY_PG_MAX_CONN 32
#define YASHY_PG_MAX_STMT 128
#define YASHY_PG_MAX_RESULT 256
#define YASHY_PG_MAX_PARAMS 16
#define YASHY_PG_MESSAGE 1024

static PGconn *yashy_pg_conns[YASHY_PG_MAX_CONN];

typedef struct {
    int conn;
    char *sql;
    int bound;
    char *params[YASHY_PG_MAX_PARAMS];
    int nulls[YASHY_PG_MAX_PARAMS];
} yashy_pg_stmt;

static yashy_pg_stmt yashy_pg_stmts[YASHY_PG_MAX_STMT];
static PGresult *yashy_pg_results[YASHY_PG_MAX_RESULT];
static char yashy_pg_message[YASHY_PG_MESSAGE];
static char yashy_pg_state[8];

static yashy_str *yashy_pg_string(const char *text, long long len) {
    if (text == NULL) return yashy_str_from_bytes((const uint8_t *)"", 0);
    if (len < 0) len = (long long)strlen(text);
    return yashy_str_from_bytes((const uint8_t *)text, len);
}

static void yashy_pg_reset_error(void) {
    yashy_pg_message[0] = '\0';
    yashy_pg_state[0] = '\0';
}

static void yashy_pg_copy(char *slot, size_t capacity, const char *text) {
    if (text == NULL) text = "";
    size_t n = strlen(text);
    if (n >= capacity) n = capacity - 1;
    memcpy(slot, text, n);
    slot[n] = '\0';
}

static void yashy_pg_note(PGconn *conn, PGresult *result) {
    yashy_pg_reset_error();
    if (result != NULL) {
        const char *message = PQresultErrorMessage(result);
        const char *state = PQresultErrorField(result, PG_DIAG_SQLSTATE);
        yashy_pg_copy(yashy_pg_message, sizeof(yashy_pg_message), message);
        yashy_pg_copy(yashy_pg_state, sizeof(yashy_pg_state), state);
        return;
    }
    if (conn != NULL) {
        yashy_pg_copy(yashy_pg_message, sizeof(yashy_pg_message), PQerrorMessage(conn));
    }
}

static PGconn *yashy_pg_conn(long long handle) {
    if (handle <= 0 || handle >= YASHY_PG_MAX_CONN) return NULL;
    return yashy_pg_conns[handle];
}

static PGresult *yashy_pg_result(long long handle) {
    if (handle <= 0 || handle >= YASHY_PG_MAX_RESULT) return NULL;
    return yashy_pg_results[handle];
}

static long long yashy_pg_store_result(PGresult *result) {
    for (int i = 1; i < YASHY_PG_MAX_RESULT; i++) {
        if (yashy_pg_results[i] == NULL) {
            yashy_pg_results[i] = result;
            return i;
        }
    }
    PQclear(result);
    yashy_pg_reset_error();
    yashy_pg_copy(yashy_pg_message, sizeof(yashy_pg_message),
                  "too many open result handles");
    return 0;
}

/* Connect with a libpq connection string. TLS is the caller's policy:
 * `sslmode=verify-full` with `sslrootcert` verifies the server, and
 * `sslmode=disable` is explicit for a local fixture. */
long long yashy_pg_connect(const yashy_str *conninfo) {
    const char *text = conninfo == NULL ? "" : yashy_str_ptr(conninfo);
    PGconn *conn = PQconnectdb(text);
    if (conn == NULL) {
        yashy_pg_reset_error();
        yashy_pg_copy(yashy_pg_message, sizeof(yashy_pg_message),
                      "libpq could not allocate a connection");
        return 0;
    }
    if (PQstatus(conn) != CONNECTION_OK) {
        yashy_pg_note(conn, NULL);
        yashy_pg_copy(yashy_pg_message, sizeof(yashy_pg_message), PQerrorMessage(conn));
        PQfinish(conn);
        return 0;
    }
    for (int i = 1; i < YASHY_PG_MAX_CONN; i++) {
        if (yashy_pg_conns[i] == NULL) {
            yashy_pg_conns[i] = conn;
            return i;
        }
    }
    PQfinish(conn);
    yashy_pg_reset_error();
    yashy_pg_copy(yashy_pg_message, sizeof(yashy_pg_message),
                  "too many open connection handles");
    return 0;
}

void yashy_pg_close(long long handle) {
    PGconn *conn = yashy_pg_conn(handle);
    if (conn == NULL) return;
    for (int i = 1; i < YASHY_PG_MAX_STMT; i++) {
        if (yashy_pg_stmts[i].conn == (int)handle) {
            free(yashy_pg_stmts[i].sql);
            for (int p = 0; p < YASHY_PG_MAX_PARAMS; p++) {
                free(yashy_pg_stmts[i].params[p]);
            }
            memset(&yashy_pg_stmts[i], 0, sizeof(yashy_pg_stmt));
        }
    }
    PQfinish(conn);
    yashy_pg_conns[handle] = NULL;
}

/* Run a statement that is expected to return rows. A result is a handle;
 * 0 is a failure with `yashy_pg_message`/`yashy_pg_state` set. */
long long yashy_pg_query(long long handle, const yashy_str *sql) {
    PGconn *conn = yashy_pg_conn(handle);
    if (conn == NULL) {
        yashy_pg_reset_error();
        yashy_pg_copy(yashy_pg_message, sizeof(yashy_pg_message), "invalid connection handle");
        return 0;
    }
    const char *text = sql == NULL ? "" : yashy_str_ptr(sql);
    PGresult *result = PQexec(conn, text);
    if (result == NULL) {
        yashy_pg_note(conn, NULL);
        yashy_pg_copy(yashy_pg_message, sizeof(yashy_pg_message), PQerrorMessage(conn));
        return 0;
    }
    ExecStatusType status = PQresultStatus(result);
    if (status != PGRES_TUPLES_OK && status != PGRES_COMMAND_OK && status != PGRES_COPY_OUT) {
        yashy_pg_note(conn, result);
        PQclear(result);
        return 0;
    }
    return yashy_pg_store_result(result);
}

/* Run a statement with no result rows. Returns the affected row count, or
 * -1 on failure with the error slots set. */
long long yashy_pg_exec(long long handle, const yashy_str *sql) {
    PGconn *conn = yashy_pg_conn(handle);
    if (conn == NULL) {
        yashy_pg_reset_error();
        yashy_pg_copy(yashy_pg_message, sizeof(yashy_pg_message), "invalid connection handle");
        return -1;
    }
    const char *text = sql == NULL ? "" : yashy_str_ptr(sql);
    PGresult *result = PQexec(conn, text);
    if (result == NULL) {
        yashy_pg_note(conn, NULL);
        yashy_pg_copy(yashy_pg_message, sizeof(yashy_pg_message), PQerrorMessage(conn));
        return -1;
    }
    ExecStatusType status = PQresultStatus(result);
    if (status != PGRES_COMMAND_OK && status != PGRES_TUPLES_OK) {
        yashy_pg_note(conn, result);
        PQclear(result);
        return -1;
    }
    const char *tuples = PQcmdTuples(result);
    long long changes = 0;
    if (tuples[0] != '\0') changes = atoll(tuples);
    else if (status == PGRES_TUPLES_OK) changes = PQntuples(result);
    PQclear(result);
    return changes;
}

/* Prepare a statement; `index` is one-based like the SQLite package. */
long long yashy_pg_prepare(long long handle, const yashy_str *sql) {
    PGconn *conn = yashy_pg_conn(handle);
    if (conn == NULL) {
        yashy_pg_reset_error();
        yashy_pg_copy(yashy_pg_message, sizeof(yashy_pg_message), "invalid connection handle");
        return 0;
    }
    int slot = 0;
    for (int i = 1; i < YASHY_PG_MAX_STMT; i++) {
        if (yashy_pg_stmts[i].sql == NULL) {
            slot = i;
            break;
        }
    }
    if (slot == 0) {
        yashy_pg_reset_error();
        yashy_pg_copy(yashy_pg_message, sizeof(yashy_pg_message),
                      "too many prepared statements");
        return 0;
    }
    const char *text = sql == NULL ? "" : yashy_str_ptr(sql);
    char name[32];
    snprintf(name, sizeof(name), "yashy_%d", slot);
    PGresult *result = PQprepare(conn, name, text, 0, NULL);
    if (result == NULL || PQresultStatus(result) != PGRES_COMMAND_OK) {
        yashy_pg_note(conn, result);
        if (result != NULL) PQclear(result);
        return 0;
    }
    PQclear(result);
    size_t n = strlen(text) + 1;
    char *copy = (char *)malloc(n);
    if (copy == NULL) {
        yashy_pg_reset_error();
        yashy_pg_copy(yashy_pg_message, sizeof(yashy_pg_message), "out of memory");
        return 0;
    }
    memcpy(copy, text, n);
    yashy_pg_stmts[slot].conn = (int)handle;
    yashy_pg_stmts[slot].sql = copy;
    yashy_pg_stmts[slot].bound = 0;
    memset(yashy_pg_stmts[slot].params, 0, sizeof(yashy_pg_stmts[slot].params));
    memset(yashy_pg_stmts[slot].nulls, 0, sizeof(yashy_pg_stmts[slot].nulls));
    return slot;
}

static int yashy_pg_bind_value(long long stmt, long long index, const char *value) {
    if (stmt <= 0 || stmt >= YASHY_PG_MAX_STMT || yashy_pg_stmts[stmt].sql == NULL) return -1;
    if (index <= 0 || index > YASHY_PG_MAX_PARAMS) return -1;
    int slot = (int)index - 1;
    free(yashy_pg_stmts[stmt].params[slot]);
    yashy_pg_stmts[stmt].params[slot] = NULL;
    yashy_pg_stmts[stmt].nulls[slot] = value == NULL;
    if (value != NULL) {
        size_t n = strlen(value) + 1;
        char *copy = (char *)malloc(n);
        if (copy == NULL) return -1;
        memcpy(copy, value, n);
        yashy_pg_stmts[stmt].params[slot] = copy;
    }
    if ((int)index > yashy_pg_stmts[stmt].bound) yashy_pg_stmts[stmt].bound = (int)index;
    return 0;
}

long long yashy_pg_bind_text(long long stmt, long long index, const yashy_str *value) {
    if (value == NULL) return yashy_pg_bind_value(stmt, index, NULL);
    return yashy_pg_bind_value(stmt, index, yashy_str_ptr(value));
}

long long yashy_pg_bind_int(long long stmt, long long index, long long value) {
    char text[32];
    snprintf(text, sizeof(text), "%lld", value);
    return yashy_pg_bind_value(stmt, index, text);
}

long long yashy_pg_bind_null(long long stmt, long long index) {
    return yashy_pg_bind_value(stmt, index, NULL);
}

/* Execute a prepared statement. A result is a handle; 0 is a failure. */
long long yashy_pg_execute(long long stmt) {
    if (stmt <= 0 || stmt >= YASHY_PG_MAX_STMT || yashy_pg_stmts[stmt].sql == NULL) {
        yashy_pg_reset_error();
        yashy_pg_copy(yashy_pg_message, sizeof(yashy_pg_message), "invalid statement handle");
        return 0;
    }
    PGconn *conn = yashy_pg_conn(yashy_pg_stmts[stmt].conn);
    if (conn == NULL) {
        yashy_pg_reset_error();
        yashy_pg_copy(yashy_pg_message, sizeof(yashy_pg_message), "invalid connection handle");
        return 0;
    }
    char name[32];
    snprintf(name, sizeof(name), "yashy_%d", (int)stmt);
    int count = yashy_pg_stmts[stmt].bound;
    PGresult *result = PQexecPrepared(conn, name, count,
                                      (const char *const *)yashy_pg_stmts[stmt].params,
                                      yashy_pg_stmts[stmt].nulls, NULL, 0);
    if (result == NULL) {
        yashy_pg_note(conn, NULL);
        yashy_pg_copy(yashy_pg_message, sizeof(yashy_pg_message), PQerrorMessage(conn));
        return 0;
    }
    ExecStatusType status = PQresultStatus(result);
    if (status != PGRES_TUPLES_OK && status != PGRES_COMMAND_OK) {
        yashy_pg_note(conn, result);
        PQclear(result);
        return 0;
    }
    return yashy_pg_store_result(result);
}

/* Release a prepared statement. */
void yashy_pg_finalize(long long stmt) {
    if (stmt <= 0 || stmt >= YASHY_PG_MAX_STMT || yashy_pg_stmts[stmt].sql == NULL) return;
    PGconn *conn = yashy_pg_conn(yashy_pg_stmts[stmt].conn);
    if (conn != NULL) {
        char command[64];
        snprintf(command, sizeof(command), "DEALLOCATE yashy_%d", (int)stmt);
        PGresult *result = PQexec(conn, command);
        if (result != NULL) PQclear(result);
    }
    free(yashy_pg_stmts[stmt].sql);
    for (int p = 0; p < YASHY_PG_MAX_PARAMS; p++) {
        free(yashy_pg_stmts[stmt].params[p]);
    }
    memset(&yashy_pg_stmts[stmt], 0, sizeof(yashy_pg_stmt));
}

void yashy_pg_result_finalize(long long handle) {
    PGresult *result = yashy_pg_result(handle);
    if (result == NULL) return;
    PQclear(result);
    yashy_pg_results[handle] = NULL;
}

long long yashy_pg_row_count(long long handle) {
    PGresult *result = yashy_pg_result(handle);
    return result == NULL ? 0 : PQntuples(result);
}

long long yashy_pg_column_count(long long handle) {
    PGresult *result = yashy_pg_result(handle);
    return result == NULL ? 0 : PQnfields(result);
}

yashy_str *yashy_pg_column_name(long long handle, long long column) {
    PGresult *result = yashy_pg_result(handle);
    if (result == NULL || column < 0 || column >= PQnfields(result)) {
        return yashy_pg_string("", 0);
    }
    return yashy_pg_string(PQfname(result, (int)column), -1);
}

/* The shared `db.value` kind of one cell: 1 int, 2 float, 3 text, 4 bytes,
 * 5 null. The mapping is by the column's type OID, so a numeric column that
 * happens to hold an integer is still a float. */
long long yashy_pg_cell_type(long long handle, long long row, long long column) {
    PGresult *result = yashy_pg_result(handle);
    if (result == NULL) return 5;
    if (row < 0 || row >= PQntuples(result) || column < 0 || column >= PQnfields(result)) {
        return 5;
    }
    if (PQgetisnull(result, (int)row, (int)column)) return 5;
    Oid oid = PQftype(result, (int)column);
    switch (oid) {
        case 16:  /* bool */
        case 20:  /* int8 */
        case 21:  /* int2 */
        case 23:  /* int4 */
        case 26:  /* oid */
            return 1;
        case 700:  /* float4 */
        case 701:  /* float8 */
        case 1700: /* numeric */
            return 2;
        case 17: /* bytea */
            return 4;
        default:
            return 3;
    }
}

/* The PostgreSQL type OID of one column, so a caller can tell `bool` (16)
 * from another integer-shaped type. */
long long yashy_pg_column_oid(long long handle, long long column) {
    PGresult *result = yashy_pg_result(handle);
    if (result == NULL || column < 0 || column >= PQnfields(result)) return 0;
    return (long long)PQftype(result, (int)column);
}

yashy_str *yashy_pg_cell_text(long long handle, long long row, long long column) {
    PGresult *result = yashy_pg_result(handle);
    if (result == NULL) return yashy_pg_string("", 0);
    if (row < 0 || row >= PQntuples(result) || column < 0 || column >= PQnfields(result)) {
        return yashy_pg_string("", 0);
    }
    if (PQgetisnull(result, (int)row, (int)column)) return yashy_pg_string("", 0);
    return yashy_pg_string(PQgetvalue(result, (int)row, (int)column),
                           PQgetlength(result, (int)row, (int)column));
}

/* A bytea cell, unescaped by libpq, as raw bytes in a Yashy string. */
yashy_str *yashy_pg_cell_bytes(long long handle, long long row, long long column) {
    PGresult *result = yashy_pg_result(handle);
    if (result == NULL) return yashy_pg_string("", 0);
    if (row < 0 || row >= PQntuples(result) || column < 0 || column >= PQnfields(result)) {
        return yashy_pg_string("", 0);
    }
    if (PQgetisnull(result, (int)row, (int)column)) return yashy_pg_string("", 0);
    if (PQftype(result, (int)column) != 17) {
        return yashy_pg_string(PQgetvalue(result, (int)row, (int)column),
                               PQgetlength(result, (int)row, (int)column));
    }
    size_t length = 0;
    unsigned char *raw = PQunescapeBytea(
        (const unsigned char *)PQgetvalue(result, (int)row, (int)column), &length);
    if (raw == NULL) return yashy_pg_string("", 0);
    yashy_str *value = yashy_str_from_bytes(raw, (long long)length);
    PQfreemem(raw);
    return value;
}

long long yashy_pg_cell_int(long long handle, long long row, long long column) {
    PGresult *result = yashy_pg_result(handle);
    if (result == NULL) return 0;
    const char *text = PQgetvalue(result, (int)row, (int)column);
    return atoll(text);
}

double yashy_pg_cell_double(long long handle, long long row, long long column) {
    PGresult *result = yashy_pg_result(handle);
    if (result == NULL) return 0.0;
    const char *text = PQgetvalue(result, (int)row, (int)column);
    return atof(text);
}

yashy_str *yashy_pg_error_message(void) {
    return yashy_pg_string(yashy_pg_message, -1);
}

yashy_str *yashy_pg_error_state(void) {
    return yashy_pg_string(yashy_pg_state, -1);
}

/* The libpq version the program is actually running against. */
yashy_str *yashy_pg_version(void) {
    char text[32];
    snprintf(text, sizeof(text), "%d", PQlibVersion());
    return yashy_pg_string(text, -1);
}
