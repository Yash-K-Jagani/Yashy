# By-value `string` ABI

Date: 2026-11-30
Status: approved approach; implementation plan follows.

## Intent

Finish the small-string redesign started on 2026-11-30. The `yashy_str`
header now holds 24 inline bytes, so a string of 23 bytes or fewer needs one
allocation instead of two, but a `string` value is still an `i8*` to that heap
header. The goal of this change is for a short string to be an ordinary
by-value aggregate in generated IR, built in a stack slot with **no heap
allocation at all**, while the language's semantics (refcounted heap strings,
static literals, `Option`/`Result` payloads, FFI) keep working.

This is a representation change, not a language change. No new syntax, no new
builtin, no new runtime dependency.

## Goals and non-goals

Goals:

- `repr_type(Str)` is `%yashy_str`, not `i8*`; string locals, parameters and
  returns are struct values.
- A short string built by the runtime constructor goes straight into the
  caller's storage; it allocates nothing. A longer string still owns a heap
  byte buffer and is freed as today.
- Every runtime entry point keeps its existing pointer spelling so C callers
  and FFI are unaffected. By-value IR is adapted at the call boundary.
- Machine-readable and human tests pin the shape: golden IR, runtime tests,
  debug info, leak report and the interleaved short-string benchmark.

Non-goals:

- A second OS row: two-OS claims remain external (`docs/gates.md`).
- Changing the language-visible identity of `string`: it stays a value type
  with copy/retain semantics, no borrow checker and no GC.
- Removing the pointer ABI from the C header.

Anti-goals:

- An LLVM/C calling-convention mismatch. Textual IR that declares a 56-byte
  struct return as `%yashy_str` does **not** match clang's `sret` lowering, so
  the generated declarations and calls must use the C ABI the runtime has.

## Approaches considered

1. **Direct LLVM by-value ABI.** Declare `sret`/`byval` on every runtime
   function and change all C signatures. Cleanest IR but every declaration and
   call must match clang's aggregate lowering exactly; high regression risk in
   a compiler that emits textual IR and links through clang.
2. **Values in IR, out-parameters in the runtime (chosen).** Keep the C pointer
   API. Generated code stores a string value into a stack slot, hands the slot
   to the runtime, and loads the result back. Add `*_into(yashy_str *out, ...)`
   constructors that write short strings into the caller's slot, eliminating
   the header allocation. No LLVM/C mismatch; FFI keeps working.
3. **Stop at the one-allocation layout.** Explicitly rejected by the human
   partner: the by-value ABI is the point of the change.

## Design

Phase A — representation. `%yashy_str` becomes the `Str` value type in IR. A
small helper stages string operands in entry-block `alloca`s and calls the
existing pointer-entry points. Static literals stay static (`cap = len`, data
in a constant byte array); absent `Option`/`Result` string payloads use a
zeroinitializer struct instead of `i8* null`. Debug info names the value type
directly instead of a pointer plus `DW_OP_deref`. Goldens are regenerated.

Phase B — construction. Add `*_into` variants of the string constructors in
`runtime.c`: `from_i64`, `from_f64`, `from_bool`, `from_char`, `from_bytes`,
`concat`, `append`, `slice`, `trim*`, case conversion, normalization and the
grapheme constructors. Each writes a short result into `out` and only
allocates a byte buffer when the result exceeds 23 bytes. Codegen calls these
where the result is a fresh value. The pointer entry points remain, delegating
to the `_into` form where useful.

Phase C — proof. Runtime tests assert that a short string's `data`/`bytes()`
point into the caller's storage and that the live-allocation counter does not
move; the churn benchmark is re-run interleaved against `ebf89a6`; gates and
the Phase 11A plan record the new row and close the zero-allocation step while
keeping the 1M-key map row and two-OS row as named exceptions.

Every phase is its own green commit. `main` stays on the last green phase.

## Builder call-outs settled here

- The 56-byte header is `{ i64, i64, i64, i8*, [24 x i8] }`, aligned 8, because
  the inline marker is `cap == YASHY_STR_INLINE (-2)`; a by-value copy stays
  valid.
- `*_into` writes a complete header including `refcount = 1`; callers own the
  slot and release exactly as for a heap string. Heap results still get their
  byte buffer from `yashy_os_malloc`, which is untracked; the header no longer
  allocates for short results.
- Debug info keeps `yashy_str` as a value struct; a string variable's address
  is the struct slot, so the `DW_OP_deref` step is removed when Phase A lands.
