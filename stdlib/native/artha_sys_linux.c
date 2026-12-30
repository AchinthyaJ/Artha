/*
 * Artha Standard Library — Linux POSIX Native Shim (artha_sys_linux.c)
 *
 * Implements artha_sys.h on Linux (glibc / x86_64).
 * Zero hidden global mutable state; every path rejects embedded NULs;
 * every syscall retries EINTR where safe; MSG_NOSIGNAL prevents SIGPIPE.
 */

#include "artha_sys.h"

#include <arpa/inet.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <netdb.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <time.h>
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

/* ---- Low-level FD / IO ---- */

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
    int rc;
    do {
        rc = fsync(fd);
    } while (rc < 0 && errno == EINTR);
    return (rc == 0) ? ARTHA_OK : artha_sys_errno_to_code(errno);
}

int32_t artha_fd_truncate(int32_t fd, uint64_t size) {
    if (size > (uint64_t)INT64_MAX) return ARTHA_ERR_INVALID;
    int rc;
    do {
        rc = ftruncate(fd, (off_t)size);
    } while (rc < 0 && errno == EINTR);
    return (rc == 0) ? ARTHA_OK : artha_sys_errno_to_code(errno);
}

int32_t artha_fd_stat(int32_t fd, ArthaStat *out) {
    if (!out) return ARTHA_ERR_INVALID;
    struct stat st;
    if (fstat(fd, &st) != 0) return artha_sys_errno_to_code(errno);
    fill_stat(&st, out);
    return ARTHA_OK;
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

static char *build_temp_template(const uint8_t *dir, size_t dir_len, const uint8_t *prefix, size_t p_len, int32_t *out_err) {
    const char *d = "/tmp";
    size_t dl = 4;
    char *dc = NULL;
    if (dir_len > 0) {
        dc = dup_cstr_checked(dir, dir_len, out_err);
        if (!dc) return NULL;
        d = dc;
        dl = dir_len;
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

/* ---- Time ---- */

int32_t artha_time_monotonic_ns(uint64_t *out_ns) {
    if (!out_ns) return ARTHA_ERR_INVALID;
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) return artha_sys_errno_to_code(errno);
    if (ts.tv_sec < 0 || ts.tv_nsec < 0) return ARTHA_ERR_IO;
    *out_ns = (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
    return ARTHA_OK;
}

int32_t artha_time_realtime_ns(int64_t *out_sec, int64_t *out_nsec) {
    if (!out_sec || !out_nsec) return ARTHA_ERR_INVALID;
    struct timespec ts;
    if (clock_gettime(CLOCK_REALTIME, &ts) != 0) return artha_sys_errno_to_code(errno);
    *out_sec = (int64_t)ts.tv_sec;
    *out_nsec = (int64_t)ts.tv_nsec;
    return ARTHA_OK;
}

int32_t artha_time_sleep_ns(uint64_t ns) {
    struct timespec req, rem;
    req.tv_sec = (time_t)(ns / 1000000000ULL);
    req.tv_nsec = (long)(ns % 1000000000ULL);
    while (nanosleep(&req, &rem) != 0) {
        if (errno != EINTR) return artha_sys_errno_to_code(errno);
        req = rem;
    }
    return ARTHA_OK;
}

int32_t artha_time_epoch_to_utc(int64_t epoch_sec, ArthaDateTime *out) {
    if (!out) return ARTHA_ERR_INVALID;
    time_t t = (time_t)epoch_sec;
    struct tm tm_buf;
    if (!gmtime_r(&t, &tm_buf)) return ARTHA_ERR_INVALID;
    out->year = tm_buf.tm_year + 1900;
    out->month = tm_buf.tm_mon + 1;
    out->day = tm_buf.tm_mday;
    out->hour = tm_buf.tm_hour;
    out->minute = tm_buf.tm_min;
    out->second = tm_buf.tm_sec;
    out->weekday = tm_buf.tm_wday;
    out->yearday = tm_buf.tm_yday + 1;
    return ARTHA_OK;
}

int32_t artha_time_utc_to_epoch(const ArthaDateTime *dt, int64_t *out_sec) {
    if (!dt || !out_sec) return ARTHA_ERR_INVALID;
    if (dt->month < 1 || dt->month > 12 || dt->day < 1 || dt->day > 31 ||
        dt->hour < 0 || dt->hour > 23 || dt->minute < 0 || dt->minute > 59 ||
        dt->second < 0 || dt->second > 60) {
        return ARTHA_ERR_INVALID;
    }
    struct tm tm_buf;
    memset(&tm_buf, 0, sizeof(tm_buf));
    tm_buf.tm_year = dt->year - 1900;
    tm_buf.tm_mon = dt->month - 1;
    tm_buf.tm_mday = dt->day;
    tm_buf.tm_hour = dt->hour;
    tm_buf.tm_min = dt->minute;
    tm_buf.tm_sec = dt->second;
    time_t t = timegm(&tm_buf);
    *out_sec = (int64_t)t;
    return ARTHA_OK;
}

/* ---- Process & Environment ---- */

static uint8_t *read_cmdline(size_t *out_len) {
    int fd = open("/proc/self/cmdline", O_RDONLY | O_CLOEXEC);
    if (fd < 0) return NULL;
    size_t cap = 4096, len = 0;
    uint8_t *buf = (uint8_t *)malloc(cap);
    if (!buf) { close(fd); return NULL; }
    for (;;) {
        if (len == cap) {
            if (cap > (size_t)INT64_MAX / 2) { free(buf); close(fd); return NULL; }
            cap *= 2;
            uint8_t *nb = (uint8_t *)realloc(buf, cap);
            if (!nb) { free(buf); close(fd); return NULL; }
            buf = nb;
        }
        ssize_t n = read(fd, buf + len, cap - len);
        if (n < 0) {
            if (errno == EINTR) continue;
            free(buf); close(fd); return NULL;
        }
        if (n == 0) break;
        len += (size_t)n;
    }
    close(fd);
    *out_len = len;
    return buf;
}

int32_t artha_proc_args_count(void) {
    size_t len = 0;
    uint8_t *buf = read_cmdline(&len);
    if (!buf) return 0;
    int32_t count = 0;
    size_t i = 0;
    while (i < len) {
        while (i < len && buf[i] != 0) i++;
        count++;
        i++;
    }
    free(buf);
    return count;
}

int32_t artha_proc_arg_at(int32_t index, uint8_t *buf, size_t cap, size_t *out_len) {
    if (index < 0 || !out_len) return ARTHA_ERR_INVALID;
    size_t len = 0;
    uint8_t *raw = read_cmdline(&len);
    if (!raw) return ARTHA_ERR_IO;
    int32_t cur = 0;
    size_t i = 0;
    while (i < len) {
        size_t start = i;
        while (i < len && raw[i] != 0) i++;
        if (cur == index) {
            int32_t rc = copy_out_bytes(raw + start, i - start, buf, cap, out_len);
            free(raw);
            return rc;
        }
        cur++;
        i++;
    }
    free(raw);
    return ARTHA_ERR_NOT_FOUND;
}

int32_t artha_proc_getenv(const uint8_t *name, size_t n_len, uint8_t *buf, size_t cap, size_t *out_len) {
    if (n_len == 0 || !out_len) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    char *cname = dup_cstr_checked(name, n_len, &err);
    if (!cname) return err;
    const char *val = getenv(cname);
    free(cname);
    if (!val) return ARTHA_ERR_NOT_FOUND;
    return copy_out_bytes(val, strlen(val), buf, cap, out_len);
}

int32_t artha_proc_setenv(const uint8_t *name, size_t n_len, const uint8_t *val, size_t v_len) {
    if (n_len == 0) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    char *cname = dup_cstr_checked(name, n_len, &err);
    if (!cname) return err;
    char *cval = dup_cstr_checked(val, v_len, &err);
    if (!cval) { free(cname); return err; }
    int rc = setenv(cname, cval, 1);
    int saved = errno;
    free(cname);
    free(cval);
    return (rc == 0) ? ARTHA_OK : artha_sys_errno_to_code(saved);
}

int32_t artha_proc_unsetenv(const uint8_t *name, size_t n_len) {
    if (n_len == 0) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    char *cname = dup_cstr_checked(name, n_len, &err);
    if (!cname) return err;
    int rc = unsetenv(cname);
    int saved = errno;
    free(cname);
    return (rc == 0) ? ARTHA_OK : artha_sys_errno_to_code(saved);
}

int32_t artha_proc_pid(void) {
    return (int32_t)getpid();
}

static char **unpack_cstr_array(const uint8_t *packed, size_t packed_len, int32_t count) {
    if (count < 0) return NULL;
    char **arr = (char **)calloc((size_t)count + 1, sizeof(char *));
    if (!arr) return NULL;
    size_t off = 0;
    for (int32_t i = 0; i < count; i++) {
        if (off + 4 > packed_len) { free(arr); return NULL; }
        uint32_t slen = 0;
        memcpy(&slen, packed + off, 4);
        off += 4;
        if (off + (size_t)slen > packed_len) {
            for (int32_t j = 0; j < i; j++) free(arr[j]);
            free(arr);
            return NULL;
        }
        int32_t err = ARTHA_OK;
        char *s = dup_cstr_checked(packed + off, slen, &err);
        if (!s) {
            for (int32_t j = 0; j < i; j++) free(arr[j]);
            free(arr);
            return NULL;
        }
        arr[i] = s;
        off += (size_t)slen;
    }
    arr[count] = NULL;
    return arr;
}

static void free_cstr_array(char **arr) {
    if (!arr) return;
    for (size_t i = 0; arr[i] != NULL; i++) free(arr[i]);
    free(arr);
}

int32_t artha_proc_spawn_simple(
    const uint8_t *prog, size_t prog_len,
    const uint8_t *args_packed, size_t args_packed_len, int32_t argc,
    const uint8_t *cwd, size_t cwd_len,
    const uint8_t *env_packed, size_t env_packed_len, int32_t envc,
    int32_t capture_out, int32_t capture_err,
    int32_t *out_pid, int32_t *out_stdout_fd, int32_t *out_stderr_fd)
{
    if (!out_pid || !out_stdout_fd || !out_stderr_fd || prog_len == 0) return ARTHA_ERR_INVALID;
    *out_pid = -1;
    *out_stdout_fd = -1;
    *out_stderr_fd = -1;

    int32_t err = ARTHA_OK;
    char *cprog = dup_cstr_checked(prog, prog_len, &err);
    if (!cprog) return err;
    char *ccwd = NULL;
    if (cwd_len > 0) {
        ccwd = dup_cstr_checked(cwd, cwd_len, &err);
        if (!ccwd) { free(cprog); return err; }
    }
    char **argv = unpack_cstr_array(args_packed, args_packed_len, argc);
    if (!argv) { free(cprog); free(ccwd); return ARTHA_ERR_INVALID; }
    /* Ensure argv[0] exists (build full argv with prog at index 0) */
    char **full_argv = (char **)calloc((size_t)argc + 2, sizeof(char *));
    if (!full_argv) { free_cstr_array(argv); free(cprog); free(ccwd); return ARTHA_ERR_OOM; }
    full_argv[0] = cprog;
    for (int32_t i = 0; i < argc; i++) full_argv[i + 1] = argv[i];
    full_argv[argc + 1] = NULL;

    char **envp = NULL;
    if (envc >= 0) {
        envp = unpack_cstr_array(env_packed, env_packed_len, envc);
        if (!envp) {
            free(full_argv);
            free_cstr_array(argv);
            free(cprog);
            free(ccwd);
            return ARTHA_ERR_INVALID;
        }
    }

    int out_pipe[2] = {-1, -1};
    int err_pipe[2] = {-1, -1};
    int exec_pipe[2] = {-1, -1};
    if (pipe2(exec_pipe, O_CLOEXEC) != 0) {
        int saved = errno;
        free_cstr_array(envp); free(full_argv); free_cstr_array(argv); free(cprog); free(ccwd);
        return artha_sys_errno_to_code(saved);
    }
    if (capture_out && pipe2(out_pipe, O_CLOEXEC) != 0) {
        int saved = errno;
        close(exec_pipe[0]); close(exec_pipe[1]);
        free_cstr_array(envp); free(full_argv); free_cstr_array(argv); free(cprog); free(ccwd);
        return artha_sys_errno_to_code(saved);
    }
    if (capture_err && pipe2(err_pipe, O_CLOEXEC) != 0) {
        int saved = errno;
        if (out_pipe[0] >= 0) { close(out_pipe[0]); close(out_pipe[1]); }
        close(exec_pipe[0]); close(exec_pipe[1]);
        free_cstr_array(envp); free(full_argv); free_cstr_array(argv); free(cprog); free(ccwd);
        return artha_sys_errno_to_code(saved);
    }

    pid_t pid = fork();
    if (pid < 0) {
        int saved = errno;
        if (out_pipe[0] >= 0) { close(out_pipe[0]); close(out_pipe[1]); }
        if (err_pipe[0] >= 0) { close(err_pipe[0]); close(err_pipe[1]); }
        close(exec_pipe[0]); close(exec_pipe[1]);
        free_cstr_array(envp); free(full_argv); free_cstr_array(argv); free(cprog); free(ccwd);
        return artha_sys_errno_to_code(saved);
    }

    if (pid == 0) {
        /* Child process: create own process group for clean tree termination. */
        setpgid(0, 0);
        close(exec_pipe[0]);
        if (capture_out) {
            close(out_pipe[0]);
            dup2(out_pipe[1], STDOUT_FILENO);
            close(out_pipe[1]);
        }
        if (capture_err) {
            close(err_pipe[0]);
            dup2(err_pipe[1], STDERR_FILENO);
            close(err_pipe[1]);
        }
        if (ccwd && chdir(ccwd) != 0) {
            int e = errno;
            (void)write(exec_pipe[1], &e, sizeof(e));
            _exit(127);
        }
        if (envp) {
            execvpe(cprog, full_argv, envp);
        } else {
            execvp(cprog, full_argv);
        }
        int e = errno;
        (void)write(exec_pipe[1], &e, sizeof(e));
        _exit(127);
    }

    /* Parent */
    close(exec_pipe[1]);
    if (out_pipe[1] >= 0) close(out_pipe[1]);
    if (err_pipe[1] >= 0) close(err_pipe[1]);
    free_cstr_array(envp);
    free(full_argv);
    free_cstr_array(argv);
    free(cprog);
    free(ccwd);

    int child_errno = 0;
    ssize_t rn;
    do {
        rn = read(exec_pipe[0], &child_errno, sizeof(child_errno));
    } while (rn < 0 && errno == EINTR);
    close(exec_pipe[0]);

    if (rn > 0 && child_errno != 0) {
        int st = 0;
        waitpid(pid, &st, 0);
        if (out_pipe[0] >= 0) close(out_pipe[0]);
        if (err_pipe[0] >= 0) close(err_pipe[0]);
        return artha_sys_errno_to_code(child_errno);
    }

    *out_pid = (int32_t)pid;
    *out_stdout_fd = out_pipe[0];
    *out_stderr_fd = err_pipe[0];
    return ARTHA_OK;
}

int32_t artha_proc_wait(int32_t pid, int32_t timeout_ms, ArthaProcResult *out) {
    if (!out || pid <= 0) return ARTHA_ERR_INVALID;
    memset(out, 0, sizeof(*out));
    int status = 0;
    if (timeout_ms < 0) {
        pid_t w;
        do {
            w = waitpid((pid_t)pid, &status, 0);
        } while (w < 0 && errno == EINTR);
        if (w < 0) {
            out->status = artha_sys_errno_to_code(errno);
            return out->status;
        }
    } else {
        uint64_t start_ns = 0, now_ns = 0;
        artha_time_monotonic_ns(&start_ns);
        uint64_t limit_ns = (uint64_t)timeout_ms * 1000000ULL;
        for (;;) {
            pid_t w = waitpid((pid_t)pid, &status, WNOHANG);
            if (w == (pid_t)pid) break;
            if (w < 0) {
                if (errno == EINTR) continue;
                out->status = artha_sys_errno_to_code(errno);
                return out->status;
            }
            artha_time_monotonic_ns(&now_ns);
            if (now_ns - start_ns >= limit_ns) {
                out->timed_out = 1;
                out->status = ARTHA_ERR_TIMEOUT;
                return ARTHA_ERR_TIMEOUT;
            }
            artha_time_sleep_ns(2000000ULL); /* 2ms poll */
        }
    }
    if (WIFEXITED(status)) {
        out->exit_code = WEXITSTATUS(status);
    } else if (WIFSIGNALED(status)) {
        out->term_signal = WTERMSIG(status);
        out->exit_code = 128 + out->term_signal;
    }
    out->status = ARTHA_OK;
    return ARTHA_OK;
}

int32_t artha_proc_kill(int32_t pid, int32_t sig, int32_t process_group) {
    if (pid <= 0) return ARTHA_ERR_INVALID;
    pid_t target = process_group ? -(pid_t)pid : (pid_t)pid;
    if (kill(target, sig) != 0) return artha_sys_errno_to_code(errno);
    return ARTHA_OK;
}

void artha_proc_exit(int32_t code) {
    _exit(code);
}

/* ---- Networking ---- */

static int format_sockaddr_ip(const struct sockaddr *sa, uint8_t *buf, size_t cap, size_t *out_len, uint16_t *out_port) {
    char tmp[INET6_ADDRSTRLEN];
    const void *src = NULL;
    uint16_t port = 0;
    if (sa->sa_family == AF_INET) {
        const struct sockaddr_in *in = (const struct sockaddr_in *)sa;
        src = &in->sin_addr;
        port = ntohs(in->sin_port);
    } else if (sa->sa_family == AF_INET6) {
        const struct sockaddr_in6 *in6 = (const struct sockaddr_in6 *)sa;
        src = &in6->sin6_addr;
        port = ntohs(in6->sin6_port);
    } else {
        return ARTHA_ERR_UNSUPPORTED;
    }
    if (out_port) *out_port = port;
    if (!inet_ntop(sa->sa_family, src, tmp, sizeof(tmp))) return artha_sys_errno_to_code(errno);
    if (out_len) return copy_out_bytes(tmp, strlen(tmp), buf, cap, out_len);
    return ARTHA_OK;
}

static int resolve_one(const uint8_t *host, size_t h_len, uint16_t port, int socktype, int passive, struct addrinfo **out_res) {
    int32_t err = ARTHA_OK;
    char *chost = NULL;
    if (h_len > 0) {
        chost = dup_cstr_checked(host, h_len, &err);
        if (!chost) return err;
    }
    char port_s[16];
    snprintf(port_s, sizeof(port_s), "%u", (unsigned)port);
    struct addrinfo hints;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = socktype;
    if (passive) hints.ai_flags = AI_PASSIVE;
    int rc = getaddrinfo(chost, port_s, &hints, out_res);
    free(chost);
    if (rc != 0) return ARTHA_ERR_DNS;
    return ARTHA_OK;
}

int32_t artha_net_tcp_listen(const uint8_t *host, size_t h_len, uint16_t port, int32_t backlog, int32_t *out_fd) {
    if (!out_fd) return ARTHA_ERR_INVALID;
    struct addrinfo *res = NULL;
    int rc = resolve_one(host, h_len, port, SOCK_STREAM, 1, &res);
    if (rc != ARTHA_OK) return rc;
    int last_err = ARTHA_ERR_IO;
    for (struct addrinfo *ai = res; ai != NULL; ai = ai->ai_next) {
        int fd = socket(ai->ai_family, ai->ai_socktype | SOCK_CLOEXEC, ai->ai_protocol);
        if (fd < 0) { last_err = artha_sys_errno_to_code(errno); continue; }
        int one = 1;
        setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &one, sizeof(one));
        if (ai->ai_family == AF_INET6) {
            int zero = 0;
            setsockopt(fd, IPPROTO_IPV6, IPV6_V6ONLY, &zero, sizeof(zero));
        }
        if (bind(fd, ai->ai_addr, ai->ai_addrlen) == 0 && listen(fd, backlog > 0 ? backlog : 128) == 0) {
            freeaddrinfo(res);
            *out_fd = fd;
            return ARTHA_OK;
        }
        last_err = artha_sys_errno_to_code(errno);
        close(fd);
    }
    freeaddrinfo(res);
    return last_err;
}

int32_t artha_net_tcp_accept(int32_t listen_fd, uint8_t *peer_buf, size_t peer_cap, size_t *out_peer_len, uint16_t *out_port, int32_t *out_fd) {
    if (!out_fd) return ARTHA_ERR_INVALID;
    struct sockaddr_storage ss;
    socklen_t slen = sizeof(ss);
    int cfd;
    do {
        cfd = accept4(listen_fd, (struct sockaddr *)&ss, &slen, SOCK_CLOEXEC);
    } while (cfd < 0 && errno == EINTR);
    if (cfd < 0) return artha_sys_errno_to_code(errno);
    if (peer_buf && out_peer_len) {
        (void)format_sockaddr_ip((struct sockaddr *)&ss, peer_buf, peer_cap, out_peer_len, out_port);
    } else if (out_port) {
        (void)format_sockaddr_ip((struct sockaddr *)&ss, NULL, 0, NULL, out_port);
    }
    *out_fd = cfd;
    return ARTHA_OK;
}

int32_t artha_net_tcp_connect(const uint8_t *host, size_t h_len, uint16_t port, int32_t timeout_ms, int32_t *out_fd) {
    if (!out_fd || h_len == 0) return ARTHA_ERR_INVALID;
    struct addrinfo *res = NULL;
    int rc = resolve_one(host, h_len, port, SOCK_STREAM, 0, &res);
    if (rc != ARTHA_OK) return rc;
    int last_err = ARTHA_ERR_CONN_REFUSED;
    for (struct addrinfo *ai = res; ai != NULL; ai = ai->ai_next) {
        int extra = (timeout_ms > 0) ? SOCK_NONBLOCK : 0;
        int fd = socket(ai->ai_family, ai->ai_socktype | SOCK_CLOEXEC | extra, ai->ai_protocol);
        if (fd < 0) { last_err = artha_sys_errno_to_code(errno); continue; }
        int crc = connect(fd, ai->ai_addr, ai->ai_addrlen);
        if (crc == 0) {
            if (timeout_ms > 0) artha_net_set_nonblocking(fd, 0);
            freeaddrinfo(res);
            *out_fd = fd;
            return ARTHA_OK;
        }
        if (timeout_ms > 0 && errno == EINPROGRESS) {
            struct pollfd pfd;
            pfd.fd = fd;
            pfd.events = POLLOUT;
            pfd.revents = 0;
            int prc;
            do {
                prc = poll(&pfd, 1, timeout_ms);
            } while (prc < 0 && errno == EINTR);
            if (prc > 0) {
                int so_err = 0;
                socklen_t elen = sizeof(so_err);
                if (getsockopt(fd, SOL_SOCKET, SO_ERROR, &so_err, &elen) == 0 && so_err == 0) {
                    artha_net_set_nonblocking(fd, 0);
                    freeaddrinfo(res);
                    *out_fd = fd;
                    return ARTHA_OK;
                }
                last_err = artha_sys_errno_to_code(so_err);
            } else if (prc == 0) {
                last_err = ARTHA_ERR_TIMEOUT;
            } else {
                last_err = artha_sys_errno_to_code(errno);
            }
        } else {
            last_err = artha_sys_errno_to_code(errno);
        }
        close(fd);
    }
    freeaddrinfo(res);
    return last_err;
}

int32_t artha_net_udp_bind(const uint8_t *host, size_t h_len, uint16_t port, int32_t *out_fd) {
    if (!out_fd) return ARTHA_ERR_INVALID;
    struct addrinfo *res = NULL;
    int rc = resolve_one(host, h_len, port, SOCK_DGRAM, 1, &res);
    if (rc != ARTHA_OK) return rc;
    int last_err = ARTHA_ERR_IO;
    for (struct addrinfo *ai = res; ai != NULL; ai = ai->ai_next) {
        int fd = socket(ai->ai_family, ai->ai_socktype | SOCK_CLOEXEC, ai->ai_protocol);
        if (fd < 0) { last_err = artha_sys_errno_to_code(errno); continue; }
        int one = 1;
        setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &one, sizeof(one));
        if (bind(fd, ai->ai_addr, ai->ai_addrlen) == 0) {
            freeaddrinfo(res);
            *out_fd = fd;
            return ARTHA_OK;
        }
        last_err = artha_sys_errno_to_code(errno);
        close(fd);
    }
    freeaddrinfo(res);
    return last_err;
}

int64_t artha_net_udp_sendto(int32_t fd, const uint8_t *buf, size_t len,
                             const uint8_t *host, size_t h_len, uint16_t port, int32_t *out_err) {
    if (out_err) *out_err = ARTHA_OK;
    struct addrinfo *res = NULL;
    int rc = resolve_one(host, h_len, port, SOCK_DGRAM, 0, &res);
    if (rc != ARTHA_OK) { if (out_err) *out_err = rc; return -1; }
    ssize_t n;
    do {
        n = sendto(fd, buf, len, MSG_NOSIGNAL, res->ai_addr, res->ai_addrlen);
    } while (n < 0 && errno == EINTR);
    int saved = errno;
    freeaddrinfo(res);
    if (n < 0) { if (out_err) *out_err = artha_sys_errno_to_code(saved); return -1; }
    return (int64_t)n;
}

int64_t artha_net_udp_recvfrom(int32_t fd, uint8_t *buf, size_t len,
                               uint8_t *peer_buf, size_t peer_cap, size_t *out_peer_len, uint16_t *out_port, int32_t *out_err) {
    if (out_err) *out_err = ARTHA_OK;
    struct sockaddr_storage ss;
    socklen_t slen = sizeof(ss);
    ssize_t n;
    do {
        n = recvfrom(fd, buf, len, 0, (struct sockaddr *)&ss, &slen);
    } while (n < 0 && errno == EINTR);
    if (n < 0) { if (out_err) *out_err = artha_sys_errno_to_code(errno); return -1; }
    if (peer_buf && out_peer_len) {
        (void)format_sockaddr_ip((struct sockaddr *)&ss, peer_buf, peer_cap, out_peer_len, out_port);
    } else if (out_port) {
        (void)format_sockaddr_ip((struct sockaddr *)&ss, NULL, 0, NULL, out_port);
    }
    return (int64_t)n;
}

int64_t artha_net_send(int32_t fd, const uint8_t *buf, size_t len, int32_t *out_err) {
    if (out_err) *out_err = ARTHA_OK;
    if (len == 0) return 0;
    ssize_t n;
    do {
        n = send(fd, buf, len, MSG_NOSIGNAL);
    } while (n < 0 && errno == EINTR);
    if (n < 0) { if (out_err) *out_err = artha_sys_errno_to_code(errno); return -1; }
    return (int64_t)n;
}

int64_t artha_net_recv(int32_t fd, uint8_t *buf, size_t len, int32_t *out_err) {
    if (out_err) *out_err = ARTHA_OK;
    if (len == 0) return 0;
    ssize_t n;
    do {
        n = recv(fd, buf, len, 0);
    } while (n < 0 && errno == EINTR);
    if (n < 0) { if (out_err) *out_err = artha_sys_errno_to_code(errno); return -1; }
    return (int64_t)n;
}

int32_t artha_net_shutdown(int32_t fd, int32_t how) {
    int h = (how == 0) ? SHUT_RD : (how == 1) ? SHUT_WR : SHUT_RDWR;
    return (shutdown(fd, h) == 0) ? ARTHA_OK : artha_sys_errno_to_code(errno);
}

int32_t artha_net_set_nonblocking(int32_t fd, int32_t nonblock) {
    int fl = fcntl(fd, F_GETFL, 0);
    if (fl < 0) return artha_sys_errno_to_code(errno);
    fl = nonblock ? (fl | O_NONBLOCK) : (fl & ~O_NONBLOCK);
    return (fcntl(fd, F_SETFL, fl) == 0) ? ARTHA_OK : artha_sys_errno_to_code(errno);
}

int32_t artha_net_set_nodelay(int32_t fd, int32_t nodelay) {
    int v = nodelay ? 1 : 0;
    return (setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &v, sizeof(v)) == 0)
        ? ARTHA_OK : artha_sys_errno_to_code(errno);
}

