/* Yashy-facing shim over the pinned SQLite amalgamation.
 *
 * SQLite is a single vetted C source file, so it fits the `link` convention
 * the compiler already has for vendored C. This shim owns the only raw
 * pointers: a Yashy program sees integer handles and strings. A failed call
 * reports a status; a message or an empty result set is a value, never the
 * failure signal.
 */
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include "sqlite3.h"

/* The driver compiles link inputs without the runtime include path. The shim
 * holds pointers and reads them through the runtime's accessors, so the record
 * stays opaque: its layout, including the inline buffer a short string uses,
 * lives in `crates/yashy-runtime/runtime.c` and is not copied here. */
typedef struct yashy_str yashy_str;

extern yashy_str *yashy_str_from_bytes(const uint8_t *bytes, long long len);
extern long long yashy_str_len(const yashy_str *s);
extern const char *yashy_str_ptr(const yashy_str *s);

#define YASHY_SQLITE_MAX_DB 64
#define YASHY_SQLITE_MAX_STMT 256
#define YASHY_SQLITE_CACHE_MAX 64

static sqlite3 *yashy_dbs[YASHY_SQLITE_MAX_DB];
static sqlite3_stmt *yashy_stmts[YASHY_SQLITE_MAX_STMT];
static char yashy_sqlite_message[1024];

/* Per-connection prepared-statement cache, keyed by (db handle, SQL text).
 * Compiling SQL is the expensive part; re-binding a reset statement is
 * not. Entries are evicted FIFO when the table fills and on close. */
typedef struct {
    int db;
    char *sql;
    long long stmt_id;
} yashy_stmt_cache_entry;

static yashy_stmt_cache_entry yashy_stmt_cache[YASHY_SQLITE_CACHE_MAX];
static int yashy_stmt_cache_next = 0;

/* The handle, statement and cache tables above are process-global, and a
 * server handler opens a connection per request on its own thread, so
 * slot allocation/free and cache upkeep run under one lock. SQLite calls
 * on a connection stay outside it (a connection is owned by one thread);
 * only the brief table mutations are serialized. */
#if defined(_WIN32)
#include <windows.h>
static SRWLOCK yashy_sqlite_lock = SRWLOCK_INIT;
#define YASHY_SQLITE_LOCK() AcquireSRWLockExclusive(&yashy_sqlite_lock)
#define YASHY_SQLITE_UNLOCK() ReleaseSRWLockExclusive(&yashy_sqlite_lock)
#else
#include <pthread.h>
static pthread_mutex_t yashy_sqlite_lock = PTHREAD_MUTEX_INITIALIZER;
#define YASHY_SQLITE_LOCK() pthread_mutex_lock(&yashy_sqlite_lock)
#define YASHY_SQLITE_UNLOCK() pthread_mutex_unlock(&yashy_sqlite_lock)
#endif

/* Locked write of the shared error message. Callers must not already hold
 * the lock. */
static void yashy_sqlite_set_message(const char *text) {
    YASHY_SQLITE_LOCK();
    strcpy(yashy_sqlite_message, text);
    YASHY_SQLITE_UNLOCK();
}

static char *yashy_sqlite_dup(const char *text) {
    size_t n = strlen(text) + 1;
    char *copy = (char *)malloc(n);
    if (copy != NULL) memcpy(copy, text, n);
    return copy;
}

static yashy_str *yashy_sqlite_string(const char *text, long long len) {
    if (text == NULL) return yashy_str_from_bytes((const uint8_t *)"", 0);
    if (len < 0) len = (long long)strlen(text);
    return yashy_str_from_bytes((const uint8_t *)text, len);
}

static void yashy_sqlite_note(sqlite3 *db, int rc) {
    const char *message = db != NULL ? sqlite3_errmsg(db) : "invalid database handle";
    YASHY_SQLITE_LOCK();
    size_t n = strlen(message);
    if (n >= sizeof(yashy_sqlite_message)) n = sizeof(yashy_sqlite_message) - 1;
    memcpy(yashy_sqlite_message, message, n);
    yashy_sqlite_message[n] = '\0';
    YASHY_SQLITE_UNLOCK();
    (void)rc;
}

/* Open a database. `":memory:"` is the in-memory database. Returns 0 on
 * failure; a positive value is a database handle. */
long long yashy_sqlite_open(const yashy_str *path) {
    const char *name = path == NULL ? "" : yashy_str_ptr(path);
    sqlite3 *db = NULL;
    int rc = sqlite3_open(name, &db);
    if (rc != SQLITE_OK) {
        yashy_sqlite_note(db, rc);
        if (db != NULL) sqlite3_close(db);
        return 0;
    }
    YASHY_SQLITE_LOCK();
    for (int i = 1; i < YASHY_SQLITE_MAX_DB; i++) {
        if (yashy_dbs[i] == NULL) {
            yashy_dbs[i] = db;
            YASHY_SQLITE_UNLOCK();
            return i;
        }
    }
    YASHY_SQLITE_UNLOCK();
    sqlite3_close(db);
    yashy_sqlite_set_message("database table full");
    return 0;
}

