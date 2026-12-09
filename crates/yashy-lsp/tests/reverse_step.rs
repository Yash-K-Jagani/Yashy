//! Debug Adapter Protocol reverse stepping over a recorded trace (phase
//! 10 gate row): `launch` records one deterministic run, stepping forward
//! and `reverseContinue` re-execute up to one event sequence each, and
//! arriving at the same event from either direction must expose the same
//! scheduler state. Every stop reports the replayed event count and wall
//! time, so the cost of restart-and-replay is measured, not hidden.

use std::io::Cursor;
use std::path::{Path, PathBuf};

use yashy_common::json_rpc::{number, object, string, to_string, Value};
use yashy_lsp::debug::read_frame;

fn program() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../yashy-driver/tests/programs/deterministic/lock_chan.ya")
}

fn request(seq: i64, command: &str, arguments: Option<Value>) -> String {
    let mut fields = vec![
        ("type".to_string(), string("request")),
        ("seq".to_string(), number(seq)),
        ("command".to_string(), string(command)),
    ];
    if let Some(arguments) = arguments {
        fields.push(("arguments".to_string(), arguments));
    }
    let body = to_string(&Value::Obj(fields));
    format!("Content-Length: {}\r\n\r\n{body}", body.len())
}

fn script() -> (String, i64, i64, i64) {
    let source = program();
    let mut text = String::new();
    let mut seq = 0;
    let mut push = |command: &str, arguments: Option<Value>| {
        seq += 1;
        text.push_str(&request(seq, command, arguments));
        seq
    };
    push("initialize", None);
    push(
        "launch",
        Some(object([("program", string(source.display().to_string()))])),
    );
    push("configurationDone", None);
    // Seven forwards reach event 8 (the channel send). Events 6, 7 and 8
    // are the lock acquire, lock release and send; 11 is the receive.
    for _ in 0..7 {
        push("next", None);
    }
    // reverseContinue goes to the previous lock/channel event (7), then
    // to the one before it (6). From 6 there is nothing earlier, so the
    // third request must be refused rather than guess.
    push("reverseContinue", None);
    push("reverseContinue", None);
    let at = push(
        "variables",
        Some(object([("variablesReference", number(1))])),
    );
    let refused = push("reverseContinue", None);
    // Step back past the state, then forward onto the same event again.
    push("stepBack", None);
    push("next", None);
    let again = push(
        "variables",
        Some(object([("variablesReference", number(1))])),
    );
    push("disconnect", None);
    (text, at, again, refused)
}

fn frames(output: &[u8]) -> Vec<Value> {
    let mut reader = Cursor::new(output.to_vec());
    let mut messages = Vec::new();
    while let Ok(Some(message)) = read_frame(&mut reader) {
        messages.push(message);
    }
    messages
}

fn response(messages: &[Value], request_seq: i64) -> &Value {
    messages
        .iter()
        .find(|message| {
            message.get("type").and_then(Value::as_str) == Some("response")
                && message.get("request_seq").and_then(Value::as_i64) == Some(request_seq)
        })
        .unwrap_or_else(|| panic!("request {request_seq} must have a response"))
}

fn variables_at(messages: &[Value], request_seq: i64) -> Vec<Value> {
    response(messages, request_seq)
        .get("body")
        .and_then(|body| body.get("variables"))
        .and_then(Value::as_array)
        .map(|rows| rows.to_vec())
        .unwrap_or_else(|| panic!("request {request_seq} must return variables"))
}

#[test]
fn reverse_stepping_agrees_with_forward_stepping() {
    let (input, at, again, refused) = script();
    let mut output = Vec::new();
    yashy_lsp::debug::serve(Cursor::new(input.into_bytes()), &mut output)
        .expect("the adapter must serve the scripted session");
    let messages = frames(&output);

    let initialized = messages
        .iter()
        .find(|message| message.get("event").and_then(Value::as_str) == Some("initialized"));
    assert!(initialized.is_some(), "launch must announce `initialized`");

    let capabilities = response(&messages, 1)
        .get("body")
        .and_then(|body| body.get("capabilities"))
        .expect("initialize must return capabilities");
    assert_eq!(
        capabilities.get("supportsStepBack"),
        Some(&Value::Bool(true)),
        "the adapter must advertise backward stepping"
    );
    assert_eq!(
        capabilities.get("supportsReverseContinue"),
        Some(&Value::Bool(true)),
        "the adapter must advertise reverse continue"
    );

    let stops: Vec<&Value> = messages
        .iter()
        .filter(|message| message.get("event").and_then(Value::as_str) == Some("stopped"))
        .collect();
    let stop_seq = |stop: &Value| -> i64 {
        stop.get("body")
            .and_then(|body| body.get("_yashy"))
            .and_then(|cost| cost.get("seq"))
            .and_then(Value::as_i64)
            .expect("every stop must name its event sequence")
    };
    let expected: Vec<i64> = vec![1, 2, 3, 4, 5, 6, 7, 8, 7, 6, 5, 6];
    assert_eq!(
        stops.iter().map(|stop| stop_seq(stop)).collect::<Vec<_>>(),
        expected,
        "entry, seven forwards, two reverse continues, a step back and a next:\n{}",
        to_string(&Value::Arr(messages.clone()))
    );
    for stop in &stops {
        let cost = stop
            .get("body")
            .and_then(|body| body.get("_yashy"))
            .expect("every stop carries its replay cost");
        assert!(
            cost.get("replayed").and_then(Value::as_i64).unwrap_or(-1) > 0,
            "the stop must name how many events it replayed"
        );
        assert!(
            cost.get("millis").and_then(Value::as_i64).unwrap_or(-1) >= 0,
            "the stop must measure its wall time"
        );
    }

    // The same event reached forward and backward exposes identical
    // scheduler state: at event 6 the worker holds the mutex and main is
    // blocked on the receive.
    let first = variables_at(&messages, at);
    let second = variables_at(&messages, again);
    assert_eq!(
        first, second,
        "the same event must expose the same scheduler state in both directions"
    );
    assert!(
        first.iter().any(|row| {
            row.get("name").and_then(Value::as_str) == Some("task")
                && row
                    .get("value")
                    .and_then(Value::as_str)
                    .map(|value| value.contains("blocked"))
                    .unwrap_or(false)
        }),
        "the scheduler scope must expose a blocked task:\n{}",
        to_string(&Value::Arr(first.clone()))
    );
    assert!(
        first.iter().any(|row| {
            row.get("name").and_then(Value::as_str) == Some("mutex")
                && row
                    .get("value")
                    .and_then(Value::as_str)
                    .map(|value| value.contains("holder 1"))
                    .unwrap_or(false)
        }),
        "the scheduler scope must expose the mutex holder:\n{}",
        to_string(&Value::Arr(first))
    );

    // A step back the trace cannot prove (there is no lock/channel event
    // before 6) is refused by name, never shown as a guess.
    let refusal = response(&messages, refused);
    assert_eq!(
        refusal.get("success"),
        Some(&Value::Bool(false)),
        "reverseContinue before the first lock event must fail"
    );
    assert!(
        refusal
            .get("message")
            .and_then(Value::as_str)
            .map(|message| message.contains("no earlier lock or channel event"))
            .unwrap_or(false),
        "the refusal must say what is missing: {}",
        to_string(refusal)
    );

    let terminated = messages
        .iter()
        .any(|message| message.get("event").and_then(Value::as_str) == Some("terminated"));
    assert!(terminated, "disconnect must terminate the session");
}
