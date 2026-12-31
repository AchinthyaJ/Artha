/*
 * Artha Standard Library — Windows Native Time, Env & Process Shim (artha_proc_windows.c)
 *
 * Hardened Step 4B.1 implementation using pure Win32 Unicode (*W) APIs:
 *   - Process-tree containment via Job Objects (JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE).
 *     Children are created CREATE_SUSPENDED, assigned to their Job Object before
 *     resuming, so no grandchild can escape. kill_group calls TerminateJobObject
 *     and NEVER silently falls back to TerminateProcess on only the immediate child.
 *     If Job Object creation/assignment fails, spawn fails explicitly and cleans up.
 *   - Restricted handle inheritance via PROC_THREAD_ATTRIBUTE_HANDLE_LIST +
 *     EXTENDED_STARTUPINFO_PRESENT (safe under concurrent multi-threaded spawns).
 *   - Exact Microsoft CommandLineToArgvW inverse quoting (never cmd.exe); rejects
 *     quotes in executable path and sorts custom Unicode environment blocks
 *     case-insensitively with CompareStringOrdinal as required by CreateProcessW.
 *   - Deadlock-free simultaneous stdout/stderr draining via PeekNamedPipe.
 *   - ArthaResource(ARTHA_RES_PROCESS) holds an owned ArthaWinProc* containing
 *     both hProcess and hJob; must be closed via artha_proc_close_res.
 */

#ifdef _WIN32

#ifndef _WIN32_WINNT
#define _WIN32_WINNT 0x0602
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif

#include "artha_sys.h"

#include <windows.h>
#include <shellapi.h>
#include <limits.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <wchar.h>

typedef struct ArthaWinProc {
    HANDLE process;
    HANDLE job;
    DWORD pid;
} ArthaWinProc;

static int32_t winerr_to_proc_code(DWORD err) {
    switch (err) {
        case ERROR_SUCCESS: return ARTHA_OK;
        case ERROR_FILE_NOT_FOUND:
        case ERROR_PATH_NOT_FOUND:
        case ERROR_ENVVAR_NOT_FOUND:
            return ARTHA_ERR_NOT_FOUND;
        case ERROR_ACCESS_DENIED:
        case ERROR_PRIVILEGE_NOT_HELD:
            return ARTHA_ERR_PERM;
        case ERROR_DIRECTORY:
            return ARTHA_ERR_NOT_DIR;
        case ERROR_INVALID_PARAMETER:
        case ERROR_INVALID_NAME:
        case ERROR_INVALID_HANDLE:
        case ERROR_BAD_PATHNAME:
        case ERROR_FILENAME_EXCED_RANGE:
            return ARTHA_ERR_INVALID;
        case ERROR_NOT_ENOUGH_MEMORY:
        case ERROR_OUTOFMEMORY:
            return ARTHA_ERR_OOM;
        case ERROR_INSUFFICIENT_BUFFER:
        case ERROR_MORE_DATA:
            return ARTHA_ERR_TOO_LARGE;
        case ERROR_NOT_SUPPORTED:
            return ARTHA_ERR_UNSUPPORTED;
        case WAIT_TIMEOUT:
            return ARTHA_ERR_TIMEOUT;
        default:
            return ARTHA_ERR_IO;
    }
}

static void reset_res(ArthaResource *r) {
    if (r) {
        r->raw = ARTHA_INVALID_HANDLE_VALUE;
        r->kind = ARTHA_RES_NONE;
        r->flags = ARTHA_RES_BORROWED;
    }
}

static WCHAR *utf8_to_wide_proc(const uint8_t *src, size_t len, int normalize_path, int32_t *out_err) {
    if ((!src && len > 0) || len >= (size_t)INT_MAX / 2) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return NULL;
    }
    for (size_t i = 0; i < len; i++) {
        if (src[i] == 0) {
            if (out_err) *out_err = ARTHA_ERR_INVALID;
            return NULL;
        }
    }
    if (len == 0) {
        WCHAR *e = (WCHAR *)malloc(sizeof(WCHAR));
        if (!e) { if (out_err) *out_err = ARTHA_ERR_OOM; return NULL; }
        e[0] = L'\0';
        return e;
    }
    int wlen = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, (const char *)src, (int)len, NULL, 0);
    if (wlen <= 0) { if (out_err) *out_err = ARTHA_ERR_INVALID; return NULL; }
    WCHAR *w = (WCHAR *)malloc(((size_t)wlen + 1) * sizeof(WCHAR));
    if (!w) { if (out_err) *out_err = ARTHA_ERR_OOM; return NULL; }
    if (MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, (const char *)src, (int)len, w, wlen) <= 0) {
        free(w);
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return NULL;
    }
    w[wlen] = L'\0';

    if (normalize_path && !(wlen >= 4 && w[0] == L'\\' && w[1] == L'\\' && w[2] == L'?' && w[3] == L'\\')) {
        for (int i = 0; i < wlen; i++) {
            if (w[i] == L'/') w[i] = L'\\';
        }
        if (wlen >= 240 && wlen >= 3 && w[1] == L':' && w[2] == L'\\') {
            WCHAR *ext = (WCHAR *)malloc(((size_t)wlen + 5) * sizeof(WCHAR));
            if (ext) {
                memcpy(ext, L"\\\\?\\", 4 * sizeof(WCHAR));
                memcpy(ext + 4, w, (size_t)wlen * sizeof(WCHAR));
                ext[4 + wlen] = L'\0';
                free(w);
                return ext;
            }
        }
    }
    return w;
}

