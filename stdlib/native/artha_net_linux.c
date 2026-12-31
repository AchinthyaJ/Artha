/*
 * Artha Standard Library — Linux Networking Native Shim (artha_net_linux.c)
 *
 * Implements portable ArthaResource(ARTHA_RES_SOCKET) and legacy int-fd
 * networking APIs of artha_sys.h on Linux (glibc / x86_64).
 * Zero dependency on artha_fs_linux.c or artha_sys_linux.c (no pthread link).
 * MSG_NOSIGNAL prevents SIGPIPE; SOCK_CLOEXEC prevents fd inheritance;
 * MSG_TRUNC detects truncated UDP datagrams explicitly.
 */

#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif

#include "artha_sys.h"

#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <netdb.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <sys/types.h>
#include <unistd.h>

static int32_t net_errno_to_code(int err) {
    switch (err) {
        case 0: return ARTHA_OK;
        case EINVAL: case ENAMETOOLONG: return ARTHA_ERR_INVALID;
        case ENOENT: return ARTHA_ERR_NOT_FOUND;
        case EACCES: case EPERM: return ARTHA_ERR_PERM;
        case EAGAIN:
#if EWOULDBLOCK != EAGAIN
        case EWOULDBLOCK:
#endif
            return ARTHA_ERR_WOULD_BLOCK;
        case ETIMEDOUT: return ARTHA_ERR_TIMEOUT;
        case EINTR: return ARTHA_ERR_INTERRUPTED;
        case EPIPE: return ARTHA_ERR_PIPE;
        case ECONNREFUSED: return ARTHA_ERR_CONN_REFUSED;
        case ECONNRESET: case ECONNABORTED: case ENETRESET: return ARTHA_ERR_CONN_RESET;
        case EADDRINUSE: return ARTHA_ERR_ADDR_IN_USE;
        case EMSGSIZE: return ARTHA_ERR_TOO_LARGE;
        case ENOMEM: return ARTHA_ERR_OOM;
        case ENOSYS: case EOPNOTSUPP: case EAFNOSUPPORT: return ARTHA_ERR_UNSUPPORTED;
        case EBADF: case ENOTSOCK: return ARTHA_ERR_INVALID;
        default: return ARTHA_ERR_IO;
    }
}

