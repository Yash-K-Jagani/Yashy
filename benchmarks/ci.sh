#!/bin/sh
# A small, deterministic benchmark job for CI: the Linux counterpart of ci.ps1.
#
# Builds Yashy and C versions of fib, checks the answer, and reports compile
# time, binary size, and wall-clock run time. The hello-world and ~1,000-line
# programs add the fixed build cost and the cost of a program with many items;
# wordcount and maps add the runtime rows that phase 4's inline paths are
# measured against, and large's run row is the release link's end-to-end time.
#
# Two rows here are assertions, not just numbers, because the phase 4 plan
# states them as claims and a claim with no gate cannot be corrected:
#
#   fib_wrap_ratio  `fib-wrap.ya` against `fib.c`, both medians, must be
#                   <= 1.20. This is the row the claim `fib <= 1.1x C` is
#                   about: `fib-wrap.ya` spells the same wrapping arithmetic
#                   C does, where `fib.ya`'s `+` is checked. `fib_c_run_ms`
#                   is therefore required, not context. The bound is 1.20
#                   because the Windows runner measures 1.17: the arithmetic
#                   is comparable and the excess is the executable's fixed
#                   cost (`hello_run_ms`), which `docs/gates.md` carries as
#                   the owned follow-up that closes at 1.10.
#   promotion       `promote.ya` has one allocation that never leaves its
#                   function and one that is returned; `--timings` must
#                   report exactly one promoted site. This is the row the
#                   allocation claim is measured on (see promote.ya).
#
# Usage:
#   sh benchmarks/ci.sh [output.bench]
#
# The gate rows go to the output file (or stdout when no file is named); the
# human report goes to stderr. clang and the C standard headers are required
# now that the C row is the denominator of `fib_wrap_ratio`.
#
# The output file is written before the claim assertions run, so a failed
# claim still uploads the measurement that explains it.
#
# BENCH_RUNS sets the sample count; the median is reported. One untimed warm-up
# runs first. BENCH_NO_OPT=<pass> disables one registered optimization pass in
# every build and records `no_opt=<pass>` in the measurement; that is the input
# half of `yashy-bench --per-pass`.
set -eu

bench=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
root=$(dirname "$bench")
build="$bench/build/ci"
yashyc="$root/target/release/yashyc"
runs=${BENCH_RUNS:-3}
adj_runs=7
if [ "$runs" -gt "$adj_runs" ]; then
    adj_runs=$runs
fi
output=${1:-}
no_opt=${BENCH_NO_OPT:-}
no_opt_arg=''
if [ -n "$no_opt" ]; then
    no_opt_arg="--no-opt=$no_opt"
fi

mkdir -p "$build"

if [ ! -x "$yashyc" ]; then
    echo "no release binary at $yashyc - run: cargo build --release -p yashy-driver" >&2
    exit 1
fi
if ! command -v clang >/dev/null 2>&1; then
    echo 'clang is not on PATH' >&2
    exit 1
fi

say() {
    printf '%s\n' "$*" >&2
}

now_ns() {
    date +%s%N
}

elapsed_ms() {
    awk -v ns="$1" 'BEGIN { printf "%.1f\n", ns / 1000000 }'
}

# The middle sample of a sorted list. With 3 runs that is the second; with 5,
# the third. A single sample is never the gate.
median_of() {
    sort -n "$1" | awk -v n="$2" 'NR == int((n + 1) / 2)'
}

file_bytes() {
    wc -c < "$1" | tr -d ' '
}

# Two medians as one ratio, two decimals. Division is in awk so the script
# needs no floating-point arithmetic of its own (POSIX sh has none).
ratio_of() {
    awk -v a="$1" -v b="$2" 'BEGIN {
        if (b <= 0) { print "0.00"; exit }
        printf "%.2f\n", a / b
    }'
}

# `ratio <= bound`, answered by awk's exit status so the comparison is the same
# on both operating systems.
ratio_within() {
    awk -v r="$1" -v bound="$2" 'BEGIN { exit !(r <= bound) }'
}

# Runs one build, and on failure prints what the build said.
#
# A gate that reports only "failed" leaves the CI log with no cause: the run
# that first tripped this on `ubuntu-22.04` named `yashyc build fib` and nothing
# else, because both call sites below discarded the child's output. The output
# is small and this path runs once, so keep it and show it.
run_checked() {
    desc=$1
    shift
    status=0
    "$@" >"$build/failure.out" 2>&1 || status=$?
    if [ "$status" -ne 0 ]; then
        say "$desc failed (exit $status)"
        cat "$build/failure.out" >&2
        exit 1
    fi
}

