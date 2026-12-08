//! The Yashy runtime.
//!
//! The runtime itself is `runtime.c`, compiled by this crate's `build.rs` and
//! linked into every dependent binary. This module re-declares its entry points
//! so Rust code — tests today, the driver tomorrow — can call them, and so the
//! signatures are checked in one place instead of drifting from the header.
//!
//! These declarations are the same contract the code generator emits IR
//! against, and they are frozen:
//!
//! ```text
//! void yashy_print_str(yashy_str*);  // a string value, NO trailing newline
//! void yashy_print_i64(i64);         // decimal
//! void yashy_print_f64(double);      // %.17g
//! ```
//!
//! None of them writes a newline. A program prints one explicitly, as the
//! `print("\n")` calls in the plan's examples do.

use std::ffi::{c_char, c_double, c_int, c_longlong, c_uchar, c_uint, c_void};

/// The runtime's refcounted string value, as C lays it out:
/// `struct yashy_str { long long refcount; long long len; long long cap; char *data; }`.
///
/// Rust tests build one of these to hand a string to the runtime the same way
/// the generated IR does — a pointer to the header, with the bytes reachable
/// through `data`. A `refcount` of `-1` is a *static* string: the runtime never
/// frees it, which is what a literal is.
#[repr(C)]
pub struct YashyStr {
    /// 1 when owned, -1 when static (never freed).
    pub refcount: c_longlong,
    /// Byte length, excluding the NUL.
    pub len: c_longlong,
    /// Allocated capacity, excluding the NUL. A short string keeps its bytes in
    /// `inline_bytes` and reports `YASHY_STR_INLINE_CAP` here.
    pub cap: c_longlong,
    /// NUL-terminated bytes. Points at `inline_bytes` for a short string.
    pub data: *mut c_char,
    /// Storage a short string's `data` points into. The C header is 56 bytes;
    /// keeping the field here makes `size_of::<YashyStr>()` agree with it.
    pub inline_bytes: [c_char; 24],
}

/// The `cap` marker for a string whose bytes live in `inline_bytes`.
pub const YASHY_STR_INLINE: c_longlong = -2;

impl YashyStr {
    /// The string's bytes.
    ///
    /// An inline string keeps them in the header, so the raw `data` field is
    /// only meaningful for heap and static strings. Tests read through this,
    /// which is what keeps them independent of where the bytes live.
    pub fn bytes(&self) -> *const c_char {
        if self.cap == YASHY_STR_INLINE {
            self.inline_bytes.as_ptr()
        } else {
            self.data
        }
    }
}

/// The runtime's C source, embedded so the driver can hand it to the linker
/// without knowing where this crate was built.
///
/// The driver links freshly generated IR, not a Rust binary, so it cannot rely
/// on `cargo`'s link line. Embedding the text means the runtime a compiled
/// Yashy program links against is exactly the one the print tests exercise,
/// with no library search path to get wrong and no stale archive to be tricked
/// by.
pub const RUNTIME_C_SOURCE: &str = include_str!("../runtime.c");

/// The map runtime, a separate translation unit that includes the same header.
pub const HASHMAP_C_SOURCE: &str = include_str!("../hashmap.c");

/// The executor runtime, a separate translation unit that includes the same
/// header.
pub const EXECUTOR_C_SOURCE: &str = include_str!("executor.c");

/// The network runtime, a separate translation unit that includes the same
/// header.
pub const NET_C_SOURCE: &str = include_str!("net.c");

/// The platform runtime (phase 12, Task 10): environment, filesystem metadata,
/// directory iteration, entropy, the monotonic clock, tty detection, and
/// process spawn. A separate translation unit like `net.c`.
pub const PLATFORM_C_SOURCE: &str = include_str!("platform.c");

/// The deterministic cooperative scheduler (phase 10, Task 6): single-threaded
/// fibers with a recorded wake order and a virtual clock, used when
/// `YASHY_DETERMINISTIC=1`. A separate translation unit like `net.c`.
pub const SCHED_C_SOURCE: &str = include_str!("sched.c");

/// The startup accounting source (phase 11A, Task 6): constructor and exit
/// handler that time the runtime's own entry work when `YASHY_STARTUP=1`.
pub const STARTUP_C_SOURCE: &str = include_str!("startup.c");

/// The scheduler's header, embedded so the driver writes it beside `sched.c`;
/// `runtime.c` includes it by its short name.
pub const SCHED_HEADER: &str = include_str!("../include/yashy_sched.h");

/// The untracked half of the allocation interface: the only translation unit
/// that calls libc's allocator. Every other runtime source goes through
/// `yashy_alloc`/`yashy_free` (program-owned blocks) or `yashy_os_*` (C-local
/// buffers), which is what `yashyc audit --alloc` proves.
pub const ALLOC_INTERFACE_C_SOURCE: &str = include_str!("alloc_interface.c");

