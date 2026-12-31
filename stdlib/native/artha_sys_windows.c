/*
 * Artha Standard Library — Windows Threading, Sync & Atomics Shim (artha_sys_windows.c)
 *
 * Implements the threading, synchronization, TLS, and atomic APIs of
 * artha_sys.h on Windows x86_64 using native Win32 primitives:
 *   - Threads: CreateThread (via DWORD-returning trampoline) / WaitForSingleObject / CloseHandle
 *   - Mutex:   SRWLOCK (non-recursive, matches default pthread_mutex semantics)
 *   - RwLock:  SRWLOCK + exclusive-mode flag (safe under SRWLOCK happens-before)
 *   - Condvar: CONDITION_VARIABLE + SleepConditionVariableSRW
 *   - TLS:     TlsAlloc / TlsGetValue / TlsSetValue / TlsFree
 *   - Atomics: __atomic_* builtins on Clang/GCC; Interlocked* fallback on MSVC cl.exe
 */

#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif

#include <windows.h>
#include "artha_sys.h"

#include <stdlib.h>

static int32_t win_thr_err(DWORD err) {
    switch (err) {
        case ERROR_SUCCESS: return ARTHA_OK;
        case ERROR_INVALID_PARAMETER:
        case ERROR_INVALID_HANDLE: return ARTHA_ERR_INVALID;
        case ERROR_NOT_ENOUGH_MEMORY:
        case ERROR_OUTOFMEMORY: return ARTHA_ERR_OOM;
        case ERROR_TIMEOUT:
        case WAIT_TIMEOUT: return ARTHA_ERR_TIMEOUT;
        case ERROR_ACCESS_DENIED: return ARTHA_ERR_PERM;
        default: return ARTHA_ERR_IO;
    }
}

/* ---- Threads ---- */

typedef void *(*artha_thread_fn)(void *);

typedef struct ArthaWinThread {
    HANDLE handle;
    artha_thread_fn fn;
    void *arg;
} ArthaWinThread;

static DWORD WINAPI artha_win_thread_trampoline(LPVOID ctx) {
    ArthaWinThread *t = (ArthaWinThread *)ctx;
    (void)t->fn(t->arg);
    return 0u;
}

void *artha_thread_spawn(void *fn_ptr, void *arg, int32_t *out_err) {
    if (!fn_ptr) {
        if (out_err) *out_err = ARTHA_ERR_INVALID;
        return NULL;
    }
    ArthaWinThread *t = (ArthaWinThread *)malloc(sizeof(ArthaWinThread));
    if (!t) {
        if (out_err) *out_err = ARTHA_ERR_OOM;
        return NULL;
    }
    t->handle = NULL;
    t->fn = (artha_thread_fn)fn_ptr;
    t->arg = arg;
    HANDLE h = CreateThread(NULL, 0, artha_win_thread_trampoline, t, 0, NULL);
    if (!h) {
        DWORD e = GetLastError();
        free(t);
        if (out_err) *out_err = win_thr_err(e);
        return NULL;
    }
    t->handle = h;
    if (out_err) *out_err = ARTHA_OK;
    return t;
}

int32_t artha_thread_join(void *handle) {
    if (!handle) return ARTHA_ERR_INVALID;
    ArthaWinThread *t = (ArthaWinThread *)handle;
    DWORD wr = WaitForSingleObject(t->handle, INFINITE);
    DWORD werr = (wr == WAIT_OBJECT_0) ? ERROR_SUCCESS : GetLastError();
    (void)CloseHandle(t->handle);
    free(t);
    return (wr == WAIT_OBJECT_0) ? ARTHA_OK : win_thr_err(werr);
}

uint64_t artha_thread_id(void) {
    return (uint64_t)GetCurrentThreadId();
}

/* ---- Mutex (SRWLOCK — non-recursive) ---- */

typedef struct ArthaWinMutex {
    SRWLOCK lock;
} ArthaWinMutex;

void *artha_mutex_new(void) {
    ArthaWinMutex *m = (ArthaWinMutex *)malloc(sizeof(ArthaWinMutex));
    if (!m) return NULL;
    InitializeSRWLock(&m->lock);
    return m;
}

void artha_mutex_lock(void *m) {
    if (m) AcquireSRWLockExclusive(&((ArthaWinMutex *)m)->lock);
}

int32_t artha_mutex_trylock(void *m) {
    if (!m) return ARTHA_ERR_INVALID;
    return TryAcquireSRWLockExclusive(&((ArthaWinMutex *)m)->lock) ? 1 : 0;
}

void artha_mutex_unlock(void *m) {
    if (m) ReleaseSRWLockExclusive(&((ArthaWinMutex *)m)->lock);
}

void artha_mutex_free(void *m) {
    free(m);
}

/* ---- RwLock (SRWLOCK + exclusive-mode flag) ---- */

typedef struct ArthaWinRwLock {
    SRWLOCK lock;
    volatile LONG exclusive;
} ArthaWinRwLock;

void *artha_rwlock_new(void) {
    ArthaWinRwLock *rw = (ArthaWinRwLock *)malloc(sizeof(ArthaWinRwLock));
    if (!rw) return NULL;
    InitializeSRWLock(&rw->lock);
    rw->exclusive = 0;
    return rw;
}

void artha_rwlock_rdlock(void *rw) {
    if (rw) AcquireSRWLockShared(&((ArthaWinRwLock *)rw)->lock);
}