int32_t artha_net_set_timeout_ms(int32_t fd, int32_t is_recv, int32_t timeout_ms) {
    struct timeval tv;
    if (timeout_ms <= 0) {
        tv.tv_sec = 0;
        tv.tv_usec = 0;
    } else {
        tv.tv_sec = timeout_ms / 1000;
        tv.tv_usec = (timeout_ms % 1000) * 1000;
    }
    int opt = is_recv ? SO_RCVTIMEO : SO_SNDTIMEO;
    return (setsockopt(fd, SOL_SOCKET, opt, &tv, sizeof(tv)) == 0)
        ? ARTHA_OK : artha_sys_errno_to_code(errno);
}

int32_t artha_net_local_port(int32_t fd, uint16_t *out_port) {
    if (!out_port) return ARTHA_ERR_INVALID;
    struct sockaddr_storage ss;
    socklen_t slen = sizeof(ss);
    if (getsockname(fd, (struct sockaddr *)&ss, &slen) != 0) return artha_sys_errno_to_code(errno);
    return format_sockaddr_ip((struct sockaddr *)&ss, NULL, 0, NULL, out_port);
}

int32_t artha_net_resolve(const uint8_t *host, size_t h_len, int32_t prefer_v6,
                          uint8_t *out_buf, size_t cap, size_t *out_len) {
    if (h_len == 0 || !out_len) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    char *chost = dup_cstr_checked(host, h_len, &err);
    if (!chost) return err;
    struct addrinfo hints, *res = NULL;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = prefer_v6 ? AF_INET6 : AF_INET;
    hints.ai_socktype = SOCK_STREAM;
    int rc = getaddrinfo(chost, NULL, &hints, &res);
    free(chost);
    if (rc != 0 || !res) return ARTHA_ERR_DNS;
    int32_t out_rc = format_sockaddr_ip(res->ai_addr, out_buf, cap, out_len, NULL);
    freeaddrinfo(res);
    return out_rc;
}

