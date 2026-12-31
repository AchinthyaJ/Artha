/*
 * Artha Standard Library — Windows Native Resource & Filesystem Shim (artha_fs_windows.c)
 *
 * Implements the portable ArthaResource handle API, Unicode (*W) filesystem
 * operations, directory iteration, and reparse-point inspection using native
 * Win32 APIs (zero POSIX / WSL / Cygwin / MSYS2 dependency).
 *
 * Security & correctness invariants:
 *   - 64-bit Win32 HANDLE values are stored verbatim in ArthaResource.raw (uint64_t).
 *   - Invalid state is strictly { raw = ARTHA_INVALID_HANDLE_VALUE, kind = ARTHA_RES_NONE }.
 *   - Standard streams (GetStdHandle) are ARTHA_RES_BORROWED and never closed.
 *   - artha_res_close / artha_dir_res_close reset the descriptor to invalid.
 *   - artha_res_from_posix_fd returns ARTHA_ERR_UNSUPPORTED (never confuses CRT fds with HANDLEs).
 *   - Embedded NULs and invalid UTF-8 are rejected loudly.
 *   - Reparse points (symlinks/junctions) are never followed when ARTHA_O_NOFOLLOW or follow=0.
 *   - Atomic temp creation uses CREATE_NEW; same-volume replacement uses
 *     MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH).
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
#include <winioctl.h>
#include <limits.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <wchar.h>

#ifndef IO_REPARSE_TAG_SYMLINK
#define IO_REPARSE_TAG_SYMLINK 0xA000000CL
#endif
#ifndef IO_REPARSE_TAG_MOUNT_POINT
#define IO_REPARSE_TAG_MOUNT_POINT 0xA0000003L
#endif
#ifndef SYMBOLIC_LINK_FLAG_DIRECTORY
#define SYMBOLIC_LINK_FLAG_DIRECTORY 0x1
#endif
#ifndef SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE
#define SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE 0x2
#endif
#ifndef SYMLINK_FLAG_RELATIVE
#define SYMLINK_FLAG_RELATIVE 0x1
#endif

/* Documented layout matching WDK ntifs.h REPARSE_DATA_BUFFER */
typedef struct ARTHA_REPARSE_DATA_BUFFER {
    ULONG ReparseTag;
    USHORT ReparseDataLength;
    USHORT Reserved;
    union {
        struct {
            USHORT SubstituteNameOffset;
            USHORT SubstituteNameLength;
            USHORT PrintNameOffset;
            USHORT PrintNameLength;
            ULONG Flags;
            WCHAR PathBuffer[1];
        } SymbolicLinkReparseBuffer;
        struct {
            USHORT SubstituteNameOffset;
            USHORT SubstituteNameLength;
            USHORT PrintNameOffset;
            USHORT PrintNameLength;
            WCHAR PathBuffer[1];
        } MountPointReparseBuffer;
    };
} ARTHA_REPARSE_DATA_BUFFER;

typedef struct ArthaWinDir {
    HANDLE hfind;
    WIN32_FIND_DATAW fdata;
    int has_first;
    int done;
} ArthaWinDir;

static volatile LONG64 g_temp_seq = 0;

/* ---- Error mapping ---- */

static int32_t winerr_to_code(DWORD err) {
    switch (err) {
        case ERROR_SUCCESS: return ARTHA_OK;
        case ERROR_FILE_NOT_FOUND:
        case ERROR_PATH_NOT_FOUND:
        case ERROR_INVALID_DRIVE:
        case ERROR_BAD_NETPATH:
        case ERROR_BAD_NET_NAME:
            return ARTHA_ERR_NOT_FOUND;
        case ERROR_ACCESS_DENIED:
        case ERROR_WRITE_PROTECT:
        case ERROR_PRIVILEGE_NOT_HELD:
        case ERROR_SHARING_VIOLATION:
        case ERROR_LOCK_VIOLATION:
            return ARTHA_ERR_PERM;
        case ERROR_ALREADY_EXISTS:
        case ERROR_FILE_EXISTS:
            return ARTHA_ERR_EXISTS;
        case ERROR_DIRECTORY:
            return ARTHA_ERR_NOT_DIR;
        case ERROR_DIR_NOT_EMPTY:
            return ARTHA_ERR_NOT_EMPTY;
        case ERROR_BROKEN_PIPE:
        case ERROR_NO_DATA:
        case ERROR_PIPE_NOT_CONNECTED:
            return ARTHA_ERR_PIPE;
        case ERROR_INVALID_NAME:
        case ERROR_BAD_PATHNAME:
        case ERROR_FILENAME_EXCED_RANGE:
        case ERROR_INVALID_PARAMETER:
        case ERROR_INVALID_HANDLE:
        case ERROR_NOT_A_REPARSE_POINT:
            return ARTHA_ERR_INVALID;
        case ERROR_NOT_ENOUGH_MEMORY:
        case ERROR_OUTOFMEMORY:
            return ARTHA_ERR_OOM;
        case ERROR_INSUFFICIENT_BUFFER:
        case ERROR_MORE_DATA:
            return ARTHA_ERR_TOO_LARGE;
        case ERROR_NOT_SUPPORTED:
        case ERROR_CALL_NOT_IMPLEMENTED:
            return ARTHA_ERR_UNSUPPORTED;
        default:
            return ARTHA_ERR_IO;
    }
}

int32_t artha_sys_errno_to_code(int err) {
    return winerr_to_code((DWORD)err);
}

static int32_t copy_out_bytes(const void *src, size_t len, uint8_t *buf, size_t cap, size_t *out_len) {
    if (out_len) *out_len = len;
    if (len > cap) return ARTHA_ERR_TOO_LARGE;
    if (len > 0 && (!buf || !src)) return ARTHA_ERR_INVALID;
    if (len > 0) memcpy(buf, src, len);
    return ARTHA_OK;
}

int32_t artha_sys_error_msg(int32_t code, uint8_t *buf, size_t cap, size_t *out_len) {
    const char *msg = "unknown system error";
    switch (code) {
        case ARTHA_OK: msg = "ok"; break;
        case ARTHA_ERR_INVALID: msg = "invalid argument or path"; break;
        case ARTHA_ERR_NOT_FOUND: msg = "file or resource not found"; break;
        case ARTHA_ERR_PERM: msg = "permission denied or sharing violation"; break;
        case ARTHA_ERR_EXISTS: msg = "already exists"; break;
        case ARTHA_ERR_NOT_DIR: msg = "not a directory"; break;
        case ARTHA_ERR_IS_DIR: msg = "is a directory"; break;
        case ARTHA_ERR_WOULD_BLOCK: msg = "operation would block"; break;
        case ARTHA_ERR_TIMEOUT: msg = "operation timed out"; break;
        case ARTHA_ERR_INTERRUPTED: msg = "operation interrupted"; break;
        case ARTHA_ERR_PIPE: msg = "broken pipe"; break;
        case ARTHA_ERR_CONN_REFUSED: msg = "connection refused"; break;
        case ARTHA_ERR_CONN_RESET: msg = "connection reset by peer"; break;
        case ARTHA_ERR_ADDR_IN_USE: msg = "address already in use"; break;
        case ARTHA_ERR_NOT_EMPTY: msg = "directory not empty"; break;
        case ARTHA_ERR_TOO_LARGE: msg = "buffer too small or value too large"; break;
        case ARTHA_ERR_OOM: msg = "out of memory"; break;
        case ARTHA_ERR_IO: msg = "input/output error"; break;
        case ARTHA_ERR_UNSUPPORTED: msg = "operation not supported on Windows"; break;
        case ARTHA_ERR_DNS: msg = "DNS resolution failed"; break;
        case ARTHA_ERR_VERIFY: msg = "verification failed"; break;
        case ARTHA_ERR_EOF: msg = "unexpected end of file"; break;
    }
    return copy_out_bytes(msg, strlen(msg), buf, cap, out_len);
}

