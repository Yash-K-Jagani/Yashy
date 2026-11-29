//! The edit provenance log: what was written, by which session, from which span.
//!
//! `crates/yashy-driver/tests/edit.rs` pins that an applied patch is recorded
//! and a rolled-back one is not. This file pins the shape of the record and the
//! `yashyc trace --edits` rendering of it, because a log nobody can read is not
//! attribution.

mod common;

use std::path::Path;
use std::process::Command;

use yashy_common::Span;
use yashy_driver::edit::{apply_patch, file_hash, tree_hash, Edit, Patch};

fn ok(_path: &Path, _text: &str) -> Result<(), Vec<String>> {
    Ok(())
}

fn one_edit_patch(dir: &Path, start: usize, end: usize, replacement: &str) -> Patch {
    Patch {
        edits: vec![Edit {
            file: "main.ya".to_string(),
            span: Span::new(start as u32, end as u32),
            expected_hash: file_hash(&dir.join("main.ya")).unwrap(),
            replacement: replacement.to_string(),
            rationale: "rename the printed value".to_string(),
        }],
        expected_tree_hash: tree_hash(dir).unwrap(),
    }
}

fn trace(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new(common::yashyc())
        .arg("trace")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("the yashyc CLI must be runnable")
}

#[test]
fn an_applied_edit_records_the_session_span_and_both_hashes() {
    let dir = common::work_dir("provenance-record");
    common::write(&dir, "main.ya", "fn main() { print(1); }\n");
    let source = std::fs::read_to_string(dir.join("main.ya")).unwrap();
    let at = source.find('1').unwrap();
    // A session id is the difference between "an agent changed this" and "some
    // process changed this"; it is read from the environment at write time.
    std::env::set_var("YASHY_SESSION_ID", "ses_provenance_test");
    apply_patch(&dir, &one_edit_patch(&dir, at, at + 1, "2"), ok).unwrap();
    std::env::remove_var("YASHY_SESSION_ID");

    let log = yashy_driver::edit::read_provenance(&dir).unwrap();
    assert!(log.contains("\"session\":\"ses_provenance_test\""), "{log}");
    assert!(log.contains("\"edit_count\":1"), "{log}");
    assert!(log.contains("\"span\":{\"start\":"), "{log}");
    // The before and after hashes are different because the text changed; equal
    // hashes would mean the span was read after the write.
    let before = log.split("\"before\":\"").nth(1).unwrap().split('"').next().unwrap();
    let after = log.split("\"after\":\"").nth(1).unwrap().split('"').next().unwrap();
    assert_ne!(before, after, "{log}");
    assert!(log.contains("\"recorded_at\":"), "{log}");
}

#[test]
fn trace_edits_renders_the_log_and_an_empty_log_is_empty() {
    let empty = common::work_dir("provenance-empty");
    let output = trace(&empty, &["--edits", "--json"]);
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("\"records\": []"), "{text}");

    let human = trace(&empty, &["--edits"]);
    assert!(human.status.success());
    assert!(String::from_utf8_lossy(&human.stdout).trim().is_empty());

    let dir = common::work_dir("provenance-trace");
    common::write(&dir, "main.ya", "fn main() { print(1); }\n");
    let source = std::fs::read_to_string(dir.join("main.ya")).unwrap();
    let at = source.find('1').unwrap();
    apply_patch(&dir, &one_edit_patch(&dir, at, at + 1, "2"), ok).unwrap();

    let output = trace(&dir, &["--edits", "--json"]);
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("rename the printed value"), "{text}");
    assert!(text.contains("\"file\": \"main.ya\""), "{text}");

    let output = trace(&dir, &["--edits"]);
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("patch: 1 edit(s)"), "{text}");
    assert!(text.contains("main.ya"), "{text}");
    assert!(text.contains("rename the printed value"), "{text}");
}

