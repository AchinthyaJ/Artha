/*
 * Artha Standard Library — Linux POSIX Filesystem & Resource Shim (artha_fs_linux.c)
 *
 * Implements the portable ArthaResource handle API, filesystem operations,
 * directory iteration, and legacy POSIX fd/dir helpers declared in artha_sys.h.
 * Zero hidden global mutable state; rejects embedded NULs; retries EINTR.
 */

#include "artha_sys.h"

#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <unistd.h>

static char *dup_cstr_checked(const uint8_t *src, size_t len, int32_t *out_err) {
    if ((!src && len > 0) || len >= (size_t)INT64_MAX) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return NULL;
    }
    for (size_t i = 0; i < len; i++) {
        if (src[i] == 0) {
            if (out_err) *out_err = ARTHA_ERR_INVALID;
            return NULL;
        }
    }
    char *buf = (char *)malloc(len + 1);
    if (!buf) {
        if (out_err) *out_err = ARTHA_ERR_OOM;
        return NULL;
    }
    if (len > 0) memcpy(buf, src, len);
    buf[len] = '\0';
    return buf;
}

static int32_t copy_out_bytes(const void *src, size_t len, uint8_t *buf, size_t cap, size_t *out_len) {
    if (out_len) *out_len = len;
    if (len > cap) return ARTHA_ERR_TOO_LARGE;
    if (len > 0 && (!buf || !src)) return ARTHA_ERR_INVALID;
    if (len > 0) memcpy(buf, src, len);
    return ARTHA_OK;
}

int32_t artha_sys_errno_to_code(int err) {
    switch (err) {
        case 0: return ARTHA_OK;
        case EINVAL: case ENAMETOOLONG: return ARTHA_ERR_INVALID;
        case ENOENT: return ARTHA_ERR_NOT_FOUND;
        case EACCES: case EPERM: case EROFS: return ARTHA_ERR_PERM;
        case EEXIST: return ARTHA_ERR_EXISTS;
        case ENOTDIR: return ARTHA_ERR_NOT_DIR;
        case EISDIR: return ARTHA_ERR_IS_DIR;
        case EAGAIN:
#if EWOULDBLOCK != EAGAIN
        case EWOULDBLOCK:
#endif
            return ARTHA_ERR_WOULD_BLOCK;
        case ETIMEDOUT: return ARTHA_ERR_TIMEOUT;
        case EINTR: return ARTHA_ERR_INTERRUPTED;
        case EPIPE: return ARTHA_ERR_PIPE;
        case ECONNREFUSED: return ARTHA_ERR_CONN_REFUSED;
        case ECONNRESET: return ARTHA_ERR_CONN_RESET;
        case EADDRINUSE: return ARTHA_ERR_ADDR_IN_USE;
        case ENOTEMPTY: return ARTHA_ERR_NOT_EMPTY;
        case ENOMEM: return ARTHA_ERR_OOM;
        case ENOSYS: case EOPNOTSUPP: return ARTHA_ERR_UNSUPPORTED;
        default: return ARTHA_ERR_IO;
    }
}

int32_t artha_sys_error_msg(int32_t code, uint8_t *buf, size_t cap, size_t *out_len) {
    const char *msg = "unknown system error";
    switch (code) {
        case ARTHA_OK: msg = "ok"; break;
        case ARTHA_ERR_INVALID: msg = "invalid argument or path"; break;
        case ARTHA_ERR_NOT_FOUND: msg = "file or resource not found"; break;
        case ARTHA_ERR_PERM: msg = "permission denied"; break;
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
        case ARTHA_ERR_UNSUPPORTED: msg = "operation not supported on this platform"; break;
        case ARTHA_ERR_DNS: msg = "DNS resolution failed"; break;
        case ARTHA_ERR_VERIFY: msg = "verification failed"; break;
        case ARTHA_ERR_EOF: msg = "unexpected end of file"; break;
    }
    return copy_out_bytes(msg, strlen(msg), buf, cap, out_len);
}

int32_t artha_fs_is_windows(void) {
    return 0;
}

uint8_t artha_fs_path_sep(void) {
    return (uint8_t)'/';
}

