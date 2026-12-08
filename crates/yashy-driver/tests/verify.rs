//! `yashyc verify`: the command that runs the verifier, its human output, its
//! JSON envelope, and the whole corpus.
//!
//! The corpus test at the bottom is the one that matters. A verifier is only
//! worth having if it is right about the programs the language already ships,
//! so every worked example and every end-to-end program is verified here. When
//! one of them fails, the rule is wrong or the program is: fix the rule, never
//! the test.

mod common;

use common::{work_dir, write, yashyc};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// The module roots the corpus programs are written against. CI exports them
/// for the whole job; a developer running this test directly has to give the
/// CLI the same roots, or the packages under `packages/` look like missing
/// modules. This is harness setup, not a relaxation of what `verify` checks.
fn module_path(args: &[&str]) -> String {
    let driver = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = driver
        .parent()
        .and_then(Path::parent)
        .expect("yashy-driver lives in crates/ of the workspace");
    let mut roots = vec![workspace.join("crates/yashy-stdlib/yashy")];
    if let Ok(entries) = fs::read_dir(workspace.join("packages")) {
        let mut packages: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path().join("src"))
            .filter(|path| path.is_dir())
            .collect();
        packages.sort();
        roots.extend(packages);
    }
    // With YASHY_PATH set, the loader does not add the entry's own directory,
    // so co-located test helpers (`vis_lib`, `wc_words`) need it here.
    if let Some(entry) = args.iter().find(|argument| argument.ends_with(".ya")) {
        if let Some(parent) = Path::new(entry).parent().filter(|path| !path.as_os_str().is_empty()) {
            // Last, not first: the tests directory also holds standalone
            // programs named `memory` and `session`, which must not shadow
            // the packages the programs were written against.
            roots.push(parent.to_path_buf());
        }
    }
    let separator = if cfg!(windows) { ';' } else { ':' };
    let mut text = roots
        .iter()
        .map(|root| root.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(&separator.to_string());
    if let Some(existing) = std::env::var_os("YASHY_PATH") {
        if !existing.is_empty() {
            text.push(separator);
            text.push_str(&existing.to_string_lossy());
        }
    }
    text
}

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(yashyc())
        .args(args)
        .current_dir(dir)
        .env("YASHY_PATH", module_path(args))
        .output()
        .expect("the yashyc CLI must be runnable")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn verify_reports_a_leak_in_human_output() {
    let dir = work_dir("verify-leak-human");
    write(
        &dir,
        "leak.ya",
        "fn main() {\n    let buf = alloc(16);\n}\n",
    );

    let output = run(&dir, &["verify", "leak.ya"]);
    let errors = stderr(&output);
    assert_eq!(output.status.code(), Some(1), "a leak must fail:\n{errors}");
    assert!(
        errors.contains("error[E1000]"),
        "the code must be in the header:\n{errors}"
    );
    assert!(
        errors.contains("`buf`"),
        "the binding must be named:\n{errors}"
    );
    assert!(
        errors.contains("defer"),
        "the remedy must be suggested:\n{errors}"
    );
}

