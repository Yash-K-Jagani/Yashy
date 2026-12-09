# Execution traces

A trace is a recorded deterministic run. `yashyc record` writes one,
`yashyc replay` checks it, and `yashy-lsp --dap` uses one as the script for a
debug session. The file is JSON: a header that pins what produced the run,
then the event lines the runtime emitted.

```console
$ yashyc record examples/workers/main.ya --out workers.yat
recorded workers.yat
$ yashyc replay workers.yat
trace: 8912 events, program 3f2a…, compiler c83c…, target x86_64-linux
```

## The header

Every trace carries `schema_version` (1), `tool` (`record`), `program_hash`,
`compiler_hash` and `target`.

- `program_hash` is FNV-1a over the source text. Replay re-hashes the source
  it is given and refuses a mismatch before running anything.
- `compiler_hash` is FNV-1a over the `yashyc` executable that recorded the
  run. A different compiler build can emit different event sequences, so
  replay refuses that too. If the executable cannot be read, the field is the
  sentinel `unreadable`, which is a mismatch, never a wildcard.
- `target` is `<arch>-<os>` (for example `x86_64-windows`). A trace is not
  portable across targets.

Validation is `yashyc replay --source <file.ya> <trace.yat>` or, for
`replay --to`, the `--source` argument it already needs. A refusal names the
field and the two values; it never approximates a decision the recorder did
not see.

## The events

One event per line, whitespace separated:

```text
seq kind size pc ptr stack0,stack1,stack2
```

`seq` counts from 1 and is the handle the debugger steps with. `kind` is the
event kind below. `size` is the allocation size, transfer size or clock value
that belongs to the kind. `pc` is the caller address **relative to the image
base**, so a position-independent executable records the same number every
run and the symbolizer can resolve it; `ptr` carries the object's handle
(channel, mutex or task) for the concurrency kinds and is otherwise 0.
`stack0..2` are the recorded return addresses; only `stack0` is guaranteed.

| Kind | Name | Meaning |
|---|---|---|
| 1 | `alloc` | a zeroed allocation, `size` bytes |
| 2 | `free` | a release, `size` bytes |
| 3 | `task_start` | a task began running |
| 4 | `task_end` | a task finished |
| 5 | `io` | an I/O completion |
| 6 | `clock` | a clock read, `size` is the value |
| 7 | `alloc_uninit` | an `alloc_uninit` site |
| 8 | `task_yield` | a scheduler yield |
| 9 | `task_create` | `thread_spawn`, `ptr` is the new task |
| 10 | `lock_acquire` | a mutex acquired, `ptr` is the mutex |
| 11 | `lock_release` | a mutex released |
| 12 | `chan_send` | a channel send, `size` bytes, `ptr` the channel |
| 13 | `chan_recv` | a channel receive, `size` bytes, `ptr` the channel |

Kinds 8–13 exist only under the deterministic scheduler, which is what gives
the trace a stable order; the OS-thread runtime records the allocation, I/O,
clock and task events but not a total order of lock and channel hand-offs.

`normalise` replaces every address-shaped token (more than four hex digits)
with `ADDR` before two traces are compared, and `redact` scrubs the value of
any `password`/`secret`/`token`/`authorization`/`api_key`/`credential` field
and any hex blob of 32 or more characters. The runtime's I/O event carries no
payload today, so this is defence in depth; the pass runs on every recorded
line regardless.

The runtime keeps at most 16,384 events in memory. Past that it drops events
and counts them, and the trace ends with a `# dropped N` metadata line. The
line is not an event: sequence numbers and replay both ignore it.

## Replay and stepping

`yashyc replay <trace.yat>` validates the header and reports the event count.
`yashyc replay <trace.yat> --source <file.ya> --to <seq>` re-executes the
program under the deterministic scheduler, stops at that event, verifies the
recorded prefix line by line, and prints the scheduler and lock state dumped
there.

The debug adapter (`yashy-lsp --dap`) does the same interactively: every stop
re-executes to one sequence, `stepBack` moves one event earlier,
`reverseContinue` jumps to the previous lock or channel event, and a divergence
is a refusal naming the event. A stop at event N replays N events; the stop's
`_yashy.replayed` field reports that cost. The in-process checkpoint ring
(`YASHY_TRACE_CHECKPOINT_EVERY`, documented in [gates](gates.md)) is the
runtime half of a future live-session adapter that would restore the nearest
checkpoint instead of replaying from event 0.

## What a trace does not carry

A trace records events, not state. It has no stack copies, no register values
and no heap pages, so it cannot be used to restore a process. Checkpoints do
carry those things, but they contain absolute addresses and are restorable
only in the process that captured them; that is why they are never written
into the file. FFI memory and host kernel state are outside the deterministic
model and are never part of a checkpoint or a replay guarantee. A checkpoint
page cannot both avoid recording a secret and restore the bytes the secret was
written to, so a redacted span makes stepping across it a refusal rather than
a wrong value.

See [debugging](debugging.md#deterministic-reverse-stepping-dap) for the
editor-facing side and [gates](gates.md) for what each phase guarantees.
