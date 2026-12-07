# Schema changelog

## v1 (phase 11)

Frozen with the AI-native tooling phase. Payloads: `check`, `verify`,
`test`, `explain`, `doctor`, `expand`, `index`, `context`, `mcp`, `bench`.
Golden payloads live in `crates/yashy-driver/tests/schema_golden/`; the
diff gate is `cargo test -p yashy-driver --test schema_diff`.

`yashy_version` is a build value, not part of the schema: it tracks the
compiler's release version, so the goldens were regenerated when it
became `1.0.0` (2026-11-12). No field was added, removed or retyped —
the schema stays v1.

The `tool` field is the compiler's name, so the `context` and `index` goldens
were regenerated when the binary became `yashyc` (2026-11-15). It is declared as
a free string, so no field was added, removed or retyped and the schema stays
v1; `check`, `verify`, `test`, `explain` and `fmt` report their own verb in that
field and did not move.

The `index` payload gained five additive fields: `ownership_sites`,
`unsafe_sites`, `capability_reads` and `capability_sites` on each symbol, and a
top-level `capabilities` array (2026-12-04). Each is a list of byte spans; no
existing field changed type or meaning, so the schema stays v1. The `index`
golden was regenerated; the other frozen payloads did not move.

The `context` payload gained `untrusted` (a boolean saying the assembled
context is untrusted input) and `injected_instructions` (the prompt-injection
warnings found in it), both additive (2026-12-05). The `context` golden was
regenerated with the same change; the schema stays v1.

The `context` payload's `tokens` count changed when the estimator became
exact GPT-2 BPE counting (vendored merge table, 2026-12-07): same field,
same meaning (tokens in the rendered pack), different count (19 -> 22 on
the golden fixture). No field was added, removed or retyped, so the schema
stays v1; the `context` golden was regenerated.
