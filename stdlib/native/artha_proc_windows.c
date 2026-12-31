/*
 * Artha Standard Library — Windows Native Time, Env & Process Shim (artha_proc_windows.c)
 *
 * Implements time, command-line args, environment variables, and child-process
 * APIs declared in artha_sys.h using pure Win32 Unicode (*W) APIs.
 *
 * Security & correctness invariants:
 *   - Arguments are quoted with Microsoft's exact CommandLineToArgvW inverse
 *     rules and passed directly to CreateProcessW — NEVER through cmd.exe.
 *   - Child process HANDLEs are stored verbatim in ArthaResource.raw (uint64_t)
 *     with kind = ARTHA_RES_PROCESS; captured pipes use kind = ARTHA_RES_FILE.
 *   - Parent pipe read ends are marked non-inheritable; child write ends are
 *     closed in the parent immediately after CreateProcessW so EOF works cleanly.
 *   - UTC calendar math uses exact Gregorian integer arithmetic (no CRT range/TZ quirks).
 *   - Note: kill_group on Windows terminates the child process handle via
 *     TerminateProcess (Job-Object tree killing is deferred).
 */

#ifdef _WIN32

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
        case ERROR_INVALID_PARAMETER:
        case ERROR_INVALID_NAME:
        case ERROR_INVALID_HANDLE:
            return ARTHA_ERR_INVALID;
        case ERROR_NOT_ENOUGH_MEMORY:
        case ERROR_OUTOFMEMORY:
            return ARTHA_ERR_OOM;
        case ERROR_INSUFFICIENT_BUFFER:
        case ERROR_MORE_DATA:
            return ARTHA_ERR_TOO_LARGE;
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

