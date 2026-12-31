/*
 * Artha Standard Library — Windows Winsock2 Native Shim (artha_net_windows.c)
 *
 * Implements portable ArthaResource(ARTHA_RES_SOCKET) networking APIs of
 * artha_sys.h on Windows x86_64 using Winsock2 (ws2_32).
 *
 * Key invariants:
 *   - Full 64-bit Win32 SOCKET values are stored verbatim in ArthaResource.raw
 *     (never truncated to int32_t).
 *   - Thread-safe refcounted WSAStartup(2.2)/WSACleanup() guarded by SRWLOCK.
 *     Every live socket holds 1 ref (acquired before WSASocketW, released in
 *     artha_net_res_close AFTER closesocket), so WSACleanup can never
 *     invalidate live sockets.
 *   - Sockets are created with WSA_FLAG_NO_HANDLE_INHERIT so child processes
 *     never accidentally inherit them.
 *   - Listeners and UDP binds set SO_EXCLUSIVEADDRUSE to avoid port hijacking.
 *   - Non-blocking TCP connect waits via WSAPoll(POLLOUT) and ALWAYS verifies
 *     getsockopt(SO_ERROR) before reporting success.
 *   - Truncated UDP datagrams (WSAEMSGSIZE) map explicitly to ARTHA_ERR_TOO_LARGE.
 *   - Legacy POSIX int-fd artha_net_* functions explicitly return ARTHA_ERR_UNSUPPORTED.
 */

#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif

#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>

#include "artha_sys.h"

#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* ---- Thread-safe refcounted Winsock2 lifecycle ---- */

static SRWLOCK g_wsa_lock = SRWLOCK_INIT;
static uint64_t g_wsa_refs = 0u;

static int32_t wsa_err_to_code(int err) {
    switch (err) {
        case 0: return ARTHA_OK;
        case WSAEINVAL: case WSAEFAULT: case WSAENOTSOCK: case WSAEBADF:
            return ARTHA_ERR_INVALID;
        case WSAEACCES: return ARTHA_ERR_PERM;
        case WSAEWOULDBLOCK: return ARTHA_ERR_WOULD_BLOCK;
        case WSAETIMEDOUT: return ARTHA_ERR_TIMEOUT;
        case WSAEINTR: return ARTHA_ERR_INTERRUPTED;
        case WSAECONNREFUSED: return ARTHA_ERR_CONN_REFUSED;
        case WSAECONNRESET: case WSAECONNABORTED: case WSAENETRESET:
            return ARTHA_ERR_CONN_RESET;
        case WSAESHUTDOWN: return ARTHA_ERR_PIPE;
        case WSAEADDRINUSE: return ARTHA_ERR_ADDR_IN_USE;
        case WSAEMSGSIZE: return ARTHA_ERR_TOO_LARGE;
        case WSA_NOT_ENOUGH_MEMORY: case WSAENOBUFS: return ARTHA_ERR_OOM;
        case WSAEOPNOTSUPP: case WSAEAFNOSUPPORT: case WSAEPROTONOSUPPORT:
            return ARTHA_ERR_UNSUPPORTED;
        case WSAHOST_NOT_FOUND: case WSATRY_AGAIN: case WSANO_RECOVERY: case WSANO_DATA:
            return ARTHA_ERR_DNS;
        default: return ARTHA_ERR_IO;
    }
}

static int32_t wsa_acquire(void) {
    int32_t rc = ARTHA_OK;
    AcquireSRWLockExclusive(&g_wsa_lock);
    if (g_wsa_refs == 0u) {
        WSADATA wsa;
        int err = WSAStartup(MAKEWORD(2, 2), &wsa);
        if (err != 0) {
            rc = wsa_err_to_code(err);
        } else {
            g_wsa_refs = 1u;
        }
    } else if (g_wsa_refs == UINT64_MAX) {
        rc = ARTHA_ERR_OOM;
    } else {
        g_wsa_refs++;
    }
    ReleaseSRWLockExclusive(&g_wsa_lock);
    return rc;
}

