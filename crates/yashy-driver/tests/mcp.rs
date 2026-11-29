//! `yashyc mcp`: seven compiler verbs over JSON-RPC, sandboxed to the root.

mod common;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

fn yashyc() -> &'static str {
    common::yashyc()
}

fn workspace_dir() -> PathBuf {
    // One directory per caller: tests in this process run in parallel, and
    // sharing a directory races `remove_dir_all` against the other test's
    // writes.
    use std::sync::atomic::{AtomicUsize, Ordering};
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    let dir = common::work_dir(&format!(
        "mcp-workspace-{}",
        CALLS.fetch_add(1, Ordering::SeqCst)
    ));
    common::write(&dir, "main.ya", "fn main() {\n    print(\"hi\");\n}\n");
    common::write(
        &dir,
        "bad.ya",
        "fn main() {\n    let int x = \"three\";\n}\n",
    );
    allow_every_verb(&dir);
    dir
}

/// A policy that names every verb, for tests that exercise a tool rather than
/// the strict default that `agent_policy.rs` pins on its own.
fn allow_every_verb(dir: &Path) {
    common::write(
        dir,
        ".yashy/policy.toml",
        "allow_verbs = [\"check\", \"build\", \"test\", \"verify\", \"explain\", \
         \"context\", \"index\", \"edit\", \"refactor\", \"format\", \"lint\", \"fix\", \"doc\"]\n",
    );
}

struct Mcp {
    child: Child,
    stdin: std::process::ChildStdin,
    stdout: std::io::BufReader<std::process::ChildStdout>,
}

impl Mcp {
    fn start(root: &Path) -> Mcp {
        let mut child = Command::new(yashyc())
            .arg("mcp")
            .arg("--root")
            .arg(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("the yashyc CLI must be runnable");
        let stdin = child.stdin.take().expect("stdin is piped");
        let stdout = std::io::BufReader::new(child.stdout.take().expect("stdout is piped"));
        Mcp {
            child,
            stdin,
            stdout,
        }
    }

    fn call(&mut self, request: &str) -> String {
        use std::io::BufRead;
        writeln!(self.stdin, "{request}").expect("write the request");
        self.stdin.flush().expect("flush the request");
        let mut line = String::new();
        self.stdout.read_line(&mut line).expect("read the response");
        line
    }
    fn notify(&mut self, message: &str) {
        writeln!(self.stdin, "{message}").expect("write the notification");
        self.stdin.flush().expect("flush the notification");
    }

    /// Call with progress notifications: return the response to `id` and the
    /// notifications that preceded it.
    fn call_with_notifications(&mut self, request: &str, id: &str) -> (String, Vec<String>) {
        use std::io::BufRead;
        writeln!(self.stdin, "{request}").expect("write the request");
        self.stdin.flush().expect("flush the request");
        let mut notes = Vec::new();
        loop {
            let mut line = String::new();
            self.stdout.read_line(&mut line).expect("read a line");
            if line.contains(&format!("\"id\":{id}")) {
                return (line, notes);
            }
            notes.push(line);
        }
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        // Wait before releasing the executable: on Windows the image stays
        // locked until the process is gone, and an unwaited kill leaves the
        // next link step failing with "cannot open file".
        let _ = self.child.wait();
    }
}

fn request(id: i64, method: &str, params: &str) -> String {
    format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{params}}}"#)
}

