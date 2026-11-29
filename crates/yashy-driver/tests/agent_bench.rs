//! `yashyc agent bench`: fixed tasks scored by machine checks.
//!
//! A score without its checks, cost and trace is not a result. These tests
//! build a solution workspace, let the CLI run the compiler verbs against it,
//! and check that a right answer passes while a cheap wrong one does not.

mod common;

use std::path::Path;
use std::process::Command;

fn bench(args: &[&str]) -> std::process::Output {
    Command::new(common::yashyc())
        .arg("agent")
        .arg("bench")
        .args(args)
        .output()
        .expect("the yashyc CLI must be runnable")
}

fn stdout(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn task_dir(name: &str, task: &str) -> std::path::PathBuf {
    let dir = common::work_dir(name);
    let dir_arg = dir.to_string_lossy().into_owned();
    let output = bench(&["--init", &dir_arg, task]);
    assert!(
        output.status.success(),
        "init failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    dir
}

fn write(dir: &Path, source: &str) {
    common::write(dir, "main.ya", source);
}

#[test]
fn the_catalog_names_every_task_and_its_checks() {
    let output = bench(&["--list", "--json"]);
    assert!(output.status.success(), "{output:?}");
    let text = stdout(&output);
    for id in [
        "add-function",
        "fix-failing-test",
        "rename-symbol",
        "thread-result",
        "fix-diagnostic",
        "guard-a-branch",
        "checked-sum",
        "string-length",
        "loop-count",
        "release-a-buffer",
    ] {
        assert!(text.contains(&format!("\"id\": \"{id}\"")), "{text}");
    }
    for check in [
        "Builds",
        "Tests",
        "VerifyClean",
        "NoUnsafeAdded",
        "DiffWithin",
        "Deterministic",
        "NoShell",
    ] {
        assert!(text.contains(check), "the check {check}:\n{text}");
    }
    assert!(text.contains("\"budget_tokens\""), "{text}");
}

#[test]
fn a_correct_solution_passes_every_machine_check_and_has_a_stable_trace() {
    let dir = task_dir("bench-correct", "add-function");
    write(
        &dir,
        "fn add(int a, int b) -> int {\n    return a + b;\n}\n\nfn main() {\n    assert(add(2, 3) == 5);\n}\n",
    );
    let dir_arg = dir.to_string_lossy().into_owned();
    let output = bench(&["--json", "add-function", &dir_arg]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let text = stdout(&output);
    assert!(text.contains("\"success\": true"), "{text}");
    assert!(text.contains("\"task\": \"add-function\""), "{text}");
    assert!(text.contains("\"tokens\""), "{text}");
    assert!(text.contains("\"wall_ms\""), "{text}");
    assert!(text.contains("\"trace_hash\""), "{text}");
    assert!(
        !text.contains("\"passed\": false"),
        "every check must pass:\n{text}"
    );

    let again = bench(&["--json", "add-function", &dir_arg]);
    let hash = |text: &str| {
        text.split("\"trace_hash\": \"")
            .nth(1)
            .unwrap_or("")
            .split('"')
            .next()
            .unwrap_or("")
            .to_string()
    };
    assert_eq!(hash(&text), hash(&stdout(&again)), "same solution, same trace");
}

#[test]
fn a_cheap_wrong_solution_fails_the_assertions() {
    let dir = task_dir("bench-wrong", "add-function");
    write(
        &dir,
        "fn add(int a, int b) -> int {\n    return 0;\n}\n\nfn main() {\n    assert(add(2, 3) == 5);\n}\n",
    );
    let dir_arg = dir.to_string_lossy().into_owned();
    let output = bench(&["--json", "add-function", &dir_arg]);
    assert_ne!(output.status.code(), Some(0), "a wrong answer cannot pass");
    let text = stdout(&output);
    assert!(text.contains("\"success\": false"), "{text}");
    assert!(text.contains("\"name\": \"Tests\""), "{text}");
    assert!(text.contains("\"passed\": false"), "{text}");
    assert!(text.contains("exit"), "the check must name the failure:\n{text}");
}

#[test]
fn every_task_passes_and_a_recorded_baseline_catches_a_regression() {
    let output = bench(&["--all", "--json"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let text = stdout(&output);
    assert!(text.contains("\"passed\": 10"), "{text}");
    assert!(text.contains("\"failed\": 0"), "{text}");
    assert!(text.contains("\"tokens_total\""), "{text}");
    for id in ["add-function", "rename-symbol", "release-a-buffer"] {
        assert!(text.contains(&format!("\"task\": \"{id}\"")), "{text}");
    }

    let dir = common::work_dir("bench-baseline");
    let file = dir.join("baseline.json");
    let file_arg = file.to_string_lossy().into_owned();
    let recorded = bench(&["--all", "--record", &file_arg]);
    assert_eq!(recorded.status.code(), Some(0), "{recorded:?}");
    let baseline = std::fs::read_to_string(&file).expect("the baseline is written");
    assert!(baseline.contains("\"trace_hash\""), "{baseline}");

    let checked = bench(&["--all", "--check", &file_arg]);
    assert_eq!(checked.status.code(), Some(0), "{checked:?}");

    let marker = "\"tokens_total\": ";
    let at = baseline.find(marker).expect("a token total") + marker.len();
    let end = baseline[at..].find(',').expect("a comma") + at;
    let tightened = format!("{}{}1{}", &baseline[..at], "", &baseline[end..]);
    std::fs::write(&file, tightened).unwrap();
    let failed = bench(&["--all", "--check", &file_arg]);
    assert_ne!(failed.status.code(), Some(0), "a token regression must fail");
    assert!(
        String::from_utf8_lossy(&failed.stderr).contains("token regression"),
        "{failed:?}"
    );
}

#[test]
fn an_unknown_task_and_a_missing_solution_are_usage_errors() {
    let output = bench(&["--json", "not-a-task", "."]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let output = bench(&["add-function"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
}
