/*
 * Artha Standard Library — Linux POSIX Time, Environment & Process Shim (artha_proc_linux.c)
 *
 * Implements time, environment, argv, and child-process APIs of artha_sys.h on
 * Linux (glibc / x86_64). Arguments are passed directly to execvp/execvpe —
 * NEVER interpreted through a shell.
 */

#include "artha_sys.h"

#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <poll.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static int32_t proc_errno_to_code(int err) {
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
        case ENOMEM: return ARTHA_ERR_OOM;
        case ENOSYS: case EOPNOTSUPP: return ARTHA_ERR_UNSUPPORTED;
        default: return ARTHA_ERR_IO;
    }
}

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

static void reset_res(ArthaResource *r) {
    if (r) {
        r->raw = ARTHA_INVALID_HANDLE_VALUE;
        r->kind = ARTHA_RES_NONE;
        r->flags = ARTHA_RES_BORROWED;
    }
}

/* ---- Time ---- */

int32_t artha_time_monotonic_ns(uint64_t *out_ns) {
    if (!out_ns) return ARTHA_ERR_INVALID;
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) return proc_errno_to_code(errno);
    if (ts.tv_sec < 0 || ts.tv_nsec < 0) return ARTHA_ERR_IO;
    *out_ns = (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
    return ARTHA_OK;
}

int32_t artha_time_realtime_ns(int64_t *out_sec, int64_t *out_nsec) {
    if (!out_sec || !out_nsec) return ARTHA_ERR_INVALID;
    struct timespec ts;
    if (clock_gettime(CLOCK_REALTIME, &ts) != 0) return proc_errno_to_code(errno);
    *out_sec = (int64_t)ts.tv_sec;
    *out_nsec = (int64_t)ts.tv_nsec;
    return ARTHA_OK;
}

int32_t artha_time_sleep_ns(uint64_t ns) {
    struct timespec req, rem;
    req.tv_sec = (time_t)(ns / 1000000000ULL);
    req.tv_nsec = (long)(ns % 1000000000ULL);
    while (nanosleep(&req, &rem) != 0) {
        if (errno != EINTR) return proc_errno_to_code(errno);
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
    return (rc == 0) ? ARTHA_OK : proc_errno_to_code(saved);
}

int32_t artha_proc_unsetenv(const uint8_t *name, size_t n_len) {
    if (n_len == 0) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    char *cname = dup_cstr_checked(name, n_len, &err);
    if (!cname) return err;
    int rc = unsetenv(cname);
    int saved = errno;
    free(cname);
    return (rc == 0) ? ARTHA_OK : proc_errno_to_code(saved);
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
        return proc_errno_to_code(saved);
    }
    if (capture_out && pipe2(out_pipe, O_CLOEXEC) != 0) {
        int saved = errno;
        close(exec_pipe[0]); close(exec_pipe[1]);
        free_cstr_array(envp); free(full_argv); free_cstr_array(argv); free(cprog); free(ccwd);
        return proc_errno_to_code(saved);
    }
    if (capture_err && pipe2(err_pipe, O_CLOEXEC) != 0) {
        int saved = errno;
        if (out_pipe[0] >= 0) { close(out_pipe[0]); close(out_pipe[1]); }
        close(exec_pipe[0]); close(exec_pipe[1]);
        free_cstr_array(envp); free(full_argv); free_cstr_array(argv); free(cprog); free(ccwd);
        return proc_errno_to_code(saved);
    }

    pid_t pid = fork();
    if (pid < 0) {
        int saved = errno;
        if (out_pipe[0] >= 0) { close(out_pipe[0]); close(out_pipe[1]); }
        if (err_pipe[0] >= 0) { close(err_pipe[0]); close(err_pipe[1]); }
        close(exec_pipe[0]); close(exec_pipe[1]);
        free_cstr_array(envp); free(full_argv); free_cstr_array(argv); free(cprog); free(ccwd);
        return proc_errno_to_code(saved);
    }

    if (pid == 0) {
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
        return proc_errno_to_code(child_errno);
    }

    *out_pid = (int32_t)pid;
    *out_stdout_fd = out_pipe[0];
    *out_stderr_fd = err_pipe[0];
    return ARTHA_OK;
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
    if (!out_pid || !out_proc || !out_stdout || !out_stderr) return ARTHA_ERR_INVALID;
    int32_t pid = -1, ofd = -1, efd = -1;
    int32_t rc = artha_proc_spawn_simple(
        prog, prog_len, args_packed, args_packed_len, argc,
        cwd, cwd_len, env_packed, env_packed_len, envc,
        capture_out, capture_err, &pid, &ofd, &efd
    );
    if (rc != ARTHA_OK) return rc;
    *out_pid = pid;
    out_proc->raw = (uint64_t)(int64_t)pid;
    out_proc->kind = ARTHA_RES_PROCESS;
    out_proc->flags = ARTHA_RES_OWNED;
    if (ofd >= 0) {
        out_stdout->raw = (uint64_t)(int64_t)ofd;
        out_stdout->kind = ARTHA_RES_FILE;
        out_stdout->flags = ARTHA_RES_OWNED;
    }
    if (efd >= 0) {
        out_stderr->raw = (uint64_t)(int64_t)efd;
        out_stderr->kind = ARTHA_RES_FILE;
        out_stderr->flags = ARTHA_RES_OWNED;
    }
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
            out->status = proc_errno_to_code(errno);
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
                out->status = proc_errno_to_code(errno);
                return out->status;
            }
            artha_time_monotonic_ns(&now_ns);
            if (now_ns - start_ns >= limit_ns) {
                out->timed_out = 1;
                out->status = ARTHA_ERR_TIMEOUT;
                return ARTHA_ERR_TIMEOUT;
            }
            artha_time_sleep_ns(2000000ULL);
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

