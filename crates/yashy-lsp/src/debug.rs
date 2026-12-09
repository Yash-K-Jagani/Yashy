//! A Debug Adapter Protocol server over a recorded deterministic run
//! (phase 10, Task 7 Step 3).
//!
//! An editor launches `yashy-lsp --dap` and speaks DAP (the same
//! `Content-Length` framing as LSP) instead of LSP. `launch` builds the
//! program once, records one deterministic run (or reads a trace that
//! `yashyc record` wrote, refusing a header mismatch), and every stop
//! is a re-execution under the deterministic scheduler up to one event
//! sequence. `stepBack`/`reverseContinue` therefore re-run from event 0
//! — restart-and-replay — and the adapter verifies the recorded prefix
//! at every stop before showing state, so a divergence is a refusal
//! naming the event, never a guess.
//!
//! Why not the in-process checkpoint ring here? A checkpoint holds
//! absolute stack and heap addresses and is only restorable in the
//! process that took it; an editor session would need the debuggee to
//! stay alive behind a control channel. That session protocol is the
//! remaining phase 10 item; the runtime ring is landed and tested
//! (`cargo test -p yashy-runtime --test sched`), and this adapter
//! reports the replay distance in every stop's `_yashy` block so the
//! cost is visible rather than hidden.
//!
//! Variables are the scheduler's own dump: one scope holding the
//! virtual clock, every task's state, channel contents and mutex
//! holders at the stop. Source-level variables are native-debugger
//! work (`yashyc debug` reads DWARF through LLDB); this adapter has no
//! DWARF reader, so it shows the scheduler and says so.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use yashy_common::json_rpc::{number, object, parse, string, to_string, Value};

const SEED: &str = "1700000000000";
const STOP_EXIT: i32 = 86;
const SCOPE_REFERENCE: i64 = 1;

/// One replayed stop: where it stopped and what the runtime dumped.
struct Stop {
    seq: usize,
    millis: u128,
}

struct Session {
    program: PathBuf,
    args: Vec<String>,
    binary: PathBuf,
    directory: PathBuf,
    recorded: Vec<String>,
    stop: usize,
    state: String,
}

