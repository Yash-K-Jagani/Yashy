# By-value string ABI Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make a Yashy `string` a by-value `%yashy_str` in generated IR so a short string is built in a stack slot with no heap allocation.

**Architecture:** Keep the C runtime's pointer API (and therefore FFI and the LLVM/C calling convention) unchanged. Generated code stages a string value in an entry-block `alloca`, hands the slot to the runtime, and loads the result back as a value. A second family of `*_into` runtime constructors writes short strings directly into the caller's slot; the pointer entry points delegate to them.

**Tech Stack:** Rust (codegen/driver), textual LLVM IR emitted by the compiler and linked through clang, C runtime shim, schema-v1 JSON tooling.

**Spec:** `docs/superpowers/specs/2026-11-30-by-value-string-abi-design.md`

## Global Constraints

- `string` stays a value type; no GC, borrow checker, implicit coercion, or new runtime dependency.
- The C API keeps its current pointer signatures; third-party callers and FFI must not break.
- A 56-byte `yashy_str` is `{ i64, i64, i64, i8*, [24 x i8] }`, align 8; `cap == -2` (`YASHY_STR_INLINE`) marks inline storage; `cap == -1` marks a static literal.
- Every runtime allocation still goes through `src/alloc_interface.c`; `audit --alloc` must keep `direct_libc: 0`.
- No reformatting of unrelated files; `cargo fmt --all --check` has pre-existing drift.
- Build and test through WSL with `CC=clang`, `CARGO_TARGET_DIR=/mnt/d/Yashy/target/wsl`; use native PowerShell git for status/diff (WSL git reports every CRLF file as changed).
- A malformed program must produce a diagnostic, never a Rust panic.

## Review Focus

- **A short string returned from a constructor into an `Option`/`Result` payload:** the absent payload is currently `i8* null`; it must become a valid zeroinitializer `%yashy_str` without looking like an owned string. Pinned in Task 2 by the `option_try` golden and codegen tests.
- **A retained/released temporary:** ownership tracking currently keys on an `i8*` SSA name; with values it must address the stack slot that holds the header. Pinned in Task 2 by runtime string tests (retain/release) and the `racy_strings` golden.
- **A static literal copied by value:** `refcount == -1` and `cap == len` must survive the load; release must remain a no-op. Pinned in Task 1 by the `char` golden literal shape and in Task 4 by `retain_and_release_are_no_ops_on_a_static_string`.
- **Growth past 23 bytes:** `_into` must move inline bytes into a heap buffer and leave the caller's slot valid. Pinned in Task 4 by `appending_past_the_inline_capacity_moves_the_bytes_out`.
- **Debugger view of a string value:** the `DW_OP_deref` that read the header pointer is no longer correct. Pinned in Task 3 by `a_string_variable_reads_the_runtime_header` updated to assert a value struct and no deref step.

---

### Task 1: `%yashy_str` as the `Str` value representation

**Files:**
- Modify: `crates/yashy-codegen/src/ir.rs:125-134`
- Modify: `crates/yashy-codegen/src/module.rs:980-990,1060-1135`
- Modify: `crates/yashy-codegen/src/strings.rs`
- Test: `crates/yashy-codegen/tests/codegen.rs`

**Interfaces:**
- Consumes: `FnCtx::alloc_slot()`, `FnCtx::push_alloca()`, `FnCtx::push()`, `FnCtx::tmp()` from `expr_gen.rs`; `Module::intern_string` literal shape.
- Produces: `pub fn stage_str(ctx: &mut FnCtx<'_>, value: &str) -> String` (entry-block `%slotN` holding a `%yashy_str`, returns slot name); `pub fn unpack_str(ctx: &mut FnCtx<'_>, ptr: &str) -> String` (loads `%yashy_str` from an `i8*` and returns the SSA value); `pub fn call_str1(ctx, name, value)` and `pub fn call_str2(ctx, name, left, right)` returning the result value.

- [ ] **Step 1: Write the failing test.** In `codegen.rs`, assert `repr_type(&TypeKind::Str) == "%yashy_str"` and that a staged call emits `alloca %yashy_str`, `store %yashy_str`, `call i8* @yashy_str_len(ptr %slot0)` and `load %yashy_str`. Update `string_global_is_nul_terminated_and_escaped` to expect the literal's inline buffer unchanged.

- [ ] **Step 2:** Run `cargo test -p yashy-codegen --test codegen`; expect a failure naming `i8*`.

- [ ] **Step 3:** Change `repr_type(Str)` to `%yashy_str`; add the four helpers in `strings.rs` using `push_alloca` and `alloc_slot`; keep the literal body as-is (it is already a `%yashy_str` constant).

- [ ] **Step 4:** Run `cargo test -p yashy-codegen --test codegen`; expect PASS.

- [ ] **Step 5: Commit** the representation and helpers.

### Task 2: Route every generated string call and payload through the helpers

**Files:**
- Modify: `crates/yashy-codegen/src/expr_gen.rs`, `ffi.rs`, `file.rs`, `patterns.rs`, `slices.rs`, `stmt_gen.rs`, `async_lower.rs`, `threads.rs`
- Test: `crates/yashy-codegen/tests/*.rs` (goldens regenerated), `cargo test -p yashy-codegen`.

**Interfaces:**
- Consumes: the four helpers from Task 1.
- Produces: no `call i8* @yashy_str_*` with `i8*` string operands remains in generated IR; absent string payloads are `%yashy_str zeroinitializer`.

