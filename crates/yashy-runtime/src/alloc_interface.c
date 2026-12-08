/* The untracked half of the runtime's allocation interface.
 *
 * These are the only calls to libc's allocator left in the runtime. Keeping
 * them in one translation unit is the point: an audit can prove that no other
 * runtime source allocates outside the interface, and the tracked entry points
 * in the header keep their own live-block accounting for program-owned values.
 *
 * The same unit owns the heap catalogue behind checkpoint step-back
 * (`docs/superpowers/specs/2026-12-08-checkpoint-step-back-design.md`).
 * With `YASHY_CHECKPOINT_HEAP=1` every block moving through here is
 * registered with its size and liveness, and a free retains it instead of
 * returning it to the OS: a scheduler checkpoint can still point at it, and
 * a recycled address would make the restored pointers alias. The registry
 * itself lives on libc `malloc` (the registry is not program heap), so a
 * snapshot cannot contain its own bookkeeping.
 */
#include "yashy_runtime.h"

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* ---- Heap catalogue ---------------------------------------------------- */

#define YASHY_HEAP_BUCKETS 4096

typedef struct yashy_heap_block {
    void *user;
    size_t size;
    int alive;   /* the program may still see it; 0 = freed but retained */
    int opaque;  /* bytes are not copied on restore (a platform handle) */
    struct yashy_heap_block *next_hash;
    struct yashy_heap_block *next_retired;
} yashy_heap_block;

struct yashy_heap_checkpoint {
    size_t count;
    struct yashy_heap_snap_block {
        void *user;
        size_t size;
        int alive;
        int opaque;
        unsigned char *bytes; /* copy of a live, non-opaque block */
    } *blocks;
    void *pool_heads[YASHY_POOL_CLASS_COUNT];
    int pool_depths[YASHY_POOL_CLASS_COUNT];
    long long live_allocations;
};

static yashy_heap_block *yashy_heap_buckets[YASHY_HEAP_BUCKETS];
static yashy_heap_block *yashy_heap_retired = NULL;
static size_t yashy_heap_live_blocks = 0;
static size_t yashy_heap_live_bytes = 0;
static int yashy_heap_tracking = 0;
static int yashy_heap_frozen = 0;

void yashy_heap_checkpoint_enable(void) {
    yashy_heap_tracking = 1;
}

int yashy_heap_checkpoint_enabled(void) {
    return yashy_heap_tracking;
}

void yashy_heap_checkpoint_freeze(void) {
    yashy_heap_frozen++;
}

void yashy_heap_checkpoint_unfreeze(void) {
    if (yashy_heap_frozen > 0) {
        yashy_heap_frozen--;
    }
}

static int yashy_heap_tracked(void) {
    return yashy_heap_tracking && yashy_heap_frozen == 0;
}

static size_t yashy_heap_bucket_of(const void *ptr) {
    uintptr_t mixed = (uintptr_t)ptr;
    mixed ^= mixed >> 17;
    mixed *= (uintptr_t)0x9E3779B97F4A7C15ULL;
    mixed ^= mixed >> 29;
    return (size_t)(mixed % YASHY_HEAP_BUCKETS);
}

static yashy_heap_block *yashy_heap_find(const void *ptr) {
    for (yashy_heap_block *b = yashy_heap_buckets[yashy_heap_bucket_of(ptr)];
         b != NULL; b = b->next_hash) {
        if (b->user == ptr) {
            return b;
        }
    }
    return NULL;
}

static void yashy_heap_fatal(const char *what) {
    fprintf(stderr, "yashy: heap checkpoint catalogue: %s\n", what);
    abort();
}

static void yashy_heap_register(void *ptr, size_t size) {
    yashy_heap_block *block =
        (yashy_heap_block *)malloc(sizeof *block);
    if (block == NULL) {
        yashy_heap_fatal("out of memory recording a block");
    }
    block->user = ptr;
    block->size = size;
    block->alive = 1;
    block->opaque = 0;
    block->next_retired = NULL;
    size_t bucket = yashy_heap_bucket_of(ptr);
    block->next_hash = yashy_heap_buckets[bucket];
    yashy_heap_buckets[bucket] = block;
    yashy_heap_live_blocks++;
    yashy_heap_live_bytes += size;
}

static void yashy_heap_mark_dead(yashy_heap_block *block) {
    if (!block->alive) {
        return;
    }
    block->alive = 0;
    block->next_retired = yashy_heap_retired;
    yashy_heap_retired = block;
    yashy_heap_live_blocks--;
    yashy_heap_live_bytes -= block->size;
}

void yashy_heap_checkpoint_opaque(void *ptr) {
    if (!yashy_heap_tracking || ptr == NULL) {
        return;
    }
    yashy_heap_block *block = yashy_heap_find(ptr);
    if (block != NULL) {
        block->opaque = 1;
    }
}

