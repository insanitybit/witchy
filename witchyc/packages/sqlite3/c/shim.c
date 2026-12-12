/*
 * The C side of the sqlite3 package (sqlite3.wy): SQLite's own API behind
 * handles, and a VFS that keeps every file SQLite opens in the directory of a
 * `Dir` the program passed in.
 *
 * Every function takes and gives 64-bit words (docs/c-bindings.md). A byte
 * slice arrives as its address and length. A `&Dir<...>` arrives as its handle,
 * which witchy_dir_descriptor turns into a directory descriptor.
 *
 * Handles are an index and a generation, so a handle that was closed, or was
 * never given out, is refused instead of reaching freed memory. Witchy code can
 * copy a handle; the table makes that safe.
 */
#include "sqlite3.h"

#include <fcntl.h>
#include <limits.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

int64_t witchy_dir_descriptor(uint64_t handle, uint64_t writable);

/* Result codes of the shim's own refusals, beside SQLite's. */
#define REFUSED_HANDLE 1001
#define REFUSED_NAME 1002
#define REFUSED_DIRECTORY 1003

typedef struct {
    uint32_t generation;
    /* 1 a connection, 2 a statement, 0 free. */
    uint8_t kind;
    void *pointer;
    /* A statement's connection, so closing one finalizes its statements first. */
    uint32_t owner;
    /* A connection's directory, with a trailing slash. */
    char *directory;
} Entry;

static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static Entry *entries;
static uint32_t used;
static uint32_t capacity;
static _Thread_local uint64_t last_error;

static uint64_t fail(uint64_t code) {
    last_error = code;
    return 0;
}

/* The last error code of this thread's failed call. */
uint64_t witchy_sqlite3_error(void) { return last_error; }

static uint64_t issue(uint8_t kind, void *pointer, uint32_t owner, char *directory) {
    pthread_mutex_lock(&lock);
    uint32_t index = 0;
    while (index < used && entries[index].kind != 0) index++;
    if (index == used) {
        if (used == capacity) {
            uint32_t grown = capacity ? capacity * 2 : 16;
            Entry *moved = realloc(entries, grown * sizeof(Entry));
            if (moved == NULL) {
                pthread_mutex_unlock(&lock);
                return 0;
            }
            memset(moved + capacity, 0, (grown - capacity) * sizeof(Entry));
            entries = moved;
            capacity = grown;
        }
        used++;
    }
    Entry *entry = &entries[index];
    entry->generation++;
    entry->kind = kind;
    entry->pointer = pointer;
    entry->owner = owner;
    entry->directory = directory;
    uint64_t handle = ((uint64_t)entry->generation << 32) | (index + 1);
    pthread_mutex_unlock(&lock);
    return handle;
}

/* The entry `handle` names, if it is live and of `kind`. Call with the lock held. */
static Entry *find(uint64_t handle, uint8_t kind) {
    uint32_t index = (uint32_t)handle;
    if (index == 0 || index > used) return NULL;
    Entry *entry = &entries[index - 1];
    if (entry->kind != kind || entry->generation != (uint32_t)(handle >> 32)) return NULL;
    return entry;
}

static void *pointer_of(uint64_t handle, uint8_t kind) {
    pthread_mutex_lock(&lock);
    Entry *entry = find(handle, kind);
    void *pointer = entry ? entry->pointer : NULL;
    pthread_mutex_unlock(&lock);
    return pointer;
}

/* ---- The VFS ------------------------------------------------------------ */

static sqlite3_vfs *base;
static sqlite3_vfs vfs;

/* Whether `path` names a file directly in the directory of a live connection,
 * or of the one being opened (`opening`). */
static int allowed(const char *path, const char *opening) {
    if (path == NULL) return 0;
    int found = 0;
    pthread_mutex_lock(&lock);
    for (uint32_t i = 0; i <= used && !found; i++) {
        const char *directory = i < used ? (entries[i].kind == 1 ? entries[i].directory : NULL) : opening;
        if (directory == NULL) continue;
        size_t length = strlen(directory);
        const char *leaf = path + length;
        found = strncmp(path, directory, length) == 0 && *leaf != 0 && strchr(leaf, '/') == NULL
            && strcmp(leaf, ".") != 0 && strcmp(leaf, "..") != 0;
    }
    pthread_mutex_unlock(&lock);
    return found;
}

