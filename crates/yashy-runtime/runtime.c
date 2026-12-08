/* `realpath` is POSIX.1-2008; without a feature-test macro the C11 mode used
 * by the runtime tests hides its declaration and the call fails to compile. */
#if !defined(_WIN32) && !defined(_POSIX_C_SOURCE)
#define _POSIX_C_SOURCE 200809L
#endif

#include "yashy_runtime.h"
#include "yashy_sched.h"

#include <ctype.h>
#include <errno.h>
#include <limits.h>
#include <setjmp.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>

/* Defined with the fault-boundary section further down; the string panics
 * above it resume at a guard or end the process through the same helper. */
static void yashy_fault_stop(void);

#if defined(_WIN32)
#include <direct.h>
#include <fcntl.h>
#include <io.h>
#if defined(_MSC_VER)
/* `_Interlocked*` lives here; the atomic helpers below need it before the
 * first use, which is in the trace hook far above the allocator counters. */
#include <intrin.h>
#endif
/* SRW locks and condition variables are Vista-era, and `_beginthreadex` is
 * the CRT's thread entry point: the body calls `printf` and `malloc`, so the
 * CRT is entitled to per-thread state that `CreateThread` would not set up. */
#ifndef _WIN32_WINNT
#define _WIN32_WINNT 0x0600
#endif
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <process.h>
#include <windows.h>
#else
#include <pthread.h>
#include <unistd.h>
/* Some C libraries hide realpath behind feature macros even when POSIX 2008
 * is requested. The prototype is stable, so declare it explicitly. */
extern char *realpath(const char *path, char *resolved_path);
#endif

/* `yashy_str_data`, defined with the string type further down, gives the bytes
 * of a string to the C functions that want a `const char*`. Declared here
 * because the printing and diagnostic functions come before it. */
static char *yashy_str_data(const yashy_str *s);
long long yashy_now_ms(void);
static void yashy_rc_flush(void);
int yashy_capability_has(const char *name);

/* ---- Runtime event trace -------------------------------------------------
 *
 * `yashyc trace --events` builds a debug binary, runs it with
 * `YASHY_TRACE_FILE` set and symbolises the recorded return addresses. The
 * runtime itself does no symbolisation and no JSON: it appends one small record
 * per event to a bounded in-memory table and writes it at exit. That keeps the
 * hot path to an atomic increment and one store, and makes the event order
 * deterministic (the table's order) rather than whichever thread got there
 * first by wall-clock time.
 *
 * Nothing is recorded unless the environment names a trace file. Programs that
 * never ask for a trace pay one cached `getenv` on the first traced operation.
 */
#define YASHY_TRACE_CAPACITY 16384

typedef struct {
    long long seq;
    int kind;
    long long size;
    unsigned long long pc;
    unsigned long long ptr;
    unsigned long long stack[3];
} yashy_trace_event_record;

static yashy_trace_event_record *yashy_trace_events = NULL;
static long long yashy_trace_next = 0;
static long long yashy_trace_dropped = 0;
static int yashy_trace_enabled = -1;
static int yashy_trace_registered = 0;
static const char *yashy_trace_path = NULL;
/* `YASHY_TRACE_STOP_AT=<seq>`: after recording that sequence number,
 * dump scheduler + lock state and stop the process with exit code
 * `YASHY_TRACE_STOP_EXIT`. The driver uses it for checkpoint
 * step-back by restart-and-replay; 0 (unset) never stops. */
static long long yashy_trace_stop_at = 0;
#define YASHY_TRACE_STOP_EXIT 86

static void yashy_trace_flush(void);
static void yashy_trace_stop_here(long long seq);
static void yashy_mutex_dump_all(FILE *out);

/* Thread-local storage and the two atomics the runtime needs, spelled once for
 * both compilers. MSVC's C front end rejects C11 `_Thread_local` and has none
 * of the `__sync_*` builtins, so the portable spelling is a macro plus two
 * helpers rather than a builtin at each use. */
#if defined(_MSC_VER)
#define YASHY_THREAD_LOCAL __declspec(thread)
static int yashy_atomic_claim(volatile int *flag) {
    return _InterlockedCompareExchange((volatile long *)flag, 1, 0) == 0;
}
static long long yashy_atomic_add(volatile long long *counter, long long delta) {
    return (long long)_InterlockedExchangeAdd64((volatile __int64 *)counter, delta);
}
#else
#define YASHY_THREAD_LOCAL __thread
static int yashy_atomic_claim(volatile int *flag) {
    return __sync_bool_compare_and_swap(flag, 0, 1);
}
static long long yashy_atomic_add(volatile long long *counter, long long delta) {
    return __sync_fetch_and_add(counter, delta);
}
#endif

static void yashy_trace_configure(void) {
    if (yashy_trace_enabled >= 0) {
        return;
    }
    yashy_trace_path = getenv("YASHY_TRACE_FILE");
    yashy_trace_enabled = yashy_trace_path != NULL && yashy_trace_path[0] != '\0';
    {
        const char *stop = getenv("YASHY_TRACE_STOP_AT");
        yashy_trace_stop_at = stop != NULL ? atoll(stop) : 0;
    }
    {
        /* In-process checkpoint ring for a debugger session: one
         * checkpoint every N events, bounded by an optional byte
         * budget. `note` is a no-op outside the deterministic
         * scheduler or when unsupported. */
        const char *every = getenv("YASHY_TRACE_CHECKPOINT_EVERY");
        if (every != NULL && every[0] != '\0') {
            const char *budget = getenv("YASHY_TRACE_CHECKPOINT_BUDGET");
            yashy_sched_checkpoint_ring_configure(
                atoll(every), budget != NULL ? atoll(budget) : 0);
        }
    }
    if (yashy_trace_enabled) {
        /* The table is 56 bytes per slot; keeping it static put a megabyte of
         * zeroes in every program's image. It exists only while a trace is
         * being recorded, which is also the only time the hook writes. */
        yashy_trace_events = (yashy_trace_event_record *)yashy_os_calloc(
            YASHY_TRACE_CAPACITY, sizeof(yashy_trace_event_record));
        if (yashy_trace_events == NULL) {
            yashy_trace_enabled = 0;
            return;
        }
    }
    if (yashy_trace_enabled && yashy_atomic_claim(&yashy_trace_registered)) {
        atexit(yashy_trace_flush);
    }
}

void yashy_trace_record(int kind, long long size, unsigned long long pc,
                        unsigned long long ptr) {
    yashy_trace_configure();
    if (!yashy_trace_enabled) {
        return;
    }
    /* Record the address relative to the image base. A position-independent
     * executable is loaded at a randomised address, and the symbolizer reads
     * image-relative offsets, so an absolute caller address would resolve to
     * `??` on every run. The sampler has always done this; the trace does it
     * too now, which is what lets an allocation report name a source line. */
    unsigned long long base = yashy_image_base();
    if (base != 0 && pc >= base) {
        pc -= base;
    }
    long long slot = yashy_atomic_add(&yashy_trace_next, 1);
    if (slot < YASHY_TRACE_CAPACITY && yashy_trace_events != NULL) {
        yashy_trace_events[slot].seq = slot + 1;
        yashy_trace_events[slot].kind = kind;
        yashy_trace_events[slot].size = size;
        yashy_trace_events[slot].pc = pc;
        yashy_trace_events[slot].ptr = ptr;
        /* The return address of the hook is the one frame that is safe to
         * read in an optimized build: deeper frames need frame pointers,
         * which Yashy does not require. The remaining slots stay zero. */
        yashy_trace_events[slot].stack[0] = pc;
        yashy_trace_events[slot].stack[1] = 0;
        yashy_trace_events[slot].stack[2] = 0;
    } else {
        yashy_atomic_add(&yashy_trace_dropped, 1);
    }
    /* The debugger's checkpoint ring is built from the same event
     * boundary: one capture every N recorded events. A capture from a
     * spawned task is that task's continuation, so it is skipped when
     * the scheduler is off (and on Windows, where capture refuses). */
    yashy_sched_checkpoint_ring_note(slot + 1);
    /* The stop hook is checked only on the tracing path, so a program
     * that never records a trace pays nothing for it. It fires only
     * under the deterministic scheduler, whose state is the dump. */
    if (yashy_trace_stop_at > 0 && slot + 1 == yashy_trace_stop_at &&
        yashy_sched_active()) {
        yashy_trace_stop_here(slot + 1);
    }
}

static void yashy_trace_flush(void) {
    if (!yashy_trace_enabled || yashy_trace_path == NULL || yashy_trace_events == NULL) {
        return;
    }
    FILE *out = fopen(yashy_trace_path, "w");
    if (out == NULL) {
        return;
    }
    long long count = yashy_trace_next < YASHY_TRACE_CAPACITY ? yashy_trace_next : YASHY_TRACE_CAPACITY;
    for (long long i = 0; i < count; i++) {
        fprintf(out, "%lld %d %lld %llx %llx %llx,%llx,%llx\n",
                yashy_trace_events[i].seq, yashy_trace_events[i].kind,
                yashy_trace_events[i].size, yashy_trace_events[i].pc,
                yashy_trace_events[i].ptr, yashy_trace_events[i].stack[0],
                yashy_trace_events[i].stack[1], yashy_trace_events[i].stack[2]);
    }
    fprintf(out, "# dropped %lld\n", yashy_trace_dropped);
    fclose(out);
}

/* The trace stop hook: flush the trace, dump scheduler and lock state
 * to `YASHY_TRACE_DUMP` (default: the trace path plus `.state`), and
 * stop with `YASHY_TRACE_STOP_EXIT`. `exit` (not `_exit`) so stdio
 * buffers — the program's stdout included — flush; the atexit trace
 * flush simply rewrites the identical table. */
static void yashy_trace_stop_here(long long seq) {
    yashy_trace_flush();
    const char *dump_path = getenv("YASHY_TRACE_DUMP");
    char *fallback = NULL;
    if (dump_path == NULL && yashy_trace_path != NULL) {
        size_t len = strlen(yashy_trace_path);
        fallback = (char *)yashy_os_malloc(len + 8);
        if (fallback != NULL) {
            memcpy(fallback, yashy_trace_path, len);
            memcpy(fallback + len, ".state", 7);
            dump_path = fallback;
        }
    }
    if (dump_path != NULL) {
        FILE *out = fopen(dump_path, "w");
        if (out != NULL) {
            yashy_sched_dump(out, seq);
            yashy_mutex_dump_all(out);
            fclose(out);
        }
    }
    exit(YASHY_TRACE_STOP_EXIT);
}

/* `yashy_str_release`, defined with the string type further down. The closure
 * environment releases the strings it captured, and it comes before the string
 * section. */
void yashy_str_release(yashy_str *s);

/* The startup accounting marks, defined in `startup.c`. They record a
 * timestamp only when `YASHY_STARTUP=1`; an ordinary run pays one branch. */
void yashy_startup_mark_init(void);
void yashy_startup_mark_args(void);

/* Thread-local storage, which the runtime uses wherever a `static` would
 * otherwise be shared mutable state:
 *
 * - the string arena, because a bump allocator has no lock and two threads
 *   taking the same block is a data race (see the string section);
 * - the stdout-mode flag below, because the switch it guards is idempotent and
 *   repeating it per thread is cheaper than sharing a flag. */

/* Yashy strings are byte strings, so `print_str("\n")` has to write exactly one
 * 0x0A byte. Windows opens stdout in text mode, where the C library rewrites
 * every 0x0A as 0x0D 0x0A before it reaches the operating system -- the byte the
 * program asked for is not the byte that comes out, and a program writing
 * anything other than text comes out corrupted. Switching stdout to binary mode
 * leaves the choice of line ending to the program, which is where it belongs.
 *
 * The switch happens once, before the first write. `_setmode` is idempotent, so
 * the flag is only there to keep it off the hot path -- and it is thread-local
 * rather than shared, because an unsynchronized `static` written by two threads
 * is a data race even when the work it guards is harmless to repeat. */
static void yashy_stdout_binary(void) {
#if defined(_WIN32)
    static YASHY_THREAD_LOCAL int already_switched = 0;
    if (!already_switched) {
        already_switched = 1;
        (void)_setmode(_fileno(stdout), _O_BINARY);
    }
#endif
}

/* Switch the process's standard streams out of text mode before any output.
 *
 * `yashy_stdout_binary` runs on the first Yashy `print`, but a program may
 * write first through a C function it declared itself (`printf`, `fwrite`),
 * and that write would still get the platform's line-ending translation while
 * every later `println` would not -- the same program, two conventions. The
 * entry point calls this once, so the program's stdout is byte-exact from its
 * first byte whichever way the bytes are written. */
/* Armed here rather than on the first counted allocation: a program whose only
 * blocks come from an arena (which is released all at once and is deliberately
 * not counted) still has to say "0 live allocations" at exit. Without the line
 * a leak test cannot tell "everything came back" from "the report never ran". */
static void yashy_leak_arm(void);

/* Drain any task still runnable when the program exits. */
static void yashy_sched_exit(void) {
    yashy_sched_run();
}

void yashy_runtime_init(void) {
    /* Heap checkpoints are opt-in and must be decided before any runtime
     * allocation, so the catalogue sees every block the run touches. */
    const char *heap_checkpoint = getenv("YASHY_CHECKPOINT_HEAP");
    if (heap_checkpoint != NULL && heap_checkpoint[0] == '1') {
        yashy_heap_checkpoint_enable();
    }
    yashy_stdout_binary();
    yashy_sample_configure();
    /* Decide tracing here, before any task can run: the table is allocated on
     * the path that enables it, and doing that once on the main thread keeps a
     * two-thread first event from racing two allocations. */
    yashy_trace_configure();
    yashy_leak_arm();
    /* Opt-in deterministic mode: one thread, cooperative tasks and a virtual
     * clock. Normal runs keep the OS scheduler. */
    const char *deterministic = getenv("YASHY_DETERMINISTIC");
    if (deterministic != NULL && deterministic[0] == '1') {
        const char *seed = getenv("YASHY_DETERMINISTIC_SEED");
        long long base = seed != NULL && seed[0] != '\0' ? atoll(seed) : 1700000000000LL;
        yashy_sched_init(base);
        if (yashy_sched_active()) {
            /* Main drives the loop only while it blocks, so a program that
             * returns without joining its tasks would otherwise drop them.
             * `yashy_sched_run` stops on a genuine deadlock, so this cannot
             * hang on a detached task that no one can wake. */
            (void)atexit(yashy_sched_exit);
        }
    }
    if (getenv("YASHY_RC_FILE") != NULL) {
        atexit(yashy_rc_flush);
    }
    /* Phase 11A's startup row: the init stage ends here, before the scheduler
     * loop or user code can run. The mark is a no-op unless YASHY_STARTUP=1. */
    yashy_startup_mark_init();
}

/* The observability sink: one JSON object per line on stderr, with a
 * stable schema. `YASHY_DETERMINISTIC=1` fixes the clock, so a
 * deterministic run is byte-identical. */

static long long yashy_log_clock_ms(void) {
    const char *requested = getenv("YASHY_DETERMINISTIC");
    if (requested != NULL && requested[0] == '1') {
        const char *seed = getenv("YASHY_DETERMINISTIC_SEED");
        return seed != NULL ? atoll(seed) : 1700000000000LL;
    }
    return yashy_now_ms();
}

void yashy_log_line(const char *fields) {
    if (getenv("YASHY_LOG") == NULL) {
        return;
    }
    fflush(stdout);
    fprintf(stderr, "{\"ts\":%lld", yashy_log_clock_ms());
    if (fields != NULL) {
        fprintf(stderr, ",%s", fields);
    }
    fprintf(stderr, "}\n");
    fflush(stderr);
}

static void yashy_log_escape(const char *text) {
    for (const unsigned char *p = (const unsigned char *)text; *p != '\0'; p++) {
        if (*p == '"' || *p == '\\') {
            fprintf(stderr, "\\%c", *p);
        } else if (*p < 0x20) {
            fprintf(stderr, "\\u%04x", *p);
        } else {
            fputc(*p, stderr);
        }
    }
}

void yashy_log_event(const char *level, const char *message) {
    if (getenv("YASHY_LOG") == NULL) {
        return;
    }
    fflush(stdout);
    fprintf(stderr, "{\"ts\":%lld,\"level\":\"%s\",\"message\":\"", yashy_log_clock_ms(), level);
    yashy_log_escape(message);
    fprintf(stderr, "\"}\n");
    fflush(stderr);
}

void yashy_metrics(const char *kind, const char *name, long long value) {
    if (getenv("YASHY_LOG") == NULL) {
        return;
    }
    fflush(stdout);
    fprintf(stderr, "{\"ts\":%lld,\"metric\":\"", yashy_log_clock_ms());
    yashy_log_escape(name);
    fprintf(stderr, "\",\"kind\":\"%s\",\"value\":%lld}\n", kind, value);
    fflush(stderr);
}

/* One I/O event per print call. The two frames skipped are this helper and
 * the `yashy_print_*` wrapper, so the recorded address belongs to the generated
 * call site and symbolises to the Yashy line that printed. */
static void yashy_trace_io(void) {
    yashy_trace_record(YASHY_TRACE_IO, 0, YASHY_TRACE_CALLER(), 0);
}

/* A whole line is written under one stream lock. `print` joins its arguments
 * and appends the newline in a single `yashy_print_line_str` call, but stdio
 * locks per call: without this, one thread's `fputc('\n')` can land between
 * another thread's text and its newline. The lock count is per thread and
 * recursive, so the `fwrite`/`fputc` inside it re-enter safely. */
#if defined(_WIN32)
#define yashy_lock_stream(stream) _lock_file(stream)
#define yashy_unlock_stream(stream) _unlock_file(stream)
#else
#define yashy_lock_stream(stream) flockfile(stream)
#define yashy_unlock_stream(stream) funlockfile(stream)
#endif

void yashy_print_str(const yashy_str *s) {
    if (s == NULL) {
        return;
    }
    yashy_trace_io();
    yashy_stdout_binary();
    fwrite(yashy_str_data(s), 1, (size_t)yashy_str_len(s), stdout);
}

void yashy_print_line_str(const yashy_str *s) {
    if (s == NULL) {
        return;
    }
    yashy_trace_io();
    yashy_stdout_binary();
    yashy_lock_stream(stdout);
    fwrite(yashy_str_data(s), 1, (size_t)yashy_str_len(s), stdout);
    fputc('\n', stdout);
    yashy_unlock_stream(stdout);
}

void yashy_print_line_stderr(const yashy_str *s) {
    if (s == NULL) {
        return;
    }
    yashy_trace_io();
    yashy_lock_stream(stderr);
    fwrite(yashy_str_data(s), 1, (size_t)yashy_str_len(s), stderr);
    fputc('\n', stderr);
    fflush(stderr);
    yashy_unlock_stream(stderr);
}

/* Writes the decimal digits straight into a stack buffer and hands them to
 * stdio. No `sprintf`, no `malloc`: printing a number is a formatting step,
 * not an allocation, and a loop that prints a million of them should not
 * touch the allocator a million times.
 *
 * `-(unsigned long long)value` is the magnitude without signed overflow, so
 * `LLONG_MIN` prints as itself instead of trapping or wrapping. */
void yashy_print_i64(long long value) {
    char digits[20];
    yashy_trace_io();
    unsigned long long magnitude =
        value < 0 ? 0ULL - (unsigned long long)value : (unsigned long long)value;
    size_t count = 0;
    do {
        digits[count++] = (char)('0' + (int)(magnitude % 10ULL));
        magnitude /= 10ULL;
    } while (magnitude != 0);
    yashy_stdout_binary();
    yashy_lock_stream(stdout);
    if (value < 0) {
        fputc('-', stdout);
    }
    while (count > 0) {
        fputc(digits[--count], stdout);
    }
    yashy_unlock_stream(stdout);
}

void yashy_print_f64(double value) {
    yashy_trace_io();
    yashy_stdout_binary();
    printf("%.17g", value);
}

/* ---- Live-allocation accounting --------------------------------------
 *
 * The two surfaces the compiler inserts ownership for are manual `alloc` /
 * `dealloc` and refcounted strings. Both go through `malloc`/`free` in this
 * file, so the runtime can count what is still live without a malloc
 * interposer or a debug CRT -- and that is what makes the leak tests runnable
 * on any machine the compiler itself runs on.
 *
 * Set `YASHY_LEAK_REPORT` to anything other than an empty string or `0` and
 * the runtime prints one line to stderr at process exit:
 *
 *     yashy: leak report: 0 live allocations
 *
 * Exit is what makes the report cover the paths that matter: returning from
 * `main`, `yashy_exit`, and the `exit` a panic takes all run `atexit`
 * handlers post-`main`, which is the only place "the program is over" is
 * known.
 *
 * Only whole allocations are counted, not bytes. A leak test asks "did every
 * block come back?", and a count answers exactly that; a byte total would
 * need the requested size stored beside every block, which is a change to the
 * allocator for a number nothing asserts. The arena's blocks are deliberately
 * not counted: an arena is released all at once by `arena_free_all`, and a
 * program that never calls it leaks by contract rather than by accident.
 *
 * The counters are updated with the platform's atomic add because
 * `yashy_alloc` and strings are safe to use from any thread; the report
 * itself runs once, at exit, on the thread that called `exit`. */

static volatile long long yashy_live_allocations = 0;
/* Headers the pointer API allocated. A by-value string is built in the
 * caller's storage and never touches this counter, so a program can prove it
 * allocated no header for a short string. */
static volatile long long yashy_str_header_allocations = 0;
/* Per-thread view so a test can count its own allocations while other
 * test threads are building strings. */
static YASHY_THREAD_LOCAL long long yashy_str_thread_headers = 0;
static int yashy_leak_report_armed = 0;

#if defined(_MSC_VER)
static void yashy_count_add(volatile long long *counter, long long delta) {
    (void)_InterlockedExchangeAdd64(counter, delta);
}
#else
static void yashy_count_add(volatile long long *counter, long long delta) {
    (void)__sync_add_and_fetch(counter, delta);
}
#endif

static void yashy_leak_report_at_exit(void) {
    fprintf(stderr, "yashy: leak report: %lld live allocations\n", yashy_live_allocations);
    fflush(stderr);
}

/* The live-allocation count right now. The leak report only speaks at exit;
 * a test that asks "did this operation allocate?" needs the number while the
 * program is still running. Not part of the generated-code contract. */
long long yashy_live_allocations_now(void) {
    return yashy_live_allocations;
}

/* A heap checkpoint rewinds the count with the blocks: a restored timeline's
 * leak report must describe the timeline, not the discarded one. Per-call-site
 * profiling counters stay monotonic — they are statistics, not state. */
void yashy_live_allocations_force(long long value) {
    yashy_live_allocations = value;
}

/* Registers the report. `yashy_runtime_init` calls this once at program entry,
 * and the allocation paths call it too so a runtime test that links the
 * allocator without the entry point still gets the line. The flag makes the
 * extra calls free, so the unguarded read is not a race worth a lock on the
 * allocation path. */
static void yashy_leak_arm(void) {
    if (yashy_leak_report_armed) {
        return;
    }
    yashy_leak_report_armed = 1;
    const char *requested = getenv("YASHY_LEAK_REPORT");
    if (requested != NULL && requested[0] != '\0' && requested[0] != '0') {
        (void)atexit(yashy_leak_report_at_exit);
    }
}

/* ---- Heap allocation -------------------------------------------------
 *
 * `yashy_alloc` over-allocates by two pointers plus up to `align - 1` bytes so
 * it can hand back a correctly aligned address on any platform, and it stashes
 * the address `malloc` returned plus a size-class tag immediately in front of
 * the aligned block. `yashy_free` walks back to that stash and routes by tag:
 * pooled blocks return to their size-class bin, direct blocks to the OS. The
 * alternative -- `aligned_alloc` on
 * POSIX and `_aligned_malloc`/`_aligned_free` on Windows -- would make the two
 * functions a matched pair that cannot be told apart from `malloc`/`free`, and
 * a program that mixed them would corrupt the heap instead of leaking. One
 * allocator, one free path, wrong in neither direction.
 *
 * The memory is zeroed: a safe `alloc` never exposes uninitialised bytes.
 * The explicit unsafe spelling `yashy_alloc_uninit` skips the memset; the
 * checker admits it only inside an `unsafe` block (E1405). Both paths share
 * the allocation arithmetic and bookkeeping. */

/* Rounds a requested alignment to something usable: a power of two no smaller
 * than a pointer. A zero, a negative, or a non-power-of-two is treated as
 * "pointer alignment" rather than trusted, so a bad constant cannot make the
 * allocator hand back a misaligned block. */
static size_t yashy_normalise_align(long long align) {
    size_t result = align > 0 ? (size_t)align : sizeof(void *);
    if (result < sizeof(void *)) {
        result = sizeof(void *);
    }
    if ((result & (result - 1)) != 0) {
        result = 16;
    }
    return result;
}

void yashy_alloc_note(long long delta) {
    yashy_leak_arm();
    yashy_count_add(&yashy_live_allocations, delta);
}

void *yashy_alloc(long long size, long long align) {
    return yashy_alloc_aligned(size, yashy_normalise_align(align));
}

/* The unsafe spelling. The checker only emits this call from inside an
 * `unsafe` block, so the bytes the runtime leaves uninitialised are a promise
 * the program made, not an accident a safe program can stumble into. */
void *yashy_alloc_uninit(long long size, long long align) {
    return yashy_alloc_uninit_aligned(size, yashy_normalise_align(align));
}

/* `yashy_alloc_bytes(size)` is `yashy_alloc(size, 1)`: a byte buffer needs no
 * element-size alignment, just one byte per element. The result is a `*mut
 * char`, so `buf[i]` is a `char`. It takes the inline path because one byte is
 * inside the alignment window `yashy_alloc_small` covers. */
void *yashy_alloc_bytes(long long size) {
    return yashy_alloc_small(size, 1);
}

/* ---- Size-class bins ---------------------------------------------------
 *
 * Requests up to 64 KiB at 16-byte alignment are served from per-class free
 * lists instead of malloc on every call: a freed block goes back to its
 * class bin (up to a per-class depth cap) and the next allocation of that
 * class reuses it. Larger blocks and wider alignments keep the direct
 * malloc path. Every block, pooled or direct, carries a two-word header
 * immediately before the user pointer: the raw block pointer at [-2] and a
 * class tag at [-1] (class index + 1, or 0 for direct), which is what makes
 * the free sized: `yashy_free` routes by tag without being told the size.
 *
 * The bins are process-global behind one spinlock. Critical sections are a
 * pointer pop/push, and the live-block counter still counts only blocks
 * handed to the program, so bin-held blocks are invisible to the leak
 * report and the sandbox cap exactly as freed-to-OS blocks were. */

