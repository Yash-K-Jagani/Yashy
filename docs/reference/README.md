# Language reference

This directory is the normative reference for the 2.0 language. Each page
states what the compiler guarantees, names the rule id for each normative
sentence and links the diagnostic that enforces it. The [error catalog](../errors.md)
is the alphabetical index of codes; this is the rule-oriented reading of the
same facts.

- [Memory model](memory-model.md) — allocation, zeroing, pointers and the
  absence of `Drop`.
- [Ownership](ownership.md) — moves, `move`, `defer`, `.free()` and arenas.
- [Aliasing](aliasing.md) — the owning/FFI split and the view-source rule.
- [Determinism](determinism.md) — what a pure program may and may not observe.
- [Layout](layout.md) — `repr` clauses, alignment and the layout table.
- [Attributes and clauses](attributes.md) — `cfg`, `derive`, doc comments and
  the parameter facts the optimizer may assume.
- [Effects and async](effects.md) — effect declarations, `unsafe` and tasks.
- [The C boundary](ffi.md) — `extern` declarations, `unsafe` calls, C pointers,
  `repr(C)` layout and symbol names.
- [Contracts](contracts.md) — `requires`, `ensures`, loop `invariant` and what
  the verifier can prove.
- [Typestate](typestate.md) — the state a mutex, channel, socket or pointer is
  in, and which operations each state allows.

A rule that has no diagnostic is listed as enforced by construction on the
relevant page, with the test that proves it, and reported by
`yashyc trace --fail-orphans` while that proof is missing. The reference never
claims a rule is checked when it is only written down. The
[traceability matrix](../traceability.md) is the generated index from rule to
code (or proof) to test.

- [Surface grammar](grammar.md) - the lexical structure, reserved words,
  operators and precedence, items, statements, expressions, patterns and types,
  with a runnable sample per section.
