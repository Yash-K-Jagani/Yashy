//! Library output: a C header generated from checked public functions and a
//! shared object linked with the same code. Private helpers stay out of the
//! header; signatures with no C representation are named as excluded.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn workspace(name: &str) -> PathBuf {
    let dir = common::work_dir(name);
    common::write(
        &dir,
        "main.ya",
        "/// Doubles a number.\npub fn twice(int n) -> int {\n    return n + n;\n}\n\n\
         /// Greets a name; the result belongs to the caller.\npub fn greet(string name) -> string {\n    return name;\n}\n\n\
         fn hidden(int n) -> int {\n    return n;\n}\n\n\
         pub fn no_c_type() -> map[int]int {\n    return map_new();\n}\n\n\
         fn main() {\n    print(twice(2));\n}\n",
    );
    dir
}

fn build(dir: &Path, out: &str) -> (bool, String) {
    let output = Command::new(common::yashyc())
        .args([
            "build",
            "main.ya",
            "--emit=cdylib",
            "--header",
            "out.h",
            "-o",
            out,
        ])
        .current_dir(dir)
        .output()
        .expect("the CLI must run");
    (
        output.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
    )
}

#[test]
fn a_header_is_generated_from_public_c_compatible_functions() {
    let dir = workspace("library-header");
    let exe = format!("libdemo{}", std::env::consts::DLL_SUFFIX);
    let (ok, output) = build(&dir, &exe);
    assert!(ok, "{output}");
    let header = fs::read_to_string(dir.join("out.h")).expect("the header is written");
    assert!(header.contains("YASHY_GENERATED_H"), "{header}");
    assert!(header.contains("#define YASHY_ABI_VERSION 3"), "{header}");
    assert!(
        header.contains("#ifdef __cplusplus\nextern \"C\" {"),
        "a C++ caller gets C linkage: {header}"
    );
    assert!(
        header.contains("char inline_bytes[YASHY_STR_INLINE_CAP + 1];"),
        "the header carries the short-string storage the runtime has: {header}"
    );
    assert!(
        header.contains("long long yashy_str_len(const yashy_str *s);"),
        "{header}"
    );
    assert!(
        header.contains("long long yashy_str_byte_at(const yashy_str *s, long long index);"),
        "{header}"
    );
    assert!(
        header.contains("void yashy_str_release(yashy_str *s);"),
        "{header}"
    );
    assert!(header.contains("int64_t yashy_fn_twice"), "{header}");
    assert!(
        header.contains("yashy_str yashy_fn_greet(yashy_str name)"),
        "a string crosses by value, matching the emitted struct: {header}"
    );
    assert!(
        header.contains("YASHY_OWNED yashy_str yashy_fn_greet"),
        "a returned string is owned by the caller: {header}"
    );
    assert!(
        header.contains("owned by value; release with yashy_str_release_value(&result)"),
        "{header}"
    );
    assert!(
        header.contains("void yashy_str_release_value(yashy_str *s);"),
        "a by-value result is released without freeing the caller's slot: {header}"
    );
    assert!(
        !header.contains("yashy_fn_hidden"),
        "private stays out: {header}"
    );
    assert!(
        header.contains("Not exported (no C-compatible signature): no_c_type"),
        "{header}"
    );
    assert!(dir.join(&exe).is_file(), "the shared object exists");
}

#[test]
fn a_checked_in_header_is_compared_not_rewritten() {
    let dir = workspace("library-header-check");
    let build = |extra: &[&str]| {
        Command::new(common::yashyc())
            .args(["build", "main.ya", "--header", "out.h", "--emit-ir"])
            .args(extra)
            .current_dir(&dir)
            .output()
            .expect("the CLI must run")
    };
    let output = build(&[]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let fresh = build(&["--check"]);
    assert!(
        fresh.status.success(),
        "a freshly written header passes: {}",
        String::from_utf8_lossy(&fresh.stderr)
    );

    fs::write(dir.join("out.h"), "/* edited by hand */\n").expect("edit the header");
    let drifted = build(&["--check"]);
    assert!(
        !drifted.status.success(),
        "a drifted header fails the check"
    );
    let stderr = String::from_utf8_lossy(&drifted.stderr);
    assert!(stderr.contains("is stale"), "{stderr}");
    assert!(stderr.contains("yashyc build --header"), "{stderr}");

    let regenerated = build(&[]);
    assert!(regenerated.status.success());
    let clean = build(&["--check"]);
    assert!(
        clean.status.success(),
        "regenerating clears the drift: {}",
        String::from_utf8_lossy(&clean.stderr)
    );
}

#[test]
fn a_header_check_without_a_header_is_a_usage_error() {
    let dir = workspace("library-check-no-header");
    let output = Command::new(common::yashyc())
        .args(["build", "main.ya", "--check"])
        .current_dir(&dir)
        .output()
        .expect("the CLI must run");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("`--check` needs `--header"), "{stderr}");
}

#[test]
fn a_static_archive_holds_the_program_and_the_runtime() {
    let dir = workspace("library-staticlib");
    let output = Command::new(common::yashyc())
        .args(["build", "main.ya", "--emit=staticlib"])
        .current_dir(&dir)
        .output()
        .expect("the CLI must run");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    // No `-o`: the conventional `lib<stem>.a` beside the source.
    let archive = dir.join(if cfg!(windows) {
        "libmain.lib"
    } else {
        "libmain.a"
    });
    let bytes = fs::read(&archive).expect("the archive exists");
    assert!(
        bytes.starts_with(b"!<arch>\n"),
        "an archive starts with the ar magic"
    );
    // The runtime members travel with the generated object, so a C consumer
    // links one file. A member table that names only the program would be a
    // link failure the moment the program calls `print`.
    let members = String::from_utf8_lossy(&bytes);
    assert!(
        members.contains("yashy-runtime-") || members.contains("runtime-"),
        "the runtime is archived too: {members}"
    );
}

#[test]
fn a_static_library_needs_no_entry_point() {
    let dir = common::work_dir("library-staticlib-no-main");
    common::write(
        &dir,
        "mathx.ya",
        "pub fn add(int a, int b) -> int {\n    return a + b;\n}\n",
    );
    let output = Command::new(common::yashyc())
        .args(["build", "mathx.ya", "--emit=staticlib"])
        .current_dir(&dir)
        .output()
        .expect("the CLI must run");
    assert!(
        output.status.success(),
        "a library target has no entry point: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let archive = dir.join(if cfg!(windows) {
        "libmathx.lib"
    } else {
        "libmathx.a"
    });
    assert!(archive.is_file(), "{}", archive.display());
}

#[test]
fn an_unknown_emit_kind_is_a_usage_error() {
    let dir = workspace("library-bad-emit");
    let output = Command::new(common::yashyc())
        .args(["build", "main.ya", "--emit=wasm"])
        .current_dir(&dir)
        .output()
        .expect("the CLI must run");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("unknown emit kind"), "{stderr}");
}
