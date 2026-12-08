#!/bin/sh
# BOLT post-link optimization over the PGO corpus (Linux/ELF only).
#
# For each corpus program: build the plain release binary, profile it
# under `perf record`, rewrite it with `llvm-bolt`, and report the size
# and median-time delta. Correctness is the gate: the optimized binary
# must print exactly what the plain one prints, or the script fails.
#
# BOLT is opt-in tooling, not part of the build: when `llvm-bolt` or
# `perf` is unavailable the script prints SKIP with the reason and
# exits 0, so a machine without the LLVM BOLT tools still runs every
# other row. When the tools are present but BOLT itself fails, the
# script fails loudly with the tool's own output.
#
# Usage:
#   sh scripts/bolt.sh [output file]
#
# BENCH_RUNS sets the sample count for the timing columns.
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
yashyc="$root/target/release/yashyc"
corpus="$root/benchmarks/pgo"
build="$root/benchmarks/build/bolt"
runs=${BENCH_RUNS:-5}
output=${1:-}

mkdir -p "$build"

find_tool() {
    # $1 = plain name, $2 = versioned name (llvm-bolt-18).
    if command -v "$1" >/dev/null 2>&1; then
        command -v "$1"
        return 0
    fi
    if command -v "$2" >/dev/null 2>&1; then
        command -v "$2"
        return 0
    fi
    for candidate in /usr/lib/llvm-*/bin/"$1"; do
        if [ -x "$candidate" ]; then
            printf '%s\n' "$candidate"
            return 0
        fi
    done
    return 1
}

bolt=$(find_tool llvm-bolt llvm-bolt-18 || true)
perf=$(find_tool perf perf || true)
if [ -z "$bolt" ] || [ -z "$perf" ]; then
    missing=""
    [ -z "$bolt" ] && missing="$missing llvm-bolt"
    [ -z "$perf" ] && missing="$missing perf"
    printf 'SKIP bolt: missing:%s (install llvm-bolt and perf to run)\n' "$missing"
    exit 0
fi
if [ ! -x "$yashyc" ]; then
    printf 'SKIP bolt: no release binary at %s - run: cargo build --release -p yashy-driver\n' "$yashyc"
    exit 0
fi

say() {
    printf '%s\n' "$*"
}

fail() {
    printf '%s\n' "$*" >&2
    exit 1
}

now_ns() {
    date +%s%N
}

elapsed_ms() {
    awk -v ns="$1" 'BEGIN { printf "%.1f\n", ns / 1000000 }'
}

median_of() {
    sort -n "$1" | awk -v n="$2" 'NR == int((n + 1) / 2)'
}

percent() {
    awk -v before="$1" -v after="$2" 'BEGIN {
        if (before == 0) { printf "0.0\n" } else { printf "%.1f\n", (after - before) * 100 / before }
    }'
}

# A positive "faster" means the candidate ran in less time.
speedup() {
    awk -v baseline="$1" -v candidate="$2" 'BEGIN {
        if (baseline == 0) { printf "0.0\n" } else { printf "%.1f\n", (baseline - candidate) * 100 / baseline }
    }'
}

expected_for() {
    case "$1" in
        hello) printf 'hello, world' ;;
        fib) printf '6765' ;;
        wordcount) printf '9000\n8' ;;
        maps) printf '14999850000' ;;
        json_text) printf '"a \\"quoted\\" line\\n"\n210000' ;;
        strings) printf '900000' ;;
        *) return 1 ;;
    esac
}

assert_output() {
    exe=$1
    want=$2
    what=$3
    "$exe" >"$build/out.txt" 2>&1 || fail "$what failed (exit $?)"
    got=$(cat "$build/out.txt")
    if [ "$got" != "$want" ]; then
        fail "$what printed '$got', expected '$want'"
    fi
}

measure_median() {
    exe=$1
    "$exe" >/dev/null 2>&1
    samples=$(mktemp)
    i=0
    while [ "$i" -lt "$runs" ]; do
        start=$(now_ns)
        "$exe" >/dev/null 2>&1
        end=$(now_ns)
        elapsed_ms $((end - start)) >> "$samples"
        i=$((i + 1))
    done
    median=$(median_of "$samples" "$runs")
    rm -f "$samples"
    printf '%s\n' "$median"
}

run_or_fail() {
    desc=$1
    shift
    status=0
    "$@" >"$build/failure.out" 2>&1 || status=$?
    if [ "$status" -ne 0 ]; then
        printf '%s failed (exit %s)\n' "$desc" "$status" >&2
        cat "$build/failure.out" >&2
        exit 1
    fi
}

printf 'llvm-bolt: %s\n' "$bolt"
printf 'perf: %s\n' "$perf"

rows=$(mktemp)
printf '%-12s %8s %8s %8s %9s %9s %8s\n' \
    'program' 'plain ms' 'bolt ms' 'faster%' 'plain bytes' 'bolt bytes' 'size%' > "$rows"

for file in "$corpus"/*.ya; do
    stem=$(basename "$file" .ya)
    want=$(expected_for "$stem") || fail "no expected output for $stem; add it to the corpus table"
    plain="$build/$stem-plain"
    optimized="$build/$stem-bolt"
    perfdata="$build/$stem.perf.data"

    say "== $stem"
    run_or_fail "yashyc build $stem" "$yashyc" build "$file" -o "$plain" --release
    assert_output "$plain" "$want" "$stem (plain)"

    # Profile: twenty runs under one recording. A recording the kernel
    # refuses (perf_event_paranoid) is a SKIP, not a failure — the tool
    # is present but this machine will not let it sample.
    if ! perf record -o "$perfdata" -F 99 --call-graph dwarf -- sh -c 'for i in $(seq 1 20); do "$0" >/dev/null; done' "$plain" >"$build/perf.out" 2>&1; then
        say "SKIP bolt for $stem: perf record refused: $(head -n 1 "$build/perf.out")"
        continue
    fi
    if [ ! -s "$perfdata" ]; then
        say "SKIP bolt for $stem: perf wrote no samples"
        continue
    fi

    run_or_fail "llvm-bolt $stem" "$bolt" "$plain" -o "$optimized" -data="$perfdata"
    [ -f "$optimized" ] || fail "llvm-bolt wrote no binary for $stem"
    assert_output "$optimized" "$want" "$stem (BOLT)"

    plain_ms=$(measure_median "$plain")
    bolt_ms=$(measure_median "$optimized")
    plain_bytes=$(wc -c < "$plain" | tr -d ' ')
    bolt_bytes=$(wc -c < "$optimized" | tr -d ' ')
    faster=$(speedup "$plain_ms" "$bolt_ms")
    size=$(percent "$plain_bytes" "$bolt_bytes")
    printf '%-12s %8s %8s %8s %9s %9s %8s\n' \
        "$stem" "$plain_ms" "$bolt_ms" "$faster" "$plain_bytes" "$bolt_bytes" "$size" >> "$rows"
done

say ""
cat "$rows"
say ""

if [ -n "$output" ]; then
    mkdir -p "$(dirname "$output")"
    cat "$rows" > "$output"
    say "wrote $output"
else
    rm -f "$rows"
fi