void yashy_sqlite_close(long long handle) {
    if (handle <= 0 || handle >= YASHY_SQLITE_MAX_DB) return;
    YASHY_SQLITE_LOCK();
    sqlite3 *db = yashy_dbs[handle];
    if (db == NULL) {
        YASHY_SQLITE_UNLOCK();
        return;
    }
    /* Cached statements belong to this connection: finalize and forget
     * them before the handle goes away, so a reused handle number can
     * never inherit a dead statement. */
    for (int i = 0; i < YASHY_SQLITE_CACHE_MAX; i++) {
        if (yashy_stmt_cache[i].db == (int)handle) {
            long long stmt_id = yashy_stmt_cache[i].stmt_id;
            if (stmt_id > 0 && stmt_id < YASHY_SQLITE_MAX_STMT) {
                if (yashy_stmts[stmt_id] != NULL) sqlite3_finalize(yashy_stmts[stmt_id]);
                yashy_stmts[stmt_id] = NULL;
            }
            free(yashy_stmt_cache[i].sql);
            yashy_stmt_cache[i].db = 0;
            yashy_stmt_cache[i].sql = NULL;
            yashy_stmt_cache[i].stmt_id = 0;
        }
    }
    sqlite3_close(db);
    yashy_dbs[handle] = NULL;
    YASHY_SQLITE_UNLOCK();
}

/* Execute a statement that returns no rows. 0 means success. */
int yashy_sqlite_exec(long long handle, const yashy_str *sql) {
    if (handle <= 0 || handle >= YASHY_SQLITE_MAX_DB || yashy_dbs[handle] == NULL) {
        yashy_sqlite_set_message("invalid database handle");
        return 1;
    }
    const char *text = sql == NULL ? "" : yashy_str_ptr(sql);
    char *error = NULL;
    int rc = sqlite3_exec(yashy_dbs[handle], text, NULL, NULL, &error);
    if (rc != SQLITE_OK) {
        yashy_sqlite_note(yashy_dbs[handle], rc);
        if (error != NULL) sqlite3_free(error);
        return 1;
    }
    yashy_sqlite_set_message("");
    return 0;
}

/* Prepare SQL text into a free statement slot. Returns the slot id or 0. */
static long long yashy_sqlite_prepare_text(sqlite3 *db, const char *text) {
    sqlite3_stmt *stmt = NULL;
    int rc = sqlite3_prepare_v2(db, text, -1, &stmt, NULL);
    if (rc != SQLITE_OK) {
        yashy_sqlite_note(db, rc);
        return 0;
    }
    YASHY_SQLITE_LOCK();
    for (int i = 1; i < YASHY_SQLITE_MAX_STMT; i++) {
        if (yashy_stmts[i] == NULL) {
            yashy_stmts[i] = stmt;
            yashy_sqlite_message[0] = '\0';
            YASHY_SQLITE_UNLOCK();
            return i;
        }
    }
    YASHY_SQLITE_UNLOCK();
    sqlite3_finalize(stmt);
    yashy_sqlite_set_message("statement table full");
    return 0;
}

/* Prepare a parameterised statement. Returns 0 on failure. */
long long yashy_sqlite_prepare(long long handle, const yashy_str *sql) {
    if (handle <= 0 || handle >= YASHY_SQLITE_MAX_DB || yashy_dbs[handle] == NULL) {
        yashy_sqlite_set_message("invalid database handle");
        return 0;
    }
    const char *text = sql == NULL ? "" : yashy_str_ptr(sql);
    return yashy_sqlite_prepare_text(yashy_dbs[handle], text);
}

/* Prepare through the per-connection cache: the same SQL on the same
 * connection answers the same (reset) statement. Returns 0 on failure. */
