# Debugging

`yashyc debug <file.ya>` builds a program, writes a native debugger's command
file and starts the debugger. It never writes into the project: the binary and
the script live in a temporary directory that is removed when the session ends.

```text
yashyc debug main.ya
yashyc debug main.ya --break work -- --flag value
yashyc debug --binary target/release/app --break main
```

## Backend

LLDB is preferred on every platform. On Windows, the Microsoft Console Debugger
(`cdb`) is used when LLDB is absent. With neither on `PATH`, the command exits
`2` with an install hint. The chosen backend and the script path are printed on
stderr, so stdout stays available to the program being debugged.

## What works today

- The script sets `YASHY_DEBUG=1` in the child. On a fault the runtime prints
  the live task table: task id, function and resume index.
- symbol breakpoints (`--break <fn>`) stop in named functions. With no
  `--break`, the entry point `main` is used.
- A debug build (`yashyc run --debug` or `yashyc debug`) emits LLVM debug
  metadata from HIR spans: one `DISubprogram` per function, one `DILocation`
  per checked statement scoped to its own function, one `DILexicalBlock` per
  nested `{ ... }` scope, and one `DILocalVariable` plus `llvm.dbg.declare`
  per parameter and `let` binding. A binding is scoped to the lexical block it
  is declared in and carries that statement's line, so a debugger shows it only
  while the block is live. An `async fn` names the lowered `poll` function that
  holds its body, so a source breakpoint stops in the body when the task is
  polled, not in the short factory that allocates its frame. The linked object
  has a real `.debug_line` section, so a debugger can break at a source line
  inside a function and `yashyc inspect --addr` can map an address back to the
  declaration's source span.
- `frame variable` shows a local as a typed value. `int`, `float`, `bool`,
  `char`, `string`, `*T`, user structs and user enums carry a DI type; a
  `string` is described as the runtime's `yashy_str` header reached through its
  pointer, which is what lets the summary providers print the text. A local of
  a type with no DI type yet (tuple, slice, map, task, closure) is left out
  rather than described wrongly.
- `yashyc debug` imports the value printers from
  `crates/yashy-runtime/debug/pretty_printers.py`; the compiler embeds the file,
  writes it beside the script, and `command script import`s it before the first
  breakpoint. The providers render `string`, arrays/slices, maps and
  `Option`/`Result` as values rather than addresses.
- Repeat `--break` to stop in several functions; arguments after `--` are
  passed to the debugged program.
- `inspect --human` prints a clickable `path:line:col: signature` line for the same source. `inspect --addr 0x… --binary <path> <source.ya>` resolves an address through `llvm-nm` and the compiler's own index to that function's source span.
- The scripted session in `crates/yashy-driver/tests/debug_session.rs` stops on
  a source line and asserts `frame variable` prints the string local as `'ada'`
  rather than an address, which proves the providers are imported before the
  first stop. LLDB is not required to build or test the compiler, so the test
  is opt-in: set `YASHY_LLDB_TEST=1` (CI does) and a host without LLDB prints a
  skip note instead of failing.

## Deterministic reverse stepping (DAP)

`yashy-lsp --dap` speaks the Debug Adapter Protocol over stdio. You give it a
program, and it records one run under the deterministic scheduler; every stop
then re-executes that run up to one event and verifies the recorded prefix
before showing state, so a divergence is a refusal naming the event rather
than a guess.

```json
{ "type": "request", "seq": 1, "command": "launch",
  "arguments": { "program": "main.ya" } }
```

`stepBack` moves one event earlier, `reverseContinue` moves to the previous
lock or channel hand-off (and refuses when there is none), and `next`/`stepIn`
move one event later. Each `stopped` event carries a `_yashy` block with the
event sequence, the replayed event count and the wall time, so the cost of a
backward step is measured rather than hidden. The `scheduler` scope is the
runtime's own dump: the virtual clock, each task's state (and which channel,
join or timer it is blocked on), channel contents and mutex holders. That is
what makes a concurrency bug visible — at a channel send you see the receiver
blocked with its queue, and at a lock acquire you see the holder.

The adapter steps by restart-and-replay, not by snapshot: `yashyc record`'s
trace file plus re-execution is enough, and no checkpoint is serialized. The
runtime's in-process checkpoint ring (see `docs/gates.md`) is what a future
live-session adapter would host to bound the work of a backward step; today a
step at event N replays N events, and the `_yashy.replayed` field says so.
Source-level variables are native-debugger work (`yashyc debug` and LLDB);
the DAP exposes the scheduler, not DWARF locals.

The gate is `cargo test -p yashy-lsp --test reverse_step`: a scripted session
steps forward and backward over a recorded run and requires the same event to
expose identical scheduler state from both directions.

## What is not there yet

- A scripted debugger session is not part of the default test run: it needs
  LLDB on `PATH` and is opt-in with `YASHY_LLDB_TEST=1`. A host without LLDB
  prints a skip note rather than failing.
- `Option[T]` and `Result[T, E]` locals are described by the synthetic structs
  their summary providers read, not by the checker's exact tag/payload layout.
