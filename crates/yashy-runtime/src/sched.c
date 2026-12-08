/* Deterministic cooperative scheduler (phase 10, task 6).
 *
 * A single OS thread runs every Yashy task as a fiber: a task that would block
 * on a channel, a join or a timer yields to the scheduler instead of parking an
 * OS thread, and the scheduler resumes tasks in a fixed FIFO order. Because
 * there is one thread and the wake order is a queue, the same program produces
 * the same result and event trace at 1 and at N workers, which is what
 * `--deterministic` promises.
 *
 * This file is the engine. The runtime's `yashy_thread_spawn`/`yashy_chan_*`/
 * `yashy_sleep_ms` route here when `yashy_sched_active()` is true (set from
 * `YASHY_DETERMINISTIC=1` at `yashy_runtime_init`); otherwise they keep the
 * OS-thread path. The engine is independent of those wrappers so it can be
 * unit-tested on its own (`tests/sched.c`).
 *
 * The program's own thread is task 0 ("main"). It has no fiber: when it blocks
 * it calls the scheduler loop directly, and the loop returns as soon as main is
 * runnable again. Spawned tasks have their own stack and are resumed with
 * `swapcontext` (POSIX) or Windows fibers.
 */

#if defined(__APPLE__) && !defined(_XOPEN_SOURCE)
/* Apple's SDK guards the `ucontext` routines behind X/Open, and the macro has
 * to be set before any system header. */
#define _XOPEN_SOURCE 700
#endif

#include "yashy_runtime.h"
#include "yashy_sched.h"

#include <stddef.h>
#include <stdio.h>
#include <string.h>

#if defined(_WIN32)
#include <windows.h>
#else
#include <ucontext.h>
#endif

/* ---- Task records ----------------------------------------------------- */

enum sched_state { SCHED_READY, SCHED_RUNNING, SCHED_BLOCKED, SCHED_DONE };

typedef struct sched_chan sched_chan;

typedef struct sched_task {
    int handle;              /* 0 for main, 1-based for spawned tasks */
    yashy_thread_entry body; /* NULL for main */
    void *arg;               /* owned copy handed to `body` */
    enum sched_state state;
    /* Block reason. */
    sched_chan *block_chan;  /* channel this task is blocked on, or NULL */
    struct sched_task *join_target; /* task this one is joining, or NULL */
    int block_send;          /* 1 = blocked sending, 0 = blocked receiving */
    int block_delivered;     /* the blocked transfer completed (not just woke) */
    void *block_item;        /* stashed value for a blocked send / recv target */
    long long block_item_size;
    long long wake_vclock;   /* for a timed block; -1 when not timed */
    /* Fiber context (spawned tasks only). */
#if defined(_WIN32)
    void *fiber;
#else
    ucontext_t ctx;
#endif
    void *stack;
    size_t stack_size;
    struct sched_task *next_ready; /* FIFO link while on one queue */
} sched_task;

struct sched_chan {
    long long capacity;
    long long slot_size; /* 0 until first use fixes it */
    unsigned char *slots;
    long long head;
    long long count;
    int closed;
    sched_task *recv_head, *recv_tail; /* FIFO of blocked receivers */
    sched_task *send_head, *send_tail; /* FIFO of blocked senders */
    long long id;          /* runtime wrapper's creation id, for dumps */
    sched_chan *next_all;  /* live-channel registry, for dumps */
};

typedef struct sched {
    int active;
    int started;
    int finished;
    int run_all;
    sched_task *main_task;
    sched_task **tasks;     /* spawned tasks, indexed by handle-1 */
    long long task_count;
    long long task_cap;
    sched_task *ready_head, *ready_tail;
    sched_task *current;
    long long vclock;
#if defined(_WIN32)
    void *sched_fiber;      /* the scheduler's own fiber */
    void *main_fiber;       /* the caller's converted thread */
#endif
} sched;

static sched g_sched;
static void sched_run_until_ready(void);

/* Every live channel, newest first. Maintained at creation/free so a
 * state dump can enumerate channels no task is blocked on (the
 * wrapper's owner may simply be holding one). */
static sched_chan *g_chans_live = NULL;

/* ---- Ready queue ------------------------------------------------------ */

static void ready_push(sched_task *t) {
    t->next_ready = NULL;
    if (g_sched.ready_tail == NULL) {
        g_sched.ready_head = g_sched.ready_tail = t;
    } else {
        g_sched.ready_tail->next_ready = t;
        g_sched.ready_tail = t;
    }
}

static sched_task *ready_pop(void) {
    sched_task *t = g_sched.ready_head;
    if (t == NULL) {
        return NULL;
    }
    g_sched.ready_head = t->next_ready;
    if (g_sched.ready_head == NULL) {
        g_sched.ready_tail = NULL;
    }
    t->next_ready = NULL;
    return t;
}

static sched_task *sched_find(int handle) {
    if (handle <= 0 || handle > g_sched.task_count) {
        return NULL;
    }
    return g_sched.tasks[handle - 1];
}

/* ---- Fiber context switch --------------------------------------------- */

static void sched_yield_to_scheduler(void);

/* Record one deterministic-scheduler task event when tracing is on. The
 * hook is a no-op without YASHY_TRACE_FILE, so the untraced path pays one
 * branch per resume. `ptr` carries the task handle, which is what makes
 * the recorded schedule comparable across runs. */
static void sched_trace(int kind, int handle) {
    yashy_trace_record(kind, 0, YASHY_TRACE_CALLER(), (unsigned long long)handle);
}

#if defined(_WIN32)
static void WINAPI sched_task_trampoline(void *raw) {
    sched_task *t = (sched_task *)raw;
    t->body(t->arg);
    t->state = SCHED_DONE;
    sched_trace(YASHY_TRACE_TASK_END, t->handle);
    sched_yield_to_scheduler();
    /* Not reached: the scheduler never resumes a DONE task. */
    SwitchToFiber(g_sched.sched_fiber);
}
#else
static void sched_task_trampoline(void) {
    sched_task *t = g_sched.current;
    t->body(t->arg);
    t->state = SCHED_DONE;
    sched_trace(YASHY_TRACE_TASK_END, t->handle);
    sched_yield_to_scheduler();
    /* Not reached. */
}
#endif

/* Resume `t`; must be called from the scheduler loop. */
static void sched_resume(sched_task *t) {
    g_sched.current = t;
    t->state = SCHED_RUNNING;
    sched_trace(YASHY_TRACE_TASK_START, t->handle);
#if defined(_WIN32)
    SwitchToFiber(t->fiber);
#else
    swapcontext(&g_sched.main_task->ctx, &t->ctx);
#endif
}