int32_t artha_fs_is_windows(void) {
    return 1;
}

uint8_t artha_fs_path_sep(void) {
    return (uint8_t)'\\';
}

/* ---- UTF-8 / UTF-16 & long-path helpers ---- */

static int has_extended_prefix_w(const WCHAR *w, size_t len) {
    return len >= 4 && w[0] == L'\\' && w[1] == L'\\' && w[2] == L'?' && w[3] == L'\\';
}

static WCHAR *utf8_to_wide_checked(const uint8_t *src, size_t len, int normalize_path, int32_t *out_err) {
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
        WCHAR *empty = (WCHAR *)malloc(sizeof(WCHAR));
        if (!empty) {
            if (out_err) *out_err = ARTHA_ERR_OOM;
            return NULL;
        }
        empty[0] = L'\0';
        return empty;
    }

    int wlen = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, (const char *)src, (int)len, NULL, 0);
    if (wlen <= 0) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return NULL;
    }
    WCHAR *w = (WCHAR *)malloc(((size_t)wlen + 1) * sizeof(WCHAR));
    if (!w) {
        if (out_err) *out_err = ARTHA_ERR_OOM;
        return NULL;
    }
    int conv = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, (const char *)src, (int)len, w, wlen);
    if (conv <= 0) {
        free(w);
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return NULL;
    }
    w[wlen] = L'\0';

    if (normalize_path && !has_extended_prefix_w(w, (size_t)wlen)) {
        for (int i = 0; i < wlen; i++) {
            if (w[i] == L'/') w[i] = L'\\';
        }
        if (wlen >= 240) {
            /* Add \\?\ or \\?\UNC\ prefix for long Win32 paths */
            if (wlen >= 2 && w[0] == L'\\' && w[1] == L'\\') {
                size_t total = (size_t)wlen + 6; /* replace leading \\ with \\?\UNC\ */
                WCHAR *ext = (WCHAR *)malloc((total + 1) * sizeof(WCHAR));
                if (!ext) {
                    free(w);
                    if (out_err) *out_err = ARTHA_ERR_OOM;
                    return NULL;
                }
                memcpy(ext, L"\\\\?\\UNC\\", 8 * sizeof(WCHAR));
                memcpy(ext + 8, w + 2, ((size_t)wlen - 2) * sizeof(WCHAR));
                ext[total] = L'\0';
                free(w);
                return ext;
            }
            if ((wlen >= 3 && w[1] == L':' && w[2] == L'\\')) {
                size_t total = (size_t)wlen + 4;
                WCHAR *ext = (WCHAR *)malloc((total + 1) * sizeof(WCHAR));
                if (!ext) {
                    free(w);
                    if (out_err) *out_err = ARTHA_ERR_OOM;
                    return NULL;
                }
                memcpy(ext, L"\\\\?\\", 4 * sizeof(WCHAR));
                memcpy(ext + 4, w, (size_t)wlen * sizeof(WCHAR));
                ext[total] = L'\0';
                free(w);
                return ext;
            }
            DWORD full_len = GetFullPathNameW(w, 0, NULL, NULL);
            if (full_len > 0) {
                WCHAR *full = (WCHAR *)malloc(((size_t)full_len + 8) * sizeof(WCHAR));
                if (full) {
                    DWORD got = GetFullPathNameW(w, full_len, full + 4, NULL);
                    if (got > 0 && got < full_len) {
                        if (got >= 2 && full[4] == L'\\' && full[5] == L'\\') {
                            size_t total = (size_t)got + 6;
                            WCHAR *ext = (WCHAR *)malloc((total + 1) * sizeof(WCHAR));
                            if (ext) {
                                memcpy(ext, L"\\\\?\\UNC\\", 8 * sizeof(WCHAR));
                                memcpy(ext + 8, full + 6, ((size_t)got - 2) * sizeof(WCHAR));
                                ext[total] = L'\0';
                                free(full);
                                free(w);
                                return ext;
                            }
                        } else {
                            memcpy(full, L"\\\\?\\", 4 * sizeof(WCHAR));
                            full[4 + got] = L'\0';
                            free(w);
                            return full;
                        }
                    }
                    free(full);
                }
            }
        }
    }
    return w;
}

static int32_t wide_to_utf8_out(const WCHAR *w, size_t wlen, uint8_t *buf, size_t cap, size_t *out_len) {
    if (wlen == 0) {
        if (out_len) *out_len = 0;
        return ARTHA_OK;
    }
    int n = WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, w, (int)wlen, NULL, 0, NULL, NULL);
    if (n <= 0) return ARTHA_ERR_INVALID;
    if (out_len) *out_len = (size_t)n;
    if ((size_t)n > cap) return ARTHA_ERR_TOO_LARGE;
    if (!buf) return ARTHA_ERR_INVALID;
    int got = WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, w, (int)wlen, (char *)buf, n, NULL, NULL);
    if (got <= 0) return ARTHA_ERR_IO;
    return ARTHA_OK;
}

/* ---- Resource helpers ---- */

static void reset_resource(ArthaResource *res) {
    if (res) {
        res->raw = ARTHA_INVALID_HANDLE_VALUE;
        res->kind = ARTHA_RES_NONE;
        res->flags = ARTHA_RES_BORROWED;
    }
}

static int res_to_handle(const ArthaResource *res, int allow_std, HANDLE *out_h) {
    if (!res || res->raw == ARTHA_INVALID_HANDLE_VALUE) return 0;
    if (res->kind == ARTHA_RES_FILE || (allow_std && res->kind == ARTHA_RES_STD_STREAM)) {
        HANDLE h = (HANDLE)(uintptr_t)res->raw;
        if (!h || h == INVALID_HANDLE_VALUE) return 0;
        *out_h = h;
        return 1;
    }
    return 0;
}

static void filetime_to_unix(FILETIME ft, int64_t *out_sec, int64_t *out_nsec) {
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
}