static void wsa_release(void) {
    int do_cleanup = 0;
    AcquireSRWLockExclusive(&g_wsa_lock);
    if (g_wsa_refs > 0u) {
        g_wsa_refs--;
        if (g_wsa_refs == 0u) do_cleanup = 1;
    }
    ReleaseSRWLockExclusive(&g_wsa_lock);
    if (do_cleanup) {
        WSACleanup();
    }
}

/* ---- Helpers ---- */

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

static int sock_res_to_socket(const ArthaResource *res, SOCKET *out_sock) {
    if (!res || !out_sock) return 0;
    if (res->kind != ARTHA_RES_SOCKET || res->raw == ARTHA_INVALID_HANDLE_VALUE) return 0;
    SOCKET s = (SOCKET)res->raw;
    if (s == INVALID_SOCKET) return 0;
    *out_sock = s;
    return 1;
}

static void socket_to_sock_res(SOCKET s, ArthaResource *out_res) {
    out_res->raw = (uint64_t)s;
    out_res->kind = ARTHA_RES_SOCKET;
    out_res->flags = ARTHA_RES_OWNED;
}

static SOCKET create_noninheritable_socket(int family, int socktype, int protocol) {
    DWORD flags = WSA_FLAG_OVERLAPPED;
#ifdef WSA_FLAG_NO_HANDLE_INHERIT
    flags |= WSA_FLAG_NO_HANDLE_INHERIT;
#endif
    SOCKET s = WSASocketW(family, socktype, protocol, NULL, 0, flags);
    if (s == INVALID_SOCKET) {
        return INVALID_SOCKET;
    }
    /* Defense-in-depth: clear HANDLE_FLAG_INHERIT if the socket is an IFS handle. */
    (void)SetHandleInformation((HANDLE)s, HANDLE_FLAG_INHERIT, 0);
    return s;
}

static int32_t format_sockaddr_ip(const struct sockaddr *sa, uint8_t *buf, size_t cap,
                                  size_t *out_len, uint16_t *out_port) {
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
    if (!inet_ntop(sa->sa_family, (void *)src, tmp, (DWORD)sizeof(tmp))) {
        return wsa_err_to_code(WSAGetLastError());
    }
    if (out_len) return copy_out_bytes(tmp, strlen(tmp), buf, cap, out_len);
    return ARTHA_OK;
}