int32_t artha_proc_wait_res(const ArthaResource *proc, int32_t timeout_ms, ArthaProcResult *out) {
    if (!proc || proc->kind != ARTHA_RES_PROCESS || proc->raw == ARTHA_INVALID_HANDLE_VALUE) {
        return ARTHA_ERR_INVALID;
    }
    return artha_proc_wait((int32_t)(int64_t)proc->raw, timeout_ms, out);
}

typedef struct PidList {
    pid_t *items;
    size_t len;
    size_t cap;
} PidList;

static void pidlist_push(PidList *pl, pid_t p) {
    if (pl->len == pl->cap) {
        size_t ncap = pl->cap ? pl->cap * 2 : 16;
        pid_t *ni = (pid_t *)realloc(pl->items, ncap * sizeof(pid_t));
        if (!ni) return;
        pl->items = ni;
        pl->cap = ncap;
    }
    pl->items[pl->len++] = p;
}

static pid_t read_ppid_proc(pid_t pid) {
    char path[64];
    snprintf(path, sizeof(path), "/proc/%d/stat", (int)pid);
    FILE *f = fopen(path, "r");
    if (!f) return -1;
    char buf[512];
    size_t n = fread(buf, 1, sizeof(buf) - 1, f);
    fclose(f);
    if (n == 0) return -1;
    buf[n] = '\0';
    char *rp = strrchr(buf, ')');
    if (!rp) return -1;
    char state = 0;
    int ppid = -1;
    if (sscanf(rp + 2, "%c %d", &state, &ppid) != 2) return -1;
    return (pid_t)ppid;
}

static void collect_descendants_linux(pid_t root, PidList *out) {
    DIR *d = opendir("/proc");
    if (!d) return;
    /* BFS queue starting at root */
    PidList queue = {0};
    pidlist_push(&queue, root);
    typedef struct Edge { pid_t pid; pid_t ppid; } Edge;
    Edge *edges = NULL;
    size_t elen = 0, ecap = 0;
    struct dirent *ent;
    while ((ent = readdir(d)) != NULL) {
        char *endp = NULL;
        long v = strtol(ent->d_name, &endp, 10);
        if (!endp || *endp != '\0' || v <= 0) continue;
        pid_t pp = read_ppid_proc((pid_t)v);
        if (pp <= 0) continue;
        if (elen == ecap) {
            size_t nc = ecap ? ecap * 2 : 128;
            Edge *ne = (Edge *)realloc(edges, nc * sizeof(Edge));
            if (!ne) break;
            edges = ne;
            ecap = nc;
        }
        edges[elen].pid = (pid_t)v;
        edges[elen].ppid = pp;
        elen++;
    }
    closedir(d);

    for (size_t qi = 0; qi < queue.len; qi++) {
        pid_t cur = queue.items[qi];
        for (size_t ei = 0; ei < elen; ei++) {
            if (edges[ei].ppid == cur && edges[ei].pid != root) {
                pid_t ch = edges[ei].pid;
                int seen = 0;
                for (size_t s = 0; s < queue.len; s++) {
                    if (queue.items[s] == ch) { seen = 1; break; }
                }
                if (!seen) {
                    pidlist_push(&queue, ch);
                    pidlist_push(out, ch);
                }
            }
        }
    }
    free(edges);
    free(queue.items);
}

