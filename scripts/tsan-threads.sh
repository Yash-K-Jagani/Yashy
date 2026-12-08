#!/usr/bin/env bash
# ThreadSanitizer run of the runtime thread harness (`tests/threads.c`
# against the real runtime sources, the same translation units the Rust
# harness in `tests/threads.rs` compiles). Linux only: clang rejects
# -fsanitize=thread for the windows-msvc target. Usage:
#   scripts/tsan-threads.sh [repo-root]
set -euo pipefail

root="${1:-$(cd "$(dirname "$0")/.." && pwd)}"
rt="$root/crates/yashy-runtime"
out="$(mktemp -d)"
trap 'rm -rf "$out"' EXIT

CC="${CC:-clang}"
command -v "$CC" >/dev/null 2>&1 || export PATH="$HOME/bin:/usr/lib/llvm-18/bin:$PATH"

"$CC" -std=c11 -O1 -g -Wall -Wextra -pthread -fsanitize=thread \
    -I"$rt/include" \
    "$rt/tests/threads.c" \
    "$rt/runtime.c" \
    "$rt/hashmap.c" \
    "$rt/src/alloc_interface.c" \
    "$rt/src/executor.c" \
    "$rt/src/platform.c" \
    "$rt/src/sched.c" \
    "$rt/src/startup.c" \
    -lm -o "$out/threads-tsan"

TSAN_OPTIONS=halt_on_error=1 "$out/threads-tsan"
