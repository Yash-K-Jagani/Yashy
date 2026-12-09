# Checkpoint step-back — design

Status: scoped 2026-12-08. This document answers the design questions the
phase 10 plan left open for backward stepping
(`docs/superpowers/plans/2026-11-15-phase-10-concurrency-parallelism.md`,
Task 7 Step 3) and that `docs/gates.md` carries as the remaining
checkpoint row. It is a design, not an implementation: no code lands
with it. The implementation phases and their gates are at the end.

## What exists today

- `yashyc record` writes a schema-1 JSON trace (`crates/yashy-driver/src/
  record.rs`): header pins `program_hash`, `compiler_hash`, `target`;
  `events` is a list of opaque, address-normalised strings. Replay
  refuses a mismatched header and never approximates a decision the
  recorder did not see.
- The runtime trace (`yashy_trace_record`, lines
  `seq kind size pc ptr s1,s2,s3`) has kinds 1–9: alloc, free,
  task start/end, io, clock, alloc-uninit, task yield, task create.
  There are no lock or channel kinds yet.
- Deterministic mode (`YASHY_DETERMINISTIC=1`, `sched.c`) is a
  cooperative fiber scheduler on the program's own thread: FIFO ready
  queue, virtual clock advancing only on sleep, seeded RNG. It is
  opt-in and already the mode replay drives.
- The LSP has no debug adapter and no DAP reverse stepping; the plan's
  `crates/yashy-lsp/src/debug.rs` was never created.
- The runtime records no heap, lock or channel snapshot. That absence
  is the whole remaining problem; everything above is reusable.

## The four design questions

### 1. What state does a checkpoint contain?

A checkpoint is taken only in deterministic mode, at an event
boundary (between trace events, never mid-event), and contains
everything the deterministic scheduler needs to resume
bit-identically:

- **Scheduler**: virtual clock, RNG state, ready-queue order, and per
  task: handle id, state (ready/running/blocked/done), and a copy of
  its fiber stack plus its saved `ucontext`. Stack buffers are already
  runtime-owned (`sched.c`), so copying them is defined behaviour.
  **Platform split (found while scoping phase 2, 2026-12-08):** a
  POSIX `ucontext_t` is a plain struct and byte-copyable; a Windows
  fiber's context is an opaque OS object and is not. Mid-execution
  restore by stack/context copy is therefore POSIX-only. On Windows
  the same observable state is reached by restart-and-replay:
  re-execute from the start applying recorded decisions, which in
  deterministic mode rebuilds heap contents and addresses exactly
  (the same allocation sequence), with checkpoints bounding only the
  re-execution distance. Phase 2 is thus two mechanisms behind one
  interface — snapshot restore where contexts are copyable,
  bounded re-execution elsewhere — and the `reverse_step` gate is
  written against the interface, not the mechanism.
- **Channels**: for every live channel, its id, capacity, the queued
  values in order, and the blocked sender/receiver task ids. Queued
  values are words (the channel ABI moves one word per element) and
  may be pointers into the runtime heap; they stay valid because the
  heap below is restored to the same addresses (see 2).
- **Locks**: for every live mutex/condvar/RwLock, owner task id, hold
  count, and generation counter. Barrier state (arrived count,
  generation) rides with it.
- **Heap**: a copy of every allocator pool page in use at the
  checkpoint — size-class pools included — plus the allocator's own
  bookkeeping (free lists per class, live count). Large allocations
  served outside the pools are already whole blocks; they are copied
  too. Copying whole in-use pages is deliberately simple: dirty-page
  tracking (write-protect faults) is a later optimization, not a
  correctness requirement, and the budget (question 3) bounds the cost.
  *Implemented 2026-12-08 as a block catalogue instead of page copies:*
  the runtime serves every block from libc through one interface
  (`alloc_interface.c`), so with `YASHY_CHECKPOINT_HEAP=1` that
  interface records each block's pointer, size and liveness and retains
  freed blocks, a capture copies the live blocks' bytes plus the
  size-class bins and the tracked live-allocation counter, and a restore
  copies them back, releases the blocks created after the capture and
  refuses on a missing address. The observable guarantee (bytes,
  liveness and the leak count rewind, addresses do not alias) is the one
  this bullet asks for; retained frees are the debug-mode price.

