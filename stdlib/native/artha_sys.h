/*
 * Artha Standard Library — Platform Native ABI Contract (artha_sys.h)
 *
 * All platform-specific struct layouts, constants, errno translation, and
 * opaque OS handles live behind this small C ABI so Artha modules remain
 * portable across Linux, macOS, and Windows without rewriting public APIs.
 *
 * Portability classification (see docs/PORTABILITY.md):
 *   - Portable C / pure logic: ArthaStat, ArthaDateTime, ArthaProcResult,
 *     ARTHA_ERR_*, ARTHA_O_*, ARTHA_SEEK_*, ARTHA_FT_*, ARTHA_ORD_*,
 *     artha_sys_error_msg, artha_time_epoch_to_utc, artha_time_utc_to_epoch.
 *   - POSIX-common (shared across Linux & macOS): fd open/close/read/write/seek,
 *     stat/lstat, dir iteration, clock_gettime (note OS-specific CLOCK_* IDs),
 *     pthreads, BSD sockets (note MSG_NOSIGNAL vs SO_NOSIGPIPE).
 *   - OS-specific: /proc/self/cmdline, pipe2, mkostemp, MSG_NOSIGNAL (Linux);
 *     Windows HANDLE/SOCKET (64-bit UINT_PTR vs int32_t fd below),
 *     CreateProcessW, SRWLOCK/CONDITION_VARIABLE, Winsock2, UTF-16 paths.
 *   - Architecture-specific: atomic memory-order lowering (__atomic_* on
 *     GCC/Clang vs Interlocked/stdatomic on MSVC).
 *
 * Current implementations:
 *   - Linux x86_64: stdlib/native/artha_fs_linux.c (resources/fs/dir/io) +
 *                   stdlib/native/artha_sys_linux.c (time/proc/net/thread).
 *   - Windows x86_64 (Step 4A): stdlib/native/artha_fs_windows.c (resources/fs/dir/io).
 *                   Networking, process, threading, and macOS remain unimplemented.
 *
 * Portable Resource Handle ABI (Step 4A):
 *   - `ArthaResource` is a 16-byte tagged descriptor (`raw: uint64_t`, `kind: uint32_t`,
 *     `flags: uint32_t`). It NEVER truncates 64-bit Windows HANDLE/SOCKET values.
 *   - Invalid state is strictly `{ raw = ARTHA_INVALID_HANDLE_VALUE, kind = ARTHA_RES_NONE, flags = 0 }`.
 *   - `ARTHA_RES_STD_STREAM` handles are borrowed (`ARTHA_RES_BORROWED`) and never closed on drop.
 *   - `artha_res_close` resets the descriptor to invalid, preventing double-close and use-after-close.
 *   - Legacy `artha_fd_*` and `artha_dir_*` remain for existing Linux callers (net/proc).
 *
 * Convention: functions returning int32_t return 0 on success or a stable
 * negative ARTHA_ERR_* code (or non-negative count/fd where documented).
 */

#ifndef ARTHA_SYS_H
#define ARTHA_SYS_H

#include <stdint.h>
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Stable cross-platform error codes */
#define ARTHA_OK                 0
#define ARTHA_ERR_INVALID       -1
#define ARTHA_ERR_NOT_FOUND     -2
#define ARTHA_ERR_PERM          -3
#define ARTHA_ERR_EXISTS        -4
#define ARTHA_ERR_NOT_DIR       -5
#define ARTHA_ERR_IS_DIR        -6
#define ARTHA_ERR_WOULD_BLOCK   -7
#define ARTHA_ERR_TIMEOUT       -8
#define ARTHA_ERR_INTERRUPTED   -9
#define ARTHA_ERR_PIPE         -10
#define ARTHA_ERR_CONN_REFUSED -11
#define ARTHA_ERR_CONN_RESET   -12
#define ARTHA_ERR_ADDR_IN_USE  -13
#define ARTHA_ERR_NOT_EMPTY    -14
#define ARTHA_ERR_TOO_LARGE    -15
#define ARTHA_ERR_OOM          -16
#define ARTHA_ERR_IO           -17
#define ARTHA_ERR_UNSUPPORTED  -18
#define ARTHA_ERR_DNS          -19
#define ARTHA_ERR_VERIFY       -20
#define ARTHA_ERR_EOF          -21

/* Open flags (portable bitmask translated inside platform shim) */
#define ARTHA_O_READ     (1u << 0)
#define ARTHA_O_WRITE    (1u << 1)
#define ARTHA_O_APPEND   (1u << 2)
#define ARTHA_O_CREATE   (1u << 3)
#define ARTHA_O_TRUNC    (1u << 4)
#define ARTHA_O_EXCL     (1u << 5)
#define ARTHA_O_NOFOLLOW (1u << 6)

