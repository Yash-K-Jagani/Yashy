# Typestate

## A handle has a state

A resource handle is not a value the program owns in the linear sense; it is a
handle whose state decides which operations are legal. A mutex is `Unlocked` or
`Locked`, a channel and a socket are `Open` or `Closed`, and a pointer from
`alloc` or `stack_alloc` is `Allocated` or `Freed`. The state is part of the
type's meaning, not a field the program can read or write.

Corpus: [E1400](../errors/E1400.md),
[typestate.rs](../../crates/yashy-verify/tests/typestate.rs).

## An operation requires a state

Each operation requires a particular state and produces another:

- `mutex_lock` requires `Unlocked` and produces `Locked`;
- `mutex_unlock` requires `Locked` and produces `Unlocked`;
- `mutex_free` requires `Unlocked` and produces `Freed`;
- `chan_close` requires `Open` and produces `Closed`;
- `chan_free` accepts `Open` or `Closed` and produces `Freed`;
- `.free()` on a pointer requires `Allocated` and produces `Freed`;
- `net_close` and `net_close_listener` require `Open` and produce `Closed`.

An operation in the wrong state is [E1400](../errors/E1400.md): releasing a
resource twice, or releasing a locked mutex, is the same error.

Corpus: [sync_scope.ya](../../crates/yashy-driver/tests/programs/sync_scope.ya),
[close_sender.ya](../../crates/yashy-driver/tests/programs/close_sender.ya).

## A terminal state is final

`Freed` and `Closed` are terminal. A freed pointer cannot be read or written, a
closed channel cannot send or receive, a closed socket cannot be read or
written. Using a resource in a terminal state is
[E1401](../errors/E1401.md). There is no reopen: a resource that is needed again
is a new resource.

Corpus: [E1401](../errors/E1401.md),
[typestate.rs](../../crates/yashy-verify/tests/typestate.rs).

## State is per binding and meets at the merge

The pass tracks the state of each binding across the control-flow graph the same
way the leak pass tracks release bits. Where two paths meet, the merged state is
the intersection: a resource must be in the same state on every path that
reaches the point, otherwise it is [E1400](../errors/E1400.md) with both states
named. A branch that closes a channel on one arm and leaves it open on the other
therefore fails at the merge, not at either arm.

Corpus: [typestate.rs](../../crates/yashy-verify/tests/typestate.rs),
[E1400](../errors/E1400.md).

## The pass runs with the verifier

Typestate is a whole-program fact, so it is decided by the verifier, not the
type checker. `verify`, `build`, `run` and `test` refuse a program whose handles
are used in the wrong state; `check` reports only what the local types say. The
same pass also owns the race rule ([E1402](../errors/E1402.md)) and the
structured-concurrency rules ([E1701](../errors/E1701.md),
[E1702](../errors/E1702.md)), which are specified with ownership and async.

Corpus: [verify.rs](../../crates/yashy-driver/tests/verify.rs),
[ownership.md](ownership.md).
