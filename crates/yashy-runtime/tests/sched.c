/* Deterministic scheduler engine test (phase 10, task 6).
 *
 * Runs an ordered parallel map over the cooperative scheduler with a caller
 * chosen worker count and prints the results in input order followed by a
 * checksum. The printed bytes are a pure function of the input, so the same
 * program at 1, 2, 4 and 8 workers must print exactly the same thing: that is
 * the 1-vs-N-worker equivalence `--deterministic` promises.
 *
 * Usage: sched <workers> [count]
 */
#include "yashy_sched.h"

#include <stdio.h>
#include <stdlib.h>

#define BIG 1000000LL

/* One worker's fixed share: the jobs channel, the out channel and how many
 * items it takes. */
struct args {
    sched_chan *jobs;
    sched_chan *out;
    long long items;
};

static void map_worker(void *raw) {
    struct args *a = (struct args *)raw;
    long long taken = 0;
    while (taken < a->items) {
        long long packed = 0;
        if (!yashy_sched_chan_recv(a->jobs, &packed, sizeof packed)) {
            break;
        }
        long long index = packed / BIG;
        long long value = packed % BIG;
        long long result = index * BIG + value * 2;
        (void)yashy_sched_chan_send(a->out, &result, sizeof result);
        taken++;
    }
}

int main(int argc, char **argv) {
    long long workers = argc > 1 ? atoll(argv[1]) : 1;
    long long count = argc > 2 ? atoll(argv[2]) : 1000;
    if (workers < 1) {
        workers = 1;
    }
    if (count < 1) {
        count = 1;
    }

    yashy_sched_init(0);

    sched_chan *jobs = yashy_sched_chan_new(count + 1);
    sched_chan *out = yashy_sched_chan_new(count + 1);
    if (jobs == NULL || out == NULL) {
        return 2;
    }

    for (long long i = 0; i < count; i++) {
        long long packed = i * BIG + i;
        (void)yashy_sched_chan_send(jobs, &packed, sizeof packed);
    }

    /* Spawn every worker, then join them from main. Joining blocks main, which
     * drives the scheduler; a fixed FIFO order makes the result independent of
     * the worker count. */
    int *handles = (int *)malloc((size_t)workers * sizeof *handles);
    for (long long w = 0; w < workers; w++) {
        struct args *a = (struct args *)malloc(sizeof *a);
        a->jobs = jobs;
        a->out = out;
        a->items = count / workers + (w < count % workers ? 1 : 0);
        handles[w] = yashy_sched_spawn(map_worker, a, sizeof *a);
        if (handles[w] <= 0) {
            return 3;
        }
    }
    for (long long w = 0; w < workers; w++) {
        if (yashy_sched_join(handles[w]) != 0) {
            return 5;
        }
    }
    free(handles);

    /* The virtual clock only moves when a task sleeps. */
    long long before = yashy_sched_now_ms();
    yashy_sched_sleep(5);
    long long elapsed = yashy_sched_now_ms() - before;

    long long *results = (long long *)malloc((size_t)count * sizeof *results);
    for (long long i = 0; i < count; i++) {
        long long packed = 0;
        if (!yashy_sched_chan_recv(out, &packed, sizeof packed)) {
            return 4;
        }
        long long index = packed / BIG;
        results[index] = packed % BIG;
    }

    long long sum = 0;
    for (long long i = 0; i < count; i++) {
        printf("%lld %lld\n", i, results[i]);
        sum += results[i];
    }
    printf("sum %lld\n", sum);
    printf("elapsed %lld\n", elapsed);

    free(results);
    yashy_sched_chan_free(jobs);
    yashy_sched_chan_free(out);
    return 0;
}