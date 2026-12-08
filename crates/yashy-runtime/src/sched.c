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