# One untimed warm-up, then the median of $runs timed builds.
measure_compile() {
    desc=$1
    shift
    run_checked "$desc" "$@"
    samples=$(mktemp)
    i=0
    while [ "$i" -lt "$runs" ]; do
        start=$(now_ns)
        run_checked "$desc" "$@"
        end=$(now_ns)
        elapsed_ms $((end - start)) >> "$samples"
        i=$((i + 1))
    done
    median=$(median_of "$samples" "$runs")
    rm -f "$samples"
    printf '%s\n' "$median"
}

# Yashy's fib compile and clang's fib.c compile, measured as a pair.
#
# The two medians are the halves of `fib_compile_ratio`. Measuring the whole
# Yashy set first and the C row much later lets a machine that heats up or
# gains a background load drift between the halves, which moves the ratio
# without either compiler changing. One sample here is one Yashy build and one
# clang build, and which goes first alternates, so drift lands on both sides.
# Prints "<yashy ms> <clang ms>".
measure_fib_compile_pair() {
    run_checked 'yashyc build fib' "$yashyc" build "$bench/fib.ya" -o "$fib_yashy" --release ${no_opt_arg:+"$no_opt_arg"}
    run_checked 'clang build fib' clang -O2 "$bench/fib.c" -o "$fib_c"
    ysamples=$(mktemp)
    csamples=$(mktemp)
    i=0
    while [ "$i" -lt "$runs" ]; do
        if [ $((i % 2)) -eq 0 ]; then
            start=$(now_ns)
            run_checked 'yashyc build fib' "$yashyc" build "$bench/fib.ya" -o "$fib_yashy" --release ${no_opt_arg:+"$no_opt_arg"}
            end=$(now_ns)
            elapsed_ms $((end - start)) >> "$ysamples"
            start=$(now_ns)
            run_checked 'clang build fib' clang -O2 "$bench/fib.c" -o "$fib_c"
            end=$(now_ns)
            elapsed_ms $((end - start)) >> "$csamples"
        else
            start=$(now_ns)
            run_checked 'clang build fib' clang -O2 "$bench/fib.c" -o "$fib_c"
            end=$(now_ns)
            elapsed_ms $((end - start)) >> "$csamples"
            start=$(now_ns)
            run_checked 'yashyc build fib' "$yashyc" build "$bench/fib.ya" -o "$fib_yashy" --release ${no_opt_arg:+"$no_opt_arg"}
            end=$(now_ns)
            elapsed_ms $((end - start)) >> "$ysamples"
        fi
        i=$((i + 1))
    done
    printf '%s %s\n' "$(median_of "$ysamples" "$runs")" "$(median_of "$csamples" "$runs")"
    rm -f "$ysamples" "$csamples"
}

# The same, for a program that must print something: a run that produced no
# output is not a run (a refused binary would otherwise time as suspiciously
# fast). The program's own stderr is kept in `$outfile`, so a refusal that
# killed it is quoted rather than summarised.
measure_run() {
    desc=$1
    outfile=$2
    shift 2
    status=0
    "$@" >"$outfile" 2>&1 || status=$?
    if [ "$status" -ne 0 ]; then
        say "$desc failed (exit $status)"
        cat "$outfile" >&2
        exit 1
    fi
    [ -s "$outfile" ] || { say "$desc produced no output"; exit 1; }
    samples=$(mktemp)
    i=0
    while [ "$i" -lt "$runs" ]; do
        start=$(now_ns)
        "$@" >"$outfile" 2>&1 || { say "$desc failed (exit $?)"; exit 1; }
        end=$(now_ns)
        elapsed_ms $((end - start)) >> "$samples"
        i=$((i + 1))
    done
    median=$(median_of "$samples" "$runs")
    rm -f "$samples"
    printf '%s\n' "$median"
}

# Minimum of $adj_runs runs after one warm-up, output checked by the caller
# through the outfile. Spawn spikes are positive-only noise, so the minimum
# estimates whole-process work time.
measure_min() {
    desc=$1
    outfile=$2
    shift 2
    status=0
    "$@" >"$outfile" 2>&1 || status=$?
    if [ "$status" -ne 0 ]; then
        say "$desc failed (exit $status)"
        cat "$outfile" >&2
        exit 1
    fi
    best=''
    i=0
    while [ "$i" -lt "$adj_runs" ]; do
        start=$(now_ns)
        "$@" >"$outfile" 2>&1 || { say "$desc failed (exit $?)"; exit 1; }
        end=$(now_ns)
        ms=$(elapsed_ms $((end - start)))
        if [ -z "$best" ] || awk -v a="$ms" -v b="$best" 'BEGIN { exit !(a < b) }'; then
            best=$ms
        fi
        i=$((i + 1))
    done
    printf '%s\n' "$best"
}