/* Leave the running task and return to the loop. */
static void sched_yield_to_scheduler(void) {
    sched_task *self = g_sched.current;
    g_sched.current = NULL;
    if (self->state == SCHED_RUNNING) {
        sched_trace(YASHY_TRACE_TASK_YIELD, self->handle);
        self->state = SCHED_BLOCKED;
    }
#if defined(_WIN32)
    SwitchToFiber(g_sched.sched_fiber);
#else
    swapcontext(&self->ctx, &g_sched.main_task->ctx);
#endif
}

/* Suspend the current task until something makes it runnable. Main drives the
 * loop itself; a spawned task yields to it. */
static void sched_suspend(void) {
    if (g_sched.current == g_sched.main_task) {
        sched_trace(YASHY_TRACE_TASK_YIELD, 0);
#if defined(_WIN32)
        SwitchToFiber(g_sched.sched_fiber);
#else
        sched_run_until_ready();
#endif
        sched_trace(YASHY_TRACE_TASK_START, 0);
    } else {
        sched_yield_to_scheduler();
    }
}

/* ---- Wait queues on a channel ----------------------------------------- */

static void chan_wake(sched_task *t) {
    t->block_chan = NULL;
    t->block_send = 0;
    t->state = SCHED_READY;
    /* Main is never scheduled through the ready queue: the loop exits when it
     * is READY, and a stale queue node would be popped by the next block. */
    if (t != g_sched.main_task) {
        ready_push(t);
    }
}

/* Move queued values between the ring and blocked tasks, waking whichever
 * tasks the move makes runnable. The scheduler resumes them in FIFO order. */
static void chan_requeue(sched_chan *c) {
    while (c->count < c->capacity && c->send_head != NULL) {
        sched_task *s = c->send_head;
        c->send_head = s->next_ready;
        if (c->send_head == NULL) {
            c->send_tail = NULL;
        }
        long long tail = (c->head + c->count) % c->capacity;
        memcpy(c->slots + tail * c->slot_size, s->block_item, (size_t)c->slot_size);
        c->count++;
        s->block_delivered = 1;
        chan_wake(s);
    }
    while (c->count > 0 && c->recv_head != NULL) {
        sched_task *r = c->recv_head;
        c->recv_head = r->next_ready;
        if (c->recv_head == NULL) {
            c->recv_tail = NULL;
        }
        if (r->block_item_size != c->slot_size) {
            void *grown = yashy_os_realloc(r->block_item, (size_t)c->slot_size);
            if (grown == NULL) {
                /* Cannot deliver: wake it so it reports failure, don't lose
                 * the value. */
                chan_wake(r);
                break;
            }
            r->block_item = grown;
            r->block_item_size = c->slot_size;
        }
        memcpy(r->block_item, c->slots + c->head * c->slot_size, (size_t)c->slot_size);
        c->head = (c->head + 1) % c->capacity;
        c->count--;
        r->block_delivered = 1;
        chan_wake(r);
    }
}

/* ---- Public engine API ------------------------------------------------ */

int yashy_sched_active(void) {
    return g_sched.active;
}

long long yashy_sched_now_ms(void) {
    return g_sched.vclock;
}

sched_chan *yashy_sched_chan_new(long long capacity) {
    if (capacity < 1) {
        capacity = 1;
    }
    sched_chan *c = (sched_chan *)yashy_os_calloc(1, sizeof *c);
    if (c == NULL) {
        return NULL;
    }
    c->capacity = capacity;
    c->next_all = g_chans_live;
    g_chans_live = c;
    return c;
}

void yashy_sched_chan_free(sched_chan *c) {
    if (c == NULL) {
        return;
    }
    sched_chan **link = &g_chans_live;
    while (*link != NULL && *link != c) {
        link = &(*link)->next_all;
    }
    if (*link == c) {
        *link = c->next_all;
    }
    yashy_os_free(c->slots);
    yashy_os_free(c);
}

void yashy_sched_chan_set_id(sched_chan *chan, long long id) {
    if (chan != NULL) {
        chan->id = id;
    }
}

long long yashy_sched_current_handle(void) {
    if (!g_sched.active) {
        return -2;
    }
    return g_sched.current != NULL ? g_sched.current->handle : 0;
}

/* One task row: handle, state, and why it is parked (or `-`). */
static void sched_dump_task(FILE *out, const sched_task *t) {
    if (t == NULL) {
        return;
    }
    const char *state = "ready";
    switch (t->state) {
    case SCHED_RUNNING:
        state = "running";
        break;
    case SCHED_BLOCKED:
        state = "blocked";
        break;
    case SCHED_DONE:
        state = "done";
        break;
    default:
        break;
    }
    fprintf(out, "task %d %s", t->handle, state);
    if (t->block_chan != NULL) {
        fprintf(out, " chan=%lld %s%s", t->block_chan->id,
                t->block_send ? "send" : "recv",
                t->block_delivered ? " delivered" : "");
    } else if (t->join_target != NULL) {
        fprintf(out, " join=%d", t->join_target->handle);
    } else if (t->wake_vclock >= 0 && t->state == SCHED_BLOCKED) {
        fprintf(out, " sleep_until=%lld", t->wake_vclock);
    } else {
        fprintf(out, " -");
    }
    fprintf(out, "\n");
}

/* ---- Checkpoints (in-process rewind, phase 2b) ------------------------
 *
 * A checkpoint is a deep copy of everything the scheduler needs to
 * resume the spawned tasks from the capture point: the virtual clock,
 * per-task scalar state, fiber stacks, saved contexts and blocked
 * transfer stashes, plus every live channel's ring and wait queues.
 * Restore copies it all back. POSIX only — a Windows fiber context
 * is an opaque OS object and cannot be copied (see yashy_sched.h).
 * The main task's stack/context are not captured: main drives the
 * rewind, and its own continuation is wherever the caller is. When
 * heap tracking is on, the checkpoint also carries a heap snapshot;
 * restore then rewinds heap bytes/liveness and relinks the scheduler
 * registries (task array, channel list, mutex list) into it.
 */

typedef struct {
        int handle;
        int state;
        int block_send;
        int block_delivered;
        long long wake_vclock;
        long long block_chan_index; /* registry index, -1 when none */
        long long join_handle;      /* -1 none, else target handle */
        long long block_item_size;
        unsigned char *block_item;
        unsigned char *stack;
        size_t stack_size;
#if !defined(_WIN32)
        ucontext_t ctx;
#endif
    } checkpoint_task;

typedef struct {
        sched_chan *ptr;
        long long id;
        long long capacity;
        long long slot_size;
        long long head;
        long long count;
        int closed;
        unsigned char *slots;
        long long *senders;   /* handles, FIFO */
        long long n_senders;
        long long *receivers; /* handles, FIFO */
        long long n_receivers;
    } checkpoint_chan;

