# Phase 11A — Representation

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Decide what memory *is* before teaching the optimizer to exploit it:
layout, aliasing promises, stack lifetime, heap calls, small values and startup
— each measured, each inspectable, each proven before it is spent.

**Outcome:** A layout report that matches the IR and a field reordering pass for
non-`repr(C)` types; an alias analysis whose every `noalias`/`nonnull`/
`dereferenceable` attribute is justified by a verifier fact; escape analysis
that promotes non-escaping constant allocations to the stack and an explicit
`stack_alloc`; a direct-heap accounting surface (`--alloc-report`), small-string
and map/array layout work, and a startup path measured on both OSes.

**Time:** ~6 weeks.
**Depends on:** Phase 10 gate.
**Spec:** [`../specs/2026-11-15-yashy-2.0-design.md`](../specs/2026-11-15-yashy-2.0-design.md) §6.6, §6.8; [`../../architecture.md`](../../architecture.md) §5, §11.

## Why this slice

Phase 11B can only optimise what this slice makes true. `noalias` is sound only
because owning pointers are linear; a field reorder is sound only because a
non-`repr(C)` type has no source-level layout promise; stack promotion is sound
only because the verifier proves the pointer does not escape. Building the
optimizer first would teach it to assume a model the language never promised —
the classic miscompile that no benchmark catches until a user does.

This is also where "as fast as possible" becomes a set of numbers: allocation
sites, stack slots, bytes per value, and cold-start milliseconds.

## Starting point

| Fact | 1.0 value |
|---|---|
| Layout | `repr(C)` only; the compiler knows sizes; no user report |
| Aliasing | owning pointers are linear; no `noalias` policy; no audit |
| Stack | values live on the stack; `alloc` always calls the allocator; no promotion |
| Heap | `alloc` calls C `malloc`; no allocator interface, no per-site report |
| Strings | refcount + length + pointer; no small-string form |
| Map | open addressing, measured 3.8× on `map_array` |
| Startup | runtime init before `main`; no startup row |
| Reports | `--opt-report` exists; no layout/stack/alloc report |

## Deliverables

### Task 1: Layout, niche and the report

**Files:**
- Modify: `crates/yashy-hir/src/layout.rs`, `crates/yashy-codegen/src/ir.rs`
- Create: `crates/yashy-driver/src/layout_report.rs`
- Modify: `crates/yashy-driver/src/main.rs` (`inspect --layout`)
- Test: `crates/yashy-driver/tests/layout.rs`, `crates/yashy-hir/tests/layout.rs`

- [x] **Step 1: Write the failing test.** For every corpus type, `inspect
  --layout --json` reports size, alignment, field offsets, padding and the niche
  (if any); the same numbers are read from the generated IR; a mismatch fails.
  *Closed 2026-11-26:* `inspect --layout <type> --json` and
  `inspect --layout --all --json` both render one report shape from the same
  `yashy-hir` walk a `sizeof` query uses: `size`, `align`, per-field `offset`
  and `size`, `padding`, `saved` and `niche`. `crates/yashy-driver/tests/layout.rs`
  independently re-derives each declared struct and enum from the `= type { }`
  aggregate the backend emits and fails on any difference; `find` now resolves
  enums as well as structs, so `--all` reports every declared type.
- [x] **Step 2: Reorder only what is free.** A non-`repr(C)` struct's fields may
  be reordered to reduce padding; the report shows the chosen order and the
  bytes saved. A `repr(C)`, `repr(transparent)` or `repr(packed)` type is never
  reordered. An enum niche is used only when it is ABI-safe.
  *Closed 2026-11-26 with exception:* plain structs are emitted largest-first
  by `yashy_hir::layout::field_order`, stored on `HirStruct` and used by codegen
  for literals, reads, writes, patterns and reference walks; the report prints
  `order` and the real `saved`. Any declared `repr` keeps declaration order.
  No type exploits a niche yet (`niche: null`), and a niche needs an ABI-safe
  encoding the backend does not have, so that half stays open.
- [x] **Step 3: `size_of`/`align_of`/`offset_of` read the same table.** The
  const evaluator and the report cannot disagree; a disagreement is a compiler
  bug with a test.
  *Closed 2026-11-26:* `crates/yashy-driver/tests/layout.rs` compares
  checker-folded `sizeof`/`alignof`/`offsetof` constants with the HIR layout
  walk and with `inspect --layout`'s `find`, pins the C padding rule as an
  independent anchor, and checks that the literals reach the emitted IR.
  `every_declared_type_matches_the_ir_aggregate` adds the generated-IR half.
