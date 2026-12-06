# Bindgen

`yashyc bindgen` turns a C header into checkable Yashy declarations. The
header is parsed by clang itself (`-Xclang -ast-dump=json`), so the
declarations describe the types clang actually saw, not a second parser's
guess.

```text
yashyc bindgen mathx.h --out mathx.ya --verify
yashyc bindgen mathx.h --check mathx.ya --link libmathx.a
```

## What is emitted

| C declaration | Yashy output |
|---|---|
| `struct Point { int x; float y; }` | `repr(C) pub struct Point { pub x: i32, pub y: f32 }` |
| `int add(int a, int b);` | `unsafe fn add(i32 a, i32 b) -> i32` inside `extern "C"` |
| `enum Color { RED = 1 }` | `pub fn RED() -> int { return 1; }` |
| `typedef unsigned long size_t;` | a substitution at every use site |
| a bitfield | skipped, named in `// Skipped by bindgen:` |
| a union, macro, `static inline` function or function pointer | skipped, named |

Yashy has no top-level `const` item, so an enum constant is a zero-argument
accessor function. Yashy also spells the C scalar types only inside an
`extern` declaration and a `repr(C)` field, so a typedef is substituted at use
sites instead of emitted as an alias that would not check.

Every generated file starts with the header path and the target triple and is
stable across runs: the same header and triple produce the same bytes.
`--check` compares a checked-in file with the generator and fails when it has
drifted, naming the command that regenerates it.

## Layout is checked, not assumed

`--verify` compiles two probes on the target:

- a C probe that prints `sizeof`, `_Alignof` and `offsetof` for every emitted
  struct, and
- a Yashy probe that prints the same facts for the generated declarations.

A mismatch is a non-zero exit with both rows printed, so a wrong field type or
order is a failed command rather than undefined behaviour at run time. The
probe drops any `link` clause first: it needs only the layouts, and the
library the bindings name lives beside the real file.

## Options

| Option | Meaning |
|---|---|
| `--out <file.ya>` | Write the declarations here. Without it only the report is printed. |
| `--check <file.ya>` | Compare with an existing binding without writing; exit `1` on drift. |
| `--include <dir>` | Add a header search directory (repeatable). |
| `--define <name>` | Define a preprocessor name (repeatable). |
| `--allow <symbol>` | Emit only these free functions/structs (repeatable). |
| `--target <triple>` | Parse and probe for this triple instead of the host. |
| `--link <path>` | Write the `extern "C" link "<path>"` clause. |
| `--verify` | Compare struct layouts against a compiled C probe. |
| `--json` | Report `header`, `structs` and `skipped` as one JSON object. |

## Calling the library

The generated `extern "C"` block opens with `link` when `--link` is given:

```yashy
extern "C" link "fixlib.o" {
    unsafe fn add(i32 a, i32 b) -> i32;
    unsafe fn point_flags(*mut Point p) -> u32;
}
```

C scalar types are exact widths, so a call site spells them: `add(20 as i32,
22 as i32)`. A struct field of a C type is read as that type and cast to a
Yashy type (`p.x as int`).

## What bindgen does not do

Bindgen is not a C compiler and does not invent declarations it cannot spell.
A bitfield, anonymous member, union, macro, `static inline` function or
function pointer is listed in a `// Skipped by bindgen:` comment (and in
`--json`'s `skipped`). That is a named gap a caller can fill by hand; it is
never a silently packed read.

See [the interop matrix](interop-matrix.md) and `--test bindgen`.