static void reset_resource(ArthaResource *res) {
    if (res) {
        res->raw = ARTHA_INVALID_HANDLE_VALUE;
        res->kind = ARTHA_RES_NONE;
        res->flags = ARTHA_RES_BORROWED;
    }
}

static int res_to_fd(const ArthaResource *res, int allow_std, int32_t *out_fd) {
    if (!res || res->raw == ARTHA_INVALID_HANDLE_VALUE) return 0;
    if (res->kind == ARTHA_RES_FILE) {
        int64_t fd64 = (int64_t)res->raw;
        if (fd64 < 0 || fd64 > (int64_t)INT_MAX) return 0;
        *out_fd = (int32_t)fd64;
        return 1;
    }
    if (allow_std && res->kind == ARTHA_RES_STD_STREAM) {
        int64_t fd64 = (int64_t)res->raw;
        if (fd64 < 0 || fd64 > 2) return 0;
        *out_fd = (int32_t)fd64;
        return 1;
    }
    return 0;
}

static void fill_stat(const struct stat *st, ArthaStat *out) {
    out->size = (st->st_size >= 0) ? (uint64_t)st->st_size : 0;
    out->mtime_sec = (int64_t)st->st_mtim.tv_sec;
    out->mtime_nsec = (int64_t)st->st_mtim.tv_nsec;
    out->atime_sec = (int64_t)st->st_atim.tv_sec;
    out->atime_nsec = (int64_t)st->st_atim.tv_nsec;
    out->ctime_sec = (int64_t)st->st_ctim.tv_sec;
    out->ctime_nsec = (int64_t)st->st_ctim.tv_nsec;
    out->mode = (uint32_t)(st->st_mode & 07777u);
    if (S_ISREG(st->st_mode)) out->file_type = ARTHA_FT_FILE;
    else if (S_ISDIR(st->st_mode)) out->file_type = ARTHA_FT_DIR;
    else if (S_ISLNK(st->st_mode)) out->file_type = ARTHA_FT_SYMLINK;
    else out->file_type = ARTHA_FT_OTHER;
}

/* ---- Legacy Low-level POSIX FD / IO ---- */

int32_t artha_fd_open(const uint8_t *path, size_t path_len, uint32_t flags, uint32_t mode, int32_t *out_fd) {
    if (!out_fd || path_len == 0) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    char *cpath = dup_cstr_checked(path, path_len, &err);
    if (!cpath) return err;

    int o_flags = O_CLOEXEC;
    int r = (flags & ARTHA_O_READ) != 0;
    int w = (flags & ARTHA_O_WRITE) != 0;
    if (r && w) o_flags |= O_RDWR;
    else if (w) o_flags |= O_WRONLY;
    else if (r) o_flags |= O_RDONLY;
    else {
        free(cpath);
        return ARTHA_ERR_INVALID;
    }
    if (flags & ARTHA_O_APPEND) o_flags |= O_APPEND;
    if (flags & ARTHA_O_CREATE) o_flags |= O_CREAT;
    if (flags & ARTHA_O_TRUNC) o_flags |= O_TRUNC;
    if (flags & ARTHA_O_EXCL) o_flags |= O_EXCL;
    if (flags & ARTHA_O_NOFOLLOW) o_flags |= O_NOFOLLOW;

    int fd;
    do {
        fd = open(cpath, o_flags, (mode_t)(mode & 07777u));
    } while (fd < 0 && errno == EINTR);
    int saved = errno;
    free(cpath);
    if (fd < 0) return artha_sys_errno_to_code(saved);
    *out_fd = fd;
    return ARTHA_OK;
}

int32_t artha_fd_close(int32_t fd) {
    if (fd < 0) return ARTHA_OK;
    if (close(fd) != 0) return artha_sys_errno_to_code(errno);
    return ARTHA_OK;
}

int64_t artha_fd_read(int32_t fd, uint8_t *buf, size_t len, int32_t *out_err) {
    if (out_err) *out_err = ARTHA_OK;
    if (fd < 0) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return -1;
    }
    if (len == 0) return 0;
    if (!buf) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return -1;
    }
    ssize_t n;
    do {
        n = read(fd, buf, len);
    } while (n < 0 && errno == EINTR);
    if (n < 0) {
        if (out_err) *out_err = artha_sys_errno_to_code(errno);
        return -1;
    }
    return (int64_t)n;
}