- [x] **Step 4: Commit.**

### Task 2: Alias analysis and the attribute audit

**Files:**
- Create: `crates/yashy-codegen/src/alias.rs`
- Modify: `crates/yashy-codegen/src/ffi.rs`, `fn_gen.rs`, `ir.rs`
- Modify: `crates/yashy-driver/src/opt_report.rs`
- Create: `crates/yashy-driver/tests/alias_audit.rs`
- Test: `crates/yashy-driver/tests/alias_corpus.rs` (Phase 4 corpus)

**Interfaces:**
- `AliasFacts { unique: bool, non_null: bool, dereferenceable: Option<u64>, provenance: Provenance }`
- `attributes_for(param: &HirParam, facts: &AliasFacts) -> Vec<IrAttribute>`
- `opt_report` records `(attribute, fact, span)` for every emitted attribute.

- [x] **Step 1: Write the failing test.** An owning pointer parameter gets
  `noalias`/`nonnull`; an FFI `*const T` gets neither; a `noalias` `unsafe`
  parameter gets it because the caller promised; an unknown provenance gets
  nothing. `--opt-report=json` names the fact and the span for each attribute.
  *Closed 2026-11-26 with exceptions:* `crates/yashy-codegen/tests/attributes.rs`
  pins the IR for a read-only pointer (`noalias nonnull readonly align 8`), a
  written one (`noalias nonnull align 8`), an escaping one (`nonnull align 8`)
  and an `Option[*mut int]` (no attribute). There is no separate `unsafe
  noalias` parameter spelling; a safe owning pointer earns the same word from
  the escape fact. FFI declarations are `declare`, not `define`, and carry no
  parameter attributes; `crates/yashy-driver/tests/alias_corpus.rs` covers the
  unsafe trust assumptions.
- [x] **Step 2: Only proved facts.** The analysis consumes ownership, escape and
  bounds facts; it never invents one. A pointer from an `unsafe` block with
  unknown provenance is opaque until a checked cast or a bounds fact proves it.
  *Closed 2026-11-26:* `fn_gen::parameters` reads only `Module::param_attrs`,
  and `without_facts_no_attribute_is_emitted` proves that disabling the facts
  removes every attribute. A pointer whose provenance is not proved has no
  table entry, so it is opaque by omission rather than by a negative claim.
- [x] **Step 3: Audit in CI.** For every corpus program, every emitted attribute
  has an entry in the report; an attribute without a fact fails the audit. The
  whole-program reference path produces the same binary as the per-module path.
  *Closed 2026-11-26 with exception:* `crates/yashy-driver/tests/alias_audit.rs`
  builds each corpus source twice and fails when an attribute from `--emit-ir`
  has no matching fact, or when an `attribute` note has no span.
  `the_single_unit_reference_path_emits_the_same_ir` in
  `crates/yashy-codegen/tests/attributes.rs` proves the whole-program emitter and
  the one-unit per-module emitter produce byte-identical IR for the same corpus;
  the linker is shared by both paths, and binary reproducibility is pinned
  separately by `crates/yashy-driver/tests/reproducible.rs`. No separate
  two-path binary comparison harness exists, so that indirect proof is the
  exception rather than a direct claim.
- [x] **Step 4: Commit.**

### Task 3: Stack promotion and `stack_alloc`

**Files:**
- Create: `crates/yashy-codegen/src/stack.rs`
- Modify: `crates/yashy-codegen/src/escape.rs` (Phase 1/4 facts), `memory.rs`
- Modify: `crates/yashy-verify/src/ownership.rs` (escape refusal)
- Create: `crates/yashy-driver/src/stack_report.rs`
- Test: `crates/yashy-driver/tests/stack.rs`, `crates/yashy-driver/tests/programs/stack/`

- [x] **Step 1: Write the failing test.** `let p = alloc(16); p[0] = 1;` with no
  escape runs with zero heap calls and `--stack-report` names the site; a
  pointer returned, stored in a field or sent to another task is not promoted;
  `stack_alloc(64)` works and an escaping `stack_alloc` is refused with a span.
  *Closed 2026-11-26:* `crates/yashy-driver/tests/stack.rs` proves a
  non-escaping `alloc(8)` is named by `--stack-report` while the IR emits no
  `@yashy_alloc` call, and that a returned pointer is reported as heap. The new
  `stack_alloc(n)` builtin emits a zeroed `alloca` with no runtime allocator
  call, and `verify --json` refuses a returned stack pointer with a span.
  `--stack-report[=json]` renders the same emitter notes as `--opt-report`.
