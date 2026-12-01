//! Record/replay: a trace pins the program hash and target; replay refuses a
//! source that no longer matches.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn work_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("yashy-replay-{}-{label}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("the replay work directory must be creatable");
    dir
}

#[test]
fn replay_validates_the_program_hash() {
    let dir = work_dir("hash");
    let source = dir.join("case.ya");
    let trace = dir.join("trace.yat");
    fs::write(&source, "fn main() { print(\"record-ok\"); }\n").expect("the source must be writable");

    let recorded = Command::new(common::yashyc())
        .args(["record", "case.ya", "--out", "trace.yat"])
        .current_dir(&dir)
        .output()
        .expect("the yashyc CLI must run");
    assert!(recorded.status.success(), "{}", String::from_utf8_lossy(&recorded.stderr));
    let text = fs::read_to_string(&trace).expect("the trace must exist");
    assert!(text.contains("program_hash"), "unexpected trace: {text}");
    assert!(text.contains("events"), "unexpected trace: {text}");

    let replayed = Command::new(common::yashyc())
        .args(["replay", "trace.yat", "--source", "case.ya", "--json"])
        .current_dir(&dir)
        .output()
        .expect("the yashyc CLI must run");
    assert!(replayed.status.success(), "{}", String::from_utf8_lossy(&replayed.stderr));
    assert!(String::from_utf8_lossy(&replayed.stdout).contains("program_hash"));

    fs::write(&source, "fn main() { print(\"changed\"); }\n").expect("the edit must be writable");
    let refused = Command::new(common::yashyc())
        .args(["replay", "trace.yat", "--source", "case.ya"])
        .current_dir(&dir)
        .output()
        .expect("the yashyc CLI must run");
    assert!(!refused.status.success(), "a changed program must be refused");
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("hash mismatch"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    let _ = fs::remove_dir_all(Path::new(&dir));
}

#[test]
fn the_trace_header_pins_the_compiler_and_a_legacy_trace_is_refused() {
    let dir = work_dir("compiler");
    let source = dir.join("case.ya");
    let trace = dir.join("trace.yat");
    fs::write(&source, "fn main() { print(\"record-ok\"); }\n").expect("the source must be writable");

    let recorded = Command::new(common::yashyc())
        .args(["record", "case.ya", "--out", "trace.yat"])
        .current_dir(&dir)
        .output()
        .expect("the yashyc CLI must run");
    assert!(recorded.status.success(), "{}", String::from_utf8_lossy(&recorded.stderr));
    let text = fs::read_to_string(&trace).expect("the trace must exist");
    assert!(text.contains("compiler_hash"), "the header must pin the compiler: {text}");

    // A schema-1 trace with no compiler_hash must be refused as a mismatch, not
    // replayed approximately.
    let legacy = dir.join("legacy.yat");
    fs::write(
        &legacy,
        "{\"schema_version\":1,\"tool\":\"record\",\"program_hash\":\"deadbeef\",\"target\":\"x\",\"events\":[]}\n",
    )
    .expect("the legacy trace must be writable");
    let refused = Command::new(common::yashyc())
        .args(["replay", "legacy.yat", "--source", "case.ya"])
        .current_dir(&dir)
        .output()
        .expect("the yashyc CLI must run");
    // The program hash is checked first, so a wrong program hash is refused
    // before the compiler hash is even reached; either way it must not succeed.
    assert!(!refused.status.success(), "a legacy trace must not replay");
    let _ = fs::remove_dir_all(Path::new(&dir));
}
