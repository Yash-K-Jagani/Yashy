/* Startup accounting: how long the runtime's own entry work takes.
 *
 * A program's wall time is mostly its workload, so it cannot answer "what does
 * the runtime cost before `main` runs?". The compiler's `run --startup` sets
 * `YASHY_STARTUP=1`, and this file then measures the three stages the process
 * crosses before user code:
 *
 *   constructor -> yashy_runtime_init -> yashy_args_init -> main
 *
 * The timestamps are taken by the runtime itself, so process creation and
 * dynamic linking are excluded: those belong to the operating system, not to
 * the runtime, and including them would make the row measure the machine's
 * loader. The report is printed from an exit handler so it lands after the
 * program's own output and never interleaves with it.
 *
 * With `YASHY_STARTUP` unset the constructor reads the variable once and every
 * mark is one branch, because a measurement that costs time is measuring
 * itself. */

/* `clock_gettime` and `CLOCK_MONOTONIC` need a POSIX feature macro on glibc,
 * and it must be defined before any header pulls in `<features.h>`. A build
 * that already supplies a newer one keeps it. */
#if !defined(_WIN32) && !defined(_POSIX_C_SOURCE)
#define _POSIX_C_SOURCE 200809L
#endif

#include <stdio.h>
#include <stdlib.h>

#if defined(_WIN32)
#include <windows.h>

static double yashy_startup_now_ms(void) {
    static LARGE_INTEGER frequency;
    static int initialised = 0;
    LARGE_INTEGER counter;
    if (!initialised) {
        QueryPerformanceFrequency(&frequency);
        initialised = 1;
    }
    QueryPerformanceCounter(&counter);
    return (double)counter.QuadPart * 1000.0 / (double)frequency.QuadPart;
}
#else
#include <time.h>

static double yashy_startup_now_ms(void) {
    struct timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    return (double)now.tv_sec * 1000.0 + (double)now.tv_nsec / 1000000.0;
}
#endif

/* One timestamp per stage. `-1` means the stage never ran: a program whose
 * entry point was linked without the runtime's init calls reports the stage as
 * absent rather than as a zero-cost success. */
static double yashy_startup_origin = -1.0;
static double yashy_startup_after_init = -1.0;
static double yashy_startup_after_args = -1.0;

/* Decided once in the constructor so the marks do not call `getenv` on the
 * hot path of every program that never asked for a report. */
static int yashy_startup_on = 0;

static int yashy_startup_requested(void) {
    const char *requested = getenv("YASHY_STARTUP");
    return requested != NULL && requested[0] == '1';
}

static void yashy_startup_report(void) {
    if (!yashy_startup_on || yashy_startup_origin < 0.0) {
        return;
    }
    double after_init = yashy_startup_after_init >= 0.0 ? yashy_startup_after_init
                                                       : yashy_startup_origin;
    double after_args = yashy_startup_after_args >= 0.0 ? yashy_startup_after_args
                                                       : after_init;
    fprintf(
        stderr,
        "startup %.3f ms  (init %.3f ms, args %.3f ms)\n",
        after_args - yashy_startup_origin,
        after_init - yashy_startup_origin,
        after_args - after_init
    );
}

#if defined(__GNUC__) || defined(__clang__)
__attribute__((constructor))
static void yashy_startup_begin(void) {
    yashy_startup_on = yashy_startup_requested();
    if (!yashy_startup_on) {
        return;
    }
    yashy_startup_origin = yashy_startup_now_ms();
    atexit(yashy_startup_report);
}
#else
/* The fallback is a first-use mark: a compiler without constructor attributes
 * still gets a report, but it starts the clock at `yashy_runtime_init` rather
 * than at process load. The Clang toolchain the driver uses always takes the
 * branch above. */
static int yashy_startup_registered = 0;
static void yashy_startup_begin(void) {
    if (yashy_startup_registered) {
        return;
    }
    yashy_startup_on = yashy_startup_requested();
    if (!yashy_startup_on) {
        return;
    }
    yashy_startup_origin = yashy_startup_now_ms();
    atexit(yashy_startup_report);
    yashy_startup_registered = 1;
}
#endif

/* Called at the end of `yashy_runtime_init`, before the loop starts. */
void yashy_startup_mark_init(void) {
#if !defined(__GNUC__) && !defined(__clang__)
    /* No constructor attribute: the first mark is the earliest point the
     * runtime runs, so it starts the clock. This has to happen before the
     * `yashy_startup_on` test below, or the fallback never turns the report
     * on and a compiler without constructors prints nothing at all. */
    yashy_startup_begin();
#endif
    if (!yashy_startup_on) {
        return;
    }
    yashy_startup_after_init = yashy_startup_now_ms();
}

/* Called at the end of `yashy_args_init`, the last runtime work before
 * `main`. */
void yashy_startup_mark_args(void) {
    if (!yashy_startup_on) {
        return;
    }
    if (yashy_startup_after_init < 0.0) {
        yashy_startup_mark_init();
    }
    yashy_startup_after_args = yashy_startup_now_ms();
}