static void fill_stat_attrs(DWORD attrs, DWORD size_hi, DWORD size_lo,
                            FILETIME mtime, FILETIME atime, FILETIME ctime,
                            int preserve_reparse, ArthaStat *out) {
    out->size = ((uint64_t)size_hi << 32) | (uint64_t)size_lo;
    filetime_to_unix(mtime, &out->mtime_sec, &out->mtime_nsec);
    filetime_to_unix(atime, &out->atime_sec, &out->atime_nsec);
    filetime_to_unix(ctime, &out->ctime_sec, &out->ctime_nsec);
    /* Windows exposes coarse read-only bit rather than POSIX rwx modes */
    out->mode = (attrs & FILE_ATTRIBUTE_READONLY) ? 0444u : 0666u;
    if (preserve_reparse && (attrs & FILE_ATTRIBUTE_REPARSE_POINT)) {
        out->file_type = ARTHA_FT_SYMLINK;
    } else if (attrs & FILE_ATTRIBUTE_DIRECTORY) {
        out->file_type = ARTHA_FT_DIR;
        out->mode |= 0111u;
    } else {
        out->file_type = ARTHA_FT_FILE;
    }
}

/* ---- Portable Native Resource Handle API ---- */

int32_t artha_res_is_valid(const ArthaResource *res) {
    if (!res) return 0;
    return (res->kind != ARTHA_RES_NONE && res->raw != ARTHA_INVALID_HANDLE_VALUE) ? 1 : 0;
}

int32_t artha_res_std_stream(uint32_t which, ArthaResource *out_res) {
    if (!out_res) return ARTHA_ERR_INVALID;
    reset_resource(out_res);
    DWORD id;
    if (which == ARTHA_STD_INPUT) id = STD_INPUT_HANDLE;
    else if (which == ARTHA_STD_OUTPUT) id = STD_OUTPUT_HANDLE;
    else if (which == ARTHA_STD_ERROR) id = STD_ERROR_HANDLE;
    else return ARTHA_ERR_INVALID;
    HANDLE h = GetStdHandle(id);
    if (!h || h == INVALID_HANDLE_VALUE) return ARTHA_ERR_IO;
    out_res->raw = (uint64_t)(uintptr_t)h;
    out_res->kind = ARTHA_RES_STD_STREAM;
    out_res->flags = ARTHA_RES_BORROWED;
    return ARTHA_OK;
}

int32_t artha_res_from_posix_fd(int32_t fd, uint32_t kind, uint32_t owned, ArthaResource *out_res) {
    (void)fd; (void)kind; (void)owned;
    if (out_res) reset_resource(out_res);
    /* Strictly refuse to conflate CRT integer fds with native Win32 HANDLEs. */
    return ARTHA_ERR_UNSUPPORTED;
}

int32_t artha_res_open(const uint8_t *path, size_t path_len, uint32_t flags, uint32_t mode, ArthaResource *out_res) {
    (void)mode;
    if (!out_res || path_len == 0) return ARTHA_ERR_INVALID;
    reset_resource(out_res);

    int32_t err = ARTHA_OK;
    WCHAR *wpath = utf8_to_wide_checked(path, path_len, 1, &err);
    if (!wpath) return err;

    int r = (flags & ARTHA_O_READ) != 0;
    int w = (flags & ARTHA_O_WRITE) != 0;
    int a = (flags & ARTHA_O_APPEND) != 0;
    if (!r && !w) {
        free(wpath);
        return ARTHA_ERR_INVALID;
    }

    DWORD access = 0;
    if (r) access |= GENERIC_READ;
    if (w) access |= a ? FILE_APPEND_DATA : GENERIC_WRITE;

    DWORD disp;
    int c = (flags & ARTHA_O_CREATE) != 0;
    int t = (flags & ARTHA_O_TRUNC) != 0;
    int e = (flags & ARTHA_O_EXCL) != 0;
    if (c && e) disp = CREATE_NEW;
    else if (c && t) disp = CREATE_ALWAYS;
    else if (c) disp = OPEN_ALWAYS;
    else if (t) disp = TRUNCATE_EXISTING;
    else disp = OPEN_EXISTING;

    DWORD attrs = FILE_ATTRIBUTE_NORMAL;
    if (flags & ARTHA_O_NOFOLLOW) attrs |= FILE_FLAG_OPEN_REPARSE_POINT;

    HANDLE h = CreateFileW(
        wpath,
        access,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        NULL,
        disp,
        attrs,
        NULL
    );
    DWORD werr = GetLastError();
    if (h == INVALID_HANDLE_VALUE) {
        DWORD fattrs = GetFileAttributesW(wpath);
        free(wpath);
        if (fattrs != INVALID_FILE_ATTRIBUTES && (fattrs & FILE_ATTRIBUTE_DIRECTORY)) {
            return ARTHA_ERR_IS_DIR;
        }
        return winerr_to_code(werr);
    }

    /* Check if CreateFileW accidentally opened a directory */
    BY_HANDLE_FILE_INFORMATION info;
    if (GetFileInformationByHandle(h, &info) && (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY)) {
        CloseHandle(h);
        free(wpath);
        return ARTHA_ERR_IS_DIR;
    }
    free(wpath);

    out_res->raw = (uint64_t)(uintptr_t)h;
    out_res->kind = ARTHA_RES_FILE;
    out_res->flags = ARTHA_RES_OWNED;
    return ARTHA_OK;
}

int32_t artha_res_close(ArthaResource *res) {
    if (!res) return ARTHA_ERR_INVALID;
    if (res->kind == ARTHA_RES_NONE || res->raw == ARTHA_INVALID_HANDLE_VALUE) {
        reset_resource(res);
        return ARTHA_OK;
    }
    if (res->kind == ARTHA_RES_DIR) {
        return artha_dir_res_close(res);
    }
    if (res->kind == ARTHA_RES_PROCESS) {
        return ARTHA_ERR_INVALID; /* Process resources hold ArthaWinProc*; close via artha_proc_close_res. */
    }
    if (res->kind == ARTHA_RES_SOCKET) {
        return ARTHA_ERR_INVALID; /* Socket resources hold Win32 SOCKET; close via artha_net_res_close. */
    }
    if (res->kind == ARTHA_RES_STD_STREAM || (res->flags & ARTHA_RES_OWNED) == 0u) {
        reset_resource(res);
        return ARTHA_OK;
    }
    HANDLE h = INVALID_HANDLE_VALUE;
    if (!res_to_handle(res, 0, &h)) {
        reset_resource(res);
        return ARTHA_ERR_INVALID;
    }
    reset_resource(res);
    return CloseHandle(h) ? ARTHA_OK : winerr_to_code(GetLastError());
}

int64_t artha_res_read(const ArthaResource *res, uint8_t *buf, size_t len, int32_t *out_err) {
    if (out_err) *out_err = ARTHA_OK;
    HANDLE h = INVALID_HANDLE_VALUE;
    if (!res_to_handle(res, 1, &h)) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return -1;
    }
    if (len == 0) return 0;
    if (!buf) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return -1;
    }
    DWORD want = (len > 0x7FFF0000u) ? 0x7FFF0000u : (DWORD)len;
    DWORD got = 0;
    if (!ReadFile(h, buf, want, &got, NULL)) {
        DWORD werr = GetLastError();
        if (werr == ERROR_HANDLE_EOF || werr == ERROR_BROKEN_PIPE) {
            return 0;
        }
        if (out_err) *out_err = winerr_to_code(werr);
        return -1;
    }
    return (int64_t)got;
}