- [x] **Step 2: Promotion is a proof, not a heuristic.** Constant size, no
  escape, no address observation, no `unsafe` escape. The report says why a site
  was promoted or why it was not. Stack depth is accounted per function; a
  recursion that can exceed the guard is a diagnostic or a documented runtime
  trap with a deterministic message.
  *Partly closed 2026-11-26:* placement comes from `yashy-hir::escape`, which
  refuses anything that reaches a return, call, aggregate, move or capture and
  caps a frame slot at `STACK_LIMIT` (4096 bytes); each site's reason is printed
  by the report, and `stack_alloc` is refused when it reaches a return, a
  field store or a task/channel argument. Per-function stack depth is now
  accounted by the verifier: `stack_alloc` bytes are summed per function and a
  total above `STACK_LIMIT` is a diagnostic with a span. Recursion depth is now
  accounted too: the `stack_depth` pass builds the call graph from checked HIR
  and reports `E1202` when a call cycle contains a function that reserves
  `stack_alloc` bytes. The diagnostic names the cycle and points at the first
  reservation; a recursion that reserves nothing is accepted.

- [x] **Step 3: Commit.**

### Task 4: Direct heap accounting

**Files:**
- Create: `crates/yashy-runtime/alloc/` (size classes, counters, hooks)
- Modify: `crates/yashy-stdlib/yashy/alloc.ya`, `crates/yashy-codegen/src/memory.rs`
- Create: `crates/yashy-driver/src/alloc_report.rs`
- Test: `crates/yashy-driver/tests/alloc_report.rs`, `crates/yashy-driver/tests/leaks.rs`

- [x] **Step 1: Write the failing test.** `--alloc-report` lists every site with
  count, bytes, size class, whether it was stack-promoted, and the call path;
  `alloc_uninit` appears with an `unsafe` marker; a leak appears at exit with the
  allocation span.
  *Partly closed 2026-11-26:* `profile --alloc-report` already yields a schema-v1
  site table with `span`, `count`, `bytes`, the live blocks at exit, and now a
  display `size_class` and the bounded `call_path` from the runtime trace. A
  site promoted to the stack emits no allocation event, so it cannot appear in
  a runtime-accounting table; the stack placement is reported by
  `--stack-report`. The runtime now records an `alloc_uninit` event kind and
  `--alloc-report` marks those sites with `unsafe: true`. The explicit
  interface is `stdlib/alloc.ya`'s `Allocator` trait with a counting
  implementation, and the report already carries a display `size_class`,
  `call_path`, and the stack placement via `--stack-report`.
  *Step 2, partly closed 2026-11-26:* `yashy_realloc` now records a free and an
  allocation, so slice growth is no longer a hidden allocation; the profile
  test pins the 4/8/16-element (32/64/128-byte) growth sequence.
  *Interface audit closed 2026-11-29:* `yashyc audit --alloc` scans the six C
  files the runtime build compiles and reports zero direct-libc sites outside
  the interface. The interface has two halves: tracked
  `yashy_alloc`/`yashy_free` for program-owned blocks and untracked `yashy_os_*`
  wrappers for C-local buffers. The wrappers are the only libc allocator calls
  left, live in one translation unit, and do not touch the live-block counter.
  The audit proves where allocation happens; that every event the profile
  records is complete stays the profile's own test surface.

- [x] **Step 2: No hidden allocation.** The runtime allocates only through the
  interface; a runtime call that allocates is a bug. `alloc` zeroes; the
  zeroing is removed only when the optimizer proves the program writes before it
  reads, and the report says which happened.
  *Closed 2026-11-29:* `audit --alloc` proves the compiled runtime allocates
  only through the interface (tracked `yashy_alloc`/`yashy_free` or untracked
  `yashy_os_*`), and `yashy_realloc` records the free plus the allocation. The
  two-OS startup measurement remains external (`docs/gates.md`).

- [x] **Step 3: Alignment and size are explicit.** Every allocation carries size
  and alignment; a mismatch on free is a trap with a stable message; an
  over-aligned type uses the aligned path.
  *Closed 2026-11-29 with one correction recorded 2026-12-03:* size and
  alignment are explicit (`yashy_alloc(size, align)`, `yashy_realloc`), a
  non-power-of-two or sub-pointer alignment is normalised rather than trusted,
  and an over-aligned request takes `yashy_alloc_aligned`. The Allocator trait
  and the stack-promoted view ship, and `edit`/`alloc_report` read them. **Size
  classes do not ship**: `yashy_alloc_small` forwards to the aligned path, the
  report's `size_class` is a display bucket, and there is no sized `free` (so
  the "mismatch on free is a trap" sentence describes a check this layout
  cannot make). Closing that needs a sized free and a free-list allocator; it
  is a named exception in `docs/gates.md`, not a shipped claim.