#define YASHY_POOL_BIN_CAP 128

static void *yashy_pool_heads[YASHY_POOL_CLASS_COUNT];
static int yashy_pool_depths[YASHY_POOL_CLASS_COUNT];

#if defined(_MSC_VER)
static volatile long yashy_pool_lock = 0;

static void yashy_pool_lock_acquire(void) {
    while (_InterlockedExchange(&yashy_pool_lock, 1) != 0) {
    }
}

static void yashy_pool_lock_release(void) {
    _InterlockedExchange(&yashy_pool_lock, 0);
}
#else
static volatile int yashy_pool_lock = 0;

static void yashy_pool_lock_acquire(void) {
    while (__sync_lock_test_and_set(&yashy_pool_lock, 1)) {
    }
}

static void yashy_pool_lock_release(void) {
    __sync_lock_release(&yashy_pool_lock);
}
#endif

void *yashy_pool_alloc(int cls, size_t wanted, int zero) {
    unsigned char *user = NULL;

    yashy_pool_lock_acquire();
    if (yashy_pool_heads[cls] != NULL) {
        user = (unsigned char *)yashy_pool_heads[cls];
        yashy_pool_heads[cls] = *(void **)user;
        yashy_pool_depths[cls]--;
    }
    yashy_pool_lock_release();
    if (user == NULL) {
        size_t total = yashy_pool_class_sizes[cls] + 2 * sizeof(void *);
        unsigned char *raw = (unsigned char *)yashy_os_malloc(total);
        if (raw == NULL) {
            return NULL;
        }
        user = raw + 2 * sizeof(void *);
    }
    /* The user pointer always sits 16 bytes into its block, pooled or
     * fresh, so the raw pointer is recomputed rather than trusted. */
    ((void **)user)[-2] = (void *)(user - 2 * sizeof(void *));
    ((uintptr_t *)user)[-1] = (uintptr_t)(cls + 1);
    if (zero) {
        memset(user, 0, wanted);
    }
    yashy_alloc_note(1);
    yashy_trace_record(zero ? YASHY_TRACE_ALLOC : YASHY_TRACE_ALLOC_UNINIT,
                       (long long)wanted, YASHY_TRACE_CALLER(),
                       (unsigned long long)(uintptr_t)user);
    return (void *)user;
}

/* Route a pooled block back to its bin, or to the OS once the bin is full. */
static void yashy_pool_free(void *user, int cls) {
    int keep = 0;

    yashy_pool_lock_acquire();
    if (yashy_pool_depths[cls] < YASHY_POOL_BIN_CAP) {
        *(void **)user = yashy_pool_heads[cls];
        yashy_pool_heads[cls] = user;
        yashy_pool_depths[cls]++;
        keep = 1;
    }
    yashy_pool_lock_release();
    if (!keep) {
        yashy_os_free(((void **)user)[-2]);
    }
}

/* The bins are part of a heap checkpoint: a block that was free at the
 * capture point must be free again after a restore, or the restored
 * free-list links and the bin heads disagree. */
void yashy_pool_checkpoint_save(void **heads, int *depths, int count) {
    for (int i = 0; i < count && i < (int)YASHY_POOL_CLASS_COUNT; i++) {
        heads[i] = yashy_pool_heads[i];
        depths[i] = yashy_pool_depths[i];
    }
}

void yashy_pool_checkpoint_restore(void *const *heads, const int *depths,
                                   int count) {
    for (int i = 0; i < count && i < (int)YASHY_POOL_CLASS_COUNT; i++) {
        yashy_pool_heads[i] = heads[i];
        yashy_pool_depths[i] = depths[i];
    }
}

void yashy_free(void *ptr) {
    uintptr_t tag;

    if (ptr == NULL) {
        return;
    }
    yashy_trace_record(YASHY_TRACE_FREE, 0,
                       YASHY_TRACE_CALLER(),
                       (unsigned long long)(size_t)ptr);
    tag = ((uintptr_t *)ptr)[-1];
    if (tag != 0) {
        yashy_pool_free(ptr, (int)tag - 1);
    } else {
        yashy_os_free(((void **)ptr)[-2]);
    }
    yashy_count_add(&yashy_live_allocations, -1);
}

/* Resizes a block from `yashy_alloc`, in place when the allocator can.
 *
 * `used` is how many bytes of the block hold live data. The block carries the
 * raw pointer just below the aligned address, so a move has to re-align the
 * data and record the new raw pointer; a block the allocator can extend keeps
 * its address and no byte is copied. That is what makes a doubling `push` cost
 * one store per element instead of copying everything so far at every grow --
 * `realloc` can extend a large block by moving the mapping rather than by
 * copying it.
 *
 * Returns NULL and leaves the old block untouched when the allocation fails.
 */
void *yashy_realloc(void *ptr, long long used, long long size, long long align) {
    size_t alignment;
    size_t wanted;
    size_t carried;
    uintptr_t tag;
    size_t total;
    unsigned char *raw;
    size_t offset;
    unsigned char *moved;
    uintptr_t base;
    uintptr_t aligned;
    unsigned char *data;

    if (ptr == NULL) {
        return yashy_alloc(size, align);
    }
    alignment = yashy_normalise_align(align);
    wanted = size > 0 ? (size_t)size : 1;
    carried = used > 0 ? (size_t)used : 0;
    if (carried > wanted) {
        carried = wanted;
    }
    tag = ((uintptr_t *)ptr)[-1];
    if (tag != 0) {
        /* A pooled block is a fixed size class; resizing it is an
         * allocation, a copy of the live bytes, and a free back to its
         * bin. The live count goes up and down with the pair, so a grow
         * that fails leaves the old block untouched, as direct realloc
         * promises. */
        void *next = yashy_alloc(size, align);
        if (next == NULL) {
            return NULL;
        }
        memcpy(next, ptr, carried);
        yashy_free(ptr);
        return next;
    }
    total = wanted + alignment + 2 * sizeof(void *);
    if (total < wanted) {
        return NULL;
    }
    raw = (unsigned char *)((void **)ptr)[-2];
    /* The data's offset from the raw pointer, read before `realloc`: the old
     * block may be freed by the call, so its address must not be used after. */
    offset = (size_t)((unsigned char *)ptr - raw);
    moved = (unsigned char *)yashy_os_realloc(raw, total);
    if (moved == NULL) {
        return NULL;
    }
    base = (uintptr_t)moved + 2 * sizeof(void *);
    aligned = (base + (alignment - 1)) & ~(uintptr_t)(alignment - 1);
    /* `realloc` preserves the block's bytes at their old offsets, so the data
     * is still at its old offset from the raw pointer. */
    data = moved + offset;
    if (data != (unsigned char *)aligned) {
        memmove((void *)aligned, data, carried);
    }
    ((void **)aligned)[-2] = moved;
    ((uintptr_t *)aligned)[-1] = 0;
    /* A grow is a free plus an allocation, not an invisible extension. Without
     * these events the report would miss every slice growth after the first
     * reserve and count a live block as absent. */
    yashy_trace_record(YASHY_TRACE_FREE, used, YASHY_TRACE_CALLER(),
                       (unsigned long long)(uintptr_t)ptr);
    yashy_trace_record(YASHY_TRACE_ALLOC, size, YASHY_TRACE_CALLER(),
                       (unsigned long long)(uintptr_t)aligned);
    return (void *)aligned;
}

/* ---- Arenas ----------------------------------------------------------
 *
 * An arena is a bump allocator over a linked list of blocks. Allocation is a
 * pointer increment; the only way to release is `yashy_arena_free_all`, which
 * walks the list. There is no per-allocation free, because an arena exists to
 * make that impossible to get wrong.
 *
 * An arena is **not** safe to use from two threads at once: `head` and `used`
 * are written with no synchronization, which keeps allocation to a pointer
 * increment. A caller that shares one arena across threads must serialize the
 * calls itself. The runtime's own string arena does not share one -- see below --
 * and the generated `alloc`/`dealloc` go to `malloc`/`free`, which are
 * thread-safe. */

/* The block header is padded to this many bytes so the payload that follows it
 * starts on a 16-byte boundary -- enough for the widest scalar and for a
 * 128-bit vector load, which the backend may emit. */
#define YASHY_ARENA_HEADER 32u

/* A fresh block is at least this large, so a program that allocates in small
 * pieces still allocates memory in page-sized pieces. */
#define YASHY_ARENA_BLOCK_SIZE (64u * 1024u)

struct yashy_arena_block {
    struct yashy_arena_block *next;
    size_t capacity;
    size_t used;
};

struct yashy_arena {
    struct yashy_arena_block *head;
};

static size_t yashy_align_up(size_t value, size_t align) {
    return (value + align - 1) & ~(align - 1);
}

yashy_arena *yashy_arena_new(void) {
    struct yashy_arena *arena = (struct yashy_arena *)yashy_os_malloc(sizeof(struct yashy_arena));
    if (arena == NULL) {
        return NULL;
    }
    arena->head = NULL;
    return arena;
}

static struct yashy_arena_block *yashy_arena_block_new(size_t capacity) {
    size_t total = YASHY_ARENA_HEADER + capacity;
    if (total < capacity) {
        return NULL;
    }
    struct yashy_arena_block *block = (struct yashy_arena_block *)yashy_os_malloc(total);
    if (block == NULL) {
        return NULL;
    }
    block->next = NULL;
    block->capacity = capacity;
    block->used = 0;
    return block;
}

void *yashy_arena_alloc(yashy_arena *arena, long long size, long long align) {
    if (arena == NULL) {
        return NULL;
    }
    size_t alignment = yashy_normalise_align(align);
    size_t wanted = size > 0 ? yashy_align_up((size_t)size, alignment) : alignment;
    if (wanted < (size_t)size) {
        return NULL;
    }

    struct yashy_arena_block *block = arena->head;
    if (block != NULL) {
        uintptr_t base = (uintptr_t)block + YASHY_ARENA_HEADER;
        uintptr_t cursor = (base + block->used + (alignment - 1)) & ~(uintptr_t)(alignment - 1);
        size_t offset = (size_t)(cursor - base);
        if (offset <= block->capacity && wanted <= block->capacity - offset) {
            block->used = offset + wanted;
            /* Safe `alloc` (and `arena_alloc`) promise zeroed bytes, including
             * when escape analysis placed the block in an arena. */
            if (size > 0) {
                memset((void *)cursor, 0, (size_t)size);
            }
            return (void *)cursor;
        }
    }

    /* No room in the current block: link a fresh one. It is sized to hold this
     * allocation even when the request exceeds the default block size, plus the
     * slack the alignment adjustment might spend. */
    size_t capacity = YASHY_ARENA_BLOCK_SIZE;
    if (wanted > SIZE_MAX - alignment) {
        return NULL;
    }
    if (capacity < wanted + alignment) {
        capacity = wanted + alignment;
    }
    struct yashy_arena_block *fresh = yashy_arena_block_new(capacity);
    if (fresh == NULL) {
        return NULL;
    }
    fresh->next = arena->head;
    arena->head = fresh;

    uintptr_t base = (uintptr_t)fresh + YASHY_ARENA_HEADER;
    uintptr_t cursor = (base + (alignment - 1)) & ~(uintptr_t)(alignment - 1);
    fresh->used = (size_t)(cursor - base) + wanted;
    if (size > 0) {
        memset((void *)cursor, 0, (size_t)size);
    }
    return (void *)cursor;
}

void yashy_arena_free_all(yashy_arena *arena) {
    if (arena == NULL) {
        return;
    }
    struct yashy_arena_block *block = arena->head;
    while (block != NULL) {
        struct yashy_arena_block *next = block->next;
        yashy_os_free(block);
        block = next;
    }
    arena->head = NULL;
}

/* ---- Closure environments -----------------------------------------------
 *
 * A closure carries the values it captured in an environment: a block the
 * closure's code reads through. The environment outlives the function that
 * made the closure, so it is reference counted.
 *
 * The block the generated code builds:
 *
 *   [0]   long long   the reference count
 *   [8]   long long   how many captured values need releasing
 *   [16]  the release table: `count` pairs of (kind, pointer)
 *   ...   the captured values themselves
 *
 * The table is written by the generated code: one entry per captured value,
 * saying whether the environment owns a reference to it (a captured `string`)
 * or nothing at all (a captured number). When the last owner lets go, the
 * runtime walks the table and releases what it owns.
 *
 * The header and a table entry are the two sizes the generated code and this
 * file have to agree on; they are `YASHY_ENV_HEADER_SIZE` and
 * `YASHY_ENV_SLOT_SIZE` in the header, and the tests on both sides pin them. */

void *yashy_env_new(long long slot_count, long long payload_size, long long align) {
    size_t slots = slot_count > 0 ? (size_t)slot_count : 0;
    size_t payload = payload_size > 0 ? (size_t)payload_size : 0;
    if (slots > (SIZE_MAX - YASHY_ENV_HEADER_SIZE) / YASHY_ENV_SLOT_SIZE) {
        return NULL;
    }
    size_t total = YASHY_ENV_HEADER_SIZE + slots * YASHY_ENV_SLOT_SIZE + payload;
    if (total < payload) {
        return NULL;
    }
    void *block = yashy_alloc((long long)total, align > 0 ? align : 16);
    if (block == NULL) {
        return NULL;
    }
    long long *header = (long long *)block;
    header[0] = 1;              /* the reference count */
    header[1] = (long long)slots;
    /* The table starts empty: the generated code writes the entries it has
     * something to release, and an entry it does not write is an entry that
     * releases nothing. Zeroing it here means a table entry is never
     * whatever the allocator left behind. */
    unsigned char *table = (unsigned char *)block + YASHY_ENV_HEADER_SIZE;
    memset(table, 0, slots * YASHY_ENV_SLOT_SIZE);
    return block;
}

void *yashy_env_retain(void *env) {
    if (env == NULL) {
        return NULL;
    }
    long long *header = (long long *)env;
    if (header[0] > 0) {
        header[0]++;
    }
    return env;
}

void yashy_env_release(void *env) {
    if (env == NULL) {
        return;
    }
    long long *header = (long long *)env;
    if (header[0] <= 0) {
        return;
    }
    header[0]--;
    if (header[0] != 0) {
        return;
    }
    /* The last owner: release what the environment captured, then the block.
     * The table is walked before the free, because the entries live in the
     * block. */
    long long slots = header[1];
    unsigned char *table = (unsigned char *)env + YASHY_ENV_HEADER_SIZE;
    for (long long i = 0; i < slots; i++) {
        long long *entry = (long long *)(table + (size_t)i * YASHY_ENV_SLOT_SIZE);
        if (entry[0] == 1) {
            /* A captured `string` lives in the payload as a value. */
            yashy_str_release_value((yashy_str *)entry[1]);
        }
    }
    yashy_free(env);
}

/* ---- Strings -----------------------------------------------------------
 *
 * A `string` value in generated code is an `i8*` pointing at an `yashy_str`:
 *
 *     %yashy_str = type { i64, i64, i64, i8*, [24 x i8] }   ; refcount, len, cap, data, inline
 *
 * The refcount is 1 when a string is created and copied, decremented when a
 * reference is dropped, and the string is freed when it reaches zero. A string
 * with refcount -1 is *static*: a literal baked into the binary, never freed.
 * Generated code writes that -1; the runtime only ever *creates* owned
 * strings, from concatenation, the numeric conversions, and input.
 *
 * The operations that produce a string own the result -- it comes back with
 * refcount 1 and the caller is expected to drop it when finished. Nothing in
 * generated code drops one yet: automatic release, which pairs a retain with
 * each binding and a release with each scope, is the second half of this task
 * and lands on top of this representation. Until then a built string is held
 * until the process exits, which is a leak and not a corruption. */

/* A short string keeps its bytes in the header, so building one is a single
 * allocation instead of a header plus a buffer. `cap` is `YASHY_STR_INLINE`
 * exactly when the bytes live in `inline_bytes`, and `data` is then unused.
 * The marker is a field rather than a self-pointer because a by-value copy of
 * the header must stay valid: a self-pointer would follow the old address. */
#define YASHY_STR_INLINE_CAP 23
#define YASHY_STR_INLINE (-2)

struct yashy_str {
    long long refcount;   /* 1 = owned, -1 = static (never freed) */
    long long len;        /* number of bytes, excluding NUL */
    long long cap;        /* capacity, excluding NUL; INLINE when inline */
    char *data;           /* NUL-terminated bytes; unused when inline */
    char inline_bytes[YASHY_STR_INLINE_CAP + 1]; /* short-string storage */
};

/* Field accessors. Every *read* of a string's fields goes through one of these,
 * so the storage layout is stated in one place: the inline-storage slice
 * changes these four bodies instead of every caller. Writes stay direct -- they
 * are the constructors and the refcount atomics, which the layout slice
 * rewrites as a group. `yashy_str_data` returns `char *` because reading a
 * `char *` member through a `const` struct yields a mutable pointer, exactly as
 * the direct field access did. */
static char *yashy_str_data(const yashy_str *s) {
    if (s == NULL) {
        return "";
    }
    if (s->cap == YASHY_STR_INLINE) {
        return (char *)s->inline_bytes;
    }
    return s->data;
}

static long long yashy_str_len_of(const yashy_str *s) {
    return s == NULL ? 0 : s->len;
}

static long long yashy_str_cap_of(const yashy_str *s) {
    if (s == NULL) {
        return 0;
    }
    if (s->cap == YASHY_STR_INLINE) {
        return YASHY_STR_INLINE_CAP;
    }
    return s->cap;
}

/* For a heap string the count lives immediately before the bytes, so every
 * by-value copy of the header shares it. A copy's own `refcount` field is only
 * a display value; using it for ownership would double free. Inline and static
 * strings keep using the field: inline has no buffer to share, and a literal's
 * -1 never changes. */
static long long *yashy_str_count_ptr(yashy_str *s) {
    if (s == NULL || s->refcount <= 0 || s->cap == -1 || s->cap == YASHY_STR_INLINE) {
        return s == NULL ? NULL : &s->refcount;
    }
    return (long long *)((char *)s->data - sizeof(long long));
}

static long long yashy_str_refcount_of(const yashy_str *s) {
    if (s == NULL) {
        return 0;
    }
    if (s->refcount > 0 && s->cap >= 0) {
        return *(const long long *)((const char *)s->data - sizeof(long long));
    }
    return s->refcount;
}

/* Whether the bytes live in the header rather than in a block of their own. */
static int yashy_str_is_inline(const yashy_str *s) {
    return s != NULL && s->cap == YASHY_STR_INLINE;
}

/* Initialise a caller-provided header from `bytes`.
 *
 * This is the by-value constructor: the header is the caller's stack slot, so
 * nothing is allocated for a short string. A longer string still needs a byte
 * buffer of its own. Returns 0 only when that buffer could not be allocated;
 * the header is then left as an inert empty string. */
static int yashy_str_init_into(yashy_str *out, const char *bytes, size_t len) {
    if (out == NULL) {
        return 0;
    }
    out->refcount = 1;
    out->len = (long long)len;
    char *dest;
    if (len <= YASHY_STR_INLINE_CAP) {
        out->cap = YASHY_STR_INLINE;
        out->data = NULL;
        dest = out->inline_bytes;
    } else {
        /* Eight bytes of shared refcount in front of the bytes. `data` points
         * just past it, so every by-value copy reads the same count. */
        out->cap = (long long)len;
        char *block = (char *)yashy_os_malloc(sizeof(long long) + len + 1);
        if (block == NULL) {
            out->refcount = 0;
            out->len = 0;
            out->cap = YASHY_STR_INLINE;
            return 0;
        }
        *(long long *)block = 1;
        out->data = block + sizeof(long long);
        dest = out->data;
    }
    if (len > 0 && bytes != NULL) {
        memcpy(dest, bytes, len);
    }
    dest[len] = '\0';
    return 1;
}

/* An inert empty header for a constructor that failed before it had bytes. */
static void yashy_str_empty_into(yashy_str *out) {
    if (out == NULL) {
        return;
    }
    out->refcount = 0;
    out->len = 0;
    out->cap = YASHY_STR_INLINE;
    out->data = NULL;
    out->inline_bytes[0] = '\0';
}

/* `hashmap.c` only sees the forward declaration of `yashy_str`, so it asks
 * the runtime for the value size and a copy instead of naming the layout. */
long long yashy_str_layout_size(void) {
    return (long long)sizeof(yashy_str);
}

void yashy_str_copy_into(yashy_str *out, const yashy_str *source) {
    if (out != NULL && source != NULL) {
        *out = *source;
    }
}

long long yashy_str_header_allocations_now(void) {
    return yashy_str_header_allocations;
}

long long yashy_str_header_allocations_here(void) {
    return yashy_str_thread_headers;
}

/* Creates a new owned string from `len` bytes at `bytes`. */
static yashy_str *yashy_str_new(const char *bytes, size_t len) {
    yashy_leak_arm();
    yashy_str *s = (yashy_str *)yashy_os_malloc(sizeof(yashy_str));
    if (s == NULL) {
        return NULL;
    }
    if (!yashy_str_init_into(s, bytes, len)) {
        yashy_os_free(s);
        return NULL;
    }
    yashy_count_add(&yashy_live_allocations, 1);
    yashy_count_add(&yashy_str_header_allocations, 1);
    yashy_str_thread_headers++;
    return s;
}

/* Creates an owned string from a byte buffer. This is the entry point a
 * separate translation unit uses when it already owns raw bytes, such as the
 * socket reader. */
yashy_str *yashy_str_from_bytes(const uint8_t *bytes, long long len) {
    if (len < 0 || (len > 0 && bytes == NULL)) {
        return NULL;
    }
    return yashy_str_new((const char *)bytes, (size_t)len);
}


/* A fresh, NUL-terminated copy for a safe C call. The copy is made with
 * `yashy_alloc`, so it obeys the same alignment and accounting rules as every
 * other heap value and the caller frees it with `yashy_free`. C may keep this
 * pointer for as long as it likes; it owns nothing of Yashy's. */
char *yashy_str_cstr(const yashy_str *s) {
    size_t len = s == NULL ? 0 : (size_t)yashy_str_len_of(s);
    char *copy = (char *)yashy_alloc((long long)(len + 1), 1);
    if (copy == NULL) {
        return NULL;
    }
    if (len > 0) {
        memcpy(copy, yashy_str_data(s), len);
    }
    copy[len] = '\0';
    return copy;
}

/* The string's own bytes, for an `unsafe` call. The pointer is valid for as
 * long as the string is alive, which is exactly the promise `unsafe` waives. */
const char *yashy_str_ptr(const yashy_str *s) {
    return yashy_str_data(s);
}

/* Keeps a reference to `s`: the refcount goes up by one. A static string
 * (refcount -1) is untouched, because it is never freed and has no count to
 * keep. Returns `s` so a caller can write `x = yashy_str_retain(x)`. */
yashy_str *yashy_str_retain(yashy_str *s) {
    long long *count = yashy_str_count_ptr(s);
    if (count != NULL && *count > 0) {
        (*count)++;
        s->refcount = *count;
    }
    return s;
}

/* Drops a reference to `s`. The count goes down by one, and when it reaches
 * zero the bytes and the header are freed. Static strings (refcount -1) and
 * NULL are left alone. */
void yashy_str_release(yashy_str *s) {
    long long *count = yashy_str_count_ptr(s);
    if (count == NULL || *count <= 0) {
        return;
    }
    (*count)--;
    s->refcount = *count;
    if (*count == 0) {
        if (!yashy_str_is_inline(s)) {
            yashy_os_free((char *)s->data - sizeof(long long));
        }
        yashy_os_free(s);
        yashy_count_add(&yashy_live_allocations, -1);
        yashy_count_add(&yashy_str_header_allocations, -1);
        yashy_str_thread_headers--;
    }
}

/* Drop a reference held by a *by-value* string slot.
 *
 * Generated code stages a `%yashy_str` value in an entry-block `alloca` and
 * passes that slot to the runtime. The header is stack storage, so releasing
 * it would be a free of a non-heap pointer; only the byte buffer of a long
 * string is owned here. The pointer API above keeps its original meaning for C
 * callers, which allocate the header they hand over. */
void yashy_str_release_value(yashy_str *s) {
    long long *count = yashy_str_count_ptr(s);
    if (count == NULL || *count <= 0) {
        return;
    }
    (*count)--;
    s->refcount = *count;
    if (*count == 0 && !yashy_str_is_inline(s)) {
        yashy_os_free((char *)s->data - sizeof(long long));
    }
}

/* The atomic pair (M7 Task 4). A string handed to a spawned thread has owners
 * on two threads, so the count has to be updated atomically: a plain
 * read-modify-write lets two releases each see the old count, and the loser
 * frees bytes the winner still holds.
 *
 * The increment is relaxed -- it cannot be the last reference, so it orders
 * nothing -- and the decrement is acq_rel, so the thread that frees the string
 * sees every other thread's accesses through it. Both are separate symbols
 * rather than a flag on the plain pair: a program with no threads keeps the
 * lock-free dereference path the spec promises (A5.6).
 */
#if defined(_MSC_VER)
yashy_str *yashy_str_retain_atomic(yashy_str *s) {
    long long *count = yashy_str_count_ptr(s);
    if (count != NULL && *count > 0) {
        _InterlockedIncrement64(count);
    }
    return s;
}

void yashy_str_release_atomic(yashy_str *s) {
    long long *count = yashy_str_count_ptr(s);
    if (count == NULL || *count <= 0) {
        return;
    }
    if (_InterlockedDecrement64(count) == 0) {
        if (!yashy_str_is_inline(s)) {
            yashy_os_free((char *)s->data - sizeof(long long));
        }
        yashy_os_free(s);
        yashy_count_add(&yashy_live_allocations, -1);
        yashy_count_add(&yashy_str_header_allocations, -1);
        yashy_str_thread_headers--;
    }
}

void yashy_str_release_value_atomic(yashy_str *s) {
    long long *count = yashy_str_count_ptr(s);
    if (count == NULL || *count <= 0) {
        return;
    }
    if (_InterlockedDecrement64(count) == 0 && !yashy_str_is_inline(s)) {
        yashy_os_free((char *)s->data - sizeof(long long));
    }
}
#else
yashy_str *yashy_str_retain_atomic(yashy_str *s) {
    long long *count = yashy_str_count_ptr(s);
    if (count != NULL && __atomic_load_n(count, __ATOMIC_RELAXED) > 0) {
        __atomic_add_fetch(count, 1, __ATOMIC_RELAXED);
    }
    return s;
}