static int32_t wide_to_utf8_proc(const WCHAR *w, size_t wlen, uint8_t *buf, size_t cap, size_t *out_len) {
    if (wlen == 0) {
        if (out_len) *out_len = 0;
        return ARTHA_OK;
    }
    int n = WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, w, (int)wlen, NULL, 0, NULL, NULL);
    if (n <= 0) return ARTHA_ERR_INVALID;
    if (out_len) *out_len = (size_t)n;
    if ((size_t)n > cap) return ARTHA_ERR_TOO_LARGE;
    if (!buf) return ARTHA_ERR_INVALID;
    if (WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, w, (int)wlen, (char *)buf, n, NULL, NULL) <= 0) {
        return ARTHA_ERR_IO;
    }
    return ARTHA_OK;
}

/* ---- Time ---- */

int32_t artha_time_monotonic_ns(uint64_t *out_ns) {
    if (!out_ns) return ARTHA_ERR_INVALID;
    static LARGE_INTEGER freq = {0};
    if (freq.QuadPart == 0) {
        if (!QueryPerformanceFrequency(&freq) || freq.QuadPart <= 0) {
            return ARTHA_ERR_IO;
        }
    }
    LARGE_INTEGER counter;
    if (!QueryPerformanceCounter(&counter) || counter.QuadPart < 0) {
        return ARTHA_ERR_IO;
    }
    uint64_t c = (uint64_t)counter.QuadPart;
    uint64_t f = (uint64_t)freq.QuadPart;
    uint64_t q = c / f;
    uint64_t r = c % f;
    *out_ns = q * 1000000000ULL + (r * 1000000000ULL) / f;
    return ARTHA_OK;
}

int32_t artha_time_realtime_ns(int64_t *out_sec, int64_t *out_nsec) {
    if (!out_sec || !out_nsec) return ARTHA_ERR_INVALID;
    FILETIME ft;
    GetSystemTimePreciseAsFileTime(&ft);
    ULARGE_INTEGER ui;
    ui.LowPart = ft.dwLowDateTime;
    ui.HighPart = ft.dwHighDateTime;
    const uint64_t EPOCH_DIFF = 116444736000000000ULL;
    const uint64_t TICKS_PER_SEC = 10000000ULL;
    if (ui.QuadPart >= EPOCH_DIFF) {
        uint64_t d = ui.QuadPart - EPOCH_DIFF;
        *out_sec = (int64_t)(d / TICKS_PER_SEC);
        *out_nsec = (int64_t)((d % TICKS_PER_SEC) * 100ULL);
    } else {
        uint64_t d = EPOCH_DIFF - ui.QuadPart;
        uint64_t sec = d / TICKS_PER_SEC;
        uint64_t rem = d % TICKS_PER_SEC;
        if (rem == 0) {
            *out_sec = -(int64_t)sec;
            *out_nsec = 0;
        } else {
            *out_sec = -(int64_t)(sec + 1);
            *out_nsec = (int64_t)((TICKS_PER_SEC - rem) * 100ULL);
        }
    }
    return ARTHA_OK;
}

int32_t artha_time_sleep_ns(uint64_t ns) {
    if (ns == 0) return ARTHA_OK;
    uint64_t ms = (ns + 999999ULL) / 1000000ULL;
    while (ms > 0) {
        DWORD chunk = (ms > 0xFFFFFFF0ULL) ? 0xFFFFFFF0u : (DWORD)ms;
        Sleep(chunk);
        ms -= chunk;
    }
    return ARTHA_OK;
}

/* Howard Hinnant civil-from-days / days-from-civil (exact proleptic Gregorian) */
int32_t artha_time_epoch_to_utc(int64_t epoch_sec, ArthaDateTime *out) {
    if (!out) return ARTHA_ERR_INVALID;
    int64_t days = epoch_sec / 86400;
    int64_t rem = epoch_sec % 86400;
    if (rem < 0) {
        rem += 86400;
        days -= 1;
    }
    int64_t z = days + 719468;
    int64_t era = (z >= 0 ? z : z - 146096) / 146097;
    uint64_t doe = (uint64_t)(z - era * 146097);
    uint64_t yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    int64_t y = (int64_t)yoe + era * 400;
    uint64_t doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    uint64_t mp = (5 * doy + 2) / 153;
    uint64_t d = doy - (153 * mp + 2) / 5 + 1;
    uint64_t m = mp + (mp < 10 ? 3 : -9);
    y += (m <= 2);

    int64_t is_leap = (y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)) ? 1 : 0;
    static const int32_t mdays[12] = {0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334};
    int32_t yearday = mdays[m - 1] + (int32_t)d + (m > 2 ? (int32_t)is_leap : 0);
    int32_t weekday = (int32_t)((days + 4) % 7);
    if (weekday < 0) weekday += 7;

    out->year = (int32_t)y;
    out->month = (int32_t)m;
    out->day = (int32_t)d;
    out->hour = (int32_t)(rem / 3600);
    out->minute = (int32_t)((rem % 3600) / 60);
    out->second = (int32_t)(rem % 60);
    out->weekday = weekday;
    out->yearday = yearday;
    return ARTHA_OK;
}