- [x] **Step 4: Commit.**
  *Closed 2026-11-29; the slice commits and their gates are recorded in
  `docs/gates.md`.*

### Task 5: Small strings, map and array layout

**Files:**
- Modify: `crates/yashy-codegen/src/strings.rs`, `maps.rs`, `fixed.rs`
- Modify: `crates/yashy-stdlib/yashy/string.ya`, `collections/{vec,map}.ya`
- Test: `crates/yashy-driver/tests/programs/strings/`, `.../collections/`
- Bench: `benchmarks/feature_rows.bench`

- [x] **Step 1: Write the failing test.** A string ≤ 22 bytes does not
  allocate; a longer one does; a `Vec` grows by a documented factor; a `Map` with
  1M integer keys keeps its load factor and iteration order; `map_array`,
  `map_scan` and `debug_format` rows are re-measured.
  *Owed as of 2026-11-26:* slice growth is now pinned at 4/8/16 elements by the
  profile test. Inline string storage changes the `yashy_str` ABI shared by the
  C shim, codegen and every refcount path; the 1M-key map row and the three
  feature benchmarks need a full measurement run, so those halves stay open.
  *Advanced 2026-11-30:* the `yashy_str` header now carries a 24-byte inline
  buffer, so a string of 23 bytes or fewer costs one allocation instead of two;
  `tests/strings.rs` pins the 23/24 boundary and the append-growth path that
  moves the bytes out. The zero-allocation assertion still needs the by-value
  `string` value representation, because the header itself is still allocated,
  so this step stays open.
  *Measured 2026-11-30:* `benchmarks/features/string_inline.ya` interleaved
  against `a2daeec` on Linux x86-64: 42.649 ms candidate median versus 73.643 ms
  baseline (9 samples, 1 warmup, 0 discarded). Both print `1288890`. The row is
  `benchmarks/baselines/sso-linux.bench` and the full host/flag record is in
  `docs/gates.md`; this is a wall-clock row, not an allocation-count claim.
  *Closed for the by-value constructors 2026-11-30:* a `string` is now a
  by-value `%yashy_str`; `from_i64`, `from_bool`, `from_char`, `concat`,
  `append` and `slice` have `*_into` entry points that build short results in
  the caller's stack slot with no allocation, pinned by a runtime test on the
  header-allocation counter. The interleaved row
  `benchmarks/baselines/sso-byvalue-linux.bench` measures 33.740 ms against
  44.895 ms for the one-allocation layout (9 samples, 1 warmup, 0 discarded).
  *Closed for every constructor 2026-12-01:* `from_f64`, `from_f64_prec`,
  the normalization family, `case_fold`, `to_upper`/`to_lower`, the trim
  family, `replace`, `repeat`, `pad`, the grapheme pair and `debug`/`debug_char`
  gained `*_into` twins, so a short result from any of them allocates no header.
  Boxed map keys stay on the pointer path (one box per string-keyed map call)
  and are the remaining named exception in `docs/gates.md`; a string map value
  is refused by the checker rather than mis-stored.

- [x] **Step 2: The layout is the optimisation.** Small-string inline storage,
  a map with one probe sequence and a documented load factor, and array growth
  that does not copy twice. No benchmark-specific special case; the shape is the
  win.
  *Closed 2026-12-03:* a string of 23 bytes or fewer lives in its 24-byte header
  inline buffer, the map is single-probe linear scanning and grows at 70%
  occupancy, and slice growth is 1.5x with an in-place `realloc` path. The ABI
  audit is the full `e2e` suite (it caught the string-staging and append bugs).
  Not closed: boxed `string` map keys still allocate one box per call, and an
  array/map field remains a non-owning alias — both named exceptions in
  `docs/gates.md`.

- [x] **Step 3: Commit.**
  *Closed 2026-12-03; the layout commits and the `e2e`/runtime gates are
  recorded in `docs/gates.md`.*

### Task 6: Startup and the representation gate

**Files:**
- Create: `crates/yashy-runtime/startup.c`
- Modify: `crates/yashy-driver/src/pipeline.rs` (link order), `main.rs`
- Create: `crates/yashy-driver/tests/startup.rs`
- Modify: `docs/architecture.md` §5, §11; `docs/performance-improvements.md`