static _Thread_local const char *opening;

static int vfs_open(sqlite3_vfs *self, sqlite3_filename name, sqlite3_file *file, int flags, int *out) {
    (void)self;
    /* With SQLITE_TEMP_STORE=3 no temporary file is asked for; one without a name would
     * otherwise land outside the directory. */
    if (!allowed(name, opening)) {
        file->pMethods = NULL;
        return SQLITE_CANTOPEN;
    }
    return base->xOpen(base, name, file, flags, out);
}

static int vfs_delete(sqlite3_vfs *self, const char *name, int sync) {
    (void)self;
    if (!allowed(name, opening)) return SQLITE_IOERR_DELETE;
    return base->xDelete(base, name, sync);
}

static int vfs_access(sqlite3_vfs *self, const char *name, int flags, int *out) {
    (void)self;
    if (!allowed(name, opening)) {
        *out = 0;
        return SQLITE_OK;
    }
    return base->xAccess(base, name, flags, out);
}

static int vfs_full_pathname(sqlite3_vfs *self, const char *name, int size, char *out) {
    (void)self;
    /* The shim gives SQLite absolute names, in the directory it was given. */
    if (!allowed(name, opening)) return SQLITE_CANTOPEN;
    size_t length = strlen(name);
    if (length + 1 > (size_t)size) return SQLITE_CANTOPEN;
    memcpy(out, name, length + 1);
    return SQLITE_OK;
}

static void *vfs_dl_open(sqlite3_vfs *self, const char *name) {
    (void)self;
    (void)name;
    return NULL;
}

static pthread_once_t registered = PTHREAD_ONCE_INIT;
static int registration = SQLITE_ERROR;

static void register_vfs(void) {
    if (sqlite3_initialize() != SQLITE_OK) return;
    base = sqlite3_vfs_find("unix");
    if (base == NULL) return;
    vfs = *base;
    vfs.zName = "witchy-dir";
    vfs.pAppData = NULL;
    vfs.xOpen = vfs_open;
    vfs.xDelete = vfs_delete;
    vfs.xAccess = vfs_access;
    vfs.xFullPathname = vfs_full_pathname;
    vfs.xDlOpen = vfs_dl_open;
    registration = sqlite3_vfs_register(&vfs, 0);
}

/* ---- Connections ------------------------------------------------------- */

/* The path of the directory `fd` names, with a trailing slash, or NULL. */
static char *directory_path(int fd) {
    char path[PATH_MAX + 2];
#if defined(__APPLE__)
    if (fcntl(fd, F_GETPATH, path) != 0) return NULL;
#else
    char link[64];
    snprintf(link, sizeof link, "/proc/self/fd/%d", fd);
    ssize_t linked = readlink(link, path, PATH_MAX);
    if (linked <= 0) return NULL;
    path[linked] = 0;
#endif
    size_t length = strlen(path);
    if (length == 0 || path[0] != '/') return NULL;
    if (path[length - 1] != '/') {
        path[length] = '/';
        path[length + 1] = 0;
    }
    return strdup(path);
}

