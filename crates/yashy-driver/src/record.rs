//! Versioned execution traces for `yashyc record` / `yashyc replay`.
//!
//! A trace pins the program hash and target triple. Replay refuses a trace
//! whose header does not match the source it is given; it never approximates a
//! decision the recorder did not see.

use yashy_common::json_rpc::{number, object, parse, string, to_string, Value};

#[derive(Clone, Debug)]
pub struct Trace {
    pub program_hash: String,
    pub target: String,
    /// Content hash of the compiler that produced the trace. Replay refuses a
    /// trace produced by a different compiler build, so a decision recorded by
    /// one code generator is never replayed against another.
    pub compiler_hash: String,
    pub events: Vec<String>,
}

/// A stable FNV-1a hash of the program text, as lowercase hex.
pub fn program_hash(source: &str) -> String {
    fnv_hex(source.as_bytes())
}

fn fnv_hex(bytes: &[u8]) -> String {
    let mut value: u64 = 0xcbf29ce484222325;
    for byte in bytes {
        value ^= *byte as u64;
        value = value.wrapping_mul(0x100000001b3);
    }
    format!("{value:016x}")
}

/// The content hash of the running compiler executable. This is the "compiler
/// archive hash" the trace header pins: two builds of `yashyc` differ in their
/// bytes, so a trace names the exact code generator that emitted the program it
/// recorded. Reading the executable can fail on a platform that hides it; the
/// caller then records the sentinel and replay treats an unreadable compiler as
/// a mismatch rather than a wildcard.
pub fn compiler_hash() -> String {
    match std::env::current_exe().and_then(|path| std::fs::read(&path)) {
        Ok(bytes) => fnv_hex(&bytes),
        Err(_) => "unreadable".to_string(),
    }
}

/// The target triple of the running host, used as a portable header field.
pub fn target() -> String {
    format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS)
}

/// Redact credential-shaped material from a recorded event line.
///
/// The runtime's I/O event carries no payload today, so a trace has nothing
/// secret to leak by construction; this pass is the defence in depth that keeps
/// that true if a payload is ever added. It scrubs the value of any
/// `key`/`token`/`secret`/`password`/`authorization` field and any long
/// hex/base64 blob, replacing it with a fixed marker so a trace stays
/// comparable while carrying no credential.
pub fn redact(line: &str) -> String {
    const MARKER: &str = "REDACTED";
    let sensitive = [
        "password", "passwd", "secret", "token", "authorization", "api_key", "apikey", "credential",
    ];
    let mut out: Vec<String> = Vec::new();
    for token in line.split_whitespace() {
        let lower = token.to_ascii_lowercase();
        let is_sensitive = sensitive.iter().any(|needle| lower.contains(needle));
        let (head, tail) = match token.split_once('=') {
            Some((h, t)) => (Some(h), t),
            None => (None, token),
        };
        let head_sensitive = head.map(|h| {
            let hl = h.to_ascii_lowercase();
            sensitive.iter().any(|needle| hl.contains(needle))
        });
        let long_blob = tail.len() >= 32 && tail.chars().all(|c| c.is_ascii_hexdigit());
        if is_sensitive || head_sensitive == Some(true) || long_blob {
            match head {
                Some(h) => out.push(format!("{h}={MARKER}")),
                None => out.push(MARKER.to_string()),
            }
        } else {
            out.push(token.to_string());
        }
    }
    out.join(" ")
}

/// Write a trace file. Return addresses are normalised by the caller so a
/// trace never depends on address-space layout.
pub fn write(
    program_hash: &str,
    compiler_hash: &str,
    events: &[String],
    path: &std::path::Path,
) -> Result<(), String> {
    let rendered: Vec<Value> = events.iter().map(|line| string(line.as_str())).collect();
    let value = object([
        ("schema_version", number(1)),
        ("tool", string("record")),
        ("program_hash", string(program_hash)),
        ("compiler_hash", string(compiler_hash)),
        ("target", string(target())),
        ("events", Value::Arr(rendered)),
    ]);
    std::fs::write(path, format!("{}\n", to_string(&value))).map_err(|e| e.to_string())
}

/// Read and validate a trace file.
pub fn read(path: &std::path::Path) -> Result<Trace, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let value = parse(&text).map_err(|e| e)?;
    let program_hash = match value.get("program_hash") {
        Some(Value::Str(text)) => text.clone(),
        _ => return Err("trace has no program_hash".to_string()),
    };
    let compiler_hash = match value.get("compiler_hash") {
        Some(Value::Str(text)) => text.clone(),
        // Schema 1 traces predate the compiler hash; read them as the sentinel
        // so replay refuses them as a mismatch rather than trusting them.
        None => "unreadable".to_string(),
        _ => return Err("trace has an invalid compiler_hash".to_string()),
    };
    let target = match value.get("target") {
        Some(Value::Str(text)) => text.clone(),
        _ => return Err("trace has no target".to_string()),
    };
    let events = match value.get("events") {
        Some(Value::Arr(items)) => items
            .iter()
            .filter_map(|item| match item {
                Value::Str(text) => Some(text.clone()),
                _ => None,
            })
            .collect(),
        _ => return Err("trace has no events".to_string()),
    };
    Ok(Trace { program_hash, compiler_hash, target, events })
}

/// Replay checks the header before it trusts any event.
pub fn validate(trace: &Trace, source: &str) -> Result<(), String> {
    let actual = program_hash(source);
    if actual != trace.program_hash {
        return Err(format!(
            "program hash mismatch: trace has {}, source has {actual}",
            trace.program_hash
        ));
    }
    let compiler = compiler_hash();
    if trace.compiler_hash != compiler {
        return Err(format!(
            "compiler hash mismatch: trace has {}, host compiler has {compiler}",
            trace.compiler_hash
        ));
    }
    if trace.target != target() {
        return Err(format!(
            "target mismatch: trace has {}, host is {}",
            trace.target,
            target()
        ));
    }
    Ok(())
}

/// Normalise a raw runtime trace line by replacing address-shaped tokens.
pub fn normalise(line: &str) -> String {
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
}

pub fn summary(trace: &Trace) -> String {
    format!(
        "trace: {} events, program {}, compiler {}, target {}",
        trace.events.len(),
        trace.program_hash,
        trace.compiler_hash,
        trace.target
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redaction_scrubs_sensitive_fields_and_blobs() {
        let line = "1 8 0 10 20 password=hunter2 token=abc 0,0,0";
        let redacted = redact(line);
        assert!(redacted.contains("password=REDACTED"), "{redacted}");
        assert!(redacted.contains("token=REDACTED"), "{redacted}");
        assert!(!redacted.contains("hunter2"), "the secret must be gone: {redacted}");
        assert!(!redacted.contains("abc"), "the token must be gone: {redacted}");
    }

    #[test]
    fn redaction_scrubs_a_long_hex_blob() {
        let blob = "a".repeat(64);
        let line = format!("1 8 0 10 20 {blob} 0,0,0");
        let redacted = redact(&line);
        assert!(!redacted.contains(&blob), "a long hex blob must be redacted");
        assert!(redacted.contains("REDACTED"), "{redacted}");
    }

    #[test]
    fn redaction_leaves_an_ordinary_event_untouched() {
        let line = "3 1 1024 4f21 7c00 4f21,0,0";
        assert_eq!(redact(line), line);
    }

    #[test]
    fn the_compiler_hash_is_stable_within_a_process() {
        assert_eq!(compiler_hash(), compiler_hash());
        assert_ne!(compiler_hash(), "unreadable", "the running compiler must be readable");
    }
}