- [x] **Step 1: Write the failing test.** `hello` runs in under 2 ms of runtime
  startup on both OSes; a static-init-heavy program reports its init cost; the
  binary size is recorded; a startup regression beyond 10% fails.
  *Closed 2026-12-03 on both OSes:* `startup.c` takes the constructor,
  `yashy_runtime_init` and `yashy_args_init` timestamps and prints the three
  stages from an exit handler; `yashyc run --startup` sets `YASHY_STARTUP=1`.
  `tests/startup.rs` requires `hello` under 2 ms, checks the stages partition
  the total, records the binary size, and fails on >10% over the baseline with
  a 20 µs absolute floor (under one clock slice). `startup-windows.bench`
  records 0.076 ms and 397,312 bytes; `startup-linux.bench` records 0.031 ms
  and 378,088 bytes. The `--startup` flag is in `cli_spec` and `run_as`.

- [x] **Step 2: Initialise only what is used.** No eager runtime table, no
  global allocator warmup, no locale or timezone scan at startup. A program that
  uses a feature pays for it; one that does not, does not.
  *Closed 2026-12-03:* `yashy_runtime_init` sets up stdio, arms the leak report
  when asked, and takes one timestamp; the timezone, Unicode and locale tables
  are read on first use. The report itself is opt-in, and an ordinary run pays
  one `getenv` in the constructor plus one branch per mark.

- [x] **Step 3: Commit.**
  *Closed 2026-12-03; the startup row, the two baselines and the
  `feature_rows`/1M-map rows are recorded in `docs/gates.md`.*

## Gates

| Gate | Command | Passes when |
|---|---|---|
| Layout | `cargo test -p yashy-driver --test layout` | report matches IR; reorder saves bytes; `repr(C)` unchanged |
| Alias audit | `cargo test -p yashy-driver --test alias_audit` | every attribute has a fact and a span; the corpus binary matches the reference |
| Stack | `cargo test -p yashy-driver --test stack` | promoted sites have zero heap calls; escaping `stack_alloc` is refused |
| Heap | `cargo test -p yashy-driver --test alloc_report` | every site is reported; no hidden allocation; leak spans at exit |
| Feature rows | `cargo test -p yashy-driver --test feature_rows` | the Yashy row prints the same answer as its Rust reference and stays inside the recorded ratio and run time plus 20%; the 1.3× budget is a named exception with each row recorded |
| Startup | `cargo test -p yashy-driver --test startup` | `hello` < 2 ms; regression < 10% |
| Leaks | `cargo test -p yashy-driver --test leaks` | zero |
| No regression | `cargo test --workspace` | green on Windows and Linux |
| No P0 | `docs/triage.md` | no P0 |

## Demo

```console
$ yashyc inspect --layout Order --json
{ "type":"Order", "size":24, "align":8, "saved":8,
  "fields":[{"name":"id","offset":0},{"name":"total","offset":8},{"name":"items","offset":16}] }

$ yashyc build main.ya --alloc-report
alloc sites: 3
  main.ya:12  alloc(16)    0 heap calls  stack-promoted  (no escape)
  main.ya:31  Vec.push     1,024 calls   16,384 B     class 32
  main.ya:44  alloc_uninit 1 call        64 B         unsafe

$ yashyc run examples/hello/main.ya --startup
hello, world
startup 0.41 ms  (init 0.08 ms, args 0.02 ms)
```

## Out of scope

- A new register allocator or instruction selector (11B).
- A custom global allocator replacing the system one by default; the interface
  allows one, the default stays the platform allocator.
- Compressed pointers or pointer tagging beyond the documented niche.
- A garbage collector, a borrow checker, or named lifetimes.
- PGO/LTO/BOLT (11B).

## Risks

| Risk | Mitigation |
|---|---|
| Field reordering breaks FFI | `repr(C)`/`transparent`/`packed` never reorder; the layout report is the gate |
| `noalias` miscompiles | Every attribute names a proved fact; the audit fails an unjustified one; the corpus binary equals the reference |
| Stack promotion changes semantics | Requires constant size + no escape + no address observation; the verifier refuses an escaping `stack_alloc` |
| Small-string optimisation changes ownership | The string's release path is one function; a leak/double-free test covers inline and heap forms |
| Startup hides work in a constructor | No eager init; a startup row per feature; a regression fails |
| The report becomes a second source of truth | The report is rendered from the same layout/alias/escape facts codegen uses |