int32_t artha_time_utc_to_epoch(const ArthaDateTime *dt, int64_t *out_sec) {
    if (!dt || !out_sec) return ARTHA_ERR_INVALID;
    if (dt->month < 1 || dt->month > 12 || dt->day < 1 || dt->day > 31 ||
        dt->hour < 0 || dt->hour > 23 || dt->minute < 0 || dt->minute > 59 ||
        dt->second < 0 || dt->second > 60) {
        return ARTHA_ERR_INVALID;
    }
    int64_t y = (int64_t)dt->year - (dt->month <= 2 ? 1 : 0);
    int64_t era = (y >= 0 ? y : y - 399) / 400;
    uint64_t yoe = (uint64_t)(y - era * 400);
    uint64_t m = (uint64_t)dt->month;
    uint64_t d = (uint64_t)dt->day;
    uint64_t doy = (153 * (m + (m > 2 ? -3 : 9)) + 2) / 5 + d - 1;
    uint64_t doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    int64_t days = era * 146097 + (int64_t)doe - 719468;
    *out_sec = days * 86400 + (int64_t)dt->hour * 3600 + (int64_t)dt->minute * 60 + (int64_t)dt->second;
    return ARTHA_OK;
}

/* ---- Process args, env, pid, exit ---- */

int32_t artha_proc_args_count(void) {
    int argc = 0;
    LPWSTR *argv = CommandLineToArgvW(GetCommandLineW(), &argc);
    if (!argv) return 0;
    LocalFree(argv);
    return (int32_t)argc;
}

int32_t artha_proc_arg_at(int32_t index, uint8_t *buf, size_t cap, size_t *out_len) {
    if (index < 0 || !out_len) return ARTHA_ERR_INVALID;
    int argc = 0;
    LPWSTR *argv = CommandLineToArgvW(GetCommandLineW(), &argc);
    if (!argv) return ARTHA_ERR_IO;
    if (index >= argc) {
        LocalFree(argv);
        return ARTHA_ERR_NOT_FOUND;
    }
    int32_t rc = wide_to_utf8_proc(argv[index], wcslen(argv[index]), buf, cap, out_len);
    LocalFree(argv);
    return rc;
}

int32_t artha_proc_getenv(const uint8_t *name, size_t n_len, uint8_t *buf, size_t cap, size_t *out_len) {
    if (n_len == 0 || !out_len) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    WCHAR *wname = utf8_to_wide_proc(name, n_len, 0, &err);
    if (!wname) return err;
    DWORD need = GetEnvironmentVariableW(wname, NULL, 0);
    if (need == 0) {
        DWORD werr = GetLastError();
        free(wname);
        if (werr == ERROR_ENVVAR_NOT_FOUND) return ARTHA_ERR_NOT_FOUND;
        if (werr == ERROR_SUCCESS) { *out_len = 0; return ARTHA_OK; }
        return winerr_to_proc_code(werr);
    }
    WCHAR *wval = (WCHAR *)malloc(((size_t)need + 1) * sizeof(WCHAR));
    if (!wval) { free(wname); return ARTHA_ERR_OOM; }
    DWORD got = GetEnvironmentVariableW(wname, wval, need);
    DWORD werr = GetLastError();
    free(wname);
    if (got == 0 && werr != ERROR_SUCCESS) {
        free(wval);
        return winerr_to_proc_code(werr);
    }
    int32_t rc = wide_to_utf8_proc(wval, (size_t)got, buf, cap, out_len);
    free(wval);
    return rc;
}

int32_t artha_proc_setenv(const uint8_t *name, size_t n_len, const uint8_t *val, size_t v_len) {
    if (n_len == 0) return ARTHA_ERR_INVALID;
    for (size_t i = 0; i < n_len; i++) {
        if (name[i] == '=') return ARTHA_ERR_INVALID;
    }
    int32_t err = ARTHA_OK;
    WCHAR *wname = utf8_to_wide_proc(name, n_len, 0, &err);
    if (!wname) return err;
    WCHAR *wval = utf8_to_wide_proc(val, v_len, 0, &err);
    if (!wval) { free(wname); return err; }
    BOOL ok = SetEnvironmentVariableW(wname, wval);
    DWORD werr = GetLastError();
    free(wname);
    free(wval);
    return ok ? ARTHA_OK : winerr_to_proc_code(werr);
}

int32_t artha_proc_unsetenv(const uint8_t *name, size_t n_len) {
    if (n_len == 0) return ARTHA_ERR_INVALID;
    for (size_t i = 0; i < n_len; i++) {
        if (name[i] == '=') return ARTHA_ERR_INVALID;
    }
    int32_t err = ARTHA_OK;
    WCHAR *wname = utf8_to_wide_proc(name, n_len, 0, &err);
    if (!wname) return err;
    BOOL ok = SetEnvironmentVariableW(wname, NULL);
    DWORD werr = GetLastError();
    free(wname);
    if (!ok && werr == ERROR_ENVVAR_NOT_FOUND) return ARTHA_OK;
    return ok ? ARTHA_OK : winerr_to_proc_code(werr);
}

int32_t artha_proc_pid(void) {
    return (int32_t)GetCurrentProcessId();
}

/* ---- Dynamic buffers, CommandLineToArgvW quoting & sorted env block ---- */

typedef struct WBuf {
    WCHAR *ptr;
    size_t len;
    size_t cap;
} WBuf;

static int wbuf_reserve(WBuf *b, size_t extra) {
    if (extra > SIZE_MAX - b->len - 1) return 0;
    size_t need = b->len + extra + 1;
    if (need <= b->cap) return 1;
    size_t ncap = b->cap ? b->cap * 2 : 128;
    while (ncap < need) {
        if (ncap > SIZE_MAX / 2) { ncap = need; break; }
        ncap *= 2;
    }
    WCHAR *np = (WCHAR *)realloc(b->ptr, ncap * sizeof(WCHAR));
    if (!np) return 0;
    b->ptr = np;
    b->cap = ncap;
    return 1;
}