struct sched_checkpoint {
    long long vclock;
    long long returns; /* capture() returns so far: 1 fresh, 2 rewound */
    /* Spawned tasks, by handle-1. */
    long long task_count;
    checkpoint_task *tasks;
    /* Main task scalar state (no stack/context, by design). */
    int main_state;
    int main_block_send;
    int main_block_delivered;
    long long main_wake_vclock;
    long long main_block_chan_index;
    long long main_join_handle;
    /* Live channels in registry order at capture. */
    long long chan_count;
    checkpoint_chan *chans;
    /* Ready queue order (handles, FIFO) at capture. */
    long long *ready_order;
    long long n_ready;
    /* Live deterministic mutexes: creation id and holder task id. */
    long long mutex_count;
    long long *mutex_ids;
    long long *mutex_holders;
    /* Heap snapshot and the scheduler globals that point into it
     * (captured only when heap tracking is on; restore uses them to
     * relink the registries after the heap rewinds). */
    yashy_heap_checkpoint *heap;
    sched_task **tasks_array;
    long long task_cap;
    sched_chan *chans_head;
};

#if defined(_WIN32)

sched_checkpoint *yashy_sched_checkpoint_capture(void) {
    return NULL;
}

int yashy_sched_checkpoint_returns(const sched_checkpoint *checkpoint) {
    (void)checkpoint;
    return 0;
}

int yashy_sched_checkpoint_restore(sched_checkpoint *checkpoint) {
    (void)checkpoint;
    return 0;
}

void yashy_sched_checkpoint_free(sched_checkpoint *checkpoint) {
    (void)checkpoint;
}

/* A fiber context is not copyable, so there is no ring to build. The
 * Windows mechanism is restart-and-replay; these keep the interface
 * linkable and answer "none". */
int yashy_sched_checkpoint_ring_configure(long long every,
                                          long long budget_bytes) {
    (void)every;
    (void)budget_bytes;
    return 0;
}

void yashy_sched_checkpoint_ring_note(long long seq) {
    (void)seq;
}

sched_checkpoint *yashy_sched_checkpoint_ring_nearest(long long seq,
                                                      long long *at_index,
                                                      long long *of_count,
                                                      long long *replay_distance) {
    (void)seq;
    if (at_index != NULL) {
        *at_index = 0;
    }
    if (of_count != NULL) {
        *of_count = 0;
    }
    if (replay_distance != NULL) {
        *replay_distance = 0;
    }
    return NULL;
}

int yashy_sched_checkpoint_ring_count(void) {
    return 0;
}

int yashy_sched_checkpoint_ring_exhausted(void) {
    return 0;
}

void yashy_sched_checkpoint_ring_freeze(void) {
}

void yashy_sched_checkpoint_ring_free(void) {
}

size_t yashy_sched_checkpoint_size(const sched_checkpoint *checkpoint) {
    (void)checkpoint;
    return 0;
}

#else

/* Capture the running task's continuation and, in the same frame, a
 * copy of its stack. Returns 0 on the first pass and 1 when resumed
 * after a restore rewound here.
 *
 * The stack copy must be taken while this frame is still live: the
 * `stage` flag lives in it, and any later copy (from the caller) would
 * miss the flag's value. The copy is taken *after* `stage` is set to 1
 * and before it is reset, so the saved bytes carry stage == 1 while
 * the live frame returns with stage == 0. After a restore the stack
 * bytes are copied back and `setcontext` resumes right after
 * `getcontext`, reading stage == 1 from the restored frame: that is
 * how the rewound pass is told apart from the first one. `stage` must
 * be volatile so every access goes to the stack slot. */
static int sched_capture_here(ucontext_t *out, unsigned char *stack_copy,
                              size_t stack_size,
                              const unsigned char *stack_live) {
    volatile int stage = 0;
    if (getcontext(out) != 0) {
        return -1;
    }
    if (stage == 1) {
        return 1;
    }
    if (stack_copy == NULL || stack_live == NULL || stack_size == 0) {
        return -1;
    }
    stage = 1;
    memcpy(stack_copy, stack_live, stack_size);
    stage = 0;
    return 0;
}

static long long sched_chan_index(const sched_chan *c) {
    long long index = 0;
    for (sched_chan *walk = g_chans_live; walk != NULL; walk = walk->next_all) {
        if (walk == c) {
            return index;
        }
        index++;
    }
    return -1;
}

static long long sched_join_handle(const sched_task *t) {
    return t->join_target != NULL ? t->join_target->handle : -1;
}

static void sched_checkpoint_dispose(sched_checkpoint *cp) {
    if (cp == NULL) {
        return;
    }
    yashy_heap_checkpoint_free(cp->heap);
    for (long long i = 0; i < cp->task_count; i++) {
        yashy_os_free(cp->tasks[i].block_item);
        yashy_os_free(cp->tasks[i].stack);
    }
    yashy_os_free(cp->tasks);
    for (long long i = 0; i < cp->chan_count; i++) {
        yashy_os_free(cp->chans[i].slots);
        yashy_os_free(cp->chans[i].senders);
        yashy_os_free(cp->chans[i].receivers);
    }
    yashy_os_free(cp->chans);
    yashy_os_free(cp->ready_order);
    yashy_os_free(cp->mutex_ids);
    yashy_os_free(cp->mutex_holders);
    yashy_os_free(cp);
}