void yashy_str_release_atomic(yashy_str *s) {
    long long *count = yashy_str_count_ptr(s);
    if (count == NULL || __atomic_load_n(count, __ATOMIC_RELAXED) <= 0) {
        return;
    }
    if (__atomic_sub_fetch(count, 1, __ATOMIC_ACQ_REL) == 0) {
        if (!yashy_str_is_inline(s)) {
            yashy_os_free((char *)s->data - sizeof(long long));
        }
        yashy_os_free(s);
        yashy_count_add(&yashy_live_allocations, -1);
        yashy_count_add(&yashy_str_header_allocations, -1);
        yashy_str_thread_headers--;
    }
}

void yashy_str_release_value_atomic(yashy_str *s) {
    long long *count = yashy_str_count_ptr(s);
    if (count == NULL || __atomic_load_n(count, __ATOMIC_RELAXED) <= 0) {
        return;
    }
    if (__atomic_sub_fetch(count, 1, __ATOMIC_ACQ_REL) == 0
        && !yashy_str_is_inline(s)) {
        yashy_os_free((char *)s->data - sizeof(long long));
    }
}
#endif

/* The current count: 1 for a live owned string, -1 for a static literal, 0 for
 * NULL. Kept off the language's surface; the runtime's concurrency test uses it
 * to check that eight threads' worth of balanced retain/release left the count
 * where it started. */
long long yashy_str_refcount(const yashy_str *s) {
    return s == NULL ? 0 : yashy_str_refcount_of(s);
}

long long yashy_str_len(const yashy_str *s) {
    return s == NULL ? 0 : yashy_str_len_of(s);
}

/* Takes the bytes in `[start, end)` as a new string. `start` is clamped to 0,
 * `end` to the length, and an inverted range is empty; none of those is an
 * error, so a caller cannot index out of bounds through this. */
yashy_str *yashy_str_slice(const yashy_str *s, long long start, long long end) {
    long long len = s == NULL ? 0 : yashy_str_len_of(s);
    if (start < 0) {
        start = 0;
    }
    if (end > len) {
        end = len;
    }
    if (end < start) {
        end = start;
    }
    if (s == NULL) {
        return yashy_str_new("", 0);
    }
    return yashy_str_new(yashy_str_data(s) + start, (size_t)(end - start));
}

void yashy_str_slice_into(yashy_str *out, const yashy_str *s, long long start, long long end) {
    long long len = s == NULL ? 0 : yashy_str_len_of(s);
    if (start < 0) {
        start = 0;
    }
    if (end > len) {
        end = len;
    }
    if (end < start) {
        end = start;
    }
    if (s == NULL) {
        yashy_str_init_into(out, "", 0);
        return;
    }
    yashy_str_init_into(out, yashy_str_data(s) + start, (size_t)(end - start));
}

long long yashy_str_byte_at(const yashy_str *s, long long index) {
    if (s == NULL || index < 0 || index >= yashy_str_len_of(s)) {
        return 0;
    }
    return (long long)(unsigned char)yashy_str_data(s)[index];
}

yashy_str *yashy_str_concat(const yashy_str *a, const yashy_str *b) {
    size_t len_a = a == NULL ? 0 : (size_t)yashy_str_len_of(a);
    size_t len_b = b == NULL ? 0 : (size_t)yashy_str_len_of(b);
    yashy_str *out = yashy_str_new(NULL, len_a + len_b);
    if (out == NULL) {
        return NULL;
    }
    if (len_a > 0) {
        memcpy(yashy_str_data(out), yashy_str_data(a), len_a);
    }
    if (len_b > 0) {
        memcpy(yashy_str_data(out) + len_a, yashy_str_data(b), len_b);
    }
    return out;
}

/* Grow `a` to hold `a` followed by `b`, in place, when `a` is uniquely owned.
 * Returns the (possibly reallocated) header, or NULL when a fresh copy is
 * needed. It never releases `a`, and it refuses `a == b`: those bytes have to
 * be copied out before the buffer moves, so the caller handles that case. */
static yashy_str *yashy_str_append_in_place(yashy_str *a, const yashy_str *b) {
    if (a == NULL || a == b || yashy_str_refcount_of(a) != 1) {
        return NULL;
    }
    size_t len_a = (size_t)yashy_str_len_of(a);
    size_t len_b = b == NULL ? 0 : (size_t)yashy_str_len_of(b);
    size_t total = len_a + len_b;
    if ((size_t)yashy_str_cap_of(a) < total) {
        size_t new_cap = total + total / 2 + 16;
        char *data;
        if (yashy_str_is_inline(a)) {
            /* The inline bytes are part of the header, so they cannot be
             * reallocated; move them into a block of their own instead. */
            char *block = (char *)yashy_os_malloc(sizeof(long long) + new_cap + 1);
            if (block != NULL && len_a > 0) {
                memcpy(block + sizeof(long long), yashy_str_data(a), len_a);
            }
            if (block != NULL) {
                *(long long *)block = 1;
            }
            data = block == NULL ? NULL : block + sizeof(long long);
        } else {
            char *block = (char *)yashy_os_realloc(
                (char *)a->data - sizeof(long long),
                sizeof(long long) + new_cap + 1
            );
            data = block == NULL ? NULL : block + sizeof(long long);
        }
        if (data != NULL) {
            a->data = data;
            a->cap = (long long)new_cap;
        }
    }
    if ((size_t)yashy_str_cap_of(a) < total) {
        return NULL;
    }
    if (len_b > 0 && b != NULL) {
        memcpy(yashy_str_data(a) + len_a, yashy_str_data(b), len_b);
    }
    a->len = (long long)total;
    yashy_str_data(a)[total] = '\0';
    return a;
}

/* Appends `b` to `a` in place when `a` is uniquely owned and has room;
 * otherwise builds a new string and releases the old reference.
 *
 * This is the `out = out + piece` shape the debug printers and interpolation
 * lowering use. The caller owns `a` and hands that ownership to the result, so
 * a new result takes over the reference and the old one is released here. */
yashy_str *yashy_str_append(yashy_str *a, const yashy_str *b) {
    size_t len_a = a == NULL ? 0 : (size_t)yashy_str_len_of(a);
    size_t len_b = b == NULL ? 0 : (size_t)yashy_str_len_of(b);
    size_t total = len_a + len_b;

    /* `s = s + s` names the same string twice. Growing `a` can move its
     * bytes, so copy both halves out of the old buffer before touching it. */
    if (a != NULL && a == b) {
        yashy_str *out = yashy_str_new(NULL, total);
        if (out == NULL) {
            return NULL;
        }
        if (len_a > 0) {
            memcpy(yashy_str_data(out), yashy_str_data(a), len_a);
            memcpy(yashy_str_data(out) + len_a, yashy_str_data(a), len_a);
        }
        yashy_str_release(a);
        return out;
    }

    yashy_str *grown = yashy_str_append_in_place(a, b);
    if (grown != NULL) {
        return grown;
    }

    yashy_str *out = yashy_str_new(NULL, total);
    if (out == NULL) {
        return NULL;
    }
    if (len_a > 0) {
        memcpy(yashy_str_data(out), yashy_str_data(a), len_a);
    }
    if (len_b > 0) {
        memcpy(yashy_str_data(out) + len_a, yashy_str_data(b), len_b);
    }
    yashy_str_release(a);
    return out;
}

int yashy_str_eq(const yashy_str *a, const yashy_str *b) {
    if (a == NULL || b == NULL) {
        return a == b;
    }
    if (yashy_str_len_of(a) != yashy_str_len_of(b)) {
        return 0;
    }
    return yashy_str_len_of(a) == 0 || memcmp(yashy_str_data(a), yashy_str_data(b), (size_t)yashy_str_len_of(a)) == 0;
}

unsigned long long yashy_str_hash(const yashy_str *s) {
    /* FNV-1a over the bytes. The map runtime calls this through the header;
     * generated code never does. A null string hashes like the empty one, which
     * makes a map lookup with a missing string a miss rather than a crash. */
    unsigned long long hash = 14695981039346656037ULL;
    if (s == NULL || yashy_str_data(s) == NULL) {
        return hash;
    }
    for (long long i = 0; i < yashy_str_len_of(s); i++) {
        hash ^= (unsigned char)yashy_str_data(s)[i];
        hash *= 1099511628211ULL;
    }
    return hash;
}

/* ---- String methods ----------------------------------------------------
 *
 *     declare i64 @yashy_str_get(i8*, i64, ptr)
 *     declare i1 @yashy_str_contains(i8*, i8*)
 *     declare i1 @yashy_str_starts_with(i8*, i8*)
 *     declare i1 @yashy_str_ends_with(i8*, i8*)
 *     declare i64 @yashy_str_index_of(i8*, i8*)
 *     declare i8* @yashy_str_trim(i8*)
 *     declare i8* @yashy_str_trim_start(i8*)
 *     declare i8* @yashy_str_trim_end(i8*)
 *     declare i8* @yashy_str_to_upper(i8*)
 *     declare i8* @yashy_str_to_lower(i8*)
 *     declare i8* @yashy_str_replace(i8*, i8*, i8*)
 *     declare i8* @yashy_str_repeat(i8*, i64)
 *     declare void @yashy_str_split(ptr, i8*, i8*)
 *     declare void @yashy_str_lines(ptr, i8*)
 *
 * These are byte operations, not character operations: case mapping is ASCII
 * only, and a split or a line boundary is one byte. Every string result is a
 * fresh owned string, so the caller releases it like a concatenation. The
 * searches keep nothing. `get` writes the byte through an out slot and returns
 * 1 for a hit and 0 for an out-of-range index; `index_of` returns -1 for a
 * miss. An empty needle is found at index 0, and an empty separator makes
 * `split` return the whole string as one piece. */

long long yashy_str_get(const yashy_str *s, long long index, long long *out) {
    if (s == NULL || out == NULL || index < 0 || index >= yashy_str_len_of(s)) {
        return 0;
    }
    *out = (long long)(unsigned char)yashy_str_data(s)[index];
    return 1;
}

long long yashy_str_index_of(const yashy_str *s, const yashy_str *needle) {
    long long len = s == NULL ? 0 : yashy_str_len_of(s);
    long long needle_len = needle == NULL ? 0 : yashy_str_len_of(needle);
    if (needle_len == 0) {
        return 0;
    }
    if (s == NULL || needle_len > len) {
        return -1;
    }
    for (long long index = 0; index <= len - needle_len; index++) {
        if (memcmp(yashy_str_data(s) + index, yashy_str_data(needle), (size_t)needle_len) == 0) {
            return index;
        }
    }
    return -1;
}

int yashy_str_contains(const yashy_str *s, const yashy_str *needle) {
    return yashy_str_index_of(s, needle) >= 0;
}

int yashy_str_starts_with(const yashy_str *s, const yashy_str *prefix) {
    long long len = s == NULL ? 0 : yashy_str_len_of(s);
    long long prefix_len = prefix == NULL ? 0 : yashy_str_len_of(prefix);
    if (prefix_len > len) {
        return 0;
    }
    return prefix_len == 0 ||
           memcmp(yashy_str_data(s), yashy_str_data(prefix), (size_t)prefix_len) == 0;
}

int yashy_str_ends_with(const yashy_str *s, const yashy_str *suffix) {
    long long len = s == NULL ? 0 : yashy_str_len_of(s);
    long long suffix_len = suffix == NULL ? 0 : yashy_str_len_of(suffix);
    if (suffix_len > len) {
        return 0;
    }
    return suffix_len == 0 ||
           memcmp(yashy_str_data(s) + (len - suffix_len), yashy_str_data(suffix),
                  (size_t)suffix_len) == 0;
}

static int yashy_str_is_space(unsigned char byte) {
    return byte == ' ' || byte == '\t' || byte == '\n' || byte == '\r' ||
           byte == '\f' || byte == '\v';
}

static void yashy_str_trim_bounds(const yashy_str *s, long long *start,
                                  long long *end) {
    long long first = 0;
    long long last = s == NULL ? 0 : yashy_str_len_of(s);
    if (s != NULL) {
        while (first < last && yashy_str_is_space((unsigned char)yashy_str_data(s)[first])) {
            first++;
        }
        while (last > first && yashy_str_is_space((unsigned char)yashy_str_data(s)[last - 1])) {
            last--;
        }
    }
    *start = first;
    *end = last;
}

void yashy_str_trim_into(yashy_str *out, const yashy_str *s) {
    long long start = 0;
    long long end = 0;
    yashy_str_trim_bounds(s, &start, &end);
    yashy_str_slice_into(out, s, start, end);
}

yashy_str *yashy_str_trim(const yashy_str *s) {
    long long start = 0;
    long long end = 0;
    yashy_str_trim_bounds(s, &start, &end);
    return yashy_str_slice(s, start, end);
}

void yashy_str_trim_start_into(yashy_str *out, const yashy_str *s) {
    long long start = 0;
    long long end = s == NULL ? 0 : yashy_str_len_of(s);
    if (s != NULL) {
        while (start < end && yashy_str_is_space((unsigned char)yashy_str_data(s)[start])) {
            start++;
        }
    }
    yashy_str_slice_into(out, s, start, end);
}

yashy_str *yashy_str_trim_start(const yashy_str *s) {
    long long start = 0;
    long long end = s == NULL ? 0 : yashy_str_len_of(s);
    if (s != NULL) {
        while (start < end && yashy_str_is_space((unsigned char)yashy_str_data(s)[start])) {
            start++;
        }
    }
    return yashy_str_slice(s, start, end);
}

void yashy_str_trim_end_into(yashy_str *out, const yashy_str *s) {
    long long start = 0;
    long long end = s == NULL ? 0 : yashy_str_len_of(s);
    if (s != NULL) {
        while (end > start && yashy_str_is_space((unsigned char)yashy_str_data(s)[end - 1])) {
            end--;
        }
    }
    yashy_str_slice_into(out, s, start, end);
}

yashy_str *yashy_str_trim_end(const yashy_str *s) {
    long long start = 0;
    long long end = s == NULL ? 0 : yashy_str_len_of(s);
    if (s != NULL) {
        while (end > start && yashy_str_is_space((unsigned char)yashy_str_data(s)[end - 1])) {
            end--;
        }
    }
    return yashy_str_slice(s, start, end);
}

void yashy_str_to_upper_into(yashy_str *out, const yashy_str *s) {
    long long len = s == NULL ? 0 : yashy_str_len_of(s);
    if (!yashy_str_init_into(out, NULL, (size_t)len)) {
        yashy_str_empty_into(out);
        return;
    }
    char *dest = yashy_str_data(out);
    for (long long index = 0; index < len; index++) {
        unsigned char byte = (unsigned char)yashy_str_data(s)[index];
        if (byte >= 'a' && byte <= 'z') {
            byte = (unsigned char)(byte - ('a' - 'A'));
        }
        dest[index] = (char)byte;
    }
    dest[len] = '\0';
}

yashy_str *yashy_str_to_upper(const yashy_str *s) {
    long long len = s == NULL ? 0 : yashy_str_len_of(s);
    yashy_str *out = yashy_str_new(NULL, (size_t)len);
    if (out == NULL) {
        return NULL;
    }
    for (long long index = 0; index < len; index++) {
        unsigned char byte = (unsigned char)yashy_str_data(s)[index];
        if (byte >= 'a' && byte <= 'z') {
            byte = (unsigned char)(byte - ('a' - 'A'));
        }
        yashy_str_data(out)[index] = (char)byte;
    }
    return out;
}

void yashy_str_to_lower_into(yashy_str *out, const yashy_str *s) {
    long long len = s == NULL ? 0 : yashy_str_len_of(s);
    if (!yashy_str_init_into(out, NULL, (size_t)len)) {
        yashy_str_empty_into(out);
        return;
    }
    char *dest = yashy_str_data(out);
    for (long long index = 0; index < len; index++) {
        unsigned char byte = (unsigned char)yashy_str_data(s)[index];
        if (byte >= 'A' && byte <= 'Z') {
            byte = (unsigned char)(byte + ('a' - 'A'));
        }
        dest[index] = (char)byte;
    }
    dest[len] = '\0';
}

yashy_str *yashy_str_to_lower(const yashy_str *s) {
    long long len = s == NULL ? 0 : yashy_str_len_of(s);
    yashy_str *out = yashy_str_new(NULL, (size_t)len);
    if (out == NULL) {
        return NULL;
    }
    for (long long index = 0; index < len; index++) {
        unsigned char byte = (unsigned char)yashy_str_data(s)[index];
        if (byte >= 'A' && byte <= 'Z') {
            byte = (unsigned char)(byte + ('a' - 'A'));
        }
        yashy_str_data(out)[index] = (char)byte;
    }
    return out;
}

void yashy_str_replace_into(yashy_str *out, const yashy_str *s,
                            const yashy_str *old, const yashy_str *new_text) {
    long long len = s == NULL ? 0 : yashy_str_len_of(s);
    long long old_len = old == NULL ? 0 : yashy_str_len_of(old);
    long long new_len = new_text == NULL ? 0 : yashy_str_len_of(new_text);
    if (old_len == 0) {
        yashy_str_init_into(out, s == NULL ? "" : yashy_str_data(s), (size_t)len);
        return;
    }
    long long count = 0;
    for (long long index = 0; index + old_len <= len;) {
        if (memcmp(yashy_str_data(s) + index, yashy_str_data(old), (size_t)old_len) == 0) {
            count++;
            index += old_len;
        } else {
            index++;
        }
    }
    long long total = len;
    if (new_len >= old_len) {
        long long growth = new_len - old_len;
        if (growth != 0 && count > (LLONG_MAX - len) / growth) {
            yashy_str_init_into(out, "", 0);
            return;
        }
        total += count * growth;
    } else {
        total -= count * (old_len - new_len);
    }
    if (!yashy_str_init_into(out, NULL, (size_t)total)) {
        yashy_str_empty_into(out);
        return;
    }
    char *dest = yashy_str_data(out);
    long long source = 0;
    long long target = 0;
    while (source < len) {
        if (source + old_len <= len &&
            memcmp(yashy_str_data(s) + source, yashy_str_data(old), (size_t)old_len) == 0) {
            if (new_len > 0) {
                memcpy(dest + target, yashy_str_data(new_text), (size_t)new_len);
            }
            source += old_len;
            target += new_len;
        } else {
            dest[target++] = yashy_str_data(s)[source++];
        }
    }
}

yashy_str *yashy_str_replace(const yashy_str *s, const yashy_str *old,
                             const yashy_str *new_text) {
    long long len = s == NULL ? 0 : yashy_str_len_of(s);
    long long old_len = old == NULL ? 0 : yashy_str_len_of(old);
    long long new_len = new_text == NULL ? 0 : yashy_str_len_of(new_text);
    if (old_len == 0) {
        return yashy_str_new(s == NULL ? "" : yashy_str_data(s), (size_t)len);
    }
    long long count = 0;
    for (long long index = 0; index + old_len <= len;) {
        if (memcmp(yashy_str_data(s) + index, yashy_str_data(old), (size_t)old_len) == 0) {
            count++;
            index += old_len;
        } else {
            index++;
        }
    }
    long long total = len;
    if (new_len >= old_len) {
        long long growth = new_len - old_len;
        if (growth != 0 && count > (LLONG_MAX - len) / growth) {
            return yashy_str_new("", 0);
        }
        total += count * growth;
    } else {
        total -= count * (old_len - new_len);
    }
    yashy_str *out = yashy_str_new(NULL, (size_t)total);
    if (out == NULL) {
        return NULL;
    }
    long long source = 0;
    long long target = 0;
    while (source < len) {
        if (source + old_len <= len &&
            memcmp(yashy_str_data(s) + source, yashy_str_data(old), (size_t)old_len) == 0) {
            if (new_len > 0) {
                memcpy(yashy_str_data(out) + target, yashy_str_data(new_text), (size_t)new_len);
            }
            source += old_len;
            target += new_len;
        } else {
            yashy_str_data(out)[target++] = yashy_str_data(s)[source++];
        }
    }
    return out;
}

void yashy_str_repeat_into(yashy_str *out, const yashy_str *s, long long count) {
    if (count <= 0 || s == NULL || yashy_str_len_of(s) == 0) {
        yashy_str_init_into(out, "", 0);
        return;
    }
    if (yashy_str_len_of(s) > LLONG_MAX / count) {
        yashy_str_init_into(out, "", 0);
        return;
    }
    long long piece = yashy_str_len_of(s);
    long long total = piece * count;
    if (!yashy_str_init_into(out, NULL, (size_t)total)) {
        yashy_str_empty_into(out);
        return;
    }
    char *dest = yashy_str_data(out);
    for (long long index = 0; index < count; index++) {
        memcpy(dest + index * piece, yashy_str_data(s), (size_t)piece);
    }
}

yashy_str *yashy_str_repeat(const yashy_str *s, long long count) {
    if (count <= 0 || s == NULL || yashy_str_len_of(s) == 0) {
        return yashy_str_new("", 0);
    }
    if (yashy_str_len_of(s) > LLONG_MAX / count) {
        return yashy_str_new("", 0);
    }
    long long total = yashy_str_len_of(s) * count;
    yashy_str *out = yashy_str_new(NULL, (size_t)total);
    if (out == NULL) {
        return NULL;
    }
    for (long long index = 0; index < count; index++) {
        memcpy(yashy_str_data(out) + (index * yashy_str_len_of(s)), yashy_str_data(s), (size_t)yashy_str_len_of(s));
    }
    return out;
}

static void yashy_str_push_piece(yashy_slice *out, const char *bytes,
                                 long long len) {
    yashy_str *piece = yashy_str_new(bytes, (size_t)len);
    if (piece == NULL) {
        return;
    }
    long long before = out->len;
    /* The slice stores `string` values, not pointers to headers. Copy the
     * whole header into the element and free only the temporary heap header;
     * the byte buffer and its shared count move into the slice element. */
    yashy_slice_push(out, piece, (long long)sizeof(yashy_str));
    if (out->len == before) {
        yashy_str_release_value(piece);
    }
    yashy_os_free(piece);
    yashy_count_add(&yashy_live_allocations, -1);
    yashy_count_add(&yashy_str_header_allocations, -1);
    yashy_str_thread_headers--;
}

void yashy_str_split(yashy_slice *out, const yashy_str *s,
                     const yashy_str *separator) {
    if (out == NULL) {
        return;
    }
    out->data = NULL;
    out->len = 0;
    out->cap = 0;
    if (s == NULL) {
        return;
    }
    long long separator_len = separator == NULL ? 0 : yashy_str_len_of(separator);
    if (separator_len == 0) {
        yashy_str_push_piece(out, yashy_str_data(s), yashy_str_len_of(s));
        return;
    }
    long long start = 0;
    long long index = 0;
    while (index + separator_len <= yashy_str_len_of(s)) {
        if (memcmp(yashy_str_data(s) + index, yashy_str_data(separator),
                   (size_t)separator_len) == 0) {
            yashy_str_push_piece(out, yashy_str_data(s) + start, index - start);
            index += separator_len;
            start = index;
        } else {
            index++;
        }
    }
    yashy_str_push_piece(out, yashy_str_data(s) + start, yashy_str_len_of(s) - start);
}

void yashy_str_lines(yashy_slice *out, const yashy_str *s) {
    if (out == NULL) {
        return;
    }
    out->data = NULL;
    out->len = 0;
    out->cap = 0;
    if (s == NULL || yashy_str_len_of(s) == 0) {
        return;
    }
    long long start = 0;
    for (long long index = 0; index < yashy_str_len_of(s); index++) {
        if (yashy_str_data(s)[index] != '\n') {
            continue;
        }
        long long end = index;
        if (end > start && yashy_str_data(s)[end - 1] == '\r') {
            end--;
        }
        yashy_str_push_piece(out, yashy_str_data(s) + start, end - start);
        start = index + 1;
    }
    if (start < yashy_str_len_of(s)) {
        long long end = yashy_str_len_of(s);
        if (end > start && yashy_str_data(s)[end - 1] == '\r') {
            end--;
        }
        yashy_str_push_piece(out, yashy_str_data(s) + start, end - start);
    }
}

yashy_str *yashy_str_from_i64(long long value) {
    char buffer[32];
    int written = snprintf(buffer, sizeof(buffer), "%lld", value);
    if (written < 0 || (size_t)written >= sizeof(buffer)) {
        return NULL;
    }
    return yashy_str_new(buffer, (size_t)written);
}

/* By-value counterparts. The caller owns the header and passes a pointer to
 * it; a short result is written there without any allocation at all. */
void yashy_str_from_i64_into(yashy_str *out, long long value) {
    char buffer[32];
    int written = snprintf(buffer, sizeof(buffer), "%lld", value);
    if (written < 0 || (size_t)written >= sizeof(buffer)) {
        yashy_str_empty_into(out);
        return;
    }
    yashy_str_init_into(out, buffer, (size_t)written);
}

void yashy_str_from_bool_into(yashy_str *out, long long value) {
    const char *text = value != 0 ? "true" : "false";
    yashy_str_init_into(out, text, value != 0 ? 4u : 5u);
}

/* Move a pointer API's freshly built string into a caller-owned value slot.
 * The byte buffer's shared count stays with the value; only the heap header is
 * released here, so ownership is transferred rather than copied. */
void yashy_str_take(yashy_str *s, yashy_str *out) {
    if (out == NULL) {
        return;
    }
    if (s == NULL) {
        yashy_str_empty_into(out);
        return;
    }
    memcpy(out, s, sizeof(yashy_str));
    yashy_os_free(s);
    yashy_count_add(&yashy_live_allocations, -1);
    yashy_count_add(&yashy_str_header_allocations, -1);
    yashy_str_thread_headers--;
}

yashy_str *yashy_str_box(const yashy_str *value) {
    if (value == NULL) {
        return NULL;
    }
    yashy_str *copy = (yashy_str *)yashy_os_malloc(sizeof(yashy_str));
    if (copy == NULL) {
        return NULL;
    }
    if (value->refcount <= 0 || value->cap == YASHY_STR_INLINE || value->cap == -1) {
        /* A literal or inline value has no shared count and possibly no
         * prefix before its bytes. Materialise a real inline string in the
         * box so the pointer API can retain/release it as one owner. */
        yashy_str_init_into(
            copy,
            yashy_str_data(value),
            (size_t)yashy_str_len_of(value)
        );
    } else {
        /* A heap string shares its count with the box: the box is one more
         * owner, and the map's retain/release pair balances it. */
        memcpy(copy, value, sizeof(yashy_str));
        long long *count = yashy_str_count_ptr(copy);
        if (count != NULL) {
            (*count)++;
            copy->refcount = *count;
        }
    }
    yashy_count_add(&yashy_live_allocations, 1);
    yashy_count_add(&yashy_str_header_allocations, 1);
    yashy_str_thread_headers++;
    return copy;
}

void yashy_str_from_char_into(yashy_str *out, unsigned char value) {
    char text = (char)value;
    yashy_str_init_into(out, &text, 1);
}