/// The header [`RUNTIME_C_SOURCE`] includes, embedded for the same reason.
pub const RUNTIME_HEADER: &str = include_str!("../include/yashy_runtime.h");

/// The generated Unicode tables `runtime.c` includes as `src/grapheme_data.h`.
///
/// The driver writes the runtime sources into the build directory before
/// compiling them, so the header has to travel with the `.c` files. Leaving it
/// behind works only while a cached object exists; the first cache miss would
/// fail with a missing include.
pub const GRAPHEME_DATA_HEADER: &str = include_str!("../src/grapheme_data.h");

/// The header's file name, which `runtime.c`'s `#include` has to match.
pub const RUNTIME_HEADER_NAME: &str = "yashy_runtime.h";

/// The path `runtime.c` includes the Unicode tables at, relative to the build
/// directory the driver writes the runtime into.
pub const GRAPHEME_DATA_HEADER_PATH: &str = "src/grapheme_data.h";

/// The generated Unicode case-fold and display-width tables, written beside
/// the runtime sources by the driver like `GRAPHEME_DATA_HEADER`.
pub const UNICODE_DATA_HEADER: &str = include_str!("../src/unicode_data.h");

/// The path `runtime.c` includes the case-fold/width tables at.
pub const UNICODE_DATA_HEADER_PATH: &str = "src/unicode_data.h";

/// The pinned Unicode release the vendored tables were generated from.
pub const UNICODE_VERSION: &str = "18.0.0";

/// The generated time-zone transition table compiled into the runtime.
pub const ZONE_DATA_HEADER: &str = include_str!("../src/zone_data.h");

/// The path `platform.c` includes the transition table at.
pub const ZONE_DATA_HEADER_PATH: &str = "src/zone_data.h";

/// The pinned tzdata release `ZONE_DATA_HEADER` was generated from.
pub const ZONE_VERSION: &str = "2026c";

/// The source file's file name, used when the driver writes it to disk.
pub const RUNTIME_SOURCE_NAME: &str = "runtime.c";

/// The map source's file name, used when the driver writes it to disk.
pub const HASHMAP_SOURCE_NAME: &str = "hashmap.c";

/// The allocation interface's file name, used when the driver writes it to disk.
pub const ALLOC_INTERFACE_SOURCE_NAME: &str = "alloc_interface.c";

/// The executor source's file name, used when the driver writes it to disk.
pub const EXECUTOR_SOURCE_NAME: &str = "executor.c";

/// The network source's file name, used when the driver writes it to disk.
pub const NET_SOURCE_NAME: &str = "net.c";

/// The platform source's file name, used when the driver writes it to disk.
pub const PLATFORM_SOURCE_NAME: &str = "platform.c";

/// The scheduler source's file name, used when the driver writes it to disk.
pub const SCHED_SOURCE_NAME: &str = "sched.c";

/// The startup accounting source's file name.
pub const STARTUP_SOURCE_NAME: &str = "startup.c";

/// The scheduler header's file name, written beside `sched.c`.
pub const SCHED_HEADER_NAME: &str = "yashy_sched.h";

// The IR says `i64`. If a target ever gave `long long` a different width, the
// generated IR and the compiled runtime would disagree silently, so refuse to
// build instead.
const _: () = assert!(std::mem::size_of::<c_longlong>() == std::mem::size_of::<i64>());

// Three separate blocks: an extern item cannot carry a doc comment, so the
// descriptions live on the items themselves.

unsafe extern "C" {
    /// Writes the NUL-terminated string to stdout. Nothing else, no newline.
    pub fn yashy_print_str(s: *const YashyStr);
}

unsafe extern "C" {
    /// Writes the NUL-terminated string to stdout, then a newline.
    pub fn yashy_print_line_str(s: *const YashyStr);
}

unsafe extern "C" {
    /// Writes the NUL-terminated string to stderr, then a newline.
    pub fn yashy_print_line_stderr(s: *const YashyStr);
}

unsafe extern "C" {
    /// Writes a decimal integer to stdout, no newline.
    pub fn yashy_print_i64(value: c_longlong);
}

unsafe extern "C" {
    /// Writes a double with `%.17g`, no newline — enough digits to round-trip.
    pub fn yashy_print_f64(value: c_double);
}

unsafe extern "C" {
    /// Creates one directory; answers 0 on success and -1 on failure.
    pub fn yashy_mkdir(path: *const c_char) -> c_int;
}

unsafe extern "C" {
    /// The number of live blocks the runtime's allocator has handed out.
    pub fn yashy_live_allocations_now() -> c_longlong;
}

// The memory half of the contract. The generated IR calls these by name; these
// declarations are what lets Rust tests exercise the same linked code.