impl Session {
    fn launch(program: &Path, args: Vec<String>, trace: Option<&Path>) -> Result<Session, String> {
        let source = std::fs::read_to_string(program)
            .map_err(|error| format!("cannot read {}: {error}", program.display()))?;
        let toolchain = yashy_driver::detect().map_err(|error| format!("no toolchain: {error}"))?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let directory =
            std::env::temp_dir().join(format!("yashy-dap-{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(&directory)
            .map_err(|error| format!("cannot create {}: {error}", directory.display()))?;
        let binary = directory.join(format!("program{}", std::env::consts::EXE_SUFFIX));
        let name = program
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "main.ya".to_string());
        yashy_driver::compile_to_binary(
            &source,
            &name,
            &binary,
            &toolchain,
            yashy_driver::BuildOptions::default(),
        )
        .map_err(|diagnostics| {
            format!(
                "build failed with {} diagnostic(s); run `yashyc check` for the text",
                diagnostics.len()
            )
        })?;
        let recorded = match trace {
            Some(path) => {
                let trace = yashy_driver::record::read(path)?;
                yashy_driver::record::validate(&trace, &source)
                    .map_err(|error| format!("{error}; record again"))?;
                let mut events = trace.events;
                if matches!(events.last().map(String::as_str), Some(last) if last.starts_with("# dropped"))
                {
                    events.pop();
                }
                events
            }
            None => record_once(&binary, &args, &directory)?,
        };
        let mut session = Session {
            program: program.to_path_buf(),
            args,
            binary,
            directory,
            recorded,
            stop: 0,
            state: String::new(),
        };
        if !session.recorded.is_empty() {
            session.stop_at(1)?;
        }
        Ok(session)
    }

    fn last(&self) -> usize {
        self.recorded.len()
    }

    /// Re-execute the program to `seq`, verify the recorded prefix, and
    /// keep the dump. The program must stop through the trace hook.
    fn stop_at(&mut self, seq: usize) -> Result<Stop, String> {
        let seq = seq.max(1).min(self.last());
        let events_path = self.directory.join("stop.txt");
        let state_path = self.directory.join("stop.state");
        let _ = std::fs::remove_file(&events_path);
        let _ = std::fs::remove_file(&state_path);
        let started = Instant::now();
        let run = Command::new(&self.binary)
            .args(&self.args)
            .env("YASHY_DETERMINISTIC", "1")
            .env("YASHY_DETERMINISTIC_SEED", SEED)
            .env("YASHY_TRACE_FILE", &events_path)
            .env("YASHY_TRACE_STOP_AT", seq.to_string())
            .env("YASHY_TRACE_DUMP", &state_path)
            .status()
            .map_err(|error| format!("cannot run {}: {error}", self.binary.display()))?;
        let millis = started.elapsed().as_millis();
        let stopped = run.code() == Some(STOP_EXIT);
        let text = std::fs::read_to_string(&events_path).unwrap_or_default();
        let mut replayed: Vec<String> = text
            .lines()
            .map(|line| yashy_driver::record::redact(&yashy_driver::record::normalise(line)))
            .collect();
        if matches!(replayed.last().map(String::as_str), Some(last) if last.starts_with("# dropped"))
        {
            replayed.pop();
        }
        if !stopped && replayed.len() < seq {
            return Err(format!(
                "the program ended after {} event(s), before seq {seq}",
                replayed.len()
            ));
        }
        for (index, (want, got)) in self
            .recorded
            .iter()
            .zip(replayed.iter())
            .take(seq)
            .enumerate()
        {
            if want != got {
                return Err(format!(
                    "replay diverged at seq {}: recorded `{want}`, replay produced `{got}`",
                    index + 1
                ));
            }
        }
        let state = std::fs::read_to_string(&state_path).map_err(|_| {
            format!(
                "no state dump at seq {seq}; the program must run under the \
                 deterministic scheduler to stop"
            )
        })?;
        self.stop = seq;
        self.state = state.clone();
        Ok(Stop { seq, millis })
    }

    /// The nearest earlier lock or channel event: reverseContinue's step
    /// for a concurrency debugger. `None` before the first one.
    fn previous_interesting(&self) -> Option<usize> {
        for seq in (1..self.stop).rev() {
            if is_interesting(&self.recorded[seq - 1]) {
                return Some(seq);
            }
        }
        None
    }

    fn event_line(&self, seq: usize) -> String {
        self.recorded
            .get(seq.saturating_sub(1))
            .cloned()
            .unwrap_or_default()
    }
}

fn is_interesting(line: &str) -> bool {
    let kind = line
        .split_whitespace()
        .nth(1)
        .and_then(|field| field.parse::<u8>().ok());
    matches!(kind, Some(10..=13))
}

/// One full deterministic run, recorded for the prefix check.
fn record_once(binary: &Path, args: &[String], directory: &Path) -> Result<Vec<String>, String> {
    let path = directory.join("record.txt");
    let _ = std::fs::remove_file(&path);
    let status = Command::new(binary)
        .args(args)
        .env("YASHY_DETERMINISTIC", "1")
        .env("YASHY_DETERMINISTIC_SEED", SEED)
        .env("YASHY_TRACE_FILE", &path)
        .status()
        .map_err(|error| format!("cannot run {}: {error}", binary.display()))?;
    if !status.success() {
        return Err(format!(
            "the program exited with {:?} before a debug session began",
            status.code()
        ));
    }
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("cannot read the recorded events: {error}"))?;
    let mut events: Vec<String> = text
        .lines()
        .map(|line| yashy_driver::record::redact(&yashy_driver::record::normalise(line)))
        .collect();
    if matches!(events.last().map(String::as_str), Some(last) if last.starts_with("# dropped")) {
        events.pop();
    }
    Ok(events)
}