int32_t artha_proc_kill(int32_t pid, int32_t sig, int32_t process_group) {
    if (pid <= 0) return ARTHA_ERR_INVALID;
    if (sig <= 0) sig = SIGTERM;
    if (!process_group) {
        if (kill((pid_t)pid, sig) != 0) return proc_errno_to_code(errno);
        return ARTHA_OK;
    }
    /* Freeze root while collecting descendants (each child runs in its own pgid). */
    kill((pid_t)pid, SIGSTOP);
    PidList desc = {0};
    collect_descendants_linux((pid_t)pid, &desc);
    int rc = kill(-(pid_t)pid, sig);
    int saved = errno;
    for (size_t i = desc.len; i > 0; i--) {
        kill(-desc.items[i - 1], sig);
        kill(desc.items[i - 1], sig);
    }
    free(desc.items);
    if (sig != SIGKILL && sig != SIGSTOP) {
        kill((pid_t)pid, SIGCONT);
    }
    if (rc != 0 && desc.len == 0) return proc_errno_to_code(saved);
    return ARTHA_OK;
}

int32_t artha_proc_kill_res(const ArthaResource *proc, int32_t sig, int32_t process_group) {
    if (!proc || proc->kind != ARTHA_RES_PROCESS || proc->raw == ARTHA_INVALID_HANDLE_VALUE) {
        return ARTHA_ERR_INVALID;
    }
    return artha_proc_kill((int32_t)(int64_t)proc->raw, sig, process_group);
}

int32_t artha_proc_close_res(ArthaResource *proc) {
    if (!proc) return ARTHA_ERR_INVALID;
    if (proc->kind == ARTHA_RES_NONE || proc->raw == ARTHA_INVALID_HANDLE_VALUE) {
        reset_res(proc);
        return ARTHA_OK;
    }
    if (proc->kind != ARTHA_RES_PROCESS) return ARTHA_ERR_INVALID;
    reset_res(proc);
    return ARTHA_OK;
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

    int out_fd = -1, err_fd = -1;
    if (out_res && out_res->kind == ARTHA_RES_FILE && out_res->raw != ARTHA_INVALID_HANDLE_VALUE) {
        out_fd = (int)(int64_t)out_res->raw;
    }
    if (err_res && err_res->kind == ARTHA_RES_FILE && err_res->raw != ARTHA_INVALID_HANDLE_VALUE) {
        err_fd = (int)(int64_t)err_res->raw;
    }

    ByteVec ov = {0}, ev = {0};
    uint8_t chunk[16384];
    int32_t rc = ARTHA_OK;

    while (out_fd >= 0 || err_fd >= 0) {
        struct pollfd pfds[2];
        int pmap[2];
        nfds_t nfds = 0;
        if (out_fd >= 0) {
            pfds[nfds].fd = out_fd;
            pfds[nfds].events = POLLIN;
            pfds[nfds].revents = 0;
            pmap[nfds] = 0;
            nfds++;
        }
        if (err_fd >= 0) {
            pfds[nfds].fd = err_fd;
            pfds[nfds].events = POLLIN;
            pfds[nfds].revents = 0;
            pmap[nfds] = 1;
            nfds++;
        }
        int pr = poll(pfds, nfds, -1);
        if (pr < 0) {
            if (errno == EINTR) continue;
            rc = proc_errno_to_code(errno);
            break;
        }
        for (nfds_t i = 0; i < nfds; i++) {
            if (pfds[i].revents == 0) continue;
            int is_err = pmap[i];
            int fd = pfds[i].fd;
            ssize_t n;
            do {
                n = read(fd, chunk, sizeof(chunk));
            } while (n < 0 && errno == EINTR);
            if (n > 0) {
                if (!bv_append(is_err ? &ev : &ov, chunk, (size_t)n)) {
                    rc = ARTHA_ERR_OOM;
                    goto done;
                }
            } else if (n == 0) {
                if (is_err) { close(err_fd); err_fd = -1; }
                else { close(out_fd); out_fd = -1; }
            } else {
                rc = proc_errno_to_code(errno);
                goto done;
            }
        }
    }

done:
    if (out_fd >= 0) close(out_fd);
    if (err_fd >= 0) close(err_fd);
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

void artha_proc_exit(int32_t code) {
    _exit(code);
}
