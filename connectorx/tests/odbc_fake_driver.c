/* A minimal ODBC driver for behavior that PostgreSQL's driver does not show.
 * Every query returns one text value. Words in the query select the behavior:
 *   no_total       report SQL_NO_TOTAL and never split a UTF-8 character
 *   padded         as no_total, but also clear the unused end of the buffer
 *   whole_chars    report the length, but never split a UTF-8 character
 *   short_chunk    report the length, but end a chunk more than a character early
 *   disconnect     fail to disconnect
 *   exec_error     fail to execute
 *   another_result, row_count, late_error, no_function
 *                  what SQLMoreResults reports after the value
 *   row_count_error, row_count_warning, row_count_mixed
 *                  a row count with an error, a warning, or a warning and then an error
 *   fetch_error, fetch_warning
 *                  a row with an error or a warning */
#include <sql.h>
#include <sqlext.h>
#include <stdlib.h>
#include <string.h>

static char query[256], value[1024];
static size_t position;
static int fetched, more_calls;

static int has(const char *word) { return strstr(query, word) != NULL; }

SQLRETURN SQLAllocHandle(SQLSMALLINT type, SQLHANDLE in, SQLHANDLE *out) {
    *out = malloc(1);
    return SQL_SUCCESS;
}
SQLRETURN SQLFreeHandle(SQLSMALLINT type, SQLHANDLE handle) {
    free(handle);
    return SQL_SUCCESS;
}
SQLRETURN SQLSetEnvAttr(SQLHENV h, SQLINTEGER a, SQLPOINTER v, SQLINTEGER n) { return SQL_SUCCESS; }
SQLRETURN SQLSetConnectAttr(SQLHDBC h, SQLINTEGER a, SQLPOINTER v, SQLINTEGER n) { return SQL_SUCCESS; }
SQLRETURN SQLSetStmtAttr(SQLHSTMT h, SQLINTEGER a, SQLPOINTER v, SQLINTEGER n) { return SQL_SUCCESS; }
SQLRETURN SQLGetStmtAttr(SQLHSTMT h, SQLINTEGER a, SQLPOINTER v, SQLINTEGER n, SQLINTEGER *out) {
    if (v) *(void **)v = NULL;
    return SQL_SUCCESS;
}
SQLRETURN SQLGetInfo(SQLHDBC h, SQLUSMALLINT t, SQLPOINTER v, SQLSMALLINT n, SQLSMALLINT *out) {
    if (v && n > 0) memset(v, 0, n);
    if (out) *out = 0;
    return SQL_SUCCESS;
}
SQLRETURN SQLDriverConnect(SQLHDBC h, SQLHWND w, SQLCHAR *in, SQLSMALLINT n, SQLCHAR *out,
                           SQLSMALLINT max, SQLSMALLINT *len, SQLUSMALLINT completion) {
    if (len) *len = 0;
    return SQL_SUCCESS;
}
SQLRETURN SQLDisconnect(SQLHDBC h) { return has("disconnect") ? SQL_ERROR : SQL_SUCCESS; }
SQLRETURN SQLEndTran(SQLSMALLINT t, SQLHANDLE h, SQLSMALLINT c) { return SQL_SUCCESS; }
SQLRETURN SQLFreeStmt(SQLHSTMT h, SQLUSMALLINT option) { return SQL_SUCCESS; }