yashy_heap_checkpoint *yashy_heap_checkpoint_capture(void) {
    if (!yashy_heap_tracking) {
        return NULL;
    }
    size_t count = 0;
    for (size_t i = 0; i < YASHY_HEAP_BUCKETS; i++) {
        for (yashy_heap_block *b = yashy_heap_buckets[i]; b != NULL;
             b = b->next_hash) {
            count++;
        }
    }
    yashy_heap_checkpoint *checkpoint =
        (yashy_heap_checkpoint *)calloc(1, sizeof *checkpoint);
    if (checkpoint == NULL) {
        return NULL;
    }
    checkpoint->count = count;
    if (count > 0) {
        checkpoint->blocks =
            (struct yashy_heap_snap_block *)calloc(
                count, sizeof *checkpoint->blocks);
        if (checkpoint->blocks == NULL) {
            free(checkpoint);
            return NULL;
        }
    }
    size_t at = 0;
    for (size_t i = 0; i < YASHY_HEAP_BUCKETS; i++) {
        for (yashy_heap_block *b = yashy_heap_buckets[i]; b != NULL;
             b = b->next_hash) {
            checkpoint->blocks[at].user = b->user;
            checkpoint->blocks[at].size = b->size;
            checkpoint->blocks[at].alive = b->alive;
            checkpoint->blocks[at].opaque = b->opaque;
            if (b->alive && !b->opaque && b->size > 0) {
                unsigned char *bytes = (unsigned char *)malloc(b->size);
                if (bytes == NULL) {
                    for (size_t k = 0; k < at; k++) {
                        free(checkpoint->blocks[k].bytes);
                    }
                    free(checkpoint->blocks);
                    free(checkpoint);
                    return NULL;
                }
                memcpy(bytes, b->user, b->size);
                checkpoint->blocks[at].bytes = bytes;
            }
            at++;
        }
    }
    yashy_pool_checkpoint_save(checkpoint->pool_heads,
                               checkpoint->pool_depths,
                               (int)YASHY_POOL_CLASS_COUNT);
    checkpoint->live_allocations = yashy_live_allocations_now();
    return checkpoint;
}

/* Open-addressed membership set over snapshot pointers. */
static size_t yashy_heap_set_size(size_t count) {
    size_t capacity = 16;
    while (capacity < count * 2 + 1) {
        capacity <<= 1;
    }
    return capacity;
}

static size_t yashy_heap_set_slot(const void *ptr, size_t capacity) {
    uintptr_t mixed = (uintptr_t)ptr;
    mixed ^= mixed >> 17;
    return (size_t)(mixed & (capacity - 1));
}

static int yashy_heap_set_has(const void **set, size_t capacity,
                              const void *ptr) {
    size_t at = yashy_heap_set_slot(ptr, capacity);
    while (set[at] != NULL) {
        if (set[at] == ptr) {
            return 1;
        }
        at = (at + 1) & (capacity - 1);
    }
    return 0;
}

static void yashy_heap_set_add(const void **set, size_t capacity,
                               const void *ptr) {
    size_t at = yashy_heap_set_slot(ptr, capacity);
    while (set[at] != NULL) {
        if (set[at] == ptr) {
            return;
        }
        at = (at + 1) & (capacity - 1);
    }
    set[at] = (const void *)ptr;
}