unsafe extern "C" {
    /// Allocates `size` bytes aligned to `align`, or returns null. Every byte
    /// is zeroed: a safe allocation never exposes what malloc left behind.
    /// Free the result with [`yashy_free`] exactly once.
    pub fn yashy_alloc(size: c_longlong, align: c_longlong) -> *mut c_void;

    /// The unsafe spelling: the same block, but no zeroing. The checker only
    /// emits this call from an `unsafe` block; the caller must write before it
    /// reads, or the bytes are whatever the allocator handed over.
    pub fn yashy_alloc_uninit(size: c_longlong, align: c_longlong) -> *mut c_void;
}

unsafe extern "C" {
    /// Releases a block from [`yashy_alloc`]. Tolerates null.
    pub fn yashy_free(ptr: *mut c_void);
}

unsafe extern "C" {
    /// Resizes a block from [`yashy_alloc`] to `size` bytes, keeping the first
    /// `used` bytes. Returns the block's new address, which may be the old one,
    /// or null when the allocation fails and the old block is still valid.
    pub fn yashy_realloc(
        ptr: *mut c_void,
        used: c_longlong,
        size: c_longlong,
        align: c_longlong,
    ) -> *mut c_void;
}

unsafe extern "C" {
    /// Creates an arena. Free it with [`yashy_arena_free_all`]; individual
    /// allocations from it are never freed one at a time.
    pub fn yashy_arena_new() -> *mut c_void;
}

unsafe extern "C" {
    /// Hands out `size` bytes aligned to `align` from `arena`, or returns null.
    pub fn yashy_arena_alloc(
        arena: *mut c_void,
        size: c_longlong,
        align: c_longlong,
    ) -> *mut c_void;
}

unsafe extern "C" {
    /// Releases every block in `arena` and the arena header. Tolerates null.
    pub fn yashy_arena_free_all(arena: *mut c_void);
}

unsafe extern "C" {
    /// A new closure environment with `slot_count` captured values in a
    /// payload of `payload_size` bytes, and one reference. The captured
    /// values start `YASHY_ENV_HEADER_SIZE + slot_count * YASHY_ENV_SLOT_SIZE`
    /// bytes into the block. Null if the allocation fails.
    pub fn yashy_env_new(
        slot_count: c_longlong,
        payload_size: c_longlong,
        align: c_longlong,
    ) -> *mut c_void;
}

unsafe extern "C" {
    /// One more reference to `env`, and the environment itself. Null stays
    /// null.
    pub fn yashy_env_retain(env: *mut c_void) -> *mut c_void;
}

unsafe extern "C" {
    /// One fewer reference to `env`. When the last one goes, the captured
    /// strings are released and the block is freed. Null is left alone.
    pub fn yashy_env_release(env: *mut c_void);
}

/// The environment's header, as C lays it out: the reference count and the
/// number of captured values that need releasing.
///
/// This is also the IR shape the generated code writes, and the two sizes
/// below are the ones the runtime's header and the backend's `env` module
/// have to agree on.
pub const YASHY_ENV_HEADER_SIZE: usize = 16;

/// One entry of the environment's release table: what to release, and the
/// reference to release.
pub const YASHY_ENV_SLOT_SIZE: usize = 16;

/// The runtime's slice header, as C lays it out:
/// `struct yashy_slice { void *data; long long len; long long cap; }`.
///
/// This is also the IR shape `{ i8*, i64, i64 }`, so a Rust test can build a
/// header and drive the same `push`/`free` the generated code calls.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct YashySlice {
    /// The backing array, or null when empty.
    pub data: *mut c_void,
    /// Elements in use.
    pub len: c_longlong,
    /// Elements the allocation can hold before the next grow.
    pub cap: c_longlong,
}

unsafe extern "C" {
    /// Allocates room for `cap` elements up front. Leaves the slice untouched
    /// when the size overflows or the allocation fails.
    pub fn yashy_slice_reserve(slice: *mut YashySlice, cap: c_longlong, element_size: c_longlong);
}

unsafe extern "C" {
    /// Appends `element_size` bytes from `element` to `slice`, growing the
    /// backing array (from 0 to 4, then doubling) when it is full. A failed
    /// grow leaves the slice unchanged.
    pub fn yashy_slice_push(
        slice: *mut YashySlice,
        element: *const c_void,
        element_size: c_longlong,
    );
}

unsafe extern "C" {
    /// Releases `slice`'s backing array and zeroes the header. Tolerates null.
    pub fn yashy_slice_free(slice: *mut YashySlice);
}

unsafe extern "C" {
    /// Releases every `string` handle a `[]string` owns, then the array, and
    /// zeroes the header. Tolerates null; static strings are not freed.
    pub fn yashy_slice_free_strings(slice: *mut YashySlice);
}