sched_checkpoint *yashy_sched_checkpoint_capture(void) {
    if (!g_sched.active) {
        return NULL;
    }
    /* The checkpoint's own buffers are not part of the heap it
     * snapshots: bracket every allocation and the heap capture itself. */
    yashy_heap_checkpoint_freeze();
    sched_checkpoint *cp =
        (sched_checkpoint *)yashy_os_calloc(1, sizeof *cp);
    if (cp == NULL) {
        yashy_heap_checkpoint_unfreeze();
        return NULL;
    }
    cp->vclock = g_sched.vclock;
    cp->task_count = g_sched.task_count;
    cp->tasks_array = g_sched.tasks;
    cp->task_cap = g_sched.task_cap;
    cp->chans_head = g_chans_live;
    long long nchans = 0;
    for (sched_chan *c = g_chans_live; c != NULL; c = c->next_all) {
        nchans++;
    }
    cp->chan_count = nchans;
    if (cp->task_count > 0) {
        cp->tasks = (checkpoint_task *)yashy_os_calloc(
            (size_t)cp->task_count, sizeof *cp->tasks);
    }
    if (nchans > 0) {
        cp->chans = (checkpoint_chan *)yashy_os_calloc(
            (size_t)nchans, sizeof *cp->chans);
    }
    cp->mutex_count = yashy_sched_mutex_snapshot_count();
    if (cp->mutex_count > 0) {
        cp->mutex_ids = (long long *)yashy_os_malloc(
            (size_t)cp->mutex_count * sizeof *cp->mutex_ids);
        cp->mutex_holders = (long long *)yashy_os_malloc(
            (size_t)cp->mutex_count * sizeof *cp->mutex_holders);
    }
    if ((cp->task_count > 0 && cp->tasks == NULL) ||
        (nchans > 0 && cp->chans == NULL) ||
        (cp->mutex_count > 0 &&
         (cp->mutex_ids == NULL || cp->mutex_holders == NULL))) {
        sched_checkpoint_dispose(cp);
        yashy_heap_checkpoint_unfreeze();
        return NULL;
    }
    if (cp->mutex_count > 0) {
        (void)yashy_sched_mutex_snapshot_save(
            cp->mutex_ids, cp->mutex_holders, cp->mutex_count);
    }
    /* Take the heap snapshot before the continuation is captured: the
     * resumed stack copy (below) must be the one the scheduler restore
     * writes last, and the snapshot must not include the capture frame's
     * stage flag in its pre-set state. */
    cp->heap = yashy_heap_checkpoint_capture();
    if (yashy_heap_checkpoint_enabled() && cp->heap == NULL) {
        sched_checkpoint_dispose(cp);
        yashy_heap_checkpoint_unfreeze();
        return NULL;
    }

    /* The running spawned task (if any) captures its own continuation
     * first. Its stack copy is allocated before the call and taken
     * inside `sched_capture_here`, while the capture frame is live. On
     * a rewound resume we are back inside this call: report and return
     * the same checkpoint without recapturing. */
    sched_task *running = g_sched.current;
    long long running_index = -1;
    if (running != NULL && running != g_sched.main_task) {
        running_index = running->handle - 1;
        checkpoint_task *rt = &cp->tasks[running_index];
        rt->stack_size = running->stack_size;
        if (running->stack != NULL && running->stack_size > 0) {
            rt->stack = (unsigned char *)yashy_os_malloc(running->stack_size);
            if (rt->stack == NULL) {
                sched_checkpoint_dispose(cp);
                yashy_heap_checkpoint_unfreeze();
                return NULL;
            }
        }
        int resumed = sched_capture_here(&rt->ctx, rt->stack,
                                         running->stack_size, running->stack);
        cp->returns++;
        if (resumed > 0) {
            yashy_heap_checkpoint_unfreeze();
            return cp;
        }
        if (resumed < 0) {
            sched_checkpoint_dispose(cp);
            yashy_heap_checkpoint_unfreeze();
            return NULL;
        }
    } else {
        cp->returns++;
    }

    /* Main's scalar state. */
    if (g_sched.main_task != NULL) {
        const sched_task *m = g_sched.main_task;
        cp->main_state = m->state;
        cp->main_block_send = m->block_send;
        cp->main_block_delivered = m->block_delivered;
        cp->main_wake_vclock = m->wake_vclock;
        cp->main_block_chan_index = sched_chan_index(m->block_chan);
        cp->main_join_handle = sched_join_handle(m);
    }

    for (long long i = 0; i < cp->task_count; i++) {
        sched_task *t = g_sched.tasks[i];
        if (t == NULL) {
            continue;
        }
        checkpoint_task *dst = &cp->tasks[i];
        dst->handle = t->handle;
        dst->state = t->state;
        dst->block_send = t->block_send;
        dst->block_delivered = t->block_delivered;
        dst->wake_vclock = t->wake_vclock;
        dst->block_chan_index = sched_chan_index(t->block_chan);
        dst->join_handle = sched_join_handle(t);
        dst->block_item_size = t->block_item_size;
        if (t->block_item != NULL && t->block_item_size > 0) {
            dst->block_item =
                (unsigned char *)yashy_os_malloc((size_t)t->block_item_size);
            if (dst->block_item != NULL) {
                memcpy(dst->block_item, t->block_item,
                       (size_t)t->block_item_size);
            }
        }
        if (i != running_index) {
            dst->stack_size = t->stack_size;
            if (t->stack != NULL && t->stack_size > 0) {
                dst->stack =
                    (unsigned char *)yashy_os_malloc(t->stack_size);
                if (dst->stack != NULL) {
                    memcpy(dst->stack, t->stack, t->stack_size);
                }
            }
            memcpy(&dst->ctx, &t->ctx, sizeof(ucontext_t));
        }
    }

    long long ci = 0;
    for (sched_chan *c = g_chans_live; c != NULL; c = c->next_all, ci++) {
        checkpoint_chan *dst = &cp->chans[ci];
        dst->ptr = c;
        dst->id = c->id;
        dst->capacity = c->capacity;
        dst->slot_size = c->slot_size;
        dst->head = c->head;
        dst->count = c->count;
        dst->closed = c->closed;
        if (c->slots != NULL && c->slot_size > 0 && c->capacity > 0) {
            size_t bytes = (size_t)(c->capacity * c->slot_size);
            dst->slots = (unsigned char *)yashy_os_malloc(bytes);
            if (dst->slots != NULL) {
                memcpy(dst->slots, c->slots, bytes);
            }
        }
        for (int side = 0; side < 2; side++) {
            sched_task *head = side == 0 ? c->send_head : c->recv_head;
            long long n = 0;
            for (sched_task *w = head; w != NULL; w = w->next_ready) {
                n++;
            }
            long long *list = NULL;
            if (n > 0) {
                list = (long long *)yashy_os_malloc((size_t)n * sizeof(long long));
            }
            long long at = 0;
            for (sched_task *w = head; w != NULL; w = w->next_ready) {
                if (list != NULL) {
                    list[at] = w->handle;
                }
                at++;
            }
            if (side == 0) {
                dst->senders = list;
                dst->n_senders = n;
            } else {
                dst->receivers = list;
                dst->n_receivers = n;
            }
        }
    }

    long long nready = 0;
    for (sched_task *w = g_sched.ready_head; w != NULL; w = w->next_ready) {
        nready++;
    }
    cp->n_ready = nready;
    if (nready > 0) {
        cp->ready_order =
            (long long *)yashy_os_malloc((size_t)nready * sizeof(long long));
    }
    long long at = 0;
    for (sched_task *w = g_sched.ready_head; w != NULL; w = w->next_ready) {
        if (cp->ready_order != NULL) {
            cp->ready_order[at] = w->handle;
        }
        at++;
    }
    yashy_heap_checkpoint_unfreeze();
    return cp;
}

int yashy_sched_checkpoint_returns(const sched_checkpoint *checkpoint) {
    return checkpoint != NULL ? (int)checkpoint->returns : 0;
}

static sched_chan *sched_chan_from_index(long long index) {
    if (index < 0) {
        return NULL;
    }
    long long at = 0;
    for (sched_chan *c = g_chans_live; c != NULL; c = c->next_all, at++) {
        if (at == index) {
            return c;
        }
    }
    return NULL;
}