static int wbuf_push(WBuf *b, WCHAR ch) {
    if (!wbuf_reserve(b, 1)) return 0;
    b->ptr[b->len++] = ch;
    b->ptr[b->len] = L'\0';
    return 1;
}

static int wbuf_append(WBuf *b, const WCHAR *s, size_t n) {
    if (n == 0) return 1;
    if (!wbuf_reserve(b, n)) return 0;
    memcpy(b->ptr + b->len, s, n * sizeof(WCHAR));
    b->len += n;
    b->ptr[b->len] = L'\0';
    return 1;
}

typedef struct ByteVec {
    uint8_t *ptr;
    size_t len;
    size_t cap;
} ByteVec;

static int bv_append(ByteVec *v, const uint8_t *src, size_t n) {
    if (n == 0) return 1;
    if (n > SIZE_MAX - v->len) return 0;
    size_t need = v->len + n;
    if (need > v->cap) {
        size_t ncap = v->cap ? v->cap * 2 : 4096;
        while (ncap < need) {
            if (ncap > SIZE_MAX / 2) { ncap = need; break; }
            ncap *= 2;
        }
        uint8_t *np = (uint8_t *)realloc(v->ptr, ncap);
        if (!np) return 0;
        v->ptr = np;
        v->cap = ncap;
    }
    memcpy(v->ptr + v->len, src, n);
    v->len += n;
    return 1;
}

/* Exact inverse of CommandLineToArgvW quoting (Microsoft Learn documented rule). */
static int append_win32_arg_quoted(WBuf *out, const WCHAR *arg) {
    size_t alen = wcslen(arg);
    int need_quotes = (alen == 0);
    for (size_t i = 0; i < alen && !need_quotes; i++) {
        if (arg[i] == L' ' || arg[i] == L'\t' || arg[i] == L'\n' ||
            arg[i] == L'\v' || arg[i] == L'"') {
            need_quotes = 1;
        }
    }
    if (!need_quotes) {
        return wbuf_append(out, arg, alen);
    }
    if (!wbuf_push(out, L'"')) return 0;
    for (size_t i = 0; i < alen; ) {
        size_t bs = 0;
        while (i < alen && arg[i] == L'\\') { bs++; i++; }
        if (i == alen) {
            for (size_t j = 0; j < bs * 2; j++) {
                if (!wbuf_push(out, L'\\')) return 0;
            }
            break;
        }
        if (arg[i] == L'"') {
            for (size_t j = 0; j < bs * 2 + 1; j++) {
                if (!wbuf_push(out, L'\\')) return 0;
            }
            if (!wbuf_push(out, L'"')) return 0;
        } else {
            for (size_t j = 0; j < bs; j++) {
                if (!wbuf_push(out, L'\\')) return 0;
            }
            if (!wbuf_push(out, arg[i])) return 0;
        }
        i++;
    }
    return wbuf_push(out, L'"');
}

static WCHAR *build_win_cmdline(
    const uint8_t *prog, size_t prog_len,
    const uint8_t *args_packed, size_t args_packed_len, int32_t argc,
    int32_t *out_err)
{
    /* Reject quotes in executable path so argv[0] cannot be ambiguous. */
    for (size_t i = 0; i < prog_len; i++) {
        if (prog[i] == '"') {
            if (out_err) *out_err = ARTHA_ERR_INVALID;
            return NULL;
        }
    }
    WCHAR *wprog = utf8_to_wide_proc(prog, prog_len, 0, out_err);
    if (!wprog) return NULL;
    WBuf cmd = {0};
    if (!append_win32_arg_quoted(&cmd, wprog)) {
        free(wprog); free(cmd.ptr);
        if (out_err) *out_err = ARTHA_ERR_OOM;
        return NULL;
    }
    free(wprog);

    size_t off = 0;
    for (int32_t i = 0; i < argc; i++) {
        if (off + 4 > args_packed_len) {
            free(cmd.ptr);
            if (out_err) *out_err = ARTHA_ERR_INVALID;
            return NULL;
        }
        uint32_t slen = 0;
        memcpy(&slen, args_packed + off, 4);
        off += 4;
        if (off + (size_t)slen > args_packed_len) {
            free(cmd.ptr);
            if (out_err) *out_err = ARTHA_ERR_INVALID;
            return NULL;
        }
        WCHAR *wa = utf8_to_wide_proc(args_packed + off, (size_t)slen, 0, out_err);
        off += (size_t)slen;
        if (!wa) { free(cmd.ptr); return NULL; }
        if (!wbuf_push(&cmd, L' ') || !append_win32_arg_quoted(&cmd, wa)) {
            free(wa); free(cmd.ptr);
            if (out_err) *out_err = ARTHA_ERR_OOM;
            return NULL;
        }
        free(wa);
    }
    return cmd.ptr;
}

static int cmp_env_entry_ci(const void *a, const void *b) {
    const WCHAR *sa = *(const WCHAR *const *)a;
    const WCHAR *sb = *(const WCHAR *const *)b;
    const WCHAR *ea = wcschr(sa, L'=');
    const WCHAR *eb = wcschr(sb, L'=');
    int la = ea ? (int)(ea - sa) : (int)wcslen(sa);
    int lb = eb ? (int)(eb - sb) : (int)wcslen(sb);
    int r = CompareStringOrdinal(sa, la, sb, lb, TRUE);
    if (r == CSTR_LESS_THAN) return -1;
    if (r == CSTR_GREATER_THAN) return 1;
    return 0;
}