/// Serve DAP frames from `input` until the client disconnects or the
/// stream ends.
pub fn serve<R: BufRead, W: Write>(mut input: R, output: &mut W) -> std::io::Result<()> {
    let mut transport = Transport { output, seq: 0 };
    let mut session: Option<Session> = None;
    loop {
        let message = match read_message(&mut input) {
            Ok(Some(message)) => message,
            Ok(None) => break,
            Err(error) => {
                transport.event(
                    "output",
                    object([
                        ("category", string("stderr")),
                        ("output", string(format!("error: {error}\n"))),
                    ]),
                )?;
                break;
            }
        };
        let command = message
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        match command.as_str() {
            "initialize" => {
                transport.respond(&message, object([("capabilities", capabilities())]), None)?
            }
            "launch" => match start_session(&mut session, &message) {
                Ok(()) => {
                    transport.respond(&message, Value::Null, None)?;
                    transport.event("initialized", Value::Null)?;
                }
                Err(error) => transport.failure(&message, &error)?,
            },
            "configurationDone" => {
                transport.respond(&message, Value::Null, None)?;
                if let Some(session) = session.as_ref() {
                    let stop = Stop {
                        seq: session.stop,
                        millis: 0,
                    };
                    let events = session.last();
                    transport.stopped("entry", &stop, events)?;
                }
            }
            "setBreakpoints" => transport.respond(
                &message,
                object([("breakpoints", Value::Arr(Vec::new()))]),
                Some("source breakpoints are not supported; stepping uses recorded events"),
            )?,
            "threads" => transport.respond(
                &message,
                object([(
                    "threads",
                    Value::Arr(vec![object([
                        ("id", number(1)),
                        ("name", string("deterministic")),
                    ])]),
                )]),
                None,
            )?,
            "stackTrace" => match session.as_ref() {
                Some(session) => transport.respond(&message, stack_body(session), None)?,
                None => transport.failure(&message, "no session; send `launch` first")?,
            },
            "scopes" => transport.respond(
                &message,
                object([(
                    "scopes",
                    Value::Arr(vec![object([
                        ("name", string("scheduler")),
                        ("variablesReference", number(SCOPE_REFERENCE)),
                        ("expensive", Value::Bool(false)),
                    ])]),
                )]),
                None,
            )?,
            "variables" => match session.as_ref() {
                Some(session) => {
                    transport.respond(&message, variables_body(&session.state), None)?
                }
                None => transport.failure(&message, "no session; send `launch` first")?,
            },
            "continue" | "next" | "stepIn" | "stepOver" => {
                let target = match (command.as_str(), session.as_ref()) {
                    ("continue", Some(session)) => session.last(),
                    (_, Some(session)) => session.stop + 1,
                    (_, None) => {
                        transport.failure(&message, "no session; send `launch` first")?;
                        continue;
                    }
                };
                step(&mut transport, &mut session, &message, target, "step")?;
            }
            "stepBack" => {
                let target = match session.as_ref() {
                    Some(session) if session.stop > 1 => session.stop - 1,
                    Some(_) => {
                        transport.failure(&message, "no earlier event to step back to")?;
                        continue;
                    }
                    None => {
                        transport.failure(&message, "no session; send `launch` first")?;
                        continue;
                    }
                };
                step(&mut transport, &mut session, &message, target, "step")?;
            }
            "reverseContinue" => {
                let target = match session.as_ref() {
                    Some(session) => session.previous_interesting(),
                    None => None,
                };
                let Some(target) = target else {
                    transport.failure(
                        &message,
                        "no earlier lock or channel event; checkpoints bound the work only \
                         in the in-process ring, which this adapter does not yet host",
                    )?;
                    continue;
                };
                step(&mut transport, &mut session, &message, target, "breakpoint")?;
            }
            "disconnect" | "terminate" => {
                transport.respond(&message, Value::Null, None)?;
                transport.event("terminated", Value::Null)?;
                break;
            }
            other => transport.failure(&message, &format!("unsupported request `{other}`"))?,
        }
    }
    Ok(())
}

fn step<W: Write>(
    transport: &mut Transport<'_, W>,
    session: &mut Option<Session>,
    request: &Value,
    target: usize,
    reason: &str,
) -> std::io::Result<()> {
    let Some(session) = session.as_mut() else {
        return transport.failure(request, "no session; send `launch` first");
    };
    if session.stop >= session.last() && target >= session.last() {
        transport.respond(
            request,
            object([("allThreadsContinued", Value::Bool(true))]),
            None,
        )?;
        transport.event("exited", object([("exitCode", number(0))]))?;
        return transport.event("terminated", Value::Null);
    }
    match session.stop_at(target) {
        Ok(stop) => {
            transport.respond(
                request,
                object([("allThreadsContinued", Value::Bool(true))]),
                None,
            )?;
            transport.stopped(reason, &stop, session.last())
        }
        Err(error) => transport.failure(request, &error),
    }
}

fn start_session(session: &mut Option<Session>, request: &Value) -> Result<(), String> {
    let arguments = request.get("arguments").unwrap_or(&Value::Null);
    let program = arguments
        .get("program")
        .and_then(Value::as_str)
        .ok_or_else(|| "`launch` needs `program` (the .ya source)".to_string())?;
    let trace = arguments
        .get("trace")
        .and_then(Value::as_str)
        .map(PathBuf::from);
    let args: Vec<String> = arguments
        .get("args")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let launched = Session::launch(Path::new(program), args, trace.as_deref())?;
    if launched.recorded.is_empty() {
        return Err("the program recorded no events; there is nothing to step through".to_string());
    }
    *session = Some(launched);
    Ok(())
}

fn capabilities() -> Value {
    object([
        ("supportsStepBack", Value::Bool(true)),
        ("supportsReverseContinue", Value::Bool(true)),
        ("supportsConfigurationDoneRequest", Value::Bool(true)),
        ("supportsTerminateRequest", Value::Bool(true)),
        ("supportsSetVariable", Value::Bool(false)),
        ("supportsConditionalBreakpoints", Value::Bool(false)),
    ])
}

