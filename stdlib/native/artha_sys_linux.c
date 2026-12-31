/*
 * Artha Standard Library — Linux POSIX Native Shim (artha_sys_linux.c)
 *
 * Implements time, process, networking, threading, sync, and atomic APIs of
 * artha_sys.h on Linux (glibc / x86_64). Filesystem, directory, and portable
 * ArthaResource handle APIs live in stdlib/native/artha_fs_linux.c.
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

static int32_t sys_errno_local(int err) {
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

#define artha_sys_errno_to_code sys_errno_local

/* Time, environment, and process APIs live in stdlib/native/artha_proc_linux.c. */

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