/* Seek origins */
#define ARTHA_SEEK_SET 0
#define ARTHA_SEEK_CUR 1
#define ARTHA_SEEK_END 2

/* File types */
#define ARTHA_FT_UNKNOWN 0
#define ARTHA_FT_FILE    1
#define ARTHA_FT_DIR     2
#define ARTHA_FT_SYMLINK 3
#define ARTHA_FT_OTHER   4

/* Memory orderings (matching C11/Rust Relaxed..SeqCst) */
#define ARTHA_ORD_RELAXED 0
#define ARTHA_ORD_ACQUIRE 1
#define ARTHA_ORD_RELEASE 2
#define ARTHA_ORD_ACQ_REL 3
#define ARTHA_ORD_SEQ_CST 4

/* Portable native OS resource descriptor (16 bytes, zero handle truncation) */
#define ARTHA_INVALID_HANDLE_VALUE UINT64_MAX

#define ARTHA_RES_NONE       0u
#define ARTHA_RES_FILE       1u
#define ARTHA_RES_STD_STREAM 2u /* borrowed stdin/stdout/stderr — never closed */
#define ARTHA_RES_DIR        3u
#define ARTHA_RES_SOCKET     4u /* reserved for Step 4B */
#define ARTHA_RES_PROCESS    5u /* reserved for Step 4C */
#define ARTHA_RES_THREAD     6u /* reserved for Step 4D */

#define ARTHA_RES_BORROWED   0u
#define ARTHA_RES_OWNED      1u

#define ARTHA_STD_INPUT  0u
#define ARTHA_STD_OUTPUT 1u
#define ARTHA_STD_ERROR  2u

/* Matches #[repr(C)] struct Resource in artha.sys.types */
typedef struct ArthaResource {
    uint64_t raw;
    uint32_t kind;
    uint32_t flags;
} ArthaResource;

/* Metadata snapshot (matches #[repr(C)] struct RawStat in artha.fs) */
typedef struct ArthaStat {
    uint64_t size;
    int64_t  mtime_sec;
    int64_t  mtime_nsec;
    int64_t  atime_sec;
    int64_t  atime_nsec;
    int64_t  ctime_sec;
    int64_t  ctime_nsec;
    uint32_t mode;
    uint32_t file_type;
} ArthaStat;

/* UTC calendar breakdown (matches #[repr(C)] struct RawDateTime in artha.time) */
typedef struct ArthaDateTime {
    int32_t year;
    int32_t month;   /* 1..=12 */
    int32_t day;     /* 1..=31 */
    int32_t hour;    /* 0..=23 */
    int32_t minute;  /* 0..=59 */
    int32_t second;  /* 0..=59 */
    int32_t weekday; /* 0=Sunday..=6=Saturday */
    int32_t yearday; /* 1..=366 */
} ArthaDateTime;

/* Process spawn result */
typedef struct ArthaProcResult {
    int32_t exit_code;
    int32_t term_signal;
    int32_t timed_out;
    int32_t status; /* ARTHA_OK or ARTHA_ERR_* */
} ArthaProcResult;

/* Error & platform capability helpers */
int32_t artha_sys_errno_to_code(int err);
int32_t artha_sys_error_msg(int32_t code, uint8_t *buf, size_t cap, size_t *out_len);
int32_t artha_fs_is_windows(void);
uint8_t artha_fs_path_sep(void);

/* Portable native resource handle API (Step 4A) */
int32_t artha_res_is_valid(const ArthaResource *res);
int32_t artha_res_std_stream(uint32_t which, ArthaResource *out_res);
int32_t artha_res_from_posix_fd(int32_t fd, uint32_t kind, uint32_t owned, ArthaResource *out_res);
int32_t artha_res_open(const uint8_t *path, size_t path_len, uint32_t flags, uint32_t mode, ArthaResource *out_res);
int32_t artha_res_close(ArthaResource *res);
int64_t artha_res_read(const ArthaResource *res, uint8_t *buf, size_t len, int32_t *out_err);
int64_t artha_res_write(const ArthaResource *res, const uint8_t *buf, size_t len, int32_t *out_err);
int64_t artha_res_seek(const ArthaResource *res, int64_t offset, int32_t whence, int32_t *out_err);
int32_t artha_res_flush(const ArthaResource *res);
int32_t artha_res_truncate(const ArthaResource *res, uint64_t size);
int32_t artha_res_stat(const ArthaResource *res, ArthaStat *out);
int32_t artha_fs_mkstemp_res(const uint8_t *dir, size_t dir_len, const uint8_t *prefix, size_t p_len,
                             uint8_t *out_path, size_t cap, size_t *out_len, ArthaResource *out_res);