unsafe extern "C" {
    /// Copies the element at `index` into `out` and returns 1, or returns 0
    /// when `index` is outside `[0, len)`.
    pub fn yashy_slice_get(
        slice: *mut YashySlice,
        index: c_longlong,
        out: *mut c_void,
        element_size: c_longlong,
    ) -> c_longlong;
}

unsafe extern "C" {
    /// Removes and copies the last element, returning 1, or returns 0 when the
    /// slice is empty.
    pub fn yashy_slice_pop(
        slice: *mut YashySlice,
        out: *mut c_void,
        element_size: c_longlong,
    ) -> c_longlong;
}

/// The map's table, opaque to Rust as it is to generated code.
///
/// The fields live in `hashmap.c`; a test only ever holds the pointer.
#[repr(C)]
pub struct YashyMap {
    _private: [u8; 0],
}

unsafe extern "C" {
    /// Creates an empty table. `key_kind` is 0 for `i64`, 1 for `bool`, 2 for
    /// `string`; `value_kind` is 0 plain, 1 `Mutex`, 2 `Channel`, 3 pointer,
    /// 4/5/6 `Option` of those. Nothing is allocated until the first insert.
    pub fn yashy_map_new(
        key_kind: c_longlong,
        key_size: c_longlong,
        value_kind: c_longlong,
        value_size: c_longlong,
    ) -> *mut YashyMap;
}

unsafe extern "C" {
    /// Frees the table, releasing every retained string key. Tolerates null.
    pub fn yashy_map_free(map: *mut YashyMap);
}

unsafe extern "C" {
    /// Copies `key` and `value` into the table, replacing the value when the key
    /// is already present. A string key is retained.
    pub fn yashy_map_insert(map: *mut YashyMap, key: *const c_void, value: *const c_void);
}

unsafe extern "C" {
    /// Copies the value for `key` into `out` and returns 1, or returns 0 when
    /// the key is missing.
    pub fn yashy_map_get(map: *const YashyMap, key: *const c_void, out: *mut c_void) -> c_longlong;
}

unsafe extern "C" {
    /// Copies the value for `key` into `out`, removes the entry, and returns 1;
    /// returns 0 when the key is missing.
    pub fn yashy_map_remove(map: *mut YashyMap, key: *const c_void, out: *mut c_void)
        -> c_longlong;
}

unsafe extern "C" {
    /// The number of live entries. Null is zero.
    pub fn yashy_map_len(map: *const YashyMap) -> c_longlong;
}

unsafe extern "C" {
    /// Answers 1 when `key` is in the table and 0 when it is not, without
    /// copying the value out.
    pub fn yashy_map_contains_key(map: *const YashyMap, key: *const c_void) -> c_longlong;
}

unsafe extern "C" {
    /// Fills a fresh slice with the table's keys, in the order the table holds
    /// them. A string key is retained, so the array owns a reference of its
    /// own.
    pub fn yashy_map_keys(out: *mut YashySlice, map: *const YashyMap);
}

unsafe extern "C" {
    /// Fills a fresh slice with the table's values, in the same order as
    /// `yashy_map_keys`. A map value is always a number or a `bool`, so the
    /// array owns nothing.
    pub fn yashy_map_values(out: *mut YashySlice, map: *const YashyMap);
}

// The string half of the contract. Generated code passes `%yashy_str` values;
// the runtime keeps its pointer API, so tests stage a value the same way the
// compiler does before calling these entry points.

unsafe extern "C" {
    /// Headers allocated by the pointer API. A by-value constructor never
    /// moves this counter, so a short string can be proven allocation-free.
    pub fn yashy_str_header_allocations_now() -> c_longlong;

    /// The same count for the calling thread, so a test stays stable while
    /// other test threads build strings.
    pub fn yashy_str_header_allocations_here() -> c_longlong;

    /// Release a reference held by a caller-owned value slot without freeing
    /// the header, which may live on the stack.
    pub fn yashy_str_release_value(s: *mut YashyStr);


    /// The atomic half of [`yashy_str_release_value`].
    pub fn yashy_str_release_value_atomic(s: *mut YashyStr);

    /// Build an integer string directly in `out`.
    pub fn yashy_str_from_i64_into(out: *mut YashyStr, value: c_longlong);
}

unsafe extern "C" {
    /// The byte length of `s`, not counting the NUL. Null is length zero.
    pub fn yashy_str_len(s: *const YashyStr) -> c_longlong;
}

unsafe extern "C" {
    /// The byte at `index`, or `0` when `index` is out of range. `0` is also
    /// the byte a NUL contributes, so callers that care about the difference
    /// must compare against [`yashy_str_len`] first.
    pub fn yashy_str_byte_at(s: *const YashyStr, index: c_longlong) -> c_longlong;
}

