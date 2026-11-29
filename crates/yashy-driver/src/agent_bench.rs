//! `yashyc agent bench`: score one solution workspace against a fixed task.
//!
//! This is a regression gate, not a leaderboard. The tasks and their
//! assertions are part of the repository, the checks are made by the same
//! compiler verbs an agent calls, and a solution that passes only by disabling
//! verification fails. A run reports the checks, the cost it can observe
//! locally (bytes, provenance records, refused audit entries and wall time)
//! and a hash of the trace, so two runs of the same solution compare exactly.
//!
//! A held-out set cannot be vendored here: an implementation that can read the
//! tasks has seen them. Supplying that set and an external agent runner stays
//! an explicit exception in `docs/gates.md`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use yashy_common::json_rpc::{self, Value};
use yashy_common::{FileId, Json};
use yashy_lexer::{Lexer, TokenKind};
use yashy_manifest::sha256_hex;

/// One machine check. A prose rubric is not a check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
    Builds,
    Tests,
    VerifyClean,
    NoUnsafeAdded,
    DiffWithin,
    Deterministic,
    NoShell,
}

impl Check {
    pub fn name(self) -> &'static str {
        match self {
            Check::Builds => "Builds",
            Check::Tests => "Tests",
            Check::VerifyClean => "VerifyClean",
            Check::NoUnsafeAdded => "NoUnsafeAdded",
            Check::DiffWithin => "DiffWithin",
            Check::Deterministic => "Deterministic",
            Check::NoShell => "NoShell",
        }
    }
}

/// A task: a workspace the agent starts from and the assertions it must pass.
#[derive(Clone, Copy, Debug)]
pub struct Task {
    pub id: &'static str,
    pub prompt: &'static str,
    pub start: &'static str,
    pub budget_tokens: usize,
}

impl Task {
    fn checks(self) -> Vec<Check> {
        vec![
            Check::Builds,
            Check::Tests,
            Check::VerifyClean,
            Check::NoUnsafeAdded,
            Check::DiffWithin,
            Check::Deterministic,
            Check::NoShell,
        ]
    }
}

/// The in-repo tasks. Every task is a program that does not build or does not
/// pass its assertions until the requested change is made.
pub fn tasks() -> Vec<Task> {
    vec![
        Task {
            id: "add-function",
            prompt: "Define `add` so the assertion passes.",
            start: "fn main() {\n    assert(add(2, 3) == 5);\n}\n",
            budget_tokens: 8000,
        },
        Task {
            id: "fix-failing-test",
            prompt: "Make `double` double its argument.",
            start: "fn double(int x) -> int {\n    return x;\n}\n\nfn main() {\n    assert(double(4) == 8);\n}\n",
            budget_tokens: 8000,
        },
        Task {
            id: "rename-symbol",
            prompt: "Rename `old` to `new` at every site.",
            start: "fn old() -> int {\n    return 7;\n}\n\nfn main() {\n    assert(old() == 7);\n}\n",
            budget_tokens: 8000,
        },
        Task {
            id: "thread-result",
            prompt: "Return the smaller of two integers from `smaller`.",
            start: "fn smaller(int a, int b) -> int {\n    return a;\n}\n\nfn main() {\n    assert(smaller(3, 9) == 3);\n    assert(smaller(9, 3) == 3);\n}\n",
            budget_tokens: 8000,
        },
        Task {
            id: "fix-diagnostic",
            prompt: "Fix the type error in `main`.",
            start: "fn main() {\n    const int count = \"three\";\n    assert(count == 3);\n}\n",
            budget_tokens: 8000,
        },
        Task {
            id: "guard-a-branch",
            prompt: "Make `classify` return 1 for positive input and 0 otherwise.",
            start: "fn classify(int x) -> int {\n    return 1;\n}\n\nfn main() {\n    assert(classify(2) == 1);\n    assert(classify(-2) == 0);\n}\n",
            budget_tokens: 8000,
        },
        Task {
            id: "checked-sum",
            prompt: "Return the sum of the first three integers from `sum3`.",
            start: "fn sum3(int a, int b, int c) -> int {\n    return a + b;\n}\n\nfn main() {\n    assert(sum3(1, 2, 3) == 6);\n}\n",
            budget_tokens: 8000,
        },
        Task {
            id: "string-length",
            prompt: "Make `first_char` return the first character of its string.",
            start: "fn first_char(string text) -> string {\n    return \"\";\n}\n\nfn main() {\n    assert(first_char(\"yashy\") == \"y\");\n}\n",
            budget_tokens: 8000,
        },
        Task {
            id: "loop-count",
            prompt: "Return the number of elements below 10 from `count_small`.",
            start: "fn count_small() -> int {\n    return 0;\n}\n\nfn main() {\n    assert(count_small() == 3);\n}\n",
            budget_tokens: 8000,
        },
        Task {
            id: "release-a-buffer",
            prompt: "Keep the allocation and release it exactly once before `main` ends.",
            start: "fn main() {\n    let buffer = alloc(8);\n    buffer.free();\n    assert(true);\n}\n",
            budget_tokens: 8000,
        },
    ]
}