static char *dup_cstr_checked(const uint8_t *src, size_t len, int32_t *out_err) {
    if ((!src && len > 0) || len > 255u) {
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

static void reset_sock_res(ArthaResource *res) {
    if (!res) return;
    res->raw = ARTHA_INVALID_HANDLE_VALUE;
    res->kind = ARTHA_RES_NONE;
    res->flags = ARTHA_RES_BORROWED;
}

static int sock_res_to_fd(const ArthaResource *res, int *out_fd) {
    if (!res || !out_fd) return 0;
    if (res->kind != ARTHA_RES_SOCKET || res->raw == ARTHA_INVALID_HANDLE_VALUE) return 0;
    if (res->raw > (uint64_t)INT_MAX) return 0;
    *out_fd = (int)res->raw;
    return 1;
}

static void fd_to_sock_res(int fd, ArthaResource *out_res) {
    out_res->raw = (uint64_t)(uint32_t)fd;
    out_res->kind = ARTHA_RES_SOCKET;
    out_res->flags = ARTHA_RES_OWNED;
}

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
    if (!inet_ntop(sa->sa_family, src, tmp, sizeof(tmp))) return net_errno_to_code(errno);
    if (out_len) return copy_out_bytes(tmp, strlen(tmp), buf, cap, out_len);
    return ARTHA_OK;
}

static int resolve_one(const uint8_t *host, size_t h_len, uint16_t port, int socktype, int passive, struct addrinfo **out_res) {
    int32_t err = ARTHA_OK;
    char *chost = NULL;
    if (h_len > 0) {
        chost = dup_cstr_checked(host, h_len, &err);
        if (!chost) return err;
    } else if (!passive) {
        return ARTHA_ERR_INVALID;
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
    if (rc != 0 || !*out_res) return ARTHA_ERR_DNS;
    return ARTHA_OK;
}

/* ---- Initialization (no-op on Linux POSIX sockets) ---- */

int32_t artha_net_init(void) {
    return ARTHA_OK;
}

void artha_net_cleanup(void) {
}

/* ---- Portable ArthaResource(ARTHA_RES_SOCKET) API ---- */

int32_t artha_net_res_close(ArthaResource *sock) {
    if (!sock) return ARTHA_ERR_INVALID;
    if (sock->kind == ARTHA_RES_NONE && sock->raw == ARTHA_INVALID_HANDLE_VALUE) {
        reset_sock_res(sock);
        return ARTHA_OK;
    }
    if (sock->kind != ARTHA_RES_SOCKET) {
        return ARTHA_ERR_INVALID;
    }
    if ((sock->flags & ARTHA_RES_OWNED) == 0u || sock->raw == ARTHA_INVALID_HANDLE_VALUE) {
        reset_sock_res(sock);
        return ARTHA_OK;
    }
    int fd = -1;
    if (!sock_res_to_fd(sock, &fd)) {
        reset_sock_res(sock);
        return ARTHA_ERR_INVALID;
    }
    reset_sock_res(sock);
    return (close(fd) == 0) ? ARTHA_OK : net_errno_to_code(errno);
}

int32_t artha_net_res_tcp_listen(const uint8_t *host, size_t h_len, uint16_t port, int32_t backlog, ArthaResource *out_sock) {
    if (!out_sock) return ARTHA_ERR_INVALID;
    reset_sock_res(out_sock);
    int32_t fd = -1;
    int32_t rc = artha_net_tcp_listen(host, h_len, port, backlog, &fd);
    if (rc != ARTHA_OK) return rc;
    fd_to_sock_res(fd, out_sock);
    return ARTHA_OK;
}

int32_t artha_net_res_tcp_accept(const ArthaResource *listen_sock, uint8_t *peer_buf, size_t peer_cap,
                                 size_t *out_peer_len, uint16_t *out_port, ArthaResource *out_sock) {
    if (!out_sock) return ARTHA_ERR_INVALID;
    reset_sock_res(out_sock);
    int lfd = -1;
    if (!sock_res_to_fd(listen_sock, &lfd)) return ARTHA_ERR_INVALID;
    int32_t cfd = -1;
    int32_t rc = artha_net_tcp_accept(lfd, peer_buf, peer_cap, out_peer_len, out_port, &cfd);
    if (rc != ARTHA_OK) return rc;
    fd_to_sock_res(cfd, out_sock);
    return ARTHA_OK;
}

int32_t artha_net_res_tcp_connect(const uint8_t *host, size_t h_len, uint16_t port, int32_t timeout_ms, ArthaResource *out_sock) {
    if (!out_sock) return ARTHA_ERR_INVALID;
    reset_sock_res(out_sock);
    if (timeout_ms < 0) return ARTHA_ERR_INVALID;
    int32_t fd = -1;
    int32_t rc = artha_net_tcp_connect(host, h_len, port, timeout_ms, &fd);
    if (rc != ARTHA_OK) return rc;
    fd_to_sock_res(fd, out_sock);
    return ARTHA_OK;
}

int32_t artha_net_res_udp_bind(const uint8_t *host, size_t h_len, uint16_t port, ArthaResource *out_sock) {
    if (!out_sock) return ARTHA_ERR_INVALID;
    reset_sock_res(out_sock);
    int32_t fd = -1;
    int32_t rc = artha_net_udp_bind(host, h_len, port, &fd);
    if (rc != ARTHA_OK) return rc;
    fd_to_sock_res(fd, out_sock);
    return ARTHA_OK;
}

int32_t artha_net_res_udp_connect(const ArthaResource *sock, const uint8_t *host, size_t h_len, uint16_t port) {
    int fd = -1;
    if (!sock_res_to_fd(sock, &fd) || h_len == 0) return ARTHA_ERR_INVALID;
    struct addrinfo *res = NULL;
    int rc = resolve_one(host, h_len, port, SOCK_DGRAM, 0, &res);
    if (rc != ARTHA_OK) return rc;
    int last_err = ARTHA_ERR_CONN_REFUSED;
    for (struct addrinfo *ai = res; ai != NULL; ai = ai->ai_next) {
        if (connect(fd, ai->ai_addr, ai->ai_addrlen) == 0) {
            freeaddrinfo(res);
            return ARTHA_OK;
        }
        last_err = net_errno_to_code(errno);
    }
    freeaddrinfo(res);
    return last_err;
}

int64_t artha_net_res_udp_send(const ArthaResource *sock, const uint8_t *buf, size_t len, int32_t *out_err) {
    int fd = -1;
    if (!sock_res_to_fd(sock, &fd) || (len > 0 && !buf)) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return -1;
    }
    if (out_err) *out_err = ARTHA_OK;
    if (len > (size_t)INT_MAX) {
        if (out_err) *out_err = ARTHA_ERR_TOO_LARGE;
        return -1;
    }
    ssize_t n;
    do {
        n = send(fd, buf, len, MSG_NOSIGNAL);
    } while (n < 0 && errno == EINTR);
    if (n < 0) {
        if (out_err) *out_err = net_errno_to_code(errno);
        return -1;
    }
    return (int64_t)n;
}

int64_t artha_net_res_udp_recv(const ArthaResource *sock, uint8_t *buf, size_t len, int32_t *out_err) {
    int fd = -1;
    if (!sock_res_to_fd(sock, &fd) || (len > 0 && !buf)) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return -1;
    }
    if (out_err) *out_err = ARTHA_OK;
    if (len > (size_t)INT_MAX) {
        if (out_err) *out_err = ARTHA_ERR_TOO_LARGE;
        return -1;
    }
    ssize_t n;
    do {
        n = recv(fd, buf, len, MSG_TRUNC);
    } while (n < 0 && errno == EINTR);
    if (n < 0) {
        if (out_err) *out_err = net_errno_to_code(errno);
        return -1;
    }
    if ((size_t)n > len) {
        if (out_err) *out_err = ARTHA_ERR_TOO_LARGE;
        return -1;
    }
    return (int64_t)n;
}