int32_t artha_fs_temp_dir(uint8_t *buf, size_t cap, size_t *out_len);
int32_t artha_dir_res_open(const uint8_t *path, size_t path_len, ArthaResource *out_res);
int32_t artha_dir_res_next(const ArthaResource *res, uint8_t *name_buf, size_t cap, size_t *out_len, uint32_t *out_type);
int32_t artha_dir_res_close(ArthaResource *res);

/* Legacy low-level POSIX FD / IO (kept for Linux net/proc compatibility) */
int32_t artha_fd_open(const uint8_t *path, size_t path_len, uint32_t flags, uint32_t mode, int32_t *out_fd);
int32_t artha_fd_close(int32_t fd);
int64_t artha_fd_read(int32_t fd, uint8_t *buf, size_t len, int32_t *out_err);
int64_t artha_fd_write(int32_t fd, const uint8_t *buf, size_t len, int32_t *out_err);
int64_t artha_fd_seek(int32_t fd, int64_t offset, int32_t whence, int32_t *out_err);
int32_t artha_fd_flush(int32_t fd);
int32_t artha_fd_truncate(int32_t fd, uint64_t size);
int32_t artha_fd_stat(int32_t fd, ArthaStat *out);

/* Filesystem */
int32_t artha_fs_exists(const uint8_t *path, size_t path_len, int32_t follow);
int32_t artha_fs_stat(const uint8_t *path, size_t path_len, int32_t follow, ArthaStat *out);
int32_t artha_fs_mkdir(const uint8_t *path, size_t path_len, uint32_t mode);
int32_t artha_fs_rmdir(const uint8_t *path, size_t path_len);
int32_t artha_fs_unlink(const uint8_t *path, size_t path_len);
int32_t artha_fs_rename(const uint8_t *old_p, size_t old_len, const uint8_t *new_p, size_t new_len);
int32_t artha_fs_symlink(const uint8_t *target, size_t t_len, const uint8_t *link_p, size_t l_len);
int32_t artha_fs_readlink(const uint8_t *path, size_t path_len, uint8_t *buf, size_t cap, size_t *out_len);
int32_t artha_fs_chmod(const uint8_t *path, size_t path_len, uint32_t mode);
int32_t artha_fs_realpath(const uint8_t *path, size_t path_len, uint8_t *buf, size_t cap, size_t *out_len);
int32_t artha_fs_getcwd(uint8_t *buf, size_t cap, size_t *out_len);
int32_t artha_fs_chdir(const uint8_t *path, size_t path_len);
int32_t artha_fs_mkstemp(const uint8_t *dir, size_t dir_len, const uint8_t *prefix, size_t p_len,
                         uint8_t *out_path, size_t cap, size_t *out_len, int32_t *out_fd);
int32_t artha_fs_mkdtemp(const uint8_t *dir, size_t dir_len, const uint8_t *prefix, size_t p_len,
                         uint8_t *out_path, size_t cap, size_t *out_len);
void   *artha_dir_open(const uint8_t *path, size_t path_len, int32_t *out_err);
int32_t artha_dir_next(void *dir, uint8_t *name_buf, size_t cap, size_t *out_len, uint32_t *out_type);
int32_t artha_dir_close(void *dir);

/* Time */
int32_t artha_time_monotonic_ns(uint64_t *out_ns);
int32_t artha_time_realtime_ns(int64_t *out_sec, int64_t *out_nsec);
int32_t artha_time_sleep_ns(uint64_t ns);
int32_t artha_time_epoch_to_utc(int64_t epoch_sec, ArthaDateTime *out);
int32_t artha_time_utc_to_epoch(const ArthaDateTime *dt, int64_t *out_sec);

