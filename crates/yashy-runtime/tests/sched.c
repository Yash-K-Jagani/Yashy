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
#include <string.h>

#define BIG 1000000LL

static int checkpoint_recv(sched_chan *out, long long want);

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

/* Ring scenario (`sched ring`): a one-slot channel makes the worker and
 * main alternate, so a checkpoint taken after each receive captures a
 * different point in the worker's loop. After five values main restores
 * the nearest checkpoint at or before event 2, checks the heap block is
 * byte-identical to the first pass at that point, then receives the
 * suffix again and requires every per-step snapshot to match the first
 * pass. That is the design's pinned consequence: stepping back to a
 * checkpoint and replaying forward lands on the same observable state.
 * Windows has no ring; the scenario reports `unsupported`. */
struct ring_args {
    sched_chan *out;
    yashy_mutex *lock;
    unsigned char *data;
};

static void ring_worker(void *raw) {
    struct ring_args *a = (struct ring_args *)raw;
    yashy_mutex_lock(a->lock);
    for (int i = 0; i < 5; i++) {
        a->data[i] = (unsigned char)('a' + i);
        long long value = 10 + i;
        (void)yashy_sched_chan_send(a->out, &value, sizeof value);
    }
    yashy_mutex_unlock(a->lock);
    long long done = 99;
    (void)yashy_sched_chan_send(a->out, &done, sizeof done);
}

static int ring_main(void) {
    yashy_heap_checkpoint_enable();
    yashy_sched_init(0);
    sched_chan *out = yashy_sched_chan_new(1);
    yashy_mutex *lock = yashy_mutex_new();
    unsigned char *data = (unsigned char *)yashy_alloc(8, 1);
    if (out == NULL || lock == NULL || data == NULL) {
        return 2;
    }
    memset(data, '.', 8);
    if (!yashy_sched_checkpoint_ring_configure(1, 0)) {
        printf("ring: unsupported\n");
        return 0;
    }
    struct ring_args args = {out, lock, data};
    int handle = yashy_sched_spawn(ring_worker, &args, sizeof args);
    if (handle <= 0) {
        return 2;
    }
    unsigned char first[5][8];
    long long seq = 0;
    for (int i = 0; i < 5; i++) {
        if (!checkpoint_recv(out, 10 + i)) {
            printf("ring: first pass value %d missing\n", 10 + i);
            return 3;
        }
        memcpy(first[i], data, sizeof first[i]);
        yashy_sched_checkpoint_ring_note(++seq);
    }
    if (yashy_sched_checkpoint_ring_count() != 5) {
        printf("ring: %d checkpoints, expected 5\n",
               yashy_sched_checkpoint_ring_count());
        return 3;
    }
    long long at = 0, of = 0, distance = 0;
    sched_checkpoint *pick =
        yashy_sched_checkpoint_ring_nearest(2, &at, &of, &distance);
    if (pick == NULL || at != 2 || of != 5 || distance != 0) {
        printf("ring: nearest %lld of %lld, distance %lld\n", at, of, distance);
        return 3;
    }
    if (yashy_sched_checkpoint_ring_nearest(0, NULL, NULL, NULL) != NULL) {
        printf("ring: a checkpoint before the first event\n");
        return 3;
    }
    if (!yashy_sched_checkpoint_restore(pick)) {
        printf("ring: restore failed\n");
        return 3;
    }
    /* The checkpoint at event 2 was taken right after the second
     * receive; the heap block must be byte-identical to what main saw
     * then, and the worker must still hold the mutex. */
    if (memcmp(data, first[1], sizeof first[1]) != 0) {
        printf("ring: heap not at the checkpoint (%.8s)\n", (char *)data);
        return 3;
    }
    long long holder = yashy_mutex_holder_id(lock);
    if (holder != 1) {
        printf("ring: mutex holder %lld after restore\n", holder);
        return 3;
    }
    /* Replaying forward from the checkpoint must reproduce the exact
     * per-step state of the first pass. */
    yashy_sched_checkpoint_ring_freeze();
    for (int i = 2; i < 5; i++) {
        if (!checkpoint_recv(out, 10 + i)) {
            printf("ring: replay value %d missing\n", 10 + i);
            return 3;
        }
        if (memcmp(data, first[i], sizeof first[i]) != 0) {
            printf("ring: replay diverged at value %d\n", 10 + i);
            return 3;
        }
    }
    if (!checkpoint_recv(out, 99)) {
        printf("ring: replay did not finish\n");
        return 3;
    }
    yashy_sched_join(handle);
    yashy_sched_checkpoint_ring_free();
    yashy_sched_chan_free(out);
    yashy_mutex_free(lock);
    printf("ring: ok\n");
    return 0;
}

/* Checkpoint scenario (`sched checkpoint`): the worker locks a mutex,
 * captures a checkpoint while holding it, then mutates a heap block,
 * allocates another one, frees the first and sends two more values.
 * Main receives all three, restores the checkpoint, verifies the heap
 * bytes and liveness are back (and the blocks allocated after the
 * capture are gone), and the rewound worker announces itself with a
 * marker before repeating. The mutex must still be held by the worker
 * after the restore. On Windows capture refuses (fiber contexts are
 * not copyable) and the scenario reports `unsupported`. */