static sched_task *sched_task_from_handle(long long handle) {
    if (handle == 0) {
        return g_sched.main_task;
    }
    return handle > 0 ? sched_find((int)handle) : NULL;
}

int yashy_sched_checkpoint_restore(sched_checkpoint *cp) {
    if (!g_sched.active || cp == NULL) {
        return 0;
    }
    /* Validate before mutating: every captured task slot and channel
     * must still be live (the capture-to-restore contract). */
    for (long long i = 0; i < cp->task_count; i++) {
        if (i >= g_sched.task_count || g_sched.tasks[i] == NULL) {
            return 0;
        }
    }
    for (long long i = 0; i < cp->chan_count; i++) {
        if (sched_chan_index(cp->chans[i].ptr) < 0) {
            return 0;
        }
    }
    int heap_mode = cp->heap != NULL;
    if (heap_mode) {
        /* The heap restore rewinds program bytes and releases the
         * blocks created after the capture. Point the registries at
         * their captured counterparts first: the captured mutex
         * structs are about to be resurrected and the later ones freed,
         * so the registry must no longer link them. */
        if (!yashy_sched_mutex_snapshot_relink(
                cp->mutex_ids, cp->mutex_count)) {
            return 0;
        }
        if (!yashy_heap_checkpoint_restore(cp->heap)) {
            return 0;
        }
        g_sched.tasks = cp->tasks_array;
        g_sched.task_cap = cp->task_cap;
        g_chans_live = cp->chans_head;
    }
    if (!yashy_sched_mutex_snapshot_restore(
            cp->mutex_ids, cp->mutex_holders, cp->mutex_count)) {
        return 0;
    }

    if (!heap_mode) {
        /* Tasks spawned after the capture never happened. With a heap
         * checkpoint they were already released by the heap restore,
         * and the captured task array (with its captured slots) was
         * put back above. */
        for (long long i = cp->task_count; i < g_sched.task_count; i++) {
            sched_task *t = g_sched.tasks[i];
            if (t != NULL) {
                yashy_os_free(t->block_item);
                yashy_os_free(t->stack);
                yashy_os_free(t->arg);
                yashy_os_free(t);
                g_sched.tasks[i] = NULL;
            }
        }
    }
    g_sched.task_count = cp->task_count;

    /* Channels first, so task block pointers can relink to them. */
    for (long long i = 0; i < cp->chan_count; i++) {
        checkpoint_chan *src = &cp->chans[i];
        sched_chan *c = src->ptr;
        size_t bytes = (size_t)(src->capacity * src->slot_size);
        if (c->slots == NULL && bytes > 0) {
            c->slots = (unsigned char *)yashy_os_malloc(bytes);
        }
        c->slot_size = src->slot_size;
        c->head = src->head;
        c->count = src->count;
        c->closed = src->closed;
        if (c->slots != NULL && src->slots != NULL && bytes > 0) {
            memcpy(c->slots, src->slots, bytes);
        }
        c->send_head = c->send_tail = NULL;
        c->recv_head = c->recv_tail = NULL;
    }

    for (long long i = 0; i < cp->task_count; i++) {
        checkpoint_task *src = &cp->tasks[i];
        sched_task *t = g_sched.tasks[i];
        t->state = src->state;
        t->block_send = src->block_send;
        t->block_delivered = src->block_delivered;
        t->wake_vclock = src->wake_vclock;
        t->block_chan = sched_chan_from_index(src->block_chan_index);
        t->join_target = sched_task_from_handle(src->join_handle);
        if (src->block_item_size > 0 && src->block_item != NULL) {
            if (t->block_item_size != src->block_item_size) {
                unsigned char *grown = (unsigned char *)yashy_os_realloc(
                    t->block_item, (size_t)src->block_item_size);
                if (grown != NULL) {
                    t->block_item = grown;
                    t->block_item_size = src->block_item_size;
                }
            }
            if (t->block_item != NULL) {
                memcpy(t->block_item, src->block_item,
                       (size_t)src->block_item_size);
            }
        }
        if (t->stack != NULL && src->stack != NULL &&
            t->stack_size >= src->stack_size) {
            memcpy(t->stack, src->stack, src->stack_size);
        }
        memcpy(&t->ctx, &src->ctx, sizeof(ucontext_t));
        t->next_ready = NULL;
    }

    /* Main's scalar state. Its blocked markers are restored so a later
     * dump lines up with the capture point, but it is running here by
     * definition: it drives the rewind. */
    if (g_sched.main_task != NULL) {
        sched_task *m = g_sched.main_task;
        m->state = SCHED_RUNNING;
        m->block_send = cp->main_block_send;
        m->block_delivered = cp->main_block_delivered;
        m->wake_vclock = cp->main_wake_vclock;
        m->block_chan = sched_chan_from_index(cp->main_block_chan_index);
        m->join_target = sched_task_from_handle(cp->main_join_handle);
    }

    /* Wait queues, FIFO from the capture. Main is skipped on purpose:
     * it is the task driving the rewind, so it cannot be waiting; a
     * stale queue entry would let the scheduler resume it from a
     * context that was never captured. */
    for (long long i = 0; i < cp->chan_count; i++) {
        checkpoint_chan *src = &cp->chans[i];
        sched_chan *c = src->ptr;
        for (int side = 0; side < 2; side++) {
            long long *list = side == 0 ? src->senders : src->receivers;
            long long n = side == 0 ? src->n_senders : src->n_receivers;
            sched_task **head = side == 0 ? &c->send_head : &c->recv_head;
            sched_task **tail = side == 0 ? &c->send_tail : &c->recv_tail;
            for (long long k = 0; k < n; k++) {
                sched_task *w = sched_find((int)list[k]);
                if (w == NULL || w == g_sched.main_task) {
                    continue;
                }
                w->next_ready = NULL;
                if (*tail != NULL) {
                    (*tail)->next_ready = w;
                } else {
                    *head = w;
                }
                *tail = w;
            }
        }
    }

    /* Ready queue, then the rewound running task rejoins it. */
    g_sched.ready_head = g_sched.ready_tail = NULL;
    if (g_sched.main_task != NULL) {
        g_sched.main_task->next_ready = NULL;
    }
    for (long long k = 0; k < cp->n_ready; k++) {
        sched_task *w = sched_find((int)cp->ready_order[k]);
        if (w != NULL && w != g_sched.main_task) {
            ready_push(w);
        }
    }
    for (long long i = 0; i < cp->task_count; i++) {
        sched_task *t = g_sched.tasks[i];
        if (t->state == SCHED_RUNNING && t != g_sched.current) {
            t->state = SCHED_READY;
            ready_push(t);
        }
    }

    g_sched.vclock = cp->vclock;
    return 1;
}

