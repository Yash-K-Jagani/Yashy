//! Runtime event tracing: `trace --events` reports what the program did, with
//! source spans from the same debug info the debugger uses.

mod common;

use std::process::Command;

#[test]
fn trace_events_reports_allocations_frees_and_io() {
    let dir = common::work_dir("trace-events");
    common::write(
        &dir,
        "main.ya",
        "fn main() {\n    let xs = []int {};\n    xs.push(1);\n    xs.free();\n    print(\"done\");\n}\n",
    );
    let output = Command::new(common::yashyc())
        .args(["trace", "--events", "--json", "main.ya"])
        .current_dir(&dir)
        .output()
        .expect("yashyc must run");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "tracing must succeed:\n{}\n{stdout}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("\"events\""), "{stdout}");
    assert!(stdout.contains("\"alloc\""), "{stdout}");
    assert!(stdout.contains("\"free\""), "{stdout}");
    assert!(stdout.contains("\"io\""), "{stdout}");
    assert!(
        stdout.contains("main.ya"),
        "spans must name the source: {stdout}"
    );
}

#[test]
fn trace_events_name_a_clock_read() {
    // `now()` goes through one runtime clock. With the clock fixed for a
    // deterministic run, that read has to be visible as a `clock` event so a
    // trace says which program observed it.
    let dir = common::work_dir("trace-clock");
    common::write(
        &dir,
        "main.ya",
        "fn main() {\n    print(\"${now()}\");\n}\n",
    );
    let output = Command::new(common::yashyc())
        .args(["trace", "--events", "--json", "main.ya"])
        .current_dir(&dir)
        .env("YASHY_DETERMINISTIC", "1")
        .env("YASHY_DETERMINISTIC_SEED", "1700000000000")
        .output()
        .expect("yashyc must run");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "tracing a clock read must succeed:\n{}\n{stdout}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("\"clock\""), "a named clock event: {stdout}");
}

#[test]
fn trace_without_events_still_prints_the_rule_matrix() {
    // The static matrix reads repository documentation, so it has to run from
    // the repository root rather than the crate's test working directory.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = Command::new(common::yashyc())
        .args(["trace", "--json"])
        .current_dir(root)
        .output()
        .expect("yashyc must run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("\"rules\""), "{stdout}");
    assert_eq!(stdout.matches("\"mode\": \"events\"").count(), 0);
}

#[test]
fn executor_task_events_carry_the_task_id() {
    // The executor's task_start/task_end records name the registry id in
    // the pointer field, so a spawned task's start and end pair up.
    let dir = common::work_dir("trace-task-ids");
    common::write(
        &dir,
        "main.ya",
        "async fn worker() -> int { return 7; }\n\
         async fn job() -> int {\n    \
         let int result = 0;\n    \
         scope {\n        \
         let t = spawn(worker);\n        \
         result = t.await;\n    \
         }\n    \
         return result;\n\
         }\n\
         fn main() { print(block_on(job())); }\n",
    );
    let binary = dir.join("program");
    let build = Command::new(common::yashyc())
        .args(["build", "main.ya", "-o"])
        .arg(&binary)
        .current_dir(&dir)
        .output()
        .expect("the compiler must run");
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let trace = dir.join("events.txt");
    let run = Command::new(&binary)
        .env("YASHY_TRACE_FILE", &trace)
        .current_dir(&dir)
        .output()
        .expect("the program must run");
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));

    let text = std::fs::read_to_string(&trace).expect("the trace must exist");
    let mut starts: Vec<&str> = Vec::new();
    let mut ends: Vec<&str> = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 5 {
            continue;
        }
        match fields[1] {
            "3" => starts.push(fields[4]),
            "4" => ends.push(fields[4]),
            _ => {}
        }
    }
    assert!(!starts.is_empty(), "no task_start recorded:\n{text}");
    assert!(!ends.is_empty(), "no task_end recorded:\n{text}");
    for ptr in &ends {
        assert_ne!(*ptr, "0", "task_end must name its task:\n{text}");
        assert!(
            starts.contains(ptr),
            "task_end ptr {ptr} has no matching task_start:\n{text}"
        );
    }
}
