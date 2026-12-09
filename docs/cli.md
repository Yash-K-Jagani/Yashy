# Yashy CLI reference

The `yashyc` binary has one command per job. Exit codes are shared:

| Code | Meaning |
|---|---|
| `0` | success |
| `1` | diagnostics or tests failed |
| `2` | usage or configuration error: a bad argument, a missing source, or a toolchain the command needs |
| `3` | internal error: the compiler could not do work it had accepted |

A program's `main` may return an `int`, which becomes its process exit status
when run through `yashyc run`.

## `yashyc build <file.ya>`

Compiles one program to a native executable.

```text
yashyc build main.ya
yashyc build main.ya -o wordcount --release
yashyc build main.ya --emit-ir
yashyc build lib.ya --emit=cdylib --header lib.h -o libdemo.so
yashyc build lib.ya --emit=staticlib
```

| Option | Meaning |
|---|---|
| `-o <path>` | Output path. Default: the source's stem beside the source. |
| `--emit=exe\|cdylib\|staticlib` | Executable (default), a shared library, or a static archive. A shared library links with `-shared` and position-independent objects; a static archive is `lib<stem>.a` (`lib<stem>.lib` on Windows) holding the generated objects and the runtime, so a C consumer links one file. A library target needs no `main`. |
| `--header <path>` | Write a C header from the checked public functions. Functions without a C-compatible signature are named in a comment, never guessed at. The header carries `YASHY_ABI_VERSION` (currently 3), the full `yashy_str` layout including its inline buffer, `yashy_str_len`, `yashy_str_byte_at`, `yashy_str_release`, an `extern "C"` guard, and an ownership marker on every declaration: `YASHY_OWNED` for a result the caller releases, `YASHY_BORROWED` for one it must not free. Strings cross by value, matching the emitted `%yashy_str`. See [C and C++ callers](library.md). |
| `--check` | With `--header`, compare the rendered header with the file instead of writing it. Exits `1` and names the regeneration command when the checked-in header has drifted. |
| `-O0` ... `-O3` | Optimization level passed to `clang`. Default `-O2`. |
| `--release` | Compile out `debug_assert`; default optimization becomes `-O3` unless `-O` is given, and link with ThinLTO. |
| `--no-lto` | Link without ThinLTO. Only for attributing a suspected LTO-only miscompile; see [ThinLTO and `--pgo`](#thinlto-and---pgo). |
| `--pgo` | Build instrumented, train by running the program once, then rebuild with the profile. See [ThinLTO and `--pgo`](#thinlto-and---pgo). |
| `--cpu <tier>` | `portable` (default), `x86-64-v2`, `x86-64-v3`, `x86-64-v4`, `native` (`-march=native`, or `-mcpu=native` on aarch64). The x86-64 tiers are refused for a target of another architecture. |
| `--fast-math` | Allow fused multiply-add; results may differ. |
| `--no-opt=<pass>` | Disable one registered optimization pass for bisecting. See [Optimization passes](#optimization-passes). |
| `--opt-list` | List the passes in order with the bench row each is held to; needs no input. |
| `--opt-report[=json]` | Explain every check and allocation that survived, grouped by function, and stop. See [The optimization report](#the-optimization-report). |
| `--stack-report[=json]` | Show only the allocation placements from the same report: site, stack/heap and the reason. See [The optimization report](#the-optimization-report). |
| `--emit-ir` | Print LLVM IR and stop; do not link. With `--debug-info` the dump is the annotated debug IR: the same metadata a debug build links, so the variable and type tables can be inspected without a toolchain. |
| `--stdlib-source` | Derive the program from source instead of reusing cached IR. The IR cache is neither read nor written, for bisecting a suspected cache problem. |
| `--cache-remote <url>` | Consult a read-through remote cache (`http://host:port`) on a local IR-cache miss, and publish each locally built entry to it. Opt-in and best-effort: every failure is a miss, and a fetched entry is used only when its stored checksum verifies. See [The remote cache](#the-remote-cache). |
| `--runtime-source` | Compile the runtime's C sources instead of linking the archive the compiler was built with. A development path for comparing the two; it is never the default. |
| `--no-verify` | Build without the verifier and stamp `<output>.unverified`. Refused for a program with a contract, or when `YASHY_REQUIRE_VERIFY` is set. See [`--no-verify`](#--no-verify). |
| `--timings` | Print how long each pipeline phase took. See [Timings](#timings). |
| `--jobs <n>` | Threads the front end may parse on. `0` (default) uses one per core; `1` is serial. See [`--jobs`](#--jobs-n). |
| `--target <triple>` | Build for this platform rather than the host. See [`cfg` and `--target`](#cfg-and---target). |
| `--reproducible` | Build for bytes that depend only on the tree: a fixed timestamp, no absolute paths in the IR, and a reproducible link. See [Reproducible builds](#reproducible-builds). |
| `--object-emitter clang\|llc` | Which tool turns one module's IR into an object: `clang` (default) or `llc` (`llc -filetype=obj`, found beside the selected clang, on `PATH`, or at `$YASHY_LLC`). The link still goes through the C driver, which compiles the runtime sources. Sanitizer and coverage instrumentation cannot be spelled by `llc` alone and fall back to the clang path. |
| `--linker clang\|lld` | Which tool performs the final link: the `clang` driver (default), or `ld.lld` invoked directly with the sysroot, startup files and search paths the selected clang reports (found beside clang, on `PATH`, or at `$YASHY_LLD`). The direct path supports Linux ELF, MinGW COFF, MSVC COFF and Mach-O executables (x86-64/aarch64) — no shared/static libraries, PGO or instrumented builds — and refuses other targets by name. For MSVC and Darwin targets the Visual Studio/Windows Kit search paths and the macOS SDK selection are not reachable through clang's `-print-*` queries, so the direct link captures the driver's own composed linker line (`clang -###`, which prints without executing) and runs it with the found `lld-link` / `ld64.lld`. Object compilation still uses `clang -c`/`llc`; the C driver is out of the link step, not out of the build. |
| `--emit-object <dir>` | Also write the per-module objects to `<dir>` as `unit-00.o`, `unit-01.o`, … in source order, before linking. Bypasses the binary cache, because the objects are the asked-for output. |

## `yashyc bridge --host <host> <file.ya>`

Generates a host-language bridge from the same checked export list as the C
header. The hosts that ship are `ruby` (Fiddle), `go` (cgo), `dotnet`
(P/Invoke), `java` (JNI through a generated C stub), `panama` (the Foreign
Function & Memory API, no C stub), `r` (`.Call` through a generated C
wrapper), `swift` (a generated C module map), `lua` (a generated
C module), `node` (the built-in `node:ffi`) and `php` (FFI); each covers the
scalar ABI (`int`, `bool`, `double`, raw pointer,
`void`) and names every other export unbridged in a comment and on stderr. A
`string` crosses by value through the runtime's `yashy_str` staging on Go,
.NET, Java (JNI and Panama), R, Swift, Lua and PHP; Ruby and Node name string
signatures unbridged (their FFI layers cannot pass the record by value on every
ABI).
See [the interop matrix](interop-matrix.md) and `examples/interop/`.

```text
yashyc bridge --host ruby lib.ya --out bridges/ruby
yashyc bridge --host go lib.ya --library mathx
yashyc bridge --host dotnet lib.ya --library libmathx --check
```

| Option | Meaning |
|---|---|
| `--host <host>` | `ruby`, `go`, `dotnet`, `java`, `panama`, `r`, `swift`, `lua`, `node` or `php` (also `--host=<host>`). Required. |
| `--out <dir>` | Output directory. Default: `target/yashy-bridge/<host>`. |
| `--library <name>` | The binding name Go links with `-l<name>`, .NET passes to `DllImport`, and Java passes to `System.loadLibrary` (the JNI shim). Ruby loads a path at run time, and Lua's module name is fixed (`yashy_bridge`), so both ignore it. Default: `yashy`. |
| `--check` | Compare each generated file with the export list without writing. Exits `1` and names the regeneration command when a checked-in bridge has drifted. |
| `--json` | Report `host`, `files` and `unbridged` as one JSON object. |

## `yashyc bindgen <header.h>`

Reads a C header through clang's own AST and writes checkable Yashy
declarations: a `repr(C)` struct for each plain struct, an `extern "C"` block
for each function, a zero-argument function (`pub fn RED() -> int`) for each
enum constant, and a type substitution for each typedef. Only what maps
cleanly is emitted; a bitfield, anonymous member, union, macro, `static inline`
function or function pointer is named in a `// Skipped by bindgen:` comment
rather than guessed.

`--verify` compiles a C probe and a Yashy probe and compares `sizeof`,
`_Alignof` and `offsetof` for every emitted struct, so a wrong type is a failed
command rather than undefined behaviour at run time. `--check` is the drift
gate for a generated file that is checked in.

```text
yashyc bindgen fixture.h --out bindings.ya --verify
yashyc bindgen fixture.h --check bindings.ya --link fixlib.o
yashyc bindgen fixture.h --allow add --allow Point --json
```

| Option | Meaning |
|---|---|
| `--out <file.ya>` | Write the declarations here. Without it only the report is printed. |
| `--check <file.ya>` | Compare with an existing binding without writing; exits `1` and names the regeneration command on drift. |
| `--include <dir>` | Add a header search directory (repeatable). |
| `--define <name>` | Define a preprocessor name (repeatable). |
| `--allow <symbol>` | Emit only these free functions/structs (repeatable). |
| `--target <triple>` | Parse and probe for this triple instead of the host. |
| `--link <path>` | Write the `extern "C" link "<path>"` clause so the bindings link the library or object they name. |
| `--verify` | Compare struct layouts against a compiled C probe. |
| `--json` | Report `header`, `structs` and `skipped` as one JSON object. |

See [the interop matrix](interop-matrix.md).

## `yashyc run <file.ya>`

Compiles and runs in one step. It accepts the same optimization, CPU, release,
`--no-lto`, verification and timing options as `build`. Arguments after `--` go
to the program. It refuses `--pgo`, because that would train on the program and
then run it a second time; use `build --pgo` and run the resulting binary.

| Option | Meaning |
|---|---|
| `--debug` | Run the child with `YASHY_DEBUG=1`: a panic or an arithmetic fault also prints every live task (id, async function and resume index) before the process ends. See [`yashyc tasks`](#yashyc-tasks-fileya). |
| `--startup` | Run the child with `YASHY_STARTUP=1`: the runtime reports what it cost before `main`. See [`yashyc run --startup`](#yashyc-run---startup). |
| `--target <triple>` | Build for this platform rather than the host. See [`cfg` and `--target`](#cfg-and---target). |

## `yashyc tasks <file.ya>`

Runs the program like `run --debug`, and prints the executor's live-task
table: the async analogue of a thread dump, and the only reason a hung
program is debuggable. Debug builds only: `--release` is refused. The
table goes to standard error, one line per task, sorted by task id:

```text
tasks: 2
task 1 main_task resume=0 state=running
task 2 blocked_on_channel resume=0 state=pending
```

`resume` is the task's resume index — the next suspension point its poll
dispatches on. `state` is `running` while the task is inside its poll and
`pending` when it is queued or suspended. The table prints on a panic
(`YASHY_DEBUG=1`) and while the run spins on a pending task
(`YASHY_TASKS_DUMP=1`, which `tasks` sets), so a program that never
finishes still shows why.

The same switches name the executor's mode: `YASHY_EXECUTOR_THREADS=<n>`
is the worker count of the default executor (`0`, unset or non-numeric
means single-threaded), so one binary runs both modes without rebuilding.

## ThinLTO and `--pgo`

`--release` links the generated IR and the C runtime as one ThinLTO unit
(`-flto=thin`), so a runtime helper can be inlined into the program that calls
it. A debug build keeps the separate-object model: it is the edit/run loop, and
paying for link-time optimization on every build would make it slower without
changing the answer.

`--no-lto` takes the release link apart again. It exists so a suspected
LTO-only miscompile can be *attributed* rather than worked around: a program
that changes behaviour when the flag is added is a bug to fix, not a reason to
ship without LTO.

`--pgo` is a profile-guided build, in three steps inside one `build`:

1. compile with `-fprofile-generate=<dir>` to an instrumented binary;
2. run that binary once — the training run — which writes raw counters;
3. merge the counters with `llvm-profdata` and rebuild with
   `-fprofile-use=<file>`.

The instrumented binary is a build artifact beside the requested output, and
the profile lives under `<output-dir>/.yashy/pgo/`. Nothing is written outside
that directory. A training run that exits non-zero, or one that writes no
counter file, is an error rather than a profile built from a program that could
not finish. `--pgo` is refused with `--emit-ir`, `--opt-report` and
`--stack-report` because there is no binary to train.

The training corpus is checked in under [`benchmarks/pgo/`](../benchmarks/pgo);
[`scripts/pgo.ps1`](../scripts/pgo.ps1) and
[`scripts/pgo.sh`](../scripts/pgo.sh) build every member twice — once with the
ThinLTO release link, once with `--pgo` — and report the size and time
difference. A profile is per program, so each member trains on itself.

## Optimization passes

Every optimization the backend applies is one entry in a registry, run in one
order before any IR is written. `--opt-list` prints that order and the bench row
each pass is held to:

```text
$ yashyc build --opt-list
pass     row
facts    fib_run_ms
escape   maps_run_ms
intern   hello_binary_bytes
async    async_run_ms
```

`--no-opt=<pass>` disables exactly one of them. None of them changes what a
program prints, so the switch is for *attributing* a suspected miscompile: a
program that behaves differently with one pass off is a bug in that pass.

| Pass | What it decides | Held to |
|---|---|---|
| `facts` | Rely on the verifier's facts: delete proved checks, emit `noalias`, `nonnull`, `readonly` and `align`. Off means an empty fact set and attribute-free IR. | `fib_run_ms` |
| `escape` | Non-escaping allocations become frame slots or block-arena slots instead of allocator calls. Off means every `alloc` is an allocator call. | `maps_run_ms` (no regression) and `promoted_sites` (the promotion row) |
| `intern` | Identical string literals share one global. Off emits one global per literal. | `hello_binary_bytes` |
| `async` | Generate the poll function (the explicit-frame state machine) for each `async fn`. Off drives every `await` inline, without suspending. | `async_run_ms` |

Anything not in the table is mandatory lowering, not a pass: there is no switch
that turns an expression into a call or a field into an offset, because there
would be no program left to measure. `yashy_codegen::pass::owner` names the
owner of each expression form, and its exhaustive match is the check that every
construct has an owner — a new form fails to compile until that is decided.

## The optimization report

`--opt-report` prints why each check and allocation survived the passes,
grouped by function, and stops without linking:

```text
$ yashyc build main.ya --opt-report
main.ya:5  fn wordcount
  promoted              alloc(4)          promoted to the stack: a literal count of 32 bytes fits in the frame and the pointer does not escape
  bounds check kept     xs[i]             the verifier could not prove this index is inside the slice
                                          fix: add `requires index < xs.len()` or iterate with `for x in xs`
  overflow check kept   n + 1             nothing proves this `+` fits in `int`
                                          fix: add a `requires` clause that bounds the operands, or use a `wrapping_*`/`checked_*` builtin when wraparound is intended
  call not inlined      labs(-3)          `labs` is a C function declared `extern`; this module has its declaration and no body
```

Every entry has a kind — `bounds`, `overflow`, `alloc`, `not-inlined`,
`promoted`, or `not-promoted` — a reason, and a fix when one exists. The report
is recorded while the body is lowered, so it cannot disagree with the IR: a
check that was deleted has no entry, and an allocation that moved to the frame
says so. `--opt-report=json` prints the same record as schema v1
(`{"schema_version":1,"tool":"yashyc","functions":[…]}`, with `fix: null` where
nothing would help) for an agent. A program with nothing to explain prints one
line in the human form and `"functions": []` in JSON. The report needs the
verifier's facts, so it refuses `--no-verify`, and it stops before linking, so
it also refuses `--emit-ir` and `--pgo`. The full treatment — what Yashy proves,
what LLVM decides, the pass list, and a worked example from a kept check to
nothing to report — lives in [The optimization program](optimization.md).

`--stack-report` is the allocation-only view of that same record. It names each
site, its placement (`stack` or `heap`) and the reason escape analysis chose it,
without the bounds/overflow rows; `--stack-report=json` prints the same sites as
schema v1 with `count`, `sites`, each site's `span` and `placement`, and the
`reason`. Because both reports render the notes the emitter recorded, a site
cannot be promoted in one and heap-allocated in the other. It has the same
stops-before-linking and `--no-verify` rules as `--opt-report`, and is refused
alongside `--opt-report` and `--emit-ir`.

The per-pass gate is `yashy-bench --per-pass`. It compares the all-passes
measurement with one taken with a single pass disabled and fails when disabling
a pass *improves* its own row by more than 2%, because a pass that does not pay
for its row is not earning its place:

```text
$ yashy-bench --per-pass --baseline build/all.bench \
    --without facts=build/no-facts.bench \
    --without escape=build/no-escape.bench \
    --without intern=build/no-intern.bench
pass     | row                |   baseline |    current |     delta | verdict
facts    | fib_run_ms         |       11.2 |       14.9 |    +33.0% | pass
escape   | maps_run_ms        |       88.1 |       90.0 |     +2.2% | pass
intern   | hello_binary_bytes |    64000.0 |    65024.0 |     +1.6% | pass
```

The script that produced either file is the measurement's business
([`benchmarks/ci.ps1`](../benchmarks/ci.ps1) takes `-NoOpt <pass>`, its Linux
counterpart `BENCH_NO_OPT`). A registered pass with no `--without` measurement
is an error: the gate cannot skip a pass by not measuring it. `--report-only`
prints the table and exits 0 for a pre-existing regression you are still
bisecting.

## `yashyc check <file.ya> [--json] [--timings] [--jobs <n>]`

Lexes, parses, and type-checks without emitting an executable. Use it for fast
feedback.

`--json` prints the [schema v1 report](#json-diagnostics-schema-v1). The command
exits `0` when there are no errors and `1` when there is at least one error; a
missing file is a usage error (`2`). A diagnostic with a catalog code ends with
a `docs:` line naming its page, for example
`docs: https://yashy.dev/errors/E0100`.

A fixable diagnostic carries a `suggestions[]` array in JSON: a byte span, a
replacement and an applicability. Removed keywords, checker "did you mean" name
typos, a linear value copied without `move`, and a call whose argument types are
a permutation of its parameters all produce machine-applicable edits, applied by
`yashyc fix`. The language server offers the same checker edits as quick fixes
(one `WorkspaceEdit` per diagnostic, so a swapped-argument fix moves every
position together), and `--sarif` emits them as SARIF 2.1.0 `fixes` objects with
real line/column regions.

| Option | Meaning |
|---|---|
| `--print-cfg` | Print the `cfg` keys that are true for this target, one per line, sorted, and stop. Needs no source file. See [`cfg`](#cfg-and---target). |
| `--features <list>` | Enable the named `[features]` entries for the `cfg` filter and for `--print-cfg`. The names come from the `yashy.toml` beside the file (or in the working directory for `--print-cfg`). |
| `--no-default-features` | Start the feature selection without `default`. |
| `--debug-info` | Emit LLVM debug metadata from HIR spans: one `DISubprogram` per function, one `DILocation` per checked statement, and one `DILocalVariable` plus `llvm.dbg.declare` per parameter and `let` binding, with a type table for user structs and enums. Off by default; `run --debug` enables it, and `--emit-ir` prints the annotated IR. |
| `--target <triple>` | Check for this target rather than the host. See [`cfg` and `--target`](#cfg-and---target). |

## `cfg` and `--target`

`cfg(..)` guards an item, a statement block or a struct field, and the guarded
code exists only on the targets the condition names:

```yashy
cfg(windows) fn platform() -> string {
    return "windows";
}

fn main() {
    cfg(unix) {
        print("unix");
    }
}
```

A disabled branch is **not resolved, not checked, not verified and not
emitted**. That is the whole difference between `cfg` and `if false`: the
branch may call a function that exists nowhere, because the filter runs on the
parsed program before name resolution.

The keys are `windows`, `linux`, `macos`, `unix`, `arch_x86_64`,
`arch_aarch64`, `debug` and `release`, combined with `not(..)`, `any(..)` and
`all(..)`. A key the compiler does not define is [`E2202`](errors/E2202.md), not
a condition that quietly evaluates to false, and `cfg` anywhere it cannot apply
is [`E2203`](errors/E2203.md).

A selected package feature is a key too, spelled `feature:<name>`: with
`--features tls`, `cfg(feature:tls)` is true and `cfg(feature:quic)` is false.
The selection comes from `[features]` in the `yashy.toml` beside the file, the
same set that the lockfile and the IR cache key record. A project's
manifest edition is a key as well, spelled `edition:<year>`: with
`edition = "2027"` in `yashy.toml`, `cfg(edition = "2027")` is true and
`cfg(edition = "2021")` is false. The key set stays closed, so `edition = "2026"`
is [`E2202`](errors/E2202.md). This is how source is read under more than one
edition: a guarded item is removed before resolution, never resolved and then
ignored.

```text
yashyc check --print-cfg
arch_aarch64
debug
feature:tls
linux
unix
```

`--target <triple>` names the platform a build is for. The supported triples
are `x86_64-pc-windows-msvc`, `aarch64-pc-windows-msvc`,
`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`,
`x86_64-apple-darwin` and `aarch64-apple-darwin`; any other is
[`E2200`](errors/E2200.md). The target decides the `cfg` keys, the data layout
in the emitted IR, the platform libraries and the `--target` line `clang` is
given, so one build is never for two machines at once.

A cross build needs the target's C toolchain: Yashy's runtime is C and the
program is linked by `clang`, and the compiler ships neither a linker nor a
cross runtime. A target whose toolchain is missing is
[`E2201`](errors/E2201.md), naming the program it looked for.
`yashyc doctor --target <triple>` answers the same question without building.

`run` and `test` refuse a target other than the host: they run what they
build, and a binary for another platform cannot start here. `build` is the way
to make a program for another platform.

## Reproducible builds

`yashyc build --reproducible` builds for bytes that depend only on the tree
and not on the machine:

```text
yashyc build --reproducible main.ya -o hello
```

Three things normally make two builds of the same source differ, and the flag
answers all three:

| What differs | What the flag does |
|---|---|
| The clock | The timestamp is fixed: `SOURCE_DATE_EPOCH` if the environment sets it, otherwise the commit time of the tree, otherwise zero. |
| The build directory | The source is named relative to the working directory, and `clang` is told `-ffile-prefix-map` so the debug info and the `__FILE__` macros do not carry the path either. |
| The linker's own idea of an identity | A PE image carries the time it was made in its header; the linker is asked for a reproducible image, so that stamp comes from the content. A Mach-O image carries an `LC_UUID` derived from the linker's inputs, the output path among them; `-no_uuid` leaves it out. An ELF image's build id is already a hash of the output. |

Two builds of the same source in two different directories then produce the
same bytes, which is what lets a stranger recompute the hash of a release.

`scripts/repro-check.sh` (and `scripts/repro-check.ps1` on Windows) checks
the claim on a machine: it builds `examples/hello` twice, in two temporary
directories, and compares the SHA-256 of the two binaries. When they differ
it prints the first differing byte offset, because "the builds differ" is not
an answer a person can act on.

The compiler's own output is already ordered: the one map the emitter
iterates is a `BTreeMap`, and the maps that are only looked up never reach
the output.

## `yashyc expand <file.ya> [--json]`

Prints the fully expanded program: every macro invocation is replaced by its
arm's tokens, in source order. The command expands and formats; it does not
type-check or verify, and its exit code is only about whether expansion and
formatting succeeded (`0` success, `1` a macro or parse diagnostic, `2` for a
usage error).

```text
yashyc expand main.ya
yashyc expand --json main.ya
```

`--json` prints `{"schema_version":1,"tool":"yashyc","expansions":[...]}`, one
entry per invocation, with `macro`, `arm_span`, `invocation_span` and
`output_tokens`.

`check`, `build`, `run`, `test` and `verify` all expand before anything else,
so a program written with a shorthand is checked and compiled as the ordinary
syntax it expands to. `--emit-ir` shows IR from expanded code, as it must.

## `yashyc verify <file.ya> [--json] [--timings] [--jobs <n>] [--inventory] [--features <list>]`

Runs the front half of the pipeline and then the verifier: the pass that proves
a well-typed program is also *sound*. That means every linear value -- every
pointer, slice, map, mutex and channel -- is released on every path out of its
scope, and every `requires`, `ensures` and loop `invariant` is discharged. A
clause the verifier cannot prove is an error
(see [E1100](errors/E1100.md)), so the program is refused.

```text
yashyc verify main.ya
yashyc verify --json main.ya
```

Exit codes are the same as `check`: `0` when the verifier found no errors, `1`
when it found at least one, `2` for a usage error. A program that does not
type-check fails before the verifier runs, and its check diagnostics are the
whole report: there is no typed program to reason about.

A verifier diagnostic carries a proof trace in its JSON form -- the obligation,
the fact that could not be established, and the remedy -- so a tool can act on
it without parsing the message.

`verify` exits `0` when every diagnostic is a warning. One kind is a warning: a
viewed `[]T`, which the view keeps alive until the function returns so the
language gives no way to release it ([E1000](errors/E1000.md)). An unproved
contract is an error, not a warning.

`build` and `run` verify by default. An unverified binary is not a build, so a
program that leaks or breaks a contract is refused before `clang` is started.
`test` verifies too, and both surfaces agree: a leaking test fails whether you
run `test` or `test --json`, and a verifier warning is reported without failing
the run.

### `--inventory`

A proof rests on assumptions, and the assumptions are worth naming. `--inventory`
lists every `extern` declaration, every call the source marked `unsafe`, and
every `unsafe { }` block: the places where the program trusts something the
verifier cannot see. Each row carries the reason for the trust.

```text
$ yashyc verify --inventory libc.ya
assumptions: 3
  extern_decl   malloc  libc.ya:2:5   the linker symbol and its signature are taken on trust
  extern_decl   free    libc.ya:3:5   the linker symbol and its signature are taken on trust
  unsafe_call   free    libc.ya:8:12  an unsafe call crosses a raw pointer unchanged
```

A block such as `unsafe { p.write(1); }` adds an `unsafe_block  unsafe ...` row
with the reason "an explicit unsafe block disables the safe rules for its body".
The list is in source order, one line per assumption, and it is printed even
when it is empty (`assumptions: 0`): "this program trusts nothing" is an answer.
`--inventory --json` puts the same list in the envelope as `assumptions`, an
array of `{kind, name, reason, file, span}` where `kind` is `extern_decl`,
`unsafe_call` or `unsafe_block`. Without the flag the key is absent, which
means "not computed", not "none".

The inventory never changes the exit code. A program the verifier accepted
before the flag existed is still accepted with it; what changed is that its
assumptions can be read instead of guessed at.

A program that trusts something may be audited with `--require-inventory`: it
warns `E1404` when an `extern` declaration, an `unsafe` call or an `unsafe`
block exists but no inventory was requested. The warning is opt-in, so an
ordinary `verify` keeps its previous output, and it does not change the exit
code.

### `--certificates <file>`

Writes one JSON certificate per proof obligation: the rule id that would have
reported a failure, the obligation kind (`Bounds`, `Overflow`, `ShiftInRange`),
the fact (`established` or `runtime_check_required`) and the source span. A
bounds or overflow obligation carries `RUNTIME-2`; a shift obligation carries
`TYPE-6`. With `--json` the same array appears in the envelope as
`certificates`. Without the flag the key is absent, which means "not computed".
A certificate without a rule is an orphan, so the mapping is a closed match
over the obligation kinds rather than a string guess. Like `--inventory`, this
flag never changes the exit code.

## Warnings

`yashyc` emits four coded warnings (E2000-E2003): unused binding, unused
import, unreachable code, and unused parameter. A warning is reported to
stderr and does not stop the build: `yashyc build` exits 0 with a warning.

- `--deny warnings` treats every warning as an error: the build exits 1, and
  in `--json` the diagnostic's `severity` becomes `"error"` with the same
  `code`.
- `--allow warnings` suppresses all warnings entirely.
- `-W none` is a spelling of `--allow warnings`.
- `YASHY_DENY_WARNINGS=1` in the environment has the same effect as
  `--deny warnings`.

## `--no-verify`

An escape hatch for the case where the verifier is wrong and a binary is still
needed. It skips the proof, not the type system: `check` still runs, so a
program that does not type-check is still refused. What it skips is everything
in [`yashyc verify`](#yashyc-verify-fileya---json---timings---inventory): the leak pass and
contract discharge.

The flag is narrow, loud and traceable:

```text
$ yashyc build main.ya --no-verify
warning: built without verification (`--no-verify`); wrote main.unverified
```

The stamp is the output path plus `.unverified`, so `main.exe` on Windows
becomes `main.exe.unverified`. It contains one line of JSON:

```json
{"schema_version":1,"verified":false,"reason":"--no-verify","yashy_version":"1.0.0"}
```

A verified build removes a stale stamp. If the stamp cannot be written, the
binary is removed too and the build fails: an unverified binary must not exist
without one.

The flag is refused, as a usage error (`2`) rather than a diagnostic, in four
cases, because nothing is wrong with the program:

- the program has a `requires`, `ensures` or loop `invariant`; the message names
  the first function that carries one, because only the verifier can honour a
  contract;
- `YASHY_REQUIRE_VERIFY` is set (to anything but empty, `0` or `false`), so a CI
  can demand proof without trusting every command line it runs;
- `--emit-ir` is also given, because IR is not a binary and there is nothing to
  stamp;
- `--opt-report` is also given, because the report explains what the verifier
  proved and has nothing to say when the proof was skipped.

`run --no-verify` forwards the flag to `build`. The temporary binary and its
stamp live in the run directory and are removed with it; `run` keeps no binary.

`yashyc verify --sarif <file.ya>` renders the same diagnostics as a SARIF
2.1.0 log, with rules, physical locations and machine-applicable fixes; it is
the form CI uploads. It leaves the exit code and the verifier verdict alone.

## `yashyc test [path] [--filter <substring>] [--list] [--json] [--timings] [--jobs <n>]`

Runs every `.ya` file under `tests/` (or `path`). Each file is an ordinary
program with a `main`; exit `0` is a pass, a panic or non-zero exit is a
failure.

| Option | Meaning |
|---|---|
| `--filter <substring>` | Run only tests whose path contains the substring. |
| `--list` | Print the tests that would run and exit. |
| `--json` | Print the [schema v1 report](#json-diagnostics-schema-v1) instead of the progress lines. |
| `--timings` | Print the suite's total time per pipeline phase. See [Timings](#timings). |
| `--target <triple>` | Build the tests for this platform rather than the host. A test is built *and* run, so a target other than the host is refused. See [`cfg` and `--target`](#cfg-and---target). |

`--json` writes one envelope to stdout. Diagnostics -- check or verifier -- are
nested under the test that produced them; top-level `diagnostics` holds setup
errors such as a missing toolchain. `--list` and `--json` cannot be combined. A
failing test makes the command exit `1`; a setup problem exits `2`; a directory
that cannot be created exits `3`.

## `yashyc bench [--json] [--list] [--check-baseline <file>] [--thresholds <file>] [file] | bench dashboard [--history <file>] [--append <measurement>] [--check] [--json]`

Reads the `key=value` rows a benchmark script wrote and prints them, or emits
the same rows in a schema-v1 envelope as `rows`. The default file is
`benchmarks/thresholds.bench`. Comments and malformed lines are skipped: a row
that lies about its value is worse than a missing one.

`yashyc bench --check-baseline <file>` compares the row file with a saved
baseline and exits `1` when a row moves beyond its threshold. A threshold file
is either the row file itself (default) or `--thresholds <file>`; an exact
`key=value` override wins over a kind (`*_compile_ms`, `*_binary_bytes`,
`*_run_ms`) and a `default=` line. `--json` emits the comparison as `comparison`.
A key missing from the baseline is reported with a zero base rather than
skipped: a new row is a new claim.

`yashyc bench dashboard` reads a JSON history whose rows name the compiler,
target, toolchain, benchmark key, value and budget. It renders a Markdown table
with the baseline, current value and percentage delta; `--check` exits `1` when
a row regresses past its budget. The first observation for a key is `new`, not
`green`: a single measurement cannot prove stability. `--json` emits the rows
in a schema-v1 envelope. A missing history file starts empty, so the first run
records rather than fails.

`yashyc bench --measure <file.ya>` builds the program and measures it: warmup
runs, N iterations, an optional `--compare <binary>` interleaved so machine
drift hits both, outliers beyond twice the median discarded, and median/p95
reported with the sample count. With `--json`, `compare_median_ms` is the
interleaved binary's median (`null` without `--compare`); a saved baseline
records it as a `<key>.compare_median_ms` row. `--iterations <n>`,
`--warmup <n>` and `--key <name>` set the run. `--save-baseline <file>` writes the rows as a
baseline whose comment header records the compiler version, the target triple
and the measurement flags, so two baselines are comparable without guessing
what produced them; the row reader ignores that header.

## `yashyc fuzz [--json] [--findings <file> | --replay <file>] [root]`

Lists the files under `root` (default `fuzz/corpus`) as a stable, relative,
forward-slash path and a byte count, or emits the same entries in a schema-v1
envelope as `entries`. A missing corpus is an empty list, not an error.

`yashyc fuzz --findings <file>` writes the same entries as a findings file with
a stable `kind` per row; `--replay <file>` prints a finding's bytes so a
reproduction starts from the exact input. Both leave the exit code alone.

The fuzz target is a plain Yashy function in `packages/fuzz`:
`fn(string) -> bool` returns false for a finding. `fuzz.run` generates seeded
inputs, shrinks a failing input and writes the minimal case to the corpus.
`yashyc fuzz --run <target.ya>` runs that campaign out of process over a
module declaring `pub fn accepts(string) -> bool`: the first rejected input is
shrunk in-process, written to `--findings <file>` (default
`fuzz/findings/<hash>.bin`) and exits 1; `--replay <finding>` reruns the
recorded seed against the target and refuses a target that no longer fails.

## `yashyc fuzz --run-bytes <target.ya> [--seed <n>] [--iterations <n>] [--timeout-secs <n>] [--findings <file>] [--replay <file>] [--json]`

Runs a `[]char -> void` target (the language's byte-slice spelling) out of
process. The target module declares `pub fn fuzz_target([]char data)`; it
cannot return a verdict, so the finding is the fault — a nonzero exit
(panic/abort) or a hang past `--timeout-secs` (default 10). Each seeded input
(SplitMix64, 1–64 bytes) runs in its own harness process with the input as hex
on stdin. The first fault stops the campaign, writes `seed=`/`iteration=`/
`input=<hex>`/`crash=exit|timeout` to the findings file (default
`fuzz/findings/<hash>.bin`, beside the corpus the string campaign uses) and
exits 1. `--replay <finding>` rebuilds the harness and reruns the recorded
input once, exiting 0 only when the fault reproduces. A clean run prints
`fuzz-bytes: no finding in <n> iterations` (or the schema-v1 `--json` envelope
with `"finding":null`) and exits 0.

## `yashyc mutate --list [--json]`

Lists the AST-level mutation operators with stable names (`AOR`, `ROR`, `COR`,
`BOOL`, `ZERO`, `NEXT`, `OPT`, `TRY`, `MOV`, `ARM`, `DEL`) and what each changes.
The mutator lives in the `yashy-mutate` crate; this verb is its inventory. A
mutation score must name the operator that survived, so an unnamed operator is
not a score. `mutate --score killed:survived:timed_out:equivalent` computes a
deterministic percentage from campaign counts (equivalent and timed-out mutants
are outside the denominator) and prints a schema-v1 report; `--fail-under
<pct>` gates a project on it.

## `yashyc mutate run <file.ya> [--json] [--fail-under <pct>] [--timeout-secs <n>] [--operator <name>]`

Runs a campaign against one self-contained program (the shape every test
program has): the baseline must build and pass leak-free first, then each
mutant is spliced into the source at its span, rebuilt and rerun under a
per-mutant timeout with the leak report on. A mutant that does not build, exits
nonzero or leaks is killed; a timeout is reported separately; anything else
survived, and equivalence is never guessed (the `equivalent` count stays zero —
a surviving mutant believed equivalent is the reader's fact to record). The
`ARM` operator swaps adjacent switch-arm bodies — the Option/Result arm
mutant — `MOV` drops a `move`, `TRY` drops a `?`, `OPT` turns `Some(x)` into
`None`, and `DEL` deletes a `.free()` statement (killed by the leak report).
`--json` prints the schema-v1 counts plus one record per mutant
(`operator`, `line`, `column`, `verdict`, `reason`); the human output names
every survivor. `--operator <name>` runs one operator's mutants only.
`--fail-under <pct>` exits nonzero below the floor. The Rust mutator itself is
mutated nightly by the `Mutants` workflow (`cargo mutants` on `yashy-mutate`).

`--affected <file>` reads a newline-separated list of changed paths and runs
only the tests that changed, import a module whose file changed, or reach a
changed function through call and import edges. A changed type, trait, macro,
alias, function or `cfg` key is also a selection signal, and a name declared in
more than one file names all of them. The selector is conservative: a changed
file that is not a `.ya` selects every test with a stated reason. The human
output prints each skipped test and why; `--json` carries the same `selection`
object. Selection runs only when `--affected` is given, so an ordinary CI run
is an all-tests run.

## `yashyc lint [--list|--docs] [--typed] [--json] [--group <g>] [--deny <code>] <file.ya>`

Reports advice: a lint never changes whether a program builds. Each lint has a
stable code, a group and a one-line fix.

```text
yashyc lint main.ya
yashyc lint --group style --json main.ya
yashyc lint --deny LINT-VAR main.ya
yashyc lint --list --json
yashyc lint --docs > docs/lints.md
yashyc lint --typed main.ya
```

`--group` keeps one group (`correctness`, `style`, `complexity`, `perf`,
`security`, `deprecated`). `--deny <code>` promotes that lint to a build error
and exits `1`; without it the command exits `0` even when it reports a lint.
`--typed` checks the source first and derives the ignored-`Result` advice from
the checked call types, so a user-defined fallible function is caught as well
as the builtins; a program that does not check still gets the source-level
advice.
`--list --json` is the machine form and `--docs` renders [lints.md](lints.md),
which a test compares byte for byte with the committed page.

## `yashyc explain <code> [--json] [--all [--catalog]]`

Prints the long-form catalog page for an error code: the cause, a minimal
example, and the fix. The pages are embedded in the binary, so the command
works offline.

```text
yashyc explain E0100
yashyc explain --json E0100
yashyc explain --all --catalog > docs/errors.md
```

The human form is the Markdown page verbatim. The JSON form is a separate
schema v1 envelope carrying the same facts:

```json
{
  "schema_version": 1,
  "tool": "explain",
  "yashy_version": "1.0.0",
  "success": true,
  "code": "E0100",
  "title": "type mismatch",
  "summary": "An expression's type does not match its context.",
  "rule": "TYPE-1",
  "page": "# E0100 — type mismatch\n\nAn expression's type ...",
  "docs_url": "https://yashy.dev/errors/E0100"
}
```

An unknown code is a usage error (`2`). When the code is a near miss, the
message names the nearest known code, for example
``unknown error code `E010`; did you mean `E0100`?``. With `--json`, an unknown
code still writes that human message to stderr; the JSON envelope is for a
catalog entry that exists. With `--all --catalog`, the whole catalog page is
rendered from the registry: only the `| Code | Meaning |` table is regenerated,
and everything else in `docs/errors.md` is preserved byte for byte. A test runs
the command and compares it with the committed page, so the page is generated
from one source rather than hand-maintained.

## Colour and width

Human diagnostics are coloured only when the stream is a terminal. `--color`
forces colour, `--color=never` and `--no-color` turn it off, and `--color=auto`
is the default. `NO_COLOR` (any value), `CLICOLOR=0` and `TERM=dumb` also turn
it off, so a pipe, a file and a dumb terminal always receive plain text. The
flags are global: they may appear before or after the verb, and everything
after `--` belongs to the program being run.

`COLUMNS` wraps a diagnostic that is wider than the shell. The caret line is
never wrapped, so it keeps pointing at the source column.

```text
yashyc check --color=never main.ya
NO_COLOR=1 yashyc check main.ya
COLUMNS=40 yashyc check main.ya
```

`--json` writes no escape and no spinner, whatever the terminal says.

Long human output (`yashyc explain`, for example) pages through `$PAGER` only
when stdout is a terminal. `--no-pager` turns it off, `--pager` forces it, and a
missing or unset `PAGER` falls back to `more` on Windows and `less -R`
elsewhere. A pipe never starts a pager, so `yashyc explain E0100 | head` sees
the page and nothing else. `--json` never pages.

A diagnostic's first line is `path:line:col`. On a terminal known to support
OSC 8, that line is a clickable link to the file; `--hyperlink=always` forces a
link, `--hyperlink=never` forbids one, and `--hyperlink=auto` is the default,
which asks the terminal. The visible text is unchanged either way, so a log
records the same position a person clicks. `yashyc inspect --human` uses the
same rule for its source position, and JSON never carries an escape.

Shell completion, the install lines and the manual page are covered in
[terminal.md](terminal.md).

## Timings

`--timings` makes the compiler report how long each pipeline phase took. It is
accepted by `build`, `run`, `check`, `verify` and `test`, and it never writes to
stdout: the human report goes to stderr, one line per phase, and `--json` puts
the same numbers in the envelope instead.

```text
$ yashyc run hello.ya --timings
hello
timing: load 1 ms
timing: check 4 ms
timing: verify 0 ms
timing: emit 2 ms
lto=off
timing: link 253 ms
```

The phases are `load` (reading the entry point and its imports, and parsing
them), `check` (names and types), `verify` (soundness), `emit` (LLVM IR) and
`link` (the single `clang` invocation). A command reports only the phases it
runs: `check` has no `verify`, `emit` or `link`, and `verify` has no `emit` or
`link`. A phase that fails still gets a line, because a build that is slow *and*
broken is when the number is most useful.

Two lines describe the link strategy rather than a phase. `lto=thin` is a
release link (ThinLTO); `lto=off` is anything else, including `--no-lto`. A
`--pgo` build adds one `pgo=<stage>` line per step: `pgo=instrumented` after the
instrumented binary is linked, `pgo=trained` after the training run, and
`pgo=applied` after the rebuild with the profile. A build without `--pgo` prints
no `pgo` line.

Two more lines describe the front end rather than a phase:

```text
query_hits=0 query_misses=1 recomputed=check
frontend_threads=8
```

`frontend_threads=N` is how many threads parsed the program's files, which is
what [`--jobs`](#--jobs-n) sets. `query_hits`/`query_misses` are how many cached
front-end queries were reused and how many ran; `recomputed` names what ran.

Two lines describe what the build reused:

```text
ir_cache=hit
stdlib_modules=1
```

Every build is a pure function of the sources it read, the codegen flags, the
compiler and the stdlib, so the emitted LLVM IR is stored in a
content-addressed cache and reused when all of those agree. `ir_cache=hit` means
the IR was read (its `emit` row is `0 ms`); `ir_cache=miss` means it was emitted
and stored. The key includes every source byte and path, the optimization and
codegen flags, the target triple, the compiler version and executable timestamp,
the IR format version and the stdlib version, so a hit can only hand back the IR
those inputs produce. The cache shares
[`YASHY_CACHE_DIR`](#environment) with the runtime objects and the package
store. `--stdlib-source` neither reads nor writes it and prints no `ir_cache`
line.

### The remote cache

`yashyc cache serve <dir> <port>` serves one cache store directory on
loopback (`127.0.0.1` only; port `0` picks a free port and prints it).
A build with `--cache-remote http://host:port` asks that server for an
entry on a local miss, verifies the bytes against the entry's stored
checksum before trusting them, seeds the local store, and publishes
each entry it builds itself. There is no network in the default build
path: without the flag nothing connects anywhere, and with it every
failure — unreachable server, timeout, corrupt entry — is an ordinary
miss and an ordinary build. The checksum guards against corruption,
not against a hostile server: point the flag only at servers you
trust, and never in CI.

`stdlib_modules=N` counts the modules the build loaded from the standard
library. The stdlib is not ambient: the loader adds only modules the program
imports, so `hello` reports `stdlib_modules=0` and an `import JSON;` reports
one. A stdlib module is typechecked only because it was imported, not because
the compiler was installed with one.

A program spread over several files is emitted as one LLVM module per file, and
a build that emits reads one cached object per module:

```text
timing: modules 1 rebuilt, 9 cached
```

`rebuilt` counts the modules this build had to compile and `cached` the ones it
found by content. Editing one function therefore rebuilds one object and links
the rest unchanged; the sum is always the number of files the build read. A
no-change build reuses the binary and prints no `modules` line at all, so its
absence is the cheapest possible report.

On Windows an output path with no extension is the one the linker rewrites: `-o
modules` produces `modules.exe`, and the same path under `--emit=cdylib`
produces `modules.dll`. The driver names that file everywhere — the
binary-cache entry, the unverified sidecar and the messages — so `-o modules`
and `-o modules.exe` are the same build, while `-o modules.bin` is taken
literally. A `--emit=staticlib` archive is written to exactly the path given.

The split is only taken where it cannot change what the artifacts say: a
release build (`lto=thin`), a `--pgo` build and a `--debug` build keep the
whole-program emission, and a one-file program has nothing to split.

`test --timings` prints one total for the whole suite rather than five lines per
test, so the report answers where the run's wall time went.

## `--jobs <n>`

The loader discovers the program's files, then parses them on a thread pool.
`--jobs` sets the pool size: `0` (the default) uses one thread per available
core, `1` parses serially. The size is capped by the number of files, so a
one-file program always reports `frontend_threads=1`.

Parallelism does not change the output. Results are collected per file and
merged in source order, so diagnostics, the `--json` envelope and a built binary
are identical at any `--jobs` setting; only `frontend_threads` differs. A file
that fails to parse is reported exactly as the serial loader reported it: the
first failure in discovery order, with that file's errors in source order.

## JSON diagnostics (schema v1)

`check --json`, `verify --json` and `test --json` share one envelope. The
`tool` field names the command. The schema is v1 for R1: additive changes are
allowed within 0.x, and it is frozen at 1.0. Output is pretty-printed JSON on
stdout; `--json` implies no color and no prompt.

```json
{
  "schema_version": 1,
  "tool": "check",
  "yashy_version": "1.0.0",
  "success": false,
  "diagnostics": [
    {
      "code": "E0100",
      "severity": "error",
      "message": "expected `int`, found `string`",
      "file": "main.ya",
      "span": { "start": 42, "end": 47, "line": 3, "column": 12 },
      "labels": [
        { "span": { "start": 42, "end": 47 }, "message": "expected `int`" }
      ],
      "notes": ["..."],
      "docs_url": "https://yashy.dev/errors/E0100"
    }
  ],
  "summary": { "errors": 1, "warnings": 0 }
}
```

- `code` is `null` for a diagnostic without a catalog entry.
- `labels` and `notes` are omitted when empty; `fix` is not part of R1.
- `docs_url` is present only when `code` is present.
- `assumptions` is present only on `verify --inventory`, and is an array of
  `{kind, name, reason, file, span}` in source order, where `kind` is
  `extern_decl`, `unsafe_call` or `unsafe_block`. An absent key means the
  inventory was not computed.
- `span.start` and `span.end` are byte offsets; `line` and `column` are
  one-based and refer to `span.start`.
- `proof` is present only on a verifier diagnostic, and describes why an
  obligation was not met:

  ```json
  "proof": {
    "obligation": "leak",
    "missing_fact": "`buf` is not released on every path out of its scope",
    "remedy": "release it with `buf.free()`, `defer { buf.free(); }`, or by returning it"
  }
  ```

  `obligation` is a stable name: `leak` for ownership, and `requires`,
  `ensures` or `invariant` for a contract clause. `missing_fact` says what the
  verifier could not prove, and `remedy` says what to write instead. A check
  diagnostic never carries one: a type error is a fact about the program, not a
  missing proof.
- `timings` is present only when `--timings` was passed, and is omitted
  otherwise so a report without the flag stays byte-identical:

  ```json
  "timings": [
    { "phase": "load", "ms": 1 },
    { "phase": "check", "ms": 4 },
    { "phase": "verify", "ms": 0 }
  ]
  ```

  `phase` is the stable name from [Timings](#timings) and `ms` is whole
  milliseconds. Two rows describe the front end rather than a phase:
  `{"phase":"query","hits":0,"misses":1,"recomputed":["check"]}` carries the
  memo counters and `{"phase":"frontend_threads","threads":8}` the pool size.
  The link strategy is `{"phase":"lto","mode":"thin"}`; a profile-guided build
  adds one `{"phase":"pgo","stage":"instrumented"}` per stage (`trained`,
  `applied`). The cache decision is `{"phase":"ir_cache","hit":true}` and the
  stdlib count is `{"phase":"stdlib_modules","modules":1}`; the first appears
  only on a command that runs the backend (`build`, `run`, `test`), never for
  `check`, `verify` or `--emit-ir`, while the second appears on every command
  that loads sources. A multi-file build that emitted adds
  `{"phase":"module_objects","rebuilt":1,"cached":9}`.
  `test --json --timings` carries the suite's totals.

`test --json` uses the same envelope plus `tests` and a test summary:

```json
{
  "schema_version": 1,
  "tool": "test",
  "yashy_version": "1.0.0",
  "success": false,
  "diagnostics": [],
  "tests": [
    {
      "name": "smoke",
      "file": "tests/smoke.ya",
      "status": "failed",
      "duration_ms": 12,
      "diagnostics": []
    }
  ],
  "summary": { "passed": 0, "failed": 1, "compile_errors": 0, "skipped": 0 }
}
```

`test --json` also carries an `events` array: one `start` and one `end` event
per test in run order. A `start` names the test; an `end` repeats the name, the
status, `duration_ms`, the test's own `stdout`, and a `failure` string that is
empty when it passed. A run failure's message includes its exit status, and a
compile error's message comes from its diagnostics. Each test owns its bytes:
another test's output is never mixed into its event.

`status` is `passed`, `failed` or `compile_error`. `compile_error` means the
test never ran: it did not type-check, the verifier refused it, or code
generation failed. `failed` means the test ran and exited non-zero. The two are
distinct on purpose — a tool that counts red tests must not count a build
failure as one, and a reader must not go looking for an assertion that fired.
`summary` counts the two separately, and `passed + failed + compile_errors +
skipped` is the number of tests. `duration_ms` covers compiling and running the
test. A runtime failure has a synthetic diagnostic with the exit status and no
code; a compile error carries the same diagnostic the compiler prints.

## `yashyc init [path]`

Creates a project in an empty directory. It writes `yashy.toml`, `main.ya`,
`tests/smoke.ya`, `README.md`, `AGENTS.md`, and `.gitignore`. It refuses a
directory that already contains anything.

## `yashyc doctor [--json]`

Checks the toolchain and standard library. It exits `1` when `clang` cannot be
run or the stdlib is missing, and prints a final `next:` line with the fix. The
`path` check is informational and does not affect the exit status.

`--json` prints the stable schema v1 report:

```json
{
  "schema_version": 1,
  "tool": "doctor",
  "ok": true,
  "yashy_version": "1.0.0",
  "target": "x86_64-unknown-linux-gnu",
  "clang": {
    "ok": true,
    "found": "clang",
    "path": "/usr/bin/clang",
    "version": "clang version 18.1.8",
    "error": null
  },
  "stdlib": {
    "ok": true,
    "path": "/home/you/.local/share/yashy/stdlib/yashy",
    "error": null
  },
  "path": {
    "executable": "/home/you/.local/bin/yashyc",
    "on_path": true,
    "hint": null
  },
  "cross": null,
  "sandbox": {
    "limits": [
      { "limit": "time", "enforced_by": "driver" },
      { "limit": "output", "enforced_by": "driver" },
      { "limit": "fs-read", "enforced_by": "runtime" },
      { "limit": "fs-write", "enforced_by": "runtime" },
      { "limit": "net", "enforced_by": "runtime" },
      { "limit": "spawn", "enforced_by": "runtime" },
      { "limit": "memory", "enforced_by": "rlimit" },
      { "limit": "processes", "enforced_by": "rlimit" }
    ],
    "note": null
  },
  "next": null
}
```

In JSON mode all output goes to stdout; human diagnostics are suppressed. A
failure has `"ok": false`, an `error` on the failing section, and a non-null
`next`.

`--target <triple>` asks about another platform: the report names that target
and adds a `cross` section saying whether the target's C toolchain can link
for it. `null` means the question was not asked, which is different from
`{"ok": false, ...}` — the toolchain is missing.

The `sandbox` section is a fact about the running build, not a promise: it
names every limit `run --sandbox` enforces and what enforces it (`driver`,
`runtime`, `job-object` on Windows or `rlimit` on POSIX), so a platform that
cannot enforce a limit says so instead of pretending. `note` names a limit a
platform accepts without enforcing the way the others do; on macOS that is
`RLIMIT_AS`, whose portable bound is the runtime's live-allocation cap.

## `yashyc playground [--port <n>] [--host <address>]`

Serves the playground: a static front end and a small server that compiles
each program on the server, in a sandbox of its own. See
[the playground's own page](../playground/README.md) for the limits and the
API.

```text
yashyc playground --port 8080
```

## `yashyc fmt [-w | --check] [--json] <files...>`

Prints the canonical formatting to stdout. With `-w`, rewrites the files in
place.

`--check` is the CI gate: it writes nothing, prints one line per file that is
not already canonical, and exits `1` if there is at least one. `--check` with
`--write` is a usage error (`2`), because a gate that quietly rewrites files is
not a gate.

The comparison normalises CRLF first. `core.autocrlf=true` is the default on
Windows, and a gate that fails on a clean checkout is a gate people disable.

`--json` prints the same answer as a document, so CI need not parse text:

```json
{
  "schema_version": 1,
  "tool": "fmt",
  "success": false,
  "files": [{ "file": "main.ya", "changed": true }]
}
```

`--json` needs `--check`: there is nothing to list otherwise.

## `yashyc version`

Prints the compiler version.

## `yashyc tokens <file.ya> [--json]` / `yashyc tokens --grammar <dir>` / `yashyc tokens --bpe <path>...`

`yashyc tokens <file.ya> --json` prints the lexer's view of a file with byte
spans, which is the fastest way to see what a grammar rule should match.

`--bpe` measures the lexical single-token property over files or directories
with **Yashy's own lexer**. Its JSON names `yashy-lexer` as the tokenizer and
states that the o200k, cl100k and Llama vocabularies are not vendored; it does
not claim to measure them. It is the language-side baseline the design goal
needs, not the external-tokenizer gate.

The `--grammar` form regenerates all editor grammars from the lexer's own tables.
Both `editors` and `editors/grammars` are accepted as the directory:

```text
yashyc tokens --grammar editors
yashyc tokens --grammar editors/grammars
```

It writes the canonical TextMate, Vim, Emacs, Helix and tree-sitter files plus
their client copies. `cargo test -p yashy-driver --test grammar` compares every
file with the renderer, so a keyword added to the lexer cannot be highlighted
in one editor and missing from another. See [editors/README.md](../editors/README.md).

## `yashyc inspect --addr <hex> --binary <path> <file.ya>`

Resolves a binary address to a source span: `llvm-nm` supplies the symbol at or
below the address, and the compiler's own index maps that symbol back to its
declaration. The result is a schema-v1 envelope with `address`, `symbol`,
`file`, `line`, `column` and the byte `span`. A debug build provides the line
table that makes the address meaningful.

`yashyc inspect --layout <file.ya> <Type>` reports a declared type's byte size,
alignment and field offsets from the same layout walk the checker uses for
`sizeof`/`offsetof`. Primitives and declared structs/enums are supported;
generic instantiations need the parser's type syntax and are not guessed.

`yashyc inspect --rc <file.ya>` builds and runs the program, then reports the
reference-counted cells still held at exit: handle, strong count and weak
count. A live strong count is named as a leak or a cycle; the runtime cannot
tell the two apart without an object graph, and the report says so.

`yashyc inspect --json <file.ya> <Name>` reports the symbol's facts. A `struct`
or `enum` symbol also carries a `layout` object (`size`, `align`, `fields`)
with the same numbers as `inspect --layout`, so a script that inspects a type
does not have to call a second verb.

`yashyc inspect --layout <type> <file.ya>` reports one type from the compiler's
layout table. `--layout --all <file.ya>` reports every declared type, sorted by
name, with size, alignment and field offsets; both read the same table a
`sizeof` query uses, so they cannot disagree. The JSON form also carries
`padding` (bytes no field occupies, inter-field gaps plus the trailing tail),
`niche` (`"null"` for a declared enum using the null niche — one unit
variant plus one single-pointer payload, stored tag-free as the bare
pointer; `null` otherwise), `saved` (bytes the
chosen field order removes) and `order` (the field names in emission order), and
each field entry carries its `size`. A declared representation fixes the order
at declaration order and reports `saved: 0`; a plain struct is emitted
largest-first, which can only save padding. Offsets stay keyed by field name, so
`offsetof`, field reads and debug info keep their meaning. Add `--human` to print
the whole table as aligned text with `field@offset` entries instead of JSON.

## `yashyc trace [--json] [--fail-orphans] [root]`

Prints the generated rule-to-code-to-test matrix: every rule from
`codes::rule_for`, the catalog codes it names, and the test files that mention
those codes. `--fail-orphans` exits `1` when a rule has no test or a code is
mentioned in no test file. `--json` is a schema-v1 envelope with `orphan_rules`, `orphan_codes` and
`orphan_rules_without_code` and
`orphan_stdlib_functions` and
`orphan_conformance_cases` arrays; `--markdown` prints the same
model as the page under `docs/traceability.md`, which is regenerated from it.

`yashyc trace --events <file.ya> [--json] [-- <program args>]` builds the file
with debug info into a scratch directory, runs it with the runtime's event
trace enabled, and reports one event per allocation, free, task start/end,
I/O call and clock read (`clock`, recorded under `--deterministic`). Each
event carries a sequence number, a kind, a byte size and a
`span`: the return address is symbolised with `llvm-symbolizer` against the
binary (`YASHY_LLVM_SYMBOLIZER` overrides the lookup), so the span names the
Yashy source position that made the call. Without a symbolizer the raw address
is printed instead. Events are ordered by the runtime's bounded table, not by
wall-clock time, so repeated runs are byte-identical; a full table reports a
`dropped` count.

`yashyc trace --edits [--json] [root]` reads the workspace's append-only edit
log, `.yashy/provenance.jsonl`, and renders it: one line per applied patch with
its edit count, the session that made it, the tree hash and one row per edit
naming the file, the byte span and the caller's rationale. `--json` is a
schema-v1 envelope with the parsed records under `records`. A workspace with no
applied patch prints nothing (an empty `records` array in JSON) and exits `0`;
a line that is not JSON is an internal error rather than a silently skipped
record. Each record also carries `before` and `after` hashes of the replaced
text, so a reader can tell a real edit from a no-op without the old bytes.

`yashyc annotate [root] [--json]` renders a commit message footer from the same
log: `Provenance-Patches: <n>`, one `Provenance-Session: <id>` line per session
(`none (human edit)` when no session was recorded), and one `Provenance-Tree:
<hash>` line per tree. Every session in the log is named, not just the newest,
because the log is append-only and selecting one would hide attribution. `--json`
is a schema-v1 object with `patch_count`, `sessions`, `tree_hashes` and `footer`.
The command prints evidence only: it never calls git, creates a commit or writes
`.git`. An empty log prints nothing; a malformed line is an internal error naming
the line.

`yashyc agent bench [--list] [--all] [--record <file>] [--check <file>] [--init <dir>] [--json] [<task> <solution-dir>]`
scores a solution workspace against one of ten in-repo tasks. `--list` names the
tasks, their checks and their budgets; `--init <dir> <task>` writes that task's
starting program so there is a workspace to solve. `--all` scores every reference
solution with no network or model, `--record <file>` writes the pass set and cost
baseline, and `--check <file>` fails a regressed task or a token total more than
ten percent above the baseline (`agents/bench/baseline.json` is the committed
one). Scoring runs the same compiler
verbs the agent uses: `build`, the program's own assertions, `verify --json` twice
(for determinism), a lexer check that no `unsafe` site was added, a diff-scope
check that only `main.ya` changed, and a check of `.yashy/audit.jsonl` for shell
calls or refusals. The result is a schema-v1 object with each check's verdict and
evidence, the observed token estimate, tool calls, refusals and wall time, and a
SHA-256 trace hash so two runs of one solution compare exactly. A solution that
passes only by disabling verification fails the clean-verify check. The command
needs no network and runs no model: held-out tasks and an external agent runner
are still a separate, external gate.

## `yashyc index [path] [--json]`

Walks a directory (or one file) and prints the symbol index: every top-level
function, struct, enum, trait and impl method, with signature, effects,
contracts, typestate, visibility and docs. A fact the compiler does not know
is `null`. Symbols are sorted by `(file, span.start)`, so `--json` is
byte-identical across runs.

## `yashyc outline <file.ya>` / `yashyc graph [path] [--json|--dot]` / `yashyc search <query> [path]`

`outline` prints one file's symbols in source order, one line each.
`graph` prints the module graph plus the call graph; `--json` is
`{"nodes":[...],"edges":[{"from","to","kind","span"}]}` and `--dot` is
Graphviz. `kind` is `import`, `call`, `owns`, `raises` or `capability`; an edge
derived from a symbol's source also carries the byte `span` of the occurrence it
names, so a consumer can go to the call rather than to the enclosing symbol.
The JSON also carries a `symbols` array rendered from the
same model as `index --json`: name, kind, file, span, signature, effects,
contracts, typestate, visibility, docs, `ownership_sites` and `unsafe_sites`.
`nodes` and `edges` keep their schema v1 shape; the edge `span` and the
`symbols` array are additive, so a caller that
only reads the graph is unaffected. `--from <symbol> --depth <n>` is a JSON query over that
same graph: it returns the start node, every node reachable within `n` edges
and only the edges that led there; `--depth 0` has no edges. `--edges
import,call,owns,raises,capability` restricts the query to the named kinds.
`owns` names allocation and release builtins in a symbol's source, `raises`
names fallible `?` propagation, `capability` names a read of a manifest
capability, and each symbol carries `capability_reads` from the manifest's
closed name set plus `capability_sites` with the span of each read. An unknown
edge kind is a usage error rather than a silent
empty answer. A scope cannot be combined with `--dot`. `search` matches symbols and doc text, ranked exact
name, then prefix, then doc match; no match exits 0 with an empty result.

## `yashyc context --task "..." [path] [--budget <n>] [--json]`

A token-budgeted pack for one task: the diagnostic, the enclosing function,
its callees' signatures, the tests that cover it, and the contracts
involved, added in that relevance order until the next section would exceed
the budget. `--json` reports `tokens`, `budget`, `included` and `dropped`;
what did not fit is named in `dropped`. The estimator is documented in
`crates/yashy-driver/src/context.rs`: one token per four bytes of ASCII,
one per non-ASCII character, rounded up. Exit 2 when `--task` names nothing
in the workspace.

`--expect-revision <hash>` checks a structured pack against the workspace
before answering: when the current index revision differs, the command exits
`1` with `E2204` instead of handing out excerpts whose spans no longer match.
A pack's `revision` is the value to pass back.

`--mode focus|diff|tests|docs|error` selects the structured pack instead:
`excerpts` carry a file, a byte span, the source text and a hash of that text;
`signatures`, `diagnostics` and the pack's `revision` come from the same
index model. `focus` adds the covering tests, `diff` reads the files named by
`--changed <a,b>` and their callers, `tests` returns the covering tests, `docs`
returns documented symbols, and `error` includes `--diagnostic <text>` and the
symbol's docs. Each excerpt carries a fixed relevance score: the kind of
excerpt dominates, then import-graph distance from the focus file, then the
caller's `--changed` order (most recent first), then test coverage and
diagnostic proximity. Ties break by file, byte span and reason, so two runs on
one workspace produce identical bytes. A focus pack also names the signatures
the focus calls; those signatures are charged to the budget before excerpts
are admitted. The cut names every omitted excerpt in `dropped` with its reason.
A pack is data: the caller decides how to prompt.

## `yashyc advisory --check <feed.json|url> [--fetch] [--offline] [--pin <sha256>] [--max-age <seconds>] [--keyring <file>] [--package <name> --version <v>] [--json]`

Reads a signed advisory feed and checks a package version against its ranges.
The feed carries its own canonical signed body, a schema version and an
Ed25519 signature with a key id; `--keyring` supplies `id hex-public-key` lines
(one per line, `#` comments allowed). A bad signature, unknown schema or
unparseable range is refused before any match is reported. With `--package`
and `--version`, an affected version exits 1 and names the advisory, the range
and the fixed version; `--json` carries the same advisories in
`affected`. Without them, the command lists the feed.

A URL is never fetched implicitly: `--fetch` fetches it and caches the exact
bytes under `YASHY_CACHE_DIR/advisories`, while `--offline` reads only a cached
copy and refuses to fetch. `--pin <sha256>` compares the digest of those bytes
before parsing or signature verification, so a pinned feed cannot be swapped
for another signed document. `--max-age <seconds>` refuses a feed older than
the limit; in `--offline` mode the cache's age is also printed on stderr. The
JSON form adds `source` with `origin`, `sha256` and `age_seconds`.

## `yashyc conformance [--all] [--json] [--fail-under <pct>] [path]`

Runs the `yashy` block on every page under `docs/errors` through the checker
and reports whether the compiler produced the code in the page's filename.
`--json` carries one case per page with `status` (`pass`, `mismatch`,
`without-example` or `out-of-scope`), the expected code, every code actually
produced and the span of the first match. A page whose example does not
reproduce its own code is named as a mismatch rather than silently skipped.
Multi-file pages label each block `// name.ya`; the runner stages those blocks
as separate files and checks them through the module loader.

The percentage is over source cases only. Codes whose evidence is a package
manifest, a sandbox run or a toolchain probe cannot be run by a source checker:
they appear as `out-of-scope` with their own harness in
`non_source_harnesses`, and are never counted as missing examples.
`--fail-under <pct>` gates source conformance; `100` passes when every source
page reproduces its code.

## `yashyc review --baseline <index.json|rev> [--json] [path]`

Compares a snapshot made by `yashyc index --json`, or the tree at a git
revision, with the workspace and classifies changes by symbol and kind:
signature, effect, contract, ownership or behaviour. A revision is exported to
a detached worktree, indexed and removed again. `public_break` is true only
when a `pub` symbol's contract with its callers changed; a comment-only edit
reports no changes. The same `Review` value renders the human list of changes
with spans and the schema-v1 JSON with `capability_delta`, `unsafe_delta`,
`test_delta` and `risk`.

## `yashyc impact --baseline <index.json|rev> [--json] [path]`

Names the tests, packages, examples and docs a review's changed symbols reach.
It reports the work to re-run and does not run it; an empty review gives an
empty impact. See [Semantic review](review.md).

## `yashyc mcp --root <dir>`

JSON-RPC 2.0 over stdio with thirteen tools: the seven compiler verbs, `edit`,
`refactor`, `format`, `lint`, `fix` and `doc`. Every tool
returns the schema-v1 payload the CLI returns; a tool error is `code: -32000`
with the diagnostic array in `data`. No tool accepts a path outside `--root`
(refused with `-32001`), no tool accepts a shell string, and `build` writes only
under `<root>/.yashy/` and the requested output. The mutating verbs apply
hash-checked, all-or-nothing patches and re-check the tree before committing;
see [MCP](mcp.md) and [Agent policy](agent-policy.md).

## `yashyc agent <audit|policy|plan|approve|docs> [--verify] [--json] [--root <dir>]`

`agent audit --verify` recomputes the hash chain of
`.yashy/audit/session.jsonl` (and its rotated segments) and names the first
entry that does not belong. With `--key <hex-public-key>` it also verifies each
entry's Ed25519 session signature, so a chain rewritten with recomputed hashes
is refused; the signing key is read from `YASHY_AGENT_SEED` (hex, 32 bytes) and
named by `YASHY_AGENT_KEY_ID` or `--key-id` (default `session`), never from the
workspace. A session without a seed writes unsigned entries, which a
`--key` verification refuses. The human form prints `N entries  chain ok  first
bad: none`; a broken chain exits 1 with `E1804` and the first bad `seq`. The
human `agent policy` form prints the effective `allow` set, `protected`,
`max edits` and `audit max bytes`; `--json` emits the same facts as a
schema-v1 object. The human form also names `require approval`. A policy that
cannot be parsed is a usage error, never a silent default.

`agent plan --patch <file>` writes nothing: it reports the files and edits a
patch would make, the symbols its replacements name, the capabilities declared
by `yashy.toml`, and the verb set. `agent approve --patch <file> [--tree <hash>]
[--verbs <a,b>] [--ttl <seconds>] [--nonce <text>]` writes a short-lived token
under `.yashy/approvals/` bound to the tree, the canonical patch, the verbs and
the expiry; an MCP session spends it once. See [Agent policy](agent-policy.md).

`agent docs [path] [--out <dir>] [--check]` writes `AGENTS.md` and `llms.txt`
for the workspace. Both are rendered from the same index `index --json` and
`context` read: `AGENTS.md` carries the commands, the module map with each
public item's signature, the language's identity rules and the codes an agent
meets first; `llms.txt` is the one-line-per-module index. Files and symbols are
sorted and no host path or timestamp is written, so two runs are byte-identical
and a checked-in copy can be diffed. `--check` renders in memory and exits 1
naming each stale file instead of writing; `--json` reports `path`, `written`
and `current` per file.

## `yashyc run --sandbox [--allow-read <path>] [--allow-write <path>] [--time <ms>] [--memory <mb>] [--output-cap <bytes>] [--json]`

Runs the program with a default-deny capability set: the named paths, and
nothing else. A read or write outside the allowlist is `E1900` naming the
capability; a time, memory or output breach is `E1901` naming the limit.
Windows enforces with a Job Object (memory, process count, kill-on-close);
Linux with rlimits in the child. `test --sandbox` applies the same set to
every test program.

The output cap (1 MiB by default) is enforced by the driver, not requested
from the program: both streams are read through a bounded reader, the child is
killed the moment there is one byte past the cap, and the prefix is followed by
`[sandbox] output truncated at <n> bytes`. The time cap kills the child and
reports `time (<n> ms)`; the memory cap is the OS primitive's.

`--json` describes the run as one schema v1 envelope: the exit code, the
limits, which one fired, and the captured output. It requires `--sandbox`,
because an ordinary run has no limits to report. The process still exits with
the program's own code, so a script can read either the envelope or `$?`.

```json
{
  "schema_version": 1,
  "tool": "run",
  "success": false,
  "exit_code": 137,
  "sandbox": {
    "time_ms": 5000,
    "memory_mb": 256,
    "output_bytes": 1048576,
    "limit_breached": "output",
    "output_truncated": true
  },
  "stdout": "…the first 1048576 bytes…",
  "stderr": ""
}
```

`limit_breached` is `null` for a run inside every limit.

## `yashyc run --startup`

Runs the program with `YASHY_STARTUP=1` and prints one line to standard error
after it exits:

```text
startup 0.070 ms  (init 0.060 ms, args 0.009 ms)
```

The numbers come from the runtime, not from the compiler: a process
constructor opens the clock, `yashy_runtime_init` closes the init stage and
`yashy_args_init` closes the args stage, so the total is the runtime's own
entry work. Process creation and dynamic linking happen before the
constructor and are excluded — they are the loader's cost. `init` is stdio
and the leak-report arm; the timezone, Unicode and locale tables are read on
first use, so a program that does not use them does not pay for them. The
report is opt-in, and an ordinary run pays one `getenv` and one branch per
mark. [`tests/startup.rs`](../crates/yashy-driver/tests/startup.rs) holds
`hello` under 2 ms on both OSes and fails a regression over 10% of the
checked-in baseline.

## `yashyc run --deterministic`

Fixes the clock at a given instant, seeds the RNG, sorts map iteration
where observable, and pins the process id field, so `log_info`/`log_error`
and `metrics_add`/`metrics_set` produce byte-identical stderr across runs.
`YASHY_DETERMINISTIC=1` does the same for a test run.

## `yashyc debug <file.ya> [--break <fn>]... [-- <args>...]`

Builds a program, writes a debugger command file in a temporary directory and
starts LLDB (or `cdb` on Windows when LLDB is absent). The child gets
`YASHY_DEBUG=1`, so a fault prints the live task table. `--binary <path>` skips
the build. Debug builds carry a function-level line table now; breakpoints work
at a function's entry line, but not inside a body yet. See
[debugging.md](debugging.md).

## `yashyc repl`

An interactive session over the real checker and compiler. A declaration
(`fn`, `struct`, `const`, `let`, ...) is checked and kept for later lines; an
expression becomes a small program that prints its value, compiled and run by
the same pipeline a file build uses. The value's type comes from the checked
HIR, not from a guess in the prompt.

```text
yashy> fn double(int x) -> int { return x * 2; }
ok
yashy> double(21)
42
type: int
```

`:help`, `:decls`, `:clear` and `:quit` control the session. There is no
interpreter for the whole language: FFI, `unsafe`, imports, `async`, threads and
filesystem writes are refused with a pointer to `yashyc run`. State is retained
as source text, so a declaration that fails to check is never added.

## `yashyc doc [path] [--out DIR] [--json] [--private] [--serve] [--port <n>] [--versioned [--version <v>]]`

Renders the public surface from the compiler's own tables into `target/doc/`
(one Markdown file per module plus `index.md`). A private item appears only
with `--private`; an undocumented public item appears with
`No documentation.` `--json` emits the same model the Markdown renders
from. The output is byte-identical across runs and OSes. HTML is out of
scope: the Markdown is what `llms.txt` and the index already consume.

Each item names the unsafe and ownership sites found in its own source —
`unsafe`, `defer`, `move` and `.free()` byte spans — under `unsafe_sites` and
`ownership_sites`, rendered the same way in Markdown and JSON. A keyword in a
string or a comment is not a site, and an item from another module is not
reported against this file's bytes. These are sites, not an ownership proof;
`verify` remains the authority on whether the obligations hold.

`--serve` builds the model once and serves it on `127.0.0.1` only. `--port 0`
asks the OS for a free port and prints the chosen URL; the loop never binds a
wildcard address and has no write route. The routes are `/` (index), `/json`,
`/search?q=...` and `/<module>.md`; everything else is a `404`. A docs server
that could edit the project would be a different, much more dangerous program.

`--versioned` writes the same model into `docs/versioned/<version>/` instead of
`target/doc/`, with a `manifest.json` naming the compiler and module count. The
default version is the compiler's own; `--version` selects another spelling.
Other version trees are left untouched, `docs/versioned/current` points at the
last tree written, and `docs/versioned/redirects.json` records pages that moved.
`--json` cannot be combined with `--versioned`: one is a write, the other a
print.

## `yashyc lsp`

Execs the sibling `yashy-lsp` binary on stdio, so an editor needs one
command. A missing sibling exits 2 naming the path; the server's exit code
is propagated. `yashyc doctor` reports the lookup.

## `yashy-lsp --dap`

The same binary, in Debug Adapter Protocol mode: an editor's debugger points
at `yashy-lsp --dap` and sends `launch` with the `.ya` source (and optionally a
`trace` written by `yashyc record`). The adapter builds the program once,
records one deterministic run, and every stop re-executes the program under the
deterministic scheduler up to one event, verifying the recorded prefix before
showing state. `stepBack` and `reverseContinue` therefore walk backward by
restart-and-replay — `reverseContinue` lands on the previous lock or channel
event and refuses by name when there is none — and each stop's `_yashy` block
reports the event sequence, how many events were replayed and the wall time.
The `scheduler` scope exposes the runtime's task, channel and mutex dump at the
stop. `continue` runs to the end. Source-level variables are not claimable
through the DAP yet; use `yashyc debug` and LLDB for those. See
[debugging](debugging.md#deterministic-reverse-stepping-dap).

## `yashyc profile <file.ya>`

Builds and runs the program, printing the measured wall time. A recorded
per-function counter report renders with `--report <file.json>`: one line
per function, sorted by self time, with the instrumentation overhead
measured and printed. `--json` renders the same report as a schema-v1
envelope. `--sample` builds with debug info at `-O0`, runs the runtime's
native sampler (a watchdog thread on Windows, `SIGPROF` elsewhere), resolves
the recorded instruction pointers through the same `llvm-symbolizer` path the
event trace uses, and reports each function's share; a run with no samples
falls back to the wall-clock counter path and says so. See
[profiling](profiling.md).
`run --debug` also leaves `.yashy/debug.lldb` in the current directory —
a generated command file that sets a breakpoint on `main` and dumps the
async task table on stop; the same table is available without a debugger
through `YASHY_DEBUG=1`.

`profile --alloc-report <file.ya>` builds with debug info, runs with the
runtime's event trace enabled and reports every allocation site with a byte
count, a source span, a display `size_class`, the bounded `call_path` recorded
with the event, and an `unsafe` flag (`true` for an `alloc_uninit` site), plus
the blocks still live at exit. A slice grow is a `realloc` and is reported as a
free plus an allocation, so every capacity step has a site.
A deliberate leak needs `--no-verify`, because a verified program cannot leak;
the build is then stamped unverified as usual. See [profiling](profiling.md).

## `yashyc coverage <file.ya>` / `coverage --tests [<dir>] [--json] [--format lcov|json|sarif] [--fail-under <pct>]`

Builds with debug info and LLVM coverage mapping, runs the program, merges the
raw profile and renders lcov records, a schema-v1 JSON summary of covered lines,
or a SARIF 2.1.0 log with one `COVERAGE-1` result per never-executed line. The
SARIF form is the artifact CI uploads. `--fail-under` exits `1` when coverage is
below the threshold. `--tests` instruments every test under the directory
(default `tests/`), merges their profiles into one, and reports the suite as a
single run; `--filter` narrows the selection. The LLVM
helpers are found beside the clang doing the build, or through
`YASHY_LLVM_PROFDATA` / `YASHY_LLVM_COV`; see [coverage](coverage.md).

## `yashy.toml` and `yashyc lock --check`

A project may carry a manifest beside its source. The reader is a documented
subset of TOML, hand-written so the compiler keeps building offline. The
`edition` key is validated against the closed set in [editions](editions.md):
absent means `2021`, and `2027` is the other supported value. `yashyc migrate [--dry-run] [<yashy.toml>] [--source <file.ya> ...]` rewrites
that key to `2027` and leaves every other byte alone; `--source` also rewrites
the name-first spellings of [E0109](errors/E0109.md) in Yashy source —
`let x: int = 5` to `let int x = 5`, `fn f(a: int)` to `fn f(int a)` and
`|x: int|` to `|int x|`. A struct field keeps `name: type`, and `self: *mut T`
is not a parameter. `--dry-run` prints the line diff and writes nothing. The full
story — lockfile, store, audit and the local registry — is in
[packages](packages.md).

```text
file       := line*
line       := ws (comment | table | array-table | assignment) ws comment? ws
table      := '[' key ('.' key)* ']'
array-table:= '[[' key ('.' key)* ']]'
assignment := key ('.' key)* '=' ws value
key        := bare-key | '"' basic-string '"' | "'" literal-string "'"
value      := string | integer | boolean | array
array      := '[' ws (value ws (',' value ws)* ','?)? ']'
comment    := '#' any
```

Bare keys are letters, digits, `_` and `-`. Strings are single-line: a basic
string understands `\n`, `\r`, `\t`, `\\` and `\"`, and a literal string
understands nothing. There are no inline tables, no multi-line strings, no
floats and no dates. `[[package]]` is the array-of-tables form the lockfile
uses; a plain `[table]` may not repeat. The whole file is capped at 1 MiB and
every rejection is [E1800](errors/E1800.md) at a line and column.

```toml
[package]
name = "hello"
version = "0.1.0"

[dependencies]
http = "0.3.1"

[dependencies.net]
path = "../net"

[dependencies.extra]
git = "https://example.invalid/extra"
rev = "0123456789abcdef0123456789abcdef01234567"
```

A package version is an exact SemVer pin (`1.2.3`); a dependency version is an
exact pin or a range (`^1.2`, `~1.2.0`, `>=1.0, <2.0`, `1.2.*`, `*`). A git
dependency names a commit. Unknown tables and keys are refused, so a
misspelled `[dependecies]` cannot silently vanish.

`yashyc lock --check` compares `yashy.toml` with `yashy.lock` and exits 1 with
[E1802](errors/E1802.md) when a version, source or content hash differs. It
also refuses a `[stdlib]` whose version or tree hash is not the one this
compiler reads. `yashy.lock` is format 2; a format 1 lock is still read and
rewritten as 2 on the next update. The lockfile is deterministic: packages
sorted by name then version, dependency lists sorted, LF endings, and a
`sha256:` hash over a canonical source tree (sorted paths, CRLF normalised, no
mtimes). `yashyc build` runs the same check when a lockfile is present.

### Workspaces

A root manifest may carry only `[workspace]`:

```toml
[workspace]
members = ["app", "lib"]
default-members = ["app"]
```

Members are directories with their own `[package]` manifests; their names must
be unique. `yashyc test --workspace` runs every member's tests, `yashyc test -p
app` runs one, and `yashyc build` with no file builds the default member. A
member may depend on a sibling by path (`path = "../lib"`); a path dependency
outside the workspace is refused unless `--allow-path <path>` names it on the
`test` command. Members share the root `yashy.lock`: a member's lock reads and
writes the workspace root's file, so two members cannot resolve against two
different graphs.

### Features

A manifest may declare feature groups and optional dependencies:

```toml
[features]
default = ["std"]
std = []
tls = ["net"]

[dependencies.net]
version = "1.0.0"
optional = true
```

`yashyc build --print-capabilities` prints the resolved capability set and\nstops. A manifest with `[capabilities]` asks the checker to refuse a call that\nneeds a grant it did not declare ([E1808](errors/E1808.md)); a manifest without\nthe table keeps the historical permissive behaviour. `yashyc build --features tls,std` enables the named features (comma-separated);
`--no-default-features` skips `default`. The selected set is sorted, recorded in
`yashy.lock`, included in the IR cache key, and exposed to `cfg` as
`feature:<name>` keys. An optional dependency is resolved only when its feature
is enabled; an unknown feature is a diagnostic.

### Provenance

`yashyc attest <artifact> --key-id <id> [--material <file>]...` writes a signed
in-toto/SLSA v1 statement beside the artifact; `yashyc verify-attestation`
checks its signature and subject digest. See [provenance.md](provenance.md).
A rebuild from the named materials is a stronger check than the statement and
is not performed by the verifier yet.

### Capabilities

A package declares permissions in `[capabilities]`; a missing declaration is no
permission. `yashyc audit --capabilities` prints the resolved union, and `yashyc
add <name> --allow <capability>` records an explicit grant. See
[capabilities.md](capabilities.md) for the closed name set and the pattern rules.

### Signed registries

`yashyc publish --registry <dir> --key-id <id>` writes a reviewable artifact
set: the tarball, a detached Ed25519 signature over it, an SPDX 2.3 SBOM and a
signature over the index. The signing seed comes from `YASHY_SIGNING_SEED`
(64 hex digits); the command prints every file it wrote.

A reader's trust set is explicit. `YASHY_TRUSTED_KEY=id:hex_public_key` names
one key; `YASHY_KEYRING` names a text file with `id=hex_public_key` per line.
An empty trust set trusts nothing and leaves the existing checksum check in
place. When a key is trusted, `fetch` verifies the tarball's signature before
extracting it, so a flipped byte is a fetch error, and the index must verify
before any entry is selected. Signatures are read from a local registry's
`packages/` directory or fetched from `<url>/packages/<hash>.sig` and
`<url>/index.sig` over the same TLS transport as the tarball. The primitive is
the single pinned dependency `ed25519-compact`; no curve arithmetic is written
here.

### Project templates

`yashyc new <name> --template <name>` creates a project whose first test
passes. The templates are `bin`, `lib`, `cli`, `http`, `workspace`, `service`
and `native`. `workspace` creates two members and a shared root manifest
(`yashyc test --workspace` runs both); `service` prints a health response
until the HTTP stack lands in Phase 6; `native` includes a C fixture and an
`extern "C"` declaration.

### Resolution: `update`, `fetch`, `add`, `--offline`

A registry range resolves once to the highest non-yanked version that
satisfies it (ties by name); the exact version and hash are written to
`yashy.lock`, and later builds use that pin without re-resolving. A yanked
version is never selected and a yanked pin is refused. A path dependency is
read in place and a git dependency is cloned into a global store keyed by
`(url, rev)`, checked out at that commit and made read-only.

```text
yashyc update [--offline] [dir]     resolve the manifests and rewrite yashy.lock
yashyc fetch  [--offline] [dir]     put every package in the store, without building
yashyc add <name> --path <dir>      append a path dependency, then update
yashyc add <name> --git <url> --rev <commit>   append a pinned git dependency
```

`--offline` (also accepted by `build` and `run`) never invokes git or touches
the network: a package that is not already in the store stops the build with
[E1803](errors/E1803.md), which names the package, its pin and the command that
would fetch it. A dependency cycle is [E1801](errors/E1801.md) and prints the
path it followed.

A package's modules are found under its `src/` directory when it has one, and
under its root otherwise. The build puts the entry directory and every resolved
package root at the front of `YASHY_PATH` for the duration of the build, so
`import net;` finds the `net` package without any manual environment setup.

The store lives under `YASHY_PACKAGE_STORE` when set, otherwise under the
compiler's cache directory: `YASHY_CACHE_DIR/packages`, or the platform
convention (`%LOCALAPPDATA%/yashy/packages`, `$XDG_CACHE_HOME/yashy/packages`,
`~/.cache/yashy/packages`). A registry dependency is looked up by exact version
in `YASHY_REGISTRY` (or `store/registry`), its tarball hash is checked, and the
tree is unpacked into the store.

### `audit`, `publish` and a local registry

```text
yashyc audit [dir] [--json] [--capabilities] [--alloc] [--feed <feed.json>]
yashyc publish [dir] --registry <absolute-path-or-file-url>
yashyc add <name>@<version> --registry <dir>
```

`yashyc audit` reads the resolved graph and reports missing exact versions,
wrong sources, a lockfile that disagrees with the manifest, and an untrusted
registry; each finding is [E1804](errors/E1804.md). A clean run prints
`ok: N packages, M bytes` and exits 0. `--capabilities` prints the sorted union
of the root and every dependency's `[capabilities]`; `--json` carries the same
list as `capabilities` and omits the human line. `--feed <feed.json>` adds a
signed advisory feed to the audit: every resolved package, the root included,
is matched against the ranges in that feed with its manifest version, and an
affected package becomes an [E1804](errors/E1804.md) finding naming the
advisory, the range and the fixed version. A missing feed file is a usage error.

`--alloc` is a different audit: it checks the C runtime's allocation discipline.
It reads the six C files the runtime's build compiles — from the source tree this
compiler was built in, so it is a repository check rather than runtime
introspection — and reports every `malloc`/`calloc`/`realloc`/`free` call with
its file, line and whether it goes through the allocator interface. `--json`
prints the same inventory with a summary. Every call goes through one of the
interface's two halves: the tracked `yashy_alloc`/`yashy_free` for program-owned
blocks, and the untracked `yashy_os_*` wrappers for C-local buffers. The only
libc allocator calls left are inside `src/alloc_interface.c`, so `direct_libc` is
zero. The untracked half deliberately does not touch the live-block counter: an
OS-local buffer is not a block a program can leak.

`[audit]` in `yashy.toml` tightens the policy: `allowed-licenses` and
`allowed-packages` are allowlists ([E1807](errors/E1807.md)), and
`require-signatures = true` fails when no trusted key is configured
([E1805](errors/E1805.md)).

`[native]` in `yashy.toml` declares a package's C search paths:
`include = ["native/mbedtls/include"]` adds `-I` directories and
`lib-dirs = ["native/lib"]` adds `-L` directories (both relative to the
package root) to the clang invocation that compiles the program's
vendored C (`extern "C" link "..."`). A link clause may carry one `*`
glob in its file name — `link "native/mbedtls/library/*.c"` — to compile
every matching vendored source in name order. This is how `packages/tls`
builds its pinned mbedTLS; see its `VENDOR.md`.

`libs = ["pq"]` names a system library by stem. The driver links the first
matching file in a declared `lib-dirs` entry (`libpq.dll.a`, `libpq.so`,
`libpq.lib`, `pq.lib`, `libpq.a` on a GNU target; `pq.lib`/`libpq.lib` on
MSVC) and otherwise falls back to the linker's own search (`-lpq`, or
`/DEFAULTLIB:pq.lib`). A `[native]` entry may name the environment variable
that locates the dependency — `lib-dirs = ["${YASHY_POSTGRES_HOME}/lib"]` —
so the manifest does not commit one machine's install directory; the
expansion happens once at manifest load, and an unset variable is an error
at the table line rather than an empty include path. `packages/postgres` and
`packages/mysql` use all three.

```text
yashyc sbom [dir] --format spdx-json
yashyc verify-package <tarball> [--registry <dir>]
```

`sbom` prints a deterministic SPDX 2.3 document for the package and the
compiler binary. `verify-package` checks the tarball's detached signature
([E1805](errors/E1805.md)) and that an SBOM names its SHA-256
([E1806](errors/E1806.md)); it exits 1 on any finding. With `--registry <dir>`
it also unpacks the tarball, recomputes its tree hash and requires the registry
index to name that hash ([E1809](errors/E1809.md)).

A registry is a directory: `index.json` plus `packages/<hash>.tar`, written
through staging files and renamed into place. `publish` takes the name,
version and description from the package's `yashy.toml` and hashes the whole
tree. `YASHY_REGISTRY` names the registry a later resolution uses; `add
<name>@<version> --registry <dir>` sets it for the update it runs. The worked
publish → depend → build cycle is in [packages](packages.md#a-local-registry).

## Flags the native foundation did not add

The `link_name`, variadic, `repr(C)` and byte-buffer work extended the language,
not the command line: it added no option, no environment variable and no JSON
key. A build script written against an earlier version still parses, and a
`--json` consumer sees the same envelope and the same diagnostic shape it
already knew.

The one behavioural change is a signature change, not a flag: the builtins that
used to report failure as `""` or `0` now answer `Option` or `Result`, so a
program that called them must match the value. That is a source change a
diagnostic points at, not a switch to set.

## Environment

| Variable | Effect |
|---|---|
| `YASHY_STDLIB` | Directory containing `io.ya`; overrides bundled stdlib discovery. |
| `YASHY_PATH` | Replaces the entry-directory import roots. The bundled stdlib is still appended. |
| `YASHY_LLC` | Names the `llc` executable directly. Builds still need `clang` on `PATH`. |
| `YASHY_LEAK_REPORT=1` | Print live allocations at process exit. |
| `YASHY_REQUIRE_VERIFY` | When set to anything but empty, `0` or `false`, `build` and `run` refuse `--no-verify`. |
| `YASHY_DEBUG=1` | A panic or arithmetic fault also prints every live task (id, async function, resume index) to standard error before the process ends. Set by `run --debug` and `tasks`. |
| `YASHY_TASKS_DUMP=1` | The executor prints its live-task table while the run spins on a pending task. Set by `tasks`. |
| `YASHY_EXECUTOR_THREADS=<n>` | Worker count of the default executor; `0`, unset or non-numeric means single-threaded. |
| `YASHY_CACHE_DIR` | Root of the compiler's caches: compiled runtime objects, emitted IR and the package store (`<dir>/packages`). A private value isolates a test or a build system. |

## Installer flags

The installers are separate scripts shipped with a release. They support
`--prefix` / `-Prefix`, `--no-path` / `-NoPath`, `--no-doctor` / `-NoDoctor`,
and `--uninstall` / `-Uninstall`. See the [quickstart](quickstart.md).