void yashy_str_concat_into(yashy_str *out, const yashy_str *a, const yashy_str *b) {
    size_t len_a = a == NULL ? 0 : (size_t)yashy_str_len_of(a);
    size_t len_b = b == NULL ? 0 : (size_t)yashy_str_len_of(b);
    if (!yashy_str_init_into(out, NULL, len_a + len_b)) {
        return;
    }
    if (len_a > 0) {
        memcpy(yashy_str_data(out), yashy_str_data(a), len_a);
    }
    if (len_b > 0) {
        memcpy(yashy_str_data(out) + len_a, yashy_str_data(b), len_b);
    }
}

void yashy_str_append_into(yashy_str *out, const yashy_str *a, const yashy_str *b) {
    /* `a` is a by-value copy of the caller's header, but its buffer is the
     * caller's buffer. Growing that buffer in place is still valid: the caller
     * stores `out` back into the slot that held `a`, so the updated header
     * replaces the stale one. The operand is stack storage, so the fallbacks
     * release it with the value variant; the pointer variant would free the
     * caller's slot. Falling back to a copy for every append made
     * `s = s + piece` quadratic, which a 1 MiB `hex_encode` showed as minutes
     * of copying. */
    if (a != NULL && a == b) {
        yashy_str_concat_into(out, a, b);
        yashy_str_release_value((yashy_str *)a);
        return;
    }
    yashy_str *grown = yashy_str_append_in_place((yashy_str *)a, b);
    if (grown != NULL) {
        *out = *grown;
        return;
    }
    yashy_str_concat_into(out, a, b);
    yashy_str_release_value((yashy_str *)a);
}

/* Defined with the format-engine primitives below; the default float spelling
 * rewrites the locale's decimal separator through it. */
static yashy_str *yashy_number_text(const char *text, size_t len);
static void yashy_number_text_into(yashy_str *out, const char *text, size_t len);

/* The shortest `%g` precision that reads back as the same double. 17 is the
 * most significant digits a double can need, and 512 bytes holds the widest
 * fixed-form candidate the exponent rule below can choose. Writes into
 * `buffer` and returns the length, or -1 when the value does not fit. */
static int yashy_format_f64(char *buffer, size_t cap, double value) {
    int precision = 1;
    for (; precision < 17; precision++) {
        int written = snprintf(buffer, cap, "%.*g", precision, value);
        if (written < 0 || (size_t)written >= cap) return -1;
        if (strtod(buffer, NULL) == value) break;
    }
    int written = snprintf(buffer, cap, "%.*g", precision, value);
    if (written < 0 || (size_t)written >= cap) return -1;
    /* `%g` switches to exponent form once the exponent leaves its window.
     * Keep a plain decimal for ordinary magnitudes, as a reader expects, and
     * leave exponent form for very large or very small values. */
    const char *exponent = strchr(buffer, 'e');
    if (exponent != NULL) {
        int exp10 = (int)strtol(exponent + 1, NULL, 10);
        if (exp10 >= -5 && exp10 <= 15) {
            int decimals = precision - 1 - exp10;
            if (decimals < 0) decimals = 0;
            written = snprintf(buffer, cap, "%.*f", decimals, value);
            if (written < 0 || (size_t)written >= cap) return -1;
        }
    }
    return written;
}

void yashy_str_from_f64_into(yashy_str *out, double value) {
    char buffer[512];
    int written = yashy_format_f64(buffer, sizeof(buffer), value);
    if (written < 0) {
        yashy_str_empty_into(out);
        return;
    }
    yashy_number_text_into(out, buffer, (size_t)written);
}

yashy_str *yashy_str_from_f64(double value) {
    char buffer[512];
    int written = yashy_format_f64(buffer, sizeof(buffer), value);
    if (written < 0) return NULL;
    return yashy_number_text(buffer, (size_t)written);
}

yashy_str *yashy_str_from_bool(long long value) {
    const char *text = value != 0 ? "true" : "false";
    return yashy_str_new(text, value != 0 ? 4u : 5u);
}

/* ---- Chars ------------------------------------------------------------
 *
 *     declare i8* @yashy_str_from_char(i8)
 *     declare i8  @yashy_char_from_int(i64)
 *
 * A `char` is one byte, so its string form is a one-byte string: no encoding,
 * no locale, just the byte. `'\xFF'` is a string of length 1 holding 0xFF.
 *
 * The other direction is where a number can stop being a character. 0..=255 is
 * the whole of what a byte can hold, and 300 or -1 has no byte that means it,
 * so the conversion refuses with a message and a failure status rather than
 * truncating. Truncating would turn a program's mistake into a plausible wrong
 * character. */

yashy_str *yashy_str_from_char(unsigned char value) {
    char text = (char)value;
    return yashy_str_new(&text, 1);
}

/* One raw byte as a string, under its own name for the stdlib's
 * `string.from_byte`: the generated-code declaration of
 * `yashy_str_from_char` (pointer return) cannot share a symbol with an
 * extern spelling that returns the string by value. */
yashy_str *yashy_str_single_byte(unsigned char value) {
    return yashy_str_from_char(value);
}

unsigned char yashy_char_from_int(long long value) {
    if (value < 0 || value > 255) {
        fflush(stdout);
        fprintf(
            stderr,
            "panic: value %lld is not a character (0-255)\n",
            value
        );
        fflush(stderr);
        yashy_fault_stop();
    }
    return (unsigned char)value;
}

/* ---- Debug formatting -------------------------------------------------
 *
 * `yashy_str_debug` returns the *debug* form of a string: wrapped in double
 * quotes, with the bytes a reader would otherwise mistake for structure
 * escaped. `${s}` prints the text; `${s:?}` prints something that could be
 * typed back to get the same text -- `"a\nb"`, not a line break in the middle
 * of a report.
 *
 * The escapes are the ones the language's own literals accept (`\"`, `\\`,
 * `\n`, `\r`, `\t`, `\0`) plus `\xNN` for the remaining control bytes. Bytes
 * at or above 0x80 are copied unchanged: they are part of a UTF-8 sequence,
 * and escaping them would turn readable text into a byte dump. */

/* The escaped length of one byte in the debug form. */
static size_t yashy_str_debug_byte_len(unsigned char byte) {
    switch (byte) {
    case '"':
    case '\\':
    case '\n':
    case '\r':
    case '\t':
    case '\0':
        return 2;
    default:
        return (byte < 0x20 || byte == 0x7f) ? 4 : 1;
    }
}

void yashy_str_debug_into(yashy_str *out, const yashy_str *s) {
    static const char hex[] = "0123456789abcdef";
    if (s == NULL) {
        yashy_str_init_into(out, "\"\"", 2);
        return;
    }
    size_t length = (size_t)yashy_str_len_of(s);
    if (length > (SIZE_MAX - 3) / 4) {
        yashy_str_init_into(out, "\"\"", 2);
        return;
    }
    size_t total = 2;
    for (size_t i = 0; i < length; i++) {
        total += yashy_str_debug_byte_len((unsigned char)yashy_str_data(s)[i]);
    }
    if (!yashy_str_init_into(out, NULL, total)) {
        yashy_str_empty_into(out);
        return;
    }
    char *dest = yashy_str_data(out);
    size_t at = 0;
    dest[at++] = '"';
    for (size_t i = 0; i < length; i++) {
        unsigned char byte = (unsigned char)yashy_str_data(s)[i];
        switch (byte) {
        case '"':
            dest[at++] = '\\';
            dest[at++] = '"';
            break;
        case '\\':
            dest[at++] = '\\';
            dest[at++] = '\\';
            break;
        case '\n':
            dest[at++] = '\\';
            dest[at++] = 'n';
            break;
        case '\r':
            dest[at++] = '\\';
            dest[at++] = 'r';
            break;
        case '\t':
            dest[at++] = '\\';
            dest[at++] = 't';
            break;
        case '\0':
            dest[at++] = '\\';
            dest[at++] = '0';
            break;
        default:
            if (byte < 0x20 || byte == 0x7f) {
                dest[at++] = '\\';
                dest[at++] = 'x';
                dest[at++] = hex[byte >> 4];
                dest[at++] = hex[byte & 0x0f];
            } else {
                dest[at++] = (char)byte;
            }
        }
    }
    dest[at++] = '"';
    dest[at] = '\0';
}

yashy_str *yashy_str_debug(const yashy_str *s) {
    static const char hex[] = "0123456789abcdef";
    if (s == NULL) {
        return yashy_str_new("\"\"", 2);
    }
    size_t length = (size_t)yashy_str_len_of(s);
    /* Every byte is at worst `\xNN`, plus the two quotes. The check keeps the
     * multiplication from wrapping on a length near SIZE_MAX. */
    if (length > (SIZE_MAX - 3) / 4) {
        return yashy_str_new("\"\"", 2);
    }
    size_t capacity = length * 4 + 3;
    char *buffer = (char *)yashy_os_malloc(capacity);
    if (buffer == NULL) {
        return NULL;
    }
    size_t at = 0;
    buffer[at++] = '"';
    for (size_t i = 0; i < length; i++) {
        unsigned char byte = (unsigned char)yashy_str_data(s)[i];
        switch (byte) {
        case '"':
            buffer[at++] = '\\';
            buffer[at++] = '"';
            break;
        case '\\':
            buffer[at++] = '\\';
            buffer[at++] = '\\';
            break;
        case '\n':
            buffer[at++] = '\\';
            buffer[at++] = 'n';
            break;
        case '\r':
            buffer[at++] = '\\';
            buffer[at++] = 'r';
            break;
        case '\t':
            buffer[at++] = '\\';
            buffer[at++] = 't';
            break;
        case '\0':
            buffer[at++] = '\\';
            buffer[at++] = '0';
            break;
        default:
            if (byte < 0x20 || byte == 0x7f) {
                buffer[at++] = '\\';
                buffer[at++] = 'x';
                buffer[at++] = hex[byte >> 4];
                buffer[at++] = hex[byte & 0x0f];
            } else {
                buffer[at++] = (char)byte;
            }
        }
    }
    buffer[at++] = '"';
    yashy_str *out = yashy_str_new(buffer, at);
    yashy_os_free(buffer);
    return out;
}

/* The debug form of a char: `'A'`, with the same escapes the string form uses
 * and `'\xNN'` for a byte that has no printable spelling. The quotes are single
 * so that the text could be typed back into a program as a char literal. */
void yashy_str_debug_char_into(yashy_str *out, unsigned char value) {
    static const char hex[] = "0123456789abcdef";
    char buffer[8];
    size_t at = 0;
    buffer[at++] = '\'';
    switch (value) {
    case '\'':
        buffer[at++] = '\\';
        buffer[at++] = '\'';
        break;
    case '\\':
        buffer[at++] = '\\';
        buffer[at++] = '\\';
        break;
    case '\n':
        buffer[at++] = '\\';
        buffer[at++] = 'n';
        break;
    case '\r':
        buffer[at++] = '\\';
        buffer[at++] = 'r';
        break;
    case '\t':
        buffer[at++] = '\\';
        buffer[at++] = 't';
        break;
    case '\0':
        buffer[at++] = '\\';
        buffer[at++] = '0';
        break;
    default:
        if (value < 0x20 || value >= 0x7f) {
            buffer[at++] = '\\';
            buffer[at++] = 'x';
            buffer[at++] = hex[value >> 4];
            buffer[at++] = hex[value & 0x0f];
        } else {
            buffer[at++] = (char)value;
        }
    }
    buffer[at++] = '\'';
    yashy_str_init_into(out, buffer, at);
}

yashy_str *yashy_str_debug_char(unsigned char value) {
    static const char hex[] = "0123456789abcdef";
    char buffer[8];
    size_t at = 0;
    buffer[at++] = '\'';
    switch (value) {
    case '\'':
        buffer[at++] = '\\';
        buffer[at++] = '\'';
        break;
    case '\\':
        buffer[at++] = '\\';
        buffer[at++] = '\\';
        break;
    case '\n':
        buffer[at++] = '\\';
        buffer[at++] = 'n';
        break;
    case '\r':
        buffer[at++] = '\\';
        buffer[at++] = 'r';
        break;
    case '\t':
        buffer[at++] = '\\';
        buffer[at++] = 't';
        break;
    case '\0':
        buffer[at++] = '\\';
        buffer[at++] = '0';
        break;
    default:
        if (value < 0x20 || value >= 0x7f) {
            buffer[at++] = '\\';
            buffer[at++] = 'x';
            buffer[at++] = hex[value >> 4];
            buffer[at++] = hex[value & 0x0f];
        } else {
            buffer[at++] = (char)value;
        }
    }
    buffer[at++] = '\'';
    return yashy_str_new(buffer, at);
}

/* ---- Input ------------------------------------------------------------
 *
 * `yashy_read_line` reads one line from standard input and returns it without
 * its line terminator, as a refcounted string (owned by the caller). At end of
 * input it returns NULL: "no line" and "an empty line" are different answers,
 * and the compiler turns the NULL into `None`.
 *
 * A trailing 0x0D is stripped along with the 0x0A. On Windows the C library
 * folds CRLF to LF before `fgetc` sees it; this is for a CRLF that arrives from
 * somewhere else -- a pipe, or the same program on Linux.
 *
 * The parsers answer 1 and write the number through `out` when the whole text
 * is a number, and 0 when it is not: `parse_i64("12x")` is `None`, not twelve.
 * Reading the leading digits and ignoring the rest is what `strtoll` does on its
 * own, and it turns a malformed line into a plausible-looking wrong number --
 * the failure a user is least likely to notice. Overflow is `None` too, so the
 * contract is exactly "the integer `s` denotes, or nothing". */

yashy_str *yashy_read_line(void) {
    size_t capacity = 128;
    size_t length = 0;
    char *buffer = (char *)yashy_os_malloc(capacity);
    if (buffer == NULL) {
        return NULL;
    }

    int byte;
    int read_any = 0;
    while ((byte = fgetc(stdin)) != EOF) {
        read_any = 1;
        if (byte == '\n') {
            break;
        }
        if (length + 1 >= capacity) {
            size_t grown = capacity * 2;
            char *moved = (char *)yashy_os_realloc(buffer, grown);
            if (moved == NULL) {
                /* Return what was read rather than losing the line: the buffer
                 * still holds `length` valid bytes. */
                break;
            }
            buffer = moved;
            capacity = grown;
        }
        buffer[length++] = (char)byte;
    }

    if (!read_any) {
        yashy_os_free(buffer);
        return NULL;
    }
    if (length > 0 && buffer[length - 1] == '\r') {
        length -= 1;
    }
    yashy_str *line = yashy_str_new(buffer, length);
    yashy_os_free(buffer);
    return line;
}

/* ---- Files and the environment ----------------------------------------
 *
 * Every call that can fail reports `io.Error` instead of a sentinel: `0` is
 * success and `1 + variant_index` is the failure, so a missing file and an
 * empty file are different answers. The compiler's `Result` lowering subtracts
 * one to recover the enum's tag. `read_file` writes the owned string through
 * `out`; `getenv` answers 1/0 because "unset" is not an error.
 *
 * `ftell` returns a C `long`: 32 bits on Windows, 64 elsewhere. A file larger
 * than that reads as `Other` rather than being truncated.
 */

/* The sandbox: when `yashyc run --sandbox` launched this process, the
 * capability set arrived as environment variables. A file entry point reads
 * its allowlist before opening anything; anything outside a listed root is
 * denied before the file is touched, which is what makes the escape corpus
 * fail to escape. Time and memory are measured here too, so a limit breach
 * is reported by the program rather than by a hung test. */

long long yashy_now_ms(void);
long long yashy_live_allocations_now(void);

static long long yashy_sandbox_start_ms = -1;

/* Zero when this process was not launched sandboxed. */
int yashy_sandbox_active(void) {
    const char *requested = getenv("YASHY_SANDBOX");
    return requested != NULL && requested[0] == '1';
}

/* Canonicalise `path` the way the allowlist was canonicalised at launch:
 * Windows `_full_path`, POSIX `realpath`. */
static int yashy_sandbox_canonical(const char *path, char *out, size_t out_size) {
#if defined(_WIN32)
    DWORD got = GetFullPathNameA(path, (DWORD)out_size, out, NULL);
    return got != 0 && (size_t)got < out_size;
#else
    return realpath(path, out) != NULL;
#endif
}

/* Is `path` inside one of the `;`-separated roots in `list`? */
static int yashy_sandbox_listed(const char *list, const char *canonical) {
    if (list == NULL || list[0] == '\0') {
        return 0;
    }
    const char *cursor = list;
    size_t length = strlen(canonical);
    while (*cursor != '\0') {
        const char *separator = strchr(cursor, ';');
        size_t root_length = separator != NULL ? (size_t)(separator - cursor) : strlen(cursor);
        if (root_length > 0 && strncmp(canonical, cursor, root_length) == 0) {
            char next = canonical[root_length];
            if (next == '\0' || next == '\\' || next == '/' ||
                (root_length > 0 && (cursor[root_length - 1] == '\\' || cursor[root_length - 1] == '/'))) {
                return 1;
            }
        }
        if (separator == NULL) {
            break;
        }
        cursor = separator + 1;
    }
    (void)length;
    return 0;
}

/* `0` when the access is allowed (or no sandbox is active), otherwise the
 * `io.Error` variant index to report: `PermissionDenied` for a path outside
 * the allowlist, `Other` for a breached time or memory limit. */
static int yashy_sandbox_check(const char *path, int write) {
    if (!yashy_sandbox_active()) {
        return 0;
    }
    long long now = yashy_now_ms();
    if (yashy_sandbox_start_ms < 0) {
        yashy_sandbox_start_ms = now;
    }
    const char *time_ms = getenv("YASHY_SANDBOX_TIME_MS");
    if (time_ms != NULL && time_ms[0] != '\0') {
        long long limit = atoll(time_ms);
        if (limit > 0 && now - yashy_sandbox_start_ms > limit) {
            return 4; /* Other: the time limit */
        }
    }
    const char *memory_mb = getenv("YASHY_SANDBOX_MEMORY_MB");
    if (memory_mb != NULL && memory_mb[0] != '\0') {
        long long limit = atoll(memory_mb) * 1024LL * 1024LL;
        if (limit > 0 && yashy_live_allocations_now() * 1024LL > limit) {
            return 4; /* Other: the memory limit */
        }
    }
    if (path == NULL) {
        return 0;
    }
    char canonical[4096];
    if (!yashy_sandbox_canonical(path, canonical, sizeof canonical)) {
        return 1; /* PermissionDenied: unresolvable paths are outside */
    }
    const char *list = getenv(write ? "YASHY_SANDBOX_WRITE" : "YASHY_SANDBOX_READ");
    if (!yashy_sandbox_listed(list, canonical)) {
        return 1; /* PermissionDenied */
    }
    return 0;
}

/* Whether the path names something that is not a regular file: a directory, a
 * device, or anything else `stat` can describe but `fopen` would not treat as
 * a file. On Windows this is `_stat64` + `_S_IFREG`; everywhere else it is
 * `stat` + `S_ISREG`. Writing to a directory must report `NotAFile` on both
 * platforms, which is what this helper makes possible. */
static int yashy_path_is_not_a_file(const char *path) {
#if defined(_WIN32)
    struct _stat64 st;
    if (_stat64(path, &st) != 0) {
        return 0;
    }
    return (st.st_mode & _S_IFMT) != _S_IFREG;
#else
    struct stat st;
    if (stat(path, &st) != 0) {
        return 0;
    }
    return !S_ISREG(st.st_mode);
#endif
}

/* Map an errno to an `io.Error` variant index: 0 = NotFound, 1 =
 * PermissionDenied, 2 = AlreadyExists, 3 = NotAFile, 4 = Other. The index is
 * the enum's tag, so the callers return `1 + index` and the compiler's
 * `Result` lowering subtracts one to recover it. */
static int yashy_errno_to_io_error(int err) {
    switch (err) {
        case ENOENT:
            return 0; /* NotFound */
        case EACCES:
        case EPERM:
            return 1; /* PermissionDenied */
        case EEXIST:
            return 2; /* AlreadyExists */
        case EISDIR:
        case ENOTDIR:
            return 3; /* NotAFile */
        default:
            return 4; /* Other */
    }
}

/* Read a file as an owned string. `*out` is written only on success, so a
 * caller never has to release a value it did not receive. */
long long yashy_read_file(const char *path, yashy_str **out) {
    if (!yashy_capability_has("fs.read")) {
        yashy_capability_deny("fs.read");
    }
    if (path == NULL || out == NULL) {
        return 1 + 4; /* Other */
    }
    {
        int denied = yashy_sandbox_check(path, 0);
        if (denied != 0) {
            return 1 + denied;
        }
    }
    if (yashy_path_is_not_a_file(path)) {
        return 1 + 3; /* NotAFile */
    }
    FILE *file = fopen(path, "rb");
    if (file == NULL) {
        return 1 + yashy_errno_to_io_error(errno);
    }
    if (fseek(file, 0, SEEK_END) != 0) {
        fclose(file);
        return 1 + yashy_errno_to_io_error(errno);
    }
    long size = ftell(file);
    if (size < 0 || fseek(file, 0, SEEK_SET) != 0) {
        fclose(file);
        return 1 + yashy_errno_to_io_error(errno);
    }
    yashy_str *contents = yashy_str_new(NULL, (size_t)size);
    if (contents == NULL) {
        fclose(file);
        return 1 + 4; /* Other */
    }
    size_t got = size == 0 ? 0 : fread(yashy_str_data(contents), 1, (size_t)size, file);
    int closed = fclose(file);
    if (got != (size_t)size || closed != 0) {
        /* A short read would hand back half a file as if it were whole. */
        yashy_str_release(contents);
        return 1 + yashy_errno_to_io_error(errno);
    }
    *out = contents;
    return 0;
}

/* Write exactly `len` bytes to a file and report `0` on success or `1 +
 * variant_index` on failure. `bytes` is lent: the function reads them and
 * keeps no pointer, so the caller still owns the string. */
long long yashy_write_file(const char *path, const char *bytes, long long len) {
    if (!yashy_capability_has("fs.write")) {
        yashy_capability_deny("fs.write");
    }
    if (path == NULL || len < 0) {
        return 1 + 4; /* Other */
    }
    {
        int denied = yashy_sandbox_check(path, 1);
        if (denied != 0) {
            return 1 + denied;
        }
    }
    if (yashy_path_is_not_a_file(path)) {
        return 1 + 3; /* NotAFile */
    }
    FILE *file = fopen(path, "wb");
    if (file == NULL) {
        return 1 + yashy_errno_to_io_error(errno);
    }
    size_t written = len == 0 ? 0 : fwrite(bytes, 1, (size_t)len, file);
    int closed = fclose(file);
    if (written != (size_t)len || closed != 0) {
        return 1 + yashy_errno_to_io_error(errno);
    }
    return 0;
}

int yashy_mkdir(const char *path) {
    if (path == NULL) {
        return -1;
    }
#if defined(_WIN32)
    return _mkdir(path) == 0 ? 0 : -1;
#else
    return mkdir(path, 0777) == 0 ? 0 : -1;
#endif
}

/* Read a file as bytes. Writes the slice header into `out` and returns `0` on
 * success or `1 + variant_index` on failure, so `io.Error` is a value the
 * caller matches on rather than an empty string that is also what an empty
 * file reads as. */
long long yashy_read_bytes(const char *path, yashy_slice *out) {
    if (path == NULL || out == NULL) {
        return 1 + 4; /* Other */
    }
    {
        int denied = yashy_sandbox_check(path, 0);
        if (denied != 0) {
            return 1 + denied;
        }
    }
    if (yashy_path_is_not_a_file(path)) {
        return 1 + 3; /* NotAFile */
    }
    FILE *file = fopen(path, "rb");
    if (file == NULL) {
        return 1 + yashy_errno_to_io_error(errno);
    }
    if (fseek(file, 0, SEEK_END) != 0) {
        fclose(file);
        return 1 + yashy_errno_to_io_error(errno);
    }
    long size = ftell(file);
    if (size < 0 || fseek(file, 0, SEEK_SET) != 0) {
        fclose(file);
        return 1 + yashy_errno_to_io_error(errno);
    }
    /* The slice owns the backing array: allocate it here and hand the header
     * back. `[]char` elements are one byte each, so `size` bytes is `size`
     * elements. */
    char *data = (char *)yashy_alloc((size_t)size > 0 ? (size_t)size : 1, 1);
    if (data == NULL) {
        fclose(file);
        return 1 + 4; /* Other */
    }
    size_t got = size == 0 ? 0 : fread(data, 1, (size_t)size, file);
    int closed = fclose(file);
    if (got != (size_t)size || closed != 0) {
        yashy_free(data);
        return 1 + yashy_errno_to_io_error(errno);
    }
    out->data = data;
    out->len = (long long)size;
    out->cap = (long long)size;
    return 0;
}

/* Write exactly `len` bytes to a file and report `0` on success or `1 +
 * variant_index` on failure. `body` is lent: the function reads the bytes and
 * keeps no pointer, so the caller still owns the slice and may free it. */
long long yashy_write_bytes(const char *path, const char *bytes, long long len) {
    if (path == NULL || len < 0) {
        return 1 + 4; /* Other */
    }
    {
        int denied = yashy_sandbox_check(path, 1);
        if (denied != 0) {
            return 1 + denied;
        }
    }
    if (yashy_path_is_not_a_file(path)) {
        return 1 + 3; /* NotAFile */
    }
    FILE *file = fopen(path, "wb");
    if (file == NULL) {
        return 1 + yashy_errno_to_io_error(errno);
    }
    size_t written = len == 0 ? 0 : fwrite(bytes, 1, (size_t)len, file);
    int closed = fclose(file);
    if (written != (size_t)len || closed != 0) {
        return 1 + yashy_errno_to_io_error(errno);
    }
    return 0;
}

/* The environment value. Answers 1 and writes an owned string when the name is
 * set -- an empty variable is set, and reads as `Some("")` -- and 0 when it is
 * not, which the compiler turns into `None`. */
int yashy_getenv(const char *name, yashy_str **out) {
    if (!yashy_capability_has("env")) {
        return 0; /* an ungranted read is indistinguishable from an unset name */
    }
    if (name == NULL || out == NULL) {
        return 0;
    }
    const char *value = getenv(name);
    if (value == NULL) {
        return 0;
    }
    yashy_str *text = yashy_str_new(value, strlen(value));
    if (text == NULL) {
        return 0;
    }
    *out = text;
    return 1;
}

/* ---- Program arguments ----
 *
 * The entry point is emitted as `i32 @main(i32 %argc, i8** %argv)` and calls
 * `yashy_args_init` once, before the Yashy body runs. The vector belongs to the
 * C runtime for the life of the process, so it is stored rather than copied;
 * `yashy_args_slice` copies the pieces a program actually asks for.
 *
 * `args()` excludes `argv[0]`: the first element is the first argument after
 * `yashyc run --`, which is what a CLI wants to read. A second init keeps the
 * first vector -- the entry point calls it once, and a recursive `main` call
 * passes a null pair that must not erase the real one.
 */