int64_t artha_fd_write(int32_t fd, const uint8_t *buf, size_t len, int32_t *out_err) {
    if (out_err) *out_err = ARTHA_OK;
    if (fd < 0) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return -1;
    }
    if (len == 0) return 0;
    if (!buf) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return -1;
    }
    ssize_t n;
    do {
        n = write(fd, buf, len);
    } while (n < 0 && errno == EINTR);
    if (n < 0) {
        if (out_err) *out_err = artha_sys_errno_to_code(errno);
        return -1;
    }
    return (int64_t)n;
}

int64_t artha_fd_seek(int32_t fd, int64_t offset, int32_t whence, int32_t *out_err) {
    if (out_err) *out_err = ARTHA_OK;
    if (fd < 0) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return -1;
    }
    int w;
    if (whence == ARTHA_SEEK_SET) w = SEEK_SET;
    else if (whence == ARTHA_SEEK_CUR) w = SEEK_CUR;
    else if (whence == ARTHA_SEEK_END) w = SEEK_END;
    else {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return -1;
    }
    off_t r = lseek(fd, (off_t)offset, w);
    if (r < 0) {
        if (out_err) *out_err = artha_sys_errno_to_code(errno);
        return -1;
    }
    return (int64_t)r;
}

int32_t artha_fd_flush(int32_t fd) {
    if (fd < 0) return ARTHA_ERR_INVALID;
    int rc;
    do {
        rc = fsync(fd);
    } while (rc < 0 && errno == EINTR);
    return (rc == 0) ? ARTHA_OK : artha_sys_errno_to_code(errno);
}

int32_t artha_fd_truncate(int32_t fd, uint64_t size) {
    if (fd < 0 || size > (uint64_t)INT64_MAX) return ARTHA_ERR_INVALID;
    int rc;
    do {
        rc = ftruncate(fd, (off_t)size);
    } while (rc < 0 && errno == EINTR);
    return (rc == 0) ? ARTHA_OK : artha_sys_errno_to_code(errno);
}

int32_t artha_fd_stat(int32_t fd, ArthaStat *out) {
    if (fd < 0 || !out) return ARTHA_ERR_INVALID;
    struct stat st;
    if (fstat(fd, &st) != 0) return artha_sys_errno_to_code(errno);
    fill_stat(&st, out);
    return ARTHA_OK;
}

/* ---- Portable Native Resource Handle API ---- */

int32_t artha_res_is_valid(const ArthaResource *res) {
    if (!res) return 0;
    return (res->kind != ARTHA_RES_NONE && res->raw != ARTHA_INVALID_HANDLE_VALUE) ? 1 : 0;
}

int32_t artha_res_std_stream(uint32_t which, ArthaResource *out_res) {
    if (!out_res) return ARTHA_ERR_INVALID;
    reset_resource(out_res);
    int fd;
    if (which == ARTHA_STD_INPUT) fd = STDIN_FILENO;
    else if (which == ARTHA_STD_OUTPUT) fd = STDOUT_FILENO;
    else if (which == ARTHA_STD_ERROR) fd = STDERR_FILENO;
    else return ARTHA_ERR_INVALID;
    out_res->raw = (uint64_t)(int64_t)fd;
    out_res->kind = ARTHA_RES_STD_STREAM;
    out_res->flags = ARTHA_RES_BORROWED;
    return ARTHA_OK;
}

int32_t artha_res_from_posix_fd(int32_t fd, uint32_t kind, uint32_t owned, ArthaResource *out_res) {
    if (!out_res) return ARTHA_ERR_INVALID;
    reset_resource(out_res);
    if (fd < 0 || (kind != ARTHA_RES_FILE && kind != ARTHA_RES_STD_STREAM)) {
        return ARTHA_ERR_INVALID;
    }
    out_res->raw = (uint64_t)(int64_t)fd;
    out_res->kind = kind;
    out_res->flags = (owned && kind != ARTHA_RES_STD_STREAM) ? ARTHA_RES_OWNED : ARTHA_RES_BORROWED;
    return ARTHA_OK;
}