static int32_t resolve_one(const uint8_t *host, size_t h_len, uint16_t port,
                           int socktype, int passive, struct addrinfo **out_res) {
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

static int32_t set_nonblock_raw(SOCKET s, int32_t nonblock) {
    u_long mode = nonblock ? 1UL : 0UL;
    if (ioctlsocket(s, FIONBIO, &mode) == SOCKET_ERROR) {
        return wsa_err_to_code(WSAGetLastError());
    }
    return ARTHA_OK;
}

/* ---- Public initialization & cleanup ---- */

int32_t artha_net_init(void) {
    return wsa_acquire();
}

void artha_net_cleanup(void) {
    wsa_release();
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
    SOCKET s = (SOCKET)sock->raw;
    reset_sock_res(sock);
    if (s == INVALID_SOCKET) {
        wsa_release();
        return ARTHA_OK;
    }
    int rc = closesocket(s);
    int werr = (rc == SOCKET_ERROR) ? WSAGetLastError() : 0;
    /* Release Winsock ref strictly AFTER closesocket finishes. */
    wsa_release();
    return (rc == 0) ? ARTHA_OK : wsa_err_to_code(werr);
}

int32_t artha_net_res_tcp_listen(const uint8_t *host, size_t h_len, uint16_t port,
                                 int32_t backlog, ArthaResource *out_sock) {
    if (!out_sock) return ARTHA_ERR_INVALID;
    reset_sock_res(out_sock);
    int32_t wrc = wsa_acquire();
    if (wrc != ARTHA_OK) return wrc;

    struct addrinfo *res = NULL;
    int32_t rc = resolve_one(host, h_len, port, SOCK_STREAM, 1, &res);
    if (rc != ARTHA_OK) {
        wsa_release();
        return rc;
    }

    int32_t last_err = ARTHA_ERR_IO;
    for (struct addrinfo *ai = res; ai != NULL; ai = ai->ai_next) {
        SOCKET s = create_noninheritable_socket(ai->ai_family, ai->ai_socktype, ai->ai_protocol);
        if (s == INVALID_SOCKET) {
            last_err = wsa_err_to_code(WSAGetLastError());
            continue;
        }
        BOOL excl = TRUE;
        (void)setsockopt(s, SOL_SOCKET, SO_EXCLUSIVEADDRUSE, (const char *)&excl, (int)sizeof(excl));
        if (ai->ai_family == AF_INET6 && h_len == 0) {
            DWORD zero = 0;
            (void)setsockopt(s, IPPROTO_IPV6, IPV6_V6ONLY, (const char *)&zero, (int)sizeof(zero));
        }
        if (bind(s, ai->ai_addr, (int)ai->ai_addrlen) == 0 &&
            listen(s, backlog > 0 ? backlog : 128) == 0) {
            freeaddrinfo(res);
            socket_to_sock_res(s, out_sock);
            return ARTHA_OK;
        }
        last_err = wsa_err_to_code(WSAGetLastError());
        closesocket(s);
    }
    freeaddrinfo(res);
    wsa_release();
    return last_err;
}

int32_t artha_net_res_tcp_accept(const ArthaResource *listen_sock, uint8_t *peer_buf, size_t peer_cap,
                                 size_t *out_peer_len, uint16_t *out_port, ArthaResource *out_sock) {
    if (!out_sock) return ARTHA_ERR_INVALID;
    reset_sock_res(out_sock);
    SOCKET ls = INVALID_SOCKET;
    if (!sock_res_to_socket(listen_sock, &ls)) return ARTHA_ERR_INVALID;

    int32_t wrc = wsa_acquire();
    if (wrc != ARTHA_OK) return wrc;

    struct sockaddr_storage ss;
    int slen = (int)sizeof(ss);
    SOCKET cs = accept(ls, (struct sockaddr *)&ss, &slen);
    if (cs == INVALID_SOCKET) {
        int err = WSAGetLastError();
        wsa_release();
        return wsa_err_to_code(err);
    }
    (void)SetHandleInformation((HANDLE)cs, HANDLE_FLAG_INHERIT, 0);
    if (peer_buf && out_peer_len) {
        (void)format_sockaddr_ip((struct sockaddr *)&ss, peer_buf, peer_cap, out_peer_len, out_port);
    } else if (out_port) {
        (void)format_sockaddr_ip((struct sockaddr *)&ss, NULL, 0, NULL, out_port);
    }
    socket_to_sock_res(cs, out_sock);
    return ARTHA_OK;
}

int32_t artha_net_res_tcp_connect(const uint8_t *host, size_t h_len, uint16_t port,
                                  int32_t timeout_ms, ArthaResource *out_sock) {
    if (!out_sock) return ARTHA_ERR_INVALID;
    reset_sock_res(out_sock);
    if (h_len == 0 || timeout_ms < 0) return ARTHA_ERR_INVALID;

    int32_t wrc = wsa_acquire();
    if (wrc != ARTHA_OK) return wrc;

    struct addrinfo *res = NULL;
    int32_t rc = resolve_one(host, h_len, port, SOCK_STREAM, 0, &res);
    if (rc != ARTHA_OK) {
        wsa_release();
        return rc;
    }

    int32_t last_err = ARTHA_ERR_CONN_REFUSED;
    for (struct addrinfo *ai = res; ai != NULL; ai = ai->ai_next) {
        SOCKET s = create_noninheritable_socket(ai->ai_family, ai->ai_socktype, ai->ai_protocol);
        if (s == INVALID_SOCKET) {
            last_err = wsa_err_to_code(WSAGetLastError());
            continue;
        }
        if (timeout_ms > 0) {
            int32_t nb = set_nonblock_raw(s, 1);
            if (nb != ARTHA_OK) {
                last_err = nb;
                closesocket(s);
                continue;
            }
        }
        int crc = connect(s, ai->ai_addr, (int)ai->ai_addrlen);
        if (crc == 0) {
            if (timeout_ms > 0) (void)set_nonblock_raw(s, 0);
            freeaddrinfo(res);
            socket_to_sock_res(s, out_sock);
            return ARTHA_OK;
        }
        int werr = WSAGetLastError();
        if (timeout_ms > 0 && (werr == WSAEWOULDBLOCK || werr == WSAEINPROGRESS)) {
            WSAPOLLFD pfd;
            memset(&pfd, 0, sizeof(pfd));
            pfd.fd = s;
            /* Winsock2 forbids POLLERR/POLLHUP in events; check them in revents only. */
            pfd.events = POLLOUT;
            pfd.revents = 0;
            int prc = WSAPoll(&pfd, 1, timeout_ms);
            if (prc > 0 && (pfd.revents & (POLLOUT | POLLERR | POLLHUP | POLLNVAL))) {
                int so_err = 0;
                int elen = (int)sizeof(so_err);
                if (getsockopt(s, SOL_SOCKET, SO_ERROR, (char *)&so_err, &elen) == 0 && so_err == 0) {
                    (void)set_nonblock_raw(s, 0);
                    freeaddrinfo(res);
                    socket_to_sock_res(s, out_sock);
                    return ARTHA_OK;
                }
                last_err = wsa_err_to_code(so_err != 0 ? so_err : WSAECONNREFUSED);
            } else if (prc == 0) {
                last_err = ARTHA_ERR_TIMEOUT;
            } else {
                last_err = wsa_err_to_code(WSAGetLastError());
            }
        } else {
            last_err = wsa_err_to_code(werr);
        }
        closesocket(s);
    }
    freeaddrinfo(res);
    wsa_release();
    return last_err;
}

int32_t artha_net_res_udp_bind(const uint8_t *host, size_t h_len, uint16_t port, ArthaResource *out_sock) {
    if (!out_sock) return ARTHA_ERR_INVALID;
    reset_sock_res(out_sock);
    int32_t wrc = wsa_acquire();
    if (wrc != ARTHA_OK) return wrc;

    struct addrinfo *res = NULL;
    int32_t rc = resolve_one(host, h_len, port, SOCK_DGRAM, 1, &res);
    if (rc != ARTHA_OK) {
        wsa_release();
        return rc;
    }

    int32_t last_err = ARTHA_ERR_IO;
    for (struct addrinfo *ai = res; ai != NULL; ai = ai->ai_next) {
        SOCKET s = create_noninheritable_socket(ai->ai_family, ai->ai_socktype, ai->ai_protocol);
        if (s == INVALID_SOCKET) {
            last_err = wsa_err_to_code(WSAGetLastError());
            continue;
        }
        BOOL excl = TRUE;
        (void)setsockopt(s, SOL_SOCKET, SO_EXCLUSIVEADDRUSE, (const char *)&excl, (int)sizeof(excl));
        if (bind(s, ai->ai_addr, (int)ai->ai_addrlen) == 0) {
            freeaddrinfo(res);
            socket_to_sock_res(s, out_sock);
            return ARTHA_OK;
        }
        last_err = wsa_err_to_code(WSAGetLastError());
        closesocket(s);
    }
    freeaddrinfo(res);
    wsa_release();
    return last_err;
}

int32_t artha_net_res_udp_connect(const ArthaResource *sock, const uint8_t *host, size_t h_len, uint16_t port) {
    SOCKET s = INVALID_SOCKET;
    if (!sock_res_to_socket(sock, &s) || h_len == 0) return ARTHA_ERR_INVALID;
    struct addrinfo *res = NULL;
    int32_t rc = resolve_one(host, h_len, port, SOCK_DGRAM, 0, &res);
    if (rc != ARTHA_OK) return rc;
    int32_t last_err = ARTHA_ERR_CONN_REFUSED;
    for (struct addrinfo *ai = res; ai != NULL; ai = ai->ai_next) {
        if (connect(s, ai->ai_addr, (int)ai->ai_addrlen) == 0) {
            freeaddrinfo(res);
            return ARTHA_OK;
        }
        last_err = wsa_err_to_code(WSAGetLastError());
    }
    freeaddrinfo(res);
    return last_err;
}

int64_t artha_net_res_udp_send(const ArthaResource *sock, const uint8_t *buf, size_t len, int32_t *out_err) {
    SOCKET s = INVALID_SOCKET;
    if (!sock_res_to_socket(sock, &s) || (len > 0 && !buf)) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return -1;
    }
    if (out_err) *out_err = ARTHA_OK;
    if (len > (size_t)INT_MAX) {
        if (out_err) *out_err = ARTHA_ERR_TOO_LARGE;
        return -1;
    }
    int n = send(s, (const char *)buf, (int)len, 0);
    if (n == SOCKET_ERROR) {
        if (out_err) *out_err = wsa_err_to_code(WSAGetLastError());
        return -1;
    }
    return (int64_t)n;
}