void yashy_sched_checkpoint_free(sched_checkpoint *cp) {
    sched_checkpoint_dispose(cp);
}

/* ---- The checkpoint ring ---------------------------------------------- */

#define YASHY_CHECKPOINT_RING_MAX 64

typedef struct {
    sched_checkpoint *checkpoint;
    long long seq;
    long long bytes;
} sched_ring_entry;

static struct {
    int configured;
    int frozen;    /* a session asked to stop capturing */
    int capturing; /* a capture is in progress (no re-entry) */
    int exhausted; /* the byte budget ran out */
    int full;      /* the fixed slot count ran out */
    long long every;
    long long budget;
    long long used;
    long long count;
    sched_ring_entry entries[YASHY_CHECKPOINT_RING_MAX];
} g_ring;

size_t yashy_sched_checkpoint_size(const sched_checkpoint *cp) {
    if (cp == NULL) {
        return 0;
    }
    size_t total = sizeof *cp;
    for (long long i = 0; i < cp->task_count; i++) {
        total += cp->tasks[i].stack_size;
        if (cp->tasks[i].block_item_size > 0) {
            total += (size_t)cp->tasks[i].block_item_size;
        }
    }
    for (long long i = 0; i < cp->chan_count; i++) {
        total += (size_t)(cp->chans[i].capacity * cp->chans[i].slot_size);
        total += (size_t)(cp->chans[i].n_senders * sizeof(long long));
        total += (size_t)(cp->chans[i].n_receivers * sizeof(long long));
    }
    total += (size_t)(cp->n_ready * sizeof(long long));
    total += (size_t)(cp->mutex_count * 2 * sizeof(long long));
    total += yashy_heap_checkpoint_bytes(cp->heap);
    return total;
}

int yashy_sched_checkpoint_ring_configure(long long every,
                                          long long budget_bytes) {
    yashy_sched_checkpoint_ring_free();
    if (every <= 0) {
        return 0;
    }
    g_ring.configured = 1;
    g_ring.every = every;
    g_ring.budget = budget_bytes > 0 ? budget_bytes : 0;
    return 1;
}

void yashy_sched_checkpoint_ring_note(long long seq) {
    if (!g_ring.configured || g_ring.frozen || g_ring.capturing ||
        g_ring.exhausted || g_ring.full) {
        return;
    }
    if (!g_sched.active || seq <= 0 || seq % g_ring.every != 0) {
        return;
    }
    g_ring.capturing = 1;
    sched_checkpoint *cp = yashy_sched_checkpoint_capture();
    g_ring.capturing = 0;
    if (cp == NULL) {
        return;
    }
    /* A capture taken inside a spawned task returns twice: the second
     * return is the rewound resume, not a fresh event boundary. Do not
     * append the same checkpoint again then. */
    if (yashy_sched_checkpoint_returns(cp) > 1) {
        return;
    }
    long long bytes = (long long)yashy_sched_checkpoint_size(cp);
    if (g_ring.budget > 0 && g_ring.used + bytes > g_ring.budget) {
        yashy_sched_checkpoint_free(cp);
        g_ring.exhausted = 1;
        return;
    }
    if (g_ring.count == YASHY_CHECKPOINT_RING_MAX) {
        yashy_sched_checkpoint_free(cp);
        g_ring.full = 1;
        return;
    }
    g_ring.entries[g_ring.count].checkpoint = cp;
    g_ring.entries[g_ring.count].seq = seq;
    g_ring.entries[g_ring.count].bytes = bytes;
    g_ring.count++;
    g_ring.used += bytes;
}

