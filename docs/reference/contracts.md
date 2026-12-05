# Contracts

## A clause is a proof obligation

A function states what its caller must establish with `requires` and what it
promises with `ensures`. Both sit between the signature and the body, any
number of them, in either order. The canonical layout puts one clause per
indented line and the body's brace on its own line:

```yashy
fn positive(int n) -> int
    requires n > 0
    ensures result > 0
{
    return n;
}
```

A clause the verifier cannot prove is [E1100](../errors/E1100.md). The
diagnostic names the obligation (`requires`, `ensures` or `invariant`), the fact
it could not establish, and the clause's source text. The clause is enforced:
`verify`, `build`, `run` and `test` refuse the program. `check` is the type
checker and does not discharge contracts, so a program can type-check and still
fail `verify`.

A contract is erased. Code generation emits no check, and a clause costs
nothing at run time; the verifier is the only reader.

Corpus: [E1100](../errors/E1100.md),
[contract_unsat.ya](../../crates/yashy-driver/tests/verify_corpus/contract_unsat.ya).

## Preconditions are assumed inside and owed outside

A `requires` clause is the caller's promise, so the verifier assumes it inside
the body and owes it at every call site. `positive(0)` cannot satisfy
`n > 0`, so the call is [E1100](../errors/E1100.md); `positive(1)` discharges
it. A caller that cannot prove the clause has three ways to make the fact
visible: pass a value whose range implies it, narrow the argument with a branch
such as `if n > 0 { positive(n); }`, or add a `requires` of its own so the
obligation moves one call further up.

A precondition is checked wherever the call appears, including when the call is
an argument to another call.

Corpus: [contract_requires.ya](../../crates/yashy-driver/tests/verify_corpus/contract_requires.ya),
[contracts.rs](../../crates/yashy-verify/tests/contracts.rs).

## Postconditions are checked at every return

An `ensures` clause sees a binding named `result` holding the returned value.
It is checked at every `return`, so a function with two exits owes the clause
twice. `result` exists only in the clause: the body cannot name it.

A postcondition that follows from the precondition is silent; a postcondition
the return does not establish is [E1100](../errors/E1100.md) on the clause. The
fix is to return a value the domain can see, or to add a `requires` that
implies the promise.

Corpus: [contract_ensures.ya](../../crates/yashy-driver/tests/verify_corpus/contract_ensures.ya),
[contracts.rs](../../crates/yashy-verify/tests/contracts.rs).

## Loop invariants

`while` takes an `invariant` clause on the line after its condition, before the
body's brace:

```yashy
while n > 0
    invariant n >= 0
{
    n -= 1;
}
```

The invariant must hold the first time the head is reached, so it is
established before the loop. It is assumed at the head, must be preserved at the
back edge, and is checked at every `continue`. The body is checked with the
condition known true, so `n > 0` narrows `n` before `n -= 1` and the invariant
survives the widening step. Once the loop ends it is still a known fact. An
invariant the body breaks is [E1100](../errors/E1100.md) at the back edge; an
invariant that does not hold at the first iteration is reported at the loop.

Corpus: [contract_invariant.ya](../../crates/yashy-driver/tests/verify_corpus/contract_invariant.ya),
[ref_stmts.ya](../../crates/yashy-driver/tests/programs/ref_stmts.ya).

## What the prover can see

The domain reasons about integers with an interval and a congruence. It knows
what a literal is, the range a parameter's type allows, what an assignment
wrote, what a branch or a loop condition proved, and the length of a slice whose
length is written down.

It does not know what a call returns, what a field holds, what a division
yields, or anything about floating point, strings or array elements. A clause
that depends on one of those is unproved, and an unproved clause is reported
rather than assumed. Simplify the clause, or move the fact into a `requires`
that says exactly what the proof needs.

Corpus: [contracts.rs](../../crates/yashy-verify/tests/contracts.rs),
[E1100](../errors/E1100.md).

## Where a clause can be written

A free function declares contracts, and so does each monomorphised instance of a
generic one. A method cannot declare a contract yet, so a contract names a free
function. A trait requirement carries no contract, and a closure has no clause
syntax.

Corpus: [contracts.rs](../../crates/yashy-verify/tests/contracts.rs),
[contract_requires.ya](../../crates/yashy-driver/tests/verify_corpus/contract_requires.ya).