static int yashy_argc = 0;
static char **yashy_argv = NULL;

void yashy_args_init(int argc, char **argv) {
    if (yashy_argv != NULL) {
        return;
    }
    yashy_argc = argc;
    yashy_argv = argv;
    /* The last runtime work before `main`. A recursive `main` returns above,
     * so the mark is not overwritten with a second, later stage. */
    yashy_startup_mark_args();
}

/* Fills `out` with owned strings for `argv[1..argc]`. A failed push releases
 * the string it could not append, so a short slice is not a leak. */
void yashy_args_slice(yashy_slice *out) {
    if (out == NULL) {
        return;
    }
    out->data = NULL;
    out->len = 0;
    out->cap = 0;
    if (yashy_argv == NULL) {
        return;
    }
    for (int index = 1; index < yashy_argc; index++) {
        const char *argument = yashy_argv[index];
        if (argument == NULL) {
            break;
        }
        yashy_str *piece = yashy_str_new(argument, strlen(argument));
        if (piece == NULL) {
            return;
        }
        long long before = out->len;
        yashy_slice_push(out, piece, (long long)sizeof(yashy_str));
        yashy_os_free(piece);
        yashy_count_add(&yashy_live_allocations, -1);
        yashy_count_add(&yashy_str_header_allocations, -1);
        yashy_str_thread_headers--;
        if (out->len == before) {
            return;
        }
    }
}

/* ---- Current directory ---- */

/* Answers `0` and writes the current directory as an owned string, or `1 +
 * variant_index` on failure -- the same tag `read_file` uses, because the
 * language's signature is `Result[string, io.Error]`. */
long long yashy_getcwd(yashy_str **out) {
    if (out == NULL) {
        return 1 + 4; /* Other */
    }
#if defined(_WIN32)
    DWORD cap = 256;
    for (int attempt = 0; attempt < 12; attempt++) {
        wchar_t *wide = (wchar_t *)yashy_os_malloc((size_t)cap * sizeof(wchar_t));
        if (wide == NULL) {
            return 1 + 4; /* Other */
        }
        DWORD length = GetCurrentDirectoryW(cap, wide);
        if (length == 0) {
            yashy_os_free(wide);
            return 1 + yashy_errno_to_io_error(errno);
        }
        if (length < cap) {
            int bytes = WideCharToMultiByte(CP_UTF8, 0, wide, (int)length, NULL, 0, NULL, NULL);
            yashy_str *text = bytes > 0 ? yashy_str_new(NULL, (size_t)bytes) : NULL;
            if (text != NULL) {
                (void)WideCharToMultiByte(CP_UTF8, 0, wide, (int)length, yashy_str_data(text), bytes, NULL,
                                          NULL);
            }
            yashy_os_free(wide);
            if (text == NULL) {
                return 1 + 4; /* Other */
            }
            *out = text;
            return 0;
        }
        yashy_os_free(wide);
        if (length > (1u << 20)) {
            break;
        }
        cap = length + 1;
    }
    return 1 + 4; /* Other */
#else
    size_t cap = 256;
    for (int attempt = 0; attempt < 12; attempt++) {
        char *buffer = (char *)yashy_os_malloc(cap);
        if (buffer == NULL) {
            return 1 + 4; /* Other */
        }
        if (getcwd(buffer, cap) != NULL) {
            yashy_str *text = yashy_str_new(buffer, strlen(buffer));
            yashy_os_free(buffer);
            if (text == NULL) {
                return 1 + 4; /* Other */
            }
            *out = text;
            return 0;
        }
        int failure = errno;
        yashy_os_free(buffer);
        if (failure != ERANGE || cap >= (1u << 20)) {
            return 1 + yashy_errno_to_io_error(failure);
        }
        cap *= 2;
    }
    return 1 + 4; /* Other */
#endif
}

/* ---- Reference-counted shared scalars (rc, arc) --------------------------
 *
 * A fixed table of control blocks keeps the runtime out of the GC business:
 * a handle is a slot index plus one, and a cell stays alive while either a
 * strong or a weak reference names it. `Arc` uses the same table with atomic
 * counters; `Rc` uses plain additions because it never crosses a thread.
 * Values are `int64_t` scalars for now; a value that owns a Yashy array or a
 * string needs a typed release hook, which the language does not expose yet.
 */
#define YASHY_RC_CAPACITY 4096

typedef struct {
    long long value;
    long long strong;
    long long weak;
    int atomic;
} yashy_rc_cell;

static yashy_rc_cell *yashy_rc_cells = NULL;
static volatile int yashy_rc_ready = 0; /* 0 = absent, 1 = allocating, 2 = done */

/* The table is 32 bytes per slot and only exists once a program uses `rc` or
 * `arc`; a static array put 128 KB of zeroes in every image. The first claim
 * allocates it; a second thread that arrives during the allocation waits for
 * it rather than claiming a slot in a half-built table. */
static yashy_rc_cell *yashy_rc_table(void) {
    if (yashy_rc_cells != NULL) {
        return yashy_rc_cells;
    }
    if (yashy_atomic_claim(&yashy_rc_ready)) {
        yashy_rc_cells = (yashy_rc_cell *)yashy_os_calloc(YASHY_RC_CAPACITY,
                                                           sizeof(yashy_rc_cell));
        yashy_rc_ready = 2;
    } else {
        while (yashy_rc_ready != 2) {
            /* The allocating thread is a few instructions away; there is no
             * portable yield that is cheaper than the wait itself. */
        }
    }
    return yashy_rc_cells;
}

static long long yashy_rc_add(yashy_rc_cell *cell, long long *field, long long delta) {
#if defined(_MSC_VER)
    (void)cell;
    return InterlockedExchangeAdd64((volatile LONG64 *)field, delta) + delta;
#else
    if (cell->atomic) {
        return __atomic_add_fetch(field, delta, __ATOMIC_SEQ_CST);
    }
    *field += delta;
    return *field;
#endif
}

static long long yashy_rc_load(yashy_rc_cell *cell, long long *field) {
#if defined(_MSC_VER)
    (void)cell;
    return InterlockedCompareExchange64((volatile LONG64 *)field, 0, 0);
#else
    return cell->atomic ? __atomic_load_n(field, __ATOMIC_SEQ_CST) : *field;
#endif
}

static int yashy_rc_cas(yashy_rc_cell *cell, long long *field, long long *expected,
                        long long desired) {
#if defined(_MSC_VER)
    (void)cell;
    return InterlockedCompareExchange64((volatile LONG64 *)field, desired, *expected) == *expected;
#else
    if (cell->atomic) {
        return __atomic_compare_exchange_n(field, expected, desired, 0,
                                           __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST);
    }
    if (*field != *expected) return 0;
    *field = desired;
    return 1;
#endif
}

/* At exit, `yashyc inspect --rc` asks for the live cells through a file. The
 * runtime writes plain rows rather than JSON so it needs no JSON dependency;
 * the driver renders the rows. A cell with a live strong count at exit is a
 * leak or a cycle -- the runtime cannot tell which without an object graph. */
static void yashy_rc_flush(void) {
    const char *path = getenv("YASHY_RC_FILE");
    if (path == NULL || path[0] == '\0' || yashy_rc_cells == NULL) return;
    FILE *out = fopen(path, "w");
    if (out == NULL) return;
    for (long long i = 0; i < YASHY_RC_CAPACITY; i++) {
        yashy_rc_cell *cell = &yashy_rc_cells[i];
        long long strong = yashy_rc_load(cell, &cell->strong);
        long long weak = yashy_rc_load(cell, &cell->weak);
        if (strong == 0 && weak == 0) continue;
        fprintf(out, "%lld %lld %lld\n", i + 1, strong, weak);
    }
    fclose(out);
}

/* Claiming a free slot is always atomic, even for an Rc table: two threads
 * may create an Rc and an Arc at the same time and must not claim one slot. */
static int yashy_rc_claim(yashy_rc_cell *cell) {
#if defined(_MSC_VER)
    return InterlockedCompareExchange64((volatile LONG64 *)&cell->strong, 1, 0) == 0;
#else
    long long expected = 0;
    return __atomic_compare_exchange_n(&cell->strong, &expected, 1, 0,
                                       __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST);
#endif
}

static yashy_rc_cell *yashy_rc_cell_of(long long handle) {
    if (handle <= 0 || handle > YASHY_RC_CAPACITY || yashy_rc_cells == NULL) {
        return NULL;
    }
    return &yashy_rc_cells[(size_t)(handle - 1)];
}

long long yashy_rc_new(long long value, int atomic) {
    if (yashy_rc_table() == NULL) return 0;
    for (long long i = 0; i < YASHY_RC_CAPACITY; i++) {
        yashy_rc_cell *cell = &yashy_rc_cells[i];
        if (!yashy_rc_claim(cell)) continue;
        cell->atomic = atomic;
        cell->value = value;
        cell->weak = 0;
        return i + 1;
    }
    return 0;
}

long long yashy_rc_clone(long long handle) {
    yashy_rc_cell *cell = yashy_rc_cell_of(handle);
    if (cell == NULL) return 0;
    yashy_rc_add(cell, &cell->strong, 1);
    return handle;
}

void yashy_rc_release(long long handle) {
    yashy_rc_cell *cell = yashy_rc_cell_of(handle);
    if (cell == NULL) return;
    if (yashy_rc_add(cell, &cell->strong, -1) != 0) return;
    if (yashy_rc_load(cell, &cell->weak) == 0) {
        cell->value = 0;
    }
}

int yashy_rc_get(long long handle, long long *out) {
    yashy_rc_cell *cell = yashy_rc_cell_of(handle);
    if (cell == NULL || out == NULL || yashy_rc_load(cell, &cell->strong) == 0) return 0;
    *out = cell->value;
    return 1;
}

long long yashy_rc_strong(long long handle) {
    yashy_rc_cell *cell = yashy_rc_cell_of(handle);
    return cell == NULL ? 0 : yashy_rc_load(cell, &cell->strong);
}

long long yashy_rc_weak(long long handle) {
    yashy_rc_cell *cell = yashy_rc_cell_of(handle);
    return cell == NULL ? 0 : yashy_rc_load(cell, &cell->weak);
}

long long yashy_weak_new(long long handle) {
    yashy_rc_cell *cell = yashy_rc_cell_of(handle);
    if (cell == NULL) return 0;
    yashy_rc_add(cell, &cell->weak, 1);
    return handle;
}

int yashy_weak_upgrade(long long handle, long long *out) {
    yashy_rc_cell *cell = yashy_rc_cell_of(handle);
    if (cell == NULL || out == NULL) return 0;
    /* A weak reference keeps the cell, so a failed upgrade is a miss rather
     * than a use-after-free. Compare and swap so a concurrent last release
     * cannot be resurrected between the check and the increment. */
    for (;;) {
        long long strong = yashy_rc_load(cell, &cell->strong);
        long long expected = strong;
        if (strong == 0) return 0;
        if (yashy_rc_cas(cell, &cell->strong, &expected, strong + 1)) break;
    }
    *out = cell->value;
    return 1;
}

void yashy_weak_release(long long handle) {
    yashy_rc_cell *cell = yashy_rc_cell_of(handle);
    if (cell == NULL) return;
    if (yashy_rc_add(cell, &cell->weak, -1) == 0
        && yashy_rc_load(cell, &cell->strong) == 0) {
        cell->value = 0;
    }
}

/* ---- Clock and sleep ----
 *
 * `now()` is a wall clock in milliseconds since the Unix epoch, not a
 * monotonic one: a system clock adjustment can make it go backwards. That is
 * the value a CLI timestamp wants; a monotonic clock is a separate builtin if
 * one is ever needed.
 */

long long yashy_now_ms(void) {
    /* The clock is a capability: a manifest that installs a grant set must
     * name `clock` before a program may read wall time. `--deterministic`
     * still fixes the value once the grant is present. */
    if (!yashy_capability_has("clock")) {
        yashy_capability_deny("clock");
    }
    /* In deterministic mode the virtual clock is the only clock a program
     * sees; it starts at the seed and moves only when a task sleeps. */
    if (yashy_sched_active()) {
        /* Deterministic mode installs the scheduler, whose virtual clock is
         * the only clock the program sees. A read is still a clock read, so it
         * is recorded: `yashyc trace --events` must name it on this path too. */
        long long virtual_now = yashy_sched_now_ms();
        yashy_trace_record(YASHY_TRACE_CLOCK, virtual_now, YASHY_TRACE_CALLER(), 0);
        return virtual_now;
    }
    /* The clock is a capability: `--deterministic` fixes it to the same seed
     * the entropy source and the log sink use. A reader is named in
     * `yashyc trace --events` so a program that looks at the clock can be
     * found from its trace. */
    const char *deterministic = getenv("YASHY_DETERMINISTIC");
    if (deterministic != NULL && deterministic[0] == '1') {
        const char *seed = getenv("YASHY_DETERMINISTIC_SEED");
        long long fixed = seed != NULL && seed[0] != '\0' ? atoll(seed) : 1700000000000LL;
        yashy_trace_record(YASHY_TRACE_CLOCK, fixed, YASHY_TRACE_CALLER(), 0);
        return fixed;
    }
#if defined(_WIN32)
    FILETIME file_time;
    GetSystemTimeAsFileTime(&file_time);
    ULARGE_INTEGER value;
    value.LowPart = file_time.dwLowDateTime;
    value.HighPart = file_time.dwHighDateTime;
    /* 100-nanosecond intervals since 1601-01-01; shift to the Unix epoch. */
    return (long long)((value.QuadPart - 116444736000000000ULL) / 10000ULL);
#else
    struct timespec now;
#if defined(CLOCK_REALTIME)
    if (clock_gettime(CLOCK_REALTIME, &now) == 0) {
        return (long long)now.tv_sec * 1000LL + (long long)(now.tv_nsec / 1000000L);
    }
#endif
    return (long long)time(NULL) * 1000LL;
#endif
}

/* Blocks for at least `ms` milliseconds. A non-positive request is a no-op.
 * POSIX retries after a signal; Windows splits a value too large for one
 * `Sleep` call into chunks. */
void yashy_sleep_ms(long long ms) {
    if (ms <= 0) {
        return;
    }
    if (yashy_sched_active()) {
        yashy_sched_sleep(ms);
        return;
    }
#if defined(_WIN32)
    while (ms > 0) {
        DWORD chunk = ms > 0x7fffffffLL ? 0x7fffffffUL : (DWORD)ms;
        Sleep(chunk);
        ms -= (long long)chunk;
    }
#else
    struct timespec request;
    request.tv_sec = (time_t)(ms / 1000LL);
    request.tv_nsec = (long)((ms % 1000LL) * 1000000LL);
    while (nanosleep(&request, &request) == -1 && errno == EINTR) {
    }
#endif
}

/* Whether only whitespace is left in `s` -- the second half of "the whole
 * string is a number". `strtoll` stops at the first character it cannot read, so
 * the position it stopped at is the only evidence that anything was left over. */
static int yashy_only_space_remains(const char *s) {
    while (*s != '\0') {
        if (!isspace((unsigned char)*s)) {
            return 0;
        }
        s += 1;
    }
    return 1;
}

long long yashy_parse_i64(const yashy_str *s, long long *out) {
    if (s == NULL || out == NULL) {
        return 0;
    }
    const char *text = yashy_str_data(s);
    errno = 0;
    char *end = NULL;
    long long value = strtoll(text, &end, 10);
    if (end == text || errno == ERANGE) {
        return 0;
    }
    if (!yashy_only_space_remains(end)) {
        return 0;
    }
    *out = value;
    return 1;
}

long long yashy_parse_f64(const yashy_str *s, double *out) {
    if (s == NULL || out == NULL) {
        return 0;
    }
    const char *text = yashy_str_data(s);
    errno = 0;
    char *end = NULL;
    double value = strtod(text, &end);
    if (end == text || errno == ERANGE) {
        return 0;
    }
    if (!yashy_only_space_remains(end)) {
        return 0;
    }
    *out = value;
    return 1;
}

/* ---- Slices ----
 *
 * See the header for the contract. Two decisions are worth spelling out here:
 *
 * - Growth doubles from a capacity of four. Starting at four avoids a malloc
 *   per element for the common one-at-a-time build, and doubling keeps the
 *   total copy work linear.
 * - A failed grow leaves the slice exactly as it was. There is no error channel
 *   in the ABI, and faking one by aborting would make an allocation failure
 *   look like a language fault; the caller sees the element simply not arrive.
 */
/* Ensure room for at least `cap` elements, keeping every element already
 * stored: when the slice already has the room this is a no-op, otherwise the
 * live elements are copied into the larger block and the old one is freed.
 * The length never changes. A size overflow or a failed allocation leaves
 * the slice exactly as it was, the same rule `push` follows. */
void yashy_slice_reserve(yashy_slice *slice, long long cap, long long element_size) {
    char *data;

    if (slice == NULL || cap <= slice->cap || element_size <= 0) {
        return;
    }
    if (cap > LLONG_MAX / element_size) {
        return;
    }
    data = (char *)yashy_alloc((size_t)(cap * element_size), 8);
    if (data == NULL) {
        return;
    }
    if (slice->data != NULL && slice->len > 0) {
        memcpy(data, slice->data, (size_t)(slice->len * element_size));
    }
    yashy_free(slice->data);
    slice->data = data;
    slice->cap = cap;
}

void yashy_slice_push(yashy_slice *slice, const void *element, long long element_size) {
    if (slice == NULL || element == NULL || element_size <= 0) {
        return;
    }
    if (slice->data == NULL) {
        /* A header can carry a capacity without bytes when a reservation was
         * skipped (a failed allocation, or an empty source). Start over so the
         * grow path allocates instead of writing through a null pointer. */
        slice->len = 0;
        slice->cap = 0;
    }
    if (slice->len >= slice->cap) {
        long long cap = slice->cap > 0 ? slice->cap * 2 : 4;
        if (cap > LLONG_MAX / element_size) {
            return;
        }
        char *data = (char *)yashy_realloc(slice->data, slice->len * element_size,
                                           cap * element_size, 8);
        if (data == NULL) {
            return;
        }
        slice->data = data;
        slice->cap = cap;
    }
    memcpy((char *)slice->data + (size_t)(slice->len * element_size), element,
           (size_t)element_size);
    slice->len += 1;
}

void yashy_slice_free(yashy_slice *slice) {
    if (slice == NULL) {
        return;
    }
    yashy_free(slice->data);
    slice->data = NULL;
    slice->len = 0;
    slice->cap = 0;
}

/* Releases every element of a `[]string`, then the array itself.
 *
 * A slice of strings owns one reference per element: `push` and the literal
 * retain each handle, and this is the only place that drops them. A static
 * string has a zero refcount, so `yashy_str_release` leaves it alone and
 * `[]string { "a", "b" }` costs nothing to free. The header is zeroed exactly
 * as `yashy_slice_free` does, so a second free through a stale header is a
 * no-op rather than a double free. */
void yashy_slice_free_strings(yashy_slice *slice) {
    if (slice == NULL) {
        return;
    }
    if (slice->data != NULL) {
        yashy_str *elements = (yashy_str *)slice->data;
        for (long long index = 0; index < slice->len; index++) {
            yashy_str_release_value(elements + index);
        }
    }
    yashy_free(slice->data);
    slice->data = NULL;
    slice->len = 0;
    slice->cap = 0;
}

/* ---- Slice access ------------------------------------------------------
 *
 *     declare i64 @yashy_slice_get(ptr, i64, ptr, i64)
 *     declare i64 @yashy_slice_pop(ptr, ptr, i64)
 *
 * Both answer 0 or 1 and copy the element into `out` only on 1. `get` tests
 * the index against `len` *signed*: a negative index is a miss, not the same
 * address as `len + index`, which is the wraparound a C program would read by
 * accident. `pop` decrements first, so the value it copies is the one that
 * just left the slice and a second call cannot see it again.
 *
 * The runtime never traps and never writes on a miss. Generated code turns the
 * flag into an `Option` tag, so "out of range" is a value the program can
 * match, and the payload slot it loads from holds a zero the caller stored.
 *
 * A null slice, a null `out`, an empty slice and a non-positive stride are all
 * the same miss. `slice->data` is null exactly when nothing was ever pushed,
 * which `len == 0` already covers, but the check keeps the pointer arithmetic
 * below free of a null base. */

long long yashy_slice_get(yashy_slice *slice, long long index, void *out,
                          long long element_size) {
    if (slice == NULL || out == NULL || element_size <= 0 || index < 0 ||
        index >= slice->len || slice->data == NULL) {
        return 0;
    }
    yashy_slice_get_unchecked(slice, index, out, element_size);
    return 1;
}

long long yashy_slice_pop(yashy_slice *slice, void *out, long long element_size) {
    if (slice == NULL || out == NULL || element_size <= 0 || slice->len <= 0 ||
        slice->data == NULL) {
        return 0;
    }
    slice->len -= 1;
    memcpy(out, (const char *)slice->data + (size_t)(slice->len * element_size),
           (size_t)element_size);
    return 1;
}

long long yashy_slice_set(yashy_slice *slice, long long index, const void *element,
                          long long element_size) {
    if (slice == NULL || element == NULL || element_size <= 0 || index < 0 ||
        index >= slice->len || slice->data == NULL) {
        return 0;
    }
    memcpy((char *)slice->data + (size_t)(index * element_size), element,
           (size_t)element_size);
    return 1;
}

/* ---- Slice mutation ----------------------------------------------------
 *
 *     declare i64 @yashy_slice_insert(ptr, i64, ptr, i64)
 *     declare i64 @yashy_slice_remove(ptr, i64, ptr, i64)
 *     declare void @yashy_slice_clear(ptr)
 *     declare void @yashy_slice_clear_strings(ptr)
 *     declare void @yashy_slice_reverse(ptr, i64)
 *     declare void @yashy_slice_sort_i64(ptr)
 *
 * `insert` accepts `0..=len` and `remove` accepts `0..len`; anything else is a
 * 0 answer and leaves the array untouched. Insert grows through the same
 * `yashy_slice_push` path as an append, then shifts the tail right, so the
 * growth policy stays in one place. A failed grow is a 0 answer rather than a
 * partially shifted array.
 *
 * `clear` keeps the backing array and capacity: a later push reuses them. A
 * `[]string` must release its elements first, which is why the checker emits a
 * different entry point for that element type.
 *
 * `reverse` swaps bytes, so it does not need to know the element type. `sort`
 * is deliberately limited to `i64` in this phase; `qsort` with a comparator is
 * enough for the one type the checker admits. */

long long yashy_slice_insert(yashy_slice *slice, long long index,
                             const void *element, long long element_size) {
    if (slice == NULL || element == NULL || element_size <= 0 || index < 0 ||
        index > slice->len || (slice->len > 0 && slice->data == NULL)) {
        return 0;
    }
    if (slice->len >= slice->cap) {
        long long before = slice->len;
        yashy_slice_push(slice, element, element_size);
        if (slice->len != before + 1 || slice->data == NULL) {
            return 0;
        }
        char *data = (char *)slice->data;
        for (long long position = before - 1; position >= index; position--) {
            memmove(data + (size_t)((position + 1) * element_size),
                    data + (size_t)(position * element_size),
                    (size_t)element_size);
        }
        memcpy(data + (size_t)(index * element_size), element,
               (size_t)element_size);
        return 1;
    }
    char *data = (char *)slice->data;
    memmove(data + (size_t)((index + 1) * element_size),
            data + (size_t)(index * element_size),
            (size_t)((slice->len - index) * element_size));
    memcpy(data + (size_t)(index * element_size), element,
           (size_t)element_size);
    slice->len += 1;
    return 1;
}

long long yashy_slice_remove(yashy_slice *slice, long long index, void *out,
                             long long element_size) {
    if (slice == NULL || out == NULL || element_size <= 0 || index < 0 ||
        index >= slice->len || slice->data == NULL) {
        return 0;
    }
    char *data = (char *)slice->data;
    memcpy(out, data + (size_t)(index * element_size), (size_t)element_size);
    memmove(data + (size_t)(index * element_size),
            data + (size_t)((index + 1) * element_size),
            (size_t)((slice->len - index - 1) * element_size));
    slice->len -= 1;
    return 1;
}

void yashy_slice_clear(yashy_slice *slice) {
    if (slice == NULL) {
        return;
    }
    slice->len = 0;
}

void yashy_slice_clear_strings(yashy_slice *slice) {
    if (slice == NULL) {
        return;
    }
    if (slice->data != NULL) {
        yashy_str *elements = (yashy_str *)slice->data;
        for (long long index = 0; index < slice->len; index++) {
            yashy_str_release_value(elements + index);
        }
    }
    slice->len = 0;
}

void yashy_slice_reverse(yashy_slice *slice, long long element_size) {
    if (slice == NULL || element_size <= 0 || slice->len < 2 ||
        slice->data == NULL) {
        return;
    }
    char *data = (char *)slice->data;
    for (long long index = 0; index < slice->len / 2; index++) {
        char *left = data + (size_t)(index * element_size);
        char *right = data + (size_t)((slice->len - 1 - index) * element_size);
        for (long long byte = 0; byte < element_size; byte++) {
            char temporary = left[byte];
            left[byte] = right[byte];
            right[byte] = temporary;
        }
    }
}

static int yashy_compare_i64(const void *left, const void *right) {
    long long a = *(const long long *)left;
    long long b = *(const long long *)right;
    return (a > b) - (a < b);
}

void yashy_slice_sort_i64(yashy_slice *slice) {
    if (slice == NULL || slice->len < 2 || slice->data == NULL) {
        return;
    }
    qsort(slice->data, (size_t)slice->len, sizeof(long long), yashy_compare_i64);
}

/* ---- Slice search, extend and copy -------------------------------------
 *
 *     declare i64 @yashy_slice_index_of_i64(ptr, i64)
 *     declare i64 @yashy_slice_index_of_f64(ptr, double)
 *     declare i64 @yashy_slice_index_of_bool(ptr, i64)
 *     declare i64 @yashy_slice_index_of_string(ptr, i8*)
 *     declare void @yashy_slice_extend(ptr, ptr, i64)
 *     declare void @yashy_slice_extend_strings(ptr, ptr)
 *     declare void @yashy_slice_slice(ptr, ptr, i64, i64, i64)
 *     declare void @yashy_slice_slice_strings(ptr, ptr, i64, i64)
 *
 * The search helpers return the first matching index, or -1. `f64` uses
 * numeric equality, so a NaN never matches; `string` compares contents, not
 * handles. `extend` consumes the source: it appends every element and then
 * frees the source's backing array. The `_strings` variant retains each element
 * before the source releases its own references.
 *
 * `slice` clamps both bounds to `0..=len` and treats an end before the start as
 * an empty range. The result is a fresh backing array; the `_strings` variant
 * retains each copied handle. A failed allocation yields the empty slice. */