int32_t artha_net_poll(int32_t *fds, int32_t *events, int32_t *revents, int32_t count, int32_t timeout_ms) {
    if (count < 0 || (count > 0 && (!fds || !events || !revents))) return ARTHA_ERR_INVALID;
    if (count == 0) return 0;
    struct pollfd *pfds = (struct pollfd *)calloc((size_t)count, sizeof(struct pollfd));
    if (!pfds) return ARTHA_ERR_OOM;
    for (int32_t i = 0; i < count; i++) {
        pfds[i].fd = fds[i];
        short ev = 0;
        if (events[i] & 1) ev |= POLLIN;
        if (events[i] & 2) ev |= POLLOUT;
        pfds[i].events = ev;
        pfds[i].revents = 0;
    }
    int rc;
    do {
        rc = poll(pfds, (nfds_t)count, timeout_ms);
    } while (rc < 0 && errno == EINTR);
    if (rc < 0) {
        int saved = errno;
        free(pfds);
        return artha_sys_errno_to_code(saved);
    }
    for (int32_t i = 0; i < count; i++) {
        int32_t rv = 0;
        if (pfds[i].revents & POLLIN) rv |= 1;
        if (pfds[i].revents & POLLOUT) rv |= 2;
        if (pfds[i].revents & POLLERR) rv |= 4;
        if (pfds[i].revents & POLLHUP) rv |= 8;
        revents[i] = rv;
    }
    free(pfds);
    return rc;
}

