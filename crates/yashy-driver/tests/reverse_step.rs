//! Checkpoint step-back by restart-and-replay (phase 10 gate row):
//! `yashyc replay --to <seq>` re-runs a recorded program under the
//! deterministic scheduler, stops at the target event, verifies the
//! recorded prefix event by event, and shows the scheduler/lock
//! state dumped there. A tampered recording refuses by name at the
//! first divergent event; a sequence past the recording refuses
//! before anything runs.

mod common;

use std::path::Path;
use std::process::Command;

use yashy_common::json_rpc::{parse, Value};

fn root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn yashyc() -> Command {
    let mut command = Command::new(common::yashyc());
    command.env("YASHY_PATH", root().join("crates/yashy-stdlib/yashy"));
    command
}

/// The recorded event lines of a `yashyc record` trace, without the
/// runtime's trailing `# dropped` metadata line.
fn recorded_events(trace: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(trace).expect("the recorded trace must exist");
    let value = parse(&text).expect("the recorded trace must parse as JSON");
    let Some(Value::Arr(events)) = value.get("events") else {
        panic!("the recorded trace must carry an events array");
    };
    let mut lines: Vec<String> = events
        .iter()
        .filter_map(|event| match event {
            Value::Str(line) => Some(line.clone()),
            _ => None,
        })
        .collect();
    if matches!(lines.last().map(String::as_str), Some(last) if last.starts_with("# dropped")) {
        lines.pop();
    }
    lines
}

/// `(seq, kind, ptr)` of the first event of `kind` in the recording.
fn first_of_kind(events: &[String], kind: u8) -> (usize, u64) {
    for line in events {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 5 {
            continue;
        }
        if fields[1].parse::<u8>() == Ok(kind) {
            let seq: usize = fields[0].parse().expect("a seq field");
            let ptr = u64::from_str_radix(fields[4], 16).expect("a ptr field");
            return (seq, ptr);
        }
    }
    panic!("no event of kind {kind} in the recording");
}

#[test]
fn replay_to_a_sequence_shows_the_state_there() {
    let dir = common::work_dir("reverse-step");
    let source = root().join("crates/yashy-driver/tests/programs/deterministic/lock_chan.ya");
    let trace = dir.join("trace.yat");

    let recorded = yashyc()
        .args(["record"])
        .arg(&source)
        .args(["--out"])
        .arg(&trace)
        .output()
        .expect("the record CLI must run");
    assert!(
        recorded.status.success(),
        "recording failed:\n{}",
        String::from_utf8_lossy(&recorded.stderr)
    );
    let events = recorded_events(&trace);
    let (acquire_seq, mutex_id) = first_of_kind(&events, 10);
    let (send_seq, chan_id) = first_of_kind(&events, 12);
    let (recv_seq, _) = first_of_kind(&events, 13);

    let replay_to = |seq: usize| {
        yashyc()
            .args(["replay"])
            .arg(&trace)
            .args(["--source"])
            .arg(&source)
            .args(["--to", &seq.to_string()])
            .output()
            .expect("the replay CLI must run")
    };

    // At the lock acquire, the worker (task 1) holds the mutex and
    // main is blocked receiving on the channel.
    let at_acquire = replay_to(acquire_seq);
    assert!(
        at_acquire.status.success(),
        "replay to the acquire must succeed:\n{}",
        String::from_utf8_lossy(&at_acquire.stderr)
    );
    let state = String::from_utf8_lossy(&at_acquire.stdout);
    assert!(
        state.contains(&format!("mutex {mutex_id} holder 1")),
        "the dump must name the worker as holder:\n{state}"
    );
    assert!(
        state.contains(&format!("task 0 blocked chan={chan_id} recv")),
        "the dump must show main blocked on the receive:\n{state}"
    );
    assert!(
        state.contains(&format!("replay ok: stopped at seq {acquire_seq}")),
        "the summary must name the stop:\n{state}"
    );

    // At the channel send, the mutex is free again and main is
    // runnable with the delivered value.
    let at_send = replay_to(send_seq);
    assert!(at_send.status.success(), "replay to the send must succeed");
    let state = String::from_utf8_lossy(&at_send.stdout);
    assert!(
        state.contains(&format!("mutex {mutex_id} holder -1")),
        "the mutex must read free after the release:\n{state}"
    );
    assert!(
        state.contains("task 0 ready"),
        "main must be ready with the delivered value:\n{state}"
    );

    // At the receive completion, the worker has ended.
    let at_recv = replay_to(recv_seq);
    assert!(at_recv.status.success(), "replay to the receive must succeed");
    let state = String::from_utf8_lossy(&at_recv.stdout);
    assert!(
        state.contains("task 1 done"),
        "the worker must read done:\n{state}"
    );

    // JSON mode carries the same facts as data.
    let json = yashyc()
        .args(["replay"])
        .arg(&trace)
        .args(["--source"])
        .arg(&source)
        .args(["--to", &recv_seq.to_string(), "--json"])
        .output()
        .expect("the replay CLI must run");
    assert!(json.status.success(), "the JSON replay must succeed");
    let report = parse(&String::from_utf8_lossy(&json.stdout)).expect("the report must parse");
    assert_eq!(
        report.get("matched"),
        Some(&Value::Num(recv_seq as f64)),
        "the JSON report must name the matched sequence"
    );

    // Past the end of the recording is a refusal before anything runs.
    let past_end = replay_to(events.len() + 5);
    assert!(!past_end.status.success(), "a seq past the recording must refuse");
    let stderr = String::from_utf8_lossy(&past_end.stderr);
    assert!(
        stderr.contains("past the recorded trace"),
        "the refusal must name the recording:\n{stderr}"
    );

    // A tampered recording diverges at the tampered event, by name.
    let text = std::fs::read_to_string(&trace).expect("the recorded trace must exist");
    let tampered_text = text.replacen(&format!("\"{acquire_seq} 10 "), &format!("\"{acquire_seq} 11 "), 1);
    assert_ne!(tampered_text, text, "the tamper must change the recording");
    let tampered = dir.join("tampered.yat");
    std::fs::write(&tampered, &tampered_text).expect("the tampered trace must be writable");
    let diverged = yashyc()
        .args(["replay"])
        .arg(&tampered)
        .args(["--source"])
        .arg(&source)
        .args(["--to", &acquire_seq.to_string()])
        .output()
        .expect("the replay CLI must run");
    assert!(!diverged.status.success(), "a tampered recording must refuse");
    let stderr = String::from_utf8_lossy(&diverged.stderr);
    assert!(
        stderr.contains(&format!("diverged at seq {acquire_seq}")),
        "the refusal must name the divergent event:\n{stderr}"
    );
}