unsafe extern "C" {
    /// Full Unicode case folding: writes up to three folded code points to
    /// `out` and returns the count (0 when `cp` does not fold).
    pub fn yashy_ucd_case_fold(cp: c_uint, out: *mut c_uint) -> c_int;
    /// Display width in cells: 0 for controls, 2 for East Asian Wide/Full,
    /// 1 otherwise.
    pub fn yashy_ucd_width(cp: c_uint) -> c_int;
}

unsafe extern "C" {
    /// NFC normalization. The result is a fresh owned string.
    pub fn yashy_str_nfc(s: *const YashyStr) -> *mut YashyStr;
    /// NFD normalization. The result is a fresh owned string.
    pub fn yashy_str_nfd(s: *const YashyStr) -> *mut YashyStr;
    /// NFKC normalization. The result is a fresh owned string.
    pub fn yashy_str_nfkc(s: *const YashyStr) -> *mut YashyStr;
    /// NFKD normalization. The result is a fresh owned string.
    pub fn yashy_str_nfkd(s: *const YashyStr) -> *mut YashyStr;
    /// Full case folding of every code point. The result is owned.
    pub fn yashy_str_case_fold(s: *const YashyStr) -> *mut YashyStr;
    /// The display width of a string in terminal cells.
    pub fn yashy_str_display_width(s: *const YashyStr) -> c_longlong;
    /// Fixed-precision float text, with a '.' decimal separator in every locale.
    pub fn yashy_str_from_f64_prec(value: f64, precision: c_longlong) -> *mut YashyStr;
    /// Pad to a width in display cells. Align: 0 left, 1 right, 2 centre.
    pub fn yashy_str_pad(
        text: *const YashyStr,
        width: c_longlong,
        align: c_longlong,
        fill: *const YashyStr,
    ) -> *mut YashyStr;
    /// Round a float to an `int`: 0 truncate, 1 floor, 2 ceil, 3 round.
    pub fn yashy_f64_round_to(value: f64, mode: c_longlong) -> c_longlong;
}

unsafe extern "C" {
    /// The grapheme cluster count of `s` (UAX #29 extended segmentation).
    /// Null is zero.
    pub fn yashy_str_grapheme_count(s: *const YashyStr) -> c_longlong;
}

unsafe extern "C" {
    /// The cluster at grapheme `index` as a fresh owned string, or null when
    /// `index` is out of range.
    pub fn yashy_str_grapheme_at(s: *const YashyStr, index: c_longlong) -> *mut YashyStr;
}

unsafe extern "C" {
    /// The clusters in `[start, end)` as a fresh owned string, clamped to the
    /// string. A cluster is never split.
    pub fn yashy_str_grapheme_slice(
        s: *const YashyStr,
        start: c_longlong,
        end: c_longlong,
    ) -> *mut YashyStr;
}

unsafe extern "C" {
    /// A fresh owned string holding `a` followed by `b`. Neither operand is
    /// modified, and the result's refcount is 1: the caller owns it.
    pub fn yashy_str_concat(a: *const YashyStr, b: *const YashyStr) -> *mut YashyStr;
}

unsafe extern "C" {
    /// Appends `b` to `a`. When `a` is uniquely owned and has capacity it is
    /// extended in place and returned; otherwise a fresh string is built, `a`
    /// is released, and the new string is returned. The caller hands its
    /// reference to the result.
    pub fn yashy_str_append(a: *mut YashyStr, b: *const YashyStr) -> *mut YashyStr;
}

unsafe extern "C" {
    /// The by-value form of [`yashy_str_append`]: writes the result into `out`
    /// and consumes the caller's reference to `a`. Generated code uses this
    /// shape, so it must keep the in-place growth; a copy per call makes
    /// `s = s + piece` quadratic.
    pub fn yashy_str_append_into(out: *mut YashyStr, a: *const YashyStr, b: *const YashyStr);
}

unsafe extern "C" {
    /// The bytes in `[start, end)` as a fresh owned string. The range is
    /// clamped; an inverted range is empty and null is empty.
    pub fn yashy_str_slice(s: *const YashyStr, start: c_longlong, end: c_longlong)
        -> *mut YashyStr;
}

unsafe extern "C" {
    /// `value` in decimal, as a fresh owned string.
    pub fn yashy_str_from_i64(value: c_longlong) -> *mut YashyStr;
}

unsafe extern "C" {
    /// `value` with `%.17g`, matching [`yashy_print_f64`], as a fresh owned
    /// string.
    pub fn yashy_str_from_f64(value: c_double) -> *mut YashyStr;
}

unsafe extern "C" {
    /// `"true"` or `"false"`, as a fresh owned string. Takes an `i64` where the
    /// IR passes a zero-extended `i1`, because C has no one-bit type.
    pub fn yashy_str_from_bool(value: c_longlong) -> *mut YashyStr;
}

unsafe extern "C" {
    /// The one-byte string the byte spells, as a fresh owned string. No
    /// encoding is applied: the byte is the text.
    pub fn yashy_str_from_char(value: c_uchar) -> *mut YashyStr;
}

