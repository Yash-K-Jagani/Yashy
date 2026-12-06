//! Mutation scoring is deterministic; differential checking compares two
//! compiler binaries over a corpus.

mod common;

use std::path::Path;
use std::process::Command;

#[test]
fn mutation_score_is_deterministic_and_gates() {
    let args = ["mutate", "--score", "8:2:0:0", "--json"];
    let first = Command::new(common::yashyc())
        .args(args)
        .output()
        .expect("the yashyc CLI must run");
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let second = Command::new(common::yashyc())
        .args(args)
        .output()
        .expect("the yashyc CLI must run");
    assert_eq!(
        first.stdout, second.stdout,
        "the campaign must be deterministic"
    );

    let strong = Command::new(common::yashyc())
        .args(["mutate", "--score", "8:2:0:0", "--fail-under", "70"])
        .output()
        .expect("the yashyc CLI must run");
    assert!(
        strong.status.success(),
        "a strong suite must pass the floor"
    );
    let weak = Command::new(common::yashyc())
        .args(["mutate", "--score", "0:10:0:0", "--fail-under", "70"])
        .output()
        .expect("the yashyc CLI must run");
    assert!(!weak.status.success(), "a weak suite must fail the floor");
}

#[test]
fn differential_harness_agrees_with_itself() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = common::work_dir("p9-differential");
    let corpus_file = dir.join("case.ya");
    std::fs::write(&corpus_file, "fn main() { print(\"ok\"); }\n")
        .expect("the corpus must be writable");
    let binary = Path::new(common::yashyc());
    let mismatches =
        yashy_driver::differential::run(std::slice::from_ref(&corpus_file), binary, binary);
    assert!(
        mismatches.is_empty(),
        "unexpected mismatches: {mismatches:?}"
    );
    let _ = root;
}

/// Second-opinion differential: build and run a stable corpus under both
/// this compiler and an older one named by `YASHY_DIFF_OLD`, and require
/// identical exit codes and stdout. Diagnostics may legitimately differ
/// between releases; program behaviour may not. Skipped unless the
/// environment names the second binary, because no CI job carries one:
///
/// ```text
/// YASHY_DIFF_OLD=/path/to/v1.0.0/yashy cargo test -p yashy-driver \
///     --test mutate second_opinion -- --exact
/// ```
#[test]
fn second_opinion_differential_against_an_older_compiler() {
    let Some(old) = std::env::var_os("YASHY_DIFF_OLD") else {
        eprintln!("skipping: YASHY_DIFF_OLD does not name a second compiler binary");
        return;
    };
    let old = Path::new(&old);
    if !old.is_file() {
        eprintln!("skipping: {} is not a file", old.display());
        return;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let stdlib = root.join("crates/yashy-stdlib/yashy");
    let programs = root.join("crates/yashy-driver/tests/programs");
    let corpus = [
        "hello",
        "adder",
        "fib",
        "collatz",
        "hanoi",
        "bitwise",
        "chained_cmp",
        "closures",
        "functions",
        "generics",
        "floats",
        "labeled_loops",
        "numeric_literals",
        "option_try",
        "iterators",
        "methods",
        "enums",
        "fields",
        "fixed_arrays",
        "interp",
    ];
    let dir = common::work_dir("p9-second-opinion");
    let current = common::yashyc();
    let mut mismatches: Vec<String> = Vec::new();
    for name in corpus {
        let source = programs.join(format!("{name}.ya"));
        if !source.is_file() {
            mismatches.push(format!("{name}: corpus program missing"));
            continue;
        }
        let mut answers = Vec::new();
        for (tag, compiler) in [
            ("current", current),
            ("old", old.to_string_lossy().as_ref()),
        ] {
            let exe = dir.join(format!("{name}-{tag}{}", std::env::consts::EXE_SUFFIX));
            let build = Command::new(compiler)
                .arg("build")
                .arg(&source)
                .arg("-o")
                .arg(&exe)
                .env("YASHY_PATH", &stdlib)
                .current_dir(&root)
                .output();
            let build = match build {
                Ok(output) if output.status.success() => output,
                Ok(output) => {
                    mismatches.push(format!(
                        "{name}: the {tag} compiler did not build it:\n{}",
                        String::from_utf8_lossy(&output.stderr)
                    ));
                    continue;
                }
                Err(error) => {
                    mismatches.push(format!("{name}: cannot run the {tag} compiler: {error}"));
                    continue;
                }
            };
            let _ = build;
            match Command::new(&exe).current_dir(&dir).output() {
                Ok(output) => answers.push((
                    output.status.code(),
                    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
                )),
                Err(error) => {
                    mismatches.push(format!("{name}: cannot run the {tag} build: {error}"))
                }
            }
        }
        if answers.len() == 2 && answers[0] != answers[1] {
            mismatches.push(format!(
                "{name}: current {:?} vs old {:?}",
                answers[0], answers[1]
            ));
        }
    }
    assert!(
        mismatches.is_empty(),
        "second-opinion mismatches:\n{}",
        mismatches.join("\n")
    );
}

/// One campaign fixture: every operator family has a mutant the asserts
/// must kill, and two literals sit on paths no assert reaches.
const CAMPAIGN_FIXTURE: &str = "\
fn classify(Option[int] value) -> int {
    return switch value {
        case Some(n) { n + 1 }
        case None { 0 }
    };
}