/* Open (`create`: or create) the database `name`, one file name, in `dir`. */
static uint64_t open_in(uint64_t dir, const uint8_t *name, uint64_t length, int flags, int writable) {
    pthread_once(&registered, register_vfs);
    if (registration != SQLITE_OK) return fail(SQLITE_ERROR);
    if (length == 0 || length > 255 || memchr(name, '/', length) || memchr(name, 0, length)
        || (length == 1 && name[0] == '.') || (length == 2 && name[0] == '.' && name[1] == '.')) {
        return fail(REFUSED_NAME);
    }
    int64_t fd = witchy_dir_descriptor(dir, writable);
    if (fd < 0) return fail(REFUSED_DIRECTORY);
    char *directory = directory_path((int)fd);
    close((int)fd);
    if (directory == NULL) return fail(REFUSED_DIRECTORY);
    size_t prefix = strlen(directory);
    char *path = malloc(prefix + length + 1);
    if (path == NULL) {
        free(directory);
        return fail(SQLITE_NOMEM);
    }
    memcpy(path, directory, prefix);
    memcpy(path + prefix, name, length);
    path[prefix + length] = 0;
    sqlite3 *db = NULL;
    opening = directory;
    int status = sqlite3_open_v2(path, &db, flags | SQLITE_OPEN_NOFOLLOW | SQLITE_OPEN_EXRESCODE, "witchy-dir");
    opening = NULL;
    free(path);
    if (status != SQLITE_OK) {
        sqlite3_close_v2(db);
        free(directory);
        return fail((uint64_t)status);
    }
    /* No ATTACH: another database would be a file the VFS has not seen named. */
    sqlite3_limit(db, SQLITE_LIMIT_ATTACHED, 0);
    sqlite3_db_config(db, SQLITE_DBCONFIG_DEFENSIVE, 1, NULL);
    sqlite3_db_config(db, SQLITE_DBCONFIG_TRUSTED_SCHEMA, 0, NULL);
    uint64_t handle = issue(1, db, 0, directory);
    if (handle == 0) {
        sqlite3_close_v2(db);
        free(directory);
        return fail(SQLITE_NOMEM);
    }
    return handle;
}

uint64_t witchy_sqlite3_open(uint64_t dir, const uint8_t *name, uint64_t length) {
    return open_in(dir, name, length, SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE, 1);
}

uint64_t witchy_sqlite3_open_existing(uint64_t dir, const uint8_t *name, uint64_t length) {
    return open_in(dir, name, length, SQLITE_OPEN_READWRITE, 1);
}

uint64_t witchy_sqlite3_open_read(uint64_t dir, const uint8_t *name, uint64_t length) {
    return open_in(dir, name, length, SQLITE_OPEN_READONLY, 0);
}

/* Close a connection and finalize what statements of it are left. */
uint64_t witchy_sqlite3_close(uint64_t handle) {
    pthread_mutex_lock(&lock);
    Entry *entry = find(handle, 1);
    if (entry == NULL) {
        pthread_mutex_unlock(&lock);
        return REFUSED_HANDLE;
    }
    uint32_t index = (uint32_t)handle;
    for (uint32_t i = 0; i < used; i++) {
        if (entries[i].kind == 2 && entries[i].owner == index) {
            sqlite3_finalize(entries[i].pointer);
            entries[i].kind = 0;
            entries[i].pointer = NULL;
        }
    }
    sqlite3 *db = entry->pointer;
    char *directory = entry->directory;
    entry->kind = 0;
    entry->pointer = NULL;
    entry->directory = NULL;
    pthread_mutex_unlock(&lock);
    int status = sqlite3_close_v2(db);
    free(directory);
    return (uint64_t)status;
}

/* Run SQL with no results: one or more statements. */
uint64_t witchy_sqlite3_execute(uint64_t handle, const uint8_t *sql, uint64_t length) {
    sqlite3 *db = pointer_of(handle, 1);
    if (db == NULL) return REFUSED_HANDLE;
    char *text = malloc(length + 1);
    if (text == NULL) return SQLITE_NOMEM;
    memcpy(text, sql, length);
    text[length] = 0;
    int status = sqlite3_exec(db, text, NULL, NULL, NULL);
    free(text);
    return (uint64_t)status;
}

uint64_t witchy_sqlite3_changes(uint64_t handle) {
    sqlite3 *db = pointer_of(handle, 1);
    return db ? (uint64_t)sqlite3_changes64(db) : 0;
}

uint64_t witchy_sqlite3_last_insert_rowid(uint64_t handle) {
    sqlite3 *db = pointer_of(handle, 1);
    return db ? (uint64_t)sqlite3_last_insert_rowid(db) : 0;
}

/* The connection's last error message, copied into `out`; its full length. */
uint64_t witchy_sqlite3_message(uint64_t handle, uint8_t *out, uint64_t capacity) {
    sqlite3 *db = pointer_of(handle, 1);
    const char *message = db ? sqlite3_errmsg(db) : "not an open database";
    size_t length = strlen(message);
    memcpy(out, message, length < capacity ? length : capacity);
    return length;
}