/* ---- Threading, Sync & Atomics ---- */

typedef void *(*artha_thread_fn)(void *);

void *artha_thread_spawn(void *fn_ptr, void *arg, int32_t *out_err) {
    if (!fn_ptr) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return NULL;
    }
    pthread_t *th = (pthread_t *)malloc(sizeof(pthread_t));
    if (!th) {
        if (out_err) *out_err = ARTHA_ERR_OOM;
        return NULL;
    }
    int rc = pthread_create(th, NULL, (artha_thread_fn)fn_ptr, arg);
    if (rc != 0) {
        free(th);
        if (out_err) *out_err = artha_sys_errno_to_code(rc);
        return NULL;
    }
    if (out_err) *out_err = ARTHA_OK;
    return th;
}

int32_t artha_thread_join(void *handle) {
    if (!handle) return ARTHA_ERR_INVALID;
    pthread_t *th = (pthread_t *)handle;
    int rc = pthread_join(*th, NULL);
    free(th);
    return (rc == 0) ? ARTHA_OK : artha_sys_errno_to_code(rc);
}

uint64_t artha_thread_id(void) {
    return (uint64_t)pthread_self();
}

void *artha_mutex_new(void) {
    pthread_mutex_t *m = (pthread_mutex_t *)malloc(sizeof(pthread_mutex_t));
    if (!m) return NULL;
    if (pthread_mutex_init(m, NULL) != 0) { free(m); return NULL; }
    return m;
}