int64_t artha_net_res_udp_recv(const ArthaResource *sock, uint8_t *buf, size_t len, int32_t *out_err) {
    SOCKET s = INVALID_SOCKET;
    if (!sock_res_to_socket(sock, &s) || (len > 0 && !buf)) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return -1;
    }
    if (out_err) *out_err = ARTHA_OK;
    if (len > (size_t)INT_MAX) {
        if (out_err) *out_err = ARTHA_ERR_TOO_LARGE;
        return -1;
    }
    int n = recv(s, (char *)buf, (int)len, 0);
    if (n == SOCKET_ERROR) {
        if (out_err) *out_err = wsa_err_to_code(WSAGetLastError());
        return -1;
    }
    return (int64_t)n;
}

int64_t artha_net_res_udp_sendto(const ArthaResource *sock, const uint8_t *buf, size_t len,
                                 const uint8_t *host, size_t h_len, uint16_t port, int32_t *out_err) {
    SOCKET s = INVALID_SOCKET;
    if (!sock_res_to_socket(sock, &s) || (len > 0 && !buf)) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return -1;
    }
    if (out_err) *out_err = ARTHA_OK;
    if (len > (size_t)INT_MAX) {
        if (out_err) *out_err = ARTHA_ERR_TOO_LARGE;
        return -1;
    }
    struct addrinfo *res = NULL;
    int32_t rc = resolve_one(host, h_len, port, SOCK_DGRAM, 0, &res);
    if (rc != ARTHA_OK) {
        if (out_err) *out_err = rc;
        return -1;
    }
    int n = sendto(s, (const char *)buf, (int)len, 0, res->ai_addr, (int)res->ai_addrlen);
    int werr = (n == SOCKET_ERROR) ? WSAGetLastError() : 0;
    freeaddrinfo(res);
    if (n == SOCKET_ERROR) {
        if (out_err) *out_err = wsa_err_to_code(werr);
        return -1;
    }
    return (int64_t)n;
}

