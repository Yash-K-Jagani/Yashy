# The C boundary

A Yashy program reaches C through an `extern` declaration. The declaration is
the whole interface: it names the symbol, fixes the calling convention and the
parameter types, and states that calling it is `unsafe`. Nothing about a C
function is inferred, and no C header is parsed.

## A declaration names a C symbol

**FFI-1.** An `extern` block declares one C function per `unsafe fn`. The
linker symbol is the declared name unless `link_name "symbol"` says otherwise;
an optional `link "name"` after the ABI string names the library to link.

```yashy
extern "C" link "m" {
    unsafe fn c_sqrt(f64 x) -> f64 link_name "sqrt";
}
```

**FFI-2.** `link_name` is meaningful only on a declaration inside an `extern`
block, and its value must be a non-empty string literal: a Yashy `fn` already
has a symbol, and a computed name is not known until run time. Anything else is
[E0901](../errors/E0901.md).

Two declarations that resolve to one symbol describe one C function. They may
share it only when their parameter and return types agree; disagreeing
signatures are [E0900](../errors/E0900.md), because one of the two is lying
about what the symbol is. The checker keeps definitions and declarations in one
flat namespace, so a program that both defines `strlen` and declares C's
`strlen` is also [E0900](../errors/E0900.md) — a call through the declaration
would reach the Yashy body.

Corpus: [libc.ya](../../crates/yashy-driver/tests/programs/libc.ya),
[c_names.ya](../../crates/yashy-driver/tests/programs/c_names.ya).

## A call is the unsafe act

**EFFECT-2.** The declaration is written `unsafe fn`, and every call is written
`unsafe call(...)`. The marker sits on the call, not only on the declaration:
handing bytes to C is where the program leaves the guarantees Yashy checked.

An unannotated `fn` that makes an `unsafe` call simply has the inferred
`unsafe` effect. A function that declared `pure`, `io` or `async` promised a
body without one, so an `unsafe` call inside it is [E1301](../errors/E1301.md).
An `unsafe fn` may of course make the call.

Corpus: [effects.rs](../../crates/yashy-verify/tests/effects.rs),
[libc.ya](../../crates/yashy-driver/tests/programs/libc.ya).

## Variadic arguments are unchecked

**FFI-3.** `...` is allowed only as the last parameter of a declaration inside
an `extern` block. On a Yashy `fn`, in a function type, or anywhere but the end
of an `extern` signature it is [E0902](../errors/E0902.md).

At a variadic call, every argument after the fixed parameters is passed as
written. The C function reads those bytes by the format string's rules, not by
a type Yashy checked, so the call is `unsafe` like any other and the widths are
spelled at the call site (`42 as i32`, not an `int`).

Corpus: [libc.ya](../../crates/yashy-driver/tests/programs/libc.ya).

## C pointers carry no uniqueness

**ALIAS-2.** An owning pointer `*mut T` is linear: Yashy knows one path reaches
its allocation. A pointer that came from C — `*const T`, or the bare `*T` an
`extern` signature uses — carries no such promise. C may hold another pointer
to the same bytes, free them on another thread, or return an address that was
never valid, and no uniqueness assumption crosses the boundary on its own.

Reading or writing through such a pointer outside an `unsafe` block is
[E1406](../errors/E1406.md). The block is the one place a reader, a reviewer
and `yashyc verify --inventory` can see that the program took responsibility.

Corpus: [unsafe_alloc.ya](../../crates/yashy-driver/tests/programs/unsafe_alloc.ya),
[libc.ya](../../crates/yashy-driver/tests/programs/libc.ya).

## Null crosses as `Option`

A C pointer is the one null-carrying value at the boundary. The null niche makes
`Option[*const T]` the same size as `*const T` inside Yashy, with null spelling
`None`; a `Some` is the non-null address. In the other direction, `None` is
passed as a null pointer, which is what a C function expects for an absent
argument.

The runtime's `getenv` is the worked case: an unset name is `None`, a set one
is `Some(address)`, and `free(None)` is a no-op because libc accepts null.

Corpus: [null_ffi.ya](../../crates/yashy-driver/tests/programs/null_ffi.ya).

## A signature carries scalars, not aggregates

**FFI-4.** An `extern` parameter and return type is a value the C calling
convention passes in a register: the C integers (`i8`, `u16`, `u32`, `usize`,
…), `int`, `float`, `bool`, `char`, a pointer, a `string`, or a fieldless
`repr(C)` enum. A `repr(C)` enum is a C `int`; the call passes its tag.

A struct, a fixed array, a non-pointer `Option`, a `Result`, a tuple or a
function value has no single ABI spelling across x86-64 SysV, Windows x64 and
AArch64, and the emitter does not lower that choice. Each is
[E0903](../errors/E0903.md), and the diagnostic names the pointer form:
`*const T`/`*mut T` for a struct, `*const T` and a length for an array,
`Option[*const T]`/`Option[*mut T]` for a nullable pointer.

**FFI-5.** The ABI string is `"C"` or `"system"`, its alias on every supported
platform. `"stdcall"`, `"fastcall"` and `"vectorcall"` name conventions that do
not exist on the 64-bit targets this compiler builds for, and are
[E0904](../errors/E0904.md) rather than a link error.

Corpus: [ffi_conformance.rs](../../crates/yashy-driver/tests/ffi_conformance.rs),
[null_ffi.ya](../../crates/yashy-driver/tests/programs/null_ffi.ya).

## `repr(C)` fixes the layout

**TYPE-7.** `repr(C)` is a clause on a `struct`, an `object` or a fieldless
`enum`, and nowhere else: a function, `impl`, `import` or `extern` block has no
value to lay out, and an `enum` with payloads has no C `enum` shape. Applying
it to one of those, or naming any representation other than `C`, is
[E0106](../errors/E0106.md).

Inside a `repr(C)` declaration the C spellings `u8`, `i8`, `u16`, `i16`, `u32`,
`i32`, `u64`, `i64`, `usize`, `isize`, `f32` and `f64` are licensed, and the
fields are laid out by C's rules in declaration order. `sizeof`, `alignof` and
`offsetof` report that layout.

**TYPE-9.** `offsetof(T, f)` accepts only a `repr(C)` struct and one of its
fields. Yashy's own struct layout is the compiler's business and may change; a
`repr(C)` struct's layout is the C ABI's, which is the fact `offsetof` needs.
Anything else is [E0108](../errors/E0108.md).

Corpus: [repr_c.ya](../../crates/yashy-driver/tests/programs/repr_c.ya),
[repr_c.c](../../crates/yashy-driver/tests/programs/repr_c.c).

## Symbols do not collide

Every Yashy function is emitted as `yashy_fn_<name>`, a prefix no C library
symbol has. Without it, a program that defined `rename` or `strlen` would take
the library's symbol away from the runtime, and the runtime's own call would run
the program's function with the C signature.

Two names keep their spelling: `main` is the platform entry point, and a
qualified name such as a method's `Type.method` contains a `.`, which a C
identifier cannot hold. An `extern` declaration's `link_name` is the escape
hatch for calling a C function whose plain name is already used by a Yashy
function.

Corpus: [c_names.ya](../../crates/yashy-driver/tests/programs/c_names.ya),
[libc.ya](../../crates/yashy-driver/tests/programs/libc.ya).