int32_t artha_res_open(const uint8_t *path, size_t path_len, uint32_t flags, uint32_t mode, ArthaResource *out_res) {
    if (!out_res) return ARTHA_ERR_INVALID;
    reset_resource(out_res);
    int32_t fd = -1;
    int32_t rc = artha_fd_open(path, path_len, flags, mode, &fd);
    if (rc != ARTHA_OK) return rc;
    out_res->raw = (uint64_t)(int64_t)fd;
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
        return ARTHA_ERR_INVALID; /* Process resources must be closed via artha_proc_close_res. */
    }
    if (res->kind == ARTHA_RES_SOCKET) {
        return ARTHA_ERR_INVALID; /* Socket resources must be closed via artha_net_res_close. */
    }
    if (res->kind == ARTHA_RES_STD_STREAM || (res->flags & ARTHA_RES_OWNED) == 0u) {
        reset_resource(res);
        return ARTHA_OK;
    }
    int32_t fd = -1;
    if (!res_to_fd(res, 0, &fd)) {
        reset_resource(res);
        return ARTHA_ERR_INVALID;
    }
    reset_resource(res);
    return artha_fd_close(fd);
}

int64_t artha_res_read(const ArthaResource *res, uint8_t *buf, size_t len, int32_t *out_err) {
    int32_t fd = -1;
    if (!res_to_fd(res, 1, &fd)) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return -1;
    }
    return artha_fd_read(fd, buf, len, out_err);
}

int64_t artha_res_write(const ArthaResource *res, const uint8_t *buf, size_t len, int32_t *out_err) {
    int32_t fd = -1;
    if (!res_to_fd(res, 1, &fd)) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return -1;
    }
    return artha_fd_write(fd, buf, len, out_err);
}

int64_t artha_res_seek(const ArthaResource *res, int64_t offset, int32_t whence, int32_t *out_err) {
    int32_t fd = -1;
    if (!res_to_fd(res, 0, &fd)) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return -1;
    }
    return artha_fd_seek(fd, offset, whence, out_err);
}

int32_t artha_res_flush(const ArthaResource *res) {
    int32_t fd = -1;
    if (!res_to_fd(res, 1, &fd)) return ARTHA_ERR_INVALID;
    if (res->kind == ARTHA_RES_STD_STREAM) return ARTHA_OK;
    return artha_fd_flush(fd);
}

int32_t artha_res_truncate(const ArthaResource *res, uint64_t size) {
    int32_t fd = -1;
    if (!res_to_fd(res, 0, &fd)) return ARTHA_ERR_INVALID;
    return artha_fd_truncate(fd, size);
}

int32_t artha_res_stat(const ArthaResource *res, ArthaStat *out) {
    int32_t fd = -1;
    if (!res_to_fd(res, 1, &fd)) return ARTHA_ERR_INVALID;
    return artha_fd_stat(fd, out);
}

/* ---- Filesystem ---- */

int32_t artha_fs_stat(const uint8_t *path, size_t path_len, int32_t follow, ArthaStat *out) {
    if (!out || path_len == 0) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    char *cpath = dup_cstr_checked(path, path_len, &err);
    if (!cpath) return err;
    struct stat st;
    int rc = follow ? stat(cpath, &st) : lstat(cpath, &st);
    int saved = errno;
    free(cpath);
    if (rc != 0) return artha_sys_errno_to_code(saved);
    fill_stat(&st, out);
    return ARTHA_OK;
}

int32_t artha_fs_exists(const uint8_t *path, size_t path_len, int32_t follow) {
    ArthaStat st;
    return artha_fs_stat(path, path_len, follow, &st) == ARTHA_OK ? 1 : 0;
}

int32_t artha_fs_mkdir(const uint8_t *path, size_t path_len, uint32_t mode) {
    if (path_len == 0) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    char *cpath = dup_cstr_checked(path, path_len, &err);
    if (!cpath) return err;
    int rc = mkdir(cpath, (mode_t)(mode & 07777u));
    int saved = errno;
    free(cpath);
    return (rc == 0) ? ARTHA_OK : artha_sys_errno_to_code(saved);
}