sched_checkpoint *yashy_sched_checkpoint_ring_nearest(long long seq,
                                                      long long *at_index,
                                                      long long *of_count,
                                                      long long *replay_distance) {
    if (at_index != NULL) {
        *at_index = 0;
    }
    if (of_count != NULL) {
        *of_count = g_ring.count;
    }
    if (replay_distance != NULL) {
        *replay_distance = 0;
    }
    /* Entries are appended in increasing sequence order. */
    long long lo = 0;
    long long hi = g_ring.count;
    while (lo < hi) {
        long long mid = lo + (hi - lo) / 2;
        if (g_ring.entries[mid].seq <= seq) {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    if (lo == 0) {
        return NULL;
    }
    long long pick = lo - 1;
    if (at_index != NULL) {
        *at_index = pick + 1;
    }
    if (replay_distance != NULL) {
        *replay_distance = seq - g_ring.entries[pick].seq;
    }
    return g_ring.entries[pick].checkpoint;
}

int yashy_sched_checkpoint_ring_count(void) {
    return (int)g_ring.count;
}

int yashy_sched_checkpoint_ring_exhausted(void) {
    return g_ring.exhausted || g_ring.full;
}

void yashy_sched_checkpoint_ring_freeze(void) {
    g_ring.frozen = 1;
}

void yashy_sched_checkpoint_ring_free(void) {
    for (long long i = 0; i < g_ring.count; i++) {
        yashy_sched_checkpoint_free(g_ring.entries[i].checkpoint);
    }
    memset(&g_ring, 0, sizeof g_ring);
}

#endif

void yashy_sched_dump(FILE *out, long long seq) {
    fprintf(out, "seq %lld\n", seq);
    fprintf(out, "vclock %lld\n", g_sched.vclock);
    sched_dump_task(out, g_sched.main_task);
    for (long long i = 0; i < g_sched.task_count; i++) {
        sched_dump_task(out, g_sched.tasks[i]);
    }
    for (sched_chan *c = g_chans_live; c != NULL; c = c->next_all) {
        fprintf(out, "chan %lld count=%lld capacity=%lld closed=%d",
                c->id, c->count, c->capacity, c->closed);
        if (c->count > 0 && c->slot_size > 0) {
            long long shown = c->slot_size > 64 ? 64 : c->slot_size;
            fprintf(out, " items=");
            for (long long i = 0; i < c->count; i++) {
                long long slot = (c->head + i) % c->capacity;
                if (i > 0) {
                    fprintf(out, ",");
                }
                for (long long b = 0; b < shown; b++) {
                    fprintf(out, "%02x", c->slots[slot * c->slot_size + b]);
                }
            }
        }
        fprintf(out, "\n");
    }
}

int yashy_sched_spawn(yashy_thread_entry entry, const void *arg, long long arg_size) {
    if (entry == NULL || !g_sched.active) {
        return 0;
    }
    sched_task *t = (sched_task *)yashy_os_calloc(1, sizeof *t);
    if (t == NULL) {
        return 0;
    }
    if (arg != NULL && arg_size > 0) {
        t->arg = yashy_os_malloc((size_t)arg_size);
        if (t->arg == NULL) {
            yashy_os_free(t);
            return 0;
        }
        memcpy(t->arg, arg, (size_t)arg_size);
    }
    t->body = entry;
    t->state = SCHED_READY;
    t->wake_vclock = -1;
#if !defined(_WIN32)
    t->stack_size = 512 * 1024;
    t->stack = yashy_os_malloc(t->stack_size);
    if (t->stack == NULL) {
        yashy_os_free(t->arg);
        yashy_os_free(t);
        return 0;
    }
#endif

    long long handle = g_sched.task_count + 1;
    if (handle > g_sched.task_cap) {
        long long grown = g_sched.task_cap == 0 ? 8 : g_sched.task_cap * 2;
        sched_task **grown_tasks = (sched_task **)yashy_os_realloc(
            g_sched.tasks, (size_t)grown * sizeof *grown_tasks);
        if (grown_tasks == NULL) {
            yashy_os_free(t->stack);
            yashy_os_free(t->arg);
            yashy_os_free(t);
            return 0;
        }
        for (long long i = g_sched.task_cap; i < grown; i++) {
            grown_tasks[i] = NULL;
        }
        g_sched.tasks = grown_tasks;
        g_sched.task_cap = grown;
    }
    t->handle = (int)handle;
    g_sched.tasks[handle - 1] = t;
    g_sched.task_count = handle;

#if defined(_WIN32)
    t->fiber = CreateFiberEx(0, 0, 0, sched_task_trampoline, t);
    if (t->fiber == NULL) {
        yashy_os_free(t->arg);
        yashy_os_free(t);
        g_sched.tasks[handle - 1] = NULL;
        g_sched.task_count = handle - 1;
        return 0;
    }
#else
    getcontext(&t->ctx);
    t->ctx.uc_stack.ss_sp = t->stack;
    t->ctx.uc_stack.ss_size = t->stack_size;
    t->ctx.uc_link = &g_sched.main_task->ctx;
    makecontext(&t->ctx, sched_task_trampoline, 0);
#endif
    ready_push(t);
    sched_trace(YASHY_TRACE_TASK_CREATE, t->handle);
    return (int)handle;
}

void yashy_sched_sleep(long long ms) {
    if (!g_sched.active || ms <= 0) {
        return;
    }
    sched_task *t = g_sched.current;
    if (t == NULL) {
        return;
    }
    t->wake_vclock = g_sched.vclock + ms;
    t->block_chan = NULL;
    t->join_target = NULL;
    t->state = SCHED_BLOCKED;
    sched_suspend();
}

int yashy_sched_join(int handle) {
    if (!g_sched.active) {
        return 1;
    }
    sched_task *target = sched_find(handle);
    if (target == NULL) {
        return 1;
    }
    if (target->state == SCHED_DONE) {
        return 0;
    }
    sched_task *t = g_sched.current;
    if (t == NULL) {
        return 1;
    }
    t->join_target = target;
    t->block_chan = NULL;
    t->wake_vclock = -1;
    t->state = SCHED_BLOCKED;
    sched_suspend();
    t->join_target = NULL;
    int done = target->state == SCHED_DONE;
    return done ? 0 : 1;
}

char yashy_sched_chan_send(sched_chan *c, const void *item, long long size) {
    if (c == NULL || item == NULL || size <= 0 || !g_sched.active) {
        return 0;
    }
    sched_task *t = g_sched.current;
    if (t == NULL) {
        return 0;
    }
    if (c->closed) {
        return 0;
    }
    if (c->slot_size == 0) {
        c->slot_size = size;
        c->slots = (unsigned char *)yashy_os_malloc((size_t)(c->capacity * size));
        if (c->slots == NULL) {
            return 0;
        }
    } else if (c->slot_size != size) {
        return 0;
    }
    if (c->count == c->capacity) {
        if (t->block_item_size != size) {
            void *grown = yashy_os_realloc(t->block_item, (size_t)size);
            if (grown == NULL) {
                return 0;
            }
            t->block_item = grown;
            t->block_item_size = size;
        }
        memcpy(t->block_item, item, (size_t)size);
        t->block_delivered = 0;
        t->block_chan = c;
        t->block_send = 1;
        t->wake_vclock = -1;
        t->state = SCHED_BLOCKED;
        if (c->send_tail == NULL) {
            c->send_head = c->send_tail = t;
        } else {
            c->send_tail->next_ready = t;
            c->send_tail = t;
        }
        t->next_ready = NULL;
        sched_suspend();
        return t->block_delivered ? 1 : 0;
    }
    long long tail = (c->head + c->count) % c->capacity;
    memcpy(c->slots + tail * c->slot_size, item, (size_t)c->slot_size);
    c->count++;
    chan_requeue(c);
    return 1;
}

char yashy_sched_chan_recv(sched_chan *c, void *out_item, long long size) {
    if (c == NULL || out_item == NULL || size <= 0 || !g_sched.active) {
        return 0;
    }
    sched_task *t = g_sched.current;
    if (t == NULL) {
        return 0;
    }
    if (c->closed && c->count == 0) {
        return 0;
    }
    if (c->slot_size == 0) {
        c->slot_size = size;
        c->slots = (unsigned char *)yashy_os_malloc((size_t)(c->capacity * size));
        if (c->slots == NULL) {
            return 0;
        }
    } else if (c->slot_size != size) {
        return 0;
    }
    if (c->count == 0 && !c->closed) {
        if (t->block_item_size != size) {
            void *grown = yashy_os_realloc(t->block_item, (size_t)size);
            if (grown == NULL) {
                return 0;
            }
            t->block_item = grown;
            t->block_item_size = size;
        }
        t->block_delivered = 0;
        t->block_chan = c;
        t->block_send = 0;
        t->wake_vclock = -1;
        t->state = SCHED_BLOCKED;
        if (c->recv_tail == NULL) {
            c->recv_head = c->recv_tail = t;
        } else {
            c->recv_tail->next_ready = t;
            c->recv_tail = t;
        }
        t->next_ready = NULL;
        sched_suspend();
        if (!t->block_delivered) {
            return 0;
        }
        memcpy(out_item, t->block_item, (size_t)size);
        return 1;
    }
    memcpy(out_item, c->slots + c->head * c->slot_size, (size_t)c->slot_size);
    c->head = (c->head + 1) % c->capacity;
    c->count--;
    chan_requeue(c);
    return 1;
}

char yashy_sched_chan_try_recv(sched_chan *c, void *out_item, long long size) {
    if (c == NULL || out_item == NULL || size <= 0 || !g_sched.active) {
        return 0;
    }
    if (c->count == 0) {
        return 0;
    }
    if (c->slot_size == 0) {
        c->slot_size = size;
        c->slots = (unsigned char *)yashy_os_malloc((size_t)(c->capacity * size));
        if (c->slots == NULL) {
            return 0;
        }
    } else if (c->slot_size != size) {
        return 0;
    }
    memcpy(out_item, c->slots + c->head * c->slot_size, (size_t)c->slot_size);
    c->head = (c->head + 1) % c->capacity;
    c->count--;
    chan_requeue(c);
    return 1;
}

void yashy_sched_chan_close(sched_chan *c) {
    if (c == NULL || !g_sched.active) {
        return;
    }
    c->closed = 1;
    while (c->recv_head != NULL) {
        sched_task *r = c->recv_head;
        c->recv_head = r->next_ready;
        r->block_delivered = 0;
        chan_wake(r);
    }
    c->recv_tail = NULL;
    while (c->send_head != NULL) {
        sched_task *s = c->send_head;
        c->send_head = s->next_ready;
        s->block_delivered = 0;
        chan_wake(s);
    }
    c->send_tail = NULL;
}

/* ---- Completion and the run loop -------------------------------------- */

/* Called when a task has finished; wake its joiners. */
static void sched_finish_task(sched_task *done) {
    done->state = SCHED_DONE;
    for (long long i = 0; i < g_sched.task_count; i++) {
        sched_task *t = g_sched.tasks[i];
        if (t != NULL && t->state == SCHED_BLOCKED && t->join_target == done) {
            t->join_target = NULL;
            t->state = SCHED_READY;
            ready_push(t);
        }
    }
    if (g_sched.main_task->state == SCHED_BLOCKED &&
        g_sched.main_task->join_target == done) {
        g_sched.main_task->join_target = NULL;
        g_sched.main_task->state = SCHED_READY;
    }
}

static int sched_all_spawned_done(void) {
    for (long long i = 0; i < g_sched.task_count; i++) {
        sched_task *t = g_sched.tasks[i];
        if (t != NULL && t->state != SCHED_DONE) {
            return 0;
        }
    }
    return 1;
}

/* Advance the virtual clock to the next timed wake when nothing is runnable. */
static int sched_advance_clock(void) {
    long long next = -1;
    for (long long i = 0; i < g_sched.task_count; i++) {
        sched_task *t = g_sched.tasks[i];
        if (t != NULL && t->state == SCHED_BLOCKED && t->wake_vclock >= 0) {
            if (next < 0 || t->wake_vclock < next) {
                next = t->wake_vclock;
            }
        }
    }
    if (g_sched.main_task->state == SCHED_BLOCKED &&
        g_sched.main_task->wake_vclock >= 0) {
        if (next < 0 || g_sched.main_task->wake_vclock < next) {
            next = g_sched.main_task->wake_vclock;
        }
    }
    if (next < 0) {
        return 0;
    }
    g_sched.vclock = next;
    for (long long i = 0; i < g_sched.task_count; i++) {
        sched_task *t = g_sched.tasks[i];
        if (t != NULL && t->state == SCHED_BLOCKED && t->wake_vclock >= 0 &&
            t->wake_vclock <= g_sched.vclock) {
            t->wake_vclock = -1;
            t->state = SCHED_READY;
            ready_push(t);
        }
    }
    if (g_sched.main_task->state == SCHED_BLOCKED &&
        g_sched.main_task->wake_vclock >= 0 &&
        g_sched.main_task->wake_vclock <= g_sched.vclock) {
        g_sched.main_task->wake_vclock = -1;
        g_sched.main_task->state = SCHED_READY;
    }
    return 1;
}

/* Run spawned tasks until main is runnable again. Called from main's suspend. */
static void sched_run_until_ready(void) {
    sched_task *main = g_sched.main_task;
    while (main->state != SCHED_READY) {
        sched_task *t = ready_pop();
        if (t == NULL) {
            if (!sched_advance_clock()) {
                /* Nothing runnable and no timer: a real deadlock. */
                break;
            }
            continue;
        }
        sched_resume(t);
        g_sched.current = main;
        if (t->state == SCHED_DONE) {
            sched_finish_task(t);
        }
    }
    if (main->state == SCHED_READY) {
        main->state = SCHED_RUNNING;
    }
}

/* Run every spawned task to completion (the standalone engine entry point and
 * the `tests/sched.c` harness). */
static void sched_run_all(void) {
    while (!sched_all_spawned_done()) {
        sched_task *t = ready_pop();
        if (t == NULL) {
            if (!sched_advance_clock()) {
                break;
            }
            continue;
        }
        sched_resume(t);
        g_sched.current = g_sched.main_task;
        if (t->state == SCHED_DONE) {
            sched_finish_task(t);
        }
    }
}

#if defined(_WIN32)
static void WINAPI sched_loop_entry(void *unused) {
    (void)unused;
    for (;;) {
        if (g_sched.run_all) {
            sched_run_all();
        } else {
            sched_run_until_ready();
        }
        g_sched.current = g_sched.main_task;
        SwitchToFiber(g_sched.main_fiber);
    }
}
#endif

void yashy_sched_run(void) {
    if (!g_sched.active || g_sched.started) {
        return;
    }
    /* Only main drives the loop. An exit taken from inside a task leaves the
     * remaining tasks to process teardown, exactly as the OS-thread path does. */
    if (g_sched.current != g_sched.main_task) {
        return;
    }
    g_sched.started = 1;
#if defined(_WIN32)
    g_sched.run_all = 1;
    SwitchToFiber(g_sched.sched_fiber);
    g_sched.run_all = 0;
#else
    sched_run_all();
#endif
    g_sched.finished = 1;
}

/* Convert the caller's thread and create task 0. Called from
 * `yashy_runtime_init` when YASHY_DETERMINISTIC is set. */
void yashy_sched_init(long long base_ms) {
    if (g_sched.active) {
        return;
    }
    memset(&g_sched, 0, sizeof g_sched);
    g_sched.active = 1;
    g_sched.vclock = base_ms;
    g_sched.main_task = (sched_task *)yashy_os_calloc(1, sizeof *g_sched.main_task);
    if (g_sched.main_task == NULL) {
        g_sched.active = 0;
        return;
    }
    g_sched.main_task->handle = 0;
    g_sched.main_task->state = SCHED_RUNNING;
    g_sched.main_task->wake_vclock = -1;
    g_sched.current = g_sched.main_task;
#if defined(_WIN32)
    g_sched.main_fiber = ConvertThreadToFiberEx(NULL, 0);
    if (g_sched.main_fiber == NULL) {
        g_sched.active = 0;
        return;
    }
    g_sched.sched_fiber = CreateFiberEx(0, 0, 0, sched_loop_entry, NULL);
    if (g_sched.sched_fiber == NULL) {
        g_sched.active = 0;
        return;
    }
#endif
    sched_trace(YASHY_TRACE_TASK_CREATE, 0);
    sched_trace(YASHY_TRACE_TASK_START, 0);
}