int64_t artha_net_res_udp_sendto(const ArthaResource *sock, const uint8_t *buf, size_t len,
                                 const uint8_t *host, size_t h_len, uint16_t port, int32_t *out_err) {
    int fd = -1;
    if (!sock_res_to_fd(sock, &fd) || (len > 0 && !buf)) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return -1;
    }
    if (len > (size_t)INT_MAX) {
        if (out_err) *out_err = ARTHA_ERR_TOO_LARGE;
        return -1;
    }
    return artha_net_udp_sendto(fd, buf, len, host, h_len, port, out_err);
}

int64_t artha_net_res_udp_recvfrom(const ArthaResource *sock, uint8_t *buf, size_t len,
                                   uint8_t *peer_buf, size_t peer_cap, size_t *out_peer_len,
                                   uint16_t *out_port, int32_t *out_err) {
    int fd = -1;
    if (!sock_res_to_fd(sock, &fd) || (len > 0 && !buf)) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return -1;
    }
    if (len > (size_t)INT_MAX) {
        if (out_err) *out_err = ARTHA_ERR_TOO_LARGE;
        return -1;
    }
    if (out_err) *out_err = ARTHA_OK;
    struct sockaddr_storage ss;
    socklen_t slen = sizeof(ss);
    ssize_t n;
    do {
        n = recvfrom(fd, buf, len, MSG_TRUNC, (struct sockaddr *)&ss, &slen);
    } while (n < 0 && errno == EINTR);
    if (n < 0) {
        if (out_err) *out_err = net_errno_to_code(errno);
        return -1;
    }
    if ((size_t)n > len) {
        if (out_err) *out_err = ARTHA_ERR_TOO_LARGE;
        return -1;
    }
    if (peer_buf && out_peer_len) {
        (void)format_sockaddr_ip((struct sockaddr *)&ss, peer_buf, peer_cap, out_peer_len, out_port);
    } else if (out_port) {
        (void)format_sockaddr_ip((struct sockaddr *)&ss, NULL, 0, NULL, out_port);
    }
    return (int64_t)n;
}