int64_t artha_net_res_udp_recvfrom(const ArthaResource *sock, uint8_t *buf, size_t len,
                                   uint8_t *peer_buf, size_t peer_cap, size_t *out_peer_len,
                                   uint16_t *out_port, int32_t *out_err) {
    SOCKET s = INVALID_SOCKET;
    if (!sock_res_to_socket(sock, &s) || (len > 0 && !buf)) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return -1;
    }
    if (out_err) *out_err = ARTHA_OK;
    if (len > (size_t)INT_MAX) {
        if (out_err) *out_err = ARTHA_ERR_TOO_LARGE;
        return -1;
    }
    struct sockaddr_storage ss;
    int slen = (int)sizeof(ss);
    int n = recvfrom(s, (char *)buf, (int)len, 0, (struct sockaddr *)&ss, &slen);
    if (n == SOCKET_ERROR) {
        if (out_err) *out_err = wsa_err_to_code(WSAGetLastError());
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
    SOCKET s = INVALID_SOCKET;
    if (!sock_res_to_socket(sock, &s) || (len > 0 && !buf)) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return -1;
    }
    if (out_err) *out_err = ARTHA_OK;
    if (len == 0) return 0;
    if (len > (size_t)INT_MAX) len = (size_t)INT_MAX;
    int n = send(s, (const char *)buf, (int)len, 0);
    if (n == SOCKET_ERROR) {
        if (out_err) *out_err = wsa_err_to_code(WSAGetLastError());
        return -1;
    }
    return (int64_t)n;
}