void artha_mutex_lock(void *m) {
    if (m) pthread_mutex_lock((pthread_mutex_t *)m);
}

int32_t artha_mutex_trylock(void *m) {
    if (!m) return ARTHA_ERR_INVALID;
    return (pthread_mutex_trylock((pthread_mutex_t *)m) == 0) ? 1 : 0;
}

void artha_mutex_unlock(void *m) {
    if (m) pthread_mutex_unlock((pthread_mutex_t *)m);
}

void artha_mutex_free(void *m) {
    if (!m) return;
    pthread_mutex_destroy((pthread_mutex_t *)m);
    free(m);
}

void *artha_rwlock_new(void) {
    pthread_rwlock_t *rw = (pthread_rwlock_t *)malloc(sizeof(pthread_rwlock_t));
    if (!rw) return NULL;
    if (pthread_rwlock_init(rw, NULL) != 0) { free(rw); return NULL; }
    return rw;
}

void artha_rwlock_rdlock(void *rw) {
    if (rw) pthread_rwlock_rdlock((pthread_rwlock_t *)rw);
}

void artha_rwlock_wrlock(void *rw) {
    if (rw) pthread_rwlock_wrlock((pthread_rwlock_t *)rw);
}

void artha_rwlock_unlock(void *rw) {
    if (rw) pthread_rwlock_unlock((pthread_rwlock_t *)rw);
}