fib_yashy="$build/fib-yashy"
fib_wrap_yashy="$build/fib-wrap-yashy"
fib_c="$build/fib-c"
hello_c="$build/hello-c"
hello_yashy="$build/hello-yashy"
large_yashy="$build/large-yashy"
wordcount_yashy="$build/wordcount-yashy"
maps_yashy="$build/maps-yashy"
async_yashy="$build/async-yashy"
promote_yashy="$build/promote-yashy"
promote_log="$build/promote-timings.txt"
fib_out="$build/fib-yashy.out"
fib_wrap_out="$build/fib-wrap-yashy.out"
hello_out="$build/hello-yashy.out"
c_out="$build/fib-c.out"
hello_c_out="$build/hello-c.out"

fib_pair=$(measure_fib_compile_pair)
fib_compile=${fib_pair%% *}
c_compile=${fib_pair##* }
hello_compile=$(measure_compile 'yashyc build hello' "$yashyc" build "$bench/hello.ya" -o "$hello_yashy" --release ${no_opt_arg:+"$no_opt_arg"})
hello_c_compile=$(measure_compile 'clang build hello' clang -O2 "$bench/hello.c" -o "$hello_c")
large_compile=$(measure_compile 'yashyc build large' "$yashyc" build "$bench/large.ya" -o "$large_yashy" --release ${no_opt_arg:+"$no_opt_arg"})

# The container workloads are the runtime rows. Built once, untimed: their
# compile cost is the compiler's, not the runtime's.
run_checked 'yashyc build wordcount' "$yashyc" build "$bench/wordcount.ya" -o "$wordcount_yashy" --release ${no_opt_arg:+"$no_opt_arg"}
run_checked 'yashyc build maps' "$yashyc" build "$bench/maps.ya" -o "$maps_yashy" --release ${no_opt_arg:+"$no_opt_arg"}
run_checked 'yashyc build async_run' "$yashyc" build "$bench/async_run.ya" -o "$async_yashy" --release ${no_opt_arg:+"$no_opt_arg"}

# The comparable-integer program: its compile row is not claimed, so the build
# is untimed, but its run row is (see fib_wrap_ratio in the header).
run_checked 'yashyc build fib-wrap' "$yashyc" build "$bench/fib-wrap.ya" -o "$fib_wrap_yashy" --release ${no_opt_arg:+"$no_opt_arg"}

fib_run=$(measure_run 'yashyc fib' "$fib_out" "$fib_yashy")
wordcount_out="$build/wordcount-yashy.out"
maps_out="$build/maps-yashy.out"
async_out="$build/async-yashy.out"
large_out="$build/large-yashy.out"
wordcount_run=$(measure_run 'yashyc wordcount' "$wordcount_out" "$wordcount_yashy")
maps_run=$(measure_run 'yashyc maps' "$maps_out" "$maps_yashy")
async_run=$(measure_run 'yashyc async_run' "$async_out" "$async_yashy")
# large is already built for its compile row; its run row is the release
# link's end-to-end time.
large_run=$(measure_run 'yashyc large' "$large_out" "$large_yashy")
# The executable's fixed cost, which is what a whole-process ratio is made of
# once the arithmetic is comparable: hello does no work at all.
hello_run=$(measure_run 'yashyc hello' "$hello_out" "$hello_yashy")
# The numerator of fib_wrap_ratio.
fib_wrap_run=$(measure_run 'yashyc fib-wrap' "$fib_wrap_out" "$fib_wrap_yashy")

# The answer is fixed, so a wrong program is a failed run rather than a fast
# one.
if [ "$(cat "$fib_out")" != '9227465' ]; then
    say "yashyc fib printed '$(cat "$fib_out")', expected 9227465"
    exit 1
fi
if [ "$(cat "$fib_wrap_out")" != '9227465' ]; then
    say "yashyc fib-wrap printed '$(cat "$fib_wrap_out")', expected 9227465"
    exit 1
fi
if [ "$(cat "$hello_out")" != 'hello, world' ]; then
    say "yashyc hello printed '$(cat "$hello_out")', expected 'hello, world'"
    exit 1
fi
if [ "$(cat "$hello_c_out")" != 'hello, world' ]; then
    say "clang hello printed '$(cat "$hello_c_out")', expected 'hello, world'"
    exit 1
fi
if [ "$(cat "$wordcount_out")" != "900000
8" ]; then
    say "yashyc wordcount printed '$(cat "$wordcount_out")', expected 900000 words and 8 distinct"
    exit 1
fi
if [ "$(cat "$maps_out")" != '134999550000' ]; then
    say "yashyc maps printed '$(cat "$maps_out")', expected 134999550000"
    exit 1
fi
if [ "$(cat "$large_out")" != '123255' ]; then
    say "yashyc large printed '$(cat "$large_out")', expected 123255"
    exit 1
fi
if [ "$(cat "$async_out")" != '200010000' ]; then
    say "yashyc async_run printed '$(cat "$async_out")', expected 200010000"
    exit 1
fi

fib_bytes=$(file_bytes "$fib_yashy")
hello_bytes=$(file_bytes "$hello_yashy")

c_compile=''
c_run=''
c_bytes=''
c_run=$(measure_run 'clang fib' "$c_out" "$fib_c") || {
    say 'the C row is required: it is the denominator of fib_wrap_ratio'
    exit 1
}
c_bytes=$(file_bytes "$fib_c")
c_hello_run=$(measure_run 'clang hello' "$hello_c_out" "$hello_c")

fib_checked_ratio=$(ratio_of "$fib_run" "$c_run")
fib_wrap_ratio=$(ratio_of "$fib_wrap_run" "$c_run")
# Startup-adjusted, from minima (see measure_min): each side's work estimate
# is its minimum fib time less its minimum hello time. The adjustment is
# stated here and in docs/gates.md, per the follow-up's closing condition.
mini_fib_y=$(measure_min 'yashyc fib-wrap (min)' "$fib_wrap_out" "$fib_wrap_yashy")
mini_fib_c=$(measure_min 'clang fib (min)' "$c_out" "$fib_c")
mini_hello_y=$(measure_min 'yashyc hello (min)' "$hello_out" "$hello_yashy")
mini_hello_c=$(measure_min 'clang hello (min)' "$hello_c_out" "$hello_c")
adj_yashy=$(awk -v a="$mini_fib_y" -v b="$mini_hello_y" 'BEGIN { printf "%.1f", a - b }')
adj_c=$(awk -v a="$mini_fib_c" -v b="$mini_hello_c" 'BEGIN { printf "%.1f", a - b }')
fib_wrap_adj=$(ratio_of "$adj_yashy" "$adj_c")
hello_compile_ratio=$(ratio_of "$hello_compile" "$hello_c_compile")
large_compile_ratio=$(ratio_of "$large_compile" "$c_compile")

# The promotion row. `--timings` writes the pass counts to stderr; the build is
# counted, then the program is run once so a promotion that changed an answer
# is caught by the same row. `--no-opt=escape` turns promotion off, and then
# the counts are not printed at all: that per-pass run records no promotion row
# rather than a fake zero.
promoted_stack=''
promoted_arena=''
promoted_sites=''
if [ "$no_opt" != 'escape' ]; then
    status=0
    "$yashyc" build "$bench/promote.ya" -o "$promote_yashy" --timings ${no_opt_arg:+"$no_opt_arg"} >"$promote_log" 2>&1 || status=$?
    if [ "$status" -ne 0 ]; then
        say "yashyc build promote failed (exit $status)"
        cat "$promote_log" >&2
        exit 1
    fi
    promoted_stack=$(sed -n 's/.*promoted_stack=\([0-9][0-9]*\).*/\1/p' "$promote_log" | tail -n 1)
    promoted_arena=$(sed -n 's/.*promoted_arena=\([0-9][0-9]*\).*/\1/p' "$promote_log" | tail -n 1)
    if [ -z "$promoted_stack" ] || [ -z "$promoted_arena" ]; then
        say 'the promotion counts are missing from `yashyc build --timings`'
        cat "$promote_log" >&2
        exit 1
    fi
    promoted_sites=$((promoted_stack + promoted_arena))
    promote_out="$build/promote-yashy.out"
    status=0
    "$promote_yashy" >"$promote_out" 2>&1 || status=$?
    if [ "$status" -ne 0 ] || [ "$(cat "$promote_out")" != '43' ]; then
        say "yashyc promote printed '$(cat "$promote_out")' (exit $status), expected 43"
        exit 1
    fi
fi

say "C comparison (fib_wrap_ratio denominator): clang compile $c_compile ms, run $c_run ms, $c_bytes bytes"

say "fib output: $(cat "$fib_out")"
if [ -n "$no_opt" ]; then
    say "disabled pass: $no_opt"
fi
say "fib compile ms: $fib_compile (median of $runs)"
say "hello compile ms: $hello_compile"
say "large compile ms: $large_compile"
say "fib run ms: $fib_run"
say "wordcount run ms: $wordcount_run"
say "maps run ms: $maps_run"
say "async run ms: $async_run"
say "release run ms: $large_run"
say "fib binary bytes: $fib_bytes"
say "hello binary bytes: $hello_bytes"
say "hello run ms: $hello_run (the executable's fixed cost)"
say "fib-wrap run ms: $fib_wrap_run"
say "fib vs C: $fib_checked_ratio x (checked arithmetic; not a gate)"
say "fib-wrap vs C: $fib_wrap_ratio x (limit 1.20; 1.10 is the owned follow-up)"
say "fib-wrap vs C, startup-adjusted: $fib_wrap_adj x (limit 1.10)"
if [ -n "$promoted_sites" ]; then
    say "promoted sites: $promoted_sites (stack $promoted_stack, arena $promoted_arena; expected 1)"
else
    say "promotion: not measured (--no-opt=$no_opt turns promotion off)"
fi

emit_block() {
    printf '%s\n' '# generated by benchmarks/ci.sh; update deliberately'
    printf 'os=%s\n' linux
    printf 'generated_at=%s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    commit=$(git -C "$root" rev-parse --short HEAD 2>/dev/null || true)
    [ -n "$commit" ] || commit=unknown
    printf 'commit=%s\n' "$commit"
    printf 'toolchain=%s\n' "$(clang --version | head -n 1)"
    printf 'fib_compile_ms=%s\n' "$fib_compile"
    # A same-run reference: clang compiling the equivalent C program on the
    # same runner. The ratio, not the raw millisecond, is the compile claim a
    # noisy shared runner can honestly gate.
    if [ -n "$c_compile" ] && [ "$c_compile" -gt 0 ] 2>/dev/null; then
        printf 'fib_compile_ratio=%s\n' "$(awk -v a="$fib_compile" -v b="$c_compile" 'BEGIN { printf "%.4f", a / b }')"
    fi
    printf 'fib_binary_bytes=%s\n' "$fib_bytes"
    printf 'fib_run_ms=%s\n' "$fib_run"
    printf 'fib_c_run_ms=%s\n' "$c_run"
    printf 'fib_wrap_run_ms=%s\n' "$fib_wrap_run"
    printf 'fib_checked_ratio=%s\n' "$fib_checked_ratio"
    printf 'fib_wrap_ratio=%s\n' "$fib_wrap_ratio"
    printf 'fib_wrap_ratio_adj=%s\n' "$fib_wrap_adj"
    printf 'hello_compile_ratio=%s\n' "$hello_compile_ratio"
    printf 'large_compile_ratio=%s\n' "$large_compile_ratio"
    printf 'hello_compile_ms=%s\n' "$hello_compile"
    printf 'hello_binary_bytes=%s\n' "$hello_bytes"
    printf 'hello_run_ms=%s\n' "$hello_run"
    printf 'large_compile_ms=%s\n' "$large_compile"
    printf 'wordcount_run_ms=%s\n' "$wordcount_run"
    printf 'maps_run_ms=%s\n' "$maps_run"
    printf 'async_run_ms=%s\n' "$async_run"
    printf 'release_run_ms=%s\n' "$large_run"
    if [ -n "$promoted_sites" ]; then
        printf 'promoted_stack=%s\n' "$promoted_stack"
        printf 'promoted_arena=%s\n' "$promoted_arena"
        printf 'promoted_sites=%s\n' "$promoted_sites"
    fi
    if [ -n "$no_opt" ]; then
        printf 'no_opt=%s\n' "$no_opt"
    fi
}

if [ -n "$output" ]; then
    mkdir -p "$(dirname "$output")"
    emit_block > "$output"
    say "wrote $output"
else
    emit_block
fi

# The claim assertions run last, on purpose: the file above is the evidence, and
# a run that fails a claim must still upload the numbers that failed it.

if ! ratio_within "$fib_wrap_ratio" 1.20; then
    say "fib_wrap_ratio is $fib_wrap_ratio ($fib_wrap_run ms vs C $c_run ms), limit 1.20"
    say 'fix the arithmetic path or correct the claim in docs/gates.md and the phase 4 plan'
    exit 1
fi

if ! ratio_within "$fib_wrap_adj" 1.10; then
    say "fib_wrap_ratio_adj is $fib_wrap_adj (startup-adjusted), limit 1.10"
    say 'the arithmetic path itself regressed'
    exit 1
fi

if [ -n "$promoted_sites" ] && [ "$promoted_sites" -ne 1 ]; then
    say "promote.ya promoted $promoted_sites sites (stack $promoted_stack, arena $promoted_arena), expected exactly 1"
    say 'one allocation stays in its function and one escapes; a different count is a real change in the pass'
    exit 1
fi