int64_t artha_res_write(const ArthaResource *res, const uint8_t *buf, size_t len, int32_t *out_err) {
    if (out_err) *out_err = ARTHA_OK;
    HANDLE h = INVALID_HANDLE_VALUE;
    if (!res_to_handle(res, 1, &h)) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return -1;
    }
    if (len == 0) return 0;
    if (!buf) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return -1;
    }
    DWORD want = (len > 0x7FFF0000u) ? 0x7FFF0000u : (DWORD)len;
    DWORD written = 0;
    if (!WriteFile(h, buf, want, &written, NULL)) {
        if (out_err) *out_err = winerr_to_code(GetLastError());
        return -1;
    }
    return (int64_t)written;
}

int64_t artha_res_seek(const ArthaResource *res, int64_t offset, int32_t whence, int32_t *out_err) {
    if (out_err) *out_err = ARTHA_OK;
    HANDLE h = INVALID_HANDLE_VALUE;
    if (!res_to_handle(res, 0, &h)) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return -1;
    }
    DWORD method;
    if (whence == ARTHA_SEEK_SET) method = FILE_BEGIN;
    else if (whence == ARTHA_SEEK_CUR) method = FILE_CURRENT;
    else if (whence == ARTHA_SEEK_END) method = FILE_END;
    else {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return -1;
    }
    LARGE_INTEGER dist, pos;
    dist.QuadPart = offset;
    pos.QuadPart = 0;
    if (!SetFilePointerEx(h, dist, &pos, method)) {
        if (out_err) *out_err = winerr_to_code(GetLastError());
        return -1;
    }
    return (int64_t)pos.QuadPart;
}

int32_t artha_res_flush(const ArthaResource *res) {
    HANDLE h = INVALID_HANDLE_VALUE;
    if (!res_to_handle(res, 1, &h)) return ARTHA_ERR_INVALID;
    if (FlushFileBuffers(h)) return ARTHA_OK;
    DWORD werr = GetLastError();
    if (res->kind == ARTHA_RES_STD_STREAM &&
        (werr == ERROR_INVALID_FUNCTION || werr == ERROR_INVALID_HANDLE)) {
        return ARTHA_OK;
    }
    return winerr_to_code(werr);
}

int32_t artha_res_truncate(const ArthaResource *res, uint64_t size) {
    HANDLE h = INVALID_HANDLE_VALUE;
    if (!res_to_handle(res, 0, &h)) return ARTHA_ERR_INVALID;
    if (size > (uint64_t)INT64_MAX) return ARTHA_ERR_INVALID;

    LARGE_INTEGER zero, cur, target;
    zero.QuadPart = 0;
    cur.QuadPart = 0;
    if (!SetFilePointerEx(h, zero, &cur, FILE_CURRENT)) {
        return winerr_to_code(GetLastError());
    }
    target.QuadPart = (LONGLONG)size;
    if (!SetFilePointerEx(h, target, NULL, FILE_BEGIN)) {
        return winerr_to_code(GetLastError());
    }
    int32_t rc = SetEndOfFile(h) ? ARTHA_OK : winerr_to_code(GetLastError());
    /* Restore caller's file offset (matches POSIX ftruncate) */
    SetFilePointerEx(h, cur, NULL, FILE_BEGIN);
    return rc;
}

int32_t artha_res_stat(const ArthaResource *res, ArthaStat *out) {
    if (!out) return ARTHA_ERR_INVALID;
    HANDLE h = INVALID_HANDLE_VALUE;
    if (!res_to_handle(res, 1, &h)) return ARTHA_ERR_INVALID;
    BY_HANDLE_FILE_INFORMATION info;
    if (!GetFileInformationByHandle(h, &info)) {
        return winerr_to_code(GetLastError());
    }
    fill_stat_attrs(
        info.dwFileAttributes,
        info.nFileSizeHigh,
        info.nFileSizeLow,
        info.ftLastWriteTime,
        info.ftLastAccessTime,
        info.ftCreationTime,
        0,
        out
    );
    return ARTHA_OK;
}

/* ---- Legacy FD stubs (refuse CRT fd usage on Windows) ---- */

int32_t artha_fd_open(const uint8_t *path, size_t path_len, uint32_t flags, uint32_t mode, int32_t *out_fd) {
    (void)path; (void)path_len; (void)flags; (void)mode; (void)out_fd;
    return ARTHA_ERR_UNSUPPORTED;
}
int32_t artha_fd_close(int32_t fd) { (void)fd; return ARTHA_ERR_UNSUPPORTED; }
int64_t artha_fd_read(int32_t fd, uint8_t *buf, size_t len, int32_t *out_err) {
    (void)fd; (void)buf; (void)len;
    if (out_err) *out_err = ARTHA_ERR_UNSUPPORTED;
    return -1;
}
int64_t artha_fd_write(int32_t fd, const uint8_t *buf, size_t len, int32_t *out_err) {
    (void)fd; (void)buf; (void)len;
    if (out_err) *out_err = ARTHA_ERR_UNSUPPORTED;
    return -1;
}
int64_t artha_fd_seek(int32_t fd, int64_t offset, int32_t whence, int32_t *out_err) {
    (void)fd; (void)offset; (void)whence;
    if (out_err) *out_err = ARTHA_ERR_UNSUPPORTED;
    return -1;
}
int32_t artha_fd_flush(int32_t fd) { (void)fd; return ARTHA_ERR_UNSUPPORTED; }
int32_t artha_fd_truncate(int32_t fd, uint64_t size) { (void)fd; (void)size; return ARTHA_ERR_UNSUPPORTED; }
int32_t artha_fd_stat(int32_t fd, ArthaStat *out) { (void)fd; (void)out; return ARTHA_ERR_UNSUPPORTED; }

/* ---- Filesystem ---- */

int32_t artha_fs_stat(const uint8_t *path, size_t path_len, int32_t follow, ArthaStat *out) {
    if (!out || path_len == 0) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    WCHAR *wpath = utf8_to_wide_checked(path, path_len, 1, &err);
    if (!wpath) return err;

    WIN32_FILE_ATTRIBUTE_DATA fad;
    if (!GetFileAttributesExW(wpath, GetFileExInfoStandard, &fad)) {
        DWORD werr = GetLastError();
        free(wpath);
        return winerr_to_code(werr);
    }

    if (!follow || (fad.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) == 0) {
        free(wpath);
        fill_stat_attrs(
            fad.dwFileAttributes,
            fad.nFileSizeHigh,
            fad.nFileSizeLow,
            fad.ftLastWriteTime,
            fad.ftLastAccessTime,
            fad.ftCreationTime,
            !follow,
            out
        );
        return ARTHA_OK;
    }

    /* Follow symlink/junction to target attributes */
    HANDLE h = CreateFileW(
        wpath,
        FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        NULL,
        OPEN_EXISTING,
        FILE_FLAG_BACKUP_SEMANTICS,
        NULL
    );
    DWORD werr = GetLastError();
    free(wpath);
    if (h == INVALID_HANDLE_VALUE) {
        return winerr_to_code(werr);
    }
    BY_HANDLE_FILE_INFORMATION info;
    BOOL ok = GetFileInformationByHandle(h, &info);
    werr = GetLastError();
    CloseHandle(h);
    if (!ok) return winerr_to_code(werr);
    fill_stat_attrs(
        info.dwFileAttributes,
        info.nFileSizeHigh,
        info.nFileSizeLow,
        info.ftLastWriteTime,
        info.ftLastAccessTime,
        info.ftCreationTime,
        0,
        out
    );
    return ARTHA_OK;
}