long long yashy_sqlite_prepare_cached(long long handle, const yashy_str *sql) {
    if (handle <= 0 || handle >= YASHY_SQLITE_MAX_DB || yashy_dbs[handle] == NULL) {
        yashy_sqlite_set_message("invalid database handle");
        return 0;
    }
    const char *text = sql == NULL ? "" : yashy_str_ptr(sql);
    YASHY_SQLITE_LOCK();
    for (int i = 0; i < YASHY_SQLITE_CACHE_MAX; i++) {
        yashy_stmt_cache_entry *entry = &yashy_stmt_cache[i];
        if (entry->db == (int)handle && entry->sql != NULL &&
            strcmp(entry->sql, text) == 0) {
            long long stmt_id = entry->stmt_id;
            if (stmt_id > 0 && stmt_id < YASHY_SQLITE_MAX_STMT &&
                yashy_stmts[stmt_id] != NULL) {
                sqlite3_reset(yashy_stmts[stmt_id]);
                sqlite3_clear_bindings(yashy_stmts[stmt_id]);
                yashy_sqlite_message[0] = '\0';
                YASHY_SQLITE_UNLOCK();
                return stmt_id;
            }
            entry->db = 0;
            free(entry->sql);
            entry->sql = NULL;
            entry->stmt_id = 0;
            break;
        }
    }
    YASHY_SQLITE_UNLOCK();
    long long stmt_id = yashy_sqlite_prepare_text(yashy_dbs[handle], text);
    if (stmt_id == 0) return 0;
    YASHY_SQLITE_LOCK();
    int slot = yashy_stmt_cache_next;
    yashy_stmt_cache_next = (yashy_stmt_cache_next + 1) % YASHY_SQLITE_CACHE_MAX;
    yashy_stmt_cache_entry *entry = &yashy_stmt_cache[slot];
    if (entry->stmt_id > 0 && entry->stmt_id < YASHY_SQLITE_MAX_STMT &&
        yashy_stmts[entry->stmt_id] != NULL) {
        sqlite3_finalize(yashy_stmts[entry->stmt_id]);
        yashy_stmts[entry->stmt_id] = NULL;
    }
    free(entry->sql);
    entry->sql = yashy_sqlite_dup(text);
    if (entry->sql == NULL) {
        strcpy(yashy_sqlite_message, "out of memory caching statement");
        YASHY_SQLITE_UNLOCK();
        return stmt_id;
    }
    entry->db = (int)handle;
    entry->stmt_id = stmt_id;
    YASHY_SQLITE_UNLOCK();
    return stmt_id;
}

/* Return a cached statement to the cache: reset and clear its bindings
 * instead of finalizing it. Unknown ids are ignored. */
void yashy_sqlite_release_cached(long long stmt_id) {
    if (stmt_id <= 0 || stmt_id >= YASHY_SQLITE_MAX_STMT) return;
    YASHY_SQLITE_LOCK();
    if (yashy_stmts[stmt_id] == NULL) {
        YASHY_SQLITE_UNLOCK();
        return;
    }
    sqlite3_reset(yashy_stmts[stmt_id]);
    sqlite3_clear_bindings(yashy_stmts[stmt_id]);
    YASHY_SQLITE_UNLOCK();
}

int yashy_sqlite_bind_text(long long stmt_id, int index, const yashy_str *value) {
    if (stmt_id <= 0 || stmt_id >= YASHY_SQLITE_MAX_STMT || yashy_stmts[stmt_id] == NULL) {
        yashy_sqlite_set_message("invalid statement handle");
        return 1;
    }
    const char *text = value == NULL ? "" : yashy_str_ptr(value);
    long long len = value == NULL ? 0 : yashy_str_len(value);
    int rc = sqlite3_bind_text(yashy_stmts[stmt_id], index, text, (int)len, SQLITE_TRANSIENT);
    if (rc != SQLITE_OK) {
        yashy_sqlite_note(sqlite3_db_handle(yashy_stmts[stmt_id]), rc);
        return 1;
    }
    return 0;
}

int yashy_sqlite_bind_int(long long stmt_id, int index, long long value) {
    if (stmt_id <= 0 || stmt_id >= YASHY_SQLITE_MAX_STMT || yashy_stmts[stmt_id] == NULL) {
        yashy_sqlite_set_message("invalid statement handle");
        return 1;
    }
    int rc = sqlite3_bind_int64(yashy_stmts[stmt_id], index, value);
    if (rc != SQLITE_OK) {
        yashy_sqlite_note(sqlite3_db_handle(yashy_stmts[stmt_id]), rc);
        return 1;
    }
    return 0;
}

int yashy_sqlite_bind_null(long long stmt_id, int index) {
    if (stmt_id <= 0 || stmt_id >= YASHY_SQLITE_MAX_STMT || yashy_stmts[stmt_id] == NULL) {
        yashy_sqlite_set_message("invalid statement handle");
        return 1;
    }
    int rc = sqlite3_bind_null(yashy_stmts[stmt_id], index);
    if (rc != SQLITE_OK) {
        yashy_sqlite_note(sqlite3_db_handle(yashy_stmts[stmt_id]), rc);
        return 1;
    }
    return 0;
}