static WCHAR *build_win_env_block(const uint8_t *env_packed, size_t env_packed_len, int32_t envc, int32_t *out_err) {
    WBuf block = {0};
    if (envc == 0) {
        if (!wbuf_push(&block, L'\0') || !wbuf_push(&block, L'\0')) {
            free(block.ptr);
            if (out_err) *out_err = ARTHA_ERR_OOM;
            return NULL;
        }
        return block.ptr;
    }
    WCHAR **entries = (WCHAR **)calloc((size_t)envc, sizeof(WCHAR *));
    if (!entries) {
        if (out_err) *out_err = ARTHA_ERR_OOM;
        return NULL;
    }
    size_t off = 0;
    for (int32_t i = 0; i < envc; i++) {
        if (off + 4 > env_packed_len) {
            if (out_err) *out_err = ARTHA_ERR_INVALID;
            goto fail;
        }
        uint32_t slen = 0;
        memcpy(&slen, env_packed + off, 4);
        off += 4;
        if (off + (size_t)slen > env_packed_len) {
            if (out_err) *out_err = ARTHA_ERR_INVALID;
            goto fail;
        }
        WCHAR *we = utf8_to_wide_proc(env_packed + off, (size_t)slen, 0, out_err);
        off += (size_t)slen;
        if (!we) goto fail;
        /* Require non-empty key followed by '=' */
        const WCHAR *eq = wcschr(we, L'=');
        if (!eq || eq == we) {
            free(we);
            if (out_err) *out_err = ARTHA_ERR_INVALID;
            goto fail;
        }
        entries[i] = we;
    }
    /* CreateProcessW requires custom Unicode env blocks sorted case-insensitively. */
    qsort(entries, (size_t)envc, sizeof(WCHAR *), cmp_env_entry_ci);
    for (int32_t i = 0; i < envc; i++) {
        if (!wbuf_append(&block, entries[i], wcslen(entries[i])) || !wbuf_push(&block, L'\0')) {
            if (out_err) *out_err = ARTHA_ERR_OOM;
            goto fail;
        }
    }
    if (!wbuf_push(&block, L'\0')) {
        if (out_err) *out_err = ARTHA_ERR_OOM;
        goto fail;
    }
    for (int32_t i = 0; i < envc; i++) free(entries[i]);
    free(entries);
    return block.ptr;

fail:
    for (int32_t i = 0; i < envc; i++) free(entries[i]);
    free(entries);
    free(block.ptr);
    return NULL;
}

static void add_unique_handle(HANDLE *list, DWORD *count, HANDLE h) {
    if (!h || h == INVALID_HANDLE_VALUE) return;
    for (DWORD i = 0; i < *count; i++) {
        if (list[i] == h) return;
    }
    list[*count] = h;
    (*count)++;
}

static HANDLE open_inheritable_nul(DWORD access) {
    SECURITY_ATTRIBUTES sa;
    sa.nLength = sizeof(sa);
    sa.lpSecurityDescriptor = NULL;
    sa.bInheritHandle = TRUE;
    return CreateFileW(
        L"NUL",
        access,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        &sa,
        OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL,
        NULL
    );
}

static HANDLE pick_std_handle_for_inherit(DWORD std_id, DWORD nul_access, HANDLE *tmp_close_out) {
    *tmp_close_out = INVALID_HANDLE_VALUE;
    HANDLE h = GetStdHandle(std_id);
    if (h && h != INVALID_HANDLE_VALUE) {
        DWORD flags = 0;
        if (GetHandleInformation(h, &flags) && (flags & HANDLE_FLAG_INHERIT) != 0) {
            return h;
        }
    }
    HANDLE nul = open_inheritable_nul(nul_access);
    if (nul != INVALID_HANDLE_VALUE) {
        *tmp_close_out = nul;
        return nul;
    }
    return INVALID_HANDLE_VALUE;
}