int32_t artha_fs_exists(const uint8_t *path, size_t path_len, int32_t follow) {
    ArthaStat st;
    return artha_fs_stat(path, path_len, follow, &st) == ARTHA_OK ? 1 : 0;
}

int32_t artha_fs_mkdir(const uint8_t *path, size_t path_len, uint32_t mode) {
    (void)mode;
    if (path_len == 0) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    WCHAR *wpath = utf8_to_wide_checked(path, path_len, 1, &err);
    if (!wpath) return err;
    BOOL ok = CreateDirectoryW(wpath, NULL);
    DWORD werr = GetLastError();
    free(wpath);
    return ok ? ARTHA_OK : winerr_to_code(werr);
}

int32_t artha_fs_rmdir(const uint8_t *path, size_t path_len) {
    if (path_len == 0) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    WCHAR *wpath = utf8_to_wide_checked(path, path_len, 1, &err);
    if (!wpath) return err;
    BOOL ok = RemoveDirectoryW(wpath);
    DWORD werr = GetLastError();
    free(wpath);
    return ok ? ARTHA_OK : winerr_to_code(werr);
}

int32_t artha_fs_unlink(const uint8_t *path, size_t path_len) {
    if (path_len == 0) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    WCHAR *wpath = utf8_to_wide_checked(path, path_len, 1, &err);
    if (!wpath) return err;

    DWORD attrs = GetFileAttributesW(wpath);
    if (attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_DIRECTORY)) {
        if (attrs & FILE_ATTRIBUTE_REPARSE_POINT) {
            /* Safely unlink directory symlink / junction WITHOUT touching its target */
            BOOL ok = RemoveDirectoryW(wpath);
            DWORD werr = GetLastError();
            free(wpath);
            return ok ? ARTHA_OK : winerr_to_code(werr);
        }
        free(wpath);
        return ARTHA_ERR_IS_DIR;
    }

    BOOL ok = DeleteFileW(wpath);
    DWORD werr = GetLastError();
    free(wpath);
    return ok ? ARTHA_OK : winerr_to_code(werr);
}

int32_t artha_fs_rename(const uint8_t *old_p, size_t old_len, const uint8_t *new_p, size_t new_len) {
    if (old_len == 0 || new_len == 0) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    WCHAR *wo = utf8_to_wide_checked(old_p, old_len, 1, &err);
    if (!wo) return err;
    WCHAR *wn = utf8_to_wide_checked(new_p, new_len, 1, &err);
    if (!wn) { free(wo); return err; }

    DWORD oa = GetFileAttributesW(wo);
    DWORD na = GetFileAttributesW(wn);
    if (oa != INVALID_FILE_ATTRIBUTES && na != INVALID_FILE_ATTRIBUTES) {
        int o_dir = (oa & FILE_ATTRIBUTE_DIRECTORY) != 0;
        int n_dir = (na & FILE_ATTRIBUTE_DIRECTORY) != 0;
        if (!o_dir && n_dir) { free(wo); free(wn); return ARTHA_ERR_IS_DIR; }
        if (o_dir && !n_dir) { free(wo); free(wn); return ARTHA_ERR_NOT_DIR; }
    }

    BOOL ok = MoveFileExW(wo, wn, MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH);
    DWORD werr = GetLastError();
    free(wo);
    free(wn);
    return ok ? ARTHA_OK : winerr_to_code(werr);
}

int32_t artha_fs_symlink(const uint8_t *target, size_t t_len, const uint8_t *link_p, size_t l_len) {
    if (t_len == 0 || l_len == 0) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    WCHAR *wt = utf8_to_wide_checked(target, t_len, 1, &err);
    if (!wt) return err;
    WCHAR *wl = utf8_to_wide_checked(link_p, l_len, 1, &err);
    if (!wl) { free(wt); return err; }

    DWORD flags = SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE;
    DWORD tattrs = GetFileAttributesW(wt);
    if (tattrs != INVALID_FILE_ATTRIBUTES && (tattrs & FILE_ATTRIBUTE_DIRECTORY)) {
        flags |= SYMBOLIC_LINK_FLAG_DIRECTORY;
    }

    BOOL ok = CreateSymbolicLinkW(wl, wt, flags);
    DWORD werr = GetLastError();
    free(wt);
    free(wl);
    return ok ? ARTHA_OK : winerr_to_code(werr);
}