/* Process & Environment */
int32_t artha_proc_args_count(void);
int32_t artha_proc_arg_at(int32_t index, uint8_t *buf, size_t cap, size_t *out_len);
int32_t artha_proc_getenv(const uint8_t *name, size_t n_len, uint8_t *buf, size_t cap, size_t *out_len);
int32_t artha_proc_setenv(const uint8_t *name, size_t n_len, const uint8_t *val, size_t v_len);
int32_t artha_proc_unsetenv(const uint8_t *name, size_t n_len);
int32_t artha_proc_pid(void);
int32_t artha_proc_spawn_res(
    const uint8_t *prog, size_t prog_len,
    const uint8_t *args_packed, size_t args_packed_len, int32_t argc,
    const uint8_t *cwd, size_t cwd_len,
    const uint8_t *env_packed, size_t env_packed_len, int32_t envc,
    int32_t capture_out, int32_t capture_err,
    int32_t *out_pid, ArthaResource *out_proc,
    ArthaResource *out_stdout, ArthaResource *out_stderr);
int32_t artha_proc_wait_res(const ArthaResource *proc, int32_t timeout_ms, ArthaProcResult *out);
int32_t artha_proc_kill_res(const ArthaResource *proc, int32_t sig, int32_t process_group);
int32_t artha_proc_close_res(ArthaResource *proc);
/* Reads stdout and stderr simultaneously without pipe-buffer deadlock.
 * Allocates buffers with malloc(); caller frees via artha_proc_free_buf(). */
int32_t artha_proc_drain_pipes(
    ArthaResource *out_res, ArthaResource *err_res,
    uint8_t **out_buf, size_t *out_len,
    uint8_t **err_buf, size_t *err_len);
void artha_proc_free_buf(uint8_t *buf);
int32_t artha_proc_spawn_simple(
    const uint8_t *prog, size_t prog_len,
    const uint8_t *args_packed, size_t args_packed_len, int32_t argc,
    const uint8_t *cwd, size_t cwd_len,
    const uint8_t *env_packed, size_t env_packed_len, int32_t envc,
    int32_t capture_out, int32_t capture_err,
    int32_t *out_pid, int32_t *out_stdout_fd, int32_t *out_stderr_fd);
int32_t artha_proc_wait(int32_t pid, int32_t timeout_ms, ArthaProcResult *out);
int32_t artha_proc_kill(int32_t pid, int32_t sig, int32_t process_group);
void    artha_proc_exit(int32_t code);

/* Portable native socket resource API (Step 4C — preserves full 64-bit Win32 SOCKET) */
int32_t artha_net_init(void);
void    artha_net_cleanup(void);
int32_t artha_net_res_close(ArthaResource *sock);
int32_t artha_net_res_tcp_listen(const uint8_t *host, size_t h_len, uint16_t port, int32_t backlog, ArthaResource *out_sock);
int32_t artha_net_res_tcp_accept(const ArthaResource *listen_sock, uint8_t *peer_buf, size_t peer_cap,
                                 size_t *out_peer_len, uint16_t *out_port, ArthaResource *out_sock);
int32_t artha_net_res_tcp_connect(const uint8_t *host, size_t h_len, uint16_t port, int32_t timeout_ms, ArthaResource *out_sock);
int32_t artha_net_res_udp_bind(const uint8_t *host, size_t h_len, uint16_t port, ArthaResource *out_sock);
int32_t artha_net_res_udp_connect(const ArthaResource *sock, const uint8_t *host, size_t h_len, uint16_t port);
int64_t artha_net_res_udp_send(const ArthaResource *sock, const uint8_t *buf, size_t len, int32_t *out_err);
int64_t artha_net_res_udp_recv(const ArthaResource *sock, uint8_t *buf, size_t len, int32_t *out_err);
int64_t artha_net_res_udp_sendto(const ArthaResource *sock, const uint8_t *buf, size_t len,
                                 const uint8_t *host, size_t h_len, uint16_t port, int32_t *out_err);
int64_t artha_net_res_udp_recvfrom(const ArthaResource *sock, uint8_t *buf, size_t len,
                                   uint8_t *peer_buf, size_t peer_cap, size_t *out_peer_len, uint16_t *out_port, int32_t *out_err);
int64_t artha_net_res_send(const ArthaResource *sock, const uint8_t *buf, size_t len, int32_t *out_err);
int64_t artha_net_res_recv(const ArthaResource *sock, uint8_t *buf, size_t len, int32_t *out_err);
int32_t artha_net_res_shutdown(const ArthaResource *sock, int32_t how);
int32_t artha_net_res_set_nonblocking(const ArthaResource *sock, int32_t nonblock);
int32_t artha_net_res_set_nodelay(const ArthaResource *sock, int32_t nodelay);
int32_t artha_net_res_set_timeout_ms(const ArthaResource *sock, int32_t is_recv, int32_t timeout_ms);
int32_t artha_net_res_local_addr(const ArthaResource *sock, uint8_t *buf, size_t cap, size_t *out_len, uint16_t *out_port);
int32_t artha_net_res_peer_addr(const ArthaResource *sock, uint8_t *buf, size_t cap, size_t *out_len, uint16_t *out_port);
int32_t artha_net_res_local_port(const ArthaResource *sock, uint16_t *out_port);
int32_t artha_net_res_poll(const ArthaResource *socks, const int32_t *events, int32_t *revents, int32_t count, int32_t timeout_ms);
int32_t artha_net_parse_ip(const uint8_t *text, size_t len, int32_t *out_is_v6, uint8_t *out_bytes, size_t cap, size_t *out_len);