int32_t artha_proc_spawn_res(
    const uint8_t *prog, size_t prog_len,
    const uint8_t *args_packed, size_t args_packed_len, int32_t argc,
    const uint8_t *cwd, size_t cwd_len,
    const uint8_t *env_packed, size_t env_packed_len, int32_t envc,
    int32_t capture_out, int32_t capture_err,
    int32_t *out_pid, ArthaResource *out_proc,
    ArthaResource *out_stdout, ArthaResource *out_stderr)
{
    reset_res(out_proc);
    reset_res(out_stdout);
    reset_res(out_stderr);
    if (!out_pid || !out_proc || !out_stdout || !out_stderr || prog_len == 0 || argc < 0) {
        return ARTHA_ERR_INVALID;
    }
    *out_pid = -1;

    int32_t rc = ARTHA_OK;
    WCHAR *cmdline = NULL;
    WCHAR *wcwd = NULL;
    WCHAR *env_block = NULL;
    HANDLE out_r = INVALID_HANDLE_VALUE, out_w = INVALID_HANDLE_VALUE;
    HANDLE err_r = INVALID_HANDLE_VALUE, err_w = INVALID_HANDLE_VALUE;
    HANDLE tmp_in = INVALID_HANDLE_VALUE, tmp_out = INVALID_HANDLE_VALUE, tmp_err = INVALID_HANDLE_VALUE;
    HANDLE job = NULL;
    LPPROC_THREAD_ATTRIBUTE_LIST attr_list = NULL;
    int attr_inited = 0;
    PROCESS_INFORMATION pi;
    memset(&pi, 0, sizeof(pi));
    ArthaWinProc *wp = NULL;

    cmdline = build_win_cmdline(prog, prog_len, args_packed, args_packed_len, argc, &rc);
    if (!cmdline) goto cleanup;

    if (cwd_len > 0) {
        wcwd = utf8_to_wide_proc(cwd, cwd_len, 1, &rc);
        if (!wcwd) goto cleanup;
    }
    if (envc >= 0) {
        env_block = build_win_env_block(env_packed, env_packed_len, envc, &rc);
        if (!env_block) goto cleanup;
    }

    /* 1. Create Job Object enforcing managed process-tree containment. */
    job = CreateJobObjectW(NULL, NULL);
    if (!job) {
        rc = ARTHA_ERR_UNSUPPORTED;
        goto cleanup;
    }
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION jeli;
    memset(&jeli, 0, sizeof(jeli));
    jeli.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if (!SetInformationJobObject(job, JobObjectExtendedLimitInformation, &jeli, sizeof(jeli))) {
        rc = ARTHA_ERR_UNSUPPORTED;
        goto cleanup;
    }

    /* 2. Create pipes with non-inheritable parent read ends. */
    SECURITY_ATTRIBUTES sa;
    sa.nLength = sizeof(sa);
    sa.lpSecurityDescriptor = NULL;
    sa.bInheritHandle = TRUE;

    if (capture_out) {
        if (!CreatePipe(&out_r, &out_w, &sa, 0)) {
            rc = winerr_to_proc_code(GetLastError());
            goto cleanup;
        }
        if (!SetHandleInformation(out_r, HANDLE_FLAG_INHERIT, 0)) {
            rc = winerr_to_proc_code(GetLastError());
            goto cleanup;
        }
    }
    if (capture_err) {
        if (!CreatePipe(&err_r, &err_w, &sa, 0)) {
            rc = winerr_to_proc_code(GetLastError());
            goto cleanup;
        }
        if (!SetHandleInformation(err_r, HANDLE_FLAG_INHERIT, 0)) {
            rc = winerr_to_proc_code(GetLastError());
            goto cleanup;
        }
    }

    /* 3. Build explicit, race-free handle allowlist (PROC_THREAD_ATTRIBUTE_HANDLE_LIST). */
    STARTUPINFOEXW siex;
    memset(&siex, 0, sizeof(siex));
    siex.StartupInfo.cb = sizeof(siex);
    HANDLE inherit_list[3];
    DWORD inherit_count = 0;
    BOOL inherit = FALSE;

    if (capture_out || capture_err) {
        HANDLE hin = pick_std_handle_for_inherit(STD_INPUT_HANDLE, GENERIC_READ, &tmp_in);
        HANDLE hout = capture_out
            ? out_w
            : pick_std_handle_for_inherit(STD_OUTPUT_HANDLE, GENERIC_WRITE, &tmp_out);
        HANDLE herr = capture_err
            ? err_w
            : pick_std_handle_for_inherit(STD_ERROR_HANDLE, GENERIC_WRITE, &tmp_err);

        siex.StartupInfo.dwFlags |= STARTF_USESTDHANDLES;
        siex.StartupInfo.hStdInput = hin;
        siex.StartupInfo.hStdOutput = hout;
        siex.StartupInfo.hStdError = herr;

        add_unique_handle(inherit_list, &inherit_count, hin);
        add_unique_handle(inherit_list, &inherit_count, hout);
        add_unique_handle(inherit_list, &inherit_count, herr);

        if (inherit_count > 0) {
            SIZE_T attr_size = 0;
            InitializeProcThreadAttributeList(NULL, 1, 0, &attr_size);
            attr_list = (LPPROC_THREAD_ATTRIBUTE_LIST)malloc(attr_size);
            if (!attr_list) { rc = ARTHA_ERR_OOM; goto cleanup; }
            if (!InitializeProcThreadAttributeList(attr_list, 1, 0, &attr_size)) {
                rc = winerr_to_proc_code(GetLastError());
                goto cleanup;
            }
            attr_inited = 1;
            if (!UpdateProcThreadAttribute(
                    attr_list, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                    inherit_list, (SIZE_T)inherit_count * sizeof(HANDLE),
                    NULL, NULL)) {
                rc = winerr_to_proc_code(GetLastError());
                goto cleanup;
            }
            siex.lpAttributeList = attr_list;
            inherit = TRUE;
        }
    }

    wp = (ArthaWinProc *)malloc(sizeof(ArthaWinProc));
    if (!wp) { rc = ARTHA_ERR_OOM; goto cleanup; }

    /* 4. Spawn SUSPENDED, assign to Job Object, then resume so zero grandchildren escape. */
    DWORD flags = CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT | CREATE_NEW_PROCESS_GROUP;
    if (attr_inited) flags |= EXTENDED_STARTUPINFO_PRESENT;

    if (!CreateProcessW(
            NULL,
            cmdline,
            NULL,
            NULL,
            inherit,
            flags,
            env_block,
            wcwd,
            &siex.StartupInfo,
            &pi)) {
        rc = winerr_to_proc_code(GetLastError());
        goto cleanup;
    }

    if (!AssignProcessToJobObject(job, pi.hProcess)) {
        DWORD werr = GetLastError();
        TerminateProcess(pi.hProcess, 1);
        WaitForSingleObject(pi.hProcess, 5000);
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
        pi.hThread = NULL;
        pi.hProcess = NULL;
        rc = (werr == ERROR_ACCESS_DENIED || werr == ERROR_NOT_SUPPORTED)
            ? ARTHA_ERR_UNSUPPORTED
            : winerr_to_proc_code(werr);
        goto cleanup;
    }

    if (ResumeThread(pi.hThread) == (DWORD)-1) {
        DWORD werr = GetLastError();
        TerminateJobObject(job, 1);
        WaitForSingleObject(pi.hProcess, 5000);
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
        pi.hThread = NULL;
        pi.hProcess = NULL;
        rc = winerr_to_proc_code(werr);
        goto cleanup;
    }

    /* Success: transfer ownership to out_proc / out_stdout / out_stderr. */
    CloseHandle(pi.hThread);
    wp->process = pi.hProcess;
    wp->job = job;
    wp->pid = pi.dwProcessId;
    job = NULL;
    pi.hProcess = NULL;
    pi.hThread = NULL;

    *out_pid = (int32_t)wp->pid;
    out_proc->raw = (uint64_t)(uintptr_t)wp;
    out_proc->kind = ARTHA_RES_PROCESS;
    out_proc->flags = ARTHA_RES_OWNED;
    wp = NULL;

    if (out_r != INVALID_HANDLE_VALUE) {
        out_stdout->raw = (uint64_t)(uintptr_t)out_r;
        out_stdout->kind = ARTHA_RES_FILE;
        out_stdout->flags = ARTHA_RES_OWNED;
        out_r = INVALID_HANDLE_VALUE;
    }
    if (err_r != INVALID_HANDLE_VALUE) {
        out_stderr->raw = (uint64_t)(uintptr_t)err_r;
        out_stderr->kind = ARTHA_RES_FILE;
        out_stderr->flags = ARTHA_RES_OWNED;
        err_r = INVALID_HANDLE_VALUE;
    }

cleanup:
    if (attr_inited) DeleteProcThreadAttributeList(attr_list);
    free(attr_list);
    if (out_w != INVALID_HANDLE_VALUE) CloseHandle(out_w);
    if (err_w != INVALID_HANDLE_VALUE) CloseHandle(err_w);
    if (tmp_in != INVALID_HANDLE_VALUE) CloseHandle(tmp_in);
    if (tmp_out != INVALID_HANDLE_VALUE) CloseHandle(tmp_out);
    if (tmp_err != INVALID_HANDLE_VALUE) CloseHandle(tmp_err);
    if (out_r != INVALID_HANDLE_VALUE) CloseHandle(out_r);
    if (err_r != INVALID_HANDLE_VALUE) CloseHandle(err_r);
    if (pi.hThread) CloseHandle(pi.hThread);
    if (pi.hProcess) CloseHandle(pi.hProcess);
    if (job) CloseHandle(job);
    free(wp);
    free(env_block);
    free(wcwd);
    free(cmdline);
    return rc;
}

