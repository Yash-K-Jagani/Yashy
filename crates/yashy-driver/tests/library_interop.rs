//! Library interop: a Yashy `--emit=staticlib` archive is linked into a C and a
//! C++ caller through the generated header, and a `--emit=cdylib` is loaded from
//! Python with `ctypes`. The callers are ordinary programs; the only contract
//! they share is the header, the ownership marker and the exported symbol.
//!
//! The host's C compiler is the one the compiler itself links with, so the test
//! asks `doctor --json` for the target instead of guessing a triple. A missing
//! C++ driver or Python is a skip, not a failed library.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const LIBRARY: &str = "\
/// Doubles a number.
pub fn twice(int n) -> int {
    return n + n;
}

/// A fresh string owned by the caller.
pub fn greeting() -> string {
    return \"hello from yashy\";
}
";

const C_CALLER: &str = r#"#include <stdio.h>
#include "out.h"

static void print_string(const yashy_str *s) {
    for (long long i = 0; i < yashy_str_len(s); i++) {
        putchar((int)yashy_str_byte_at(s, i));
    }
}

int main(void) {
    printf("%lld\n", (long long)yashy_fn_twice(21));
    yashy_str s = yashy_fn_greeting();
    print_string(&s);
    printf("\n");
    yashy_str_release_value(&s);
    return 0;
}
"#;

const CPP_CALLER: &str = r#"#include <stdio.h>
#include "out.h"

// The C standard library, not `<iostream>`: the MSVC C++ STL refuses clang
// versions below the one it was built for, and this test is about the header's
// `extern "C"` guard, not about which C++ library the host ships.
static void print_string(const yashy_str *s) {
    for (long long i = 0; i < yashy_str_len(s); i++) {
        putchar(static_cast<int>(yashy_str_byte_at(s, i)));
    }
}

int main() {
    printf("%lld\n", static_cast<long long>(yashy_fn_twice(21)));
    yashy_str s = yashy_fn_greeting();
    print_string(&s);
    printf("\n");
    yashy_str_release_value(&s);
    return 0;
}
"#;

const PYTHON_CALLER: &str = r#"import ctypes
import sys

lib = ctypes.CDLL(sys.argv[1])
lib.yashy_fn_twice.restype = ctypes.c_int64
lib.yashy_fn_twice.argtypes = [ctypes.c_int64]
print(lib.yashy_fn_twice(21))
"#;

fn workspace(name: &str) -> PathBuf {
    let dir = common::work_dir(name);
    common::write(&dir, "mathx.ya", LIBRARY);
    dir
}

/// The triple the compiler was built for, read from its own machine report.
fn host_target() -> String {
    let output = Command::new(common::yashyc())
        .args(["doctor", "--json"])
        .output()
        .expect("the compiler must run");
    let text = String::from_utf8_lossy(&output.stdout);
    text.split("\"target\": \"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .map(str::to_string)
        .unwrap_or_else(|| panic!("doctor --json names the target:\n{text}"))
}

/// The libraries the runtime archive references on this target.
fn platform_link_flags(target: &str) -> Vec<&'static str> {
    if target.contains("windows") {
        // No `-lucrt` here. This caller is a C/C++ program compiled by the
        // host driver, which already chooses a CRT and names the matching
        // import libraries; forcing the dynamic UCRT next to a static default
        // makes `lld-link` reject the duplicate `_wctype` and
        // `_invalid_parameter_noinfo`. The compiler's own link line names
        // `ucrt` because it controls that whole command; a foreign caller
        // owns its CRT choice.
        vec!["-lws2_32", "-lbcrypt"]
    } else if target.contains("apple") {
        vec!["-lpthread", "-lm"]
    } else {
        vec!["-lpthread", "-ldl", "-lm"]
    }
}

fn static_archive(dir: &Path, stem: &str) -> PathBuf {
    dir.join(if cfg!(windows) {
        format!("lib{stem}.lib")
    } else {
        format!("lib{stem}.a")
    })
}