What a checkpoint does **not** contain: OS-thread state (deterministic
mode has one thread by construction), FFI memory the program wrote
through raw pointers (not runtime-owned, cannot be snapshotted
soundly — see refusals), and host kernel state behind `io` events
(their results are in the trace; re-executing them is not).

### 2. How does step-back work?

Restore the nearest checkpoint at or before the target event, then
replay forward applying the recorded decisions (scheduler choices,
clock values, RNG outputs, io results) until the target event is
reached. Forward replay is the existing replay engine; it already
refuses to guess an unrecorded decision, and inside a restore it must
refuse the same way.

Two consequences are pinned by tests, not by hope:

- Backward then forward stepping lands on the same observable state
  (task states, channel contents, lock owners, heap bytes at sampled
  addresses) as having stepped forward directly.
- The heap addresses after a restore are the recorded ones. That
  holds because replay re-executes the same allocation sequence
  through the same size-class allocator in deterministic mode; the
  checkpoint copy is what makes the *contents* right, the sequence is
  what makes the *addresses* right.

### 3. What does it cost, and what bounds it?

A checkpoint every N events (default 256, named in the trace summary
line the plan's demo shows) with a total checkpoint memory budget.
The budget is the recorder's `--record-max-bytes` cap extended to
checkpoints: when the budget is exhausted the recorder stops writing
new checkpoints (earlier ones stay valid) and marks the trace;
stepping back before the earliest surviving checkpoint is refused
with that reason named. A step backward therefore costs at most N
replayed events plus one restore, and both numbers are reported by
`step-back` output (`checkpoint 2 of 35, replayed 68 events`).

### 4. What is refused, and why?

Refusals are the feature, not the absence of it:

- **Non-deterministic traces**: no checkpoints exist, step-back is
  refused and the remedy is to record with `--deterministic`.
- **Cross-target restore**: `ucontext` and pool layout are
  platform-specific; a checkpoint is valid only on the recorded
  target, consistent with the existing header refusals (compiler
  hash, target, program hash). The remedy is "record again".
- **FFI writes in the replay interval**: if any event between the
  checkpoint and the target is an FFI call that could have written
  raw memory, the restored view of that memory is not provable, so
  the step is refused and the event is named. (Events are the
  runtime's; an FFI call is visible as an `io`-family event with a
  call-site pointer.)
- **Before the first checkpoint / past a truncation marker**: refused
  with the marker named, never shown as a guess.

## Trace format

The trace file stays schema 1: events are strings, and checkpoints are
**not** serialized into it. A checkpoint contains absolute stack
pointers, saved `ucontext` register values and absolute heap addresses,
so one written by a process cannot be restored by another — even on the
same target, address-space layout differs. Writing checkpoint records
would promise a restore the format cannot keep, so nearest-checkpoint
stepping is an in-process session capability (the ring above) and the
file keeps its recording/replay role. Schema 2 is withdrawn rather than
deferred: a future format that points at checkpoints must first pin the
address-space layout and then store each checkpoint as an opaque,
hashed blob, not as portable state.

The redaction rule still stands for any future serialized checkpoint and
is the reason that is hard: redaction applies to payloads exactly as to
events (`record::redact`), and bytes a secret was written into must not
be written to the trace — a page containing a redacted span would be
stored with that span zeroed and the record marked, which makes stepping
back across it a refusal for the same reason as FFI. Stated plainly:
**a checkpoint cannot both avoid recording a secret and restore the
bytes the secret was written to.**

Lock and channel trace events (kinds 10–13: lock acquire/release,
channel send/receive with handle id) are a prerequisite slice: without
them the replay between checkpoints cannot be driven through lock and
channel decisions, and the debugger cannot name what it stopped on.

## Implementation phases

1. **Typed lock/channel events.** Runtime trace kinds 10–13 recorded
   in both modes, parsed by `trace.rs`, named by `yashyc trace
   --events`. Gate: existing trace tests plus a program whose lock and
   channel hand-off order appears in the trace and is identical
   across two deterministic runs.
2. **Checkpoint capture and restore.** `sched.c` gains
   capture/restore of the state in question 1 (snapshot restore on
   POSIX, bounded restart-and-replay on Windows per the platform
   split above), invoked by the driver every N events when recording
   in deterministic mode; format schema 2; restore refuses on hash
   mismatch. *Phase 2a landed 2026-12-08 (restart-and-replay, both
   OSes):* the trace stop hook dumps scheduler/lock state at a target
   sequence and `yashyc replay --to <seq>` re-runs deterministically
   to it, verifying the recorded prefix — `--test reverse_step`
   passes. The re-execution distance is unbounded until true
   checkpoints (2b) land; the dump covers scheduler and lock state,
   not heap pages. *Phase 2b runtime core landed 2026-12-08 (POSIX):*
   `yashy_sched_checkpoint_capture/restore` copy the virtual clock,
   task states, fiber stacks, `ucontext`s, blocked-transfer stashes,
   channel rings/wait queues, ready order and (through a runtime
   bridge) mutex holders; a worker rewound from a capture replays its
   sends and gets its held mutex back. `cargo test -p yashy-runtime
   --test sched` is the gate; Windows refuses capture by name. The
   block catalogue (`alloc_interface.c`, enabled by
   `YASHY_CHECKPOINT_HEAP=1`) gives the same checkpoint heap bytes and
   liveness: frees are retained while tracking, a capture copies live
   block bytes, the size-class bins and the leak counter, and a restore
   copies them back and releases the blocks allocated after the capture.
   Remaining for 2b: the trace-format question, settled below (schema 1,
   no serialized checkpoints). DAP reverse stepping (phase 3) landed
   separately over restart-and-replay, not by hosting this ring. *Ring
   landed 2026-12-08 (POSIX):*
   `yashy_sched_checkpoint_ring_configure/note/nearest` takes a
   checkpoint every N trace events, stops at the byte budget or the
   64-slot ring, and returns the nearest checkpoint at or before a
   target with its position and replay distance; the `ring` scenario in
   `tests/sched.c` rewinds to the nearest checkpoint ≤ event 2 and
   requires the forward replay's per-step heap bytes and mutex holder
   to equal the first pass. Gate:
   `cargo test -p yashy-driver --test reverse_step` — a recorded
   multi-task program steps backward over a channel receive and a
   lock acquire, sees the same values forward stepping saw, resumes
   to the identical end state, and the three refusal cases above each
   refuse by name.
3. **Debugger surface.** DAP `supportsStepBack`/`reverseContinue` in
   the LSP (creating the `debug.rs` the plan named) over a recorded
   trace, so an editor session steps backward without the original
   process. Gate: a DAP-level test driving launch-on-trace,
   reverseContinue, and a variables read at the earlier stop.
   *Adapter landed 2026-12-08:* `yashy-lsp --dap` builds once, records
   one deterministic run, and every stop re-executes to one event
   sequence after verifying the recorded prefix. `stepBack` moves one
   event, `reverseContinue` to the previous lock/channel hand-off
   (refusing by name when there is none), the scheduler scope exposes
   the runtime dump, and each stop reports its replay count and wall
   time. `cargo test -p yashy-lsp --test reverse_step` pins the step
   sequences and requires the same event to expose identical state
   from both directions. The adapter does not host the ring: a restore
   excludes main's stack and context (main drives the rewind), so a
   live session could not step main backward, and an editor's step-back
   must move main. Restart-and-replay is the phase-3 mechanism; the ring
   stays the in-process primitive for a worker-focused session. Phase 3
   is met.

Each phase lands on its own, in order; phase 1 is useful without 2
and 3, which is why it goes first. The phase 10 gate row
(`cargo test -p yashy-lsp --test reverse_step`, backward and forward
stepping agree, checkpoints bound the work, a cost is measured) is
phase 3's gate; phases 1–2 carry their own rows in `docs/gates.md`
as they land.

## Non-goals

- Step-back in the normal (multi-threaded, non-deterministic) runtime.
- Cross-OS, cross-architecture or cross-toolchain restore.
- Snapshotting FFI-owned memory or host kernel state.
- Whole-process register capture outside the deterministic scheduler.
- A flight-recorder streaming mode; recording stays local, opt-in and
  capped.
