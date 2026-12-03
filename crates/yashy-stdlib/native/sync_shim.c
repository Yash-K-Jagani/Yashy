/* Reader/writer lock, condition variable and barrier slots.
 *
 * The shim keeps a fixed table of synchronization objects. The Yashy API
 * only sees integer handles, so no program has to name a C pointer. A
 * condition-variable wait is always paired with a caller-side predicate loop;
 * the shim provides the signal, not the predicate.
 *
 * C11 `<threads.h>` is not available in every toolchain the compiler targets
 * (the Windows mingw sysroot does not ship it), so the three primitives are
 * spelled directly: SRW locks and condition variables on Windows, pthreads
 * elsewhere. The rest of the file is written once against `yashy_lock` and
 * `yashy_condvar`.
 */
#include <stdatomic.h>
#include <stdint.h>

#ifdef _WIN32
#include <windows.h>

typedef SRWLOCK yashy_lock;
typedef CONDITION_VARIABLE yashy_condvar;

static void yashy_lock_init(yashy_lock *lock) {
    InitializeSRWLock(lock);
}

static void yashy_lock_acquire(yashy_lock *lock) {
    AcquireSRWLockExclusive(lock);
}

static void yashy_lock_release(yashy_lock *lock) {
    ReleaseSRWLockExclusive(lock);
}

static void yashy_condvar_init(yashy_condvar *cond) {
    InitializeConditionVariable(cond);
}

static void yashy_condvar_wait(yashy_condvar *cond, yashy_lock *lock) {
    (void)SleepConditionVariableSRW(cond, lock, INFINITE, 0);
}

static void yashy_condvar_broadcast(yashy_condvar *cond) {
    WakeAllConditionVariable(cond);
}
#else
#include <pthread.h>

typedef pthread_mutex_t yashy_lock;
typedef pthread_cond_t yashy_condvar;

static void yashy_lock_init(yashy_lock *lock) {
    (void)pthread_mutex_init(lock, NULL);
}

static void yashy_lock_acquire(yashy_lock *lock) {
    (void)pthread_mutex_lock(lock);
}

static void yashy_lock_release(yashy_lock *lock) {
    (void)pthread_mutex_unlock(lock);
}

static void yashy_condvar_init(yashy_condvar *cond) {
    (void)pthread_cond_init(cond, NULL);
}

static void yashy_condvar_wait(yashy_condvar *cond, yashy_lock *lock) {
    (void)pthread_cond_wait(cond, lock);
}

static void yashy_condvar_broadcast(yashy_condvar *cond) {
    (void)pthread_cond_broadcast(cond);
}
#endif

#define YASHY_SYNC_SLOTS 256

typedef struct {
    yashy_lock mutex;
    yashy_condvar changed;
    int readers;
    int writer;
} yashy_rwlock;

typedef struct {
    yashy_lock mutex;
    yashy_condvar changed;
    unsigned long long generation;
} yashy_cond;

typedef struct {
    yashy_lock mutex;
    yashy_condvar changed;
    int count;
    int parties;
    unsigned long long generation;
} yashy_barrier;

static yashy_rwlock yashy_rwlocks[YASHY_SYNC_SLOTS];
static yashy_cond yashy_conds[YASHY_SYNC_SLOTS];
static yashy_barrier yashy_barriers[YASHY_SYNC_SLOTS];

static atomic_int yashy_rw_next = 0;
static atomic_int yashy_cond_next = 0;
static atomic_int yashy_barrier_next = 0;

int yashy_rwlock_new(void) {
    int id = atomic_fetch_add(&yashy_rw_next, 1);
    yashy_lock_init(&yashy_rwlocks[id].mutex);
    yashy_condvar_init(&yashy_rwlocks[id].changed);
    yashy_rwlocks[id].readers = 0;
    yashy_rwlocks[id].writer = 0;
    return id;
}

void yashy_rwlock_rdlock(int id) {
    yashy_lock_acquire(&yashy_rwlocks[id].mutex);
    while (yashy_rwlocks[id].writer) {
        yashy_condvar_wait(&yashy_rwlocks[id].changed, &yashy_rwlocks[id].mutex);
    }
    yashy_rwlocks[id].readers++;
    yashy_lock_release(&yashy_rwlocks[id].mutex);
}

void yashy_rwlock_wrlock(int id) {
    yashy_lock_acquire(&yashy_rwlocks[id].mutex);
    while (yashy_rwlocks[id].readers > 0 || yashy_rwlocks[id].writer) {
        yashy_condvar_wait(&yashy_rwlocks[id].changed, &yashy_rwlocks[id].mutex);
    }
    yashy_rwlocks[id].writer = 1;
    yashy_lock_release(&yashy_rwlocks[id].mutex);
}

void yashy_rwlock_unlock(int id) {
    yashy_lock_acquire(&yashy_rwlocks[id].mutex);
    if (yashy_rwlocks[id].writer) {
        yashy_rwlocks[id].writer = 0;
    } else if (yashy_rwlocks[id].readers > 0) {
        yashy_rwlocks[id].readers--;
    }
    yashy_condvar_broadcast(&yashy_rwlocks[id].changed);
    yashy_lock_release(&yashy_rwlocks[id].mutex);
}

int yashy_cond_new(void) {
    int id = atomic_fetch_add(&yashy_cond_next, 1);
    yashy_lock_init(&yashy_conds[id].mutex);
    yashy_condvar_init(&yashy_conds[id].changed);
    yashy_conds[id].generation = 0;
    return id;
}

unsigned long long yashy_cond_generation(int id) {
    yashy_lock_acquire(&yashy_conds[id].mutex);
    unsigned long long value = yashy_conds[id].generation;
    yashy_lock_release(&yashy_conds[id].mutex);
    return value;
}

void yashy_cond_wait(int id, unsigned long long observed) {
    yashy_lock_acquire(&yashy_conds[id].mutex);
    while (yashy_conds[id].generation == observed) {
        yashy_condvar_wait(&yashy_conds[id].changed, &yashy_conds[id].mutex);
    }
    yashy_lock_release(&yashy_conds[id].mutex);
}

void yashy_cond_signal(int id) {
    yashy_lock_acquire(&yashy_conds[id].mutex);
    yashy_conds[id].generation++;
    yashy_condvar_broadcast(&yashy_conds[id].changed);
    yashy_lock_release(&yashy_conds[id].mutex);
}

int yashy_barrier_new(int parties) {
    int id = atomic_fetch_add(&yashy_barrier_next, 1);
    yashy_lock_init(&yashy_barriers[id].mutex);
    yashy_condvar_init(&yashy_barriers[id].changed);
    yashy_barriers[id].count = 0;
    yashy_barriers[id].parties = parties;
    yashy_barriers[id].generation = 0;
    return id;
}

unsigned long long yashy_barrier_wait(int id) {
    yashy_lock_acquire(&yashy_barriers[id].mutex);
    unsigned long long generation = yashy_barriers[id].generation;
    yashy_barriers[id].count++;
    if (yashy_barriers[id].count >= yashy_barriers[id].parties) {
        yashy_barriers[id].count = 0;
        yashy_barriers[id].generation++;
        yashy_condvar_broadcast(&yashy_barriers[id].changed);
    } else {
        while (yashy_barriers[id].generation == generation) {
            yashy_condvar_wait(&yashy_barriers[id].changed, &yashy_barriers[id].mutex);
        }
    }
    unsigned long long result = yashy_barriers[id].generation;
    yashy_lock_release(&yashy_barriers[id].mutex);
    return result;
}