/* 1: a row is available. 0: done. -1: error. */
int yashy_sqlite_step(long long stmt_id) {
    if (stmt_id <= 0 || stmt_id >= YASHY_SQLITE_MAX_STMT || yashy_stmts[stmt_id] == NULL) {
        yashy_sqlite_set_message("invalid statement handle");
        return -1;
    }
    int rc = sqlite3_step(yashy_stmts[stmt_id]);
    if (rc == SQLITE_ROW) return 1;
    if (rc == SQLITE_DONE) return 0;
    yashy_sqlite_note(sqlite3_db_handle(yashy_stmts[stmt_id]), rc);
    return -1;
}

int yashy_sqlite_column_count(long long stmt_id) {
    if (stmt_id <= 0 || stmt_id >= YASHY_SQLITE_MAX_STMT || yashy_stmts[stmt_id] == NULL) return 0;
    return sqlite3_column_count(yashy_stmts[stmt_id]);
}

/* SQLite type code: 1 int, 2 float, 3 text, 4 blob, 5 null. */
int yashy_sqlite_column_type(long long stmt_id, int column) {
    if (stmt_id <= 0 || stmt_id >= YASHY_SQLITE_MAX_STMT || yashy_stmts[stmt_id] == NULL) return 5;
    switch (sqlite3_column_type(yashy_stmts[stmt_id], column)) {
        case SQLITE_INTEGER: return 1;
        case SQLITE_FLOAT: return 2;
        case SQLITE_TEXT: return 3;
        case SQLITE_BLOB: return 4;
        default: return 5;
    }
}

yashy_str *yashy_sqlite_column_text(long long stmt_id, int column) {
    if (stmt_id <= 0 || stmt_id >= YASHY_SQLITE_MAX_STMT || yashy_stmts[stmt_id] == NULL) {
        return yashy_sqlite_string("", 0);
    }
    const unsigned char *text = sqlite3_column_text(yashy_stmts[stmt_id], column);
    int bytes = sqlite3_column_bytes(yashy_stmts[stmt_id], column);
    if (text == NULL) return yashy_sqlite_string("", 0);
    return yashy_sqlite_string((const char *)text, bytes);
}

long long yashy_sqlite_column_int(long long stmt_id, int column) {
    if (stmt_id <= 0 || stmt_id >= YASHY_SQLITE_MAX_STMT || yashy_stmts[stmt_id] == NULL) return 0;
    return sqlite3_column_int64(yashy_stmts[stmt_id], column);
}

double yashy_sqlite_column_double(long long stmt_id, int column) {
    if (stmt_id <= 0 || stmt_id >= YASHY_SQLITE_MAX_STMT || yashy_stmts[stmt_id] == NULL) return 0.0;
    return sqlite3_column_double(yashy_stmts[stmt_id], column);
}

yashy_str *yashy_sqlite_column_name(long long stmt_id, int column) {
    if (stmt_id <= 0 || stmt_id >= YASHY_SQLITE_MAX_STMT || yashy_stmts[stmt_id] == NULL) {
        return yashy_sqlite_string("", 0);
    }
    const char *name = sqlite3_column_name(yashy_stmts[stmt_id], column);
    if (name == NULL) return yashy_sqlite_string("", 0);
    return yashy_sqlite_string(name, -1);
}

void yashy_sqlite_finalize(long long stmt_id) {
    if (stmt_id <= 0 || stmt_id >= YASHY_SQLITE_MAX_STMT) return;
    YASHY_SQLITE_LOCK();
    if (yashy_stmts[stmt_id] != NULL) sqlite3_finalize(yashy_stmts[stmt_id]);
    yashy_stmts[stmt_id] = NULL;
    YASHY_SQLITE_UNLOCK();
}

yashy_str *yashy_sqlite_error_message(void) {
    YASHY_SQLITE_LOCK();
    yashy_str *result = yashy_sqlite_string(yashy_sqlite_message, -1);
    YASHY_SQLITE_UNLOCK();
    return result;
}

void yashy_sqlite_busy_timeout(long long handle, int millis) {
    if (handle <= 0 || handle >= YASHY_SQLITE_MAX_DB || yashy_dbs[handle] == NULL) return;
    sqlite3_busy_timeout(yashy_dbs[handle], millis);
}

long long yashy_sqlite_changes(long long handle) {
    if (handle <= 0 || handle >= YASHY_SQLITE_MAX_DB || yashy_dbs[handle] == NULL) return 0;
    return sqlite3_changes(yashy_dbs[handle]);
}

long long yashy_sqlite_last_insert_rowid(long long handle) {
    if (handle <= 0 || handle >= YASHY_SQLITE_MAX_DB || yashy_dbs[handle] == NULL) return 0;
    return sqlite3_last_insert_rowid(yashy_dbs[handle]);
}

/* sqlite3_libversion returns a C string, not a Yashy string. */
yashy_str *yashy_sqlite_libversion(void) {
    return yashy_sqlite_string(sqlite3_libversion(), -1);
}