void artha_rwlock_free(void *rw) {
    if (!rw) return;
    pthread_rwlock_destroy((pthread_rwlock_t *)rw);
    free(rw);
}

void *artha_cond_new(void) {
    pthread_cond_t *cv = (pthread_cond_t *)malloc(sizeof(pthread_cond_t));
    if (!cv) return NULL;
    if (pthread_cond_init(cv, NULL) != 0) { free(cv); return NULL; }
    return cv;
}

void artha_cond_wait(void *cv, void *m) {
    if (cv && m) pthread_cond_wait((pthread_cond_t *)cv, (pthread_mutex_t *)m);
}

int32_t artha_cond_wait_timeout_ns(void *cv, void *m, uint64_t timeout_ns) {
    if (!cv || !m) return ARTHA_ERR_INVALID;
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    uint64_t nsec = (uint64_t)ts.tv_nsec + (timeout_ns % 1000000000ULL);
    ts.tv_sec += (time_t)(timeout_ns / 1000000000ULL) + (time_t)(nsec / 1000000000ULL);
    ts.tv_nsec = (long)(nsec % 1000000000ULL);
    int rc = pthread_cond_timedwait((pthread_cond_t *)cv, (pthread_mutex_t *)m, &ts);
    if (rc == 0) return ARTHA_OK;
    if (rc == ETIMEDOUT) return ARTHA_ERR_TIMEOUT;
    return artha_sys_errno_to_code(rc);
}

