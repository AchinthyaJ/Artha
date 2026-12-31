/*
 * Artha Standard Library — Linux Threading & Sync Native Shim (artha_sys_linux.c)
 *
 * Implements threading, sync, and atomic APIs of artha_sys.h on Linux
 * (glibc / x86_64). Filesystem/resource APIs live in artha_fs_linux.c;
 * time/env/process APIs live in artha_proc_linux.c; networking APIs live
 * in artha_net_linux.c.
 */

#include "artha_sys.h"

#include <errno.h>
#include <pthread.h>
#include <stdlib.h>
#include <time.h>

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