void artha_rwlock_wrlock(void *rw) {
    if (!rw) return;
    ArthaWinRwLock *r = (ArthaWinRwLock *)rw;
    AcquireSRWLockExclusive(&r->lock);
    r->exclusive = 1;
}

void artha_rwlock_unlock(void *rw) {
    if (!rw) return;
    ArthaWinRwLock *r = (ArthaWinRwLock *)rw;
    if (r->exclusive) {
        r->exclusive = 0;
        ReleaseSRWLockExclusive(&r->lock);
    } else {
        ReleaseSRWLockShared(&r->lock);
    }
}

void artha_rwlock_free(void *rw) {
    free(rw);
}

/* ---- Condition Variable ---- */

typedef struct ArthaWinCond {
    CONDITION_VARIABLE cv;
} ArthaWinCond;

void *artha_cond_new(void) {
    ArthaWinCond *c = (ArthaWinCond *)malloc(sizeof(ArthaWinCond));
    if (!c) return NULL;
    InitializeConditionVariable(&c->cv);
    return c;
}

void artha_cond_wait(void *cv, void *m) {
    if (cv && m) {
        (void)SleepConditionVariableSRW(
            &((ArthaWinCond *)cv)->cv,
            &((ArthaWinMutex *)m)->lock,
            INFINITE,
            0);
    }
}

int32_t artha_cond_wait_timeout_ns(void *cv, void *m, uint64_t timeout_ns) {
    if (!cv || !m) return ARTHA_ERR_INVALID;
    DWORD ms = 0u;
    if (timeout_ns > 0u) {
        uint64_t max_ms = (uint64_t)(INFINITE - 1u);
        uint64_t rounded = (timeout_ns > UINT64_MAX - 999999ULL)
            ? max_ms
            : (timeout_ns + 999999ULL) / 1000000ULL;
        ms = (rounded > max_ms) ? (DWORD)max_ms : (DWORD)rounded;
    }
    if (SleepConditionVariableSRW(
            &((ArthaWinCond *)cv)->cv,
            &((ArthaWinMutex *)m)->lock,
            ms,
            0)) {
        return ARTHA_OK;
    }
    DWORD e = GetLastError();
    if (e == ERROR_TIMEOUT) return ARTHA_ERR_TIMEOUT;
    return win_thr_err(e);
}

void artha_cond_signal(void *cv) {
    if (cv) WakeConditionVariable(&((ArthaWinCond *)cv)->cv);
}

void artha_cond_broadcast(void *cv) {
    if (cv) WakeAllConditionVariable(&((ArthaWinCond *)cv)->cv);
}

void artha_cond_free(void *cv) {
    free(cv);
}

/* ---- Thread-Local Storage ---- */

int32_t artha_tls_create(uint32_t *out_key) {
    if (!out_key) return ARTHA_ERR_INVALID;
    DWORD k = TlsAlloc();
    if (k == TLS_OUT_OF_INDEXES) return ARTHA_ERR_OOM;
    *out_key = (uint32_t)k;
    return ARTHA_OK;
}

void *artha_tls_get(uint32_t key) {
    return TlsGetValue((DWORD)key);
}

int32_t artha_tls_set(uint32_t key, void *val) {
    return TlsSetValue((DWORD)key, val) ? ARTHA_OK : win_thr_err(GetLastError());
}

int32_t artha_tls_delete(uint32_t key) {
    return TlsFree((DWORD)key) ? ARTHA_OK : win_thr_err(GetLastError());
}

/* ---- Atomics (u64) ---- */

#if defined(__clang__) || defined(__GNUC__)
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

int32_t artha_atomic_cas_u64(uint64_t *p, uint64_t *expected, uint64_t desired,
                             int32_t succ_ord, int32_t fail_ord) {
    int fo = to_memorder(fail_ord);
    if (fo == __ATOMIC_RELEASE || fo == __ATOMIC_ACQ_REL) fo = __ATOMIC_ACQUIRE;
    return __atomic_compare_exchange_n(p, expected, desired, 0, to_memorder(succ_ord), fo) ? 1 : 0;
}
#else
#include <intrin.h>

uint64_t artha_atomic_load_u64(const uint64_t *p, int32_t order) {
    (void)order;
    return (uint64_t)InterlockedCompareExchange64((volatile LONG64 *)p, 0, 0);
}

void artha_atomic_store_u64(uint64_t *p, uint64_t v, int32_t order) {
    (void)order;
    (void)InterlockedExchange64((volatile LONG64 *)p, (LONG64)v);
}

uint64_t artha_atomic_fetch_add_u64(uint64_t *p, uint64_t v, int32_t order) {
    (void)order;
    return (uint64_t)InterlockedExchangeAdd64((volatile LONG64 *)p, (LONG64)v);
}

uint64_t artha_atomic_fetch_sub_u64(uint64_t *p, uint64_t v, int32_t order) {
    (void)order;
    return (uint64_t)InterlockedExchangeAdd64((volatile LONG64 *)p, -(LONG64)v);
}

int32_t artha_atomic_cas_u64(uint64_t *p, uint64_t *expected, uint64_t desired,
                             int32_t succ_ord, int32_t fail_ord) {
    (void)succ_ord; (void)fail_ord;
    LONG64 exp = (LONG64)(*expected);
    LONG64 prev = InterlockedCompareExchange64((volatile LONG64 *)p, (LONG64)desired, exp);
    if (prev == exp) return 1;
    *expected = (uint64_t)prev;
    return 0;
}
#endif