/* ---- Statements -------------------------------------------------------- */

uint64_t witchy_sqlite3_prepare(uint64_t connection, const uint8_t *sql, uint64_t length) {
    sqlite3 *db = pointer_of(connection, 1);
    if (db == NULL) return fail(REFUSED_HANDLE);
    if (length > INT_MAX) return fail(SQLITE_TOOBIG);
    sqlite3_stmt *statement = NULL;
    const char *tail = NULL;
    int status = sqlite3_prepare_v2(db, (const char *)sql, (int)length, &statement, &tail);
    if (status != SQLITE_OK) return fail((uint64_t)status);
    if (statement == NULL) return fail(SQLITE_MISUSE);
    /* One statement: what follows it is only space. */
    for (const char *rest = tail; rest < (const char *)sql + length; rest++) {
        if (*rest != ' ' && *rest != '\n' && *rest != '\t' && *rest != '\r' && *rest != ';') {
            sqlite3_finalize(statement);
            return fail(SQLITE_MISUSE);
        }
    }
    uint64_t handle = issue(2, statement, (uint32_t)connection, NULL);
    if (handle == 0) {
        sqlite3_finalize(statement);
        return fail(SQLITE_NOMEM);
    }
    return handle;
}

uint64_t witchy_sqlite3_finalize(uint64_t handle) {
    pthread_mutex_lock(&lock);
    Entry *entry = find(handle, 2);
    if (entry == NULL) {
        pthread_mutex_unlock(&lock);
        return REFUSED_HANDLE;
    }
    sqlite3_stmt *statement = entry->pointer;
    entry->kind = 0;
    entry->pointer = NULL;
    pthread_mutex_unlock(&lock);
    return (uint64_t)sqlite3_finalize(statement);
}

/* SQLITE_ROW (100), SQLITE_DONE (101) or an error code. */
uint64_t witchy_sqlite3_step(uint64_t handle) {
    sqlite3_stmt *statement = pointer_of(handle, 2);
    return statement ? (uint64_t)sqlite3_step(statement) : REFUSED_HANDLE;
}

uint64_t witchy_sqlite3_reset(uint64_t handle) {
    sqlite3_stmt *statement = pointer_of(handle, 2);
    if (statement == NULL) return REFUSED_HANDLE;
    sqlite3_clear_bindings(statement);
    return (uint64_t)sqlite3_reset(statement);
}

/* Parameters count from 1, as in SQL (`?1`). */
uint64_t witchy_sqlite3_bind_i64(uint64_t handle, uint64_t index, int64_t value) {
    sqlite3_stmt *statement = pointer_of(handle, 2);
    if (statement == NULL) return REFUSED_HANDLE;
    if (index > INT_MAX) return SQLITE_RANGE;
    return (uint64_t)sqlite3_bind_int64(statement, (int)index, value);
}

uint64_t witchy_sqlite3_bind_null(uint64_t handle, uint64_t index) {
    sqlite3_stmt *statement = pointer_of(handle, 2);
    if (statement == NULL) return REFUSED_HANDLE;
    if (index > INT_MAX) return SQLITE_RANGE;
    return (uint64_t)sqlite3_bind_null(statement, (int)index);
}

uint64_t witchy_sqlite3_bind_text(uint64_t handle, uint64_t index, const uint8_t *text, uint64_t length) {
    sqlite3_stmt *statement = pointer_of(handle, 2);
    if (statement == NULL) return REFUSED_HANDLE;
    if (index > INT_MAX) return SQLITE_RANGE;
    return (uint64_t)sqlite3_bind_text64(statement, (int)index, (const char *)text, length, SQLITE_TRANSIENT, SQLITE_UTF8);
}

