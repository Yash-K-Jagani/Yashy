# Determinism

A program that asks for the same inputs and the same target produces the same
bytes. The compiler does not guess whether a function is pure: it checks the
effects declared on the item.

## Enforced rule

**DET-1 — a pure function cannot observe the environment.** A function
declared pure that reads time, randomness, a file or a clock is
[E1302](../errors/E1302.md). The check is at the call site of the impure
operation, so the diagnostic names the exact effect that broke the promise.

Corpus: [effects.rs](../../crates/yashy-verify/tests/effects.rs),
[deterministic.rs](../../crates/yashy-driver/tests/deterministic.rs).

## Rules enforced by construction

Some determinism rules name properties of the runtime and the collections
rather than mistakes a program can make, so no diagnostic exists for them.
Each is registered in `codes::PROPERTY_RULES` with the test that proves it,
and `yashyc trace --fail-orphans` fails while any proof is missing:

- **DET-2 — seeds are explicit.** Under `--deterministic` the seed is the
  process input `YASHY_DETERMINISTIC_SEED`; the `rand` module offers draws
  and a mode query but no seed-setting call, so no hidden global can be
  mutated behind a draw. Proof:
  [deterministic.rs](../../crates/yashy-driver/tests/deterministic.rs)
  (the same explicit seed fixes every draw; a different seed is a
  different run).
- **DET-3 — insertion order where promised.** `ordered_map` (and
  `collections.Map`/`Set`) return keys in first-insertion order, and
  remove-then-reinsert moves a key to the end. The built-in hash `map`
  promises no iteration order: its table order is deterministic for a
  given insertion history but unspecified, and programs must not depend
  on it. Proof:
  [ordered_map.ya](../../crates/yashy-driver/tests/programs/stdlib/ordered_map.ya).
- **DET-5 — layout is a compiler fact.** `sizeof`/`alignof`/`offsetof`,
  `inspect --layout` and the emitted IR all read the one layout table.
  Proof: [layout.rs](../../crates/yashy-driver/tests/layout.rs) (the
  three-way agreement), and the `align` note in `--opt-report`, which
  cites DET-5.

DET-4 (output is byte-stable) is enforced by [E1405](../errors/E1405.md)
plus the deterministic-mode and reproducibility suites. Under
`--deterministic` the fixed seed and the fixed virtual clock are DET-4's
mechanism, not separate rules: the same program, inputs and target
produce the same bytes because those two ambient inputs are pinned.

Corpus: [deterministic.rs](../../crates/yashy-driver/tests/deterministic.rs),
[ordered_map.ya](../../crates/yashy-driver/tests/programs/stdlib/ordered_map.ya),
[layout.rs](../../crates/yashy-driver/tests/layout.rs).

## Byte stability

Generated docs, completions, diagnostics and JSON reports are byte-stable
across runs and operating systems: sorted where order is not semantic, no
timestamps, no absolute paths in the body. The golden tests pin the committed
copies. A mismatch is a compiler bug, not a formatting difference.

Corpus: [reproducible.rs](../../crates/yashy-driver/tests/reproducible.rs),
[docs.rs](../../crates/yashy-driver/tests/docs.rs).