int32_t artha_fs_readlink(const uint8_t *path, size_t path_len, uint8_t *buf, size_t cap, size_t *out_len) {
    if (path_len == 0 || !out_len) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    WCHAR *wpath = utf8_to_wide_checked(path, path_len, 1, &err);
    if (!wpath) return err;

    HANDLE h = CreateFileW(
        wpath,
        FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        NULL,
        OPEN_EXISTING,
        FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
        NULL
    );
    DWORD werr = GetLastError();
    free(wpath);
    if (h == INVALID_HANDLE_VALUE) return winerr_to_code(werr);

    uint8_t rbuf[MAXIMUM_REPARSE_DATA_BUFFER_SIZE];
    DWORD bytes = 0;
    BOOL ok = DeviceIoControl(h, FSCTL_GET_REPARSE_POINT, NULL, 0, rbuf, sizeof(rbuf), &bytes, NULL);
    werr = GetLastError();
    CloseHandle(h);
    if (!ok) return winerr_to_code(werr);

    ARTHA_REPARSE_DATA_BUFFER *rdb = (ARTHA_REPARSE_DATA_BUFFER *)rbuf;
    if (bytes < offsetof(ARTHA_REPARSE_DATA_BUFFER, SymbolicLinkReparseBuffer.PathBuffer)) {
        return ARTHA_ERR_INVALID;
    }
    const WCHAR *target = NULL;
    size_t tchars = 0;
    if (rdb->ReparseTag == IO_REPARSE_TAG_SYMLINK) {
        size_t max_bytes = (bytes > offsetof(ARTHA_REPARSE_DATA_BUFFER, SymbolicLinkReparseBuffer.PathBuffer))
            ? (bytes - offsetof(ARTHA_REPARSE_DATA_BUFFER, SymbolicLinkReparseBuffer.PathBuffer))
            : 0;
        USHORT off_b = rdb->SymbolicLinkReparseBuffer.PrintNameOffset;
        USHORT len_b = rdb->SymbolicLinkReparseBuffer.PrintNameLength;
        if (len_b == 0) {
            off_b = rdb->SymbolicLinkReparseBuffer.SubstituteNameOffset;
            len_b = rdb->SymbolicLinkReparseBuffer.SubstituteNameLength;
            if ((size_t)off_b + (size_t)len_b > max_bytes || (off_b % sizeof(WCHAR)) != 0 || (len_b % sizeof(WCHAR)) != 0) {
                return ARTHA_ERR_INVALID;
            }
            target = rdb->SymbolicLinkReparseBuffer.PathBuffer + (off_b / sizeof(WCHAR));
            tchars = len_b / sizeof(WCHAR);
            if (tchars >= 4 && target[0] == L'\\' && target[1] == L'?' && target[2] == L'?' && target[3] == L'\\') {
                target += 4;
                tchars -= 4;
            }
        } else {
            if ((size_t)off_b + (size_t)len_b > max_bytes || (off_b % sizeof(WCHAR)) != 0 || (len_b % sizeof(WCHAR)) != 0) {
                return ARTHA_ERR_INVALID;
            }
            target = rdb->SymbolicLinkReparseBuffer.PathBuffer + (off_b / sizeof(WCHAR));
            tchars = len_b / sizeof(WCHAR);
        }
    } else if (rdb->ReparseTag == IO_REPARSE_TAG_MOUNT_POINT) {
        size_t max_bytes = (bytes > offsetof(ARTHA_REPARSE_DATA_BUFFER, MountPointReparseBuffer.PathBuffer))
            ? (bytes - offsetof(ARTHA_REPARSE_DATA_BUFFER, MountPointReparseBuffer.PathBuffer))
            : 0;
        USHORT off_b = rdb->MountPointReparseBuffer.SubstituteNameOffset;
        USHORT len_b = rdb->MountPointReparseBuffer.SubstituteNameLength;
        if ((size_t)off_b + (size_t)len_b > max_bytes || (off_b % sizeof(WCHAR)) != 0 || (len_b % sizeof(WCHAR)) != 0) {
            return ARTHA_ERR_INVALID;
        }
        target = rdb->MountPointReparseBuffer.PathBuffer + (off_b / sizeof(WCHAR));
        tchars = len_b / sizeof(WCHAR);
        if (tchars >= 4 && target[0] == L'\\' && target[1] == L'?' && target[2] == L'?' && target[3] == L'\\') {
            target += 4;
            tchars -= 4;
        }
    } else {
        return ARTHA_ERR_UNSUPPORTED;
    }

    return wide_to_utf8_out(target, tchars, buf, cap, out_len);
}

int32_t artha_fs_chmod(const uint8_t *path, size_t path_len, uint32_t mode) {
    if (path_len == 0) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    WCHAR *wpath = utf8_to_wide_checked(path, path_len, 1, &err);
    if (!wpath) return err;
    DWORD attrs = GetFileAttributesW(wpath);
    if (attrs == INVALID_FILE_ATTRIBUTES) {
        DWORD werr = GetLastError();
        free(wpath);
        return winerr_to_code(werr);
    }
    /* Windows only supports coarse read-only flag; POSIX rwx/uid/gid bits are ignored. */
    if ((mode & 0222u) == 0u) attrs |= FILE_ATTRIBUTE_READONLY;
    else attrs &= ~FILE_ATTRIBUTE_READONLY;
    BOOL ok = SetFileAttributesW(wpath, attrs);
    DWORD werr = GetLastError();
    free(wpath);
    return ok ? ARTHA_OK : winerr_to_code(werr);
}

int32_t artha_fs_realpath(const uint8_t *path, size_t path_len, uint8_t *buf, size_t cap, size_t *out_len) {
    if (path_len == 0 || !out_len) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    WCHAR *wpath = utf8_to_wide_checked(path, path_len, 1, &err);
    if (!wpath) return err;

    HANDLE h = CreateFileW(
        wpath,
        FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        NULL,
        OPEN_EXISTING,
        FILE_FLAG_BACKUP_SEMANTICS,
        NULL
    );
    DWORD werr = GetLastError();
    free(wpath);
    if (h == INVALID_HANDLE_VALUE) return winerr_to_code(werr);

    DWORD need = GetFinalPathNameByHandleW(h, NULL, 0, VOLUME_NAME_DOS);
    if (need == 0) {
        werr = GetLastError();
        CloseHandle(h);
        return winerr_to_code(werr);
    }
    WCHAR *final_w = (WCHAR *)malloc(((size_t)need + 1) * sizeof(WCHAR));
    if (!final_w) {
        CloseHandle(h);
        return ARTHA_ERR_OOM;
    }
    DWORD got = GetFinalPathNameByHandleW(h, final_w, need, VOLUME_NAME_DOS);
    werr = GetLastError();
    CloseHandle(h);
    if (got == 0 || got >= need) {
        free(final_w);
        return winerr_to_code(werr);
    }

    const WCHAR *out_w = final_w;
    size_t out_wlen = (size_t)got;
    WCHAR *unc_fixed = NULL;
    if (out_wlen >= 8 && wcsncmp(out_w, L"\\\\?\\UNC\\", 8) == 0) {
        size_t nl = out_wlen - 6;
        if (nl < MAX_PATH) {
            unc_fixed = (WCHAR *)malloc((nl + 1) * sizeof(WCHAR));
            if (unc_fixed) {
                unc_fixed[0] = L'\\';
                unc_fixed[1] = L'\\';
                memcpy(unc_fixed + 2, out_w + 8, (out_wlen - 8) * sizeof(WCHAR));
                unc_fixed[nl] = L'\0';
                out_w = unc_fixed;
                out_wlen = nl;
            }
        }
    } else if (out_wlen >= 4 && has_extended_prefix_w(out_w, out_wlen) && (out_wlen - 4) < MAX_PATH) {
        out_w += 4;
        out_wlen -= 4;
    }

    int32_t rc = wide_to_utf8_out(out_w, out_wlen, buf, cap, out_len);
    free(unc_fixed);
    free(final_w);
    return rc;
}

int32_t artha_fs_getcwd(uint8_t *buf, size_t cap, size_t *out_len) {
    if (!out_len) return ARTHA_ERR_INVALID;
    DWORD need = GetCurrentDirectoryW(0, NULL);
    if (need == 0) return winerr_to_code(GetLastError());
    WCHAR *w = (WCHAR *)malloc(((size_t)need + 1) * sizeof(WCHAR));
    if (!w) return ARTHA_ERR_OOM;
    DWORD got = GetCurrentDirectoryW(need, w);
    DWORD werr = GetLastError();
    if (got == 0 || got >= need) {
        free(w);
        return winerr_to_code(werr);
    }
    int32_t rc = wide_to_utf8_out(w, (size_t)got, buf, cap, out_len);
    free(w);
    return rc;
}

