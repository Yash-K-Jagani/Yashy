# Coverage

`yashyc coverage <file.ya>` measures which mapped source lines ran. It is
source-based: the debug build attaches `!dbg` locations from HIR spans, clang
writes a coverage mapping from them, and llvm-cov reads the recorded profile
back as lcov records. Today the mapping clang produces covers the runtime's C
sources: clang generates profile instrumentation and the coverage-map records in
its front end, and an input that is already LLVM IR gets neither, even with the
instrumentation flag on the link. The report's `source` field still names the
Yashy program that was measured. Mapping Yashy lines is the named exception in
`docs/gates.md`.

```text
yashyc coverage main.ya
yashyc coverage --json main.ya
yashyc coverage --format json --fail-under 80 main.ya
yashyc coverage --tests --json --fail-under 80
yashyc coverage --tests tests/http --filter routes
```

`coverage --tests [<dir>]` instruments every test under the directory (the
default is `tests/`), runs each one, merges the raw profiles with
`llvm-profdata merge -sparse`, and exports every instrumented binary against
that one merged profile. A line is covered when any test reached it, which is
the number a CI gate should read. `--filter` narrows the suite the same way
`test --filter` does. A test that fails to build or exits non-zero stops the
run, because a partial suite would understate coverage.

The command builds the file with `--debug-info` and coverage instrumentation
in a scratch directory, runs it with `LLVM_PROFILE_FILE` set, merges the raw
profile with `llvm-profdata merge -sparse`, and exports lcov with
`llvm-cov export -format=lcov`. Both helpers are looked up beside the clang
used for the build; `YASHY_LLVM_PROFDATA` and `YASHY_LLVM_COV` override the
lookup. If either is missing the command is a usage error naming what to
install, never a silent empty report.

Without `--format` the command prints the lcov records. With `--format json`
(or `--json`) it prints a schema-v1 envelope with `files`, `covered_lines`,
`total_lines` and a rounded `percent`. `--fail-under <pct>` exits `1` when the
covered fraction is below the threshold; it is meant for CI and is a gate, not
a change to the report. Program arguments go after `--`.

The scratch binary, raw profile and merged profile are removed after the run.
A program that exits non-zero is refused: a partial run would report coverage
that never reached the lines after a failure.