int64_t artha_net_res_send(const ArthaResource *sock, const uint8_t *buf, size_t len, int32_t *out_err) {
    int fd = -1;
    if (!sock_res_to_fd(sock, &fd) || (len > 0 && !buf)) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return -1;
    }
    if (len > (size_t)INT_MAX) len = (size_t)INT_MAX;
    return artha_net_send(fd, buf, len, out_err);
}

int64_t artha_net_res_recv(const ArthaResource *sock, uint8_t *buf, size_t len, int32_t *out_err) {
    int fd = -1;
    if (!sock_res_to_fd(sock, &fd) || (len > 0 && !buf)) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return -1;
    }
    if (len > (size_t)INT_MAX) len = (size_t)INT_MAX;
    return artha_net_recv(fd, buf, len, out_err);
}

int32_t artha_net_res_shutdown(const ArthaResource *sock, int32_t how) {
    int fd = -1;
    if (!sock_res_to_fd(sock, &fd)) return ARTHA_ERR_INVALID;
    return artha_net_shutdown(fd, how);
}

int32_t artha_net_res_set_nonblocking(const ArthaResource *sock, int32_t nonblock) {
    int fd = -1;
    if (!sock_res_to_fd(sock, &fd)) return ARTHA_ERR_INVALID;
    return artha_net_set_nonblocking(fd, nonblock);
}

int32_t artha_net_res_set_nodelay(const ArthaResource *sock, int32_t nodelay) {
    int fd = -1;
    if (!sock_res_to_fd(sock, &fd)) return ARTHA_ERR_INVALID;
    return artha_net_set_nodelay(fd, nodelay);
}

int32_t artha_net_res_set_timeout_ms(const ArthaResource *sock, int32_t is_recv, int32_t timeout_ms) {
    int fd = -1;
    if (!sock_res_to_fd(sock, &fd) || timeout_ms < 0) return ARTHA_ERR_INVALID;
    return artha_net_set_timeout_ms(fd, is_recv, timeout_ms);
}

int32_t artha_net_res_local_addr(const ArthaResource *sock, uint8_t *buf, size_t cap, size_t *out_len, uint16_t *out_port) {
    int fd = -1;
    if (!sock_res_to_fd(sock, &fd)) return ARTHA_ERR_INVALID;
    struct sockaddr_storage ss;
    socklen_t slen = sizeof(ss);
    if (getsockname(fd, (struct sockaddr *)&ss, &slen) != 0) return net_errno_to_code(errno);
    return format_sockaddr_ip((struct sockaddr *)&ss, buf, cap, out_len, out_port);
}

int32_t artha_net_res_peer_addr(const ArthaResource *sock, uint8_t *buf, size_t cap, size_t *out_len, uint16_t *out_port) {
    int fd = -1;
    if (!sock_res_to_fd(sock, &fd)) return ARTHA_ERR_INVALID;
    struct sockaddr_storage ss;
    socklen_t slen = sizeof(ss);
    if (getpeername(fd, (struct sockaddr *)&ss, &slen) != 0) return net_errno_to_code(errno);
    return format_sockaddr_ip((struct sockaddr *)&ss, buf, cap, out_len, out_port);
}

int32_t artha_net_res_local_port(const ArthaResource *sock, uint16_t *out_port) {
    int fd = -1;
    if (!sock_res_to_fd(sock, &fd) || !out_port) return ARTHA_ERR_INVALID;
    return artha_net_local_port(fd, out_port);
}

