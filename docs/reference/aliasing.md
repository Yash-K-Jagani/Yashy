# Aliasing

The object model is Rust-style, not class-based. A type never gains a parent
and a trait never gains fields. Aliasing is decided by ownership, not by a
borrow checker: a value has one owner, and a copy of an owning pointer would
give it two.

## Enforced rules

**ALIAS-1 — owning pointers move.** A second copy of an owning `*mut T` without
`move` is [E1005](../errors/E1005.md).

**ALIAS-2 — FFI pointers may alias.** A pointer that came from C carries no
uniqueness assumption, so it may be dereferenced only inside `unsafe`;
safe code assumes no exclusivity for it. Dereferencing one in safe code is
[E1406](../errors/E1406.md).

**ALIAS-3 — a view has a proved source.** A borrowed view of an owned value
must name the owner it derives from. An unproved source is
[E1403](../errors/E1403.md).

**ALIAS-5 - assumptions are reported.** A proof that assumes an aliasing fact
must list that assumption in the verifier inventory. An unreported assumption
is [E1404](../errors/E1404.md).

Corpus: [alias_corpus.rs](../../crates/yashy-driver/tests/alias_corpus.rs),
[ffi_deref.rs](../../crates/yashy-driver/tests/ffi_deref.rs).

## Rule enforced by construction

**ALIAS-4 — no aliasing assumption crosses a safe call.** Safe Yashy has no
references, so there is no exclusivity for a caller to assert or a callee to
misread: every attribute the optimizer relies on is proved from the defining
body's own facts (ALIAS-1) and reported under ALIAS-5, and a parameter that
escapes gets no `noalias` however it arrived. No program can write the
violating case, so the rule has a proof test instead of a diagnostic. It is
registered in `codes::PROPERTY_RULES` with
[attributes.rs](../../crates/yashy-codegen/tests/attributes.rs)
(`alias_4_no_aliasing_assumption_crosses_a_safe_call`), and
`yashyc trace --fail-orphans` fails while that proof is missing.

The [determinism page](determinism.md) carries DET-2, DET-3 and DET-5 the
same way: properties of the runtime and collections, each proved by a named
test rather than a diagnostic. A diagnostic rule joins the enforced list
only with a diagnostic, a catalog page, a rule id in the traceability
matrix and a test that fires it; a code that can never fire is not
enforcement.

Corpus: [trace.rs](../../crates/yashy-driver/tests/trace.rs), which names
every rule's code or proof, and
[alias_corpus.rs](../../crates/yashy-driver/tests/alias_corpus.rs), which
fires every ALIAS diagnostic.