fn build_static(dir: &Path) -> Output {
    Command::new(common::yashyc())
        .args(["build", "mathx.ya", "--emit=staticlib", "--header", "out.h"])
        .current_dir(dir)
        .output()
        .expect("the CLI must run")
}

fn build_shared(dir: &Path, out: &str) -> Output {
    Command::new(common::yashyc())
        .args(["build", "mathx.ya", "--emit=cdylib", "-o", out])
        .current_dir(dir)
        .output()
        .expect("the CLI must run")
}

fn compile(
    driver: &str,
    source: &str,
    archive: &Path,
    target: &str,
    dir: &Path,
    out: &str,
) -> Output {
    let mut command = Command::new(driver);
    command
        .arg(format!("--target={target}"))
        .arg(source)
        .arg(archive)
        .args(platform_link_flags(target))
        .arg("-o")
        // Name the output with the platform's executable suffix. MSVC's
        // linker writes exactly the name it is given, so `-o caller` leaves a
        // file called `caller`; every caller here runs it through
        // `common::exe`, which appends `.exe` on Windows.
        .arg(common::exe(dir, out))
        .current_dir(dir);
    command.output().expect("the C compiler must run")
}

fn run(path: &Path) -> Output {
    Command::new(path)
        .output()
        .expect("the linked caller must run")
}

/// A caller's stdout with the host C runtime's text-mode newlines normalized.
///
/// `printf` writes `\r\n` on Windows because stdout is a text stream, while the
/// same program on Unix writes `\n`; the assertion is about the values, not the
/// line ending.
fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

fn available(driver: &str) -> bool {
    Command::new(driver)
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

#[test]
fn a_c_caller_links_the_static_library_through_the_generated_header() {
    let dir = workspace("library-c-caller");
    let built = build_static(&dir);
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let archive = static_archive(&dir, "mathx");
    assert!(archive.is_file(), "{}", archive.display());

    common::write(&dir, "caller.c", C_CALLER);
    let target = host_target();
    let linked = compile("clang", "caller.c", &archive, &target, &dir, "caller");
    assert!(
        linked.status.success(),
        "the C caller must link:\n{}",
        String::from_utf8_lossy(&linked.stderr)
    );
    let output = run(&common::exe(&dir, "caller"));
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(stdout(&output), "42\nhello from yashy\n");
}

#[test]
fn a_cpp_caller_gets_c_linkage_from_the_header_guard() {
    if !available("clang++") {
        eprintln!("skipping: this host has no C++ driver");
        return;
    }
    let dir = workspace("library-cpp-caller");
    let built = build_static(&dir);
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let header = fs::read_to_string(dir.join("out.h")).expect("the header is written");
    assert!(header.contains("#ifdef __cplusplus"), "{header}");
    assert!(header.contains("extern \"C\" {"), "{header}");

    common::write(&dir, "caller.cpp", CPP_CALLER);
    let target = host_target();
    let archive = static_archive(&dir, "mathx");
    let linked = compile("clang++", "caller.cpp", &archive, &target, &dir, "caller");
    assert!(
        linked.status.success(),
        "the C++ caller must link:\n{}",
        String::from_utf8_lossy(&linked.stderr)
    );
    let output = run(&common::exe(&dir, "caller"));
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        stdout(&output),
        "42\nhello from yashy\n",
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn python_ctypes_loads_the_shared_library_and_calls_an_export() {
    let dir = workspace("library-python-caller");
    let out = format!("libmathx{}", std::env::consts::DLL_SUFFIX);
    let built = build_shared(&dir, &out);
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let library = dir.join(&out);
    assert!(library.is_file(), "{}", library.display());

    common::write(&dir, "call.py", PYTHON_CALLER);
    let output = Command::new(common::python())
        .arg("call.py")
        .arg(&library)
        .current_dir(&dir)
        .output()
        .expect("the Python interpreter must run");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "42");
}