SQLRETURN SQLExecDirect(SQLHSTMT h, SQLCHAR *sql, SQLINTEGER n) {
    size_t len = n == SQL_NTS ? strlen((char *)sql) : (size_t)n;
    if (len >= sizeof query) return SQL_ERROR;
    memcpy(query, sql, len);
    query[len] = 0;
    /* 601 bytes, so that a 256-byte chunk ends inside a character. */
    strcpy(value, "x");
    for (int i = 0; i < 300; i++) strcat(value, "\xc3\xa9");
    position = fetched = more_calls = 0;
    return has("exec_error") ? SQL_ERROR : SQL_SUCCESS;
}
SQLRETURN SQLNumResultCols(SQLHSTMT h, SQLSMALLINT *n) {
    *n = more_calls && has("row_count") ? 0 : 1;
    return SQL_SUCCESS;
}
SQLRETURN SQLDescribeCol(SQLHSTMT h, SQLUSMALLINT i, SQLCHAR *name, SQLSMALLINT max, SQLSMALLINT *len,
                         SQLSMALLINT *type, SQLULEN *size, SQLSMALLINT *digits, SQLSMALLINT *nullable) {
    if (name && max > 1) strcpy((char *)name, "c");
    if (len) *len = 1;
    *type = SQL_LONGVARCHAR;
    *size = 0;
    *digits = 0;
    *nullable = SQL_NULLABLE;
    return SQL_SUCCESS;
}
SQLRETURN SQLFetch(SQLHSTMT h) {
    if (fetched++) return SQL_NO_DATA;
    return has("fetch_") ? SQL_SUCCESS_WITH_INFO : SQL_SUCCESS;
}

SQLRETURN SQLGetData(SQLHSTMT h, SQLUSMALLINT i, SQLSMALLINT type, SQLPOINTER out, SQLLEN size,
                     SQLLEN *indicator) {
    size_t left = strlen(value) - position, n = size - 1;
    int last = left <= n, no_total = has("no_total") || has("padded");
    if (last) n = left;
    else if (has("short_chunk")) n -= 9;
    else if (no_total || has("whole_chars"))
        while (((unsigned char)value[position + n] & 0xC0) == 0x80) n--;
    if (has("padded")) memset(out, 0, size);
    memcpy(out, value + position, n);
    ((char *)out)[n] = 0;
    position += n;
    *indicator = !last && no_total ? SQL_NO_TOTAL : (SQLLEN)left;
    return last ? SQL_SUCCESS : SQL_SUCCESS_WITH_INFO;
}
SQLRETURN SQLMoreResults(SQLHSTMT h) {
    if (has("late_error") || has("no_function")) return SQL_ERROR;
    if (more_calls++) return SQL_NO_DATA;
    if (has("row_count_")) return SQL_SUCCESS_WITH_INFO;
    return has("another_result") || has("row_count") ? SQL_SUCCESS : SQL_NO_DATA;
}

static SQLRETURN diagnostic(SQLSMALLINT record, SQLCHAR *state, SQLINTEGER *native, SQLCHAR *message,
                            SQLSMALLINT max, SQLSMALLINT *len) {
    const char *text = "login of sentinel_user failed";
    int warning = has("_warning") || (has("row_count_mixed") && record == 1);
    if (record > (has("row_count_mixed") ? 2 : 1)) return SQL_NO_DATA;
    if (state) strcpy((char *)state, warning ? "01000" : has("no_function") ? "IM001" : "HY000");
    if (native) *native = 7;
    if (message && max > 0) {
        strncpy((char *)message, text, max - 1);
        message[max - 1] = 0;
    }
    if (len) *len = (SQLSMALLINT)strlen(text);
    return SQL_SUCCESS;
}
SQLRETURN SQLGetDiagRec(SQLSMALLINT t, SQLHANDLE h, SQLSMALLINT record, SQLCHAR *state,
                        SQLINTEGER *native, SQLCHAR *message, SQLSMALLINT max, SQLSMALLINT *len) {
    return diagnostic(record, state, native, message, max, len);
}
SQLRETURN SQLGetDiagField(SQLSMALLINT t, SQLHANDLE h, SQLSMALLINT record, SQLSMALLINT field,
                          SQLPOINTER v, SQLSMALLINT max, SQLSMALLINT *len) {
    int records = has("row_count_mixed") ? 2 : 1;
    if (record > records) return SQL_NO_DATA;
    if (field == SQL_DIAG_NUMBER) *(SQLINTEGER *)v = records;
    else if (v && max > 0) *(char *)v = 0;
    if (len) *len = 0;
    return SQL_SUCCESS;
}