long long yashy_slice_index_of_i64(yashy_slice *slice, long long value) {
    if (slice == NULL || slice->data == NULL) {
        return -1;
    }
    const long long *elements = (const long long *)slice->data;
    for (long long index = 0; index < slice->len; index++) {
        if (elements[index] == value) {
            return index;
        }
    }
    return -1;
}

long long yashy_slice_index_of_f64(yashy_slice *slice, double value) {
    if (slice == NULL || slice->data == NULL) {
        return -1;
    }
    const double *elements = (const double *)slice->data;
    for (long long index = 0; index < slice->len; index++) {
        if (elements[index] == value) {
            return index;
        }
    }
    return -1;
}

long long yashy_slice_index_of_bool(yashy_slice *slice, long long value) {
    if (slice == NULL || slice->data == NULL) {
        return -1;
    }
    const unsigned char *elements = (const unsigned char *)slice->data;
    unsigned char needle = value != 0;
    for (long long index = 0; index < slice->len; index++) {
        if ((elements[index] != 0) == needle) {
            return index;
        }
    }
    return -1;
}

long long yashy_slice_index_of_char(yashy_slice *slice, long long value) {
    if (slice == NULL || slice->data == NULL) {
        return -1;
    }
    const unsigned char *elements = (const unsigned char *)slice->data;
    unsigned char needle = (unsigned char)(value & 0xff);
    for (long long index = 0; index < slice->len; index++) {
        if (elements[index] == needle) {
            return index;
        }
    }
    return -1;
}

long long yashy_slice_index_of_string(yashy_slice *slice, const yashy_str *value) {
    if (slice == NULL || slice->data == NULL || value == NULL) {
        return -1;
    }
    const yashy_str *elements = (const yashy_str *)slice->data;
    for (long long index = 0; index < slice->len; index++) {
        if (yashy_str_eq(elements + index, value)) {
            return index;
        }
    }
    return -1;
}

void yashy_slice_extend(yashy_slice *slice, yashy_slice *other,
                        long long element_size) {
    if (slice == NULL || other == NULL || slice == other || element_size <= 0) {
        return;
    }
    if (other->data != NULL) {
        const char *data = (const char *)other->data;
        for (long long index = 0; index < other->len; index++) {
            yashy_slice_push(slice, data + (size_t)(index * element_size),
                             element_size);
        }
    }
    yashy_slice_free(other);
}

void yashy_slice_extend_strings(yashy_slice *slice, yashy_slice *other) {
    if (slice == NULL || other == NULL || slice == other) {
        return;
    }
    if (other->data != NULL) {
        yashy_str *elements = (yashy_str *)other->data;
        for (long long index = 0; index < other->len; index++) {
            yashy_str *element = elements + index;
            yashy_str_retain(element);
            long long before = slice->len;
            yashy_slice_push(slice, element, sizeof(yashy_str));
            if (slice->len == before) {
                yashy_str_release_value(element);
            }
        }
    }
    yashy_slice_free_strings(other);
}

void yashy_slice_slice(yashy_slice *out, yashy_slice *source, long long start,
                       long long end, long long element_size) {
    if (out == NULL) {
        return;
    }
    out->data = NULL;
    out->len = 0;
    out->cap = 0;
    if (source == NULL || source->data == NULL || element_size <= 0) {
        return;
    }
    if (start < 0) {
        start = 0;
    } else if (start > source->len) {
        start = source->len;
    }
    if (end < 0) {
        end = 0;
    } else if (end > source->len) {
        end = source->len;
    }
    if (end < start) {
        end = start;
    }
    long long count = end - start;
    if (count <= 0 || count > LLONG_MAX / element_size) {
        return;
    }
    char *data = (char *)yashy_alloc(count * element_size, 8);
    if (data == NULL) {
        return;
    }
    memcpy(data, (const char *)source->data + (size_t)(start * element_size),
           (size_t)(count * element_size));
    out->data = data;
    out->len = count;
    out->cap = count;
}

void yashy_slice_slice_strings(yashy_slice *out, yashy_slice *source,
                               long long start, long long end) {
    if (out == NULL) {
        return;
    }
    out->data = NULL;
    out->len = 0;
    out->cap = 0;
    if (source == NULL || source->data == NULL) {
        return;
    }
    if (start < 0) {
        start = 0;
    } else if (start > source->len) {
        start = source->len;
    }
    if (end < 0) {
        end = 0;
    } else if (end > source->len) {
        end = source->len;
    }
    if (end < start) {
        end = start;
    }
    long long count = end - start;
    if (count <= 0 || count > LLONG_MAX / (long long)sizeof(yashy_str)) {
        return;
    }
    yashy_str *data =
        (yashy_str *)yashy_alloc(count * (long long)sizeof(yashy_str), 8);
    if (data == NULL) {
        return;
    }
    const yashy_str *elements = (const yashy_str *)source->data;
    for (long long index = 0; index < count; index++) {
        data[index] = elements[start + index];
        yashy_str_retain(data + index);
    }
    out->data = (char *)data;
    out->len = count;
    out->cap = count;
}

/* ---- Diagnostics -------------------------------------------------------
 *
 *     declare void @yashy_panic(i8*, i8*, i64, i64)
 *
 * `yashy_panic` is where a program stops. It writes the position the panic was
 * written at and the message to standard error, then ends the process with a
 * failure status. It never returns, so generated code puts `unreachable` after
 * every call.
 *
 * It does **not** unwind. The generated code runs the `defer` bodies registered
 * in the *panicking function's* open scopes before it calls this, so that
 * function's cleanup happens; a `defer` registered in a caller does not run,
 * because there are no landing pads yet. That is M4's first half: the plan's
 * next task replaces this body with a throw that generated landing pads catch,
 * and the deferred calls move onto that path. Until then the process dies. The
 * limitation is stated rather than hidden, and dying is the honest reading of
 * the alternative -- before `panic` existed a program with an unrecoverable
 * condition printed a wrong answer and exited zero, which is worse than either.
 *
 * `stdout` is flushed first, so a program that printed before it panicked does
 * not lose that output to a buffer that would never be flushed. `exit` is used
 * rather than `abort` for the same reason: it flushes both streams, and a caller
 * reading the exit status still sees the failure.
 *
 * `file` is the path the compiler was handed and may be relative; `line` and
 * `column` are one-based and count characters, like every other diagnostic.
 *
 * Task-aware debugging (phase 10 task 7): when `YASHY_DEBUG=1` — which is
 * what `yashyc run --debug` and `yashyc tasks` set for the child — the panic
 * path also prints the executor's live tasks (`yashy_tasks_dump`, in
 * executor.c) before exiting, so a panic names every task that was alive.
 * The dump is empty when no task was ever created, which is how a plain
 * synchronous panic stays quiet.
 */
/* The debug dump hook every panic path shares: `YASHY_DEBUG=1` prints the
 * live tasks before the process ends. Evaluated on the cold path only;
 * without the variable this is one `getenv` and nothing else. */
static void yashy_debug_dump_if_enabled(void);

/* ---- Capability handle ---------------------------------------------------
 *
 * A manifest that declares `[capabilities]` makes the compiler emit one
 * `yashy_capability_init` call at program entry with the resolved grant names
 * as a comma-separated string. Until that call happens the handle is
 * permissive, so a program built without a declaration keeps the behaviour it
 * always had. After it, only named capabilities are granted, and an operation
 * that needs a missing one is refused where the runtime performs it -- not
 * only at the HIR call site, so an IR hand-written around the front end cannot
 * exceed the grant either.
 *
 * The table is small and fixed: a program can name at most
 * `YASHY_CAPABILITY_MAX` grants, which is well above the closed capability
 * name set in `yashy-manifest`. Names point into the static global the compiler
 * emitted, so no allocation or cleanup is needed.
 */
#define YASHY_CAPABILITY_MAX 16
static const char *yashy_capability_grants[YASHY_CAPABILITY_MAX];
static int yashy_capability_count = -1; /* -1: not initialized, permissive */

void yashy_capability_init(const char *csv) {
    yashy_capability_count = 0;
    if (csv == NULL) {
        return;
    }
    const char *cursor = csv;
    while (*cursor != '\0' && yashy_capability_count < YASHY_CAPABILITY_MAX) {
        yashy_capability_grants[yashy_capability_count++] = cursor;
        const char *comma = strchr(cursor, ',');
        if (comma == NULL) {
            break;
        }
        cursor = comma + 1;
    }
}

int yashy_capability_has(const char *name) {
    if (yashy_capability_count < 0) {
        return 1;
    }
    if (name == NULL) {
        return 0;
    }
    size_t length = strlen(name);
    for (int index = 0; index < yashy_capability_count; ++index) {
        const char *grant = yashy_capability_grants[index];
        const char *comma = strchr(grant, ',');
        size_t granted = comma != NULL ? (size_t)(comma - grant) : strlen(grant);
        if (granted == length && strncmp(grant, name, length) == 0) {
            return 1;
        }
    }
    return 0;
}

void yashy_capability_deny(const char *name) {
    fflush(stdout);
    fprintf(stderr, "capability denied: %s\n", name != NULL ? name : "<unknown>");
    yashy_debug_dump_if_enabled();
    fflush(stderr);
    exit(1);
}

static void yashy_debug_dump_if_enabled(void) {
    const char *requested = getenv("YASHY_DEBUG");
    if (requested != NULL && requested[0] == '1') {
        yashy_tasks_dump();
    }
}

/* ---- Fault boundaries --------------------------------------------------
 *
 *     declare i32 @yashy_fault_run(i8*, i8*)
 *
 * `guard(f, args...)` runs the call and answers `Option[result]`: `None` when
 * the body faulted, `Some(result)` when it finished. The boundary is a
 * `setjmp` in this runtime frame, so a fault leaves an abandoned Yashy frame
 * by `longjmp` instead of ending the process; that is the whole mechanism,
 * and it adds no exception type, no unwind table and no `catch` block to the
 * language. A guarded fault still prints its position and message first,
 * exactly as an uncaught one does, so it is never silent.
 *
 * The frame is per thread: a guard in one connection's worker cannot catch a
 * fault on another thread, and a fault with no frame on its own thread still
 * ends the process. Frames nest, and the innermost one resumes.
 *
 * What a caught fault does *not* do is run the abandoned frame's `defer`
 * blocks: `longjmp` jumps past the code that would, and Yashy has no
 * unwinding tables (there is nothing to unwind -- no destructors, no
 * exceptions). A guard therefore belongs at a boundary that ends a unit of
 * work, such as one HTTP request, and the guarded body must not be the only
 * owner of something the rest of the program still needs. This is the C rule
 * for `setjmp`, written down rather than implied.
 */

typedef struct yashy_fault_frame {
    jmp_buf environment;
    struct yashy_fault_frame *previous;
} yashy_fault_frame;

static YASHY_THREAD_LOCAL yashy_fault_frame *yashy_fault_top = NULL;

/* Resume at the innermost guard on this thread, or end the process when
 * there is none. The frame is popped before the jump, so a fault while the
 * resumed code is running is caught by the next guard out (or ends the
 * process) rather than re-entering the frame that just fired. */
static void yashy_fault_stop(void) {
    if (yashy_fault_top != NULL) {
        yashy_fault_frame *frame = yashy_fault_top;
        yashy_fault_top = frame->previous;
        longjmp(frame->environment, 1);
    }
    exit(1);
}

/* Run `body(context)` at a fault boundary. Answers 0 when it returned and 1
 * when a fault resumed here; the caller's thunk has already stored the
 * result by then, and left the slot untouched on the fault path. */
int yashy_fault_run(void (*body)(void *), void *context) {
    yashy_fault_frame frame;
    frame.previous = yashy_fault_top;
    yashy_fault_top = &frame;
    if (setjmp(frame.environment) != 0) {
        return 1;
    }
    body(context);
    yashy_fault_top = frame.previous;
    return 0;
}

void yashy_panic(const yashy_str *message, const yashy_str *file, long long line, long long column) {
    fflush(stdout);
    fprintf(
        stderr,
        "%s:%lld:%lld: panic: %s\n",
        file != NULL ? yashy_str_data(file) : "<unknown>",
        line,
        column,
        yashy_str_data(message)
    );
    yashy_debug_dump_if_enabled();
    fflush(stderr);
    yashy_fault_stop();
}

/* ---- Exiting -----------------------------------------------------------
 *
 *     declare void @yashy_exit(i64)
 *
 * `os.exit(code)` ends the process with `code` as its exit status, which is the
 * one thing a program could not do for itself: `main`'s return value is the exit
 * status, but only for a program that reaches the end of `main` -- and an
 * `os.exit` in the middle of a helper would have to be threaded back through
 * every caller to have the same effect.
 *
 * It takes an `i64` rather than the `i32` the operating system reads, because
 * `i64` is the only integer type Yashy has; the cast is here, once, instead of at
 * every call site. Both streams are flushed first for the same reason
 * `yashy_panic` flushes: output written before the exit must not be lost to a
 * buffer that never gets flushed. */
void yashy_exit(long long code) {
    fflush(stdout);
    fflush(stderr);
    exit((int)code);
}

/* ---- Arithmetic faults -------------------------------------------------
 *
 *     declare void @yashy_panic_overflow(i8*, i64, i64, i8*, i64, i64)
 *     declare void @yashy_panic_division(i8*, i64, i64, i8*, i64, i64)
 *
 * The two ways an integer operation stops a program. Integer arithmetic is
 * checked (spec 6.1): `a + b` that overflows, `a / 0`, `a % 0`, and negating the
 * smallest `i64` are faults rather than a wrapped result, a hardware trap, or
 * undefined behaviour. Generated code emits the comparison and the branch and
 * calls one of these from the block that is never taken on the happy path, so
 * what arrives here is the *operation* that failed: its symbol, its two
 * operands, and the position the checker resolved for it.
 *
 * The operands are passed rather than described, because the numbers are what
 * make the message worth printing:
 *
 *     main.ot:7:13: panic: integer overflow: 9223372036854775807 + 1
 *     main.ot:9:9: panic: division by zero: 5 / 0
 *
 * `yashy_panic_division` decides which of its two cases it has from the operands
 * instead of being told: a zero divisor is division by zero, and the only other
 * way a division fails is `INT64_MIN / -1`, whose answer is one past `INT64_MAX`.
 * Generated code covers both with one branch, and one branch is one instruction
 * closer to not being there at all -- so the cheaper split is the comparison
 * here, on the cold path, rather than the second test on the hot one.
 *
 * Neither unwinds: a fault resumes at the innermost `guard` on this thread
 * when there is one, and otherwise ends the process exactly as `yashy_panic`
 * does (both for the same reasons: `stdout` flushed first, `exit` rather than
 * `abort`). The same statement about the panicking function's own `defer`
 * bodies applies to all three: they run before the runtime call, and a
 * caller's do not -- a guard's `longjmp` skips the abandoned frame's
 * `defer` blocks, which is what the fault-boundary section documents. */

static void yashy_fault(
    const char *what,
    const yashy_str *op,
    long long lhs,
    long long rhs,
    const yashy_str *file,
    long long line,
    long long column
) {
    fflush(stdout);
    fprintf(
        stderr,
        "%s:%lld:%lld: panic: %s: %lld %s %lld\n",
        file != NULL ? yashy_str_data(file) : "<unknown>",
        line,
        column,
        what,
        lhs,
        yashy_str_data(op),
        rhs
    );
    yashy_debug_dump_if_enabled();
    fflush(stderr);
    yashy_fault_stop();
}

void yashy_panic_overflow(
    const yashy_str *op,
    long long lhs,
    long long rhs,
    const yashy_str *file,
    long long line,
    long long column
) {
    yashy_fault("integer overflow", op, lhs, rhs, file, line, column);
}

void yashy_panic_division(
    const yashy_str *op,
    long long lhs,
    long long rhs,
    const yashy_str *file,
    long long line,
    long long column
) {
    /* A negative divisor of -1 with the smallest `i64` is the overflow case; a
     * zero divisor is the other. `srem` is undefined for both, so both arrive
     * here. */
    yashy_fault(
        rhs == 0 ? "division by zero" : "integer overflow",
        op,
        lhs,
        rhs,
        file,
        line,
        column
    );
}

/* A shift count outside `0..bits` is undefined behaviour in LLVM, so generated
 * code tests it and calls this from the block that is never taken on the happy
 * path. The message names the count, the shifted type and the valid range:
 *
 *     main.ot:4:13: panic: shift amount 64 is out of range for int (0..63)
 *
 * `bits` is the type's width; the range is printed as `0..bits-1`, which is what
 * a reader writes. A negative count is out of range too, and the unsigned
 * comparison in generated code reports it here rather than wrapping. */
void yashy_panic_shift(
    const yashy_str *type_name,
    long long count,
    long long bits,
    const yashy_str *file,
    long long line,
    long long column
) {
    fflush(stdout);
    fprintf(
        stderr,
        "%s:%lld:%lld: panic: shift amount %lld is out of range for %s (0..%lld)\n",
        file != NULL ? yashy_str_data(file) : "<unknown>",
        line,
        column,
        count,
        yashy_str_data(type_name),
        bits - 1
    );
    yashy_debug_dump_if_enabled();
    fflush(stderr);
    yashy_fault_stop();
}

/* ---- Threads, mutexes and channels ------------------------------------
 *
 * Three OS abstractions behind one ABI, so generated code and the C tests see
 * the same surface on POSIX and Windows:
 *
 * - a thread is a `pthread_t`, or a handle from `_beginthreadex`;
 * - a mutex is a `pthread_mutex_t`, or an `SRWLOCK`;
 * - a channel is one lock and two condition variables, whichever pair the
 *   platform provides.
 *
 * Neither lock is recursive, which is the semantics `Mutex` promises: a thread
 * that locks twice blocks itself, and no amount of runtime cleverness can tell
 * that apart from a legitimate second thread.
 *
 * These objects are plumbing, not language values, so they use `malloc`/`free`
 * directly and are not counted in the leak report. That report answers "did
 * every `alloc` and every string come back?"; a channel a program forgets to
 * free is a forgotten handle like a `Mutex`, not a string leak.
 */

#if defined(_WIN32)
typedef SRWLOCK yashy_os_lock;
typedef CONDITION_VARIABLE yashy_os_cond;

static int yashy_os_lock_init(yashy_os_lock *lock) {
    InitializeSRWLock(lock);
    return 1;
}

static void yashy_os_lock_destroy(yashy_os_lock *lock) {
    (void)lock; /* SRW locks have no destructor. */
}

static void yashy_os_lock_acquire(yashy_os_lock *lock) {
    AcquireSRWLockExclusive(lock);
}

static void yashy_os_lock_release(yashy_os_lock *lock) {
    ReleaseSRWLockExclusive(lock);
}

static int yashy_os_cond_init(yashy_os_cond *cond) {
    InitializeConditionVariable(cond);
    return 1;
}

static void yashy_os_cond_destroy(yashy_os_cond *cond) {
    (void)cond;
}

static void yashy_os_cond_wait(yashy_os_cond *cond, yashy_os_lock *lock) {
    /* INFINITE and no flags: the wait result only says whether the lock was
     * reacquired, and a close is signalled through `closed`, not through it. */
    (void)SleepConditionVariableSRW(cond, lock, INFINITE, 0);
}

static void yashy_os_cond_signal(yashy_os_cond *cond) {
    WakeConditionVariable(cond);
}

static void yashy_os_cond_broadcast(yashy_os_cond *cond) {
    WakeAllConditionVariable(cond);
}
#else
typedef pthread_mutex_t yashy_os_lock;
typedef pthread_cond_t yashy_os_cond;

static int yashy_os_lock_init(yashy_os_lock *lock) {
    return pthread_mutex_init(lock, NULL) == 0;
}

static void yashy_os_lock_destroy(yashy_os_lock *lock) {
    (void)pthread_mutex_destroy(lock);
}

static void yashy_os_lock_acquire(yashy_os_lock *lock) {
    (void)pthread_mutex_lock(lock);
}

static void yashy_os_lock_release(yashy_os_lock *lock) {
    (void)pthread_mutex_unlock(lock);
}

static int yashy_os_cond_init(yashy_os_cond *cond) {
    return pthread_cond_init(cond, NULL) == 0;
}

static void yashy_os_cond_destroy(yashy_os_cond *cond) {
    (void)pthread_cond_destroy(cond);
}

static void yashy_os_cond_wait(yashy_os_cond *cond, yashy_os_lock *lock) {
    (void)pthread_cond_wait(cond, lock);
}

static void yashy_os_cond_signal(yashy_os_cond *cond) {
    (void)pthread_cond_signal(cond);
}

static void yashy_os_cond_broadcast(yashy_os_cond *cond) {
    (void)pthread_cond_broadcast(cond);
}
#endif

/* ---- Mutexes ---------------------------------------------------------- */

/* Creation ids for the lock/channel trace events (kinds 10-13). One
 * counter for both object kinds: the kind field already separates the
 * namespaces, and a single sequence keeps every id unique. Ids are
 * assigned at creation, which in deterministic mode happens in the
 * same order on every run, so a trace compares over ids instead of
 * raw addresses. */
static long long yashy_sync_trace_next_id = 0;
static long long yashy_sync_trace_id(void) {
    return yashy_atomic_add(&yashy_sync_trace_next_id, 1) + 1;
}

struct yashy_mutex {
    yashy_os_lock lock;
    long long id;
    /* Deterministic-scheduler handle of the current holder, -1 when
     * free, -2 when the holder is not a scheduler task. Maintained
     * only so a state dump can name the holder; the OS lock above is
     * the actual exclusion. */
    long long holder;
    struct yashy_mutex *next_all; /* live-mutex registry, for dumps */
};

static yashy_mutex *yashy_mutexes_live = NULL;

static void yashy_mutex_dump_all(FILE *out) {
    for (yashy_mutex *m = yashy_mutexes_live; m != NULL; m = m->next_all) {
        fprintf(out, "mutex %lld holder %lld\n", m->id, m->holder);
    }
}

/* Lock-state bridge for scheduler checkpoints (see yashy_sched.h): the
 * scheduler knows the tasks but not the mutex registry, and the mutex
 * wrapper knows the lock but not the checkpoint. Registry order is
 * creation order, which deterministic mode reproduces exactly. */

static yashy_mutex *yashy_mutex_by_id(long long id) {
    for (yashy_mutex *m = yashy_mutexes_live; m != NULL; m = m->next_all) {
        if (m->id == id) {
            return m;
        }
    }
    return NULL;
}

long long yashy_sched_mutex_snapshot_count(void) {
    long long n = 0;
    for (yashy_mutex *m = yashy_mutexes_live; m != NULL; m = m->next_all) {
        n++;
    }
    return n;
}

long long yashy_sched_mutex_snapshot_save(long long *ids, long long *holders,
                                          long long max) {
    long long at = 0;
    for (yashy_mutex *m = yashy_mutexes_live;
         m != NULL && at < max; m = m->next_all, at++) {
        ids[at] = m->id;
        holders[at] = m->holder;
    }
    return at;
}

int yashy_sched_mutex_snapshot_relink(const long long *ids, long long count) {
    /* Validate first: every captured mutex must still be catalogued. */
    for (long long i = 0; i < count; i++) {
        if (yashy_mutex_by_id(ids[i]) == NULL) {
            return 0;
        }
    }
    /* Saved order is newest first, so walk it backwards to build the
     * list oldest-first. Used before a heap restore, which releases the
     * mutexes created after the capture: the registry must no longer
     * point at them. */
    yashy_mutex *head = NULL;
    for (long long i = count; i-- > 0;) {
        yashy_mutex *m = yashy_mutex_by_id(ids[i]);
        m->next_all = head;
        head = m;
    }
    yashy_mutexes_live = head;
    return 1;
}

int yashy_sched_mutex_snapshot_restore(const long long *ids,
                                       const long long *holders,
                                       long long count) {
    /* Validate first: the restore must not half-apply. The contract
     * forbids freeing a live mutex between capture and restore. */
    for (long long i = 0; i < count; i++) {
        if (yashy_mutex_by_id(ids[i]) == NULL) {
            return 0;
        }
    }
    for (long long i = 0; i < count; i++) {
        yashy_mutex *m = yashy_mutex_by_id(ids[i]);
        int want_held = holders[i] != -1;
        int is_held = m->holder != -1;
        /* The OS lock is single-threaded in deterministic mode: bring
         * it back to the captured held/free state, then name the
         * holder from the capture. */
        if (want_held && !is_held) {
            yashy_os_lock_acquire(&m->lock);
        } else if (!want_held && is_held) {
            yashy_os_lock_release(&m->lock);
        }
        m->holder = holders[i];
    }
    return 1;
}

yashy_mutex *yashy_mutex_new(void) {
    yashy_mutex *mutex = (yashy_mutex *)yashy_os_malloc(sizeof *mutex);
    if (mutex == NULL) {
        return NULL;
    }
    if (!yashy_os_lock_init(&mutex->lock)) {
        yashy_os_free(mutex);
        return NULL;
    }
    mutex->id = yashy_sync_trace_id();
    mutex->holder = -1;
    mutex->next_all = yashy_mutexes_live;
    yashy_mutexes_live = mutex;
    /* The OS lock cannot be byte-snapshotted soundly; its holder id
     * rides with the scheduler checkpoint instead. */
    yashy_heap_checkpoint_opaque(mutex);
    return mutex;
}

void yashy_mutex_lock(yashy_mutex *mutex) {
    if (mutex != NULL) {
        yashy_os_lock_acquire(&mutex->lock);
        mutex->holder = yashy_sched_current_handle();
        yashy_trace_record(YASHY_TRACE_LOCK_ACQUIRE, 0, YASHY_TRACE_CALLER(),
                           (unsigned long long)mutex->id);
    }
}

void yashy_mutex_unlock(yashy_mutex *mutex) {
    if (mutex != NULL) {
        mutex->holder = -1;
        yashy_os_lock_release(&mutex->lock);
        yashy_trace_record(YASHY_TRACE_LOCK_RELEASE, 0, YASHY_TRACE_CALLER(),
                           (unsigned long long)mutex->id);
    }
}

void yashy_mutex_free(yashy_mutex *mutex) {
    if (mutex == NULL) {
        return;
    }
    yashy_mutex **link = &yashy_mutexes_live;
    while (*link != NULL && *link != mutex) {
        link = &(*link)->next_all;
    }
    if (*link == mutex) {
        *link = mutex->next_all;
    }
    /* While a checkpoint may be alive, the storage is retained by the
     * catalogue and a restore can resurrect this mutex, so its OS lock
     * is left initialised. */
    if (!yashy_heap_checkpoint_enabled()) {
        yashy_os_lock_destroy(&mutex->lock);
    }
    yashy_os_free(mutex);
}

