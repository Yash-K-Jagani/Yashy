# FFI conformance

Every row is proved by one program: `crates/yashy-driver/tests/ffi_conformance.rs`
calls the C function from Yashy, and a C twin calls the same function and
prints the same value. The test runs both and compares the transcripts byte
for byte. A row the language refuses is a coded diagnostic with its own test,
not a build that fails in the linker.

The page is rendered from the matrix in that file; `UPDATE_GOLDEN=1` rewrites
it. Add a case to the matrix and it appears here.

| Case | C spelling | Yashy spelling | Status | Proof |
|---|---|---|---|---|
| integer widths and signedness | `int8_t` … `uint64_t`, `size_t` | `i8` … `u64`, `usize` | verified | `widen_i8` … `widen_usize` |
| `bool` | `bool` | `bool` | verified | `flip` |
| `char` | `char` | `char` | verified | `next_char` |
| enum representation | `enum color` (an `int`) | `repr(C) enum Color` | verified | `color_index`, `color_of` |
| struct by pointer | `const point *` | `*const Point` | verified | `point_sum` |
| struct by value | `point` | `Point` | refused: E0903 | `an_aggregate_by_value_is_a_diagnostic_not_a_crash` |
| arrays | `const int32_t *` and a length | `*const i32` and an `int` | verified | `sum_array` |
| function pointers | `int (*)(int)` | none: a Yashy function value is a closure | refused: E0903 | `an_aggregate_by_value_is_a_diagnostic_not_a_crash` |
| variadic arguments | `int (int, ...)` | `extern "C"` with `...` | verified | `variadic_sum` |
| null pointers as `Option` | `const char *` that may be `NULL` | `Option[*const u8]` | verified | `maybe_name`, `is_null` |
| ABI strings `"C"` and `"system"` | the platform's default convention | `extern "C"`, `extern "system"` | verified | `system_identity` |
| ABI strings `"stdcall"`, `"fastcall"`, `"vectorcall"` | 32-bit x86 conventions, or an unemitted vector ABI | not accepted | refused: E0904 | `an_unsupported_abi_is_a_diagnostic_not_a_link_error` |
| dynamic loading (`dlopen`) | `LoadLibrary` / `dlopen`, `GetProcAddress` / `dlsym` | `os.open`, `Library.symbol`, `Library.close` | verified | `dlopen_loads_resolves_and_refuses` |
| callback from C into Yashy | a function-pointer parameter | none yet: C calls an exported symbol instead | exception: see `docs/library.md` | `crates/yashy-driver/tests/library_interop.rs` |

## What is not carried

- **A struct by value.** Whether C passes a struct in registers or behind a
hidden pointer differs between x86-64 SysV, Windows x64 and AArch64, and the
emitter does not lower that choice. A struct crosses as `*const T` or
`*mut T`; anything else is [E0903](errors/E0903.md).
- **A function pointer.** A Yashy function value is a closure (a code pointer
and an environment), not a C function pointer, so a callback cannot be a
parameter yet. C calls an exported Yashy symbol instead: that is the
`--emit=cdylib` surface in [library.md](library.md), not a function pointer.
- **`stdcall`, `fastcall`, `vectorcall`.** Every target Yashy builds for is
64-bit, where the first two do not exist and the third is a different ABI.
Naming one is [E0904](errors/E0904.md), not a link error.

## Where it runs

The matrix runs wherever the test suite runs. The recorded run is the
Windows x86-64 host; the same test is the gate on the other targets, so a
row that only works on one of them is a failing test there, not a claim here.
