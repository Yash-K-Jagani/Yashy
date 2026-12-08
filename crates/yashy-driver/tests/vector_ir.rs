//! Pass-level vector IR assertions (11B Task 2, step 1).
//!
//! Yashy emits scalar IR and hands it to `clang`; the vectorizer is
//! LLVM's. What Yashy owns is giving it a loop it *can* vectorize: the
//! bounds check deleted by proof and a wrapping accumulator with no
//! overflow branch in the way. This test emits the IR, runs it through
//! `clang -O3 -march=x86-64-v3 -emit-llvm`, and asserts the vector add
//! is there — and absent at `-O0`, so the assertion discriminates.
//!
//! The test needs a `clang` on PATH (or `$YASHY_CLANG`) and an x86-64
//! host for the `-march` spelling; without either it passes by
//! skipping, loudly, rather than by pretending.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

const PROGRAM: &str = "\
fn sum_indexed([]int xs) -> int {
    let total = 0;
    for i in 0..xs.len() {
        if let Some(v) = xs[i] {
            total = wrapping_add(total, v);
        }
    }
    xs.free();
    return total;
}

fn main() {
    let fn([]int) -> int f = sum_indexed;
    let xs = []int {};
    xs.reserve(1000000);
    let i = 0;
    while i < 1000000 {
        xs.push(i % 7);
        i = i + 1;
    }
    print(f(xs));
}
";

fn find_clang() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("YASHY_CLANG") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Some(path);
        }
    }
    for dir in std::env::split_paths(&std::env::var_os("PATH")?) {
        for name in ["clang.exe", "clang"] {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn has_vector_add(ir: &str) -> bool {
    ir.lines().any(|line| {
        let line = line.trim();
        line.contains(" add <") && line.contains("x i64>")
    })
}

#[test]
fn a_proved_index_loop_vectorizes_at_o3() {
    if !cfg!(target_arch = "x86_64") {
        eprintln!("skipping vector IR assertion: -march=x86-64-v3 needs an x86-64 host");
        return;
    }
    let Some(clang) = find_clang() else {
        eprintln!("skipping vector IR assertion: no clang found (set YASHY_CLANG)");
        return;
    };
    let dir = common::work_dir("vector-ir");
    common::write(&dir, "main.ya", PROGRAM);
    let source = dir.join("main.ya");

    let emitted = Command::new(common::yashyc())
        .args(["build", "--emit-ir"])
        .arg(&source)
        .output()
        .expect("the yashyc CLI must run");
    assert!(
        emitted.status.success(),
        "emitting IR failed:\n{}",
        String::from_utf8_lossy(&emitted.stderr)
    );
    let raw_ir = dir.join("raw.ll");
    std::fs::write(&raw_ir, &emitted.stdout).expect("write the raw IR");

    let optimize = |level: &str, out: &Path| {
        let output = Command::new(&clang)
            .args([
                level,
                "-S",
                "-emit-llvm",
                "-march=x86-64-v3",
                raw_ir.to_str().expect("path is utf8"),
                "-o",
                out.to_str().expect("path is utf8"),
            ])
            .output()
            .expect("clang must run");
        assert!(
            output.status.success(),
            "clang {level} failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        std::fs::read_to_string(out).expect("read the optimized IR")
    };

    let o3 = optimize("-O3", &dir.join("o3.ll"));
    assert!(
        has_vector_add(&o3),
        "the -O3 IR must contain a vector add (the loop vectorized):\n{o3}"
    );
    let o0 = optimize("-O0", &dir.join("o0.ll"));
    assert!(
        !has_vector_add(&o0),
        "the -O0 IR must stay scalar, or the assertion above proves nothing"
    );
}