long long yashy_mutex_holder_id(yashy_mutex *mutex) {
    return mutex != NULL ? mutex->holder : -2;
}

/* ---- Threads ----------------------------------------------------------
 *
 * The handle is an index into a table of records, not a `pthread_t` squeezed
 * into an `i32`: `pthread_t` is a pointer on macOS, so truncating one would be
 * wrong by construction. The table is a growable array of pointers, which keeps
 * a record at a stable address when the array itself moves, and lets the
 * trampoline hold its record for the whole life of the thread.
 *
 * A slot is NULL when free. A join clears the slot only after the thread has
 * finished and the record is gone, so a program that spawns in a loop reuses
 * indices instead of growing the table without bound.
 */

typedef struct yashy_thread_record {
    yashy_thread_entry body;
    void *arg;   /* the owned copy handed to `body` */
    int joining; /* a join has claimed this record */
#if defined(_WIN32)
    HANDLE native;
#else
    pthread_t native;
#endif
} yashy_thread_record;

static yashy_thread_record **yashy_thread_slots = NULL;
static long long yashy_thread_slot_count = 0;

/* Static, because a spawn may be a program's first runtime call and a lazily
 * initialised lock would need one itself. The table is never destroyed, so the
 * static lock never needs a matching destroy. */
static yashy_os_lock yashy_thread_slots_lock =
#if defined(_WIN32)
    SRWLOCK_INIT;
#else
    PTHREAD_MUTEX_INITIALIZER;
#endif

