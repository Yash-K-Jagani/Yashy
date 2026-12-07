# 18. Debugging

## What you will learn

- `yashyc run --debug`: the task table a panic prints.
- `yashyc tasks`: the live-task table while the program runs.
- `yashyc profile`: per-function counters, with the overhead measured.

A program that hangs silently is the worst kind of bug: nothing tells you
which piece is stuck. The async debugging surface answers exactly that, in
the vocabulary the executor already has: task id, function, resume index,
and whether the task is running or pending.

## The task table

`yashyc run --debug` runs the child with `YASHY_DEBUG=1`. When the program
panics (or faults on arithmetic), the runtime prints the executor's live
tasks before the process ends:

```text
tasks: 2
task 1 main_task resume=0 state=running
task 2 blocked_on_channel resume=0 state=pending
```

`resume` is the resume index — the next suspension point the task's poll
dispatches on. `state` is `running` while the task is inside its poll and
`pending` while it is queued or suspended.

`yashyc tasks` prints the same table while the program runs
(`YASHY_TASKS_DUMP=1`), so a program that never finishes still shows why.
It is debug builds only: `--release` is refused.

## Catching a fault at a boundary

A panic ends the process. For a long-running program that is often too much: a
web server should answer one bad request with a `500`, not disappear. `guard`
runs a call behind a fault boundary and turns the fault into `None`:

```yashy
fn risky(int value) -> int {
    if value > 3 {
        panic("too big");
    }
    return value * 2;
}

fn main() {
    const ok = guard(risky, 2);
    const bad = guard(risky, 9);
    print(switch ok {
        case Some(v) {
            v
        }
        case None {
            -1
        }
    }, switch bad {
        case Some(v) {
            v
        }
        case None {
            -1
        }
    });
    // => 4 -1
}
```

The fault still prints its position and message on stderr before `guard`
answers `None`, so a caught fault is never silent. The mechanism is a runtime
`setjmp` frame, not an exception: the language has no `catch`, no throw type
and no unwinding tables. One consequence follows from that and is worth
knowing: the abandoned frame's `defer` blocks do not run, so put a guard at a
boundary that ends a unit of work (one request, one job), not around code that
is the only owner of something the rest of the program still needs.

The HTTP server does exactly this: `packages/http/src/server.ya` wraps the
handler call in `guard`, answers `failure_response(500)` on `None`, and keeps
the connection loop alive.


`yashyc profile` measures a program with per-function counters — one
counter per function, incremented on entry and exit — rather than by
sampling. There is no sampling thread: a sampling profiler changes the
scheduling it measures. Self time is total minus children, and the report
prints the instrumentation overhead next to the table, because a number
without its measurement cost is the wrong number:

```text
$ yashyc profile --report counters.json
program: workload
hot                      calls=1        self_ms=     0.009 total_ms=     0.010
small                    calls=10       self_ms=     0.001 total_ms=     0.002
instrumentation overhead: 12.50%
```

`yashyc profile prog.ya` without `--report` builds and times the program;
the per-function table comes from the recorded report. `run --debug`
also writes `.yashy/debug.lldb`, a command file that breakpoints `main`
and dumps the task table on stop (launch it with `lldb -s
.yashy/debug.lldb run`); without a debugger, `YASHY_DEBUG=1` prints the
same table on a panic.
