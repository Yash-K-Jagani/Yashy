# By-value string constructors — closing the allocation exception

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [x]`) syntax for tracking.

**Goal:** Every string constructor that produces a fresh value gets an `_into`
form, so a short result is written into the caller's `%yashy_str` slot and
allocates no header. This closes the named exception left by
[`2026-11-30-by-value-string-abi.md`](2026-11-30-by-value-string-abi.md):
`from_f64`, the normalization family, pad and replace still allocated a header.

**Outcome:** A constructor is either pointer-only at the C boundary or has an
`_into` twin. Generated code calls the twin at every fresh-string site, and a
runtime test proves short results from each family leave the header-allocation
counter untouched.

**Depends on:** the by-value ABI slice (merged `ebf89a6..7fa53b7`).

**Spec:** [`../specs/2026-11-30-by-value-string-abi-design.md`](../specs/2026-11-30-by-value-string-abi-design.md) §4.

## Why this slice

The by-value ABI removed the header allocation for `from_i64`, `from_bool`,
`from_char`, `concat`, `append` and `slice`. Every other constructor still went
through `yashy_str_new`, which allocates a 56-byte header before writing the
bytes. A program that normalises or formats text therefore pays the exact
allocation the representation change was meant to remove. The exception was
recorded rather than hidden; this slice closes it.

## Tasks

### Task 1: The runtime `_into` twins

**Files:** `crates/yashy-runtime/runtime.c`, `include/yashy_runtime.h`

- [x] **Step 1: Write the failing test.** `tests/strings.rs` gains one test
  per family (`from_f64`, `nfc`/`case_fold`, `pad`, `replace`) asserting a short
  result leaves `yashy_str_header_allocations_here()` unchanged, and a long
  result allocates exactly one buffer and frees it once.
- [x] **Step 2: Implement.** Add `yashy_str_<name>_into` for `from_f64`,
  `from_f64_prec`, `nfc`/`nfd`/`nfkc`/`nfkd`, `case_fold`, `to_upper`,
  `to_lower`, `trim`/`trim_start`/`trim_end`, `replace`, `repeat`, `pad`,
  `grapheme_at`, `grapheme_slice`, `debug` and `debug_char`. Each computes the
  result bytes first and calls `yashy_str_init_into`, so the header is the
  caller's slot. The pointer forms become a heap header plus the same body.
- [x] **Step 3: Commit.**

### Task 2: Route codegen through the twins

**Files:** `crates/yashy-codegen/src/strings.rs`, `module.rs`

- [x] **Step 1: Write the failing test.** A codegen test asserts a short
  `normalize_nfc` and `str_from_f64` emit the `_into` call and no `i8*` result.
- [x] **Step 2: Implement.** `into_symbol` lists every twin; `call_str1` and
  `call_str2` consult it for `i8*` results; `module.rs` declares each twin.
- [x] **Step 3: Regenerate goldens; commit.**

### Task 3: Record the closure

**Files:** `docs/gates.md`, `docs/superpowers/plans/2026-11-15-phase-11a-representation.md`

- [x] **Step 1:** Remove the constructor exception from both files; state what
  the tests prove and what stays external (Windows row, 1M-key map row).
- [x] **Step 2: Commit.**

## Gates

| Gate | Command | Passes when |
|---|---|---|
| Runtime | `cargo test -p yashy-runtime --test strings` | every family's short result allocates no header |
| Codegen | `cargo test -p yashy-codegen` | twins emitted; goldens match |
| End to end | `cargo test -p yashy-driver --test examples --test tutorial` | green |
| Leaks | `cargo test -p yashy-driver --test leaks` | zero |

## Out of scope

- The 1M-key map row and the Windows measurement: external resources.
- `map[string]string` values: the checker refuses a string map value
  (`a map value must be a number or bool for now`), so the pointer stride is
  unreachable rather than a wrong-value path.
