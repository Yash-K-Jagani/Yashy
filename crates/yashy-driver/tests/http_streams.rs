//! WebSocket frames and SSE event parsing, exercised without a socket.

mod common;

use std::process::Command;

#[test]
fn http_streams_program_runs_without_leaks() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let paths = common::search_path(&[
        root.join("crates/yashy-stdlib/yashy"),
        root.join("packages/net/src"),
        root.join("packages/http/src"),
    ]);
    let dir = common::work_dir("http-streams");
    let binary = dir.join(format!("streams{}", std::env::consts::EXE_SUFFIX));
    let build = Command::new(common::yashyc())
        .arg("build")
        .arg(root.join("packages/http/tests/streams.ya"))
        .arg("-o")
        .arg(&binary)
        .env("YASHY_PATH", &paths)
        .current_dir(&root)
        .output()
        .expect("the compiler must run");
    assert!(
        build.status.success(),
        "building the streams test failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new(&binary)
        .env("YASHY_LEAK_REPORT", "1")
        .output()
        .expect("the streams test must run");
    assert!(
        run.status.success(),
        "the streams test exited with {:?}:\n{}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert_eq!(stdout, "streams-ok\n", "unexpected output: {stdout}");
    assert!(
        String::from_utf8_lossy(&run.stderr).contains("yashy: leak report: 0 live allocations"),
        "the streams test leaked:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn sse_reconnect_resumes_after_a_drop() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;

    // The fixture drops the first connection after two events, then
    // asserts the resume header on the reconnect before sending the third.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind the SSE fixture");
    let port = listener.local_addr().expect("fixture address").port();
    let (heads_tx, heads_rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let read_head = |stream: &mut std::net::TcpStream| {
            let mut request = Vec::new();
            let mut buffer = [0u8; 4096];
            loop {
                match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(size) => {
                        request.extend_from_slice(&buffer[..size]);
                        if request.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                }
            }
            String::from_utf8_lossy(&request).into_owned()
        };
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = heads_tx.send(read_head(&mut stream));
            let _ = stream.write_all(b"id: 1\ndata: one\n\nid: 2\ndata: two\n\n");
        }
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = heads_tx.send(read_head(&mut stream));
            let _ = stream.write_all(b"id: 3\ndata: three\n\n");
        }
    });

    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let paths = common::search_path(&[
        root.join("crates/yashy-stdlib/yashy"),
        root.join("packages/net/src"),
        root.join("packages/http/src"),
    ]);
    let dir = common::work_dir("http-sse-reconnect");
    let binary = dir.join(format!("ssereconnect{}", std::env::consts::EXE_SUFFIX));
    let build = Command::new(common::yashyc())
        .arg("build")
        .arg(root.join("packages/http/tests/sse_reconnect.ya"))
        .arg("-o")
        .arg(&binary)
        .env("YASHY_PATH", &paths)
        .current_dir(&root)
        .output()
        .expect("the compiler must run");
    assert!(
        build.status.success(),
        "building the SSE reconnect test failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new(&binary)
        .arg(port.to_string())
        .env("YASHY_LEAK_REPORT", "1")
        .output()
        .expect("the SSE reconnect test must run");
    assert!(
        run.status.success(),
        "the SSE reconnect test exited with {:?}:\n{}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert_eq!(stdout, "1,2,3\n", "unexpected output: {stdout}");
    assert!(
        String::from_utf8_lossy(&run.stderr).contains("yashy: leak report: 0 live allocations"),
        "the SSE reconnect test leaked:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let _first = heads_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("the first request head");
    let second = heads_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("the reconnect request head");
    assert!(
        second.contains("Last-Event-ID: 2"),
        "the reconnect resumes after id 2: {second}"
    );
}