void artha_cond_signal(void *cv) {
    if (cv) pthread_cond_signal((pthread_cond_t *)cv);
}

void artha_cond_broadcast(void *cv) {
    if (cv) pthread_cond_broadcast((pthread_cond_t *)cv);
}

void artha_cond_free(void *cv) {
    if (!cv) return;
    pthread_cond_destroy((pthread_cond_t *)cv);
    free(cv);
}

int32_t artha_tls_create(uint32_t *out_key) {
    if (!out_key) return ARTHA_ERR_INVALID;
    pthread_key_t k;
    int rc = pthread_key_create(&k, NULL);
    if (rc != 0) return artha_sys_errno_to_code(rc);
    *out_key = (uint32_t)k;
    return ARTHA_OK;
}

void *artha_tls_get(uint32_t key) {
    return pthread_getspecific((pthread_key_t)key);
}

int32_t artha_tls_set(uint32_t key, void *val) {
    int rc = pthread_setspecific((pthread_key_t)key, val);
    return (rc == 0) ? ARTHA_OK : artha_sys_errno_to_code(rc);
}

int32_t artha_tls_delete(uint32_t key) {
    int rc = pthread_key_delete((pthread_key_t)key);
    return (rc == 0) ? ARTHA_OK : artha_sys_errno_to_code(rc);
}