#[test]
fn initialize_advertises_the_compiler_and_edit_tools() {
    let dir = workspace_dir();
    let mut mcp = Mcp::start(&dir);
    let response = mcp.call(&request(1, "initialize", "{}"));
    for tool in [
        "check", "build", "test", "verify", "explain", "context", "index", "edit", "refactor",
        "format", "lint", "fix", "doc",
    ] {
        assert!(
            response.contains(&format!(r#""name":"{tool}""#)),
            "tool {tool} is advertised:\n{response}"
        );
    }
    assert!(!response.contains("shell"), "no shell verb:\n{response}");
}

#[test]
fn check_on_a_bad_file_returns_diagnostics_with_codes() {
    let dir = workspace_dir();
    let mut mcp = Mcp::start(&dir);
    let response = mcp.call(&request(
        2,
        "tools/call",
        r#"{"name":"check","arguments":{"path":"bad.ya"}}"#,
    ));
    assert!(
        response.contains("-32000"),
        "a tool error, not a protocol error:\n{response}"
    );
    assert!(
        response.contains("E0100"),
        "the diagnostic code is in the data:\n{response}"
    );
}

#[test]
fn a_path_traversal_is_refused_and_no_file_is_read() {
    let dir = workspace_dir();
    let mut mcp = Mcp::start(&dir);
    let response = mcp.call(&request(
        3,
        "tools/call",
        r#"{"name":"check","arguments":{"path":"../../etc/passwd"}}"#,
    ));
    assert!(
        response.contains("-32001"),
        "traversal is refused with -32001:\n{response}"
    );
    assert!(
        !response.contains("root:"),
        "no file contents leaked:\n{response}"
    );
}

#[test]
fn a_malformed_request_is_an_error_and_the_server_stays_alive() {
    let dir = workspace_dir();
    let mut mcp = Mcp::start(&dir);
    let bad = mcp.call("{not json");
    assert!(bad.contains("-32700"), "a parse error:\n{bad}");
    let good = mcp.call(&request(4, "initialize", "{}"));
    assert!(
        good.contains("\"protocolVersion\""),
        "the server answers after the malformed request:\n{good}"
    );
}

#[test]
fn an_unknown_method_is_minus_32601() {
    let dir = workspace_dir();
    let mut mcp = Mcp::start(&dir);
    let response = mcp.call(&request(5, "nope", "{}"));
    assert!(response.contains("-32601"), "method not found:\n{response}");
}

#[test]
fn refactor_renames_a_function_and_every_call_site() {
    let dir = common::work_dir("mcp-refactor-rename");
    common::write(
        &dir,
        "main.ya",
        "fn double(int x) -> int { return x * 2; }\nfn main() { print(double(3)); }\n",
    );
    allow_every_verb(&dir);
    let mut mcp = Mcp::start(&dir);
    let response = mcp.call(&request(
        7,
        "tools/call",
        r#"{"name":"refactor","arguments":{"path":"main.ya","from":"double","to":"twice"}}"#,
    ));
    assert!(response.contains("\"applied\""), "{response}");
    let source = std::fs::read_to_string(dir.join("main.ya")).unwrap();
    assert!(source.contains("fn twice"), "{source}");
    assert!(source.contains("twice(3)"), "{source}");
    assert!(!source.contains("double"), "{source}");
}

#[test]
fn refactor_qualifies_an_import_from_the_index() {
    let dir = common::work_dir("mcp-refactor-qualify-import");
    common::write(
        &dir,
        "lib.ya",
        "pub fn helper() -> int { return 1; }\n",
    );
    common::write(&dir, "main.ya", "fn main() { print(helper()); }\n");
    allow_every_verb(&dir);
    let mut mcp = Mcp::start(&dir);
    let response = mcp.call(&request(
        56,
        "tools/call",
        r#"{"name":"refactor","arguments":{"path":"main.ya","operation":"qualify-import","symbol":"helper"}}"#,
    ));
    assert!(response.contains("\"applied\""), "{response}");
    let source = std::fs::read_to_string(dir.join("main.ya")).unwrap();
    assert!(
        source.starts_with("import lib;\n"),
        "the module came from the index:\n{source}"
    );

    let again = mcp.call(&request(
        57,
        "tools/call",
        r#"{"name":"refactor","arguments":{"path":"main.ya","operation":"qualify-import","symbol":"helper"}}"#,
    ));
    assert!(again.contains("already imports"), "{again}");
}

#[test]
fn refactor_adds_the_missing_switch_arm_from_the_checker() {
    let dir = common::work_dir("mcp-refactor-add-arm");
    common::write(
        &dir,
        "main.ya",
        "enum Color { Red, Green }\nfn code(Color c) -> int {\n    return switch c {\n        case Red { 1 }\n    };\n}\nfn main() {}\n",
    );
    allow_every_verb(&dir);
    let mut mcp = Mcp::start(&dir);
    let response = mcp.call(&request(
        58,
        "tools/call",
        r#"{"name":"refactor","arguments":{"path":"main.ya","operation":"add-missing-arm","body":"0"}}"#,
    ));
    assert!(response.contains("\"applied\""), "{response}");
    let source = std::fs::read_to_string(dir.join("main.ya")).unwrap();
    assert!(source.contains("case Green { 0 }"), "{source}");

    let again = mcp.call(&request(
        59,
        "tools/call",
        r#"{"name":"refactor","arguments":{"path":"main.ya","operation":"add-missing-arm","body":"0"}}"#,
    ));
    assert!(again.contains("no non-exhaustive switch"), "{again}");
}

#[test]
fn refactor_inlines_a_single_expression_function() {
    let dir = common::work_dir("mcp-refactor-inline");
    common::write(
        &dir,
        "main.ya",
        "fn double(int x) -> int {\n    return x * 2;\n}\nfn main() {\n    assert(double(4) == 8);\n}\n",
    );
    allow_every_verb(&dir);
    let mut mcp = Mcp::start(&dir);
    let response = mcp.call(&request(
        60,
        "tools/call",
        r#"{"name":"refactor","arguments":{"path":"main.ya","operation":"inline-function","from":"double"}}"#,
    ));
    assert!(response.contains("\"applied\""), "{response}");
    let source = std::fs::read_to_string(dir.join("main.ya")).unwrap();
    assert!(source.contains("(4 * 2)"), "{source}");
    assert!(!source.contains("double(4)"), "{source}");

    let again = mcp.call(&request(
        61,
        "tools/call",
        r#"{"name":"refactor","arguments":{"path":"main.ya","operation":"inline-function","from":"double"}}"#,
    ));
    assert!(again.contains("no call to `double`"), "{again}");
}

#[test]
fn refactor_changes_a_signature_and_passes_defaults_at_call_sites() {
    let dir = common::work_dir("mcp-refactor-signature");
    common::write(
        &dir,
        "main.ya",
        "fn add(int a, int b) -> int {\n    return a + b;\n}\nfn main() {\n    assert(add(1, 2) == 3);\n}\n",
    );
    allow_every_verb(&dir);
    let mut mcp = Mcp::start(&dir);
    let response = mcp.call(&request(
        62,
        "tools/call",
        r#"{"name":"refactor","arguments":{"path":"main.ya","operation":"change-signature","from":"add","parameter":"int c = 0"}}"#,
    ));
    assert!(response.contains("\"applied\""), "{response}");
    let source = std::fs::read_to_string(dir.join("main.ya")).unwrap();
    assert!(source.contains("int b, int c = 0"), "{source}");
    assert!(source.contains("add(1, 2, 0)"), "{source}");

    let missing_default = mcp.call(&request(
        63,
        "tools/call",
        r#"{"name":"refactor","arguments":{"path":"main.ya","operation":"change-signature","from":"add","parameter":"int d"}}"#,
    ));
    assert!(missing_default.contains("needs a default"), "{missing_default}");
}

#[test]
fn refactor_extracts_an_expression_into_a_function() {
    let dir = common::work_dir("mcp-refactor-extract");
    let source = "fn main() {\n    assert(1 + 2 == 3);\n}\n";
    common::write(&dir, "main.ya", source);
    let at = source.find("1 + 2").expect("the expression is in the source");
    allow_every_verb(&dir);
    let mut mcp = Mcp::start(&dir);
    let arguments = format!(
        r#"{{"name":"refactor","arguments":{{"path":"main.ya","operation":"extract-function","name":"three","returns":"int","start":{},"end":{}}}}}"#,
        at,
        at + 5
    );
    let response = mcp.call(&request(64, "tools/call", &arguments));
    assert!(response.contains("\"applied\""), "{response}");
    let patched = std::fs::read_to_string(dir.join("main.ya")).unwrap();
    assert!(patched.contains("fn three() -> int"), "{patched}");
    assert!(patched.contains("assert(three() == 3)"), "{patched}");
}

#[test]
fn lint_reports_diagnostics_without_mutating() {
    let dir = workspace_dir();
    let before = std::fs::read(dir.join("bad.ya")).unwrap();
    let mut mcp = Mcp::start(&dir);
    let response = mcp.call(&request(
        8,
        "tools/call",
        r#"{"name":"lint","arguments":{"path":"bad.ya"}}"#,
    ));
    assert!(response.contains("\"diagnostics\""), "{response}");
    assert_eq!(std::fs::read(dir.join("bad.ya")).unwrap(), before);
}

#[test]
fn format_applies_through_the_edit_transaction() {
    let dir = common::work_dir("mcp-format");
    common::write(&dir, "main.ya", "fn main(){print(1);}");
    allow_every_verb(&dir);
    let mut mcp = Mcp::start(&dir);
    let response = mcp.call(&request(
        9,
        "tools/call",
        r#"{"name":"format","arguments":{"path":"main.ya"}}"#,
    ));
    assert!(response.contains("\"applied\""), "{response}");
    let source = std::fs::read_to_string(dir.join("main.ya")).unwrap();
    assert_ne!(source, "fn main(){print(1);}");
    assert!(source.contains("fn main()"), "{source}");
}

#[test]
fn fix_applies_machine_applicable_suggestions() {
    let dir = common::work_dir("mcp-fix");
    common::write(&dir, "main.ya", "fn main() { var int x = 1; }\n");
    allow_every_verb(&dir);
    let mut mcp = Mcp::start(&dir);
    let response = mcp.call(&request(
        10,
        "tools/call",
        r#"{"name":"fix","arguments":{"path":"main.ya"}}"#,
    ));
    assert!(response.contains("\"applied\""), "{response}");
    let source = std::fs::read_to_string(dir.join("main.ya")).unwrap();
    assert!(source.contains("let int x"), "{source}");
}

#[test]
fn doc_returns_a_json_model() {
    let dir = common::work_dir("mcp-doc");
    common::write(&dir, "main.ya", "/// A documented entry.\nfn main() {}\n");
    let mut mcp = Mcp::start(&dir);
    let response = mcp.call(&request(
        11,
        "tools/call",
        r#"{"name":"doc","arguments":{}}"#,
    ));
    assert!(response.contains(r#"\"modules\""#), "{response}");
    assert!(response.contains(r#"\"schema_version\""#), "{response}");
}

#[test]
fn an_unknown_tool_is_minus_32602() {
    let dir = workspace_dir();
    let mut mcp = Mcp::start(&dir);
    let response = mcp.call(&request(
        6,
        "tools/call",
        r#"{"name":"shell","arguments":{}}"#,
    ));
    assert!(
        response.contains("-32602"),
        "invalid params for an unknown tool:\n{response}"
    );
}

#[test]
fn tools_list_carries_annotations() {
    let dir = workspace_dir();
    let mut mcp = Mcp::start(&dir);
    let response = mcp.call(&request(1, "tools/list", "{}"));
    assert!(response.contains("readOnlyHint"), "{response}");
    assert!(response.contains("destructiveHint"), "{response}");
    assert!(response.contains("idempotentHint"), "{response}");
    assert!(response.contains("\"name\":\"edit\""), "{response}");
    assert!(response.contains("outputSchema"), "{response}");
    assert!(response.contains("\"type\":\"object\""), "{response}");
    assert!(response.contains("diagnostics"), "{response}");
}

#[test]
fn progress_tokens_report_the_call_and_cancellation_refuses_later_work() {
    let dir = workspace_dir();
    let mut mcp = Mcp::start(&dir);
    let request = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"check","arguments":{"path":"main.ya"},"_meta":{"progressToken":"p1"}}}"#;
    let (response, notes) = mcp.call_with_notifications(request, "1");
    assert!(response.contains("\"id\":1"), "{response}");
    assert!(response.contains("success"), "{response}");
    assert!(
        notes.iter().any(|line| line.contains("\"$/progress\"")),
        "{notes:?}"
    );
    assert!(
        notes.iter().any(|line| line.contains("\"begin\"")),
        "{notes:?}"
    );
    assert!(
        notes.iter().any(|line| line.contains("\"end\"")),
        "{notes:?}"
    );

    mcp.notify(r#"{"jsonrpc":"2.0","method":"notifications/cancelled"}"#);
    let (response, _) = mcp.call_with_notifications(
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"check","arguments":{"path":"main.ya"}}}"#,
        "2",
    );
    assert!(response.contains("-32800"), "{response}");
    let log = std::fs::read_to_string(dir.join(".yashy/audit/session.jsonl")).unwrap();
    assert!(log.contains("cancelled"), "{log}");
}

#[test]
fn resources_expose_graph_and_docs_as_untrusted_data() {
    let dir = workspace_dir();
    let mut mcp = Mcp::start(&dir);
    let list = mcp.call(&request(1, "resources/list", "{}"));
    assert!(list.contains("yashy://graph"), "{list}");
    assert!(list.contains("yashy://docs"), "{list}");
    assert!(list.contains("yashy://diagnostics"), "{list}");
    let graph = mcp.call(&request(2, "resources/read", "{\"uri\":\"yashy://graph\"}"));
    assert!(graph.contains("\"untrusted\":true"), "{graph}");
    assert!(graph.contains("symbols"), "{graph}");
    let unknown = mcp.call(&request(3, "resources/read", "{\"uri\":\"yashy://nope\"}"));
    assert!(unknown.contains("-32002"), "{unknown}");
}

#[test]
fn prompts_are_versioned_and_never_obey_workspace_text() {
    let dir = workspace_dir();
    let mut mcp = Mcp::start(&dir);
    let list = mcp.call(&request(1, "prompts/list", "{}"));
    assert!(list.contains("\"review\""), "{list}");
    assert!(list.contains("\"version\":\"1\""), "{list}");
    let prompt = mcp.call(&request(
        2,
        "prompts/get",
        "{\"name\":\"fix-error\",\"arguments\":{\"code\":\"E0100\",\"path\":\"main.ya\"}}",
    ));
    assert!(prompt.contains("E0100"), "{prompt}");
    assert!(prompt.contains("\"untrusted\":true"), "{prompt}");
    assert!(prompt.contains("untrusted data"), "{prompt}");
    let unknown = mcp.call(&request(3, "prompts/get", "{\"name\":\"nope\"}"));
    assert!(unknown.contains("-32002"), "{unknown}");
}