int32_t artha_fs_chdir(const uint8_t *path, size_t path_len) {
    if (path_len == 0) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    WCHAR *wpath = utf8_to_wide_checked(path, path_len, 1, &err);
    if (!wpath) return err;
    BOOL ok = SetCurrentDirectoryW(wpath);
    DWORD werr = GetLastError();
    free(wpath);
    return ok ? ARTHA_OK : winerr_to_code(werr);
}

int32_t artha_fs_temp_dir(uint8_t *buf, size_t cap, size_t *out_len) {
    if (!out_len) return ARTHA_ERR_INVALID;
    WCHAR tmp[MAX_PATH + 2];
    DWORD got = GetTempPathW(MAX_PATH + 1, tmp);
    if (got == 0 || got > MAX_PATH + 1) {
        return winerr_to_code(GetLastError());
    }
    /* Trim trailing backslash unless root like C:\ */
    while (got > 3 && tmp[got - 1] == L'\\') {
        got--;
    }
    return wide_to_utf8_out(tmp, (size_t)got, buf, cap, out_len);
}

static uint64_t splitmix64_next(uint64_t *x) {
    uint64_t z = (*x += 0x9e3779b97f4a7c15ULL);
    z = (z ^ (z >> 30)) * 0xbf58476d1ce4e5b9ULL;
    z = (z ^ (z >> 27)) * 0x94d049bb133111ebULL;
    return z ^ (z >> 31);
}

static WCHAR *build_temp_candidate_w(const WCHAR *dir, size_t dlen, const WCHAR *prefix, size_t plen, uint64_t rnd, int32_t *out_err) {
    static const WCHAR HEX[] = L"0123456789abcdef";
    int need_sep = (dlen > 0 && dir[dlen - 1] != L'\\' && dir[dlen - 1] != L'/');
    size_t total = dlen + (size_t)need_sep + plen + 12;
    WCHAR *out = (WCHAR *)malloc((total + 1) * sizeof(WCHAR));
    if (!out) {
        if (out_err) *out_err = ARTHA_ERR_OOM;
        return NULL;
    }
    size_t off = 0;
    memcpy(out + off, dir, dlen * sizeof(WCHAR)); off += dlen;
    if (need_sep) out[off++] = L'\\';
    memcpy(out + off, prefix, plen * sizeof(WCHAR)); off += plen;
    for (int i = 0; i < 12; i++) {
        out[off++] = HEX[(rnd >> (i * 4)) & 0xFu];
    }
    out[off] = L'\0';
    return out;
}

int32_t artha_fs_mkstemp_res(const uint8_t *dir, size_t dir_len, const uint8_t *prefix, size_t p_len,
                             uint8_t *out_path, size_t cap, size_t *out_len, ArthaResource *out_res) {
    if (!out_len || !out_res) return ARTHA_ERR_INVALID;
    reset_resource(out_res);

    int32_t err = ARTHA_OK;
    WCHAR *wdir = NULL;
    if (dir_len > 0) {
        wdir = utf8_to_wide_checked(dir, dir_len, 1, &err);
        if (!wdir) return err;
    } else {
        WCHAR tmp[MAX_PATH + 2];
        DWORD got = GetTempPathW(MAX_PATH + 1, tmp);
        if (got == 0) return winerr_to_code(GetLastError());
        wdir = (WCHAR *)malloc(((size_t)got + 1) * sizeof(WCHAR));
        if (!wdir) return ARTHA_ERR_OOM;
        memcpy(wdir, tmp, (size_t)got * sizeof(WCHAR));
        wdir[got] = L'\0';
    }
    WCHAR *wpfx = NULL;
    if (p_len > 0) {
        wpfx = utf8_to_wide_checked(prefix, p_len, 0, &err);
        if (!wpfx) { free(wdir); return err; }
    } else {
        wpfx = (WCHAR *)malloc(7 * sizeof(WCHAR));
        if (!wpfx) { free(wdir); return ARTHA_ERR_OOM; }
        memcpy(wpfx, L"artha_", 7 * sizeof(WCHAR));
    }

    size_t dlen = wcslen(wdir);
    size_t plen = wcslen(wpfx);
    uint64_t seed = GetTickCount64()
        ^ ((uint64_t)GetCurrentProcessId() << 24)
        ^ ((uint64_t)GetCurrentThreadId() << 40)
        ^ (uint64_t)InterlockedIncrement64(&g_temp_seq);

    for (int attempt = 0; attempt < 100; attempt++) {
        uint64_t r = splitmix64_next(&seed);
        WCHAR *cand = build_temp_candidate_w(wdir, dlen, wpfx, plen, r, &err);
        if (!cand) { free(wdir); free(wpfx); return err; }
        HANDLE h = CreateFileW(
            cand,
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            NULL,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            NULL
        );
        if (h != INVALID_HANDLE_VALUE) {
            int32_t rc = wide_to_utf8_out(cand, wcslen(cand), out_path, cap, out_len);
            if (rc != ARTHA_OK) {
                CloseHandle(h);
                DeleteFileW(cand);
                free(cand); free(wdir); free(wpfx);
                return rc;
            }
            free(cand); free(wdir); free(wpfx);
            out_res->raw = (uint64_t)(uintptr_t)h;
            out_res->kind = ARTHA_RES_FILE;
            out_res->flags = ARTHA_RES_OWNED;
            return ARTHA_OK;
        }
        DWORD werr = GetLastError();
        free(cand);
        if (werr != ERROR_FILE_EXISTS && werr != ERROR_ALREADY_EXISTS) {
            free(wdir); free(wpfx);
            return winerr_to_code(werr);
        }
    }
    free(wdir); free(wpfx);
    return ARTHA_ERR_EXISTS;
}

int32_t artha_fs_mkstemp(const uint8_t *dir, size_t dir_len, const uint8_t *prefix, size_t p_len,
                         uint8_t *out_path, size_t cap, size_t *out_len, int32_t *out_fd) {
    (void)dir; (void)dir_len; (void)prefix; (void)p_len;
    (void)out_path; (void)cap; (void)out_len; (void)out_fd;
    return ARTHA_ERR_UNSUPPORTED;
}