int32_t artha_proc_wait_res(const ArthaResource *proc, int32_t timeout_ms, ArthaProcResult *out) {
    if (!out || !proc || proc->kind != ARTHA_RES_PROCESS || proc->raw == ARTHA_INVALID_HANDLE_VALUE) {
        return ARTHA_ERR_INVALID;
    }
    ArthaWinProc *wp = (ArthaWinProc *)(uintptr_t)proc->raw;
    if (!wp || !wp->process) return ARTHA_ERR_INVALID;
    memset(out, 0, sizeof(*out));
    DWORD wait_ms = (timeout_ms < 0) ? INFINITE : (DWORD)timeout_ms;
    DWORD wr = WaitForSingleObject(wp->process, wait_ms);
    if (wr == WAIT_TIMEOUT) {
        out->timed_out = 1;
        out->status = ARTHA_ERR_TIMEOUT;
        return ARTHA_ERR_TIMEOUT;
    }
    if (wr != WAIT_OBJECT_0) {
        out->status = winerr_to_proc_code(GetLastError());
        return out->status;
    }
    DWORD code = 0;
    if (!GetExitCodeProcess(wp->process, &code)) {
        out->status = winerr_to_proc_code(GetLastError());
        return out->status;
    }
    out->exit_code = (int32_t)code;
    out->status = ARTHA_OK;
    return ARTHA_OK;
}

int32_t artha_proc_kill_res(const ArthaResource *proc, int32_t sig, int32_t process_group) {
    if (!proc || proc->kind != ARTHA_RES_PROCESS || proc->raw == ARTHA_INVALID_HANDLE_VALUE) {
        return ARTHA_ERR_INVALID;
    }
    ArthaWinProc *wp = (ArthaWinProc *)(uintptr_t)proc->raw;
    if (!wp || !wp->process) return ARTHA_ERR_INVALID;
    UINT exit_code = 128u + (UINT)(sig > 0 ? (sig & 0x7F) : 15);
    if (process_group) {
        /* Strictly require a Job Object; never silently fall back to single-child kill. */
        if (!wp->job || wp->job == INVALID_HANDLE_VALUE) {
            return ARTHA_ERR_UNSUPPORTED;
        }
        return TerminateJobObject(wp->job, exit_code) ? ARTHA_OK : winerr_to_proc_code(GetLastError());
    }
    return TerminateProcess(wp->process, exit_code) ? ARTHA_OK : winerr_to_proc_code(GetLastError());
}

int32_t artha_proc_close_res(ArthaResource *proc) {
    if (!proc) return ARTHA_ERR_INVALID;
    if (proc->kind == ARTHA_RES_NONE || proc->raw == ARTHA_INVALID_HANDLE_VALUE) {
        reset_res(proc);
        return ARTHA_OK;
    }
    if (proc->kind != ARTHA_RES_PROCESS) return ARTHA_ERR_INVALID;
    ArthaWinProc *wp = (ArthaWinProc *)(uintptr_t)proc->raw;
    int32_t owned = (proc->flags & ARTHA_RES_OWNED) != 0u;
    reset_res(proc);
    if (!owned || !wp) return ARTHA_OK;
    int32_t rc = ARTHA_OK;
    /* Closing job with JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE terminates any remaining grandchildren. */
    if (wp->job && !CloseHandle(wp->job) && rc == ARTHA_OK) {
        rc = winerr_to_proc_code(GetLastError());
    }
    if (wp->process && !CloseHandle(wp->process) && rc == ARTHA_OK) {
        rc = winerr_to_proc_code(GetLastError());
    }
    free(wp);
    return rc;
}