int32_t artha_net_res_poll(const ArthaResource *socks, const int32_t *events, int32_t *revents, int32_t count, int32_t timeout_ms) {
    if (count < 0 || count > 65536 || timeout_ms < -1 || (count > 0 && (!socks || !events || !revents))) {
        return ARTHA_ERR_INVALID;
    }
    if (count == 0) return 0;
    struct pollfd *pfds = (struct pollfd *)calloc((size_t)count, sizeof(struct pollfd));
    if (!pfds) return ARTHA_ERR_OOM;
    for (int32_t i = 0; i < count; i++) {
        int fd = -1;
        if (!sock_res_to_fd(&socks[i], &fd)) {
            free(pfds);
            return ARTHA_ERR_INVALID;
        }
        pfds[i].fd = fd;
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
        return net_errno_to_code(saved);
    }
    for (int32_t i = 0; i < count; i++) {
        int32_t rv = 0;
        if (pfds[i].revents & POLLIN) rv |= 1;
        if (pfds[i].revents & POLLOUT) rv |= 2;
        if (pfds[i].revents & (POLLERR | POLLNVAL)) rv |= 4;
        if (pfds[i].revents & POLLHUP) rv |= 8;
        revents[i] = rv;
    }
    free(pfds);
    return rc;
}

int32_t artha_net_parse_ip(const uint8_t *text, size_t len, int32_t *out_is_v6,
                           uint8_t *out_bytes, size_t cap, size_t *out_len) {
    if (!text || len == 0 || len >= 64u || !out_is_v6 || !out_len) return ARTHA_ERR_INVALID;
    char tmp[64];
    for (size_t i = 0; i < len; i++) {
        if (text[i] == 0) return ARTHA_ERR_INVALID;
        tmp[i] = (char)text[i];
    }
    tmp[len] = '\0';

    struct in_addr v4;
    if (inet_pton(AF_INET, tmp, &v4) == 1) {
        *out_is_v6 = 0;
        return copy_out_bytes(&v4, 4u, out_bytes, cap, out_len);
    }
    struct in6_addr v6;
    if (inet_pton(AF_INET6, tmp, &v6) == 1) {
        *out_is_v6 = 1;
        return copy_out_bytes(&v6, 16u, out_bytes, cap, out_len);
    }
    return ARTHA_ERR_INVALID;
}

/* ---- Legacy POSIX int-fd API (Linux backward compatibility) ---- */

int32_t artha_net_tcp_listen(const uint8_t *host, size_t h_len, uint16_t port, int32_t backlog, int32_t *out_fd) {
    if (!out_fd) return ARTHA_ERR_INVALID;
    struct addrinfo *res = NULL;
    int rc = resolve_one(host, h_len, port, SOCK_STREAM, 1, &res);
    if (rc != ARTHA_OK) return rc;
    int last_err = ARTHA_ERR_IO;
    for (struct addrinfo *ai = res; ai != NULL; ai = ai->ai_next) {
        int fd = socket(ai->ai_family, ai->ai_socktype | SOCK_CLOEXEC, ai->ai_protocol);
        if (fd < 0) { last_err = net_errno_to_code(errno); continue; }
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
        last_err = net_errno_to_code(errno);
        close(fd);
    }
    freeaddrinfo(res);
    return last_err;
}

int32_t artha_net_tcp_accept(int32_t listen_fd, uint8_t *peer_buf, size_t peer_cap,
                             size_t *out_peer_len, uint16_t *out_port, int32_t *out_fd) {
    if (!out_fd) return ARTHA_ERR_INVALID;
    struct sockaddr_storage ss;
    socklen_t slen = sizeof(ss);
    int cfd;
    do {
        cfd = accept4(listen_fd, (struct sockaddr *)&ss, &slen, SOCK_CLOEXEC);
    } while (cfd < 0 && errno == EINTR);
    if (cfd < 0) return net_errno_to_code(errno);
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
        if (fd < 0) { last_err = net_errno_to_code(errno); continue; }
        int crc = connect(fd, ai->ai_addr, ai->ai_addrlen);
        if (crc == 0) {
            if (timeout_ms > 0) (void)artha_net_set_nonblocking(fd, 0);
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
                    (void)artha_net_set_nonblocking(fd, 0);
                    freeaddrinfo(res);
                    *out_fd = fd;
                    return ARTHA_OK;
                }
                last_err = net_errno_to_code(so_err);
            } else if (prc == 0) {
                last_err = ARTHA_ERR_TIMEOUT;
            } else {
                last_err = net_errno_to_code(errno);
            }
        } else {
            last_err = net_errno_to_code(errno);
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
        if (fd < 0) { last_err = net_errno_to_code(errno); continue; }
        int one = 1;
        setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &one, sizeof(one));
        if (bind(fd, ai->ai_addr, ai->ai_addrlen) == 0) {
            freeaddrinfo(res);
            *out_fd = fd;
            return ARTHA_OK;
        }
        last_err = net_errno_to_code(errno);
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
    if (n < 0) { if (out_err) *out_err = net_errno_to_code(saved); return -1; }
    return (int64_t)n;
}