#[test]
fn verify_accepts_a_program_that_releases_what_it_allocates() {
    let dir = work_dir("verify-clean");
    write(
        &dir,
        "clean.ya",
        "fn main() {\n    let buf = alloc(16);\n    defer { buf.free(); }\n}\n",
    );

    let output = run(&dir, &["verify", "clean.ya"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "a released value is not a leak:\n{}",
        stderr(&output)
    );
    assert!(
        stderr(&output).is_empty(),
        "a clean program prints nothing:\n{}",
        stderr(&output)
    );
}

#[test]
fn verify_json_carries_the_proof_record() {
    let dir = work_dir("verify-leak-json");
    write(
        &dir,
        "leak.ya",
        "fn main() {\n    let buf = alloc(16);\n}\n",
    );

    let output = run(&dir, &["verify", "--json", "leak.ya"]);
    let json = stdout(&output);
    assert_eq!(output.status.code(), Some(1), "a leak must fail:\n{json}");

    let proof = &json;
    assert!(
        proof.contains("\"obligation\": \"leak\""),
        "the obligation must be named:\n{proof}"
    );
    assert!(
        proof
            .contains("\"missing_fact\": \"`buf` is not released on every path out of its scope\""),
        "the missing fact must be stated:\n{proof}"
    );
    assert!(
        proof.contains(
            "\"remedy\": \"release it with `buf.free()`, `defer { buf.free(); }`, \
             or by returning it\""
        ),
        "the remedy must be actionable:\n{proof}"
    );
    assert!(json.contains("\"tool\": \"verify\""), "{json}");
    assert!(json.contains("\"success\": false"), "{json}");
    assert!(json.contains("\"code\": \"E1000\""), "{json}");
    assert!(json.contains("\"severity\": \"error\""), "{json}");
    assert!(
        json.contains("\"errors\": 1") && json.contains("\"warnings\": 0"),
        "the summary must count the error:\n{json}"
    );
}

#[test]
fn verify_json_is_silent_about_proof_when_the_program_is_clean() {
    let dir = work_dir("verify-clean-json");
    write(
        &dir,
        "clean.ya",
        "fn main() {\n    let buf = alloc(16);\n    buf.free();\n}\n",
    );

    let output = run(&dir, &["verify", "--json", "clean.ya"]);
    let json = stdout(&output);
    assert_eq!(output.status.code(), Some(0), "{json}");
    assert!(json.contains("\"tool\": \"verify\""), "{json}");
    assert!(json.contains("\"success\": true"), "{json}");
    assert!(json.contains("\"diagnostics\": []"), "{json}");
    assert!(!json.contains("\"proof\""), "{json}");
}

/// A timing report is for the person measuring the compiler, never for the
/// program being compiled: stdout must stay byte-identical whether or not the
/// flag is passed, because a program's output is its own.
#[test]
fn timings_go_to_stderr_and_the_json_report_and_never_to_stdout() {
    let dir = work_dir("timings");
    write(&dir, "hello.ya", "fn main() {\n    print(\"hello\");\n}\n");

    let plain = run(&dir, &["run", "hello.ya"]);
    let timed = run(&dir, &["run", "hello.ya", "--timings"]);
    assert_eq!(plain.status.code(), Some(0), "{}", stderr(&plain));
    assert_eq!(timed.status.code(), Some(0), "{}", stderr(&timed));
    assert_eq!(stdout(&plain), "hello\n");
    assert_eq!(
        stdout(&timed),
        stdout(&plain),
        "`--timings` must not change what the program prints"
    );
    assert!(
        stderr(&plain).is_empty(),
        "a run without the flag stays quiet:\n{}",
        stderr(&plain)
    );

    let report = stderr(&timed);
    let phases: Vec<&str> = report
        .lines()
        .filter_map(|line| line.strip_prefix("timing: "))
        .map(|line| line.split(' ').next().unwrap_or_default())
        .collect();
    for phase in ["load", "check", "verify", "emit", "link"] {
        assert!(phases.contains(&phase), "missing `{phase}` in:\n{report}");
    }

    // `check` stops after the checker, so it has no verify phase; `verify` runs
    // the verifier and neither of them links.
    let check = run(&dir, &["check", "--json", "--timings", "hello.ya"]);
    let json = stdout(&check);
    assert_eq!(check.status.code(), Some(0), "{json}");
    assert!(json.contains("\"phase\": \"load\""), "{json}");
    assert!(json.contains("\"phase\": \"check\""), "{json}");
    assert!(!json.contains("\"phase\": \"verify\""), "{json}");
    assert!(!json.contains("\"phase\": \"link\""), "{json}");
    assert!(stderr(&check).is_empty(), "{}", stderr(&check));

    let verify = run(&dir, &["verify", "--json", "--timings", "hello.ya"]);
    let json = stdout(&verify);
    assert_eq!(verify.status.code(), Some(0), "{json}");
    assert!(json.contains("\"phase\": \"load\""), "{json}");
    assert!(json.contains("\"phase\": \"check\""), "{json}");
    assert!(json.contains("\"phase\": \"verify\""), "{json}");
    assert!(!json.contains("\"phase\": \"link\""), "{json}");
}

#[test]
fn timings_report_the_instantiation_count() {
    let dir = work_dir("timings-instantiations");
    write(
        &dir,
        "main.ya",
        "fn id[T](T x) -> T { return x; }\nfn f() -> int { return id(1) + id(2); }\n",
    );
    let output = run(&dir, &["check", "--timings", "main.ya"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let report = stderr(&output);
    assert!(
        report.contains("instantiations=1"),
        "one substitution, one instantiation:\n{report}"
    );

    let json = run(&dir, &["check", "--json", "--timings", "main.ya"]);
    let out = stdout(&json);
    assert_eq!(json.status.code(), Some(0), "{out}");
    assert!(out.contains("\"phase\": \"monomorphise\""), "{out}");
    assert!(out.contains("\"instantiations\": 1"), "{out}");
}

/// `test --timings` reports the suite once, not once per test: five lines per
/// test would be unreadable at a hundred tests, and the question is where the
/// run's wall time went.
#[test]
fn test_timings_are_one_report_for_the_whole_suite() {
    let dir = work_dir("timings-suite");
    write(&dir, "tests/a.ya", "fn main() { }\n");
    write(&dir, "tests/b.ya", "fn main() { }\n");

    let output = run(&dir, &["test", "--timings"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert_eq!(
        stdout(&output).matches("... ok").count(),
        2,
        "{}",
        stdout(&output)
    );

    let report = stderr(&output);
    assert_eq!(
        report.matches("timing: link ").count(),
        1,
        "one link line for the suite, not one per test:\n{report}"
    );
    assert_eq!(report.matches("timing: load ").count(), 1, "{report}");
}

/// Every program the repository ships, entry points only.
fn corpus() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut programs = Vec::new();

    let programs_dir = root.join("tests").join("programs");
    for entry in fs::read_dir(&programs_dir).expect("the programs directory must exist") {
        let path = entry.expect("a readable directory entry").path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("ya") {
            programs.push(path);
        }
    }

    let examples_dir = root.join("..").join("..").join("examples");
    for entry in fs::read_dir(&examples_dir).expect("the examples directory must exist") {
        let main = entry
            .expect("a readable directory entry")
            .path()
            .join("main.ya");
        if main.is_file() {
            programs.push(main);
        }
    }

    programs.sort();
    programs
}

#[test]
fn a_pointer_receiver_counts_as_a_read_of_its_binding() {
    let dir = work_dir("verify-pointer-receiver");
    write(
        &dir,
        "main.ya",
        "struct Counter { n: int }\nimpl Counter {\n    pub fn bump(self: *mut Counter) {\n        self[0].n = self[0].n + 1;\n    }\n}\nfn main() {\n    let counter = Counter { n: 0 };\n    counter.bump();\n}\n",
    );
    let file = dir.join("main.ya");
    let output = run(&dir, &["verify", "--json", file.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(
        !stdout(&output).contains("E2000"),
        "the method reads `counter` through `&counter`: {}",
        stdout(&output)
    );
}

#[test]
fn verify_accepts_every_program_in_the_examples_and_programs_directories() {
    let dir = work_dir("verify-corpus");
    let mut failures = Vec::new();
    let programs = corpus();
    assert!(
        programs.len() > 50,
        "the corpus must not shrink silently: found {}",
        programs.len()
    );

    for program in &programs {
        // `--json` rather than the exit status alone: a warning also exits 0,
        // and "the verifier has nothing to say about the language's own code"
        // is stronger than "no errors".
        let output = run(&dir, &["verify", "--json", program.to_str().unwrap()]);
        let json = stdout(&output);
        if output.status.code() != Some(0) || !codes_in(&json).is_empty() {
            failures.push(format!(
                "{}\n{}{}",
                program.display(),
                json,
                stderr(&output)
            ));
        }
    }

    assert!(
        failures.is_empty(),
        "the verifier must accept the language's own programs; {} of {} failed:\n\n{}",
        failures.len(),
        programs.len(),
        failures.join("\n")
    );
}

/// Every seeded bug, the exit status it must produce, and the exact codes in
/// order. The table is exhaustive: the test refuses to run if the directory
/// holds a file the table does not name, so a new bug cannot be added silently.
const SEEDED_BUGS: &[(&str, i32, &[&str])] = &[
    ("leak_unfreed", 1, &["E1000"]),
    ("leak_branch", 1, &["E1000"]),
    ("leak_loop", 1, &["E1000"]),
    ("defer_twice", 1, &["E0500"]),
    ("defer_after_free", 1, &["E0500"]),
    ("contract_requires", 1, &["E1100"]),
    ("contract_ensures", 1, &["E1100"]),
    ("contract_invariant", 1, &["E1100"]),
    ("bounds_oob", 0, &[]),
    ("overflow_max", 1, &["E1201"]),
    ("exhaustive_missing", 1, &["E0600"]),
    ("contract_unsat", 1, &["E1100"]),
    // Not a bug: an unproven shift count keeps its run-time check and the
    // verifier has nothing to say about it.
    ("shift_unproven", 0, &[]),
    // `repr(C)` and the layout queries. The two errors are compile-time: a
    // payload enum has no C layout, and an offset is only meaningful for a
    // `repr(C)` struct. The accepted program pins that a folded query leaves
    // the verifier with nothing to prove.
    ("repr_payload_enum", 1, &["E0106"]),
    ("offsetof_plain", 1, &["E0108"]),
    ("repr_ok", 0, &[]),
    // A pointer shared with a callee and returned to its owner. Escape analysis
    // keeps it on the heap, and the verifier still sees exactly one free.
    ("escape_shared", 0, &[]),
    // Phase 5's ownership-touching sugar. The spread moves its operand whole
    // (E1002 on a later use), and an `arena { }` block both refuses an escape
    // (E1003) and an individual free (E1004).
    ("spread_partial_move", 1, &["E1002"]),
    ("arena_escape", 1, &["E1003"]),
    ("arena_free", 1, &["E1004"]),
    ("string_oob", 1, &["E1200"]),
    ("string_slice_split", 0, &[]),
    // Phase 7's pattern and named-argument rules. The or-pattern binds `n`
    // on one side only (E1002, at check time), the second arm is dead after
    // the wildcard (E0601, at verify time), and `c` names no parameter
    // (E0701, at check time).
    ("pattern_partial_move", 1, &["E1002"]),
    ("unreachable_arm", 1, &["E0601"]),
    ("named_arg_unknown", 1, &["E0701"]),
    // Phase 8's generic type rules: the wrong number of type arguments
    // (E1509) and the unused parameter (E1510).
    ("generic_type_arity", 1, &["E1509"]),
    ("generic_type_unused_param", 1, &["E1510"]),
    // Phase 8's verifier-through-traits rules: a pure caller of an io
    // impl (E1300, through the concrete callee) and next() after None
    // on the same path (E1401).
    ("trait_hidden_io", 1, &["E1300"]),
    ("iterator_after_done", 1, &["E1511"]),
    // The four excluded forms, each with its named code.
    ("inherit", 1, &["E1512"]),
    ("drop_hook", 1, &["E1513"]),
    ("trait_state", 1, &["E1514"]),
    ("operator_overload", 1, &["E1515"]),
    // Phase 9: effects, ownership and leaks all see expanded code.
    ("macro_hidden_io", 1, &["E1300"]),
    ("macro_double_free", 1, &["E0500"]),
    ("macro_leak", 1, &["E1000"]),
    // Phase 10: race freedom over async captures (E1402 over `spawn`), a
    // lock held across an `await` (E1702), and a task handle that escapes
    // its scope (E1701). The escape program awaits its handle twice; an
    // await operand is a read, so no E2000 accompanies the E1701.
    ("async_bare_capture", 1, &["E1402"]),
    ("async_lock_across_await", 1, &["E1702"]),
    ("async_task_escape", 1, &["E1701"]),
];
/// The `code` values in a schema-v1 report, in order.
///
/// A scan rather than a parser: the field is a fixed string in the schema and
/// the test only needs the codes, while the JSON parser used elsewhere is
/// larger than the question warrants.
fn codes_in(json: &str) -> Vec<String> {
    const FIELD: &str = "\"code\": \"";
    let mut codes = Vec::new();
    let mut rest = json;
    while let Some(start) = rest.find(FIELD) {
        let after = &rest[start + FIELD.len()..];
        let Some(end) = after.find('"') else {
            break;
        };
        codes.push(after[..end].to_string());
        rest = &after[end..];
    }
    codes
}

fn seeded_corpus_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("verify_corpus")
}

#[test]
fn every_seeded_bug_produces_exactly_its_expected_codes() {
    let dir = work_dir("verify-seeded-bugs");
    let corpus_dir = seeded_corpus_dir();

    let mut files: Vec<String> = fs::read_dir(&corpus_dir)
        .expect("the seeded corpus directory must exist")
        .map(|entry| {
            entry
                .expect("a readable directory entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .filter(|name| name.ends_with(".ya"))
        .collect();
    files.sort();
    let mut named: Vec<String> = SEEDED_BUGS
        .iter()
        .map(|(name, _, _)| format!("{name}.ya"))
        .collect();
    named.sort();
    assert_eq!(
        files, named,
        "every file in tests/verify_corpus must appear in SEEDED_BUGS"
    );

    for (name, status, expected) in SEEDED_BUGS {
        let source = corpus_dir.join(format!("{name}.ya"));
        let output = run(&dir, &["verify", "--json", source.to_str().unwrap()]);
        let json = stdout(&output);
        assert_eq!(
            output.status.code(),
            Some(*status),
            "{name} must exit {status}:\n{json}{}",
            stderr(&output)
        );
        assert_eq!(
            codes_in(&json),
            *expected,
            "{name} must produce exactly {expected:?}:\n{json}"
        );
    }
}

/// A program whose `requires` the caller cannot establish.
const UNPROVED_CONTRACT: &str = "\
fn positive(int n) requires n > 0 {
    let unused = n;
}

fn main() {
    positive(0);
}
";

#[test]
fn build_refuses_a_program_whose_contract_is_not_proved() {
    let dir = work_dir("verify-contract-build");
    write(&dir, "contract.ya", UNPROVED_CONTRACT);

    let output = run(&dir, &["build", "contract.ya"]);
    let errors = stderr(&output);
    assert_eq!(
        output.status.code(),
        Some(1),
        "an unproved contract must stop the build:\n{errors}"
    );
    assert!(
        errors.contains("error[E1100]"),
        "the code must be in the header:\n{errors}"
    );
    assert!(
        errors.contains("n > 0"),
        "the clause text must be quoted:\n{errors}"
    );
}

#[test]
fn run_refuses_a_program_whose_contract_is_not_proved() {
    let dir = work_dir("verify-contract-run");
    write(&dir, "contract.ya", UNPROVED_CONTRACT);

    let output = run(&dir, &["run", "contract.ya"]);
    let errors = stderr(&output);
    assert_eq!(
        output.status.code(),
        Some(1),
        "an unproved contract must stop the run before the program starts:\n{errors}"
    );
    assert!(
        errors.contains("error[E1100]"),
        "the code must be in the header:\n{errors}"
    );
}

/// A program that trusts C for two declarations and one pointer crossing.
///
/// The block comes before `main`, so the list is also the source order: both
/// declarations, then the call that crosses a raw pointer.
const TRUSTS_C: &str = "\
extern \"C\" link \"m\" {
    unsafe fn malloc(usize n) -> *mut u8;
    unsafe fn free(*mut u8 p) -> void;
}

fn main() {
    const buffer = malloc(64 as usize);
    unsafe free(buffer);
}
";

#[test]
fn inventory_lists_every_extern_declaration_and_unsafe_call() {
    let dir = work_dir("verify-inventory-human");
    write(&dir, "trust.ya", TRUSTS_C);

    let output = run(&dir, &["verify", "--inventory", "trust.ya"]);
    let text = stdout(&output);
    assert_eq!(
        output.status.code(),
        Some(0),
        "the inventory must not change the verdict:\n{}",
        stderr(&output)
    );

    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines.len(),
        4,
        "one line per assumption plus the header:\n{text}"
    );
    assert_eq!(lines[0], "assumptions: 3", "{text}");
    assert!(
        lines[1].contains("extern_decl") && lines[1].contains("malloc"),
        "{text}"
    );
    assert!(
        lines[2].contains("extern_decl") && lines[2].contains("free"),
        "{text}"
    );
    assert!(
        lines[3].contains("unsafe_call") && lines[3].contains("free"),
        "{text}"
    );
    assert!(
        lines[1].contains("trust.ya:2:"),
        "the declaration's position is its own:\n{text}"
    );
    assert!(
        lines[3].contains("trust.ya:8:"),
        "the call's position is its own:\n{text}"
    );
}

#[test]
fn inventory_json_reports_the_same_assumptions_in_source_order() {
    let dir = work_dir("verify-inventory-json");
    write(&dir, "trust.ya", TRUSTS_C);

    let output = run(&dir, &["verify", "--inventory", "--json", "trust.ya"]);
    let json = stdout(&output);
    assert_eq!(
        output.status.code(),
        Some(0),
        "the inventory must not change the verdict:\n{}",
        stderr(&output)
    );

    assert!(json.contains("\"assumptions\""), "{json}");
    assert_eq!(
        json.matches("\"kind\": \"extern_decl\"").count(),
        2,
        "both declarations are listed:\n{json}"
    );
    assert_eq!(
        json.matches("\"kind\": \"unsafe_call\"").count(),
        1,
        "the pointer crossing is listed:\n{json}"
    );

    let malloc = json
        .find("\"name\": \"malloc\"")
        .unwrap_or_else(|| panic!("the `malloc` declaration is missing:\n{json}"));
    let free = json
        .find("\"name\": \"free\"")
        .unwrap_or_else(|| panic!("the `free` declaration is missing:\n{json}"));
    let crossing = json
        .find("\"kind\": \"unsafe_call\"")
        .unwrap_or_else(|| panic!("the unsafe call is missing:\n{json}"));
    assert!(
        malloc < free && free < crossing,
        "the list must read like the source:\n{json}"
    );
}

#[test]
fn inventory_lists_an_explicit_unsafe_block_with_its_reason() {
    let dir = work_dir("verify-inventory-block");
    write(&dir, "block.ya", "fn main() { unsafe { let x = 1; } }");

    let output = run(&dir, &["verify", "--inventory", "--json", "block.ya"]);
    let json = stdout(&output);
    assert_eq!(output.status.code(), Some(0), "{json}");
    assert_eq!(
        json.matches("\"kind\": \"unsafe_block\"").count(),
        1,
        "the block is an assumption: {json}"
    );
    assert!(
        json.contains("an explicit unsafe block disables the safe rules for its body"),
        "the reason travels with the kind: {json}"
    );
    assert!(
        json.contains("\"name\": \"unsafe\""),
        "the block names the spelling the reader wrote: {json}"
    );
}

#[test]
fn require_inventory_warns_when_a_program_trusts_c() {
    let dir = work_dir("verify-require-inventory");
    write(&dir, "trust.ya", TRUSTS_C);

    let output = run(
        &dir,
        &["verify", "--json", "--require-inventory", "trust.ya"],
    );
    let json = stdout(&output);
    assert_eq!(output.status.code(), Some(0), "{json}");
    assert!(json.contains("E1404"), "the audit warning is coded: {json}");
    assert!(
        !json.contains("\"assumptions\""),
        "the inventory was not requested: {json}"
    );
}

#[test]
fn every_obligation_kind_has_a_rule_in_the_certificates() {
    let dir = work_dir("verify-certificate-orphans");
    write(
        &dir,
        "main.ya",
        "fn main() {\n    print(1 << 3);\n    const values = [1, 2, 3];\n    print(values[1]);\n}\n",
    );
    let output = run(
        &dir,
        &[
            "verify",
            "--json",
            "--certificates",
            "certs.json",
            "main.ya",
        ],
    );
    let json = stdout(&output);
    assert_eq!(output.status.code(), Some(0), "{json}");
    let value = yashy_common::json_rpc::parse(&json).expect("a JSON report");
    let certificates = value
        .get("certificates")
        .and_then(yashy_common::json_rpc::Value::as_array)
        .expect("a certificate array");
    assert!(!certificates.is_empty(), "the program has obligations: {json}");
    let mut rules = std::collections::BTreeSet::new();
    for certificate in certificates {
        let rule = certificate
            .get("rule")
            .and_then(yashy_common::json_rpc::Value::as_str)
            .expect("a certificate has a rule");
        assert!(!rule.is_empty(), "an orphan certificate: {certificate:?}");
        rules.insert(rule.to_string());
    }
    assert!(rules.contains("TYPE-6"), "the shift rule: {rules:?}");
    assert!(rules.contains("RUNTIME-2"), "the bounds rule: {rules:?}");
}

#[test]
fn certificates_report_each_obligation_with_its_rule_and_span() {
    let dir = work_dir("verify-certificates");
    write(&dir, "shift.ya", "fn main() {\n    print(1 << 3);\n}\n");

    let output = run(
        &dir,
        &[
            "verify",
            "--json",
            "--certificates",
            "certs.json",
            "shift.ya",
        ],
    );
    let json = stdout(&output);
    assert_eq!(output.status.code(), Some(0), "{json}");
    assert!(json.contains("\"certificates\""), "{json}");
    assert!(
        json.contains("\"rule\": \"TYPE-6\""),
        "a shift obligation names its rule: {json}"
    );
    assert!(
        json.contains("\"fact\": \"established\""),
        "the literal count is proved: {json}"
    );

    let written = std::fs::read_to_string(dir.join("certs.json"))
        .expect("the certificate file must be written");
    assert_eq!(written.matches("\"rule\"").count(), json.matches("\"rule\"").count());
}

#[test]
fn verify_json_without_the_flag_does_not_claim_an_inventory() {
    // An absent key means "not computed". An empty array would say the program
    // trusts nothing, which is a different fact and a false one here.
    let dir = work_dir("verify-inventory-absent");
    write(&dir, "trust.ya", TRUSTS_C);

    let output = run(&dir, &["verify", "--json", "trust.ya"]);
    let json = stdout(&output);

    assert_eq!(output.status.code(), Some(0), "{json}");
    assert!(
        !json.contains("\"assumptions\""),
        "`--inventory` was not asked for:\n{json}"
    );
}