int32_t artha_fs_rmdir(const uint8_t *path, size_t path_len) {
    if (path_len == 0) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    char *cpath = dup_cstr_checked(path, path_len, &err);
    if (!cpath) return err;
    int rc = rmdir(cpath);
    int saved = errno;
    free(cpath);
    return (rc == 0) ? ARTHA_OK : artha_sys_errno_to_code(saved);
}

int32_t artha_fs_unlink(const uint8_t *path, size_t path_len) {
    if (path_len == 0) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    char *cpath = dup_cstr_checked(path, path_len, &err);
    if (!cpath) return err;
    int rc = unlink(cpath);
    int saved = errno;
    free(cpath);
    return (rc == 0) ? ARTHA_OK : artha_sys_errno_to_code(saved);
}

int32_t artha_fs_rename(const uint8_t *old_p, size_t old_len, const uint8_t *new_p, size_t new_len) {
    if (old_len == 0 || new_len == 0) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    char *co = dup_cstr_checked(old_p, old_len, &err);
    if (!co) return err;
    char *cn = dup_cstr_checked(new_p, new_len, &err);
    if (!cn) { free(co); return err; }
    int rc = rename(co, cn);
    int saved = errno;
    free(co);
    free(cn);
    return (rc == 0) ? ARTHA_OK : artha_sys_errno_to_code(saved);
}

int32_t artha_fs_symlink(const uint8_t *target, size_t t_len, const uint8_t *link_p, size_t l_len) {
    if (t_len == 0 || l_len == 0) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    char *ct = dup_cstr_checked(target, t_len, &err);
    if (!ct) return err;
    char *cl = dup_cstr_checked(link_p, l_len, &err);
    if (!cl) { free(ct); return err; }
    int rc = symlink(ct, cl);
    int saved = errno;
    free(ct);
    free(cl);
    return (rc == 0) ? ARTHA_OK : artha_sys_errno_to_code(saved);
}

int32_t artha_fs_readlink(const uint8_t *path, size_t path_len, uint8_t *buf, size_t cap, size_t *out_len) {
    if (path_len == 0 || !out_len) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    char *cpath = dup_cstr_checked(path, path_len, &err);
    if (!cpath) return err;
    char tmp[PATH_MAX];
    ssize_t n = readlink(cpath, tmp, sizeof(tmp));
    int saved = errno;
    free(cpath);
    if (n < 0) return artha_sys_errno_to_code(saved);
    if ((size_t)n >= sizeof(tmp)) return ARTHA_ERR_TOO_LARGE;
    return copy_out_bytes(tmp, (size_t)n, buf, cap, out_len);
}

int32_t artha_fs_chmod(const uint8_t *path, size_t path_len, uint32_t mode) {
    if (path_len == 0) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    char *cpath = dup_cstr_checked(path, path_len, &err);
    if (!cpath) return err;
    int rc = chmod(cpath, (mode_t)(mode & 07777u));
    int saved = errno;
    free(cpath);
    return (rc == 0) ? ARTHA_OK : artha_sys_errno_to_code(saved);
}

int32_t artha_fs_realpath(const uint8_t *path, size_t path_len, uint8_t *buf, size_t cap, size_t *out_len) {
    if (path_len == 0 || !out_len) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    char *cpath = dup_cstr_checked(path, path_len, &err);
    if (!cpath) return err;
    char *res = realpath(cpath, NULL);
    int saved = errno;
    free(cpath);
    if (!res) return artha_sys_errno_to_code(saved);
    int32_t rc = copy_out_bytes(res, strlen(res), buf, cap, out_len);
    free(res);
    return rc;
}

int32_t artha_fs_getcwd(uint8_t *buf, size_t cap, size_t *out_len) {
    if (!out_len) return ARTHA_ERR_INVALID;
    char tmp[PATH_MAX];
    if (!getcwd(tmp, sizeof(tmp))) return artha_sys_errno_to_code(errno);
    return copy_out_bytes(tmp, strlen(tmp), buf, cap, out_len);
}

int32_t artha_fs_chdir(const uint8_t *path, size_t path_len) {
    if (path_len == 0) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    char *cpath = dup_cstr_checked(path, path_len, &err);
    if (!cpath) return err;
    int rc = chdir(cpath);
    int saved = errno;
    free(cpath);
    return (rc == 0) ? ARTHA_OK : artha_sys_errno_to_code(saved);
}