int64_t artha_net_udp_recvfrom(int32_t fd, uint8_t *buf, size_t len,
                               uint8_t *peer_buf, size_t peer_cap, size_t *out_peer_len,
                               uint16_t *out_port, int32_t *out_err) {
    if (out_err) *out_err = ARTHA_OK;
    struct sockaddr_storage ss;
    socklen_t slen = sizeof(ss);
    ssize_t n;
    do {
        n = recvfrom(fd, buf, len, MSG_TRUNC, (struct sockaddr *)&ss, &slen);
    } while (n < 0 && errno == EINTR);
    if (n < 0) { if (out_err) *out_err = net_errno_to_code(errno); return -1; }
    if ((size_t)n > len) {
        if (out_err) *out_err = ARTHA_ERR_TOO_LARGE;
        return -1;
    }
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
    if (n < 0) { if (out_err) *out_err = net_errno_to_code(errno); return -1; }
    return (int64_t)n;
}

int64_t artha_net_recv(int32_t fd, uint8_t *buf, size_t len, int32_t *out_err) {
    if (out_err) *out_err = ARTHA_OK;
    if (len == 0) return 0;
    ssize_t n;
    do {
        n = recv(fd, buf, len, 0);
    } while (n < 0 && errno == EINTR);
    if (n < 0) { if (out_err) *out_err = net_errno_to_code(errno); return -1; }
    return (int64_t)n;
}

int32_t artha_net_shutdown(int32_t fd, int32_t how) {
    int h = (how == 0) ? SHUT_RD : (how == 1) ? SHUT_WR : SHUT_RDWR;
    return (shutdown(fd, h) == 0) ? ARTHA_OK : net_errno_to_code(errno);
}

int32_t artha_net_set_nonblocking(int32_t fd, int32_t nonblock) {
    int fl = fcntl(fd, F_GETFL, 0);
    if (fl < 0) return net_errno_to_code(errno);
    fl = nonblock ? (fl | O_NONBLOCK) : (fl & ~O_NONBLOCK);
    return (fcntl(fd, F_SETFL, fl) == 0) ? ARTHA_OK : net_errno_to_code(errno);
}

int32_t artha_net_set_nodelay(int32_t fd, int32_t nodelay) {
    int v = nodelay ? 1 : 0;
    return (setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &v, sizeof(v)) == 0)
        ? ARTHA_OK : net_errno_to_code(errno);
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
        ? ARTHA_OK : net_errno_to_code(errno);
}

int32_t artha_net_local_port(int32_t fd, uint16_t *out_port) {
    if (!out_port) return ARTHA_ERR_INVALID;
    struct sockaddr_storage ss;
    socklen_t slen = sizeof(ss);
    if (getsockname(fd, (struct sockaddr *)&ss, &slen) != 0) return net_errno_to_code(errno);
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
    if (count < 0 || count > 65536 || timeout_ms < -1 || (count > 0 && (!fds || !events || !revents))) {
        return ARTHA_ERR_INVALID;
    }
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
        return net_errno_to_code(saved);
    }
    for (int32_t i = 0; i < count; i++) {
        int32_t rv = 0;
        if (pfds[i].revents & POLLIN) rv |= 1;
        if (pfds[i].revents & POLLOUT) rv |= 2;
        if (pfds[i].revents & (POLLERR | POLLNVAL)) rv |= 4;
        if (pfds[i].revents & POLLHUP) rv |= 8;
        revents[i] = rv;
    }
    free(pfds);
    return rc;
}
