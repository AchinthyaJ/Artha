/*
 * Concurrent native threading, sync, TLS, and atomics stress test (Step 4D).
 * Spawns 8 threads verifying mutex, rwlock, condvar signal/timeout, TLS isolation,
 * and atomic u64 operations with zero races.
 */

#include "artha_sys.h"

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

#define NUM_THREADS 8
#define ITERS 2000

static void *g_mtx = NULL;
static void *g_rw = NULL;
static void *g_cv = NULL;
static uint32_t g_tls_key = 0;
static uint64_t g_atomic = 0;
static uint64_t g_mtx_cnt = 0;
static uint64_t g_rw_cnt = 0;
static int g_done = 0;

typedef struct ThrArg {
    int id;
    int ok;
} ThrArg;

static void *worker(void *p) {
    ThrArg *a = (ThrArg *)p;
    if (artha_tls_set(g_tls_key, a) != ARTHA_OK) return NULL;
    for (int i = 0; i < ITERS; i++) {
        artha_atomic_fetch_add_u64(&g_atomic, 1u, ARTHA_ORD_ACQ_REL);
        artha_mutex_lock(g_mtx);
        g_mtx_cnt++;
        artha_mutex_unlock(g_mtx);

        if ((i & 7) == 0) {
            artha_rwlock_wrlock(g_rw);
            g_rw_cnt++;
            artha_rwlock_unlock(g_rw);
        } else {
            artha_rwlock_rdlock(g_rw);
            volatile uint64_t snap = g_rw_cnt;
            (void)snap;
            artha_rwlock_unlock(g_rw);
        }
    }
    if (artha_tls_get(g_tls_key) != a) return NULL;
    artha_mutex_lock(g_mtx);
    g_done++;
    if (g_done == NUM_THREADS) artha_cond_broadcast(g_cv);
    artha_mutex_unlock(g_mtx);
    a->ok = 1;
    return NULL;
}

int main(void) {
    if (artha_thread_id() == 0) return 1;
    g_mtx = artha_mutex_new();
    g_rw = artha_rwlock_new();
    g_cv = artha_cond_new();
    if (!g_mtx || !g_rw || !g_cv) return 2;
    if (artha_tls_create(&g_tls_key) != ARTHA_OK) return 3;

    /* Condvar timeout check */
    artha_mutex_lock(g_mtx);
    int32_t trc = artha_cond_wait_timeout_ns(g_cv, g_mtx, 20000000ULL);
    artha_mutex_unlock(g_mtx);
    if (trc != ARTHA_ERR_TIMEOUT) {
        fprintf(stderr, "FAIL: expected ARTHA_ERR_TIMEOUT got %d\n", trc);
        return 4;
    }

    void *handles[NUM_THREADS];
    ThrArg args[NUM_THREADS];
    for (int i = 0; i < NUM_THREADS; i++) {
        args[i].id = i;
        args[i].ok = 0;
        int32_t err = 0;
        handles[i] = artha_thread_spawn(worker, &args[i], &err);
        if (!handles[i] || err != ARTHA_OK) {
            fprintf(stderr, "FAIL: spawn %d err=%d\n", i, err);
            return 5;
        }
    }

    artha_mutex_lock(g_mtx);
    while (g_done < NUM_THREADS) {
        artha_cond_wait(g_cv, g_mtx);
    }
    artha_mutex_unlock(g_mtx);

    for (int i = 0; i < NUM_THREADS; i++) {
        if (artha_thread_join(handles[i]) != ARTHA_OK || !args[i].ok) {
            fprintf(stderr, "FAIL: join %d\n", i);
            return 6;
        }
    }

    uint64_t exp_total = (uint64_t)NUM_THREADS * (uint64_t)ITERS;
    uint64_t exp_rw = (uint64_t)NUM_THREADS * (uint64_t)(ITERS / 8);
    if (g_atomic != exp_total || g_mtx_cnt != exp_total || g_rw_cnt != exp_rw) {
        fprintf(stderr, "FAIL: counts atomic=%llu mtx=%llu rw=%llu\n",
                (unsigned long long)g_atomic,
                (unsigned long long)g_mtx_cnt,
                (unsigned long long)g_rw_cnt);
        return 7;
    }

    if (artha_tls_delete(g_tls_key) != ARTHA_OK) return 8;
    artha_cond_free(g_cv);
    artha_rwlock_free(g_rw);
    artha_mutex_free(g_mtx);
    printf("thread_concurrent_test PASSED (%llu ops)\n", (unsigned long long)g_atomic);
    return 0;
}