static sched_checkpoint *g_checkpoint = NULL;
static size_t g_heap_live_at_capture = 0;
static long long g_live_allocs_at_capture = 0;
static const char g_captured_bytes[] = "captured";

struct checkpoint_args {
    sched_chan *out;
    yashy_mutex *lock;
    unsigned char *data;
};

static void checkpoint_worker(void *raw) {
    struct checkpoint_args *a = (struct checkpoint_args *)raw;
    long long one = 1, two = 2, three = 3, marker = 99;
    yashy_mutex_lock(a->lock);
    (void)yashy_sched_chan_send(a->out, &one, sizeof one);
    g_heap_live_at_capture = yashy_heap_checkpoint_live_blocks();
    g_live_allocs_at_capture = yashy_live_allocations_now();
    g_checkpoint = yashy_sched_checkpoint_capture();
    if (g_checkpoint != NULL && yashy_sched_checkpoint_returns(g_checkpoint) > 1) {
        (void)yashy_sched_chan_send(a->out, &marker, sizeof marker);
    }
    /* Post-capture heap churn: overwrite the block, allocate a new one,
     * then free the captured block. All three must rewind. */
    a->data[0] = 'X';
    unsigned char *later = (unsigned char *)yashy_alloc(32, 1);
    later[0] = 'B';
    yashy_free(later);
    yashy_free(a->data);
    yashy_mutex_unlock(a->lock);
    (void)yashy_sched_chan_send(a->out, &two, sizeof two);
    (void)yashy_sched_chan_send(a->out, &three, sizeof three);
}

static int checkpoint_recv(sched_chan *out, long long want) {
    long long got = -1;
    if (!yashy_sched_chan_recv(out, &got, sizeof got) || got != want) {
        printf("checkpoint: expected %lld got %lld\n", want, got);
        return 0;
    }
    return 1;
}

static int checkpoint_main(void) {
    /* Heap tracking must be on before anything the checkpoint may
     * reference is allocated. */
    yashy_heap_checkpoint_enable();
    yashy_sched_init(0);
    sched_chan *out = yashy_sched_chan_new(4);
    yashy_mutex *lock = yashy_mutex_new();
    unsigned char *data = (unsigned char *)yashy_alloc(16, 1);
    if (out == NULL || lock == NULL || data == NULL) {
        return 2;
    }
    memcpy(data, g_captured_bytes, sizeof g_captured_bytes);
    struct checkpoint_args args = {out, lock, data};
    int handle = yashy_sched_spawn(checkpoint_worker, &args, sizeof args);
    if (handle <= 0) {
        return 2;
    }
    int ok = checkpoint_recv(out, 1) && checkpoint_recv(out, 2) &&
             checkpoint_recv(out, 3);
    if (!ok) {
        return 3;
    }
    if (g_checkpoint == NULL) {
        printf("checkpoint: unsupported\n");
        yashy_sched_join(handle);
        yashy_sched_chan_free(out);
        yashy_mutex_free(lock);
        /* `data` was freed by the worker's post-capture churn: without a
         * rewind that free stands, and freeing it again would corrupt
         * the class bin. */
        return 0;
    }
    if (!yashy_sched_checkpoint_restore(g_checkpoint)) {
        printf("checkpoint: restore failed\n");
        return 3;
    }
    /* The worker held the mutex at the capture point; the restore must
     * hand it back to the worker, not leave it free. */
    long long holder = yashy_mutex_holder_id(lock);
    if (holder != 1) {
        printf("checkpoint: mutex holder %lld after restore\n", holder);
        return 3;
    }
    /* Heap: the captured bytes are back, the freed block is live again,
     * and the catalogue size is the capture-time one (the block the
     * worker allocated after the capture is gone). */
    if (memcmp(data, g_captured_bytes, sizeof g_captured_bytes) != 0) {
        printf("checkpoint: heap bytes not rewound (%02x)\n", data[0]);
        return 3;
    }
    size_t live_now = yashy_heap_checkpoint_live_blocks();
    if (live_now != g_heap_live_at_capture) {
        printf("checkpoint: %zu live blocks, %zu at capture\n", live_now,
               g_heap_live_at_capture);
        return 3;
    }
    /* The leak counter describes the restored timeline: the worker's
     * post-capture free of `data` must not leave the count short. */
    long long allocs_now = yashy_live_allocations_now();
    if (allocs_now != g_live_allocs_at_capture) {
        printf("checkpoint: %lld live allocations, %lld at capture\n",
               allocs_now, g_live_allocs_at_capture);
        return 3;
    }
    void *reused = yashy_alloc(16, 1);
    if (reused == data) {
        printf("checkpoint: freed block was recycled\n");
        return 3;
    }
    yashy_free(reused);
    ok = checkpoint_recv(out, 99) && checkpoint_recv(out, 2) &&
         checkpoint_recv(out, 3);
    yashy_sched_join(handle);
    yashy_sched_checkpoint_free(g_checkpoint);
    yashy_sched_chan_free(out);
    yashy_mutex_free(lock);
    if (!ok) {
        return 3;
    }
    printf("checkpoint: ok\n");
    return 0;
}

int main(int argc, char **argv) {
    if (argc > 1 && strcmp(argv[1], "checkpoint") == 0) {
        return checkpoint_main();
    }
    if (argc > 1 && strcmp(argv[1], "ring") == 0) {
        return ring_main();
    }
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