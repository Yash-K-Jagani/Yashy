//! Sandbox limits are enforced, not requested.
//!
//! `sandbox_escape.rs` proves a capability outside the allowlist is denied.
//! This file proves the resource limits: the time limit kills a program that
//! never ends, and the output limit keeps the first N bytes and marks the cut
//! instead of letting a chatty program fill the caller's terminal or pipe.
//! `run --json` is the same facts as one envelope, including which limit fired.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("sandbox_corpus")
        .join(format!("{name}.ya"))
}

fn run(args: &[&str]) -> std::process::Output {
    Command::new(common::yashyc())
        .arg("run")
        .arg("--sandbox")
        .args(args)
        .output()
        .expect("the yashyc CLI must be runnable")
}

fn allow_read() -> String {
    common::work_dir("sandbox-limits").to_string_lossy().into_owned()
}

#[test]
fn the_output_cap_keeps_the_prefix_and_marks_the_cut() {
    let source = corpus("chatty");
    let root = allow_read();
    let output = run(&[
        "--allow-read",
        &root,
        "--output-cap",
        "64",
        source.to_str().unwrap(),
    ]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stdout.contains("[sandbox] output truncated at 64 bytes"),
        "the cap must be marked in the output:\n{stdout}\n{stderr}"
    );
    let kept = stdout.split("\n[sandbox]").next().unwrap_or("");
    assert!(
        kept.len() <= 64,
        "the cap must keep at most 64 bytes, kept {}:\n{stdout}",
        kept.len()
    );
    assert!(
        stderr.contains("E1901") && stderr.contains("output (64 bytes)"),
        "the breach must be E1901 naming the output limit:\n{stderr}"
    );
    assert_ne!(
        output.status.code(),
        Some(0),
        "a killed program must not report success"
    );
}

#[test]
fn a_program_inside_the_cap_is_not_marked() {
    let dir = common::work_dir("sandbox-limits-fit");
    common::write(&dir, "fit.ya", "fn main() {\n    print(\"hello\");\n}\n");
    let root = allow_read();
    let output = run(&[
        "--allow-read",
        &root,
        "--output-cap",
        "1024",
        dir.join("fit.ya").to_str().unwrap(),
    ]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("[sandbox] output truncated"),
        "a program inside the cap must not be marked:\n{stdout}"
    );
    assert!(stdout.contains("hello"), "{stdout}");
}

#[test]
fn the_time_limit_kills_a_program_that_never_ends() {
    let source = corpus("infinite_loop");
    let root = allow_read();
    let output = run(&[
        "--allow-read",
        &root,
        "--time",
        "50",
        source.to_str().unwrap(),
    ]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("E1901") && stderr.contains("time (50 ms)"),
        "the time limit must be E1901 naming the limit:\n{stderr}"
    );
    assert_ne!(output.status.code(), Some(0), "{output:?}");
}

#[test]
fn run_json_names_the_output_limit_that_fired() {
    let source = corpus("chatty");
    let root = allow_read();
    let output = run(&[
        "--allow-read",
        &root,
        "--output-cap",
        "64",
        "--json",
        source.to_str().unwrap(),
    ]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stdout.starts_with('{'),
        "JSON mode must print one envelope:\n{stdout}\n{stderr}"
    );
    assert!(
        stdout.contains("\"tool\": \"run\""),
        "the envelope must name the verb:\n{stdout}"
    );
    assert!(
        stdout.contains("\"limit_breached\": \"output\""),
        "the envelope must name the limit that fired:\n{stdout}"
    );
    assert!(
        stdout.contains("\"output_truncated\": true"),
        "the envelope must say the output was cut:\n{stdout}"
    );
    assert!(
        stdout.contains("\"output_bytes\": 64"),
        "the envelope must carry the cap:\n{stdout}"
    );
    assert!(
        stderr.is_empty(),
        "JSON mode must not mix human diagnostics into stderr:\n{stderr}"
    );
    assert_ne!(
        output.status.code(),
        Some(0),
        "a killed program must not report success"
    );
}

#[test]
fn run_json_says_no_limit_fired_for_a_run_inside_every_limit() {
    let dir = common::work_dir("sandbox-limits-json-fit");
    common::write(&dir, "fit.ya", "fn main() {\n    print(\"hello\");\n}\n");
    let root = allow_read();
    let output = run(&[
        "--allow-read",
        &root,
        "--output-cap",
        "1024",
        "--json",
        dir.join("fit.ya").to_str().unwrap(),
    ]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("\"success\": true"),
        "an in-limit run must report success:\n{stdout}"
    );
    assert!(
        stdout.contains("\"limit_breached\": null"),
        "no limit fired:\n{stdout}"
    );
    assert!(
        stdout.contains("\"output_truncated\": false"),
        "the output is complete:\n{stdout}"
    );
    assert!(
        stdout.contains("\"stdout\": \"hello\\n\""),
        "the envelope must carry the captured output:\n{stdout}"
    );
}

#[test]
fn run_json_requires_the_sandbox() {
    let dir = common::work_dir("sandbox-limits-json-nosandbox");
    common::write(&dir, "plain.ya", "fn main() {\n    print(\"hello\");\n}\n");
    let output = Command::new(common::yashyc())
        .arg("run")
        .arg("--json")
        .arg(dir.join("plain.ya"))
        .output()
        .expect("the yashyc CLI must be runnable");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "stderr:\n{stderr}");
    assert!(
        stderr.contains("--sandbox"),
        "the refusal must name the missing flag:\n{stderr}"
    );
}