fn stack_body(session: &Session) -> Value {
    let frame = object([
        ("id", number(1)),
        ("name", string(session.event_line(session.stop))),
        (
            "source",
            object([
                (
                    "name",
                    string(
                        session
                            .program
                            .file_name()
                            .map(|name| name.to_string_lossy().to_string())
                            .unwrap_or_else(|| "main.ya".to_string()),
                    ),
                ),
                ("path", string(session.program.display().to_string())),
            ]),
        ),
        ("line", number(1)),
        ("column", number(1)),
    ]);
    object([
        ("stackFrames", Value::Arr(vec![frame])),
        ("totalFrames", number(1)),
    ])
}

fn variables_body(state: &str) -> Value {
    let mut variables = Vec::new();
    for line in state.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let (name, value) = match line.split_once(' ') {
            Some((name, value)) => (name, value),
            None => (line, ""),
        };
        variables.push(object([
            ("name", string(name)),
            ("value", string(value)),
            ("variablesReference", number(0)),
        ]));
    }
    object([("variables", Value::Arr(variables))])
}

struct Transport<'a, W: Write> {
    output: &'a mut W,
    seq: i64,
}

impl<W: Write> Transport<'_, W> {
    fn send(&mut self, mut value: Value) -> std::io::Result<()> {
        self.seq += 1;
        if let Value::Obj(fields) = &mut value {
            fields.push(("seq".to_string(), number(self.seq)));
        }
        let body = to_string(&value);
        write!(self.output, "Content-Length: {}\r\n\r\n{body}", body.len())?;
        self.output.flush()
    }

    fn respond(
        &mut self,
        request: &Value,
        body: Value,
        message: Option<&str>,
    ) -> std::io::Result<()> {
        let request_seq = request.get("seq").and_then(Value::as_i64).unwrap_or(0);
        let command = request
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let mut fields: Vec<(String, Value)> = vec![
            ("type".to_string(), string("response")),
            ("request_seq".to_string(), number(request_seq)),
            ("success".to_string(), Value::Bool(true)),
            ("command".to_string(), string(command)),
        ];
        if let Some(message) = message {
            fields.push(("message".to_string(), string(message)));
        }
        if !body.is_null() {
            fields.push(("body".to_string(), body));
        }
        self.send(Value::Obj(fields))
    }

    fn failure(&mut self, request: &Value, message: &str) -> std::io::Result<()> {
        let request_seq = request.get("seq").and_then(Value::as_i64).unwrap_or(0);
        let command = request
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or_default();
        self.send(Value::Obj(vec![
            ("type".to_string(), string("response")),
            ("request_seq".to_string(), number(request_seq)),
            ("success".to_string(), Value::Bool(false)),
            ("command".to_string(), string(command)),
            ("message".to_string(), string(message)),
        ]))
    }

    fn event(&mut self, name: &str, body: Value) -> std::io::Result<()> {
        let mut fields: Vec<(String, Value)> = vec![
            ("type".to_string(), string("event")),
            ("event".to_string(), string(name)),
        ];
        if !body.is_null() {
            fields.push(("body".to_string(), body));
        }
        self.send(Value::Obj(fields))
    }

    fn stopped(&mut self, reason: &str, stop: &Stop, events: usize) -> std::io::Result<()> {
        self.event(
            "stopped",
            object([
                ("reason", string(reason)),
                ("threadId", number(1)),
                ("allThreadsStopped", Value::Bool(true)),
                (
                    "_yashy",
                    object([
                        ("seq", number(stop.seq as i64)),
                        ("events", number(events as i64)),
                        ("replayed", number(stop.seq as i64)),
                        ("millis", number(stop.millis as i64)),
                        ("checkpoint", Value::Null),
                    ]),
                ),
            ]),
        )
    }
}

fn read_message<R: BufRead>(reader: &mut R) -> Result<Option<Value>, String> {
    let mut length: Option<usize> = None;
    loop {
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .map_err(|error| error.to_string())?;
        if read == 0 {
            return Ok(None);
        }
        let line = line.trim_end_matches(|c| c == '\r' || c == '\n');
        if line.is_empty() {
            break;
        }
        if let Some(rest) = line.strip_prefix("Content-Length:") {
            length = rest.trim().parse::<usize>().ok();
        }
    }
    let Some(length) = length else {
        return Err("a frame had no Content-Length header".to_string());
    };
    let mut body = vec![0u8; length];
    reader
        .read_exact(&mut body)
        .map_err(|error| error.to_string())?;
    let text = String::from_utf8(body).map_err(|error| error.to_string())?;
    parse(&text)
        .map(Some)
        .map_err(|error| format!("a frame was not JSON: {error}"))
}

/// Escape hatch for tests: read one frame without owning a transport.
#[doc(hidden)]
pub fn read_frame<R: BufRead>(reader: &mut R) -> Result<Option<Value>, String> {
    read_message(reader)
}
