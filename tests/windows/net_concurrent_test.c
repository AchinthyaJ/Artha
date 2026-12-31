/*
 * Concurrent native networking & Winsock/resource lifecycle test (Step 4C).
 * Spawns 8 threads x 10 TCP loopback echo connections (80 total), verifies
 * balanced artha_net_init/cleanup does not break live sockets, checks
 * non-inheritable sockets (HANDLE_FLAG_INHERIT=0 on Windows, FD_CLOEXEC on Linux),
 * and checks resource-kind rejection.
 */

#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <winsock2.h>
#include <windows.h>
#else
#include <fcntl.h>
#include <pthread.h>
#endif

#include "artha_sys.h"

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define NUM_THREADS 8
#define CONNS_PER_THREAD 10

static uint16_t g_port = 0;

typedef struct WorkerCtx {
    int id;
    int ok;
} WorkerCtx;

static int send_all(const ArthaResource *sock, const uint8_t *buf, size_t len) {
    size_t sent = 0;
    while (sent < len) {
        int32_t err = 0;
        int64_t n = artha_net_res_send(sock, buf + sent, len - sent, &err);
        if (n <= 0) return 0;
        sent += (size_t)n;
    }
    return 1;
}

static int recv_exact(const ArthaResource *sock, uint8_t *buf, size_t len) {
    size_t got = 0;
    while (got < len) {
        int32_t err = 0;
        int64_t n = artha_net_res_recv(sock, buf + got, len - got, &err);
        if (n <= 0) return 0;
        got += (size_t)n;
    }
    return 1;
}

static int run_client_worker(int id) {
    const char *host = "127.0.0.1";
    for (int i = 0; i < CONNS_PER_THREAD; i++) {
        /* Interleave init/cleanup calls concurrently with open sockets. */
        if (artha_net_init() != ARTHA_OK) return 0;

        ArthaResource cli = { ARTHA_INVALID_HANDLE_VALUE, ARTHA_RES_NONE, ARTHA_RES_BORROWED };
        if (artha_net_res_tcp_connect((const uint8_t *)host, strlen(host), g_port, 3000, &cli) != ARTHA_OK) {
            artha_net_cleanup();
            return 0;
        }
        /* Calling artha_net_cleanup while cli is live must NOT break cli. */
        artha_net_cleanup();

        uint8_t msg[32];
        memset(msg, 0, sizeof(msg));
        snprintf((char *)msg, sizeof(msg), "t=%d,i=%d", id, i);
        if (!send_all(&cli, msg, sizeof(msg))) {
            artha_net_res_close(&cli);
            return 0;
        }
        uint8_t resp[32];
        if (!recv_exact(&cli, resp, sizeof(resp))) {
            artha_net_res_close(&cli);
            return 0;
        }
        if (memcmp(msg, resp, sizeof(msg)) != 0) {
            artha_net_res_close(&cli);
            return 0;
        }
        if (artha_net_res_close(&cli) != ARTHA_OK) return 0;
    }
    return 1;
}

static int run_server_loop(const ArthaResource *listener) {
    int total = NUM_THREADS * CONNS_PER_THREAD;
    for (int i = 0; i < total; i++) {
        ArthaResource cs = { ARTHA_INVALID_HANDLE_VALUE, ARTHA_RES_NONE, ARTHA_RES_BORROWED };
        if (artha_net_res_tcp_accept(listener, NULL, 0, NULL, NULL, &cs) != ARTHA_OK) {
            return 0;
        }
        uint8_t buf[32];
        if (!recv_exact(&cs, buf, sizeof(buf)) || !send_all(&cs, buf, sizeof(buf))) {
            artha_net_res_close(&cs);
            return 0;
        }
        artha_net_res_close(&cs);
    }
    return 1;
}

#ifdef _WIN32
static DWORD WINAPI client_thread_proc(LPVOID arg) {
    WorkerCtx *ctx = (WorkerCtx *)arg;
    ctx->ok = run_client_worker(ctx->id);
    return 0;
}

static DWORD WINAPI server_thread_proc(LPVOID arg) {
    const ArthaResource *listener = (const ArthaResource *)arg;
    return run_server_loop(listener) ? 0u : 1u;
}
#else
static void *client_thread_proc(void *arg) {
    WorkerCtx *ctx = (WorkerCtx *)arg;
    ctx->ok = run_client_worker(ctx->id);
    return NULL;
}

static void *server_thread_proc(void *arg) {
    const ArthaResource *listener = (const ArthaResource *)arg;
    return run_server_loop(listener) ? (void *)1 : NULL;
}
#endif