int64_t artha_net_res_recv(const ArthaResource *sock, uint8_t *buf, size_t len, int32_t *out_err) {
    SOCKET s = INVALID_SOCKET;
    if (!sock_res_to_socket(sock, &s) || (len > 0 && !buf)) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return -1;
    }
    if (out_err) *out_err = ARTHA_OK;
    if (len == 0) return 0;
    if (len > (size_t)INT_MAX) len = (size_t)INT_MAX;
    int n = recv(s, (char *)buf, (int)len, 0);
    if (n == SOCKET_ERROR) {
        if (out_err) *out_err = wsa_err_to_code(WSAGetLastError());
        return -1;
    }
    return (int64_t)n;
}

int32_t artha_net_res_shutdown(const ArthaResource *sock, int32_t how) {
    SOCKET s = INVALID_SOCKET;
    if (!sock_res_to_socket(sock, &s)) return ARTHA_ERR_INVALID;
    int h = (how == 0) ? SD_RECEIVE : (how == 1) ? SD_SEND : SD_BOTH;
    return (shutdown(s, h) == 0) ? ARTHA_OK : wsa_err_to_code(WSAGetLastError());
}

int32_t artha_net_res_set_nonblocking(const ArthaResource *sock, int32_t nonblock) {
    SOCKET s = INVALID_SOCKET;
    if (!sock_res_to_socket(sock, &s)) return ARTHA_ERR_INVALID;
    return set_nonblock_raw(s, nonblock);
}

int32_t artha_net_res_set_nodelay(const ArthaResource *sock, int32_t nodelay) {
    SOCKET s = INVALID_SOCKET;
    if (!sock_res_to_socket(sock, &s)) return ARTHA_ERR_INVALID;
    BOOL v = nodelay ? TRUE : FALSE;
    return (setsockopt(s, IPPROTO_TCP, TCP_NODELAY, (const char *)&v, (int)sizeof(v)) == 0)
        ? ARTHA_OK : wsa_err_to_code(WSAGetLastError());
}

int32_t artha_net_res_set_timeout_ms(const ArthaResource *sock, int32_t is_recv, int32_t timeout_ms) {
    SOCKET s = INVALID_SOCKET;
    if (!sock_res_to_socket(sock, &s) || timeout_ms < 0) return ARTHA_ERR_INVALID;
    DWORD ms = (timeout_ms == 0) ? 0u : (DWORD)timeout_ms;
    int opt = is_recv ? SO_RCVTIMEO : SO_SNDTIMEO;
    return (setsockopt(s, SOL_SOCKET, opt, (const char *)&ms, (int)sizeof(ms)) == 0)
        ? ARTHA_OK : wsa_err_to_code(WSAGetLastError());
}

int32_t artha_net_res_local_addr(const ArthaResource *sock, uint8_t *buf, size_t cap,
                                 size_t *out_len, uint16_t *out_port) {
    SOCKET s = INVALID_SOCKET;
    if (!sock_res_to_socket(sock, &s)) return ARTHA_ERR_INVALID;
    struct sockaddr_storage ss;
    int slen = (int)sizeof(ss);
    if (getsockname(s, (struct sockaddr *)&ss, &slen) != 0) {
        return wsa_err_to_code(WSAGetLastError());
    }
    return format_sockaddr_ip((struct sockaddr *)&ss, buf, cap, out_len, out_port);
}