#[test]
fn trace_edits_refuses_to_combine_with_the_event_trace() {
    let dir = common::work_dir("provenance-both");
    let output = trace(&dir, &["--edits", "--events", "main.ya"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
}

fn annotate(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new(common::yashyc())
        .arg("annotate")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("the yashyc CLI must be runnable")
}

fn write_log(dir: &Path, lines: &[&str]) {
    let path = dir.join(".yashy").join("provenance.jsonl");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, format!("{}\n", lines.join("\n"))).unwrap();
}

#[test]
fn annotate_names_every_session_and_tree_without_making_a_commit() {
    let dir = common::work_dir("provenance-annotate");
    // Two sessions contributed patches. Naming only the newest one would be
    // hidden attribution, so the footer must carry both.
    write_log(
        &dir,
        &[
            "{\"schema_version\":2,\"tool\":\"yashyc\",\"recorded_at\":1,\"session\":\"ses_first\",\"tree_hash\":\"111\",\"edit_count\":1,\"edits\":[],\"files\":[]}",
            "{\"schema_version\":2,\"tool\":\"yashyc\",\"recorded_at\":2,\"session\":\"ses_second\",\"tree_hash\":\"222\",\"edit_count\":1,\"edits\":[],\"files\":[]}",
        ],
    );
    let human = annotate(&dir, &[]);
    assert!(human.status.success(), "{human:?}");
    let text = String::from_utf8_lossy(&human.stdout);
    assert!(text.contains("Provenance-Patches: 2"), "{text}");
    assert!(text.contains("Provenance-Session: ses_first"), "{text}");
    assert!(text.contains("Provenance-Session: ses_second"), "{text}");
    assert!(text.contains("Provenance-Tree: 111"), "{text}");
    assert!(text.contains("Provenance-Tree: 222"), "{text}");
    assert!(
        !dir.join(".git").exists(),
        "rendering an annotation must not create a repository or a commit"
    );

    let again = annotate(&dir, &[]);
    assert_eq!(
        String::from_utf8_lossy(&again.stdout), text,
        "the same log must render the same bytes"
    );

    let output = annotate(&dir, &["--json"]);
    assert!(output.status.success(), "{output:?}");
    let json = String::from_utf8_lossy(&output.stdout);
    assert!(json.contains("\"patch_count\": 2"), "{json}");
    assert!(json.contains("\"ses_first\""), "{json}");
    assert!(json.contains("\"ses_second\""), "{json}");
    assert!(json.contains("\"tree_hashes\""), "{json}");
    assert!(json.contains("\"footer\""), "{json}");
}

#[test]
fn annotate_names_a_human_edit_and_refuses_a_malformed_log() {
    let dir = common::work_dir("provenance-annotate-human");
    write_log(
        &dir,
        &["{\"schema_version\":2,\"session\":null,\"tree_hash\":\"333\",\"edit_count\":1,\"edits\":[],\"files\":[]}"],
    );
    let output = annotate(&dir, &[]);
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("Provenance-Session: none (human edit)"), "{text}");
    assert!(text.contains("Provenance-Tree: 333"), "{text}");

    write_log(&dir, &["not json"]);
    let broken = annotate(&dir, &[]);
    assert_eq!(broken.status.code(), Some(3), "{broken:?}");
    let stderr = String::from_utf8_lossy(&broken.stderr);
    assert!(stderr.contains("line 1"), "{stderr}");
}

#[test]
fn annotate_an_empty_log_is_empty() {
    let dir = common::work_dir("provenance-annotate-empty");
    let human = annotate(&dir, &[]);
    assert!(human.status.success(), "{human:?}");
    assert!(String::from_utf8_lossy(&human.stdout).is_empty());
    let output = annotate(&dir, &["--json"]);
    assert!(output.status.success(), "{output:?}");
    let json = String::from_utf8_lossy(&output.stdout);
    assert!(json.contains("\"patch_count\": 0"), "{json}");
    assert!(json.contains("\"sessions\": []"), "{json}");
}