static int check_non_inheritable(const ArthaResource *sock) {
#ifdef _WIN32
    DWORD flags = 0;
    if (GetHandleInformation((HANDLE)sock->raw, &flags)) {
        if (flags & HANDLE_FLAG_INHERIT) {
            fprintf(stderr, "FAIL: Windows socket has HANDLE_FLAG_INHERIT set\n");
            return 0;
        }
    }
    return 1;
#else
    int fdflags = fcntl((int)sock->raw, F_GETFD);
    if (fdflags < 0 || (fdflags & FD_CLOEXEC) == 0) {
        fprintf(stderr, "FAIL: Linux socket missing FD_CLOEXEC\n");
        return 0;
    }
    return 1;
#endif
}

int main(void) {
    const char *host = "127.0.0.1";
    ArthaResource listener = { ARTHA_INVALID_HANDLE_VALUE, ARTHA_RES_NONE, ARTHA_RES_BORROWED };
    if (artha_net_res_tcp_listen((const uint8_t *)host, strlen(host), 0, 64, &listener) != ARTHA_OK) {
        fprintf(stderr, "FAIL: listen\n");
        return 1;
    }
    if (!check_non_inheritable(&listener)) {
        artha_net_res_close(&listener);
        return 2;
    }
    if (artha_net_res_local_port(&listener, &g_port) != ARTHA_OK || g_port == 0) {
        fprintf(stderr, "FAIL: local_port\n");
        artha_net_res_close(&listener);
        return 3;
    }

    /* Check resource-kind rejection */
    ArthaResource fake_file = { 0, ARTHA_RES_FILE, ARTHA_RES_BORROWED };
    if (artha_net_res_close(&fake_file) != ARTHA_ERR_INVALID) {
        fprintf(stderr, "FAIL: artha_net_res_close did not reject ARTHA_RES_FILE\n");
        return 4;
    }
    int32_t ev = 1, rev = 0;
    if (artha_net_res_poll(&fake_file, &ev, &rev, 1, 0) != ARTHA_ERR_INVALID) {
        fprintf(stderr, "FAIL: artha_net_res_poll did not reject ARTHA_RES_FILE\n");
        return 5;
    }

#ifdef _WIN32
    int32_t legacy_fd = -1;
    if (artha_net_tcp_listen((const uint8_t *)host, strlen(host), 0, 4, &legacy_fd) != ARTHA_ERR_UNSUPPORTED) {
        fprintf(stderr, "FAIL: legacy artha_net_tcp_listen should return ARTHA_ERR_UNSUPPORTED on Windows\n");
        return 6;
    }

    HANDLE sth = CreateThread(NULL, 0, server_thread_proc, &listener, 0, NULL);
    HANDLE threads[NUM_THREADS];
    WorkerCtx ctx[NUM_THREADS];
    for (int i = 0; i < NUM_THREADS; i++) {
        ctx[i].id = i;
        ctx[i].ok = 0;
        threads[i] = CreateThread(NULL, 0, client_thread_proc, &ctx[i], 0, NULL);
    }
    WaitForMultipleObjects(NUM_THREADS, threads, TRUE, INFINITE);
    WaitForSingleObject(sth, INFINITE);
    DWORD sexit = 1;
    GetExitCodeThread(sth, &sexit);
    CloseHandle(sth);
    for (int i = 0; i < NUM_THREADS; i++) {
        CloseHandle(threads[i]);
        if (!ctx[i].ok) {
            fprintf(stderr, "FAIL: client worker %d failed\n", i);
            artha_net_res_close(&listener);
            return 7;
        }
    }
    if (sexit != 0) {
        fprintf(stderr, "FAIL: server thread failed\n");
        artha_net_res_close(&listener);
        return 8;
    }
#else
    pthread_t sth;
    pthread_create(&sth, NULL, server_thread_proc, &listener);
    pthread_t threads[NUM_THREADS];
    WorkerCtx ctx[NUM_THREADS];
    for (int i = 0; i < NUM_THREADS; i++) {
        ctx[i].id = i;
        ctx[i].ok = 0;
        pthread_create(&threads[i], NULL, client_thread_proc, &ctx[i]);
    }
    for (int i = 0; i < NUM_THREADS; i++) {
        pthread_join(threads[i], NULL);
        if (!ctx[i].ok) {
            fprintf(stderr, "FAIL: client worker %d failed\n", i);
            artha_net_res_close(&listener);
            return 7;
        }
    }
    void *sret = NULL;
    pthread_join(sth, &sret);
    if (!sret) {
        fprintf(stderr, "FAIL: server thread failed\n");
        artha_net_res_close(&listener);
        return 8;
    }
#endif

    if (artha_net_res_close(&listener) != ARTHA_OK) {
        fprintf(stderr, "FAIL: close listener\n");
        return 9;
    }
    printf("net_concurrent_test PASSED (%d concurrent echo connections)\n",
           NUM_THREADS * CONNS_PER_THREAD);
    return 0;
}