static WCHAR *utf8_to_wide_proc(const uint8_t *src, size_t len, int32_t *out_err) {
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
    /* Round nonzero sub-millisecond waits up to 1 ms so callers never busy-spin. */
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
    WCHAR *wname = utf8_to_wide_proc(name, n_len, &err);
    if (!wname) return err;
    DWORD need = GetEnvironmentVariableW(wname, NULL, 0);
    if (need == 0) {
        DWORD werr = GetLastError();
        free(wname);
        if (werr == ERROR_ENVVAR_NOT_FOUND) return ARTHA_ERR_NOT_FOUND;
        /* Empty environment variable value exists with length 0 */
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
    WCHAR *wname = utf8_to_wide_proc(name, n_len, &err);
    if (!wname) return err;
    WCHAR *wval = utf8_to_wide_proc(val, v_len, &err);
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
    WCHAR *wname = utf8_to_wide_proc(name, n_len, &err);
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

/* ---- Dynamic wide string builder for CreateProcessW command line & env ---- */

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
    while (ncap < need) ncap *= 2;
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
    WCHAR *wprog = utf8_to_wide_proc(prog, prog_len, out_err);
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
        WCHAR *wa = utf8_to_wide_proc(args_packed + off, (size_t)slen, out_err);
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
    size_t off = 0;
    for (int32_t i = 0; i < envc; i++) {
        if (off + 4 > env_packed_len) {
            free(block.ptr);
            if (out_err) *out_err = ARTHA_ERR_INVALID;
            return NULL;
        }
        uint32_t slen = 0;
        memcpy(&slen, env_packed + off, 4);
        off += 4;
        if (off + (size_t)slen > env_packed_len) {
            free(block.ptr);
            if (out_err) *out_err = ARTHA_ERR_INVALID;
            return NULL;
        }
        WCHAR *we = utf8_to_wide_proc(env_packed + off, (size_t)slen, out_err);
        off += (size_t)slen;
        if (!we) { free(block.ptr); return NULL; }
        if (!wbuf_append(&block, we, wcslen(we)) || !wbuf_push(&block, L'\0')) {
            free(we); free(block.ptr);
            if (out_err) *out_err = ARTHA_ERR_OOM;
            return NULL;
        }
        free(we);
    }
    if (!wbuf_push(&block, L'\0')) {
        free(block.ptr);
        if (out_err) *out_err = ARTHA_ERR_OOM;
        return NULL;
    }
    return block.ptr;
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

    int32_t err = ARTHA_OK;
    WCHAR *cmdline = build_win_cmdline(prog, prog_len, args_packed, args_packed_len, argc, &err);
    if (!cmdline) return err;

    WCHAR *wcwd = NULL;
    if (cwd_len > 0) {
        wcwd = utf8_to_wide_proc(cwd, cwd_len, &err);
        if (!wcwd) { free(cmdline); return err; }
    }

    WCHAR *env_block = NULL;
    if (envc >= 0) {
        env_block = build_win_env_block(env_packed, env_packed_len, envc, &err);
        if (!env_block) { free(wcwd); free(cmdline); return err; }
    }

    SECURITY_ATTRIBUTES sa;
    sa.nLength = sizeof(sa);
    sa.lpSecurityDescriptor = NULL;
    sa.bInheritHandle = TRUE;

    HANDLE out_r = INVALID_HANDLE_VALUE, out_w = INVALID_HANDLE_VALUE;
    HANDLE err_r = INVALID_HANDLE_VALUE, err_w = INVALID_HANDLE_VALUE;

    if (capture_out) {
        if (!CreatePipe(&out_r, &out_w, &sa, 0)) {
            DWORD werr = GetLastError();
            free(env_block); free(wcwd); free(cmdline);
            return winerr_to_proc_code(werr);
        }
        SetHandleInformation(out_r, HANDLE_FLAG_INHERIT, 0);
    }
    if (capture_err) {
        if (!CreatePipe(&err_r, &err_w, &sa, 0)) {
            DWORD werr = GetLastError();
            if (out_r != INVALID_HANDLE_VALUE) CloseHandle(out_r);
            if (out_w != INVALID_HANDLE_VALUE) CloseHandle(out_w);
            free(env_block); free(wcwd); free(cmdline);
            return winerr_to_proc_code(werr);
        }
        SetHandleInformation(err_r, HANDLE_FLAG_INHERIT, 0);
    }

    STARTUPINFOW si;
    memset(&si, 0, sizeof(si));
    si.cb = sizeof(si);
    BOOL inherit = FALSE;
    if (capture_out || capture_err) {
        si.dwFlags |= STARTF_USESTDHANDLES;
        si.hStdInput = GetStdHandle(STD_INPUT_HANDLE);
        si.hStdOutput = capture_out ? out_w : GetStdHandle(STD_OUTPUT_HANDLE);
        si.hStdError = capture_err ? err_w : GetStdHandle(STD_ERROR_HANDLE);
        inherit = TRUE;
    }

    PROCESS_INFORMATION pi;
    memset(&pi, 0, sizeof(pi));
    DWORD flags = CREATE_UNICODE_ENVIRONMENT | CREATE_NEW_PROCESS_GROUP;
    BOOL ok = CreateProcessW(
        NULL,
        cmdline,
        NULL,
        NULL,
        inherit,
        flags,
        env_block,
        wcwd,
        &si,
        &pi
    );
    DWORD werr = GetLastError();

    /* Parent MUST close write ends immediately so ReadFile observes EOF on child exit. */
    if (out_w != INVALID_HANDLE_VALUE) CloseHandle(out_w);
    if (err_w != INVALID_HANDLE_VALUE) CloseHandle(err_w);
    free(env_block);
    free(wcwd);
    free(cmdline);

    if (!ok) {
        if (out_r != INVALID_HANDLE_VALUE) CloseHandle(out_r);
        if (err_r != INVALID_HANDLE_VALUE) CloseHandle(err_r);
        return winerr_to_proc_code(werr);
    }

    CloseHandle(pi.hThread);
    *out_pid = (int32_t)pi.dwProcessId;
    out_proc->raw = (uint64_t)(uintptr_t)pi.hProcess;
    out_proc->kind = ARTHA_RES_PROCESS;
    out_proc->flags = ARTHA_RES_OWNED;
    if (out_r != INVALID_HANDLE_VALUE) {
        out_stdout->raw = (uint64_t)(uintptr_t)out_r;
        out_stdout->kind = ARTHA_RES_FILE;
        out_stdout->flags = ARTHA_RES_OWNED;
    }
    if (err_r != INVALID_HANDLE_VALUE) {
        out_stderr->raw = (uint64_t)(uintptr_t)err_r;
        out_stderr->kind = ARTHA_RES_FILE;
        out_stderr->flags = ARTHA_RES_OWNED;
    }
    return ARTHA_OK;
}

int32_t artha_proc_wait_res(const ArthaResource *proc, int32_t timeout_ms, ArthaProcResult *out) {
    if (!out || !proc || proc->kind != ARTHA_RES_PROCESS || proc->raw == ARTHA_INVALID_HANDLE_VALUE) {
        return ARTHA_ERR_INVALID;
    }
    memset(out, 0, sizeof(*out));
    HANDLE h = (HANDLE)(uintptr_t)proc->raw;
    DWORD wait_ms = (timeout_ms < 0) ? INFINITE : (DWORD)timeout_ms;
    DWORD wr = WaitForSingleObject(h, wait_ms);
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
    if (!GetExitCodeProcess(h, &code)) {
        out->status = winerr_to_proc_code(GetLastError());
        return out->status;
    }
    out->exit_code = (int32_t)code;
    out->status = ARTHA_OK;
    return ARTHA_OK;
}

int32_t artha_proc_kill_res(const ArthaResource *proc, int32_t sig, int32_t process_group) {
    (void)process_group; /* Single-process termination via TerminateProcess (Job Objects deferred). */
    if (!proc || proc->kind != ARTHA_RES_PROCESS || proc->raw == ARTHA_INVALID_HANDLE_VALUE) {
        return ARTHA_ERR_INVALID;
    }
    HANDLE h = (HANDLE)(uintptr_t)proc->raw;
    UINT exit_code = 128u + (UINT)(sig > 0 ? (sig & 0x7F) : 15);
    return TerminateProcess(h, exit_code) ? ARTHA_OK : winerr_to_proc_code(GetLastError());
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