uint64_t witchy_sqlite3_bind_blob(uint64_t handle, uint64_t index, const uint8_t *bytes, uint64_t length) {
    sqlite3_stmt *statement = pointer_of(handle, 2);
    if (statement == NULL) return REFUSED_HANDLE;
    if (index > INT_MAX) return SQLITE_RANGE;
    /* A null address binds NULL: an empty blob is still a blob. */
    static const uint8_t empty = 0;
    return (uint64_t)sqlite3_bind_blob64(statement, (int)index, length ? (const void *)bytes : &empty, length, SQLITE_TRANSIENT);
}

uint64_t witchy_sqlite3_column_count(uint64_t handle) {
    sqlite3_stmt *statement = pointer_of(handle, 2);
    return statement ? (uint64_t)sqlite3_column_count(statement) : 0;
}

/* 1 integer, 2 float, 3 text, 4 blob, 5 null; 0 for a refused handle or column. */
uint64_t witchy_sqlite3_column_type(uint64_t handle, uint64_t column) {
    sqlite3_stmt *statement = pointer_of(handle, 2);
    if (statement == NULL || column >= (uint64_t)sqlite3_column_count(statement)) return 0;
    return (uint64_t)sqlite3_column_type(statement, (int)column);
}

int64_t witchy_sqlite3_column_i64(uint64_t handle, uint64_t column) {
    sqlite3_stmt *statement = pointer_of(handle, 2);
    if (statement == NULL || column >= (uint64_t)sqlite3_column_count(statement)) return 0;
    return sqlite3_column_int64(statement, (int)column);
}

/* A text or blob column: copied into `out` as far as it fits; its full length. */
uint64_t witchy_sqlite3_column_bytes(uint64_t handle, uint64_t column, uint8_t *out, uint64_t capacity) {
    sqlite3_stmt *statement = pointer_of(handle, 2);
    if (statement == NULL || column >= (uint64_t)sqlite3_column_count(statement)) return 0;
    const void *bytes = sqlite3_column_type(statement, (int)column) == SQLITE_TEXT
        ? (const void *)sqlite3_column_text(statement, (int)column)
        : sqlite3_column_blob(statement, (int)column);
    uint64_t length = (uint64_t)sqlite3_column_bytes(statement, (int)column);
    if (bytes != NULL && capacity != 0) memcpy(out, bytes, length < capacity ? length : capacity);
    return length;
}

/* How many parameters a statement has: the largest index. */
uint64_t witchy_sqlite3_parameter_count(uint64_t handle) {
    sqlite3_stmt *statement = pointer_of(handle, 2);
    return statement ? (uint64_t)sqlite3_bind_parameter_count(statement) : 0;
}

/* A parameter's name with its prefix (`:name`), copied into `out` as far as it fits; its full
 * length, or 0 for a nameless (`?`) parameter or a refused handle or index. */
uint64_t witchy_sqlite3_parameter_name(uint64_t handle, uint64_t index, uint8_t *out, uint64_t capacity) {
    sqlite3_stmt *statement = pointer_of(handle, 2);
    if (statement == NULL || index == 0 || index > INT_MAX) return 0;
    const char *name = sqlite3_bind_parameter_name(statement, (int)index);
    if (name == NULL) return 0;
    size_t length = strlen(name);
    if (capacity != 0) memcpy(out, name, length < capacity ? length : capacity);
    return length;
}

/* Wait up to `milliseconds` for another connection's lock before answering SQLITE_BUSY. */
uint64_t witchy_sqlite3_busy_timeout(uint64_t handle, uint64_t milliseconds) {
    sqlite3 *db = pointer_of(handle, 1);
    if (db == NULL) return REFUSED_HANDLE;
    return (uint64_t)sqlite3_busy_timeout(db, milliseconds > INT_MAX ? INT_MAX : (int)milliseconds);
}

/* 1 when no transaction is open, 0 inside one or for a refused handle. */
uint64_t witchy_sqlite3_read_only(uint64_t handle) {
    sqlite3_stmt *statement = pointer_of(handle, 2);
    return statement ? (uint64_t)sqlite3_stmt_readonly(statement) : 0;
}

uint64_t witchy_sqlite3_autocommit(uint64_t handle) {
    sqlite3 *db = pointer_of(handle, 1);
    return db ? (uint64_t)sqlite3_get_autocommit(db) : 0;
}