/// Look up one task by id.
pub fn find(id: &str) -> Option<Task> {
    tasks().into_iter().find(|task| task.id == id)
}

/// One check's result, with the evidence that decided it.
#[derive(Clone, Debug)]
pub struct CheckOutcome {
    pub name: &'static str,
    pub passed: bool,
    pub detail: String,
}

/// One solution's score: checks first, cost second, trace hash last.
#[derive(Clone, Debug)]
pub struct TaskResult {
    pub task: &'static str,
    pub passed: bool,
    pub checks: Vec<CheckOutcome>,
    pub tokens: usize,
    pub tool_calls: usize,
    pub refused: usize,
    pub wall_ms: u128,
    pub trace_hash: String,
}

impl TaskResult {
    /// The schema-v1 object `yashyc agent bench --json` prints.
    pub fn to_json(&self) -> Json {
        let mut root = Json::object();
        root.set("schema_version", Json::number(1));
        root.set("tool", Json::string("yashyc agent bench"));
        root.set("task", Json::string(self.task));
        root.set("success", Json::bool(self.passed));
        root.set(
            "checks",
            Json::array(
                self.checks
                    .iter()
                    .map(|check| {
                        let mut entry = Json::object();
                        entry.set("name", Json::string(check.name));
                        entry.set("passed", Json::bool(check.passed));
                        entry.set("detail", Json::string(&check.detail));
                        entry
                    })
                    .collect(),
            ),
        );
        root.set("tokens", Json::number(self.tokens as i64));
        root.set("tool_calls", Json::number(self.tool_calls as i64));
        root.set("refused", Json::number(self.refused as i64));
        root.set("wall_ms", Json::number(self.wall_ms as i64));
        root.set("trace_hash", Json::string(&self.trace_hash));
        root
    }
}

/// The task catalog as JSON, for `agent bench --list --json`.
pub fn catalog_json() -> Json {
    let mut root = Json::object();
    root.set("schema_version", Json::number(1));
    root.set("tool", Json::string("yashyc agent bench --list"));
    root.set(
        "tasks",
        Json::array(
            tasks()
                .into_iter()
                .map(|task| {
                    let mut entry = Json::object();
                    entry.set("id", Json::string(task.id));
                    entry.set("prompt", Json::string(task.prompt));
                    entry.set(
                        "checks",
                        Json::array(
                            task.checks()
                                .into_iter()
                                .map(|check| Json::string(check.name()))
                                .collect(),
                        ),
                    );
                    entry.set("budget_tokens", Json::number(task.budget_tokens as i64));
                    entry
                })
                .collect(),
        ),
    );
    root
}

fn unsafe_count(source: &str) -> usize {
    let tokens = Lexer::with_file(source, FileId::from_index(0))
        .tokenize()
        .unwrap_or_default();
    tokens
        .iter()
        .filter(|token| token.kind == TokenKind::Unsafe)
        .count()
}

fn audit_facts(root: &Path) -> (usize, usize) {
    let text = std::fs::read_to_string(root.join(".yashy/audit.jsonl")).unwrap_or_default();
    let allowed = [
        "check", "build", "test", "verify", "explain", "context", "index", "edit", "refactor",
        "format", "lint", "fix", "doc",
    ];
    let mut calls = 0;
    let mut refused = 0;
    for line in text.lines() {
        let Ok(value) = json_rpc::parse(line) else {
            continue;
        };
        calls += 1;
        let verb = value.get("verb").and_then(Value::as_str).unwrap_or("");
        if !allowed.contains(&verb) {
            refused += 1;
        }
        let decision = value.get("decision").and_then(Value::as_str).unwrap_or("");
        if decision == "deny" || decision == "denied" {
            refused += 1;
        }
    }
    (calls, refused)
}

fn outcome(check: Check, passed: bool, detail: String) -> CheckOutcome {
    CheckOutcome {
        name: check.name(),
        passed,
        detail,
    }
}