int32_t artha_fs_temp_dir(uint8_t *buf, size_t cap, size_t *out_len) {
    if (!out_len) return ARTHA_ERR_INVALID;
    const char *td = getenv("TMPDIR");
    if (!td || td[0] == '\0') td = "/tmp";
    return copy_out_bytes(td, strlen(td), buf, cap, out_len);
}

static char *build_temp_template(const uint8_t *dir, size_t dir_len, const uint8_t *prefix, size_t p_len, int32_t *out_err) {
    const char *d = "/tmp";
    size_t dl = 4;
    char *dc = NULL;
    if (dir_len > 0) {
        dc = dup_cstr_checked(dir, dir_len, out_err);
        if (!dc) return NULL;
        d = dc;
        dl = dir_len;
    } else {
        const char *env_td = getenv("TMPDIR");
        if (env_td && env_td[0] != '\0') {
            d = env_td;
            dl = strlen(env_td);
        }
    }
    char *pc = NULL;
    const char *p = "artha_";
    size_t pl = 6;
    if (p_len > 0) {
        pc = dup_cstr_checked(prefix, p_len, out_err);
        if (!pc) { free(dc); return NULL; }
        p = pc;
        pl = p_len;
    }
    int need_slash = (dl > 0 && d[dl - 1] != '/');
    if (dl > (size_t)INT64_MAX - pl - 8) {
        free(dc); free(pc);
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return NULL;
    }
    size_t total = dl + (size_t)need_slash + pl + 6;
    char *tmpl = (char *)malloc(total + 1);
    if (!tmpl) {
        free(dc); free(pc);
        if (out_err) *out_err = ARTHA_ERR_OOM;
        return NULL;
    }
    size_t off = 0;
    memcpy(tmpl + off, d, dl); off += dl;
    if (need_slash) tmpl[off++] = '/';
    memcpy(tmpl + off, p, pl); off += pl;
    memcpy(tmpl + off, "XXXXXX", 6); off += 6;
    tmpl[off] = '\0';
    free(dc);
    free(pc);
    return tmpl;
}

int32_t artha_fs_mkstemp(const uint8_t *dir, size_t dir_len, const uint8_t *prefix, size_t p_len,
                         uint8_t *out_path, size_t cap, size_t *out_len, int32_t *out_fd) {
    if (!out_len || !out_fd) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    char *tmpl = build_temp_template(dir, dir_len, prefix, p_len, &err);
    if (!tmpl) return err;
    int fd = mkostemp(tmpl, O_CLOEXEC);
    int saved = errno;
    if (fd < 0) {
        free(tmpl);
        return artha_sys_errno_to_code(saved);
    }
    int32_t rc = copy_out_bytes(tmpl, strlen(tmpl), out_path, cap, out_len);
    if (rc != ARTHA_OK) {
        close(fd);
        unlink(tmpl);
        free(tmpl);
        return rc;
    }
    free(tmpl);
    *out_fd = fd;
    return ARTHA_OK;
}

int32_t artha_fs_mkstemp_res(const uint8_t *dir, size_t dir_len, const uint8_t *prefix, size_t p_len,
                             uint8_t *out_path, size_t cap, size_t *out_len, ArthaResource *out_res) {
    if (!out_res) return ARTHA_ERR_INVALID;
    reset_resource(out_res);
    int32_t fd = -1;
    int32_t rc = artha_fs_mkstemp(dir, dir_len, prefix, p_len, out_path, cap, out_len, &fd);
    if (rc != ARTHA_OK) return rc;
    out_res->raw = (uint64_t)(int64_t)fd;
    out_res->kind = ARTHA_RES_FILE;
    out_res->flags = ARTHA_RES_OWNED;
    return ARTHA_OK;
}

int32_t artha_fs_mkdtemp(const uint8_t *dir, size_t dir_len, const uint8_t *prefix, size_t p_len,
                         uint8_t *out_path, size_t cap, size_t *out_len) {
    if (!out_len) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    char *tmpl = build_temp_template(dir, dir_len, prefix, p_len, &err);
    if (!tmpl) return err;
    if (!mkdtemp(tmpl)) {
        int saved = errno;
        free(tmpl);
        return artha_sys_errno_to_code(saved);
    }
    int32_t rc = copy_out_bytes(tmpl, strlen(tmpl), out_path, cap, out_len);
    if (rc != ARTHA_OK) {
        rmdir(tmpl);
    }
    free(tmpl);
    return rc;
}