int yashy_heap_checkpoint_restore(yashy_heap_checkpoint *checkpoint) {
    if (checkpoint == NULL || !yashy_heap_tracking) {
        return 0;
    }
    /* Validate first: every captured address must still be catalogued.
     * Frees only mark blocks dead (the memory is retained), so a missing
     * address means the checkpoint cannot be restored soundly. */
    for (size_t i = 0; i < checkpoint->count; i++) {
        if (yashy_heap_find(checkpoint->blocks[i].user) == NULL) {
            return 0;
        }
    }
    size_t capacity = yashy_heap_set_size(checkpoint->count);
    const void **set = (const void **)calloc(capacity, sizeof *set);
    if (set == NULL) {
        return 0;
    }
    for (size_t i = 0; i < checkpoint->count; i++) {
        yashy_heap_set_add(set, capacity, checkpoint->blocks[i].user);
    }
    /* Blocks allocated after the capture never happened: release them for
     * real and drop their records. Their addresses are disjoint from every
     * captured block, because a freed captured block is never handed out
     * again while tracking. */
    for (size_t i = 0; i < YASHY_HEAP_BUCKETS; i++) {
        yashy_heap_block **link = &yashy_heap_buckets[i];
        while (*link != NULL) {
            yashy_heap_block *block = *link;
            if (!yashy_heap_set_has(set, capacity, block->user)) {
                *link = block->next_hash;
                free(block->user);
                free(block);
            } else {
                link = &block->next_hash;
            }
        }
    }
    free(set);
    /* Liveness and bytes from the capture. Opaque blocks keep their
     * storage (the lock wrapper re-establishes it). */
    for (size_t i = 0; i < checkpoint->count; i++) {
        yashy_heap_block *block = yashy_heap_find(checkpoint->blocks[i].user);
        block->alive = checkpoint->blocks[i].alive;
        block->opaque = checkpoint->blocks[i].opaque;
        if (block->alive && !block->opaque &&
            checkpoint->blocks[i].bytes != NULL &&
            checkpoint->blocks[i].size == block->size) {
            memcpy(block->user, checkpoint->blocks[i].bytes, block->size);
        }
    }
    /* Rebuild the retired list and the counters from the surviving
     * records, then put the size-class bins back. */
    yashy_heap_retired = NULL;
    yashy_heap_live_blocks = 0;
    yashy_heap_live_bytes = 0;
    for (size_t i = 0; i < YASHY_HEAP_BUCKETS; i++) {
        for (yashy_heap_block *b = yashy_heap_buckets[i]; b != NULL;
             b = b->next_hash) {
            b->next_retired = NULL;
            if (b->alive) {
                yashy_heap_live_blocks++;
                yashy_heap_live_bytes += b->size;
            } else {
                b->next_retired = yashy_heap_retired;
                yashy_heap_retired = b;
            }
        }
    }
    yashy_pool_checkpoint_restore(checkpoint->pool_heads,
                                  checkpoint->pool_depths,
                                  (int)YASHY_POOL_CLASS_COUNT);
    yashy_live_allocations_force(checkpoint->live_allocations);
    return 1;
}

void yashy_heap_checkpoint_free(yashy_heap_checkpoint *checkpoint) {
    if (checkpoint == NULL) {
        return;
    }
    for (size_t i = 0; i < checkpoint->count; i++) {
        free(checkpoint->blocks[i].bytes);
    }
    free(checkpoint->blocks);
    free(checkpoint);
}

size_t yashy_heap_checkpoint_bytes(const yashy_heap_checkpoint *checkpoint) {
    if (checkpoint == NULL) {
        return 0;
    }
    size_t total = 0;
    for (size_t i = 0; i < checkpoint->count; i++) {
        if (checkpoint->blocks[i].bytes != NULL) {
            total += checkpoint->blocks[i].size;
        }
    }
    return total;
}

/* ---- The interface ----------------------------------------------------- */

void *yashy_os_malloc(size_t size) {
    void *ptr = malloc(size);
    if (ptr != NULL && yashy_heap_tracked()) {
        yashy_heap_register(ptr, size);
    }
    return ptr;
}

void *yashy_os_calloc(size_t count, size_t size) {
    void *ptr = calloc(count, size);
    if (ptr != NULL && yashy_heap_tracked()) {
        yashy_heap_register(ptr, count * size);
    }
    return ptr;
}

void *yashy_os_realloc(void *ptr, size_t size) {
    if (!yashy_heap_tracked() || ptr == NULL) {
        void *moved = realloc(ptr, size);
        if (moved != NULL && ptr == NULL && yashy_heap_tracked()) {
            yashy_heap_register(moved, size);
        }
        return moved;
    }
    yashy_heap_block *old = yashy_heap_find(ptr);
    if (old == NULL) {
        /* Allocated before tracking began: libc may move it; catalogue
         * the result so a later capture can see it. */
        void *moved = realloc(ptr, size);
        if (moved != NULL) {
            yashy_heap_register(moved, size);
        }
        return moved;
    }
    /* Identity is stable on purpose: allocate a fresh block, copy the
     * shared prefix and retire the old one. A checkpoint that captured
     * the old address then restores it instead of chasing a move. */
    size_t wanted = size > 0 ? size : 1;
    void *grown = malloc(wanted);
    if (grown == NULL) {
        return NULL;
    }
    size_t keep = old->size < wanted ? old->size : wanted;
    memcpy(grown, ptr, keep);
    yashy_heap_mark_dead(old);
    yashy_heap_register(grown, wanted);
    return grown;
}

void yashy_os_free(void *ptr) {
    if (ptr == NULL) {
        return;
    }
    if (!yashy_heap_tracked()) {
        free(ptr);
        return;
    }
    yashy_heap_block *block = yashy_heap_find(ptr);
    if (block == NULL) {
        /* Untracked (pre-tracking) storage: release it normally. */
        free(ptr);
        return;
    }
    /* Retained: a checkpoint may still point here. */
    yashy_heap_mark_dead(block);
}

size_t yashy_heap_checkpoint_live_blocks(void) {
    return yashy_heap_live_blocks;
}

size_t yashy_heap_checkpoint_live_bytes(void) {
    return yashy_heap_live_bytes;
}