- [ ] **Step 1: Write the failing assertion test.** Add a codegen test that scans a generated module and fails if it contains `call i8* @yashy_str_` with an `i8*` string operand or `insertvalue ... , i8* null` into a string field.

- [ ] **Step 2:** Run it; expect FAIL on the first string-producing expression.

- [ ] **Step 3:** Replace every string call site with `call_str1`/`call_str2`, and make ownership retain/release stage the value before calling the pointer API. Replace string-typed `i8* null` payload inserts with `%yashy_str zeroinitializer`.

- [ ] **Step 4:** Regenerate goldens with `UPDATE_GOLDEN=1 cargo test -p yashy-codegen`, inspect the diff for shape changes only, then run `cargo test -p yashy-codegen` green.

- [ ] **Step 5: Commit** the call-site conversion.

### Task 3: Debug information describes a string value

**Files:**
- Modify: `crates/yashy-driver/src/debug_info.rs:1020-1060,1314-1340`
- Test: `cargo test -p yashy-driver --lib debug_info`

**Interfaces:**
- Consumes: the `%yashy_str` type name from Task 1.
- Produces: a string variable's debug type is the struct itself; no `DW_OP_deref` marker is emitted for it.

- [ ] **Step 1:** Update `a_string_variable_reads_the_runtime_header` to assert the annotated IR still declares the struct but contains no `DW_OP_deref` for the string variable, because the slot holds the struct directly.

- [ ] **Step 2:** Run the test; expect FAIL because the current renderer emits a pointer plus deref.

- [ ] **Step 3:** Remove the pointer wrapper and deref step from the string branch of the renderer; keep the four members and the 448-bit size.

- [ ] **Step 4:** Run `cargo test -p yashy-driver --lib debug_info`; expect PASS.

- [ ] **Step 5: Commit** the debug-info change.

### Task 4: Constructors that write a short string into the caller's slot

**Files:**
- Modify: `crates/yashy-runtime/runtime.c` (constructors near 785-1015 and 1400-1465), `crates/yashy-runtime/include/yashy_runtime.h`
- Modify: `crates/yashy-codegen/src/strings.rs`, `expr_gen.rs`, `module.rs` declarations
- Test: `crates/yashy-runtime/tests/strings.rs`, `cargo test -p yashy-runtime --test strings`

**Interfaces:**
- Consumes: `yashy_str_new`, `yashy_str_cap_of`, `YASHY_STR_INLINE` from the inline layout.
- Produces: `void yashy_str_from_i64_into(yashy_str *out, long long value)` and the equivalent `*_into` forms for `from_f64`, `from_bool`, `from_char`, `concat`, `append`, `slice`; the pointer entry points remain callable.

- [ ] **Step 1: Write the failing test.** In `strings.rs`, add a test that calls a `*_into` constructor with a stack-allocated `YashyStr` and asserts both that `bytes()` points into that struct's `inline_bytes` and that a live-allocation counter does not increase for a ≤23-byte result. Declare the new extern in `crates/yashy-runtime/src/lib.rs`.

- [ ] **Step 2:** Run `cargo test -p yashy-runtime --test strings`; expect a link/symbol failure for the missing `_into` entry point.

- [ ] **Step 3:** Implement `yashy_str_from_i64_into` and the other named `_into` constructors in `runtime.c`: initialise `out` fully (`refcount = 1`, `cap = YASHY_STR_INLINE`, `data = NULL` for short results), copy inline bytes, and allocate a byte buffer only for a longer result. Make the pointer constructors delegate to them where that preserves ownership.

- [ ] **Step 4:** Switch the corresponding codegen construction sites to the `_into` declarations.

- [ ] **Step 5:** Run `cargo test -p yashy-runtime --test strings` and `cargo test -p yashy-codegen`; expect PASS.

- [ ] **Step 6: Commit** the zero-allocation constructors.

### Task 5: Proof, benchmark row and ledger

**Files:**
- Modify: `benchmarks/baselines/sso-linux.bench`, `docs/gates.md`, `docs/superpowers/plans/2026-11-15-phase-11a-representation.md`
- Test: `cargo test -p yashy-driver --test examples`, `cargo test -p yashy-driver --test tutorial`, `yashyc bench --measure benchmarks/features/string_inline.ya --compare <binary>`.

**Interfaces:**
- Consumes: the `_into` constructors from Task 4 and the existing baseline binary convention from `ebf89a6`.
- Produces: a new interleaved row proving the by-value build is faster than the one-allocation layout; the Phase 11A zero-allocation step closed with named exceptions for the map row and two-OS row.

- [ ] **Step 1:** Run `cargo test -p yashy-driver --test examples --test tutorial` and require both green.

- [ ] **Step 2:** Rebuild the candidate and run `yashyc bench --measure benchmarks/features/string_inline.ya --compare /tmp/sso_churn_new.bin --iterations 9 --warmup 1 --key short_string_churn_by_value_ms --save-baseline <new file> --json`; record median, p95, samples, discarded and the compare median. Both binaries must print `1288890`.

- [ ] **Step 3:** Update `docs/gates.md` and the Phase 11A plan with the new row, its host/flag record, and the exact claim; keep `1M-key map`, three-feature re-measurement and the two-OS row as named exceptions.

- [ ] **Step 4:** Run `cargo test -p yashy-runtime --test strings`, `cargo test -p yashy-codegen`, and `audit --alloc`; expect all green and `direct_libc: 0`.

- [ ] **Step 5: Commit** the evidence and close the plan step.