int32_t artha_fs_mkdtemp(const uint8_t *dir, size_t dir_len, const uint8_t *prefix, size_t p_len,
                         uint8_t *out_path, size_t cap, size_t *out_len) {
    if (!out_len) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    WCHAR *wdir = NULL;
    if (dir_len > 0) {
        wdir = utf8_to_wide_checked(dir, dir_len, 1, &err);
        if (!wdir) return err;
    } else {
        WCHAR tmp[MAX_PATH + 2];
        DWORD got = GetTempPathW(MAX_PATH + 1, tmp);
        if (got == 0) return winerr_to_code(GetLastError());
        wdir = (WCHAR *)malloc(((size_t)got + 1) * sizeof(WCHAR));
        if (!wdir) return ARTHA_ERR_OOM;
        memcpy(wdir, tmp, (size_t)got * sizeof(WCHAR));
        wdir[got] = L'\0';
    }
    WCHAR *wpfx = NULL;
    if (p_len > 0) {
        wpfx = utf8_to_wide_checked(prefix, p_len, 0, &err);
        if (!wpfx) { free(wdir); return err; }
    } else {
        wpfx = (WCHAR *)malloc(7 * sizeof(WCHAR));
        if (!wpfx) { free(wdir); return ARTHA_ERR_OOM; }
        memcpy(wpfx, L"artha_", 7 * sizeof(WCHAR));
    }

    size_t dlen = wcslen(wdir);
    size_t plen = wcslen(wpfx);
    uint64_t seed = GetTickCount64()
        ^ ((uint64_t)GetCurrentProcessId() << 24)
        ^ ((uint64_t)GetCurrentThreadId() << 40)
        ^ (uint64_t)InterlockedIncrement64(&g_temp_seq);

    for (int attempt = 0; attempt < 100; attempt++) {
        uint64_t r = splitmix64_next(&seed);
        WCHAR *cand = build_temp_candidate_w(wdir, dlen, wpfx, plen, r, &err);
        if (!cand) { free(wdir); free(wpfx); return err; }
        if (CreateDirectoryW(cand, NULL)) {
            int32_t rc = wide_to_utf8_out(cand, wcslen(cand), out_path, cap, out_len);
            if (rc != ARTHA_OK) {
                RemoveDirectoryW(cand);
            }
            free(cand); free(wdir); free(wpfx);
            return rc;
        }
        DWORD werr = GetLastError();
        free(cand);
        if (werr != ERROR_ALREADY_EXISTS) {
            free(wdir); free(wpfx);
            return winerr_to_code(werr);
        }
    }
    free(wdir); free(wpfx);
    return ARTHA_ERR_EXISTS;
}

/* ---- Directory Iteration ---- */

int32_t artha_dir_res_open(const uint8_t *path, size_t path_len, ArthaResource *out_res) {
    if (!out_res || path_len == 0) return ARTHA_ERR_INVALID;
    reset_resource(out_res);

    int32_t err = ARTHA_OK;
    WCHAR *wpath = utf8_to_wide_checked(path, path_len, 1, &err);
    if (!wpath) return err;

    DWORD attrs = GetFileAttributesW(wpath);
    if (attrs == INVALID_FILE_ATTRIBUTES) {
        DWORD werr = GetLastError();
        free(wpath);
        return winerr_to_code(werr);
    }
    if ((attrs & FILE_ATTRIBUTE_DIRECTORY) == 0) {
        free(wpath);
        return ARTHA_ERR_NOT_DIR;
    }

    size_t plen = wcslen(wpath);
    int need_sep = (plen > 0 && wpath[plen - 1] != L'\\' && wpath[plen - 1] != L'/');
    WCHAR *pat = (WCHAR *)malloc((plen + (size_t)need_sep + 2) * sizeof(WCHAR));
    if (!pat) { free(wpath); return ARTHA_ERR_OOM; }
    memcpy(pat, wpath, plen * sizeof(WCHAR));
    size_t off = plen;
    if (need_sep) pat[off++] = L'\\';
    pat[off++] = L'*';
    pat[off] = L'\0';
    free(wpath);

    ArthaWinDir *wd = (ArthaWinDir *)malloc(sizeof(ArthaWinDir));
    if (!wd) { free(pat); return ARTHA_ERR_OOM; }
    wd->has_first = 1;
    wd->done = 0;
    wd->hfind = FindFirstFileW(pat, &wd->fdata);
    DWORD werr = GetLastError();
    free(pat);
    if (wd->hfind == INVALID_HANDLE_VALUE) {
        free(wd);
        return winerr_to_code(werr);
    }

    out_res->raw = (uint64_t)(uintptr_t)wd;
    out_res->kind = ARTHA_RES_DIR;
    out_res->flags = ARTHA_RES_OWNED;
    return ARTHA_OK;
}

int32_t artha_dir_res_next(const ArthaResource *res, uint8_t *name_buf, size_t cap, size_t *out_len, uint32_t *out_type) {
    if (!res || res->kind != ARTHA_RES_DIR || res->raw == ARTHA_INVALID_HANDLE_VALUE || !out_len || !out_type) {
        return ARTHA_ERR_INVALID;
    }
    ArthaWinDir *wd = (ArthaWinDir *)(uintptr_t)res->raw;
    for (;;) {
        if (wd->done) return 0;
        if (wd->has_first) {
            wd->has_first = 0;
        } else {
            if (!FindNextFileW(wd->hfind, &wd->fdata)) {
                DWORD werr = GetLastError();
                wd->done = 1;
                return (werr == ERROR_NO_MORE_FILES) ? 0 : winerr_to_code(werr);
            }
        }
        const WCHAR *name = wd->fdata.cFileName;
        if ((name[0] == L'.' && name[1] == L'\0') ||
            (name[0] == L'.' && name[1] == L'.' && name[2] == L'\0')) {
            continue;
        }
        DWORD attrs = wd->fdata.dwFileAttributes;
        if (attrs & FILE_ATTRIBUTE_REPARSE_POINT) *out_type = ARTHA_FT_SYMLINK;
        else if (attrs & FILE_ATTRIBUTE_DIRECTORY) *out_type = ARTHA_FT_DIR;
        else *out_type = ARTHA_FT_FILE;

        int32_t rc = wide_to_utf8_out(name, wcslen(name), name_buf, cap, out_len);
        return (rc == ARTHA_OK) ? 1 : rc;
    }
}

int32_t artha_dir_res_close(ArthaResource *res) {
    if (!res) return ARTHA_ERR_INVALID;
    if (res->kind == ARTHA_RES_NONE || res->raw == ARTHA_INVALID_HANDLE_VALUE) {
        reset_resource(res);
        return ARTHA_OK;
    }
    if (res->kind != ARTHA_RES_DIR) return ARTHA_ERR_INVALID;
    ArthaWinDir *wd = (ArthaWinDir *)(uintptr_t)res->raw;
    int32_t owned = (res->flags & ARTHA_RES_OWNED) != 0u;
    reset_resource(res);
    if (!owned || !wd) return ARTHA_OK;
    BOOL ok = (wd->hfind != INVALID_HANDLE_VALUE) ? FindClose(wd->hfind) : TRUE;
    DWORD werr = GetLastError();
    free(wd);
    return ok ? ARTHA_OK : winerr_to_code(werr);
}

void *artha_dir_open(const uint8_t *path, size_t path_len, int32_t *out_err) {
    (void)path; (void)path_len;
    if (out_err) *out_err = ARTHA_ERR_UNSUPPORTED;
    return NULL;
}
int32_t artha_dir_next(void *dir, uint8_t *name_buf, size_t cap, size_t *out_len, uint32_t *out_type) {
    (void)dir; (void)name_buf; (void)cap; (void)out_len; (void)out_type;
    return ARTHA_ERR_UNSUPPORTED;
}
int32_t artha_dir_close(void *dir) { (void)dir; return ARTHA_ERR_UNSUPPORTED; }

#endif /* _WIN32 */
