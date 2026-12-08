//! Deterministic mode: a concurrent program produces identical stdout and a
//! normalized event trace across two runs with the same fixed seed.
//!
//! DET-2 — seeds are explicit. The only seed a program can be run under is
//! the process input `YASHY_DETERMINISTIC_SEED`; the stdlib exposes no call
//! that sets or reseeds a hidden generator, so a fixed seed fixes every draw
//! and a different explicit seed is a different run, never a mutated one.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn work_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yashy-deterministic-{}-{label}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("the deterministic work directory must be creatable");
    dir
}

fn normalise(text: &str) -> String {
    text.lines()
        .map(|line| {
            line.split_whitespace()
                .map(|token| {
                    let head = token.split(',').next().unwrap_or(token);
                    if head.len() > 4 && head.chars().all(|c| c.is_ascii_hexdigit()) {
                        format!("ADDR{}", &token[head.len()..])
                    } else {
                        token.to_string()
                    }
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn deterministic_runs_have_equal_output_and_trace() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = work_dir("atomic");
    let binary = dir.join(format!("program{}", std::env::consts::EXE_SUFFIX));
    let build = Command::new(common::yashyc())
        .arg("build")
        .arg(root.join("crates/yashy-driver/tests/programs/atomic_test.ya"))
        .arg("-o")
        .arg(&binary)
        .env("YASHY_PATH", root.join("crates/yashy-stdlib/yashy"))
        .current_dir(&root)
        .output()
        .expect("the compiler must run");
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));

    let mut outputs = Vec::new();
    let mut traces = Vec::new();
    for index in 1..=2 {
        let trace = dir.join(format!("events{index}.txt"));
        let run = Command::new(&binary)
            .env("YASHY_DETERMINISTIC", "1")
            .env("YASHY_DETERMINISTIC_SEED", "1700000000000")
            .env("YASHY_TRACE_FILE", &trace)
            .output()
            .expect("the program must run");
        assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
        outputs.push(String::from_utf8_lossy(&run.stdout).to_string());
        traces.push(normalise(&fs::read_to_string(&trace).expect("the trace must exist")));
    }
    assert_eq!(outputs[0], outputs[1], "stdout diverged");
    assert_eq!(traces[0], traces[1], "the normalized event trace diverged");
}

#[test]
fn one_and_four_workers_produce_the_same_output() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = work_dir("workers");
    let binary = dir.join(format!("workers{}", std::env::consts::EXE_SUFFIX));
    let build = Command::new(common::yashyc())
        .arg("build")
        .arg(root.join("crates/yashy-driver/tests/programs/deterministic/workers.ya"))
        .arg("-o")
        .arg(&binary)
        .env("YASHY_PATH", root.join("crates/yashy-stdlib/yashy"))
        .current_dir(&root)
        .output()
        .expect("the compiler must run");
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));

    let mut outputs = Vec::new();
    for workers in ["1", "4"] {
        let run = Command::new(&binary)
            .env("YASHY_DETERMINISTIC", "1")
            .env("YASHY_DETERMINISTIC_SEED", "1700000000000")
            .env("YASHY_WORKERS", workers)
            .output()
            .expect("the program must run");
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        outputs.push(String::from_utf8_lossy(&run.stdout).to_string());
    }
    assert_eq!(outputs[0], outputs[1], "stdout diverged between 1 and 4 workers");
    assert!(
        outputs[0].contains("999000\n1000"),
        "the ordered map must sum and keep every element:\n{}",
        outputs[0]
    );
}

