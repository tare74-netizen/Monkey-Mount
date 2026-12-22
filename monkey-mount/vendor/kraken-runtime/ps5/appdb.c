/* One parameterized statement on an existing SQLite database (app.db's snd0info, register.rs
 * set_snd0info). Port of ShadowMountPlus sm_appdb.c: read-write open (never create), a busy
 * timeout since the system holds app.db open, ?1 bound as text. */
#include <stdio.h>
#include "sqlite3.h"

/* Returns the rows changed, or -1 with sqlite's message in err. */
int km_sqlite_exec1(const char *path, const char *sql, const char *arg, char *err, size_t errlen) {
    sqlite3 *db = NULL;
    sqlite3_stmt *st = NULL;
    int ret = -1;
    if (errlen)
        err[0] = '\0';
    int rc = sqlite3_open_v2(path, &db, SQLITE_OPEN_READWRITE, NULL);
    if (rc == SQLITE_OK) {
        sqlite3_busy_timeout(db, 3000);
        rc = sqlite3_prepare_v2(db, sql, -1, &st, NULL);
    }
    if (rc == SQLITE_OK)
        rc = sqlite3_bind_text(st, 1, arg, -1, SQLITE_TRANSIENT);
    if (rc == SQLITE_OK) {
        rc = sqlite3_step(st);
        if (rc == SQLITE_DONE)
            ret = sqlite3_changes(db);
    }
    if (ret < 0 && errlen)
        snprintf(err, errlen, "%s (%d)", db ? sqlite3_errmsg(db) : "out of memory", rc);
    sqlite3_finalize(st);
    sqlite3_close(db);
    return ret;
}


/* MONKEY_HOME_UNINSTALL_V1: read-only title presence, including visible icon rows
 * without a corresponding app directory. No raw-byte search, no DB writes. */
#include <string.h>
#include <strings.h>
int km_home_presence(const char *path, const char *tid, int *any, int *visible) {
    sqlite3 *db = NULL;
    sqlite3_stmt *tables = NULL, *cols = NULL, *rows = NULL;
    char *sql = NULL;
    int ret = -1, table_count = 0, icon_tables = 0, rc;
    *any = *visible = 0;
    if (sqlite3_open_v2(path, &db, SQLITE_OPEN_READONLY, NULL) != SQLITE_OK) goto done;
    sqlite3_busy_timeout(db, 1000);
    if (sqlite3_exec(db, "BEGIN", NULL, NULL, NULL) != SQLITE_OK) goto done;
    if (sqlite3_prepare_v2(db, "SELECT name FROM sqlite_master WHERE type='table'", -1, &tables, NULL) != SQLITE_OK) goto done;
    while ((rc = sqlite3_step(tables)) == SQLITE_ROW) {
        const char *name = (const char *)sqlite3_column_text(tables, 0);
        int has_title = 0, has_visible = 0, cr;
        if (!name) goto done;
        sql = sqlite3_mprintf("PRAGMA table_info(\"%w\")", name);
        if (!sql || sqlite3_prepare_v2(db, sql, -1, &cols, NULL) != SQLITE_OK) goto done;
        sqlite3_free(sql); sql = NULL;
        while ((cr = sqlite3_step(cols)) == SQLITE_ROW) {
            const char *col = (const char *)sqlite3_column_text(cols, 1);
            if (!col) goto done;
            if (!strcasecmp(col, "titleId")) has_title = 1;
            if (!strcasecmp(col, "visible")) has_visible = 1;
        }
        sqlite3_finalize(cols); cols = NULL;
        if (cr != SQLITE_DONE) goto done;
        if (!has_title) continue;
        ++table_count;
        if (has_visible) ++icon_tables;
        sql = sqlite3_mprintf(has_visible ?
            "SELECT COUNT(*), COALESCE(SUM(visible <> 0),0) FROM \"%w\" WHERE titleId=?1" :
            "SELECT COUNT(*),0 FROM \"%w\" WHERE titleId=?1", name);
        if (!sql || sqlite3_prepare_v2(db, sql, -1, &rows, NULL) != SQLITE_OK) goto done;
        sqlite3_free(sql); sql = NULL;
        if (sqlite3_bind_text(rows, 1, tid, -1, SQLITE_TRANSIENT) != SQLITE_OK || sqlite3_step(rows) != SQLITE_ROW) goto done;
        if (sqlite3_column_int64(rows, 0) > 0) *any = 1;
        if (sqlite3_column_int64(rows, 1) > 0) *visible = 1;
        if (sqlite3_step(rows) != SQLITE_DONE) goto done;
        sqlite3_finalize(rows); rows = NULL;
    }
    if (rc == SQLITE_DONE && table_count > 0 && icon_tables > 0) ret = 0;
done:
    sqlite3_free(sql);
    sqlite3_finalize(rows); sqlite3_finalize(cols); sqlite3_finalize(tables);
    sqlite3_close(db);
    return ret;
}


/* Read only: appinfo.db _org_path, not the app.db icon tables. 1 found,
 * 0 absent, -1 unreadable or ambiguous. Never truncate a recorded path. */
int km_home_org_path(const char *path, const char *tid, char *out, size_t cap) {
    sqlite3 *db = NULL;
    sqlite3_stmt *st = NULL;
    int ret = -1;
    if (!out || !cap) return -1;
    out[0] = '\0';
    if (sqlite3_open_v2(path, &db, SQLITE_OPEN_READONLY, NULL) != SQLITE_OK) goto done;
    sqlite3_busy_timeout(db, 1000);
    if (sqlite3_prepare_v2(db, "SELECT DISTINCT val FROM tbl_appinfo WHERE titleId=?1 AND key='_org_path'", -1, &st, NULL) != SQLITE_OK) goto done;
    if (sqlite3_bind_text(st, 1, tid, -1, SQLITE_TRANSIENT) != SQLITE_OK) goto done;
    int rc = sqlite3_step(st);
    if (rc == SQLITE_DONE) { ret = 0; goto done; }
    if (rc != SQLITE_ROW) goto done;
    const unsigned char *value = sqlite3_column_text(st, 0);
    int len = sqlite3_column_bytes(st, 0);
    if (!value || len < 0 || (size_t)len >= cap || memchr(value, 0, (size_t)len)) goto done;
    memcpy(out, value, (size_t)len);
    out[len] = '\0';
    if (sqlite3_step(st) == SQLITE_DONE) ret = 1;
done:
    sqlite3_finalize(st);
    sqlite3_close(db);
    if (ret < 0) out[0] = '\0';
    return ret;
}
