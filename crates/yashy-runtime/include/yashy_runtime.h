/* Runtime helpers called by every Yashy program.
 *
 * The generated LLVM IR declares and calls these symbols by name, so the names
 * here are part of the contract between the code generator and the runtime:
 *
 *     declare void @yashy_print_str(i8*)
 *     declare void @yashy_print_i64(i64)
 *     declare void @yashy_print_f64(double)
 *
 * The Yashy-facing spellings are print_str / print_i64 / print_f64; the
 * `yashy_` prefix keeps them from colliding with anything in libc.
 */
#ifndef YASHY_RUNTIME_H
#define YASHY_RUNTIME_H

/* `always_inline` is the promise the fast paths below rely on: a `static
 * inline` that the compiler declines to inline is a call with a private copy of
 * the body, which is worse than the out-of-line function it replaced. MSVC
 * spells the same request `__forceinline`. */
#if defined(_MSC_VER)
#define YASHY_ALWAYS_INLINE __forceinline
#else
#define YASHY_ALWAYS_INLINE inline __attribute__((always_inline))
#endif

#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#ifdef __cplusplus
extern "C" {
#endif

/* The refcounted string value, spelled out in the strings section below; the
 * tag is declared here because the print and diagnostic functions take one. */
typedef struct yashy_str yashy_str;

/* Runtime event kinds used by `yashyc trace --events`. The runtime records
 * these only when `YASHY_TRACE_FILE` names an output file; the driver turns the
 * recorded return addresses into source spans. */
#define YASHY_TRACE_ALLOC 1
#define YASHY_TRACE_FREE 2
#define YASHY_TRACE_TASK_START 3
#define YASHY_TRACE_TASK_END 4
#define YASHY_TRACE_IO 5
#define YASHY_TRACE_CLOCK 6
/* The explicit unsafe allocation: same bookkeeping as 1, but the caller
 * promised to write before reading, so reports must label the site. */
#define YASHY_TRACE_ALLOC_UNINIT 7
/* The deterministic scheduler's per-task schedule (sched.c): a task was
 * created, resumed to run, yielded by blocking, or finished. `ptr` carries
 * the task handle (0 for main), so a trace names the interleaving itself
 * instead of leaving it to be inferred from program output. Kinds 3 and 4
 * are shared with the executor, which emits them once per task; the
 * scheduler emits 3 on every resume and 8 whenever the running task
 * blocks, which is the schedule a deterministic replay compares. */
#define YASHY_TRACE_TASK_YIELD 8
#define YASHY_TRACE_TASK_CREATE 9
/* Lock and channel hand-offs (runtime.c): a mutex was acquired or
 * released, a channel send or receive completed. Recorded at
 * completion, so a blocking operation appears when it completes, not
 * when it starts waiting. `ptr` carries the object's creation id
 * (assigned in `yashy_mutex_new`/`yashy_chan_new`, stable across
 * deterministic runs) and `size` the element size for a transfer that
 * moved a value, 0 for a completion that did not (a send refused by a
 * close, a receive on a closed-and-drained channel). A failed
 * `try_recv` poll records nothing: it changes no state. */
#define YASHY_TRACE_LOCK_ACQUIRE 10
#define YASHY_TRACE_LOCK_RELEASE 11
#define YASHY_TRACE_CHAN_SEND 12
#define YASHY_TRACE_CHAN_RECV 13

#ifndef YASHY_TRACE_CALLER
#if defined(__clang__) || defined(__GNUC__)
#define YASHY_TRACE_CALLER() ((unsigned long long)(size_t)__builtin_return_address(0))
#elif defined(_MSC_VER)
/* MSVC has no `__builtin_return_address`; the same fact comes from the
 * `_ReturnAddress` intrinsic. Without this branch a runtime built by `cl.exe`
 * - the embedded archive the compiler links - recorded every event with
 * `pc = 0`, so a trace named no source line and the allocation report saw no
 * spans at all on Windows. */
#include <intrin.h>
#define YASHY_TRACE_CALLER() ((unsigned long long)(size_t)_ReturnAddress())
#else
#define YASHY_TRACE_CALLER() ((unsigned long long)0)
#endif
#endif

void yashy_trace_record(int kind, long long size, unsigned long long pc,
                        unsigned long long ptr);

/* Native sampling for `yashyc profile --sample`. `yashy_sample_configure` is
 * called once at the entry point; it is a no-op unless `YASHY_SAMPLE_FILE`
 * names an output file. The runtime writes image-relative instruction
 * pointers, one hexadecimal number per line, with a leading `# relative 1`
 * (or `0` when the platform could not determine the image base) and a
 * trailing `# dropped N`. */
void yashy_sample_configure(void);

/* Writes the NUL-terminated string to stdout, byte for byte. Nothing else: no
 * newline, and no line-ending translation (see the note in runtime.c). */
/* Called once at the entry point, before the program's first statement: puts
 * stdout in binary mode so `print` and a C `printf` the program declares agree
 * on what a `\n` is. */
void yashy_runtime_init(void);

void yashy_print_str(const yashy_str *s);
void yashy_print_line_str(const yashy_str *s);
void yashy_print_line_stderr(const yashy_str *s);

/* Writes a decimal integer to stdout, no newline. */
void yashy_print_i64(long long value);

/* Writes a double round-trippably (%.17g) to stdout, no newline. */
void yashy_print_f64(double value);

/* The number of live blocks the runtime's allocator has handed out. Only
 * whole `yashy_alloc` and string blocks are counted. This is a test surface,
 * not part of the contract generated code is emitted against. */
long long yashy_live_allocations_now(void);

/* ---- Heap allocation ----
 *
 *     declare i8* @yashy_alloc(i64, i64)
 *     declare i8* @yashy_realloc(i8*, i64, i64, i64)
 *     declare void @yashy_free(i8*)
 *
 * `yashy_alloc(size, align)` returns `size` bytes aligned to `align` (rounded
 * up to a power of two no smaller than a pointer), or NULL if the allocation
 * fails. The memory is zeroed: a safe `alloc` never hands out uninitialised
 * bytes, so the same program reads the same values on every run. `yashy_free`
 * releases a block and tolerates NULL. Every block from `yashy_alloc` must
 * reach `yashy_free` exactly once; the compiler's linearity checker is what
 * enforces it.
 *
 * `yashy_realloc(ptr, used, size, align)` resizes a block from `yashy_alloc`
 * to `size` bytes, keeping the first `used` bytes. It returns the block's new
 * address, which may be the same one, or NULL when the allocation fails and
 * the old block is still valid. A block that the allocator can extend in place
 * is not copied, which is why a growing slice does not pay for the bytes it
 * already holds. */
void *yashy_alloc(long long size, long long align);
void *yashy_alloc_uninit(long long size, long long align);
void *yashy_realloc(void *ptr, long long used, long long size, long long align);
void yashy_free(void *ptr);

/* The untracked half of the allocation interface. The tracked entry points
 * above are for values a Yashy program owns and the verifier counts; these are
 * for C-local buffers (path spellings, error text, socket storage) whose
 * lifetime is one shim call. Every allocation in the runtime goes through one
 * half of this interface, so there is no direct libc call left outside it.
 * These wrappers deliberately do not touch the live-block counter: an OS-local
 * buffer is not a block the program can leak. */
void *yashy_os_malloc(size_t size);
void *yashy_os_calloc(size_t count, size_t size);
void *yashy_os_realloc(void *ptr, size_t size);
void yashy_os_free(void *ptr);

/* The address the main executable's image is loaded at, or `0` when the
 * platform cannot name it. The sampler and the event trace subtract it so a
 * recorded address is image-relative and one symbolizer invocation resolves it
 * whatever address-space randomisation did to the run. */
unsigned long long yashy_image_base(void);

/* One successful allocation's bookkeeping: arms the leak report the first time
 * and adds `delta` to the live-block count. Out of line because the arming is
 * once-per-process state and the count is updated atomically; not part of the
 * generated-code contract. */
void yashy_alloc_note(long long delta);

/* The body both allocator entry points share, after normalisation.
 *
 * The caller must have reduced `alignment` to a power of two no smaller than
 * `sizeof(void *)`; `size` may be any signed value and the function substitutes
 * one byte for a non-positive request, exactly as the public contract says. The
 * overflow guard is here because the total is what can wrap, and the counter is
 * updated only after `malloc` succeeded, so a failed call counts nothing. */
/* Size classes for the pooled allocator (runtime.c): a request is served by
 * the smallest class whose usable size covers it, up to 64 KiB; anything
 * larger, or aligned past 16 bytes, keeps the direct-malloc path. This table
 * is the single definition both sides share — the driver report mirrors it. */
static const size_t yashy_pool_class_sizes[] = {
    16,    32,    48,    64,    96,    128,   192,   256,
    384,   512,   768,   1024,  1536,  2048,  3072,  4096,
    6144,  8192,  12288, 16384, 24576, 32768, 49152, 65536
};
#define YASHY_POOL_CLASS_COUNT \
    (sizeof(yashy_pool_class_sizes) / sizeof(yashy_pool_class_sizes[0]))

static YASHY_ALWAYS_INLINE int yashy_pool_classify(size_t wanted) {
    size_t i;
    for (i = 0; i < YASHY_POOL_CLASS_COUNT; i++) {
        if (wanted <= yashy_pool_class_sizes[i]) {
            return (int)i;
        }
    }
    return -1;
}

/* Pooled allocation and its bookkeeping live in runtime.c, where the bins
 * are. The returned block carries a two-word header (raw block pointer,
 * class tag) immediately before the user pointer; `yashy_free` reads the
 * tag to route the block back to its bin or to the OS. */
void *yashy_pool_alloc(int cls, size_t wanted, int zero);

/* ---- Heap checkpoints ----
 *
 * While tracking is enabled (`YASHY_CHECKPOINT_HEAP=1`, read once at
 * program entry, before user code), every block moving through the
 * untracked allocation interface above is catalogued with its size and
 * liveness, and a free retains the block instead of releasing it: a
 * scheduler checkpoint may still point at it, and recycled memory
 * would make the restored pointers alias. A capture copies every live
 * block's bytes, the opaque flag and the size-class bins; a restore
 * copies the bytes back, frees the blocks allocated after the capture
 * and puts the bins back. Blocks marked opaque keep their bytes (their
 * storage is a platform handle the wrapper re-initialises: a mutex's
 * `pthread_mutex_t`); mutex holder ids ride with the scheduler
 * checkpoint instead.
 *
 * This is a debugging mode, not a build mode: with tracking off each
 * wrapper pays one flag test. The capture buffers themselves are
 * allocated through libc directly, never through the interface, so a
 * snapshot cannot contain itself.
 *
 * The ladder is explicit: the block registry answers "what was
 * allocated", the capture answers "what did it hold", and the
 * scheduler restore is what makes addresses valid again by restoring
 * `g_sched.tasks`/channel registry pointers that point into this heap. */
typedef struct yashy_heap_checkpoint yashy_heap_checkpoint;

void yashy_heap_checkpoint_enable(void);
int yashy_heap_checkpoint_enabled(void);
/* Nested brackets around the checkpoint machinery's own allocations. */
void yashy_heap_checkpoint_freeze(void);
void yashy_heap_checkpoint_unfreeze(void);
/* Mark `ptr`'s bytes as not-to-copy on restore (still tracked for
 * liveness). Called by the mutex constructor. */
void yashy_heap_checkpoint_opaque(void *ptr);
yashy_heap_checkpoint *yashy_heap_checkpoint_capture(void);
int yashy_heap_checkpoint_restore(yashy_heap_checkpoint *checkpoint);
void yashy_heap_checkpoint_free(yashy_heap_checkpoint *checkpoint);
/* Bytes this snapshot owns (the copied live blocks), for a budget. */
size_t yashy_heap_checkpoint_bytes(const yashy_heap_checkpoint *checkpoint);
/* Catalogue size, for tests and diagnostics: live blocks and bytes
 * (a retained freed block is neither). */
size_t yashy_heap_checkpoint_live_blocks(void);
size_t yashy_heap_checkpoint_live_bytes(void);

/* runtime.c: the size-class bins, saved and restored with a heap
 * checkpoint (the arrays are `YASHY_POOL_CLASS_COUNT` long). */
void yashy_pool_checkpoint_save(void **heads, int *depths, int count);
void yashy_pool_checkpoint_restore(void *const *heads, const int *depths,
                                   int count);

/* runtime.c: the tracked interface's live-allocation counter, saved and
 * restored with a heap checkpoint so a leak report describes the restored
 * timeline. (Per-call-site profiling counters deliberately stay
 * monotonic; they are statistics, not program state.) */
long long yashy_live_allocations_now(void);
void yashy_live_allocations_force(long long value);

static YASHY_ALWAYS_INLINE void *yashy_alloc_with(long long size,
                                                  size_t alignment,
                                                  int zero) {
    size_t wanted = size > 0 ? (size_t)size : 1;
    size_t total = wanted + alignment + 2 * sizeof(void *);
    unsigned char *raw;
    uintptr_t base;
    uintptr_t aligned;

    if (total < wanted) {
        return NULL;
    }
    /* The sandbox's memory cap, measured on live allocations (see
     * runtime.c): past the cap, allocation fails and the caller sees the
     * usual NULL a failed allocation answers. */
    {
        const char *sandbox = getenv("YASHY_SANDBOX");
        const char *memory = getenv("YASHY_SANDBOX_MEMORY_MB");
        if (sandbox != NULL && sandbox[0] == '1' && memory != NULL && memory[0] != '\0') {
            long long cap = atoll(memory) * 1024LL * 1024LL;
            if (cap > 0 && yashy_live_allocations_now() * 4096LL + (long long)wanted > cap) {
                return NULL;
            }
        }
    }
    /* Pooled path: 16-byte alignment is all a bin block promises (malloc
     * blocks are 16-aligned on the supported targets and the user pointer
     * sits 16 bytes into the block), so wider alignments stay direct. */
    if (alignment <= 16) {
        int cls = yashy_pool_classify(wanted);
        if (cls >= 0) {
            return yashy_pool_alloc(cls, wanted, zero);
        }
    }
    raw = (unsigned char *)malloc(total);
    if (raw == NULL) {
        return NULL;
    }
    base = (uintptr_t)raw + 2 * sizeof(void *);
    aligned = (base + (alignment - 1)) & ~(uintptr_t)(alignment - 1);
    ((void **)aligned)[-2] = raw;
    ((uintptr_t *)aligned)[-1] = 0;
    /* Safe `alloc` is zeroed from Phase 4 on: uninitialised bytes would make
     * the same program print different numbers on different machines, which
     * breaks the determinism contract. `alloc_uninit` is the explicit unsafe
     * opt-out: it leaves the bytes as malloc handed them over, and the caller
     * promises to write before reading. */
    if (zero) {
        memset((void *)aligned, 0, wanted);
    }
    yashy_alloc_note(1);
    yashy_trace_record(zero ? YASHY_TRACE_ALLOC : YASHY_TRACE_ALLOC_UNINIT, size,
                       YASHY_TRACE_CALLER(),
                       (unsigned long long)(size_t)aligned);
    return (void *)aligned;
}

/* Safe `alloc` and the unsafe spelling share one body, differing only in the
 * `zero` bit. Everything else -- overflow, alignment, sandbox cap, leak count
 * and trace record -- is the same arithmetic and the same bookkeeping. */
static YASHY_ALWAYS_INLINE void *yashy_alloc_aligned(long long size,
                                                     size_t alignment) {
    return yashy_alloc_with(size, alignment, 1);
}

static YASHY_ALWAYS_INLINE void *yashy_alloc_uninit_aligned(long long size,
                                                           size_t alignment) {
    return yashy_alloc_with(size, alignment, 0);
}

/* The fast half of `yashy_alloc`, for calls the runtime makes with an alignment
 * it controls.
 *
 * Licence: the caller knows `align` is a positive power of two no larger than
 * 64, which is every alignment the runtime's own arrays, strings and slices
 * ask for. That is a fact about this file's call sites, not something the
 * verifier proves; generated code declares `@yashy_alloc` and cannot reach this
 * name. Anything outside the window -- a non-power-of-two, a huge alignment, a
 * negative one -- goes to `yashy_alloc`, which normalises it exactly as before.
 * Both entries finish in [`yashy_alloc_aligned`], so there is one copy of the
 * allocation arithmetic. */
static YASHY_ALWAYS_INLINE void *yashy_alloc_small(long long size,
                                                   long long align) {
    if (align > 0 && (size_t)align <= 64) {
        size_t requested = (size_t)align;
        if ((requested & (requested - 1)) == 0) {
            size_t alignment =
                requested < sizeof(void *) ? sizeof(void *) : requested;
            return yashy_alloc_aligned(size, alignment);
        }
    }
    return yashy_alloc(size, align);
}

/* ---- Arenas ----
 *
 *     declare i8* @yashy_arena_new()
 *     declare i8* @yashy_arena_alloc(i8*, i64, i64)
 *     declare void @yashy_arena_free_all(i8*)
 *
 * An arena hands out many allocations and releases them all at once. Individual
 * arena allocations are never freed: `yashy_arena_free_all` frees every block
 * and the header in one call. An arena value is an ordinary pointer as far as
 * the generated code is concerned, so the IR treats it as `i8*`.
 *
 * An arena is **single-threaded**: allocation is an unsynchronized pointer
 * increment, so two threads calling `yashy_arena_alloc` on one arena race. A
 * program that shares an arena across threads must serialize the calls. The
 * runtime's internal string arena is thread-local for exactly this reason, and
 * `yashy_alloc`/`yashy_free` go to `malloc`/`free`, which are thread-safe. */
typedef struct yashy_arena yashy_arena;
yashy_arena *yashy_arena_new(void);
void *yashy_arena_alloc(yashy_arena *arena, long long size, long long align);
void yashy_arena_free_all(yashy_arena *arena);

/* ---- Closure environments ----
 *
 *     declare i8* @yashy_env_new(i64, i64, i64)
 *     declare i8* @yashy_env_retain(i8*)
 *     declare void @yashy_env_release(i8*)
 *
 * A closure carries the values it captured in an *environment*: a block the
 * closure's code reads through. The environment outlives the function that
 * made the closure, so it is reference counted: the closure value holds one
 * reference, a copy of the value holds another, and the block is freed when
 * the last one lets go.
 *
 * The generated code builds the block; the runtime owns the count and the
 * release of what the block captured. The layout is:
 *
 *   [0]   long long   the reference count
 *   [8]   long long   how many captured values need releasing
 *   [16]  the release table: `count` pairs of (kind, pointer)
 *   ...   the captured values themselves
 *
 * The table says what to release when the count reaches zero: a captured
 * `string` is a reference the environment owns, and the table names it. A
 * captured number owns nothing, and its table entry says so.
 *
 * The header is `YASHY_ENV_HEADER_SIZE` bytes and a table entry is
 * `YASHY_ENV_SLOT_SIZE` bytes; the generated code uses the same two numbers
 * to find the captured values, and the two sides are pinned by the tests on
 * each side.
 */
#define YASHY_ENV_HEADER_SIZE 16
#define YASHY_ENV_SLOT_SIZE 16

/* A new environment with `slot_count` captured values in a payload of
 * `payload_size` bytes, and one reference. The captured values start
 * `YASHY_ENV_HEADER_SIZE + slot_count * YASHY_ENV_SLOT_SIZE` bytes into the
 * block. NULL if the allocation fails. */
void *yashy_env_new(long long slot_count, long long payload_size, long long align);

/* One more reference to `env`, and the environment itself. NULL stays NULL. */
void *yashy_env_retain(void *env);

/* One fewer reference to `env`. When the last one goes, the captured strings
 * are released and the block is freed. NULL is left alone. */
void yashy_env_release(void *env);

/* ---- Strings ----
 *
 *     declare i64 @yashy_str_len(i8*)
 *     declare i64 @yashy_str_byte_at(i8*, i64)
 *     declare i8* @yashy_str_concat(i8*, i8*)
 *     declare i8* @yashy_str_append(i8*, i8*)
 *     declare i8* @yashy_str_from_i64(i64)
 *     declare i8* @yashy_str_from_f64(double)
 *     declare i8* @yashy_str_from_bool(i64)
 *     declare i1  @yashy_str_eq(i8*, i8*)
 *
 * A `string` value in generated code is an `i8*` pointing at a `yashy_str`:
 *
 *     %yashy_str = type { i64, i64, i64, i8*, [24 x i8] }   ; refcount, len, cap, data, inline
 *
 * The refcount is 1 when a string is created and copied, decremented when a
 * reference is dropped, and the string is freed when it reaches zero. A
 * string with refcount -1 is *static*: it is never freed (string literals).
 *
 * A string of 23 bytes or fewer keeps its bytes in the header's trailing
 * `inline` buffer: `cap` is -2, `data` is unused, and building the string costs
 * one allocation instead of two. A longer string has `cap` >= 0 and points
 * `data` at a NUL-terminated block of its own; `len` excludes the NUL. The cap
 * marker is a field rather than a self-pointer so a by-value copy of the
 * header remains valid. Statics (literals) use `cap` = `len` and keep `data`
 * pointing at their constant byte array.
 *
 * This replaces the M3 interim (bare `char*` NUL-terminated, leaking until
 * exit). Every string operation now takes and returns `yashy_str*` and
 * manages the refcount, so a built string has an owner that releases it.
 *
 * `yashy_str_from_bool` takes an `i64` rather than an `i1`: C has no one-bit
 * type, so `i1` would have to be spelled `int` here and the two declarations
 * would disagree about how many bytes the callee may read. Generated code
 * zero-extends the `i1` to `i64` instead, so there is nothing to disagree about. */
long long yashy_str_len(const yashy_str *s);
long long yashy_str_byte_at(const yashy_str *s, long long index);
yashy_str *yashy_str_concat(const yashy_str *a, const yashy_str *b);

/* Unicode case folding and display width from the vendored 18.0.0 tables.
 * `yashy_ucd_case_fold` writes up to three folded code points to `out` and
 * returns how many were written (0 when `cp` has no fold).
 * `yashy_ucd_width` returns 0 for controls, 2 for East Asian Wide/Full, else 1. */
int yashy_ucd_case_fold(unsigned cp, unsigned *out);
int yashy_ucd_width(unsigned cp);

/* Unicode normalization (UAX #15) and full case folding. Each returns a fresh
 * owned string; release it with `yashy_str_release`. NFKC and NFKD use the
 * compatibility decompositions, so they fold ligatures and full-width forms. */
yashy_str *yashy_str_nfc(const yashy_str *s);
yashy_str *yashy_str_nfd(const yashy_str *s);
yashy_str *yashy_str_nfkc(const yashy_str *s);
yashy_str *yashy_str_nfkd(const yashy_str *s);
yashy_str *yashy_str_case_fold(const yashy_str *s);
/* The display width of a string in terminal cells. */
long long yashy_str_display_width(const yashy_str *s);

/* The format engine's two primitives: fixed-precision float text with a '.'
 * decimal separator, and padding to a width in display cells. `align` is 0
 * (left), 1 (right) or 2 (centre); `fill` is one code point. */
yashy_str *yashy_str_from_f64_prec(double value, long long precision);
yashy_str *yashy_str_pad(const yashy_str *text, long long width, long long align,
                         const yashy_str *fill);
/* Round a float to an `int`: 0 truncate, 1 floor, 2 ceil, 3 round halves away
 * from zero. */
long long yashy_f64_round_to(double value, long long mode);

/* Grapheme clusters (UAX #29 extended): `yashy_str_grapheme_count` counts
 * clusters; `yashy_str_grapheme_at` returns the cluster at an index or NULL
 * when out of range; `yashy_str_grapheme_slice` returns the clusters in a
 * clamped range. All results are owned. */
long long yashy_str_grapheme_count(const yashy_str *s);
yashy_str *yashy_str_grapheme_at(const yashy_str *s, long long index);
yashy_str *yashy_str_grapheme_slice(const yashy_str *s, long long start_index,
                                    long long end_index);
/* Appends `b` to `a`. When `a` is uniquely owned and has capacity, it is
 * extended in place and returned; otherwise a new string is built, `a` is
 * released, and the new string is returned. The caller hands its reference to
 * the result, so this is the `s = s + piece` fast path. */
yashy_str *yashy_str_append(yashy_str *a, const yashy_str *b);

/* The bytes in `[start, end)` as a new owned string. The range is clamped:
 * `start < 0` is 0, `end > len` is the length, and an inverted range is empty. */
yashy_str *yashy_str_slice(const yashy_str *s, long long start, long long end);
yashy_str *yashy_str_from_i64(long long value);
yashy_str *yashy_str_from_f64(double value);
yashy_str *yashy_str_from_bool(long long value);
/* Creates an owned string from `len` bytes at `bytes`. */
yashy_str *yashy_str_from_bytes(const uint8_t *bytes, long long len);
/* The one-byte string the byte spells: `'\xFF'` is a length-1 string holding
 * 0xFF, with no encoding applied. */
yashy_str *yashy_str_from_char(unsigned char value);

/* By-value constructors. `out` is the caller's header (an entry-block slot in
 * generated IR), not an allocation the runtime owns. A result of at most 23
 * bytes is written into `out` with no allocation; a longer one allocates only
 * its byte buffer. `*_release_value` is the matching release: it frees that
 * buffer but never the caller's header, so it is safe on a stack slot. */
/* Box a by-value string into a heap header. A pointer-based consumer that must
 * own the header (the map key table, and C callers) gets one this way. A
 * literal or inline value is materialised as a real inline string so the
 * pointer API's retain/release pair frees the box at zero. */
yashy_str *yashy_str_box(const yashy_str *value);
/* Transfer a pointer API result into a by-value slot, freeing only its header. */
void yashy_str_take(yashy_str *s, yashy_str *out);
void yashy_str_from_i64_into(yashy_str *out, long long value);
void yashy_str_from_bool_into(yashy_str *out, long long value);
void yashy_str_from_char_into(yashy_str *out, unsigned char value);
void yashy_str_concat_into(yashy_str *out, const yashy_str *a, const yashy_str *b);
void yashy_str_append_into(yashy_str *out, const yashy_str *a, const yashy_str *b);
void yashy_str_slice_into(yashy_str *out, const yashy_str *s, long long start, long long end);
void yashy_str_from_f64_into(yashy_str *out, double value);
void yashy_str_from_f64_prec_into(yashy_str *out, double value, long long precision);
void yashy_str_nfc_into(yashy_str *out, const yashy_str *s);
void yashy_str_nfd_into(yashy_str *out, const yashy_str *s);
void yashy_str_nfkc_into(yashy_str *out, const yashy_str *s);
void yashy_str_nfkd_into(yashy_str *out, const yashy_str *s);
void yashy_str_case_fold_into(yashy_str *out, const yashy_str *s);
void yashy_str_to_upper_into(yashy_str *out, const yashy_str *s);
void yashy_str_to_lower_into(yashy_str *out, const yashy_str *s);
void yashy_str_trim_into(yashy_str *out, const yashy_str *s);
void yashy_str_trim_start_into(yashy_str *out, const yashy_str *s);
void yashy_str_trim_end_into(yashy_str *out, const yashy_str *s);
void yashy_str_replace_into(yashy_str *out, const yashy_str *s,
                            const yashy_str *old, const yashy_str *new_text);
void yashy_str_repeat_into(yashy_str *out, const yashy_str *s, long long count);
void yashy_str_pad_into(yashy_str *out, const yashy_str *text, long long width,
                        long long align, const yashy_str *fill);
void yashy_str_grapheme_at_into(yashy_str *out, const yashy_str *s, long long index);
void yashy_str_grapheme_slice_into(yashy_str *out, const yashy_str *s,
                                   long long start_index, long long end_index);
void yashy_str_debug_into(yashy_str *out, const yashy_str *s);
void yashy_str_debug_char_into(yashy_str *out, unsigned char value);
void yashy_str_release_value(yashy_str *s);
void yashy_str_release_value_atomic(yashy_str *s);
/* Headers the pointer API allocated. A by-value slot never moves this count. */
long long yashy_str_header_allocations_now(void);
long long yashy_str_layout_size(void);
void yashy_str_copy_into(yashy_str *out, const yashy_str *source);
/* The byte an `int` names, or a failure status and a message when it is outside
 * 0..=255. Truncating instead would turn a mistake into a plausible character. */
unsigned char yashy_char_from_int(long long value);
/* The debug form of a char: `'A'`, with the same escapes a string uses and
 * `'\xNN'` for a byte with no printable spelling. */
yashy_str *yashy_str_debug_char(unsigned char value);
int yashy_str_eq(const yashy_str *a, const yashy_str *b);

/* The debug form of a string (M15 Task 20): the text in double quotes, with
 * `"`, `\`, the common control characters and the remaining control bytes
 * escaped. Bytes at or above 0x80 are copied unchanged, so UTF-8 stays
 * readable. The result is owned by the caller, like every other `yashy_str_*`
 * constructor. */
yashy_str *yashy_str_debug(const yashy_str *s);

/* String methods (M12 Task 5). These are byte operations: case mapping is
 * ASCII only and every separator or line boundary is one byte. `get` writes the
 * byte through `out` and returns 1 for a hit, 0 for an out-of-range index.
 * `index_of` returns the first matching index or -1; `contains`, `starts_with`
 * and `ends_with` are the same content search in a different shape. The trim
 * and case helpers and `replace`/`repeat` return a fresh owned string, so the
 * caller releases it. `split` and `lines` are declared after `yashy_slice`
 * because they fill a slice header. */
long long yashy_str_get(const yashy_str *s, long long index, long long *out);
long long yashy_str_index_of(const yashy_str *s, const yashy_str *needle);
int yashy_str_contains(const yashy_str *s, const yashy_str *needle);
int yashy_str_starts_with(const yashy_str *s, const yashy_str *prefix);
int yashy_str_ends_with(const yashy_str *s, const yashy_str *suffix);
yashy_str *yashy_str_trim(const yashy_str *s);
yashy_str *yashy_str_trim_start(const yashy_str *s);
yashy_str *yashy_str_trim_end(const yashy_str *s);
yashy_str *yashy_str_to_upper(const yashy_str *s);
yashy_str *yashy_str_to_lower(const yashy_str *s);
yashy_str *yashy_str_replace(const yashy_str *s, const yashy_str *old,
                             const yashy_str *new_text);
yashy_str *yashy_str_repeat(const yashy_str *s, long long count);

/* Content hash used by the map runtime for `string` keys (FNV-1a). A null
 * string hashes like the empty string; generated code never calls this. */
unsigned long long yashy_str_hash(const yashy_str *s);

/* The C boundary (spec §8.1). `yashy_str_cstr` returns a fresh, owned,
 * NUL-terminated copy of the bytes, allocated with `yashy_alloc` so the caller
 * frees it with `yashy_free`. `yashy_str_ptr` returns the string's own data
 * pointer and transfers nothing: it is only for an `unsafe` call, which tells
 * the compiler C may keep the pointer after returning.
 *
 *     declare i8* @yashy_str_cstr(i8*)
 *     declare i8* @yashy_str_ptr(i8*)
 */
char *yashy_str_cstr(const yashy_str *s);
const char *yashy_str_ptr(const yashy_str *s);

/* ---- Capability handle ----------------------------------------------------
 *
 * A manifest that declares `[capabilities]` makes generated code call
 * `yashy_capability_init` once at entry with the resolved grants as a
 * comma-separated string. Before init the handle is permissive; after it only
 * named capabilities are granted. `yashy_capability_has` answers whether one
 * is granted, and `yashy_capability_deny` stops the process with a
 * deterministic message naming the capability.
 */
void yashy_capability_init(const char *grants_csv);
int yashy_capability_has(const char *name);
void yashy_capability_deny(const char *name);

/* Reads one line from standard input without its terminator, as a string the
 * caller *owns* (refcount 1). At end of input it returns NULL, which the
 * compiler turns into `None`; an empty line returns an empty string, so the two
 * are different answers. The parsers answer 1 and write the number through
 * `out` when the whole text is a number, and 0 otherwise (a malformed string
 * and an overflow are both 0). */
yashy_str *yashy_read_line(void);
long long yashy_parse_i64(const yashy_str *s, long long *out);
long long yashy_parse_f64(const yashy_str *s, double *out);

/* ---- Files and the environment ----------------------------------------
 *
 * `yashy_read_file` answers 0 and writes the file's bytes as an owned string
 * through `out`, or `1 + variant_index` on failure. `yashy_write_file` writes
 * exactly `len` bytes and answers the same tag. `yashy_getenv` answers 1 and
 * writes the value as an owned string when the name is set (an empty variable
 * is set), and 0 when it is not. Every `yashy_str*` these hand back is owned:
 * release it. */
long long yashy_read_file(const char *path, yashy_str **out);
long long yashy_write_file(const char *path, const char *bytes, long long len);
int yashy_mkdir(const char *path);
int yashy_getenv(const char *name, yashy_str **out);

/* Reference counting. `yashy_str_retain` adds one to the count and returns its
 * argument; `yashy_str_release` drops one and frees the string when the count
 * reaches zero. A static string (refcount -1, a literal) is never freed, so
 * both are no-ops on one -- which is what lets a binding keep a literal as
 * cheaply as it keeps a built string. */
yashy_str *yashy_str_retain(yashy_str *s);
void yashy_str_release(yashy_str *s);

/* The atomic pair, for a string that can be shared with a spawned thread.
 * Same contract as the plain pair; the count is updated with atomic
 * operations, so concurrent retains and releases neither lose an update nor
 * free the bytes while another thread still holds a reference. */
yashy_str *yashy_str_retain_atomic(yashy_str *s);
void yashy_str_release_atomic(yashy_str *s);

/* The current reference count: 1 for a live owned string, -1 for a static
 * literal, 0 for NULL. For the runtime's own concurrency test. */
long long yashy_str_refcount(const yashy_str *s);

/* ---- TCP sockets -------------------------------------------------------
 *
 * The `net` package's C contract. A descriptor is an opaque non-negative
 * integer owned by the caller. `listen`, `accept` and `connect` answer a
 * descriptor or `-1`. `read` answers the number of bytes copied, `0` for a
 * clean EOF after the peer closed, and `-1` for an error. `write` sends the
 * requested bytes and answers their count, or `-1`. `close` never reports
 * failure: it is safe on an invalid descriptor and is a no-op there. */
int64_t yashy_tcp_listen(const char *host, int64_t port);
int64_t yashy_tcp_accept(int64_t listener);
int64_t yashy_tcp_connect(const char *host, int64_t port);
int64_t yashy_tcp_read(int64_t fd, uint8_t *buf, int64_t len);
int64_t yashy_tcp_write(int64_t fd, const uint8_t *buf, int64_t len);
/* Reads once and returns an owned string whose first byte is a status tag:
 * `0` for a clean EOF, `1` followed by the received bytes, or `2` for an
 * error. This is the string half of the contract used by `net.ya`. */
yashy_str *yashy_tcp_read_str(int64_t fd, int64_t max);
void yashy_tcp_close(int64_t fd);
int64_t yashy_tcp_set_timeout(int64_t fd, int64_t millis);

/* ---- Slices ----
 *
 *     declare void @yashy_slice_reserve({ i8*, i64, i64 }*, i64, i64)
 *     declare void @yashy_slice_push({ i8*, i64, i64 }*, i8*, i64)
 *     declare void @yashy_slice_free({ i8*, i64, i64 }*)
 *
 * A slice value is three words -- data pointer, length, capacity -- and the
 * generated header has exactly the layout of `yashy_slice`. The header is
 * passed by pointer because `push` may reallocate the backing array and must
 * update the length and capacity in the caller's binding. `element_size` is the
 * element's stride in bytes; it is a compile-time constant at every call site.
 *
 * `reserve` ensures room for at least `cap` elements, keeping the elements
 * already stored and the length unchanged, so a loop that knows its result
 * length pays for one allocation instead of the doubling sequence. It is a
 * no-op when the capacity already covers `cap`, and it leaves the slice
 * untouched when the size overflows or the allocation fails; a header with a
 * capacity but no bytes is repaired by `push`.
 *
 * `push` grows from 0 to 4 elements and then doubles, resizing the block with
 * `yashy_realloc`, so a slice owns exactly one live block at a time (which
 * keeps the leak report meaningful) and a grow the allocator can extend in
 * place copies nothing. `yashy_slice_free` releases that block and zeroes the
 * header; a null data pointer is fine.
 *
 * Neither function reports an allocation failure: the runtime has no way to
 * return one from `push`, and `yashy_alloc` already yields NULL. A failed push
 * leaves the slice unchanged, which is the only state a caller could observe. */
typedef struct yashy_slice {
    void *data;
    long long len;
    long long cap;
} yashy_slice;
void yashy_slice_reserve(yashy_slice *slice, long long cap, long long element_size);
void yashy_slice_push(yashy_slice *slice, const void *element, long long element_size);
void yashy_slice_free(yashy_slice *slice);

/* ---- Platform (phase 12, Task 10) ----------------------------------------
 *
 * Every function answers with a value: `0` on success, `-1` on failure.
 * String results are freshly allocated and owned by the caller. The take on
 * recorded values (a directory's iterator order, mtime granularity) is
 * documented in the Yashy modules rather than papered over here. */
long long yashy_monotonic_ns(void);
int yashy_platform_id(void);
int yashy_arch_id(void);
/* Dynamic loading (phase 12, Task 7). The loader is reachable only with the
 * `ffi` capability, and a sandboxed program may name only a library inside its
 * read allowlist. A handle and a symbol are opaque integers; 0 means failure
 * and `yashy_dl_error` is the owned reason. */
long long yashy_dlopen(const char *path);
long long yashy_dlsym(long long handle, const char *name);
int yashy_dlclose(long long handle);
yashy_str *yashy_dl_error(void);
long long yashy_pid(void);
long long yashy_now_unix_ns(void);
long long yashy_random_i64(void);
/* The UTC offset in seconds for a named zone at a Unix instant. The answer is
 * written to `*offset_out` and the return is 1 on a hit, 0 for an unknown zone. */
int yashy_zone_offset(const yashy_str *name, int64_t at_unix,
                      int64_t *offset_out);
/* Network error and deadline support. The error code is thread-local and is
 * cleared by a successful operation or by reading it. */
int yashy_net_last_error(void);
void yashy_tcp_cancel(int64_t fd);
int64_t yashy_net_set_deadline(int64_t fd, int64_t at_unix_ms);
int64_t yashy_unix_listen(const char *path);
int64_t yashy_unix_accept(int64_t listener);
int64_t yashy_unix_connect(const char *path);
int64_t yashy_udp_open(const char *host, int64_t port, int passive);
int64_t yashy_udp_send(int64_t fd, const uint8_t *buf, int64_t len);
yashy_str *yashy_udp_recv_str(int64_t fd, int64_t max);
yashy_str *yashy_dns_resolve(const char *host, int64_t port);
/* Reference-counted scalar cells (rc, arc). A handle is a table slot + 1; 0
 * means "no cell". `atomic` selects the Arc discipline. A weak reference
 * keeps the cell alive without keeping the value alive. */
long long yashy_rc_new(long long value, int atomic);
long long yashy_rc_clone(long long handle);
void yashy_rc_release(long long handle);
int yashy_rc_get(long long handle, long long *out);
long long yashy_rc_strong(long long handle);
long long yashy_rc_weak(long long handle);
long long yashy_weak_new(long long handle);
int yashy_weak_upgrade(long long handle, long long *out);
void yashy_weak_release(long long handle);

int yashy_is_tty(int fd);
yashy_str *yashy_env_join(void);
int yashy_env_set(const char *name, const char *value);
int yashy_env_unset(const char *name);
yashy_str *yashy_fs_listdir_join(const char *path);
yashy_str *yashy_fs_listdir_record(const char *path);
yashy_str *yashy_fs_metadata_record(const char *path);
int yashy_fs_stat(const char *path, long long *size, int *is_dir, long long *modified_unix);
long long yashy_fs_stat_size(const char *path);
int yashy_fs_stat_is_dir(const char *path);
long long yashy_fs_stat_modified(const char *path);
int yashy_remove_file(const char *path);
int yashy_remove_dir(const char *path);
int yashy_rename(const char *old_path, const char *new_path);
int yashy_copy(const char *src, const char *dst);
int yashy_entropy(uint8_t *bytes, long long len);
/* One child to completion; newline-separated argv/env records, `cwd` of ""
 * inherits. `*out` receives the captured stdout, `*exit_code` the status,
 * and `*pid_out` the child id. Argv only, never a shell. */
int yashy_spawn(const char *argv_text, const char *cwd, const char *env_text, yashy_str **out,
                long long *exit_code, long long *pid_out);
yashy_str *yashy_spawn_record(const char *argv_text, const char *cwd, const char *env_text);
yashy_str *yashy_stdin_record(void);

/* ---- Byte buffers ------------------------------------------------------
 *
 * `yashy_alloc_bytes(size)` is `yashy_alloc(size, 1)` for a `*mut char`.
 *
 * `yashy_read_bytes(path, out)` reads a file into a slice header written to
 * `out`; `yashy_write_bytes(path, bytes, len)` writes exactly `len` bytes.
 * Both return `0` on success or `1 + variant_index` of `io.Error` on failure
 * (the variants are `NotFound`, `PermissionDenied`, `AlreadyExists`,
 * `NotAFile`, `Other`, in that order), so an empty file and a missing file are
 * distinguishable. */
void *yashy_alloc_bytes(long long size);
long long yashy_read_bytes(const char *path, yashy_slice *out);
long long yashy_write_bytes(const char *path, const char *bytes, long long len);

/* Frees a `[]string`: each element is an `yashy_str*` the slice owns, so every
 * handle is released before the backing array is. A static string is left
 * alone by `yashy_str_release`, and a null slice is a no-op. The header is
 * zeroed, like `yashy_slice_free`. */
void yashy_slice_free_strings(yashy_slice *slice);

/* ---- Program arguments, working directory, clock ----------------------
 *
 * The entry point hands the process's vector to `yashy_args_init` once. The
 * runtime stores it; it owns nothing. `yashy_args_slice` fills a fresh
 * `[]string` with *owned* copies of `argv[1..argc]` -- the executable path is
 * deliberately excluded, so element 0 is the first user argument. Free the
 * result with `yashy_slice_free_strings`. A failed push releases the piece it
 * could not append, so the result is never a leak.
 *
 * `yashy_getcwd` answers 0 and writes the current directory as an owned string
 * through `out`, or `1 + variant_index` on failure -- the same tag
 * `yashy_read_file` uses. It is UTF-8 on every target.
 *
 * `yashy_now_ms` is milliseconds since the Unix epoch from the wall clock: it
 * can go backwards if the system clock is adjusted. `yashy_sleep_ms` blocks for
 * at least `ms` milliseconds; a value <= 0 is a no-op. */
void yashy_args_init(int argc, char **argv);
void yashy_args_slice(yashy_slice *out);
long long yashy_getcwd(yashy_str **out);
long long yashy_now_ms(void);
void yashy_sleep_ms(long long ms);

/* String split and line splitting. Both fill a fresh `[]string`: every piece is
 * a new owned string, so `yashy_slice_free_strings` releases the whole result.
 * An empty separator makes `split` return the source as one piece. `lines`
 * splits on `\n`, strips one trailing `\r`, and omits the empty element after a
 * trailing newline. */
void yashy_str_split(yashy_slice *out, const yashy_str *s,
                     const yashy_str *separator);
void yashy_str_lines(yashy_slice *out, const yashy_str *s);

/* The unchecked half of `yashy_slice_get`.
 *
 * Licence: a bounds proof. The caller must already know that `slice` and
 * `slice->data` are non-null, that `element_size > 0`, and that
 * `0 <= index < slice->len`. In generated code that proof is the verifier's
 * `ObligationKind::Bounds` obligation on the index expression: the verifier
 * records the obligation, `ProofFacts` keeps the established ones, and
 * `yashy-codegen` consults `Module::is_proven` for the index's span before it
 * emits the inline load. Nothing else licenses this entry point, and an index
 * the verifier did not prove keeps calling `yashy_slice_get`, which answers
 * `None` instead of reading out of range. The non-null half of the licence
 * follows from the same proof: a header with `len > 0` always has a data
 * pointer, because the runtime allocates before it stores a length.
 *
 * This is the copy the checked version performs once its guards pass, so the
 * two entry points cannot disagree about what reading an element means. It is
 * `static inline` because the runtime is compiled with the generated program:
 * a C caller gets the body, and an IR caller gets the same load emitted
 * directly (there is no external symbol to call). */
static YASHY_ALWAYS_INLINE void yashy_slice_get_unchecked(
    const yashy_slice *slice, long long index, void *out, long long element_size) {
    memcpy(out, (const char *)slice->data + (size_t)(index * element_size),
           (size_t)element_size);
}

/* `yashy_slice_get` copies the element at `index` into `out` and returns 1, or
 * returns 0 and leaves `out` untouched when `index` is negative or at least
 * `len`. `yashy_slice_pop` is the same for the last element, after decrementing
 * `len`; an empty slice returns 0. `yashy_slice_set` copies `element` over the
 * element at `index` and returns 1, or returns 0 and leaves the slice unchanged
 * when the index is out of range. All three take the stride so the runtime stays
 * independent of the element type. A null slice is a miss, not a crash.
 *
 * Indexing is how the language reads a slice, and it never traps: the 0/1
 * answer becomes an `Option`, so "out of range" is a value rather than a
 * process ending. `set` is the same rule with a `bool` answer. */
long long yashy_slice_get(yashy_slice *slice, long long index, void *out, long long element_size);
long long yashy_slice_pop(yashy_slice *slice, void *out, long long element_size);
long long yashy_slice_set(yashy_slice *slice, long long index, const void *element,
                          long long element_size);

/* `yashy_slice_insert` accepts `0..=len` and shifts the tail right, growing
 * through the same path as `push`. `yashy_slice_remove` accepts `0..len` and
 * shifts the tail left after copying the removed element into `out`. Both
 * return 1 on success and 0, leaving the array unchanged, for a bad index or a
 * failed grow. `clear` sets the length to zero but keeps the backing array and
 * its capacity; the `_strings` variant releases each owned handle first.
 * `reverse` swaps bytes and needs only the stride. `sort_i64` sorts in place
 * and is the only ordering entry point in this phase. */
long long yashy_slice_insert(yashy_slice *slice, long long index, const void *element,
                             long long element_size);
long long yashy_slice_remove(yashy_slice *slice, long long index, void *out,
                             long long element_size);
void yashy_slice_clear(yashy_slice *slice);
void yashy_slice_clear_strings(yashy_slice *slice);
void yashy_slice_reverse(yashy_slice *slice, long long element_size);
void yashy_slice_sort_i64(yashy_slice *slice);

/* `yashy_slice_index_of_*` returns the first matching index or -1. The type is
 * part of the entry point because equality is not one operation: `f64` compares
 * numerically, `bool` compares the stored byte, and `string` compares contents.
 * `yashy_slice_extend` appends every element of `other` and then frees `other`;
 * the `_strings` variant retains each appended handle first. `yashy_slice_slice`
 * copies the clamped `start..end` range into a fresh array; the `_strings`
 * variant retains each copied handle. The result owns its backing array, and an
 * allocation failure yields the empty slice. */
long long yashy_slice_index_of_i64(yashy_slice *slice, long long value);
long long yashy_slice_index_of_f64(yashy_slice *slice, double value);
long long yashy_slice_index_of_bool(yashy_slice *slice, long long value);
long long yashy_slice_index_of_char(yashy_slice *slice, long long value);
long long yashy_slice_index_of_string(yashy_slice *slice, const yashy_str *value);
void yashy_slice_extend(yashy_slice *slice, yashy_slice *other,
                        long long element_size);
void yashy_slice_extend_strings(yashy_slice *slice, yashy_slice *other);
void yashy_slice_slice(yashy_slice *out, yashy_slice *source, long long start,
                       long long end, long long element_size);
void yashy_slice_slice_strings(yashy_slice *out, yashy_slice *source,
                               long long start, long long end);

/* ---- Maps ----
 *
 *     declare i8* @yashy_map_new(i64, i64, i64, i64)
 *     declare void @yashy_map_free(i8*)
 *     declare void @yashy_map_insert(i8*, ptr, ptr)
 *     declare i64 @yashy_map_get(i8*, ptr, ptr)
 *     declare i64 @yashy_map_remove(i8*, ptr, ptr)
 *     declare i64 @yashy_map_len(i8*)
 *     declare i64 @yashy_map_contains_key(i8*, ptr)
 *     declare void @yashy_map_keys({ i8*, i64, i64 }*, i8*)
 *     declare void @yashy_map_values({ i8*, i64, i64 }*, i8*)
 *
 * A map value is an opaque pointer to an open-addressing table. `map_new`
 * records the *key kind* once -- 0 = `i64`, 1 = `bool`, 2 = `string` -- and
 * the *value kind* -- 0 = plain bytes, 1 = `Mutex`, 2 = `Channel`,
 * 3 = pointer, 7 = `Task`, 4/5/6/8 = `Option` of those -- plus the two element strides,
 * and every later call is just the table, a key slot and a value slot. The
 * table allocates its arrays on the first insert. Overwriting an existing
 * key releases the old value when the value kind names a handle, so a
 * handle-valued map cannot leak through overwrite; `yashy_map_free`
 * releases string keys and the arrays but never values (free live values
 * through copies first, as with slice elements).
 *
 * `yashy_map_insert` copies the key and the value. A `string` key is a handle:
 * the table retains it, so the map owns its own reference and the caller's
 * binding is untouched. Overwriting an existing key keeps the stored key (and
 * its reference) and replaces only the value. `yashy_map_remove` copies the
 * value out, releases a stored string key, and leaves a tombstone so probing
 * stays correct; `yashy_map_free` releases every string key and every array.
 *
 * `get` and `remove` return 1 with the value in `out`, or 0 and leave `out`
 * alone. The caller always zeroes `out` first, so the bytes behind a 0 are
 * defined even though they must not be read.
 *
 * `insert` reports nothing, like `push`: on a failed allocation the table is
 * left unchanged, which is the only state the caller could observe.
 *
 * `yashy_map_contains_key` answers 1 or 0 without copying the value out.
 * `yashy_map_keys` and `yashy_map_values` fill a fresh slice header, in the
 * order the table holds its entries -- which is the table's own order, not
 * the order the keys were inserted in. The key array owns a reference of its
 * own for every `string` key it copies, so the map can be freed without
 * pulling the strings out from under the array. The value array owns nothing:
 * a plain map value is always a number or a `bool`; a handle value is one
 * copied handle, owned by whoever frees it through a copy. */
typedef struct yashy_map yashy_map;
yashy_map *yashy_map_new(long long key_kind, long long key_size,
                         long long value_kind, long long value_size);
void yashy_map_free(yashy_map *map);
void yashy_map_insert(yashy_map *map, const void *key, const void *value);
long long yashy_map_get(const yashy_map *map, const void *key, void *out);
/* Internal: the table half of `yashy_map_get`, reached only after the null
 * guards below. Not part of the generated-code contract. */
long long yashy_map_get_probe(const yashy_map *map, const void *key, void *out);

/* The fast half of `yashy_map_get`: a call that cannot hit is answered without
 * entering the table.
 *
 * Licence: the null checks, and nothing else. A map lookup has no verifier
 * proof behind it -- a miss is a value rather than a check, and the table is
 * opaque to generated code -- so an unchecked probe cannot be licensed the way
 * `yashy_slice_get_unchecked` is. The probe stays out of line; this removes the
 * repeated guards from `yashy_map_get`'s callers and from the checked wrapper. */
static YASHY_ALWAYS_INLINE long long yashy_map_get_fast(
    const yashy_map *map, const void *key, void *out) {
    if (map == NULL || key == NULL || out == NULL) {
        return 0;
    }
    return yashy_map_get_probe(map, key, out);
}

long long yashy_map_remove(yashy_map *map, const void *key, void *out);
long long yashy_map_len(const yashy_map *map);
long long yashy_map_contains_key(const yashy_map *map, const void *key);
void yashy_map_keys(yashy_slice *out, const yashy_map *map);
void yashy_map_values(yashy_slice *out, const yashy_map *map);

/* ---- Threads, mutexes and channels ------------------------------------
 *
 *     declare i32 @yashy_thread_spawn(i8*, i8*, i64)
 *     declare i32 @yashy_thread_join(i32)
 *     declare i8* @yashy_mutex_new()
 *     declare void @yashy_mutex_lock(i8*)
 *     declare void @yashy_mutex_unlock(i8*)
 *     declare void @yashy_mutex_free(i8*)
 *     declare i8* @yashy_chan_new(i64)
 *     declare i8 @yashy_chan_send(i8*, i8*, i64)
 *     declare i8 @yashy_chan_recv(i8*, i8*, i64)
 *     declare void @yashy_chan_close(i8*)
 *     declare void @yashy_chan_free(i8*)
 *
 * `yashy_thread_spawn` copies `arg_size` bytes of `arg` into storage the new
 * thread owns, because the spawning frame may be gone before the thread starts.
 * The entry receives a pointer to that copy and must not keep it after it
 * returns. The handle is a positive index, or 0 when the thread could not be
 * created; it must be joined exactly once, and joining waits for the body and
 * releases the copy. A second join of the same handle answers 1, as does a
 * handle that was never returned by `spawn`.
 *
 * A mutex and a channel are opaque handles. Freeing either while another thread
 * still holds, waits for, or sends on it is a use-after-free, exactly as it
 * would be for a string: the language's linear typing is what rules it out.
 *
 * A channel is a bounded queue of fixed-size slots. The slot size is fixed by
 * the first send or receive; a later call with a different size answers 0
 * instead of overwriting a slot, which can only mean the checker and the
 * runtime disagree. `send` blocks while the channel is full and answers 1 when
 * the slot was queued, 0 when the channel is closed. `recv` blocks while the
 * channel is empty and answers 1 when a slot was copied out; it answers 0 only
 * once the channel is closed *and* drained, so a close never discards a value
 * that was already sent. `try_recv` never blocks: it answers 0 immediately when
 * the ring is empty. `close` never blocks, wakes every waiter, and may be
 * called more than once. A capacity below 1 is treated as 1: a zero-capacity
 * rendezvous needs a handshake this ring does not model, and treating it as a
 * one-slot channel is the only answer that cannot deadlock.
 */
typedef struct yashy_mutex yashy_mutex;
typedef struct yashy_chan yashy_chan;

/* The C spelling of the entry point. Generated code passes the same pointer as
 * an `i8*`; a function pointer and an object pointer share one representation
 * on every target Yashy supports, so the two declarations are ABI-identical. */
typedef void (*yashy_thread_entry)(void *argument);
int yashy_thread_spawn(yashy_thread_entry entry, const void *arg, long long arg_size);
int yashy_thread_join(int handle);

yashy_mutex *yashy_mutex_new(void);
void yashy_mutex_lock(yashy_mutex *mutex);
void yashy_mutex_unlock(yashy_mutex *mutex);
void yashy_mutex_free(yashy_mutex *mutex);

/* Introspection, for the state dump and checkpoint tests: the
 * scheduler task id holding `mutex`, -1 when free, -2 when the holder
 * is not a scheduler task (or `mutex` is NULL). The OS lock, not this
 * number, is the exclusion. */
long long yashy_mutex_holder_id(yashy_mutex *mutex);

yashy_chan *yashy_chan_new(long long capacity);
char yashy_chan_send(yashy_chan *chan, const void *item, long long size);
char yashy_chan_recv(yashy_chan *chan, void *out_item, long long size);
char yashy_chan_try_recv(yashy_chan *chan, void *out_item, long long size);
void yashy_chan_close(yashy_chan *chan);
void yashy_chan_free(yashy_chan *chan);

/* ---- The executor ----
 *
 *     declare i8* @yashy_executor_default()
 *     declare i32 @yashy_task_spawn(i8*, i8*, i8*)
 *     declare i32 @yashy_task_poll(i8*, i8*, i8*)
 *     declare i32 @yashy_block_on(i8*, i8*, i8*)
 *     declare void @yashy_task_cancel(i8*, i8*, i8*)
 *     declare void @yashy_task_drop(i8*)
 *     declare i64 @yashy_executor_completed(i8*)
 *
 * One executor type with two modes: `yashy_executor_new(0)` runs polls
 * inline on the caller of `yashy_block_on`, and `yashy_executor_new(n)`
 * runs spawned tasks on n workers. Generated code uses the process-wide
 * default executor (`yashy_executor_default`, single-threaded), so a
 * program never spells an executor value.
 *
 * A task is a frame pointer plus a poll function `void *(*)(void *)`. The
 * poll function returns the frame when the task is ready and NULL while it
 * is pending. Frames are `yashy_alloc` blocks. A spawned task's frame belongs
 * to the scope it was spawned into: the generated `await` reads the result
 * and hands the frame back with `yashy_task_release`, which marks the scope's
 * slot done and frees the frame, so the scope's join skips it. A frame of a
 * directly called `async fn` has no slot and is freed the same way. A child
 * nobody awaits stays live until the join frees it.
 */
typedef struct yashy_executor yashy_executor;
typedef struct yashy_scope yashy_scope;
typedef void *(*yashy_poll_fn)(void *frame);

yashy_executor *yashy_executor_new(int threads);
void yashy_executor_free(yashy_executor *executor);
yashy_executor *yashy_executor_default(void);
int yashy_task_spawn(yashy_executor *executor, yashy_poll_fn poll, void *frame);
int yashy_task_poll(yashy_executor *executor, yashy_poll_fn poll, void *frame);
int yashy_block_on(yashy_executor *executor, yashy_poll_fn poll, void *frame);
void yashy_task_cancel(yashy_executor *executor, yashy_poll_fn poll, void *frame);
void yashy_task_drop(void *frame);
void yashy_task_release(yashy_executor *executor, void *frame);
long long yashy_executor_completed(yashy_executor *executor);

/* Task-aware debugging (phase 10 task 7).
 *
 *     declare void @yashy_tasks_dump()
 *
 * `yashy_tasks_dump` prints the executor's live tasks to standard error, one
 * line per task, sorted by task id:
 *
 *     tasks: 2
 *     task 1 main_task resume=0 state=running
 *     task 2 blocked_on_channel resume=0 state=pending
 *
 * The name is the frame's fifth header word (byte offset 32), a NUL-
 * terminated string the async factory wrote; hand-made frames report
 * `<unknown>`. `resume` is the frame's first header word, the resume
 * index the poll dispatches on. Not part of the generated-code contract:
 * generated code never calls it. */
void yashy_tasks_dump(void);

/* Structured concurrency: `scope` lowers to "create child scope; run body;
 * join-or-cancel every child in reverse spawn order; free the scope". A child
 * is any task spawned while the scope is active. Join polls each child until
 * ready; a child that stays pending is cancelled (frame freed). */
yashy_scope *yashy_scope_create(yashy_executor *executor);
void yashy_scope_join_or_cancel(yashy_scope *scope);
void yashy_scope_free(yashy_scope *scope);

/* ---- Diagnostics ----
 *
 *     declare void @yashy_panic(i8*, i8*, i64, i64)
 *
 * Writes `<file>:<line>:<column>: panic: <message>` to standard error and ends
 * the process with a failure status. It never returns, so generated IR puts
 * `unreachable` after the call: nothing in a function that panics can be
 * reached.
 *
 * It does not unwind, so a `defer` body does not run before a panic yet. The
 * diagnostics section of runtime.c is where that limitation and its replacement
 * are written down. */
void yashy_panic(const yashy_str *message, const yashy_str *file, long long line, long long column);

/* ---- Exiting ----
 *
 *     declare void @yashy_exit(i64)
 *
 * Ends the process with `code` as its exit status, after flushing both streams.
 * This is what `os.exit(code)` lowers to; it never returns, so generated IR puts
 * `unreachable` after the call. An `i64` rather than the `i32` the operating
 * system reads because `i64` is the only integer Yashy has; the cast happens
 * here, once. */
void yashy_exit(long long code);

/* ---- Arithmetic faults ----
 *
 *     declare void @yashy_panic_overflow(i8*, i64, i64, i8*, i64, i64)
 *     declare void @yashy_panic_division(i8*, i64, i64, i8*, i64, i64)
 *
 * The two ways a checked integer operation stops a program: `op` is its symbol
 * (`+`, `-`, `*`, `/`, `%`), `lhs` and `rhs` are the operands, and the rest is
 * the position the checker resolved. Generated code branches here when the check
 * fails, so neither returns and both are followed by `unreachable`.
 *
 * `yashy_panic_division` names the fault from the operands: a zero divisor is
 * `division by zero`, and `INT64_MIN / -1` -- the only other division that has no
 * answer in an `i64` -- is an `integer overflow`.
 *
 * `-i64::MIN` reports through `yashy_panic_overflow` with `0` as the left operand
 * and `-` as the symbol, because that is what negation is. */
void yashy_panic_overflow(
    const yashy_str *op,
    long long lhs,
    long long rhs,
    const yashy_str *file,
    long long line,
    long long column
);
void yashy_panic_division(
    const yashy_str *op,
    long long lhs,
    long long rhs,
    const yashy_str *file,
    long long line,
    long long column
);

/*     declare void @yashy_panic_shift(i8*, i64, i64, i8*, i64, i64)
 *
 * The third way a checked integer operation stops a program: a shift count that
 * is not in `0..bits` for the shifted type. `type_name` is the type's spelling
 * (`int`, `u8`, `usize`), `count` is the offending count, `bits` is the type's
 * width, and the rest is the position the checker resolved. A negative count
 * reads as a huge unsigned number in the generated comparison and arrives here
 * too. Never returns; generated code follows it with `unreachable`. */
void yashy_panic_shift(
    const yashy_str *type_name,
    long long count,
    long long bits,
    const yashy_str *file,
    long long line,
    long long column
);

#ifdef __cplusplus
}
#endif

#endif /* YASHY_RUNTIME_H */