#[test]
fn det_2_an_explicit_seed_fixes_every_draw() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = work_dir("rand-draws");
    let binary = dir.join(format!("randdraws{}", std::env::consts::EXE_SUFFIX));
    let build = Command::new(common::yashyc())
        .arg("build")
        .arg(root.join("crates/yashy-driver/tests/programs/deterministic/rand_draws.ya"))
        .arg("-o")
        .arg(&binary)
        .env("YASHY_PATH", root.join("crates/yashy-stdlib/yashy"))
        .current_dir(&root)
        .output()
        .expect("the compiler must run");
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );

    let run_with_seed = |seed: &str| {
        let run = Command::new(&binary)
            .env("YASHY_DETERMINISTIC", "1")
            .env("YASHY_DETERMINISTIC_SEED", seed)
            .output()
            .expect("the program must run");
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        String::from_utf8_lossy(&run.stdout).into_owned()
    };

    let first = run_with_seed("42");
    let second = run_with_seed("42");
    assert_eq!(first, second, "the same explicit seed must fix every draw");
    assert!(
        first.starts_with("deterministic: true"),
        "the program must be able to see that the seed is in force:\n{first}"
    );
    let other = run_with_seed("43");
    assert_ne!(first, other, "a different explicit seed is a different run");

    // DET-2's other half: there is no seed-setting call for a program to hide
    // a global behind. The stdlib surface is draws and a mode query only.
    let rand_source = fs::read_to_string(root.join("crates/yashy-stdlib/yashy/rand.ya"))
        .expect("the rand module must be readable");
    assert!(
        !rand_source.contains("pub fn seed") && !rand_source.contains("pub fn reseed"),
        "rand must not offer a program-visible seed mutator"
    );
}

#[test]
fn a_detached_task_runs_before_exit() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = work_dir("detached");
    let binary = dir.join(format!("detached{}", std::env::consts::EXE_SUFFIX));
    let build = Command::new(common::yashyc())
        .arg("build")
        .arg(root.join("crates/yashy-driver/tests/programs/deterministic/detached.ya"))
        .arg("-o")
        .arg(&binary)
        .env("YASHY_PATH", root.join("crates/yashy-stdlib/yashy"))
        .current_dir(&root)
        .output()
        .expect("the compiler must run");
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));

    let run = Command::new(&binary)
        .env("YASHY_DETERMINISTIC", "1")
        .env("YASHY_DETERMINISTIC_SEED", "1700000000000")
        .output()
        .expect("the program must run");
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert_eq!(
        stdout, "main\n1\n",
        "main prints first and the unjoined worker runs exactly once at exit"
    );
}

#[test]
fn deterministic_trace_records_the_task_schedule() {
    // The trace names the schedule itself -- create/run/yield/end per task
    // handle -- so determinism is comparable over task ids, not only over
    // program output.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = work_dir("trace-tasks");
    let binary = dir.join(format!("detached{}", std::env::consts::EXE_SUFFIX));
    let build = Command::new(common::yashyc())
        .arg("build")
        .arg(root.join("crates/yashy-driver/tests/programs/deterministic/detached.ya"))
        .arg("-o")
        .arg(&binary)
        .env("YASHY_PATH", root.join("crates/yashy-stdlib/yashy"))
        .current_dir(&root)
        .output()
        .expect("the compiler must run");
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));

    let mut sequences: Vec<Vec<(u8, String)>> = Vec::new();
    for index in 1..=2 {
        let trace = dir.join(format!("tasks{index}.txt"));
        let run = Command::new(&binary)
            .env("YASHY_DETERMINISTIC", "1")
            .env("YASHY_DETERMINISTIC_SEED", "1700000000000")
            .env("YASHY_TRACE_FILE", &trace)
            .output()
            .expect("the program must run");
        assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
        assert_eq!(
            String::from_utf8_lossy(&run.stdout),
            "main\n1\n",
            "the traced run must keep the detached program's output"
        );
        let text = fs::read_to_string(&trace).expect("the trace must exist");
        let schedule: Vec<(u8, String)> = text
            .lines()
            .filter_map(|line| {
                let fields: Vec<&str> = line.split_whitespace().collect();
                if fields.len() < 5 {
                    return None;
                }
                let kind: u8 = fields[1].parse().ok()?;
                if ![3, 4, 8, 9].contains(&kind) {
                    return None;
                }
                Some((kind, fields[4].to_string()))
            })
            .collect();
        sequences.push(schedule);
    }
    assert_eq!(sequences[0], sequences[1], "the recorded schedule diverged");
    let schedule = &sequences[0];

    // Main (0) is created and started at scheduler init; the detached
    // worker (1) is created at spawn, runs once when the run loop drains
    // it at exit, and ends.
    for event in [(9, "0"), (3, "0"), (9, "1"), (3, "1"), (4, "1")] {
        assert!(
            schedule.contains(&(event.0, event.1.to_string())),
            "missing event {event:?} in {schedule:?}"
        );
    }
    let pos = |kind: u8, handle: &str| {
        schedule
            .iter()
            .position(|&(k, ref h)| k == kind && h == handle)
            .expect("the event must be present")
    };
    assert!(
        pos(9, "1") < pos(3, "1") && pos(3, "1") < pos(4, "1"),
        "create must precede run must precede end in {schedule:?}"
    );
}