void *artha_dir_open(const uint8_t *path, size_t path_len, int32_t *out_err) {
    if (out_err) *out_err = ARTHA_OK;
    if (path_len == 0) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return NULL;
    }
    int32_t err = ARTHA_OK;
    char *cpath = dup_cstr_checked(path, path_len, &err);
    if (!cpath) {
        if (out_err) *out_err = err;
        return NULL;
    }
    DIR *d = opendir(cpath);
    int saved = errno;
    free(cpath);
    if (!d && out_err) *out_err = artha_sys_errno_to_code(saved);
    return d;
}

/* Returns 1 if entry filled, 0 on end of dir, negative ARTHA_ERR_* on error. */
int32_t artha_dir_next(void *dir, uint8_t *name_buf, size_t cap, size_t *out_len, uint32_t *out_type) {
    if (!dir || !out_len || !out_type) return ARTHA_ERR_INVALID;
    DIR *d = (DIR *)dir;
    for (;;) {
        errno = 0;
        struct dirent *ent = readdir(d);
        if (!ent) {
            return (errno == 0) ? 0 : artha_sys_errno_to_code(errno);
        }
        const char *name = ent->d_name;
        if (strcmp(name, ".") == 0 || strcmp(name, "..") == 0) continue;
        size_t nlen = strlen(name);
        uint32_t ft = ARTHA_FT_UNKNOWN;
        if (ent->d_type == DT_REG) ft = ARTHA_FT_FILE;
        else if (ent->d_type == DT_DIR) ft = ARTHA_FT_DIR;
        else if (ent->d_type == DT_LNK) ft = ARTHA_FT_SYMLINK;
        else if (ent->d_type != DT_UNKNOWN) ft = ARTHA_FT_OTHER;
        *out_type = ft;
        int32_t rc = copy_out_bytes(name, nlen, name_buf, cap, out_len);
        return (rc == ARTHA_OK) ? 1 : rc;
    }
}

int32_t artha_dir_close(void *dir) {
    if (!dir) return ARTHA_OK;
    return (closedir((DIR *)dir) == 0) ? ARTHA_OK : artha_sys_errno_to_code(errno);
}

int32_t artha_dir_res_open(const uint8_t *path, size_t path_len, ArthaResource *out_res) {
    if (!out_res) return ARTHA_ERR_INVALID;
    reset_resource(out_res);
    int32_t err = ARTHA_OK;
    void *d = artha_dir_open(path, path_len, &err);
    if (!d) return (err != ARTHA_OK) ? err : ARTHA_ERR_IO;
    out_res->raw = (uint64_t)(uintptr_t)d;
    out_res->kind = ARTHA_RES_DIR;
    out_res->flags = ARTHA_RES_OWNED;
    return ARTHA_OK;
}

int32_t artha_dir_res_next(const ArthaResource *res, uint8_t *name_buf, size_t cap, size_t *out_len, uint32_t *out_type) {
    if (!res || res->kind != ARTHA_RES_DIR || res->raw == ARTHA_INVALID_HANDLE_VALUE) {
        return ARTHA_ERR_INVALID;
    }
    return artha_dir_next((void *)(uintptr_t)res->raw, name_buf, cap, out_len, out_type);
}

int32_t artha_dir_res_close(ArthaResource *res) {
    if (!res) return ARTHA_ERR_INVALID;
    if (res->kind == ARTHA_RES_NONE || res->raw == ARTHA_INVALID_HANDLE_VALUE) {
        reset_resource(res);
        return ARTHA_OK;
    }
    if (res->kind != ARTHA_RES_DIR) return ARTHA_ERR_INVALID;
    void *d = (void *)(uintptr_t)res->raw;
    int32_t owned = (res->flags & ARTHA_RES_OWNED) != 0u;
    reset_resource(res);
    return owned ? artha_dir_close(d) : ARTHA_OK;
}