int32_t artha_net_res_peer_addr(const ArthaResource *sock, uint8_t *buf, size_t cap,
                                size_t *out_len, uint16_t *out_port) {
    SOCKET s = INVALID_SOCKET;
    if (!sock_res_to_socket(sock, &s)) return ARTHA_ERR_INVALID;
    struct sockaddr_storage ss;
    int slen = (int)sizeof(ss);
    if (getpeername(s, (struct sockaddr *)&ss, &slen) != 0) {
        return wsa_err_to_code(WSAGetLastError());
    }
    return format_sockaddr_ip((struct sockaddr *)&ss, buf, cap, out_len, out_port);
}

int32_t artha_net_res_local_port(const ArthaResource *sock, uint16_t *out_port) {
    SOCKET s = INVALID_SOCKET;
    if (!sock_res_to_socket(sock, &s) || !out_port) return ARTHA_ERR_INVALID;
    struct sockaddr_storage ss;
    int slen = (int)sizeof(ss);
    if (getsockname(s, (struct sockaddr *)&ss, &slen) != 0) {
        return wsa_err_to_code(WSAGetLastError());
    }
    return format_sockaddr_ip((struct sockaddr *)&ss, NULL, 0, NULL, out_port);
}

int32_t artha_net_res_poll(const ArthaResource *socks, const int32_t *events,
                           int32_t *revents, int32_t count, int32_t timeout_ms) {
    if (count < 0 || count > 65536 || timeout_ms < -1 || (count > 0 && (!socks || !events || !revents))) {
        return ARTHA_ERR_INVALID;
    }
    if (count == 0) return 0;

    WSAPOLLFD *pfds = (WSAPOLLFD *)calloc((size_t)count, sizeof(WSAPOLLFD));
    if (!pfds) return ARTHA_ERR_OOM;

    for (int32_t i = 0; i < count; i++) {
        SOCKET s = INVALID_SOCKET;
        if (!sock_res_to_socket(&socks[i], &s)) {
            free(pfds);
            return ARTHA_ERR_INVALID;
        }
        pfds[i].fd = s;
        SHORT ev = 0;
        if (events[i] & 1) ev |= POLLIN;
        if (events[i] & 2) ev |= POLLOUT;
        pfds[i].events = ev;
        pfds[i].revents = 0;
    }

    int rc = WSAPoll(pfds, (ULONG)count, timeout_ms);
    if (rc == SOCKET_ERROR) {
        int err = WSAGetLastError();
        free(pfds);
        return wsa_err_to_code(err);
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

int32_t artha_net_resolve(const uint8_t *host, size_t h_len, int32_t prefer_v6,
                          uint8_t *out_buf, size_t cap, size_t *out_len) {
    if (h_len == 0 || !out_len) return ARTHA_ERR_INVALID;
    int32_t err = ARTHA_OK;
    char *chost = dup_cstr_checked(host, h_len, &err);
    if (!chost) return err;

    int32_t wrc = wsa_acquire();
    if (wrc != ARTHA_OK) {
        free(chost);
        return wrc;
    }

    struct addrinfo hints, *res = NULL;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = prefer_v6 ? AF_INET6 : AF_INET;
    hints.ai_socktype = SOCK_STREAM;
    int rc = getaddrinfo(chost, NULL, &hints, &res);
    free(chost);
    if (rc != 0 || !res) {
        wsa_release();
        return ARTHA_ERR_DNS;
    }
    int32_t out_rc = format_sockaddr_ip(res->ai_addr, out_buf, cap, out_len, NULL);
    freeaddrinfo(res);
    wsa_release();
    return out_rc;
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

/* ---- Legacy POSIX int-fd API (explicitly unsupported on Windows) ---- */

int32_t artha_net_tcp_listen(const uint8_t *host, size_t h_len, uint16_t port, int32_t backlog, int32_t *out_fd) {
    (void)host; (void)h_len; (void)port; (void)backlog; (void)out_fd;
    return ARTHA_ERR_UNSUPPORTED;
}

int32_t artha_net_tcp_accept(int32_t listen_fd, uint8_t *peer_buf, size_t peer_cap,
                             size_t *out_peer_len, uint16_t *out_port, int32_t *out_fd) {
    (void)listen_fd; (void)peer_buf; (void)peer_cap; (void)out_peer_len; (void)out_port; (void)out_fd;
    return ARTHA_ERR_UNSUPPORTED;
}

int32_t artha_net_tcp_connect(const uint8_t *host, size_t h_len, uint16_t port, int32_t timeout_ms, int32_t *out_fd) {
    (void)host; (void)h_len; (void)port; (void)timeout_ms; (void)out_fd;
    return ARTHA_ERR_UNSUPPORTED;
}

int32_t artha_net_udp_bind(const uint8_t *host, size_t h_len, uint16_t port, int32_t *out_fd) {
    (void)host; (void)h_len; (void)port; (void)out_fd;
    return ARTHA_ERR_UNSUPPORTED;
}

int64_t artha_net_udp_sendto(int32_t fd, const uint8_t *buf, size_t len,
                             const uint8_t *host, size_t h_len, uint16_t port, int32_t *out_err) {
    (void)fd; (void)buf; (void)len; (void)host; (void)h_len; (void)port;
    if (out_err) *out_err = ARTHA_ERR_UNSUPPORTED;
    return -1;
}

int64_t artha_net_udp_recvfrom(int32_t fd, uint8_t *buf, size_t len,
                               uint8_t *peer_buf, size_t peer_cap, size_t *out_peer_len,
                               uint16_t *out_port, int32_t *out_err) {
    (void)fd; (void)buf; (void)len; (void)peer_buf; (void)peer_cap; (void)out_peer_len; (void)out_port;
    if (out_err) *out_err = ARTHA_ERR_UNSUPPORTED;
    return -1;
}

int64_t artha_net_send(int32_t fd, const uint8_t *buf, size_t len, int32_t *out_err) {
    (void)fd; (void)buf; (void)len;
    if (out_err) *out_err = ARTHA_ERR_UNSUPPORTED;
    return -1;
}

int64_t artha_net_recv(int32_t fd, uint8_t *buf, size_t len, int32_t *out_err) {
    (void)fd; (void)buf; (void)len;
    if (out_err) *out_err = ARTHA_ERR_UNSUPPORTED;
    return -1;
}

int32_t artha_net_shutdown(int32_t fd, int32_t how) {
    (void)fd; (void)how;
    return ARTHA_ERR_UNSUPPORTED;
}

int32_t artha_net_set_nonblocking(int32_t fd, int32_t nonblock) {
    (void)fd; (void)nonblock;
    return ARTHA_ERR_UNSUPPORTED;
}

int32_t artha_net_set_nodelay(int32_t fd, int32_t nodelay) {
    (void)fd; (void)nodelay;
    return ARTHA_ERR_UNSUPPORTED;
}

int32_t artha_net_set_timeout_ms(int32_t fd, int32_t is_recv, int32_t timeout_ms) {
    (void)fd; (void)is_recv; (void)timeout_ms;
    return ARTHA_ERR_UNSUPPORTED;
}

int32_t artha_net_local_port(int32_t fd, uint16_t *out_port) {
    (void)fd; (void)out_port;
    return ARTHA_ERR_UNSUPPORTED;
}

int32_t artha_net_poll(int32_t *fds, int32_t *events, int32_t *revents, int32_t count, int32_t timeout_ms) {
    (void)fds; (void)events; (void)revents; (void)count; (void)timeout_ms;
    return ARTHA_ERR_UNSUPPORTED;
}