#[test]
fn deterministic_trace_records_lock_and_channel_handoffs() {
    // The trace names the synchronization hand-offs themselves --
    // lock acquire/release and channel send/receive completions over
    // creation ids -- identically across deterministic runs, so a
    // replay can be driven through lock and channel decisions and a
    // debugger can name what it stopped on.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = work_dir("trace-lock-chan");
    let binary = dir.join(format!("lockchan{}", std::env::consts::EXE_SUFFIX));
    let build = Command::new(common::yashyc())
        .arg("build")
        .arg(root.join("crates/yashy-driver/tests/programs/deterministic/lock_chan.ya"))
        .arg("-o")
        .arg(&binary)
        .env("YASHY_PATH", root.join("crates/yashy-stdlib/yashy"))
        .current_dir(&root)
        .output()
        .expect("the compiler must run");
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));

    let mut sequences: Vec<Vec<(u8, String)>> = Vec::new();
    for index in 1..=2 {
        let trace = dir.join(format!("lockchan{index}.txt"));
        let run = Command::new(&binary)
            .env("YASHY_DETERMINISTIC", "1")
            .env("YASHY_DETERMINISTIC_SEED", "1700000000000")
            .env("YASHY_TRACE_FILE", &trace)
            .output()
            .expect("the program must run");
        assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
        assert_eq!(
            String::from_utf8_lossy(&run.stdout),
            "41\n",
            "the traced run must keep the lock/channel program's output"
        );
        let text = fs::read_to_string(&trace).expect("the trace must exist");
        let handoffs: Vec<(u8, String)> = text
            .lines()
            .filter_map(|line| {
                let fields: Vec<&str> = line.split_whitespace().collect();
                if fields.len() < 5 {
                    return None;
                }
                let kind: u8 = fields[1].parse().ok()?;
                if ![10, 11, 12, 13].contains(&kind) {
                    return None;
                }
                Some((kind, fields[4].to_string()))
            })
            .collect();
        sequences.push(handoffs);
    }
    assert_eq!(sequences[0], sequences[1], "the recorded hand-offs diverged");
    let handoffs = &sequences[0];

    // Exactly one acquire/release pair on one mutex id and one
    // send/receive pair on one channel id; the ids are creation ids,
    // so the sequence is comparable across runs without normalising
    // addresses.
    let ids = |kind: u8| -> Vec<&String> {
        handoffs
            .iter()
            .filter(|(k, _)| *k == kind)
            .map(|(_, id)| id)
            .collect()
    };
    let (acquires, releases, sends, receives) = (
        ids(10),
        ids(11),
        ids(12),
        ids(13),
    );
    assert_eq!(acquires.len(), 1, "one lock acquire expected: {handoffs:?}");
    assert_eq!(releases.len(), 1, "one lock release expected: {handoffs:?}");
    assert_eq!(sends.len(), 1, "one channel send expected: {handoffs:?}");
    assert_eq!(receives.len(), 1, "one channel receive expected: {handoffs:?}");
    assert_eq!(
        acquires[0], releases[0],
        "acquire and release must name the same mutex"
    );
    assert_eq!(
        sends[0], receives[0],
        "send and receive must name the same channel"
    );
    let pos = |kind: u8| {
        handoffs
            .iter()
            .position(|&(k, _)| k == kind)
            .expect("the event must be present")
    };
    assert!(
        pos(10) < pos(11) && pos(11) < pos(12) && pos(12) < pos(13),
        "acquire, release, send, receive must complete in hand-off order: {handoffs:?}"
    );
}