/* Legacy POSIX int-fd networking (Linux compat; returns ARTHA_ERR_UNSUPPORTED on Windows) */
int32_t artha_net_tcp_listen(const uint8_t *host, size_t h_len, uint16_t port, int32_t backlog, int32_t *out_fd);
int32_t artha_net_tcp_accept(int32_t listen_fd, uint8_t *peer_buf, size_t peer_cap, size_t *out_peer_len, uint16_t *out_port, int32_t *out_fd);
int32_t artha_net_tcp_connect(const uint8_t *host, size_t h_len, uint16_t port, int32_t timeout_ms, int32_t *out_fd);
int32_t artha_net_udp_bind(const uint8_t *host, size_t h_len, uint16_t port, int32_t *out_fd);
int64_t artha_net_udp_sendto(int32_t fd, const uint8_t *buf, size_t len,
                             const uint8_t *host, size_t h_len, uint16_t port, int32_t *out_err);
int64_t artha_net_udp_recvfrom(int32_t fd, uint8_t *buf, size_t len,
                               uint8_t *peer_buf, size_t peer_cap, size_t *out_peer_len, uint16_t *out_port, int32_t *out_err);
int64_t artha_net_send(int32_t fd, const uint8_t *buf, size_t len, int32_t *out_err);
int64_t artha_net_recv(int32_t fd, uint8_t *buf, size_t len, int32_t *out_err);
int32_t artha_net_shutdown(int32_t fd, int32_t how);
int32_t artha_net_set_nonblocking(int32_t fd, int32_t nonblock);
int32_t artha_net_set_nodelay(int32_t fd, int32_t nodelay);
int32_t artha_net_set_timeout_ms(int32_t fd, int32_t is_recv, int32_t timeout_ms);
int32_t artha_net_local_port(int32_t fd, uint16_t *out_port);
int32_t artha_net_resolve(const uint8_t *host, size_t h_len, int32_t prefer_v6,
                          uint8_t *out_buf, size_t cap, size_t *out_len);
int32_t artha_net_poll(int32_t *fds, int32_t *events, int32_t *revents, int32_t count, int32_t timeout_ms);

/* Threading, sync & atomics */
void   *artha_thread_spawn(void *fn_ptr, void *arg, int32_t *out_err);
int32_t artha_thread_join(void *handle);
uint64_t artha_thread_id(void);
void   *artha_mutex_new(void);
void    artha_mutex_lock(void *m);
int32_t artha_mutex_trylock(void *m);
void    artha_mutex_unlock(void *m);
void    artha_mutex_free(void *m);
void   *artha_rwlock_new(void);
void    artha_rwlock_rdlock(void *rw);
void    artha_rwlock_wrlock(void *rw);
void    artha_rwlock_unlock(void *rw);
void    artha_rwlock_free(void *rw);
void   *artha_cond_new(void);
void    artha_cond_wait(void *cv, void *m);
int32_t artha_cond_wait_timeout_ns(void *cv, void *m, uint64_t timeout_ns);
void    artha_cond_signal(void *cv);
void    artha_cond_broadcast(void *cv);
void    artha_cond_free(void *cv);
int32_t artha_tls_create(uint32_t *out_key);
void   *artha_tls_get(uint32_t key);
int32_t artha_tls_set(uint32_t key, void *val);
int32_t artha_tls_delete(uint32_t key);

uint64_t artha_atomic_load_u64(const uint64_t *p, int32_t order);
void     artha_atomic_store_u64(uint64_t *p, uint64_t v, int32_t order);
uint64_t artha_atomic_fetch_add_u64(uint64_t *p, uint64_t v, int32_t order);
uint64_t artha_atomic_fetch_sub_u64(uint64_t *p, uint64_t v, int32_t order);
int32_t  artha_atomic_cas_u64(uint64_t *p, uint64_t *expected, uint64_t desired, int32_t succ_ord, int32_t fail_ord);

#ifdef __cplusplus
}
#endif

#endif /* ARTHA_SYS_H */