#if defined(_WIN32)
static unsigned __stdcall yashy_thread_trampoline(void *raw) {
#else
static void *yashy_thread_trampoline(void *raw) {
#endif
    yashy_thread_record *record = (yashy_thread_record *)raw;
    record->body(record->arg);
#if defined(_WIN32)
    return 0;
#else
    return NULL;
#endif
}

int yashy_thread_spawn(yashy_thread_entry entry, const void *arg, long long arg_size) {
    if (entry == NULL) {
        return 0;
    }
    if (yashy_sched_active()) {
        return yashy_sched_spawn(entry, arg, arg_size);
    }

    /* The caller's frame may be gone before the thread is scheduled, so the
     * argument is copied now. A null argument or a zero size means "no
     * argument" and the entry receives NULL. */
    void *copy = NULL;
    if (arg != NULL && arg_size > 0) {
        copy = yashy_os_malloc((size_t)arg_size);
        if (copy == NULL) {
            return 0;
        }
        memcpy(copy, arg, (size_t)arg_size);
    }

    yashy_thread_record *record = (yashy_thread_record *)yashy_os_malloc(sizeof *record);
    if (record == NULL) {
        yashy_os_free(copy);
        return 0;
    }
    record->body = entry;
    record->arg = copy;
    record->joining = 0;

    yashy_os_lock_acquire(&yashy_thread_slots_lock);
    long long index = -1;
    for (long long i = 0; i < yashy_thread_slot_count; i++) {
        if (yashy_thread_slots[i] == NULL) {
            index = i;
            break;
        }
    }
    if (index < 0) {
        long long grown_to = yashy_thread_slot_count == 0 ? 8 : yashy_thread_slot_count * 2;
        yashy_thread_record **grown = (yashy_thread_record **)yashy_os_realloc(
            yashy_thread_slots,
            (size_t)grown_to * sizeof *grown
        );
        if (grown == NULL) {
            yashy_os_lock_release(&yashy_thread_slots_lock);
            yashy_os_free(record);
            yashy_os_free(copy);
            return 0;
        }
        for (long long i = yashy_thread_slot_count; i < grown_to; i++) {
            grown[i] = NULL;
        }
        yashy_thread_slots = grown;
        index = yashy_thread_slot_count;
        yashy_thread_slot_count = grown_to;
    }
    /* The record is visible before the thread exists, because the handle is not
     * returned until after creation and a join cannot name it before then. */
    yashy_thread_slots[index] = record;
    yashy_os_lock_release(&yashy_thread_slots_lock);

#if defined(_WIN32)
    unsigned thread_id = 0;
    uintptr_t native =
        _beginthreadex(NULL, 0, yashy_thread_trampoline, record, 0, &thread_id);
    int created = native != 0;
    if (created) {
        record->native = (HANDLE)native;
    }
#else
    int created = pthread_create(&record->native, NULL, yashy_thread_trampoline, record) == 0;
#endif

    if (!created) {
        yashy_os_lock_acquire(&yashy_thread_slots_lock);
        yashy_thread_slots[index] = NULL;
        yashy_os_lock_release(&yashy_thread_slots_lock);
        yashy_os_free(record);
        yashy_os_free(copy);
        return 0;
    }
    return (int)(index + 1);
}

int yashy_thread_join(int handle) {
    if (handle <= 0) {
        return 1;
    }
    if (yashy_sched_active()) {
        return yashy_sched_join(handle);
    }
    long long index = (long long)handle - 1;

    yashy_os_lock_acquire(&yashy_thread_slots_lock);
    if (index >= yashy_thread_slot_count || yashy_thread_slots[index] == NULL) {
        yashy_os_lock_release(&yashy_thread_slots_lock);
        return 1;
    }
    yashy_thread_record *record = yashy_thread_slots[index];
    if (record->joining) {
        yashy_os_lock_release(&yashy_thread_slots_lock);
        return 1;
    }
    record->joining = 1;
    yashy_os_lock_release(&yashy_thread_slots_lock);

    /* The body has returned before these can release its argument. */
#if defined(_WIN32)
    (void)WaitForSingleObject(record->native, INFINITE);
    (void)CloseHandle(record->native);
#else
    (void)pthread_join(record->native, NULL);
#endif
    yashy_os_free(record->arg);

    yashy_os_lock_acquire(&yashy_thread_slots_lock);
    yashy_thread_slots[index] = NULL;
    yashy_os_lock_release(&yashy_thread_slots_lock);
    yashy_os_free(record);
    return 0;
}

/* ---- Channels ---------------------------------------------------------
 *
 * A ring of `capacity` slots, each `slot_size` bytes. The size is not known to
 * `chan_new` -- the ABI passes it with every send and receive, because the
 * element type is a compile-time fact at the call site -- so the first send or
 * receive fixes it and allocates the ring. Every later call must agree; a
 * mismatch answers 0 rather than writing past a slot, and can only mean the
 * checker and the runtime disagree about the element type.
 *
 * A closed channel keeps its queued values: receivers drain first and see 0
 * afterwards. Senders see 0 immediately, including one that was blocked on a
 * full channel when the close arrived, which is the case the close exists to
 * unblock.
 */

struct yashy_chan {
    sched_chan *sched; /* non-NULL in deterministic mode; then the OS fields
                        * below are unused */
    yashy_os_lock lock;
    yashy_os_cond not_empty;
    yashy_os_cond not_full;
    long long capacity;
    long long slot_size; /* 0 until the first send or receive fixes it */
    unsigned char *slots;
    long long head;
    long long count;
    int closed;
    long long id;
};

yashy_chan *yashy_chan_new(long long capacity) {
    if (capacity < 1) {
        capacity = 1;
    }
    yashy_chan *chan = (yashy_chan *)yashy_os_malloc(sizeof *chan);
    if (chan == NULL) {
        return NULL;
    }
    chan->id = yashy_sync_trace_id();
    if (yashy_sched_active()) {
        chan->sched = yashy_sched_chan_new(capacity);
        if (chan->sched == NULL) {
            yashy_os_free(chan);
            return NULL;
        }
        yashy_sched_chan_set_id(chan->sched, chan->id);
        chan->capacity = capacity;
        chan->slot_size = 0;
        chan->slots = NULL;
        chan->head = 0;
        chan->count = 0;
        chan->closed = 0;
        return chan;
    }
    chan->sched = NULL;
    if (!yashy_os_lock_init(&chan->lock)) {
        yashy_os_free(chan);
        return NULL;
    }
    if (!yashy_os_cond_init(&chan->not_empty)) {
        yashy_os_lock_destroy(&chan->lock);
        yashy_os_free(chan);
        return NULL;
    }
    if (!yashy_os_cond_init(&chan->not_full)) {
        yashy_os_cond_destroy(&chan->not_empty);
        yashy_os_lock_destroy(&chan->lock);
        yashy_os_free(chan);
        return NULL;
    }
    chan->capacity = capacity;
    chan->slot_size = 0;
    chan->slots = NULL;
    chan->head = 0;
    chan->count = 0;
    chan->closed = 0;
    return chan;
}

/* Allocates the ring on first use and checks the size on every call. Called
 * with the channel locked. */
static int yashy_chan_reserve(yashy_chan *chan, long long size) {
    if (chan->slot_size == 0) {
        if ((unsigned long long)chan->capacity > SIZE_MAX / (unsigned long long)size) {
            return 0;
        }
        size_t bytes = (size_t)chan->capacity * (size_t)size;
        unsigned char *slots = (unsigned char *)yashy_os_malloc(bytes);
        if (slots == NULL) {
            return 0;
        }
        chan->slots = slots;
        chan->slot_size = size;
        return 1;
    }
    return chan->slot_size == size;
}

char yashy_chan_send(yashy_chan *chan, const void *item, long long size) {
    if (chan == NULL || item == NULL || size <= 0) {
        return 0;
    }
    char sent;
    if (chan->sched != NULL) {
        sent = yashy_sched_chan_send(chan->sched, item, size);
    } else {
        sent = 0;
        yashy_os_lock_acquire(&chan->lock);
        while (chan->count == chan->capacity && !chan->closed) {
            yashy_os_cond_wait(&chan->not_full, &chan->lock);
        }
        if (!chan->closed && yashy_chan_reserve(chan, size)) {
            long long tail = (chan->head + chan->count) % chan->capacity;
            memcpy(chan->slots + tail * chan->slot_size, item, (size_t)chan->slot_size);
            chan->count++;
            yashy_os_cond_signal(&chan->not_empty);
            sent = 1;
        }
        yashy_os_lock_release(&chan->lock);
    }
    yashy_trace_record(YASHY_TRACE_CHAN_SEND, sent ? size : 0, YASHY_TRACE_CALLER(),
                       (unsigned long long)chan->id);
    return sent;
}

char yashy_chan_recv(yashy_chan *chan, void *out_item, long long size) {
    if (chan == NULL || out_item == NULL || size <= 0) {
        return 0;
    }
    char received;
    if (chan->sched != NULL) {
        received = yashy_sched_chan_recv(chan->sched, out_item, size);
    } else {
        received = 0;
        yashy_os_lock_acquire(&chan->lock);
        while (chan->count == 0 && !chan->closed) {
            yashy_os_cond_wait(&chan->not_empty, &chan->lock);
        }
        /* Closed and drained: count is 0 and reserved stays false, so a
         * receive reports "no value". Queued values are never discarded
         * by a close, so this is the only such state. */
        if (chan->count > 0 && yashy_chan_reserve(chan, size)) {
            memcpy(out_item, chan->slots + chan->head * chan->slot_size,
                   (size_t)chan->slot_size);
            chan->head = (chan->head + 1) % chan->capacity;
            chan->count--;
            yashy_os_cond_signal(&chan->not_full);
            received = 1;
        }
        yashy_os_lock_release(&chan->lock);
    }
    yashy_trace_record(YASHY_TRACE_CHAN_RECV, received ? size : 0, YASHY_TRACE_CALLER(),
                       (unsigned long long)chan->id);
    return received;
}

/* The non-blocking form: reports 0 immediately when the ring is empty instead
 * of waiting for a sender. A closed-and-drained channel answers 0 too, so a
 * caller that cares distinguishes the two by its own protocol (for example, a
 * close followed by a drained receive), not by this flag. */
char yashy_chan_try_recv(yashy_chan *chan, void *out_item, long long size) {
    if (chan == NULL || out_item == NULL || size <= 0) {
        return 0;
    }
    char received;
    if (chan->sched != NULL) {
        received = yashy_sched_chan_try_recv(chan->sched, out_item, size);
    } else {
        received = 0;
        yashy_os_lock_acquire(&chan->lock);
        if (chan->count > 0 && yashy_chan_reserve(chan, size)) {
            memcpy(out_item, chan->slots + chan->head * chan->slot_size,
                   (size_t)chan->slot_size);
            chan->head = (chan->head + 1) % chan->capacity;
            chan->count--;
            yashy_os_cond_signal(&chan->not_full);
            received = 1;
        }
        yashy_os_lock_release(&chan->lock);
    }
    /* Only a transfer is an event: an empty poll changes no state and
     * would flood the bounded table in a polling loop. */
    if (received) {
        yashy_trace_record(YASHY_TRACE_CHAN_RECV, size, YASHY_TRACE_CALLER(),
                           (unsigned long long)chan->id);
    }
    return received;
}

void yashy_chan_close(yashy_chan *chan) {
    if (chan == NULL) {
        return;
    }
    if (chan->sched != NULL) {
        yashy_sched_chan_close(chan->sched);
        return;
    }
    yashy_os_lock_acquire(&chan->lock);
    chan->closed = 1;
    yashy_os_cond_broadcast(&chan->not_empty);
    yashy_os_cond_broadcast(&chan->not_full);
    yashy_os_lock_release(&chan->lock);
}

void yashy_chan_free(yashy_chan *chan) {
    if (chan == NULL) {
        return;
    }
    if (chan->sched != NULL) {
        yashy_sched_chan_free(chan->sched);
        yashy_os_free(chan);
        return;
    }
    yashy_os_cond_destroy(&chan->not_full);
    yashy_os_cond_destroy(&chan->not_empty);
    yashy_os_lock_destroy(&chan->lock);
    yashy_os_free(chan->slots);
    yashy_os_free(chan);
}

/* ---- Time zones (zone) ----------------------------------------------- */

#include "src/zone_data.h"

/* A pinned transition table, one binary search. `times[i]` is the instant a
 * segment begins and `offsets[i]` its UTC offset; `times[0]` is INT64_MIN, so
 * every instant has an answer. The table is generated offline from tzdata and
 * frozen, so a lookup is the same on every OS. An unknown name answers 0
 * rather than silently reading as UTC; the stdlib turns that into `None`. */
int yashy_zone_offset(const yashy_str *name, int64_t at_unix,
                      int64_t *offset_out) {
    if (name == NULL || offset_out == NULL) return 0;
    size_t zones = sizeof yashy_zone_tables / sizeof yashy_zone_tables[0];
    for (size_t z = 0; z < zones; z++) {
        size_t len = strlen(yashy_zone_tables[z].name);
        if ((size_t)yashy_str_len_of(name) != len) continue;
        if (memcmp(yashy_str_data(name), yashy_zone_tables[z].name, len) != 0) continue;
        size_t lo = 0;
        size_t hi = yashy_zone_tables[z].count;
        while (lo + 1 < hi) {
            size_t mid = lo + (hi - lo) / 2;
            if (yashy_zone_tables[z].times[mid] <= at_unix) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        *offset_out = yashy_zone_tables[z].offsets[lo];
        return 1;
    }
    return 0;
}

/* ---- Unicode case folding and display width -------------------------- */

#include "src/unicode_data.h"

/* Defined with the normalization tables below; a combining mark occupies no
 * cell, so the width lookup consults it here. */
static int ucd_ccc(unsigned cp);

/* Binary search the sorted full case-fold table. Returns the number of
 * code points written to `out` (0 when `cp` has no fold), at most 3. */
int yashy_ucd_case_fold(unsigned cp, unsigned *out) {
    int lo = 0;
    int hi = UCD_CASE_FOLD_count - 1;
    while (lo <= hi) {
        int mid = lo + (hi - lo) / 2;
        unsigned from = UCD_CASE_FOLD[mid].from;
        if (from == cp) {
            unsigned n = UCD_CASE_FOLD[mid].count;
            for (unsigned i = 0; i < n; i++) out[i] = UCD_CASE_FOLD[mid].to[i];
            return (int)n;
        }
        if (from < cp) lo = mid + 1;
        else hi = mid - 1;
    }
    return 0;
}

/* The display width of a code point in cells: 2 for East Asian Wide/Full,
 * 0 for controls and combining marks, 1 otherwise. */
int yashy_ucd_width(unsigned cp) {
    if (cp < 0x20 || (cp >= 0x7F && cp < 0xA0)) return 0;
    if (ucd_ccc(cp) != 0) return 0;
    int lo = 0;
    int hi = UCD_EAW_WIDE_count - 1;
    while (lo <= hi) {
        int mid = lo + (hi - lo) / 2;
        unsigned range_lo = UCD_EAW_WIDE[mid].lo;
        unsigned range_hi = UCD_EAW_WIDE[mid].hi;
        if (cp < range_lo) hi = mid - 1;
        else if (cp > range_hi) lo = mid + 1;
        else return 2;
    }
    return 1;
}

/* ---- Grapheme clusters (UAX #29, extended) ---------------------------- */

#include "src/grapheme_data.h"

enum gcb_class {
    CLS_OTHER = 0,
    CLS_PREPEND,
    CLS_CONTROL,
    CLS_CR,
    CLS_LF,
    CLS_EXTEND,
    CLS_ZWJ,
    CLS_RI,
    CLS_SPACING,
    CLS_L,
    CLS_V,
    CLS_T,
    CLS_LV,
    CLS_LVT,
    CLS_EXT_PICT,
};

static int gcb_in_ranges(const struct gcb_range *ranges, int count, unsigned cp) {
    int lo = 0, hi = count - 1;
    while (lo <= hi) {
        int mid = (lo + hi) / 2;
        if (cp < ranges[mid].lo)
            hi = mid - 1;
        else if (cp > ranges[mid].hi)
            lo = mid + 1;
        else
            return 1;
    }
    return 0;
}

static enum gcb_class gcb_classify(unsigned cp) {
    if (gcb_in_ranges(GCB_CR, GCB_CR_count, cp)) return CLS_CR;
    if (gcb_in_ranges(GCB_LF, GCB_LF_count, cp)) return CLS_LF;
    if (gcb_in_ranges(GCB_PREPEND, GCB_PREPEND_count, cp)) return CLS_PREPEND;
    if (gcb_in_ranges(GCB_CONTROL, GCB_CONTROL_count, cp)) return CLS_CONTROL;
    if (gcb_in_ranges(GCB_EXTEND, GCB_EXTEND_count, cp)) return CLS_EXTEND;
    if (gcb_in_ranges(GCB_ZWJ, GCB_ZWJ_count, cp)) return CLS_ZWJ;
    if (gcb_in_ranges(GCB_RI, GCB_RI_count, cp)) return CLS_RI;
    if (gcb_in_ranges(GCB_SPACING, GCB_SPACING_count, cp)) return CLS_SPACING;
    if (gcb_in_ranges(GCB_L, GCB_L_count, cp)) return CLS_L;
    if (gcb_in_ranges(GCB_V, GCB_V_count, cp)) return CLS_V;
    if (gcb_in_ranges(GCB_T, GCB_T_count, cp)) return CLS_T;
    if (gcb_in_ranges(GCB_LV, GCB_LV_count, cp)) return CLS_LV;
    if (gcb_in_ranges(GCB_LVT, GCB_LVT_count, cp)) return CLS_LVT;
    if (gcb_in_ranges(GCB_EXT_PICT, GCB_EXT_PICT_count, cp)) return CLS_EXT_PICT;
    return CLS_OTHER;
}

/* Decodes one code point at `bytes[pos..len)`. Invalid sequences yield the
 * lead byte alone, so the caller always makes progress. */
static int gcb_decode(const unsigned char *bytes, size_t len, size_t pos, unsigned *cp) {
    unsigned char b0 = bytes[pos];
    if (b0 < 0x80) {
        *cp = b0;
        return 1;
    }
    int width;
    unsigned value;
    if ((b0 & 0xE0u) == 0xC0u) { width = 2; value = b0 & 0x1Fu; }
    else if ((b0 & 0xF0u) == 0xE0u) { width = 3; value = b0 & 0x0Fu; }
    else if ((b0 & 0xF8u) == 0xF0u) { width = 4; value = b0 & 0x07u; }
    else {
        *cp = b0;
        return 1;
    }
    if (pos + (size_t)width > len) {
        *cp = b0;
        return 1;
    }
    for (int i = 1; i < width; i++) {
        unsigned char b = bytes[pos + (size_t)i];
        if ((b & 0xC0u) != 0x80u) {
            *cp = b0;
            return 1;
        }
        value = (value << 6) | (b & 0x3Fu);
    }
    if ((width == 2 && value < 0x80u) ||
        (width == 3 && value < 0x800u) ||
        (width == 4 && (value < 0x10000u || value > 0x10FFFFu)) ||
        (value >= 0xD800u && value <= 0xDFFFu)) {
        *cp = b0;
        return 1;
    }
    *cp = value;
    return width;
}

/* ---- Unicode normalization (UAX #15) ---------------------------------- */

/* The canonical combining class of `cp`, or 0 when it is a starter. */
static int ucd_ccc(unsigned cp) {
    int lo = 0;
    int hi = UCD_CCC_count - 1;
    while (lo <= hi) {
        int mid = lo + (hi - lo) / 2;
        unsigned at = UCD_CCC[mid].cp;
        if (at == cp) return UCD_CCC[mid].ccc;
        if (at < cp) lo = mid + 1;
        else hi = mid - 1;
    }
    return 0;
}

static const struct ucd_decomp *ucd_decomp_find(const struct ucd_decomp *table, int count,
                                                unsigned cp) {
    int lo = 0;
    int hi = count - 1;
    while (lo <= hi) {
        int mid = lo + (hi - lo) / 2;
        unsigned at = table[mid].cp;
        if (at == cp) return &table[mid];
        if (at < cp) lo = mid + 1;
        else hi = mid - 1;
    }
    return NULL;
}

/* A growable array of code points. */
struct ucd_buf {
    unsigned *items;
    size_t len;
    size_t cap;
};

static int ucd_buf_push(struct ucd_buf *b, unsigned cp) {
    if (b->len == b->cap) {
        size_t cap = b->cap == 0 ? 16 : b->cap * 2;
        unsigned *items = (unsigned *)yashy_os_realloc(b->items, cap * sizeof(unsigned));
        if (items == NULL) return 0;
        b->items = items;
        b->cap = cap;
    }
    b->items[b->len++] = cp;
    return 1;
}

/* Decodes one UTF-8 sequence. An invalid byte becomes U+DC00+b, which
 * `ucd_encode` writes back as that byte, so invalid input round-trips
 * unchanged instead of being dropped or re-encoded. */
static int ucd_decode(const unsigned char *bytes, size_t len, size_t *pos, unsigned *cp) {
    size_t p = *pos;
    unsigned char b0 = bytes[p];
    if (b0 < 0x80) {
        *cp = b0;
        *pos = p + 1;
        return 1;
    }
    int width;
    unsigned value;
    if ((b0 & 0xE0u) == 0xC0u) {
        width = 2;
        value = b0 & 0x1Fu;
    } else if ((b0 & 0xF0u) == 0xE0u) {
        width = 3;
        value = b0 & 0x0Fu;
    } else if ((b0 & 0xF8u) == 0xF0u) {
        width = 4;
        value = b0 & 0x07u;
    } else {
        *cp = 0xDC00u + b0;
        *pos = p + 1;
        return 1;
    }
    if (p + (size_t)width > len) {
        *cp = 0xDC00u + b0;
        *pos = p + 1;
        return 1;
    }
    for (int i = 1; i < width; i++) {
        unsigned char b = bytes[p + (size_t)i];
        if ((b & 0xC0u) != 0x80u) {
            *cp = 0xDC00u + b0;
            *pos = p + 1;
            return 1;
        }
        value = (value << 6) | (b & 0x3Fu);
    }
    if ((width == 2 && value < 0x80u) || (width == 3 && value < 0x800u) ||
        (width == 4 && (value < 0x10000u || value > 0x10FFFFu)) ||
        (value >= 0xD800u && value <= 0xDFFFu)) {
        *cp = 0xDC00u + b0;
        *pos = p + 1;
        return 1;
    }
    *cp = value;
    *pos = p + (size_t)width;
    return width;
}

static int ucd_encode(unsigned cp, char *out) {
    if (cp <= 0x7Fu) {
        out[0] = (char)cp;
        return 1;
    }
    if (cp >= 0xDC00u && cp <= 0xDCFFu) {
        out[0] = (char)(cp & 0xFFu);
        return 1;
    }
    if (cp <= 0x7FFu) {
        out[0] = (char)(0xC0u | (cp >> 6));
        out[1] = (char)(0x80u | (cp & 0x3Fu));
        return 2;
    }
    if (cp <= 0xFFFFu) {
        out[0] = (char)(0xE0u | (cp >> 12));
        out[1] = (char)(0x80u | ((cp >> 6) & 0x3Fu));
        out[2] = (char)(0x80u | (cp & 0x3Fu));
        return 3;
    }
    out[0] = (char)(0xF0u | (cp >> 18));
    out[1] = (char)(0x80u | ((cp >> 12) & 0x3Fu));
    out[2] = (char)(0x80u | ((cp >> 6) & 0x3Fu));
    out[3] = (char)(0x80u | (cp & 0x3Fu));
    return 4;
}

/* Appends the full decomposition of `cp` to `out`. Hangul syllables use the
 * algorithmic decomposition; everything else reads the generated table. */
static int ucd_decompose_into(struct ucd_buf *out, unsigned cp,
                              const struct ucd_decomp *table, int count,
                              const unsigned *pool) {
    if (cp >= 0xAC00u && cp <= 0xD7A3u) {
        unsigned s = cp - 0xAC00u;
        if (!ucd_buf_push(out, 0x1100u + s / 588u)) return 0;
        if (!ucd_buf_push(out, 0x1161u + (s % 588u) / 28u)) return 0;
        if (s % 28u != 0 && !ucd_buf_push(out, 0x11A7u + s % 28u)) return 0;
        return 1;
    }
    const struct ucd_decomp *entry = ucd_decomp_find(table, count, cp);
    if (entry == NULL) return ucd_buf_push(out, cp);
    for (int i = 0; i < entry->length; i++) {
        if (!ucd_buf_push(out, pool[entry->offset + i])) return 0;
    }
    return 1;
}

/* Canonical ordering: a stable sort by combining class within each run of
 * non-starters. A starter (class 0) is never moved. */
static void ucd_reorder(unsigned *items, size_t len) {
    for (size_t i = 1; i < len; i++) {
        int cc = ucd_ccc(items[i]);
        if (cc == 0) continue;
        size_t j = i;
        while (j > 0) {
            int prev = ucd_ccc(items[j - 1]);
            if (prev <= cc) break;
            unsigned tmp = items[j - 1];
            items[j - 1] = items[j];
            items[j] = tmp;
            j--;
        }
    }
}

static int ucd_compose_pair(unsigned starter, unsigned ch, unsigned *out) {
    if (starter >= 0x1100u && starter <= 0x1112u && ch >= 0x1161u && ch <= 0x1175u) {
        *out = 0xAC00u + ((starter - 0x1100u) * 21u + (ch - 0x1161u)) * 28u;
        return 1;
    }
    if (starter >= 0xAC00u && starter <= 0xD7A3u && (starter - 0xAC00u) % 28u == 0 &&
        ch >= 0x11A8u && ch <= 0x11C2u) {
        *out = starter + (ch - 0x11A7u);
        return 1;
    }
    int lo = 0;
    int hi = UCD_COMPOSE_count - 1;
    while (lo <= hi) {
        int mid = lo + (hi - lo) / 2;
        unsigned s = UCD_COMPOSE[mid].starter;
        unsigned c = UCD_COMPOSE[mid].combining;
        if (s == starter && c == ch) {
            *out = UCD_COMPOSE[mid].composite;
            return 1;
        }
        if (s < starter || (s == starter && c < ch)) lo = mid + 1;
        else hi = mid - 1;
    }
    return 0;
}

/* UAX #15 canonical composition, in place. The buffer must already be in
 * canonical order. */
static void ucd_compose_buffer(struct ucd_buf *b) {
    if (b->len == 0) return;
    size_t starter_pos = 0;
    unsigned starter = b->items[0];
    size_t comp_pos = 1;
    int last_class = ucd_ccc(starter);
    if (last_class != 0) last_class = 256;
    for (size_t i = 1; i < b->len; i++) {
        unsigned ch = b->items[i];
        int ch_class = ucd_ccc(ch);
        unsigned composite;
        if (ucd_compose_pair(starter, ch, &composite) &&
            (last_class < ch_class || last_class == 0)) {
            b->items[starter_pos] = composite;
            starter = composite;
        } else {
            if (ch_class == 0) {
                starter_pos = comp_pos;
                starter = ch;
            }
            last_class = ch_class;
            b->items[comp_pos] = ch;
            comp_pos++;
        }
    }
    b->len = comp_pos;
}

/* Writes a code-point buffer into `out` and releases the buffer. The encoded
 * length is measured first, so a short result is stored inline with no heap
 * allocation at all. */
static int ucd_buf_into(struct ucd_buf *b, yashy_str *out) {
    char scratch[4];
    size_t total = 0;
    for (size_t i = 0; i < b->len; i++) total += (size_t)ucd_encode(b->items[i], scratch);
    if (!yashy_str_init_into(out, NULL, total)) {
        yashy_os_free(b->items);
        return 0;
    }
    char *dest = yashy_str_data(out);
    size_t at = 0;
    for (size_t i = 0; i < b->len; i++) at += (size_t)ucd_encode(b->items[i], dest + at);
    dest[at] = '\0';
    yashy_os_free(b->items);
    return 1;
}

/* Builds an owned string from a code-point buffer, releasing the buffer. */
static yashy_str *ucd_buf_to_string(struct ucd_buf *b) {
    yashy_str *out = yashy_str_new(NULL, b->len * 4 + 1);
    if (out == NULL) {
        yashy_os_free(b->items);
        return NULL;
    }
    size_t at = 0;
    for (size_t i = 0; i < b->len; i++) at += (size_t)ucd_encode(b->items[i], yashy_str_data(out) + at);
    yashy_str_data(out)[at] = '\0';
    out->len = (long long)at;
    yashy_os_free(b->items);
    return out;
}

/* NFC/NFD/NFKC/NFKD. `compat` selects the compatibility decomposition,
 * `compose` runs canonical composition afterwards. */
static yashy_str *ucd_normalize(const yashy_str *s, int compat, int compose) {
    if (s == NULL) return yashy_str_new("", 0);
    const unsigned char *bytes = (const unsigned char *)yashy_str_data(s);
    size_t len = (size_t)yashy_str_len_of(s);
    struct ucd_buf buf = {0};
    size_t pos = 0;
    while (pos < len) {
        unsigned cp;
        (void)ucd_decode(bytes, len, &pos, &cp);
        int ok = compat ? ucd_decompose_into(&buf, cp, UCD_COMPAT_DECOMP,
                                             UCD_COMPAT_DECOMP_count, UCD_COMPAT_DECOMP_POOL)
                        : ucd_decompose_into(&buf, cp, UCD_CANON_DECOMP,
                                             UCD_CANON_DECOMP_count, UCD_CANON_DECOMP_POOL);
        if (!ok) {
            yashy_os_free(buf.items);
            return NULL;
        }
    }
    ucd_reorder(buf.items, buf.len);
    if (compose) ucd_compose_buffer(&buf);
    return ucd_buf_to_string(&buf);
}

/* NFC/NFD/NFKC/NFKD into the caller's slot. */
static void ucd_normalize_into(yashy_str *out, const yashy_str *s, int compat, int compose) {
    if (s == NULL) {
        yashy_str_init_into(out, "", 0);
        return;
    }
    const unsigned char *bytes = (const unsigned char *)yashy_str_data(s);
    size_t len = (size_t)yashy_str_len_of(s);
    struct ucd_buf buf = {0};
    size_t pos = 0;
    while (pos < len) {
        unsigned cp;
        (void)ucd_decode(bytes, len, &pos, &cp);
        int ok = compat ? ucd_decompose_into(&buf, cp, UCD_COMPAT_DECOMP,
                                             UCD_COMPAT_DECOMP_count, UCD_COMPAT_DECOMP_POOL)
                        : ucd_decompose_into(&buf, cp, UCD_CANON_DECOMP,
                                             UCD_CANON_DECOMP_count, UCD_CANON_DECOMP_POOL);
        if (!ok) {
            yashy_os_free(buf.items);
            yashy_str_empty_into(out);
            return;
        }
    }
    ucd_reorder(buf.items, buf.len);
    if (compose) ucd_compose_buffer(&buf);
    if (!ucd_buf_into(&buf, out)) yashy_str_empty_into(out);
}

yashy_str *yashy_str_nfc(const yashy_str *s) { return ucd_normalize(s, 0, 1); }
yashy_str *yashy_str_nfd(const yashy_str *s) { return ucd_normalize(s, 0, 0); }
yashy_str *yashy_str_nfkc(const yashy_str *s) { return ucd_normalize(s, 1, 1); }
yashy_str *yashy_str_nfkd(const yashy_str *s) { return ucd_normalize(s, 1, 0); }
void yashy_str_nfc_into(yashy_str *out, const yashy_str *s) { ucd_normalize_into(out, s, 0, 1); }
void yashy_str_nfd_into(yashy_str *out, const yashy_str *s) { ucd_normalize_into(out, s, 0, 0); }
void yashy_str_nfkc_into(yashy_str *out, const yashy_str *s) { ucd_normalize_into(out, s, 1, 1); }
void yashy_str_nfkd_into(yashy_str *out, const yashy_str *s) { ucd_normalize_into(out, s, 1, 0); }

/* Full case folding of every code point (so `ß` becomes `ss`), into the
 * caller's slot. */
void yashy_str_case_fold_into(yashy_str *out, const yashy_str *s) {
    if (s == NULL) {
        yashy_str_init_into(out, "", 0);
        return;
    }
    const unsigned char *bytes = (const unsigned char *)yashy_str_data(s);
    size_t len = (size_t)yashy_str_len_of(s);
    struct ucd_buf buf = {0};
    size_t pos = 0;
    while (pos < len) {
        unsigned cp;
        (void)ucd_decode(bytes, len, &pos, &cp);
        unsigned folded[3];
        int count = yashy_ucd_case_fold(cp, folded);
        if (count == 0) {
            if (!ucd_buf_push(&buf, cp)) {
                yashy_os_free(buf.items);
                yashy_str_empty_into(out);
                return;
            }
        } else {
            for (int i = 0; i < count; i++) {
                if (!ucd_buf_push(&buf, folded[i])) {
                    yashy_os_free(buf.items);
                    yashy_str_empty_into(out);
                    return;
                }
            }
        }
    }
    if (!ucd_buf_into(&buf, out)) yashy_str_empty_into(out);
}

/* Full case folding of every code point (so `ß` becomes `ss`). */
yashy_str *yashy_str_case_fold(const yashy_str *s) {
    if (s == NULL) return yashy_str_new("", 0);
    const unsigned char *bytes = (const unsigned char *)yashy_str_data(s);
    size_t len = (size_t)yashy_str_len_of(s);
    struct ucd_buf buf = {0};
    size_t pos = 0;
    while (pos < len) {
        unsigned cp;
        (void)ucd_decode(bytes, len, &pos, &cp);
        unsigned folded[3];
        int count = yashy_ucd_case_fold(cp, folded);
        if (count == 0) {
            if (!ucd_buf_push(&buf, cp)) {
                yashy_os_free(buf.items);
                return NULL;
            }
        } else {
            for (int i = 0; i < count; i++) {
                if (!ucd_buf_push(&buf, folded[i])) {
                    yashy_os_free(buf.items);
                    return NULL;
                }
            }
        }
    }
    return ucd_buf_to_string(&buf);
}

/* The display width of a string in terminal cells: the sum of every code
 * point's width. Combining marks and controls contribute 0. */
long long yashy_str_display_width(const yashy_str *s) {
    if (s == NULL) return 0;
    const unsigned char *bytes = (const unsigned char *)yashy_str_data(s);
    size_t len = (size_t)yashy_str_len_of(s);
    size_t pos = 0;
    long long width = 0;
    while (pos < len) {
        unsigned cp;
        (void)ucd_decode(bytes, len, &pos, &cp);
        if (cp >= 0xDC00u && cp <= 0xDCFFu) continue;
        width += yashy_ucd_width(cp);
    }
    return width;
}

/* ---- Format engine primitives ------------------------------------------ */

/* `snprintf` writes the locale's decimal separator. Formatting 1.5 once gives
 * it back without changing the process locale, so a number can always be
 * rewritten with the '.' the language promises. */
static char yashy_decimal_separator(void) {
    char probe[16];
    int written = snprintf(probe, sizeof(probe), "%g", 1.5);
    if (written < 2 || (size_t)written >= sizeof(probe)) return '.';
    return probe[1];
}

static void yashy_number_text_into(yashy_str *out, const char *text, size_t len) {
    char sep = yashy_decimal_separator();
    if (sep == '.') {
        yashy_str_init_into(out, text, len);
        return;
    }
    /* The separator is one byte, so the length does not change. A short result
     * is rewritten in a stack buffer before it reaches the caller's slot. */
    if (len <= YASHY_STR_INLINE_CAP) {
        char scratch[YASHY_STR_INLINE_CAP + 1];
        for (size_t i = 0; i < len; i++) scratch[i] = text[i] == sep ? '.' : text[i];
        yashy_str_init_into(out, scratch, len);
        return;
    }
    if (!yashy_str_init_into(out, NULL, len)) {
        yashy_str_empty_into(out);
        return;
    }
    char *dest = yashy_str_data(out);
    for (size_t i = 0; i < len; i++) dest[i] = text[i] == sep ? '.' : text[i];
    dest[len] = '\0';
}

static yashy_str *yashy_number_text(const char *text, size_t len) {
    char sep = yashy_decimal_separator();
    if (sep == '.') return yashy_str_new(text, len);
    yashy_str *out = yashy_str_new(NULL, len + 1);
    if (out == NULL) return NULL;
    for (size_t i = 0; i < len; i++) yashy_str_data(out)[i] = text[i] == sep ? '.' : text[i];
    yashy_str_data(out)[len] = '\0';
    out->len = (long long)len;
    return out;
}

/* A float rounded to an integer under the named mode: 0 truncate toward zero,
 * 1 floor, 2 ceil, 3 round with halves away from zero. The value must be in
 * range for `int`, exactly the contract `as int` has. */
long long yashy_f64_round_to(double value, long long mode) {
    double whole = (double)(long long)value;
    if (mode == 1 && value < whole) {
        whole -= 1.0;
    } else if (mode == 2 && value > whole) {
        whole += 1.0;
    } else if (mode == 3) {
        return (long long)(value >= 0.0 ? value + 0.5 : value - 0.5);
    }
    return (long long)whole;
}

/* Fixed precision, with the decimal point pinned to '.'. The checker caps
 * precision at 17, the number of significant digits a double round-trips. */
void yashy_str_from_f64_prec_into(yashy_str *out, double value, long long precision) {
    if (precision < 0) precision = 0;
    if (precision > 17) precision = 17;
    /* The checker caps precision at 17, so 128 bytes holds every fixed-form
     * result this entry point can produce. */
    char buffer[128];
    char pattern[16];
    snprintf(pattern, sizeof(pattern), "%%.%lldf", precision);
    int written = snprintf(buffer, sizeof(buffer), pattern, value);
    if (written <= 0 || (size_t)written >= sizeof(buffer)) {
        yashy_str_empty_into(out);
        return;
    }
    yashy_number_text_into(out, buffer, (size_t)written);
}

yashy_str *yashy_str_from_f64_prec(double value, long long precision) {
    if (precision < 0) precision = 0;
    if (precision > 17) precision = 17;
    size_t cap = (size_t)precision + 64;
    char *buffer = (char *)yashy_os_malloc(cap);
    if (buffer == NULL) return NULL;
    char pattern[16];
    snprintf(pattern, sizeof(pattern), "%%.%lldf", precision);
    int written = snprintf(buffer, cap, pattern, value);
    yashy_str *out = NULL;
    if (written > 0 && (size_t)written < cap) out = yashy_number_text(buffer, (size_t)written);
    yashy_os_free(buffer);
    return out;
}

/* Pad `text` to `width` display cells. `align` is 0 (left), 1 (right) or 2
 * (centre); `fill` is a single code point. A right-aligned numeric fill of '0'
 * keeps the leading sign ahead of the zeroes. */
void yashy_str_pad_into(yashy_str *out, const yashy_str *text, long long width,
                        long long align, const yashy_str *fill) {
    if (text == NULL) {
        yashy_str_init_into(out, "", 0);
        return;
    }
    long long have = yashy_str_display_width(text);
    if (width <= have) {
        yashy_str_init_into(out, yashy_str_data(text), (size_t)yashy_str_len_of(text));
        return;
    }

    unsigned fill_cp = 0x20u;
    char fill_bytes[4] = {' ', 0, 0, 0};
    int fill_len = 1;
    if (fill != NULL && yashy_str_len_of(fill) > 0) {
        size_t at = 0;
        (void)ucd_decode((const unsigned char *)yashy_str_data(fill), (size_t)yashy_str_len_of(fill), &at, &fill_cp);
        fill_len = ucd_encode(fill_cp, fill_bytes);
    }
    long long missing = width - have;
    long long left = align == 0 ? 0 : (align == 2 ? missing / 2 : missing);
    long long right = missing - left;
    int sign = fill_cp == '0' && align == 1 && yashy_str_len_of(text) > 0 &&
               (yashy_str_data(text)[0] == '-' || yashy_str_data(text)[0] == '+' || yashy_str_data(text)[0] == ' ');

    size_t cap = (size_t)yashy_str_len_of(text) + (size_t)(left + right) * (size_t)fill_len + 2;
    if (!yashy_str_init_into(out, NULL, cap)) {
        yashy_str_empty_into(out);
        return;
    }
    char *dest = yashy_str_data(out);
    size_t at = 0;
    if (sign) dest[at++] = yashy_str_data(text)[0];
    for (long long i = 0; i < left; i++) {
        memcpy(dest + at, fill_bytes, (size_t)fill_len);
        at += (size_t)fill_len;
    }
    size_t body = (size_t)yashy_str_len_of(text) - (sign ? 1u : 0u);
    memcpy(dest + at, yashy_str_data(text) + (sign ? 1 : 0), body);
    at += body;
    for (long long i = 0; i < right; i++) {
        memcpy(dest + at, fill_bytes, (size_t)fill_len);
        at += (size_t)fill_len;
    }
    dest[at] = '\0';
    out->len = (long long)at;
}

yashy_str *yashy_str_pad(const yashy_str *text, long long width, long long align,
                         const yashy_str *fill) {
    if (text == NULL) return yashy_str_new("", 0);
    long long have = yashy_str_display_width(text);
    if (width <= have) return yashy_str_new(yashy_str_data(text), (size_t)yashy_str_len_of(text));

    unsigned fill_cp = 0x20u;
    char fill_bytes[4] = {' ', 0, 0, 0};
    int fill_len = 1;
    if (fill != NULL && yashy_str_len_of(fill) > 0) {
        size_t at = 0;
        (void)ucd_decode((const unsigned char *)yashy_str_data(fill), (size_t)yashy_str_len_of(fill), &at, &fill_cp);
        fill_len = ucd_encode(fill_cp, fill_bytes);
    }
    long long missing = width - have;
    long long left = align == 0 ? 0 : (align == 2 ? missing / 2 : missing);
    long long right = missing - left;
    int sign = fill_cp == '0' && align == 1 && yashy_str_len_of(text) > 0 &&
               (yashy_str_data(text)[0] == '-' || yashy_str_data(text)[0] == '+' || yashy_str_data(text)[0] == ' ');

    size_t cap = (size_t)yashy_str_len_of(text) + (size_t)(left + right) * (size_t)fill_len + 2;
    yashy_str *out = yashy_str_new(NULL, cap);
    if (out == NULL) return NULL;
    size_t at = 0;
    if (sign) yashy_str_data(out)[at++] = yashy_str_data(text)[0];
    for (long long i = 0; i < left; i++) {
        memcpy(yashy_str_data(out) + at, fill_bytes, (size_t)fill_len);
        at += (size_t)fill_len;
    }
    size_t body = (size_t)yashy_str_len_of(text) - (sign ? 1u : 0u);
    memcpy(yashy_str_data(out) + at, yashy_str_data(text) + (sign ? 1 : 0), body);
    at += body;
    for (long long i = 0; i < right; i++) {
        memcpy(yashy_str_data(out) + at, fill_bytes, (size_t)fill_len);
        at += (size_t)fill_len;
    }
    yashy_str_data(out)[at] = '\0';
    out->len = (long long)at;
    return out;
}

/* Decodes `cp` as UTF-8. Exposed for a stdlib wrapper that walks a string. */

struct gcb_segmenter {
    const unsigned char *bytes;
    size_t len;
    size_t pos;
    enum gcb_class prev_class;
    int ri_run;
    int pict_extend_run;
    int prev_is_pict;
    /* The pictographic-plus-Extend run seen before a ZWJ, which GB11 looks
     * back over. Stored separately because the ZWJ itself is neither. */
    int zwj_pict_run;
};

/* GB9c (Indic consonant joining) is not implemented: the `Link` property is
 * derived data the property file does not carry. */
static size_t gcb_next_cluster(struct gcb_segmenter *s, size_t *start_out) {
    if (s->pos >= s->len)
        return 0;
    size_t start = s->pos;
    *start_out = start;
    unsigned cp;
    int width = gcb_decode(s->bytes, s->len, s->pos, &cp);
    s->pos += (size_t)width;
    enum gcb_class cls = gcb_classify(cp);
    s->prev_class = cls;
    s->ri_run = cls == CLS_RI ? 1 : 0;
    s->prev_is_pict = cls == CLS_EXT_PICT;
    s->pict_extend_run = 0;
    s->zwj_pict_run = 0;

    while (s->pos < s->len) {
        size_t next_pos = s->pos;
        unsigned next_cp;
        width = gcb_decode(s->bytes, s->len, s->pos, &next_cp);
        enum gcb_class next = gcb_classify(next_cp);
        int no_break = 0;

        if (s->prev_class == CLS_CR && next == CLS_LF)
            no_break = 1;
        else if (s->prev_class == CLS_CONTROL || s->prev_class == CLS_CR ||
                 s->prev_class == CLS_LF)
            no_break = 0;
        else if (next == CLS_CONTROL || next == CLS_CR || next == CLS_LF)
            no_break = 0;
        else if (s->prev_class == CLS_L &&
                 (next == CLS_L || next == CLS_V || next == CLS_LV ||
                  next == CLS_LVT))
            no_break = 1;
        else if ((s->prev_class == CLS_LV || s->prev_class == CLS_V) &&
                 (next == CLS_V || next == CLS_T))
            no_break = 1;
        else if ((s->prev_class == CLS_LVT || s->prev_class == CLS_T) &&
                 next == CLS_T)
            no_break = 1;
        else if (next == CLS_EXTEND || next == CLS_ZWJ)
            no_break = 1;
        else if (next == CLS_SPACING)
            no_break = 1;
        else if (s->prev_class == CLS_PREPEND)
            no_break = 1;
        else if (s->prev_class == CLS_ZWJ && next == CLS_EXT_PICT &&
                 s->zwj_pict_run)
            no_break = 1;
        else if (s->prev_class == CLS_RI && next == CLS_RI && (s->ri_run % 2 == 1))
            no_break = 1;

        if (!no_break)
            break;

        s->pos = next_pos + (size_t)width;
        if (next == CLS_ZWJ) {
            /* GB11 looks back over Extend* and the pictographic before
             * this ZWJ; record that run now, because the ZWJ itself is
             * neither and would erase it. */
            s->zwj_pict_run = s->prev_is_pict || s->pict_extend_run > 0;
        }
        if (next == CLS_EXT_PICT) {
            s->prev_is_pict = 1;
            s->pict_extend_run = 0;
        } else if (next == CLS_EXTEND) {
            s->pict_extend_run += 1;
            s->prev_is_pict = 0;
        } else {
            s->prev_is_pict = 0;
            s->pict_extend_run = 0;
        }
        s->prev_class = next;
        s->ri_run = next == CLS_RI ? s->ri_run + 1 : 0;
    }
    return s->pos - start;
}

static yashy_str *gcb_new_string(const char *bytes, size_t len) {
    /* One constructor for every string, so the inline-storage rule cannot
     * drift between the grapheme code and the rest of the runtime. */
    return yashy_str_new(bytes, len);
}

void yashy_str_grapheme_at_into(yashy_str *out, const yashy_str *s, long long index) {
    if (s == NULL) {
        yashy_str_init_into(out, "", 0);
        return;
    }
    struct gcb_segmenter seg = { (const unsigned char *)yashy_str_data(s), (size_t)yashy_str_len_of(s), 0, CLS_OTHER, 0, 0, 0, 0 };
    long long count = 0;
    size_t start = 0;
    while (gcb_next_cluster(&seg, &start) > 0) {
        if (count == index) {
            yashy_str_init_into(out, yashy_str_data(s) + start, seg.pos - start);
            return;
        }
        count += 1;
    }
    fflush(stdout);
    fprintf(stderr, "panic: grapheme index %lld out of range (string has %lld clusters)\n",
            index, count);
    fflush(stderr);
    yashy_fault_stop();
}

void yashy_str_grapheme_slice_into(yashy_str *out, const yashy_str *s,
                                   long long start_index, long long end_index) {
    if (s == NULL) {
        yashy_str_init_into(out, "", 0);
        return;
    }
    if (start_index < 0)
        start_index = 0;
    if (end_index <= start_index) {
        yashy_str_init_into(out, "", 0);
        return;
    }
    struct gcb_segmenter seg = { (const unsigned char *)yashy_str_data(s), (size_t)yashy_str_len_of(s), 0, CLS_OTHER, 0, 0, 0, 0 };
    long long count = 0;
    size_t slice_start = 0, slice_end = 0;
    size_t start = 0;
    while (gcb_next_cluster(&seg, &start) > 0) {
        if (count == start_index)
            slice_start = start;
        if (count == end_index) {
            slice_end = start;
            break;
        }
        count += 1;
    }
    if (count < end_index)
        slice_end = seg.pos;
    if (slice_end <= slice_start) {
        yashy_str_init_into(out, "", 0);
        return;
    }
    yashy_str_init_into(out, yashy_str_data(s) + slice_start, slice_end - slice_start);
}

long long yashy_str_grapheme_count(const yashy_str *s) {
    if (s == NULL)
        return 0;
    struct gcb_segmenter seg = { (const unsigned char *)yashy_str_data(s), (size_t)yashy_str_len_of(s), 0, CLS_OTHER, 0, 0, 0, 0 };
    long long count = 0;
    size_t start = 0;
    while (gcb_next_cluster(&seg, &start) > 0)
        count += 1;
    return count;
}

/* The cluster at grapheme index `index`, or NULL when out of range. */
yashy_str *yashy_str_grapheme_at(const yashy_str *s, long long index) {
    if (s == NULL)
        return NULL;
    struct gcb_segmenter seg = { (const unsigned char *)yashy_str_data(s), (size_t)yashy_str_len_of(s), 0, CLS_OTHER, 0, 0, 0, 0 };
    long long count = 0;
    size_t start = 0;
    while (gcb_next_cluster(&seg, &start) > 0) {
        if (count == index)
            return gcb_new_string(yashy_str_data(s) + start, seg.pos - start);
        count += 1;
    }
    /* A grapheme index out of range is a fault, not a value: the verifier
     * proves the index where it can (E1200) and the program panics
     * otherwise. No position is available at this layer, so the message
     * names the index and the cluster count. */
    fflush(stdout);
    fprintf(stderr, "panic: grapheme index %lld out of range (string has %lld clusters)\n",
            index, count);
    fflush(stderr);
    yashy_fault_stop();
}

/* The clusters in `[start, end)`, clamped to the string. A cluster is never
 * split: an end past the string stops at the string's end. */
yashy_str *yashy_str_grapheme_slice(const yashy_str *s, long long start_index,
                                    long long end_index) {
    if (s == NULL)
        return gcb_new_string("", 0);
    /* Ranges clamp like the byte slice: a negative start is 0, an end past
     * the string is the string's end. */
    if (start_index < 0)
        start_index = 0;
    if (end_index <= start_index)
        return gcb_new_string("", 0);
    struct gcb_segmenter seg = { (const unsigned char *)yashy_str_data(s), (size_t)yashy_str_len_of(s), 0, CLS_OTHER, 0, 0, 0, 0 };
    long long count = 0;
    size_t slice_start = 0, slice_end = 0;
    size_t start = 0;
    while (gcb_next_cluster(&seg, &start) > 0) {
        if (count == start_index)
            slice_start = start;
        if (count == end_index) {
            slice_end = start;
            break;
        }
        count += 1;
    }
    if (count < end_index)
        slice_end = seg.pos;
    if (slice_end <= slice_start)
        return gcb_new_string("", 0);
    return gcb_new_string(yashy_str_data(s) + slice_start, slice_end - slice_start);
}