void artha_proc_free_buf(uint8_t *buf) {
    free(buf);
}

int32_t artha_proc_drain_pipes(
    ArthaResource *out_res, ArthaResource *err_res,
    uint8_t **out_buf, size_t *out_len,
    uint8_t **err_buf, size_t *err_len)
{
    if (!out_buf || !out_len || !err_buf || !err_len) return ARTHA_ERR_INVALID;
    *out_buf = NULL; *out_len = 0;
    *err_buf = NULL; *err_len = 0;

    HANDLE out_h = INVALID_HANDLE_VALUE, err_h = INVALID_HANDLE_VALUE;
    if (out_res && out_res->kind == ARTHA_RES_FILE && out_res->raw != ARTHA_INVALID_HANDLE_VALUE) {
        out_h = (HANDLE)(uintptr_t)out_res->raw;
    }
    if (err_res && err_res->kind == ARTHA_RES_FILE && err_res->raw != ARTHA_INVALID_HANDLE_VALUE) {
        err_h = (HANDLE)(uintptr_t)err_res->raw;
    }

    ByteVec ov = {0}, ev = {0};
    uint8_t chunk[16384];
    int32_t rc = ARTHA_OK;

    while (out_h != INVALID_HANDLE_VALUE || err_h != INVALID_HANDLE_VALUE) {
        int progressed = 0;
        for (int which = 0; which < 2; which++) {
            HANDLE h = (which == 0) ? out_h : err_h;
            if (h == INVALID_HANDLE_VALUE) continue;
            DWORD avail = 0;
            if (!PeekNamedPipe(h, NULL, 0, NULL, &avail, NULL)) {
                DWORD werr = GetLastError();
                if (werr == ERROR_BROKEN_PIPE || werr == ERROR_HANDLE_EOF) {
                    CloseHandle(h);
                    if (which == 0) out_h = INVALID_HANDLE_VALUE;
                    else err_h = INVALID_HANDLE_VALUE;
                    progressed = 1;
                    continue;
                }
                rc = winerr_to_proc_code(werr);
                goto done;
            }
            if (avail > 0) {
                DWORD want = (avail > sizeof(chunk)) ? (DWORD)sizeof(chunk) : avail;
                DWORD got = 0;
                if (!ReadFile(h, chunk, want, &got, NULL)) {
                    DWORD werr = GetLastError();
                    if (werr == ERROR_BROKEN_PIPE || werr == ERROR_HANDLE_EOF) {
                        CloseHandle(h);
                        if (which == 0) out_h = INVALID_HANDLE_VALUE;
                        else err_h = INVALID_HANDLE_VALUE;
                        progressed = 1;
                        continue;
                    }
                    rc = winerr_to_proc_code(werr);
                    goto done;
                }
                if (got == 0) {
                    CloseHandle(h);
                    if (which == 0) out_h = INVALID_HANDLE_VALUE;
                    else err_h = INVALID_HANDLE_VALUE;
                    progressed = 1;
                    continue;
                }
                if (!bv_append(which == 0 ? &ov : &ev, chunk, (size_t)got)) {
                    rc = ARTHA_ERR_OOM;
                    goto done;
                }
                progressed = 1;
            }
        }
        if (!progressed) {
            Sleep(1);
        }
    }

done:
    if (out_h != INVALID_HANDLE_VALUE) CloseHandle(out_h);
    if (err_h != INVALID_HANDLE_VALUE) CloseHandle(err_h);
    if (out_res) reset_res(out_res);
    if (err_res) reset_res(err_res);
    if (rc != ARTHA_OK) {
        free(ov.ptr);
        free(ev.ptr);
        return rc;
    }
    *out_buf = ov.ptr; *out_len = ov.len;
    *err_buf = ev.ptr; *err_len = ev.len;
    return ARTHA_OK;
}

/* Legacy POSIX int-fd process entry points explicitly unsupported on Windows. */
int32_t artha_proc_spawn_simple(
    const uint8_t *prog, size_t prog_len,
    const uint8_t *args_packed, size_t args_packed_len, int32_t argc,
    const uint8_t *cwd, size_t cwd_len,
    const uint8_t *env_packed, size_t env_packed_len, int32_t envc,
    int32_t capture_out, int32_t capture_err,
    int32_t *out_pid, int32_t *out_stdout_fd, int32_t *out_stderr_fd)
{
    (void)prog; (void)prog_len; (void)args_packed; (void)args_packed_len; (void)argc;
    (void)cwd; (void)cwd_len; (void)env_packed; (void)env_packed_len; (void)envc;
    (void)capture_out; (void)capture_err; (void)out_pid; (void)out_stdout_fd; (void)out_stderr_fd;
    return ARTHA_ERR_UNSUPPORTED;
}

int32_t artha_proc_wait(int32_t pid, int32_t timeout_ms, ArthaProcResult *out) {
    (void)pid; (void)timeout_ms; (void)out;
    return ARTHA_ERR_UNSUPPORTED;
}

int32_t artha_proc_kill(int32_t pid, int32_t sig, int32_t process_group) {
    (void)pid; (void)sig; (void)process_group;
    return ARTHA_ERR_UNSUPPORTED;
}

void artha_proc_exit(int32_t code) {
    ExitProcess((UINT)code);
}

#endif /* _WIN32 */