fn score(Result[int, string] answer) -> int {
    return switch answer {
        case Ok(v) { v * 2 }
        case Err(_) { 0 - 1 }
    };
}

fn main() {
    assert(classify(Some(41)) == 42);
    assert(score(Ok(21)) == 42);
    assert(score(Err(\"no\")) == -1);
    let p = alloc(2);
    p[0] = 7;
    let q = move p;
    assert(q[0] + 1 == 8);
    q.free();
}
";

fn run_campaign(dir: &Path, extra: &[&str]) -> (bool, String) {
    let mut command = Command::new(common::yashyc());
    command
        .arg("mutate")
        .arg("run")
        .arg(dir.join("fixture.ya"))
        .args(extra);
    let output = command.output().expect("the campaign must run");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
    )
}

fn verdicts_for(json: &str, operator: &str) -> Vec<String> {
    // The report renders one object per mutant; recover each verdict by
    // scanning for the operator name and reading the verdict after it.
    let mut verdicts = Vec::new();
    let needle = format!("\"operator\": \"{operator}\"");
    let mut rest = json;
    while let Some(at) = rest.find(&needle) {
        let tail = &rest[at..];
        if let Some(v) = tail.find("\"verdict\": \"") {
            let verdict = tail[v + "\"verdict\": \"".len()..]
                .split('"')
                .next()
                .unwrap_or("");
            verdicts.push(verdict.to_string());
        }
        rest = &tail[needle.len()..];
    }
    verdicts
}

#[test]
fn campaign_kills_the_mutants_the_asserts_see() {
    let dir = common::work_dir("p9-mutate-campaign");
    std::fs::write(dir.join("fixture.ya"), CAMPAIGN_FIXTURE).expect("the fixture must be writable");

    let (ok, json) = run_campaign(&dir, &["--json"]);
    assert!(ok, "the campaign itself must succeed:\n{json}");
    for operator in ["AOR", "OPT", "ARM", "MOV", "DEL"] {
        let verdicts = verdicts_for(&json, operator);
        assert!(
            !verdicts.is_empty(),
            "{operator} produced no mutants:\n{json}"
        );
        assert!(
            verdicts.iter().all(|verdict| verdict == "killed"),
            "every {operator} mutant must be killed, got {verdicts:?}:\n{json}"
        );
    }
    let survived = json.matches("\"verdict\": \"survived\"").count();
    assert!(
        survived >= 2,
        "the unreached-arm and oversized-alloc mutants must survive: {survived}:\n{json}"
    );

    // The floor gates: survivors exist, so 100% must fail the run.
    let (ok, _) = run_campaign(&dir, &["--fail-under", "100"]);
    assert!(!ok, "a campaign with survivors must fail a 100% floor");

    // One operator at a time, and the same campaign twice is byte-identical.
    for operator in ["AOR", "OPT"] {
        let (ok, first) = run_campaign(&dir, &["--json", "--operator", operator]);
        assert!(ok, "the {operator} campaign must succeed:\n{first}");
        assert!(
            first.contains("\"score\": \"100\""),
            "every {operator} mutant is killed, so the score is 100:\n{first}"
        );
        let (ok, second) = run_campaign(&dir, &["--json", "--operator", operator]);
        assert!(ok);
        assert_eq!(
            first, second,
            "the {operator} campaign must be deterministic"
        );
    }
}

#[test]
fn campaign_refuses_a_failing_baseline() {
    let dir = common::work_dir("p9-mutate-baseline");
    let broken = dir.join("broken.ya");
    std::fs::write(&broken, "fn main() { assert(1 == 2); }\n")
        .expect("the fixture must be writable");
    let output = Command::new(common::yashyc())
        .args(["mutate", "run"])
        .arg(&broken)
        .output()
        .expect("the campaign must run");
    assert!(
        !output.status.success(),
        "a red baseline must refuse the campaign"
    );
}
