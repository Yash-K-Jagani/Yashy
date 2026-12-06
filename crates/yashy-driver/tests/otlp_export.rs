//! OTLP export against a loopback fixture: the program posts one span
//! and the test decodes the protobuf body field by field, so the wire
//! format is pinned against traces.proto numbering, not just against
//! our own encoder.

mod common;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

/// Read one varint at `pos`, answering (value, next pos).
fn varint(body: &[u8], pos: &mut usize) -> u64 {
    let mut value: u64 = 0;
    let mut shift = 0;
    loop {
        let byte = body[*pos];
        *pos += 1;
        value |= ((byte & 0x7F) as u64) << shift;
        if byte & 0x80 == 0 {
            return value;
        }
        shift += 7;
    }
}

/// Read one length-delimited field body.
fn len_field<'a>(body: &'a [u8], pos: &mut usize) -> &'a [u8] {
    let len = varint(body, pos) as usize;
    let start = *pos;
    *pos += len;
    &body[start..start + len]
}

#[test]
fn otlp_export_posts_a_decodable_span() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind the OTLP fixture");
    let port = listener.local_addr().expect("fixture address").port();
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut raw = Vec::new();
            let mut buffer = [0u8; 4096];
            let mut body_start = None;
            let mut content_length = 0usize;
            loop {
                match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(size) => {
                        raw.extend_from_slice(&buffer[..size]);
                        if body_start.is_none() {
                            if let Some(at) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                                body_start = Some(at + 4);
                                let head = String::from_utf8_lossy(&raw[..at]);
                                for line in head.lines() {
                                    let lower = line.to_ascii_lowercase();
                                    if let Some(rest) = lower.strip_prefix("content-length:") {
                                        content_length =
                                            rest.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                        }
                        if let Some(start) = body_start {
                            if raw.len() >= start + content_length {
                                break;
                            }
                        }
                    }
                }
            }
            let _ = tx.send(raw);
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    });

    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let paths = common::search_path(&[
        root.join("crates/yashy-stdlib/yashy"),
        root.join("packages/otel/src"),
        root.join("packages/http/src"),
        root.join("packages/net/src"),
    ]);
    let dir = common::work_dir("otel-export");
    let binary = dir.join(format!("otlpexport{}", std::env::consts::EXE_SUFFIX));
    let build = Command::new(common::yashyc())
        .arg("build")
        .arg(root.join("packages/otel/tests/otlp_export.ya"))
        .arg("-o")
        .arg(&binary)
        .env("YASHY_PATH", &paths)
        .current_dir(&root)
        .output()
        .expect("the compiler must run");
    assert!(
        build.status.success(),
        "building the OTLP export test failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new(&binary)
        .arg(port.to_string())
        .env("YASHY_LEAK_REPORT", "1")
        .output()
        .expect("the OTLP export test must run");
    assert!(
        run.status.success(),
        "the OTLP export test exited with {:?}:\n{}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout), "200\n");
    assert!(
        String::from_utf8_lossy(&run.stderr).contains("yashy: leak report: 0 live allocations"),
        "the OTLP export test leaked:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );

    let raw = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("the fixture must capture the request");
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").expect("header end");
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    assert!(head.starts_with("POST /v1/traces"), "unexpected request: {head}");
    assert!(
        head.to_ascii_lowercase().contains("content-type: application/x-protobuf"),
        "content type missing: {head}"
    );
    let body = &raw[split + 4..];

    // ExportTraceServiceRequest.resource_spans (1) ->
    // ResourceSpans.scope_spans (2) -> ScopeSpans.spans (2) -> Span.
    let mut pos = 0;
    assert_eq!(varint(body, &mut pos), (1 << 3) | 2);
    let resource_spans = len_field(body, &mut pos);
    let mut pos = 0;
    assert_eq!(varint(resource_spans, &mut pos), (2 << 3) | 2);
    let scope_spans = len_field(resource_spans, &mut pos);
    let mut pos = 0;
    let mut span_body: &[u8] = &[];
    while pos < scope_spans.len() {
        let tag = varint(scope_spans, &mut pos);
        let field = tag >> 3;
        if field == 2 {
            span_body = len_field(scope_spans, &mut pos);
        } else {
            let _ = len_field(scope_spans, &mut pos);
        }
    }
    assert!(!span_body.is_empty(), "no span in the request");

    let hex = |bytes: &[u8]| {
        bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
    };
    let mut pos = 0;
    let (mut trace_id, mut span_id, mut name, mut start, mut end) =
        (String::new(), String::new(), String::new(), 0u64, 0u64);
    while pos < span_body.len() {
        let tag = varint(span_body, &mut pos);
        match (tag >> 3, tag & 7) {
            (2, 2) => trace_id = hex(len_field(span_body, &mut pos)),
            (3, 2) => span_id = hex(len_field(span_body, &mut pos)),
            (6, 2) => name = String::from_utf8_lossy(len_field(span_body, &mut pos)).into_owned(),
            (8, 1) => {
                start = u64::from_le_bytes(span_body[pos..pos + 8].try_into().unwrap());
                pos += 8;
            }
            (9, 1) => {
                end = u64::from_le_bytes(span_body[pos..pos + 8].try_into().unwrap());
                pos += 8;
            }
            (_, 0) => {
                let _ = varint(span_body, &mut pos);
            }
            (_, 2) => {
                let _ = len_field(span_body, &mut pos);
            }
            other => panic!("unexpected span field {other:?}"),
        }
    }
    assert_eq!(trace_id, "a379a6f6eeafb9a55e378c118034e275");
    assert_eq!(span_id, "d30ab13d2125586c");
    assert_eq!(name, "request");
    assert_eq!(start, 1_700_000_000_000_000_000);
    assert_eq!(end, 1_700_000_000_001_000_000);
}
