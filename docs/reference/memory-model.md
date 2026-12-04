# Memory model

## Allocation is zeroed

**OWN-ZERO.** Every byte a safe `alloc` hands out is zero. A program cannot make
its output differ between runs by reading uninitialised memory, because there is
no such state on the safe path. The allocator memsets every byte before it
returns a block, on both the normal and the small-allocation path.

An explicit uninitialised allocation is deliberately absent: it is an `unsafe`
operation and belongs with the `unsafe` block work. A spelling that is not
implemented is not silently safe. `alloc_uninit` is the one exception, and it is
[E1405](../errors/E1405.md) outside `unsafe`.

Corpus: [alloc_zeroed.ya](../../crates/yashy-driver/tests/programs/alloc_zeroed.ya),
[unsafe_alloc.rs](../../crates/yashy-driver/tests/unsafe_alloc.rs).

## There is no `Drop`

**OWN-6.** Release is explicit. There is no destructor that runs at scope exit;
`defer` releases at scope exit and `.free()` releases a value the program owns.
Arrays, maps, channels, mutexes and built strings are released with `.free()`,
and a value that is still owned at the point it is dropped is a
[leak](../errors/E1000.md) (**OWN-2**).

Corpus: [defer.ya](../../crates/yashy-driver/tests/programs/defer.ya),
[leaks.rs](../../crates/yashy-driver/tests/leaks.rs).

## Pointers have two kinds

**ALIAS-1.** An owning `*mut T` can be transferred but not silently copied: a
second copy of the same ownership without `move` is
[E1005](../errors/E1005.md). An FFI `*const T` or `*T` is a borrowed address
that the compiler does not own; dereferencing one outside an `unsafe` block is
not permitted by the effect rules.

**OWN-3.** A partial move out of a struct leaves the rest unusable; the checker
reports [E1002](../errors/E1002.md) rather than letting a later field read see
a hole.

Corpus: [ffi_deref.rs](../../crates/yashy-driver/tests/ffi_deref.rs),
[null_ffi.ya](../../crates/yashy-driver/tests/programs/null_ffi.ya).

## Arenas are scoped

**OWN-4.** A value allocated in an `arena { }` block cannot outlive that block;
an attempt to return one is [E1003](../errors/E1003.md).

**OWN-5.** An arena is released once. Calling `.free()` on an already released
arena is [E1004](../errors/E1004.md), not a double free.

Corpus: [arena.ya](../../crates/yashy-driver/tests/programs/arena.ya).

## Provenance and `noalias`

The optimizer may assume that two distinct owning pointers to live allocations
do not alias, because ownership makes such a pair unrepresentable in safe code.
This is a permission the verifier grants, not a fact the programmer promises.
The aliasing rules that cannot yet be checked statically are listed on the
[aliasing page](aliasing.md).

A pointer's provenance is the allocation it names. An owning `*mut T` is
produced by `alloc`, `alloc_bytes`, an arena or `stack_alloc`, and has no null
value; a C pointer (`*const T` or a bare `*T` in an `extern` declaration) is a
borrowed address with no uniqueness promise. The verifier proves the parameter
facts and emits only what it proved:

- `nonnull` on every `*mut T` parameter, because the type has no null value;
- `align N` from the pointee's ABI alignment when the layout is known;
- `noalias` when the body never lets the parameter escape (return, store, call
  argument, field, move, closure capture or reassignment);
- `readonly` when the body neither writes through the parameter nor lets it
  escape; `.free()` counts as a write.

No attribute is a claim about an aggregate: `Option[T]`, a slice, a view and a
function value are not pointer parameters in the emitted signature, and a C
pointer gets no uniqueness fact. `dereferenceable(N)` is deliberately absent
because no pointer parameter carries a length. A fact the pass cannot prove is
simply missing, which costs optimization and never correctness;
`yashyc build --opt-report` names the rule behind every attribute it emitted.

Corpus: [attributes.rs](../../crates/yashy-codegen/tests/attributes.rs),
[opt_report.rs](../../crates/yashy-driver/tests/opt_report.rs).

## The null niche

**LAYOUT-NICHE.** No type exploits a spare bit pattern today. `yashyc inspect
--layout` reports `"niche": null` for every type, and the backend has no
ABI-safe encoding for one.

`Option[*const T]` is the null-carrying form, but only at the C boundary: inside
Yashy it stays the tagged aggregate `{ i8, ptr }`, while across `extern "C"` it
is a nullable pointer with `None` as null. There is no `null` literal; a null
returned by C arrives as `None`, never as a forged `Some`. A niche moves into
the layout only with an ABI-safe encoding, a layout test and an FFI round-trip,
because a shortcut there would make the C and Yashy views of one value disagree.

Corpus: [null_ffi.ya](../../crates/yashy-driver/tests/programs/null_ffi.ya),
[inspect.rs](../../crates/yashy-driver/tests/inspect.rs).

## Stack allocation

**STACK-1.** `stack_alloc(n)` reserves `n` `int` slots in the current frame.
The count is a positive literal, so the `alloca` is sized; the block is zeroed
exactly like a safe `alloc`, and `dealloc` on the binding is elided.

**STACK-2.** The pointer cannot escape the function. Returning it, storing it,
handing it to a spawned task or sending it on a channel is an error, because the
frame it names is gone when the call returns.

**STACK-3.** The reservation is bounded. A frame may reserve at most 4096 bytes,
and a call cycle that contains a reservation is
[E1202](../errors/E1202.md): unbounded recursion would repeat the reservation
until the frame overflowed, no matter how small each one is.

Corpus: [stack_alloc.ya](../../crates/yashy-driver/tests/programs/stack_alloc.ya),
[stack_depth.rs](../../crates/yashy-verify/tests/stack_depth.rs).