unsafe extern "C" {
    /// The byte an `int` names. Outside 0..=255 the runtime reports
    /// `value N is not a character (0-255)` and exits with a failure status.
    pub fn yashy_char_from_int(value: c_longlong) -> c_uchar;
}

unsafe extern "C" {
    /// The debug form of a char: the byte in single quotes, escaped the way a
    /// string is, or `'\xNN'` when it has no printable spelling. The caller
    /// owns the result.
    pub fn yashy_str_debug_char(value: c_uchar) -> *mut YashyStr;
}

unsafe extern "C" {
    /// The debug form of a string: the text in double quotes, with `"`, `\` and
    /// the control characters escaped. The caller owns the result.
    pub fn yashy_str_debug(s: *const YashyStr) -> *mut YashyStr;
}

unsafe extern "C" {
    /// Byte equality. Null equals only null.
    pub fn yashy_str_eq(a: *const YashyStr, b: *const YashyStr) -> c_int;

    /// One line of standard input without its terminator, or NULL at end of
    /// input. The caller owns a non-NULL result.
    pub fn yashy_read_line() -> *mut YashyStr;

    /// Writes the integer `s` denotes through `out` and answers 1, or answers 0
    /// when `s` denotes none (including a value too large for `i64`).
    pub fn yashy_parse_i64(s: *const YashyStr, out: *mut c_longlong) -> c_longlong;

    /// Writes the floating-point number `s` denotes through `out` and answers 1,
    /// or answers 0 when `s` denotes none.
    pub fn yashy_parse_f64(s: *const YashyStr, out: *mut c_double) -> c_longlong;

    /// Initialize the capability handle with a comma-separated grant list.
    /// Before this call the handle is permissive, so the handle is opt-in: a
    /// program whose manifest declares no capabilities keeps its old behaviour.
    pub fn yashy_capability_init(grants_csv: *const c_char);

    /// Whether `name` is one of the granted capabilities.
    pub fn yashy_capability_has(name: *const c_char) -> c_int;

    /// Stop the process with a deterministic message naming `name`.
    pub fn yashy_capability_deny(name: *const c_char);

    /// Writes the whole file at `path` through `out` as a fresh owned string and
    /// answers 0, or answers `1 + variant_index` when it cannot be opened or
    /// read. `path` is a NUL-terminated C string.
    pub fn yashy_read_file(path: *const c_char, out: *mut *mut YashyStr) -> c_longlong;

    /// Writes exactly `len` bytes from `bytes` to `path`, answering 0 on success
    /// and `1 + variant_index` on failure. Both `path` and `bytes` are C
    /// pointers.
    pub fn yashy_write_file(
        path: *const c_char,
        bytes: *const c_char,
        len: c_longlong,
    ) -> c_longlong;

    /// Writes the value of the environment variable `name` through `out` and
    /// answers 1 when it is set (an empty variable is set), or answers 0 when it
    /// is not.
    pub fn yashy_getenv(name: *const c_char, out: *mut *mut YashyStr) -> c_int;

    /// Adds one to `s`'s reference count and returns `s`. A no-op on a static
    /// string (refcount -1).
    pub fn yashy_str_retain(s: *mut YashyStr) -> *mut YashyStr;

    /// Drops one reference to `s`, freeing it when the count reaches zero. A
    /// no-op on null and on a static string.
    pub fn yashy_str_release(s: *mut YashyStr);
}

unsafe extern "C" {
    /// Stores the process's argument vector. The runtime keeps the pointer; the
    /// first call wins, so a later call cannot erase it.
    pub fn yashy_args_init(argc: c_int, argv: *mut *mut c_char);
}

unsafe extern "C" {
    /// Fills `out` with owned copies of the user arguments (excluding the
    /// executable path). Free the result with [`yashy_slice_free_strings`].
    pub fn yashy_args_slice(out: *mut YashySlice);
}

unsafe extern "C" {
    /// Writes the current working directory through `out` as a fresh owned
    /// string and answers 0, or answers `1 + variant_index` on failure.
    pub fn yashy_getcwd(out: *mut *mut YashyStr) -> c_longlong;
}

unsafe extern "C" {
    /// Milliseconds since the Unix epoch from the wall clock.
    pub fn yashy_now_ms() -> c_longlong;
}

unsafe extern "C" {
    /// Blocks for at least `ms` milliseconds; `ms <= 0` is a no-op.
    pub fn yashy_sleep_ms(ms: c_longlong);
}

/// The executor, opaque to Rust as it is to generated code. The fields live
/// in `executor.c`; a test only ever holds the pointer.
#[repr(C)]
pub struct YashyExecutor {
    _private: [u8; 0],
}

/// A task poll function: returns the frame pointer when ready, null while
/// pending.
pub type YashyPollFn = unsafe extern "C" fn(*mut c_void) -> *mut c_void;