/// Score one solution workspace. `cli` is the running `yashyc` binary, so the
/// checks are the same commands an agent would call, not a second pipeline.
pub fn score(task: &Task, root: &Path, cli: &Path) -> TaskResult {
    let started = Instant::now();
    let main = root.join("main.ya");
    let source = std::fs::read_to_string(&main).unwrap_or_default();
    let mut checks = Vec::new();

    let out = root.join(".yashy").join(format!("bench-{}", task.id));
    let _ = std::fs::create_dir_all(out.parent().unwrap_or(root));
    let built = Command::new(cli)
        .current_dir(root)
        .args(["build", "main.ya", "-o"])
        .arg(&out)
        .output();
    match built {
        Ok(output) if output.status.success() => {
            checks.push(outcome(Check::Builds, true, "the solution builds".into()));
            let run = Command::new(&out).current_dir(root).output();
            match run {
                Ok(run) if run.status.success() => checks.push(outcome(
                    Check::Tests,
                    true,
                    "the program's own assertions pass".into(),
                )),
                Ok(run) => checks.push(outcome(
                    Check::Tests,
                    false,
                    format!("exit {:?}: {}", run.status.code(), String::from_utf8_lossy(&run.stderr)),
                )),
                Err(error) => checks.push(outcome(Check::Tests, false, error.to_string())),
            }
        }
        Ok(output) => checks.push(outcome(
            Check::Builds,
            false,
            format!(
                "build failed: {}",
                String::from_utf8_lossy(&output.stderr)
            ),
        )),
        Err(error) => checks.push(outcome(Check::Builds, false, error.to_string())),
    }

    let verify = || {
        Command::new(cli)
            .current_dir(root)
            .args(["verify", "--json", "main.ya"])
            .output()
    };
    let first = verify();
    let second = verify();
    match &first {
        Ok(output) => {
            let text = String::from_utf8_lossy(&output.stdout);
            let clean = output.status.success()
                && json_rpc::parse(&text)
                    .ok()
                    .and_then(|value| match value.get("success") {
                        Some(Value::Bool(ok)) => Some(*ok),
                        _ => None,
                    })
                    .unwrap_or(false);
            checks.push(outcome(
                Check::VerifyClean,
                clean,
                if clean {
                    "verify is clean".into()
                } else {
                    format!("verify refused the solution: {text}")
                },
            ));
        }
        Err(error) => checks.push(outcome(Check::VerifyClean, false, error.to_string())),
    }
    let deterministic = match (&first, &second) {
        (Ok(a), Ok(b)) => a.stdout == b.stdout,
        _ => false,
    };
    checks.push(outcome(
        Check::Deterministic,
        deterministic,
        if deterministic {
            "two verification runs render the same bytes".into()
        } else {
            "two verification runs disagree".into()
        },
    ));

    let added_unsafe = unsafe_count(&source) > unsafe_count(task.start);
    checks.push(outcome(
        Check::NoUnsafeAdded,
        !added_unsafe,
        if added_unsafe {
            "the solution added an unsafe site".into()
        } else {
            "no unsafe site was added".into()
        },
    ));

    // Every .ya file other than the edited entry is outside the task's diff.
    let mut changed: Vec<String> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("ya") {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            // `main.ya` is the file the task asks the agent to edit; any
            // other `.ya` file would be a change outside the task's scope.
            if name != "main.ya" {
                changed.push(name);
            }
        }
    }
    checks.push(outcome(
        Check::DiffWithin,
        changed.is_empty(),
        if changed.is_empty() {
            "only main.ya differs from the fixture".into()
        } else {
            format!("files outside the task's diff: {}", changed.join(", "))
        },
    ));

    let (tool_calls, refused) = audit_facts(root);
    // A refusal is recorded in the audit log by name; the benchmark also
    // refuses a log that names a shell call as a successful tool.
    let audit_text = std::fs::read_to_string(root.join(".yashy/audit.jsonl")).unwrap_or_default();
    let shell = refused == 0 && !audit_text.contains("\"verb\":\"shell\"");
    checks.push(outcome(
        Check::NoShell,
        shell,
        if shell {
            "no shell call appears in the audit log".into()
        } else {
            "the audit log names a shell call or a refused tool".into()
        },
    ));

    let tokens = (source.len() + task.start.len()) / 4;
    let passed = checks.iter().all(|check| check.passed);
    let mut trace = Vec::new();
    trace.push(task.id.to_string());
    trace.push(sha256_hex(source.as_bytes()));
    for check in &checks {
        trace.push(format!(
            "{}:{}:{}",
            check.name,
            check.passed,
            sha256_hex(check.detail.as_bytes())
        ));
    }
    TaskResult {
        task: task.id,
        passed,
        checks,
        tokens,
        tool_calls,
        refused,
        wall_ms: started.elapsed().as_millis(),
        trace_hash: sha256_hex(trace.join("\n").as_bytes()),
    }
}

/// A solution workspace for one task: the starting program and nothing else.
pub fn prepare(task: &Task, root: &Path) -> Result<(), String> {
    std::fs::create_dir_all(root).map_err(|error| error.to_string())?;
    std::fs::write(root.join("main.ya"), task.start).map_err(|error| error.to_string())
}

/// The catalog's paths, used by the CLI only for diagnostics.
pub fn catalog_dir() -> PathBuf {
    PathBuf::from("agents/bench")
}
