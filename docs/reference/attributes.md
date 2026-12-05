# Attributes and clauses

Yashy has no `#[...]` attribute system. Every promise a declaration makes is a
keyword clause in the declaration's own spelling: `repr(C)` in front of a type,
`derive(..)` after its name, `cfg(..)` in front of an item, `link_name "x"`
after an `extern` signature. Each clause is parsed, not interpreted from a
string, so a misspelling is a diagnostic and never a silently ignored hint.

## `cfg` is decided before resolution

**CFG-3.** `cfg(..)` takes a key the compiler defines: `windows`, `linux`,
`macos`, `unix`, `arch_x86_64`, `arch_aarch64`, `debug` and `release`. A key
outside that closed set is [E2202](../errors/E2202.md); it is never a condition
that quietly evaluates to false.

**CFG-4.** `cfg` guards exactly three positions: an item, a statement block, or
a struct field. Anywhere else — an expression, a parameter, a `let` — it has no
structural slot to remove and is [E2203](../errors/E2203.md).

The filter runs on the parsed program before name resolution. A disabled branch
is not resolved, checked, verified or emitted, which is why platform-only code
may name functions that do not exist on the current target. One target triple is
the build's single fact: the `cfg` keys, the data layout, the platform libraries
and `clang --target` all read it.

Corpus: [cfg_platform.ya](../../crates/yashy-driver/tests/programs/cfg_platform.ya),
[cfg.rs](../../crates/yashy-driver/tests/cfg.rs).

## `derive` expands into methods

A `derive(Name, ...)` clause on a `struct` or `enum` is declaration data until
the expansion pass. It synthesizes one ordinary inherent method per name, in
declaration order, and those methods are checked by the same passes as
hand-written ones: the same visibility, ownership and codegen rules.

`Debug`, `Eq` and `Hash` are the supported derives. `Encode` and `Decode` are
struct-only codec derives. A duplicate name in one clause is a parse error, and
a name the compiler does not know, a generic enum, or a field whose type the
generated body cannot express is reported with the field or derive named rather
than silently producing a method that cannot work.

Corpus: [derive.ya](../../crates/yashy-driver/tests/programs/derive.ya),
[enum_derive.ya](../../crates/yashy-driver/tests/programs/enum_derive.ya),
[codec_derive.rs](../../crates/yashy-driver/tests/codec_derive.rs).

## `repr(C)` is a layout clause

**TYPE-7.** `repr(C)` is allowed only on a `struct`, an `object` or a fieldless
`enum`; `C` is the only representation name the language has. Applying it to a
function, `impl`, `import` or `extern` block, or writing `repr(Rust)` or
`repr(packed)`, is [E0106](../errors/E0106.md). The clause fixes the field order
and alignment to C's rules and licenses the C integer spellings.

Corpus: [repr_c.ya](../../crates/yashy-driver/tests/programs/repr_c.ya),
[layout.md](layout.md).

## Documentation is data

**DOC-1.** `///` and `/** */` document the item directly below them: a `fn`,
`struct`, `enum`, `object`, `const`, or a method inside an `impl`. A doc comment
with nothing to attach to — before a statement, an expression, or at the end of
a file — is [E2100](../errors/E2100.md).

A doc comment is stored on the item and interpreted nowhere else. `yashyc doc`
is the documentation source of truth: it renders the public surface from the
compiler's own tables, and a `///` is the text it prints.

Corpus: [doc_comments.ya](../../crates/yashy-driver/tests/programs/doc_comments.ya),
[doc.rs](../../crates/yashy-driver/tests/doc.rs).

## Parameter facts are inferred, never written

The attributes on a function parameter in generated code — `nonnull`, `align`,
`noalias`, `readonly` — are promises the verifier proved, not annotations the
source can spell. There is no `noalias` keyword and no way to assert one.

`nonnull` and `align` follow from the parameter's type. `noalias` is emitted
only when the parameter cannot escape, and `readonly` only when it is neither
written nor escaping. An aggregate or a C pointer gets no attribute, and a
caller with no verifier at all gets an attribute-free declaration. The
conservative path is the default, because an attribute the optimizer may rely on
has to be a fact.

Corpus: [attributes.ya](../../crates/yashy-driver/tests/programs/attributes.ya),
[attributes.rs](../../crates/yashy-codegen/tests/attributes.rs).