unsafe extern "C" {
    /// Creates an executor: 0 threads runs polls inline on the `block_on`
    /// caller, n > 0 runs spawned tasks on n workers. Null on failure.
    pub fn yashy_executor_new(threads: c_int) -> *mut YashyExecutor;
}

unsafe extern "C" {
    /// Cancels every queued task (freeing its frame), stops the workers and
    /// releases the executor. Tolerates null.
    pub fn yashy_executor_free(executor: *mut YashyExecutor);
}

unsafe extern "C" {
    /// The process-wide default executor (single-threaded, created lazily).
    /// Generated code drives every task through it.
    pub fn yashy_executor_default() -> *mut YashyExecutor;
}

unsafe extern "C" {
    /// Enqueues a task: 0 on success, -1 on failure (the caller keeps the
    /// frame). Ownership of the frame transfers to the executor.
    pub fn yashy_task_spawn(
        executor: *mut YashyExecutor,
        poll: YashyPollFn,
        frame: *mut c_void,
    ) -> c_int;
}

unsafe extern "C" {
    /// Polls a task once: 1 ready, 0 pending, -1 on a null poll or frame.
    pub fn yashy_task_poll(
        executor: *mut YashyExecutor,
        poll: YashyPollFn,
        frame: *mut c_void,
    ) -> c_int;
}

unsafe extern "C" {
    /// Drives a task to completion (and drains the spawned queue): 0 on
    /// success, -1 on a null argument. The frame stays the caller's; the
    /// result lives in it for the caller to read and free.
    pub fn yashy_block_on(
        executor: *mut YashyExecutor,
        poll: YashyPollFn,
        frame: *mut c_void,
    ) -> c_int;
}

unsafe extern "C" {
    /// Cancels a task: frees its frame, removing it from the queue first
    /// when it is still queued. Tolerates a null frame.
    pub fn yashy_task_cancel(executor: *mut YashyExecutor, poll: YashyPollFn, frame: *mut c_void);
}

unsafe extern "C" {
    /// Frees a task frame (`yashy_free`). Tolerates null. Also removes the
    /// frame from the default executor's live-task registry and from the
    /// list of completed frames waiting for an owner.
    pub fn yashy_task_drop(frame: *mut c_void);
    /// Hands a finished child frame back after its result has been read.
    /// Marks the owning scope's child slot done (so the scope's join never
    /// reads the frame again) and frees the frame.
    pub fn yashy_task_release(executor: *mut c_void, frame: *mut c_void);
}

unsafe extern "C" {
    /// Prints the default executor's live tasks to standard error, one line
    /// per task: `task <id> <name> resume=<n> state=<pending|running>`,
    /// sorted by id. Not part of the generated-code contract.
    pub fn yashy_tasks_dump();
}

#[repr(C)]
pub struct YashyScope {
    _private: [u8; 0],
}

unsafe extern "C" {
    /// Creates the child scope for a `scope` block and makes it the executor's
    /// active scope. Null on a null executor or allocation failure; a null
    /// scope needs no other calls.
    pub fn yashy_scope_create(executor: *mut YashyExecutor) -> *mut YashyScope;
}

unsafe extern "C" {
    /// Joins or cancels every child of `scope` in reverse spawn order; a child
    /// that stays pending after repeated polls is cancelled. Tolerates null.
    pub fn yashy_scope_join_or_cancel(scope: *mut YashyScope);
}

unsafe extern "C" {
    /// Releases the scope and restores the enclosing one as active. Tolerates
    /// null.
    pub fn yashy_scope_free(scope: *mut YashyScope);
}

unsafe extern "C" {
    /// The number of spawned tasks that reached ready. Null is zero.
    pub fn yashy_executor_completed(executor: *const YashyExecutor) -> c_longlong;
}

unsafe extern "C" {
    /// Opens a TCP listening descriptor for `host` and `port`, or answers
    /// `-1`. `host` is a NUL-terminated string.
    pub fn yashy_tcp_listen(host: *const c_char, port: c_longlong) -> c_longlong;
}

unsafe extern "C" {
    /// The UTC offset in seconds for a named zone at a Unix instant. The
    /// return is 1 on a hit and 0 for an unknown name.
    pub fn yashy_zone_offset(
        name: *const c_char,
        unix: c_longlong,
        offset_out: *mut c_longlong,
    ) -> c_int;
}

unsafe extern "C" {
    /// Accepts one connection on `listener`, or answers `-1`.
    pub fn yashy_tcp_accept(listener: c_longlong) -> c_longlong;
}

unsafe extern "C" {
    /// Connects to TCP `host` and `port`, or answers `-1`. `host` is a
    /// NUL-terminated string.
    pub fn yashy_tcp_connect(host: *const c_char, port: c_longlong) -> c_longlong;
}