static int to_memorder(int32_t order) {
    switch (order) {
        case ARTHA_ORD_RELAXED: return __ATOMIC_RELAXED;
        case ARTHA_ORD_ACQUIRE: return __ATOMIC_ACQUIRE;
        case ARTHA_ORD_RELEASE: return __ATOMIC_RELEASE;
        case ARTHA_ORD_ACQ_REL: return __ATOMIC_ACQ_REL;
        default: return __ATOMIC_SEQ_CST;
    }
}

uint64_t artha_atomic_load_u64(const uint64_t *p, int32_t order) {
    int mo = to_memorder(order);
    if (mo == __ATOMIC_RELEASE || mo == __ATOMIC_ACQ_REL) mo = __ATOMIC_ACQUIRE;
    return __atomic_load_n(p, mo);
}

void artha_atomic_store_u64(uint64_t *p, uint64_t v, int32_t order) {
    int mo = to_memorder(order);
    if (mo == __ATOMIC_ACQUIRE || mo == __ATOMIC_ACQ_REL) mo = __ATOMIC_RELEASE;
    __atomic_store_n(p, v, mo);
}

uint64_t artha_atomic_fetch_add_u64(uint64_t *p, uint64_t v, int32_t order) {
    return __atomic_fetch_add(p, v, to_memorder(order));
}

uint64_t artha_atomic_fetch_sub_u64(uint64_t *p, uint64_t v, int32_t order) {
    return __atomic_fetch_sub(p, v, to_memorder(order));
}

int32_t artha_atomic_cas_u64(uint64_t *p, uint64_t *expected, uint64_t desired, int32_t succ_ord, int32_t fail_ord) {
    int fo = to_memorder(fail_ord);
    if (fo == __ATOMIC_RELEASE || fo == __ATOMIC_ACQ_REL) fo = __ATOMIC_ACQUIRE;
    return __atomic_compare_exchange_n(p, expected, desired, 0, to_memorder(succ_ord), fo) ? 1 : 0;
}
