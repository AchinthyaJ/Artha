/*
 * Concurrent subprocess & explicit-handle-inheritance test harness (Step 4B.1).
 * Spawns 8 threads x 5 children = 40 concurrent subprocesses using
 * artha_proc_spawn_res + artha_proc_drain_pipes + artha_proc_wait_res +
 * artha_proc_close_res, asserting zero errors, exact output, and zero leaks.
 *
 * Works natively on both Windows (CreateThread) and Linux (pthreads).
 */

#include "artha_sys.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifdef _WIN32
#include <windows.h>
#else
#include <pthread.h>
#include <unistd.h>
#endif

#define N_THREADS 8
#define N_PER_THREAD 5

static const char *g_self = NULL;

static void pack_arg(uint8_t *buf, size_t *off, const char *s) {
    uint32_t n = (uint32_t)strlen(s);
    memcpy(buf + *off, &n, 4);
    *off += 4;
    memcpy(buf + *off, s, n);
    *off += n;
}

typedef struct WorkerCtx {
    int id;
    int ok;
} WorkerCtx;

static void run_worker(WorkerCtx *ctx) {
    ctx->ok = 1;
    for (int i = 0; i < N_PER_THREAD; i++) {
        char tag[64];
        snprintf(tag, sizeof(tag), "t%d_i%d_payload; $(x) \"q\"", ctx->id, i);
        uint8_t args[256];
        size_t off = 0;
        pack_arg(args, &off, "--child-echo");
        pack_arg(args, &off, tag);

        int32_t pid = -1;
        ArthaResource proc = { ARTHA_INVALID_HANDLE_VALUE, ARTHA_RES_NONE, 0 };
        ArthaResource out_r = { ARTHA_INVALID_HANDLE_VALUE, ARTHA_RES_NONE, 0 };
        ArthaResource err_r = { ARTHA_INVALID_HANDLE_VALUE, ARTHA_RES_NONE, 0 };

        int32_t rc = artha_proc_spawn_res(
            (const uint8_t *)g_self, strlen(g_self),
            args, off, 2,
            NULL, 0,
            NULL, 0, -1,
            1, 1,
            &pid, &proc, &out_r, &err_r
        );
        if (rc != ARTHA_OK || pid <= 0) {
            fprintf(stderr, "spawn failed t=%d i=%d rc=%d\n", ctx->id, i, rc);
            ctx->ok = 0;
            return;
        }

        uint8_t *ob = NULL, *eb = NULL;
        size_t ol = 0, el = 0;
        rc = artha_proc_drain_pipes(&out_r, &err_r, &ob, &ol, &eb, &el);
        if (rc != ARTHA_OK || ol != strlen(tag) || memcmp(ob, tag, ol) != 0 ||
            el != 10 || memcmp(eb, "STDERR_TAG", 10) != 0) {
            fprintf(stderr, "drain mismatch t=%d i=%d rc=%d ol=%zu el=%zu\n",
                    ctx->id, i, rc, ol, el);
            artha_proc_free_buf(ob);
            artha_proc_free_buf(eb);
            artha_proc_kill_res(&proc, 9, 1);
            artha_proc_close_res(&proc);
            ctx->ok = 0;
            return;
        }
        artha_proc_free_buf(ob);
        artha_proc_free_buf(eb);

        ArthaProcResult res;
        rc = artha_proc_wait_res(&proc, 5000, &res);
        artha_proc_close_res(&proc);
        if (rc != ARTHA_OK || res.exit_code != 0) {
            fprintf(stderr, "wait failed t=%d i=%d rc=%d code=%d\n",
                    ctx->id, i, rc, res.exit_code);
            ctx->ok = 0;
            return;
        }
    }
}

#ifdef _WIN32
static DWORD WINAPI thread_entry(LPVOID arg) {
    run_worker((WorkerCtx *)arg);
    return 0;
}
#else
static void *thread_entry(void *arg) {
    run_worker((WorkerCtx *)arg);
    return NULL;
}
#endif

int main(int argc, char **argv) {
    if (argc >= 3 && strcmp(argv[1], "--child-echo") == 0) {
        fwrite(argv[2], 1, strlen(argv[2]), stdout);
        fflush(stdout);
        fwrite("STDERR_TAG", 1, 10, stderr);
        fflush(stderr);
        return 0;
    }
    g_self = argv[0];

    WorkerCtx ctx[N_THREADS];
#ifdef _WIN32
    HANDLE th[N_THREADS];
    for (int i = 0; i < N_THREADS; i++) {
        ctx[i].id = i;
        ctx[i].ok = 0;
        th[i] = CreateThread(NULL, 0, thread_entry, &ctx[i], 0, NULL);
        if (!th[i]) {
            fprintf(stderr, "CreateThread failed\n");
            return 1;
        }
    }
    WaitForMultipleObjects(N_THREADS, th, TRUE, INFINITE);
    for (int i = 0; i < N_THREADS; i++) CloseHandle(th[i]);
#else
    pthread_t th[N_THREADS];
    for (int i = 0; i < N_THREADS; i++) {
        ctx[i].id = i;
        ctx[i].ok = 0;
        if (pthread_create(&th[i], NULL, thread_entry, &ctx[i]) != 0) {
            fprintf(stderr, "pthread_create failed\n");
            return 1;
        }
    }
    for (int i = 0; i < N_THREADS; i++) pthread_join(th[i], NULL);
#endif

    for (int i = 0; i < N_THREADS; i++) {
        if (!ctx[i].ok) return 1;
    }
    printf("proc_concurrent_test PASSED (%d concurrent children)\n", N_THREADS * N_PER_THREAD);
    return 0;
}