unsafe extern "C" {
    /// Reads up to `len` bytes into `buf`, answering the count read. `0` is a
    /// clean EOF; `-1` is an error.
    pub fn yashy_tcp_read(fd: c_longlong, buf: *mut c_uchar, len: c_longlong) -> c_longlong;
}

unsafe extern "C" {
    /// Reads once and returns the bytes as an owned string. An empty string
    /// is a clean EOF; NULL is an error.
    pub fn yashy_tcp_read_str(fd: c_longlong, max: c_longlong) -> *mut YashyStr;
}

unsafe extern "C" {
    /// Writes `len` bytes from `buf`, answering the count written or `-1`.
    pub fn yashy_tcp_write(fd: c_longlong, buf: *const c_uchar, len: c_longlong) -> c_longlong;
}

unsafe extern "C" {
    /// Sets both receive and send timeouts on a TCP descriptor, in
    /// milliseconds; answers 0 on success and -1 on failure.
    pub fn yashy_tcp_set_timeout(fd: c_longlong, millis: c_longlong) -> c_longlong;
}

unsafe extern "C" {
    /// Closes a TCP descriptor. An invalid descriptor is silently ignored.
    pub fn yashy_tcp_close(fd: c_longlong);
}

/// The platform family (phase 12, Task 10): time, environment, filesystem,
/// entropy and process control. The Yashy modules (`time`, `env`, `fs`,
/// `rand`, `process`, `term`) declare these as `extern` functions; the
/// re-declarations here keep the crate's own tests honest.
pub mod platform {
    use std::ffi::{c_char, c_int, c_longlong, c_uchar, c_void};

    use crate::YashyStr;

    unsafe extern "C" {
        /// Nanoseconds since an unspecified epoch that only moves forwards,
        /// or `-1` when the counter cannot be read.
        pub fn yashy_monotonic_ns() -> c_longlong;
    }

    unsafe extern "C" {
        /// Answers 1 when file descriptor `fd` names a terminal.
        pub fn yashy_is_tty(fd: c_int) -> c_int;
    }

    unsafe extern "C" {
        /// Every environment entry as newline-separated `K=V` records.
        pub fn yashy_env_join() -> *mut YashyStr;
    }

    unsafe extern "C" {
        /// Sets `name` to `value` in the environment; 0 on success.
        pub fn yashy_env_set(name: *const c_char, value: *const c_char) -> c_int;
    }

    unsafe extern "C" {
        /// Removes `name` from the environment; 0 on success.
        pub fn yashy_env_unset(name: *const c_char) -> c_int;
    }

    unsafe extern "C" {
        /// Every entry name of the directory at `path`, newline-separated.
        pub fn yashy_fs_listdir_join(path: *const c_char) -> *mut YashyStr;
    }

    unsafe extern "C" {
        /// Stats `path` into `size`, `is_dir` and `modified_unix`; 0 on success.
        pub fn yashy_fs_stat(
            path: *const c_char,
            size: *mut c_longlong,
            is_dir: *mut c_int,
            modified_unix: *mut c_longlong,
        ) -> c_int;
    }

    unsafe extern "C" {
        /// Removes the file at `path`; 0 on success.
        pub fn yashy_remove_file(path: *const c_char) -> c_int;
    }

    unsafe extern "C" {
        /// Removes the empty directory at `path`; 0 on success.
        pub fn yashy_remove_dir(path: *const c_char) -> c_int;
    }

    unsafe extern "C" {
        /// Renames `old_path` to `new_path`; 0 on success.
        pub fn yashy_rename(old_path: *const c_char, new_path: *const c_char) -> c_int;
    }

    unsafe extern "C" {
        /// Copies the file at `src` to `dst`, overwriting; 0 on success.
        pub fn yashy_copy(src: *const c_char, dst: *const c_char) -> c_int;
    }

    unsafe extern "C" {
        /// Fills `bytes` (`len` bytes) with operating-system randomness.
        pub fn yashy_entropy(bytes: *mut c_uchar, len: c_longlong) -> c_int;
    }

    unsafe extern "C" {
        /// Runs one child to completion with newline-separated `argv_text`
        /// and `env_text` records and an inherited or `cwd` directory. Pins
        /// the child's captured stdout, exit code, and pid; argc-only, never
        /// a shell. (Windows answers -1: spawn is a POSIX-only surface today.)
        pub fn yashy_spawn(
            argv_text: *const c_char,
            cwd: *const c_char,
            env_text: *const c_char,
            out: *mut *mut YashyStr,
            exit_code: *mut c_longlong,
            pid_out: *mut c_longlong,
        ) -> c_int;
    }

    /// The `yashy_slice` header as the generated code lays it out.
    #[repr(C)]
    pub struct SliceHeader {
        pub data: *mut c_void,
        pub len: c_longlong,
        pub cap: c_longlong,
    }
}
