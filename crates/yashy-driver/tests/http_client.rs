//! HTTP client integration test against a real loopback fixture.
//!
//! The fixture routes by request path: `/hello` answers one GET with a
//! Content-Length body, `/echo` one POST with a chunked body, `/loop`
//! redirects to itself, `/gzip` answers a gzipped body, `/big` declares
//! a 2 MiB body it never finishes, and `/slow` answers after 800 ms —
//! so the client's redirect, decompression, cap and deadline paths are
//! all exercised against a real socket.

mod common;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;

/// `gzip.compress(b"gzipped hello", mtime=0)` — deterministic bytes.
const GZIP_HELLO: [u8; 33] = [
    31, 139, 8, 0, 0, 0, 0, 0, 2, 10, 75, 175, 202, 44, 40, 72, 77, 81, 200, 72, 205, 201, 201,
    7, 0, 101, 143, 150, 143, 13, 0, 0, 0,
];

fn fixture() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind the HTTP fixture");
    let port = listener.local_addr().expect("fixture address").port();
    std::thread::spawn(move || loop {
        let (mut stream, _) = match listener.accept() {
            Ok(pair) => pair,
            Err(_) => return,
        };
        let mut buffer = [0u8; 8192];
        let mut request = Vec::new();
        loop {
            let size = match stream.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(size) => size,
            };
            request.extend_from_slice(&buffer[..size]);
            if request.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        let head = String::from_utf8_lossy(&request);
        let mut parts = head.split_whitespace();
        let method = parts.next().unwrap_or("");
        let target = parts.next().unwrap_or("");
        if target == "/loop" {
            let _ = stream.write_all(
                b"HTTP/1.1 301 Moved Permanently\r\nLocation: /loop\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        } else if target == "/gzip" {
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: 33\r\nConnection: close\r\n\r\n",
            );
            let _ = stream.write_all(&GZIP_HELLO);
        } else if target == "/big" {
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 2097152\r\nConnection: close\r\n\r\n",
            );
            let _ = stream.write_all(&[b'x'; 4096]);
            let _ = stream.flush();
        } else if target == "/slow" {
            std::thread::sleep(std::time::Duration::from_millis(800));
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nslow");
        } else if method == "POST" {
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n6\r\nposted\r\n0\r\n\r\n");
        } else {
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello");
        }
    });
    port
}

#[test]
fn http_limits_program_reports_every_named_breach() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let paths = common::search_path(&[
        root.join("crates/yashy-stdlib/yashy"),
        root.join("packages/net/src"),
        root.join("packages/http/src"),
    ]);
    let dir = common::work_dir("http-limits");
    let binary = dir.join(format!("limits{}", std::env::consts::EXE_SUFFIX));
    let build = Command::new(common::yashyc())
        .arg("build")
        .arg(root.join("packages/http/tests/limits_test.ya"))
        .arg("-o")
        .arg(&binary)
        .env("YASHY_PATH", &paths)
        .current_dir(&root)
        .output()
        .expect("the compiler must run");
    assert!(
        build.status.success(),
        "building the limits test failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new(&binary)
        .env("YASHY_LEAK_REPORT", "1")
        .output()
        .expect("the limits test must run");
    assert!(
        run.status.success(),
        "the limits test exited with {:?}:\n{}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert_eq!(stdout, "limits-ok\n", "unexpected limits output: {stdout}");
    assert!(
        String::from_utf8_lossy(&run.stderr).contains("yashy: leak report: 0 live allocations"),
        "the limits test leaked:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn http_client_get_and_post_against_loopback() {
    let port = fixture();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let paths = common::search_path(&[
        root.join("crates/yashy-stdlib/yashy"),
        root.join("packages/net/src"),
        root.join("packages/http/src"),
    ]);
    let dir = common::work_dir("http-client");
    let binary = dir.join(format!("client{}", std::env::consts::EXE_SUFFIX));
    let build = Command::new(common::yashyc())
        .arg("build")
        .arg(root.join("packages/http/tests/client_http.ya"))
        .arg("-o")
        .arg(&binary)
        .env("YASHY_PATH", &paths)
        .current_dir(&root)
        .output()
        .expect("the compiler must run");
    assert!(
        build.status.success(),
        "building the HTTP client test failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new(&binary)
        .arg(port.to_string())
        .env("YASHY_LEAK_REPORT", "1")
        .output()
        .expect("the HTTP client test must run");
    assert!(
        run.status.success(),
        "the HTTP client test exited with {:?}:\n{}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(stdout.contains("get 200:hello"), "unexpected GET: {stdout}");
    assert!(
        stdout.contains("post 200:posted"),
        "unexpected POST: {stdout}"
    );
    assert!(
        stdout.contains("limited 200:hello"),
        "unexpected limited GET: {stdout}"
    );
    assert!(
        stdout.contains("loop 301:"),
        "a redirect loop terminates with the last 301: {stdout}"
    );
    assert!(
        stdout.contains("gzip 200:gzipped hello"),
        "gzip bodies are decompressed: {stdout}"
    );
    assert!(
        stdout.contains("big error"),
        "an over-cap declared body is refused before buffering: {stdout}"
    );
    assert!(
        stdout.contains("slow error"),
        "the read deadline refuses a slow answer: {stdout}"
    );
    assert!(
        stdout.contains("again 200:hello"),
        "sequential requests on one server keep working: {stdout}"
    );
    assert!(
        String::from_utf8_lossy(&run.stderr).contains("yashy: leak report: 0 live allocations"),
        "the HTTP client test leaked:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

