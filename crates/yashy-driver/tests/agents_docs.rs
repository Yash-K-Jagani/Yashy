//! `yashyc agent docs`: the workspace's `AGENTS.md` and `llms.txt`.
//!
//! Both files are generated from the workspace index, so the test drives a real
//! workspace through the CLI and reads back what the compiler resolved. Two
//! runs must be byte-identical (nothing carries a timestamp or a host path),
//! and `--check` must fail the moment the checked-in copy drifts from the code.

mod common;

use std::path::PathBuf;
use std::process::Command;

fn docs(dir: &PathBuf, extra: &[&str]) -> std::process::Output {
    let mut command = Command::new(common::yashyc());
    command.arg("agent").arg("docs").arg(dir);
    for argument in extra {
        command.arg(argument);
    }
    command.output().expect("the yashyc CLI must be runnable")
}

fn workspace(name: &str) -> PathBuf {
    let dir = common::work_dir(name);
    common::write(
        &dir,
        "main.ya",
        "pub fn add(int a, int b) -> int {\n    return a + b;\n}\n\nfn main() {\n    let total = add(1, 2);\n    print(total.to_string());\n}\n",
    );
    dir
}

#[test]
fn agent_docs_maps_the_workspace_and_is_byte_stable() {
    let dir = workspace("agent-docs-stable");
    let first = docs(&dir, &[]);
    assert!(
        first.status.success(),
        "agent docs failed:\n{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let agents = std::fs::read_to_string(dir.join("AGENTS.md"))
        .expect("AGENTS.md must be written");
    let llms = std::fs::read_to_string(dir.join("llms.txt")).expect("llms.txt must be written");

    // The map is the compiler's: the module and its public item are named.
    assert!(agents.contains("main.ya"), "the module map:\n{agents}");
    assert!(agents.contains("`add`"), "the public item:\n{agents}");
    assert!(
        agents.contains("fn add(int a, int b) -> int"),
        "the signature comes from the index:\n{agents}"
    );
    assert!(
        agents.contains("yashyc check <file.ya> --json"),
        "the commands an agent runs:\n{agents}"
    );
    assert!(
        llms.contains("- [main.ya](main.ya): `add`"),
        "the index line:\n{llms}"
    );
    // Nothing names the host directory, so a second checkout renders the same.
    assert!(
        !agents.contains(&dir.to_string_lossy().into_owned()),
        "the file must not embed the workspace path:\n{agents}"
    );
    assert!(
        !llms.contains(&dir.to_string_lossy().into_owned()),
        "the file must not embed the workspace path:\n{llms}"
    );

    let second = docs(&dir, &[]);
    assert!(second.status.success(), "{:?}", second.status);
    assert_eq!(
        std::fs::read_to_string(dir.join("AGENTS.md")).unwrap(),
        agents,
        "two runs must render the same bytes"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("llms.txt")).unwrap(),
        llms,
        "two runs must render the same bytes"
    );
}

#[test]
fn agent_docs_check_fails_when_the_checked_in_copy_is_stale() {
    let dir = workspace("agent-docs-check");
    let generated = docs(&dir, &[]);
    assert!(generated.status.success(), "{:?}", generated.status);

    let current = docs(&dir, &["--check"]);
    assert!(
        current.status.success(),
        "a fresh copy is current:\n{}",
        String::from_utf8_lossy(&current.stderr)
    );

    // A new public item makes the checked-in map stale.
    common::write(
        &dir,
        "extra.ya",
        "pub fn double(int value) -> int {\n    return value * 2;\n}\n",
    );
    let stale = docs(&dir, &["--check"]);
    assert_eq!(stale.status.code(), Some(1), "a stale copy must fail");
    let stderr = String::from_utf8_lossy(&stale.stderr);
    assert!(
        stderr.contains("stale") && stderr.contains("AGENTS.md"),
        "the failure must name the stale file:\n{stderr}"
    );
    assert!(
        stderr.contains("yashyc agent docs"),
        "the failure must name the fix:\n{stderr}"
    );

    // Regenerating closes it.
    let regenerated = docs(&dir, &[]);
    assert!(regenerated.status.success(), "{:?}", regenerated.status);
    let fresh = docs(&dir, &["--check"]);
    assert!(fresh.status.success(), "{:?}", fresh.status);
    let agents = std::fs::read_to_string(dir.join("AGENTS.md")).unwrap();
    assert!(
        agents.contains("`double`"),
        "the regenerated map names the new item:\n{agents}"
    );
}

#[test]
fn agent_docs_json_reports_each_file() {
    let dir = workspace("agent-docs-json");
    let output = docs(&dir, &["--json"]);
    assert!(
        output.status.success(),
        "agent docs --json failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.starts_with('{'), "stdout:\n{stdout}");
    assert!(
        stdout.contains("\"tool\": \"agent docs\""),
        "stdout:\n{stdout}"
    );
    assert!(
        stdout.contains("\"path\": \"AGENTS.md\""),
        "stdout:\n{stdout}"
    );
    assert!(stdout.contains("\"path\": \"llms.txt\""), "stdout:\n{stdout}");
    assert!(
        stdout.contains("\"written\": true"),
        "the first run writes both files:\n{stdout}"
    );
}
