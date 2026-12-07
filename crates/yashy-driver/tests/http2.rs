//! HTTP/2 end to end over an ALPN-selected connection: the TLS-terminating
//! server (`serve_tls`, handler from `https_server.ya`) negotiates `h2`
//! and dispatches the decoded request to the same handler loop, and the
//! client (`http2_client.ya`, on the `h2` module) reads the response back
//! with the request/response types unchanged.

mod common;

use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn fixtures() -> PathBuf {
    root().join("packages/tls/tests/fixtures")
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("a loopback listener must bind")
        .local_addr()
        .expect("the listener must name its port")
        .port()
}

fn build(dir: &Path, program: &str, name: &str) -> PathBuf {
    let binary = common::exe(dir, name);
    let paths = common::search_path(&[
        root().join("crates/yashy-stdlib/yashy"),
        root().join("packages/http/src"),
        root().join("packages/net/src"),
        root().join("packages/tls/src"),
    ]);
    let built = Command::new(common::yashyc())
        .arg("build")
        .arg(root().join("packages/http/tests").join(program))
        .arg("-o")
        .arg(&binary)
        .env("YASHY_PATH", &paths)
        .current_dir(&root())
        .output()
        .expect("the compiler must run");
    assert!(
        built.status.success(),
        "building {program} failed:\n{}",
        String::from_utf8_lossy(&built.stderr)
    );
    binary
}

fn stop_server(server: &mut std::process::Child) {
    #[cfg(unix)]
    {
        let _ = Command::new("kill")
            .args(["-TERM", &server.id().to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(unix))]
    {
        let _ = server.kill();
    }
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match server.try_wait().expect("the server status must read") {
            Some(_) => break,
            None if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            None => {
                let _ = server.kill();
                break;
            }
        }
    }
    let _ = server.wait();
}

#[test]
fn http2_request_response_over_alpn() {
    let dir = common::work_dir("http2");
    let server_binary = build(&dir, "https_server.ya", "h2-server");
    let client_binary = build(&dir, "http2_client.ya", "h2-client");

    let port = free_port();
    let mut server = Command::new(&server_binary)
        .arg(port.to_string())
        .arg(fixtures().join("server.crt"))
        .arg(fixtures().join("server.key"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the HTTPS server must start");
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            break;
        }
        if let Some(status) = server.try_wait().expect("the server status must read") {
            panic!("the HTTPS server exited early with {status}");
        }
        assert!(Instant::now() < deadline, "the HTTPS server never listened");
        std::thread::sleep(Duration::from_millis(50));
    }

    let run = Command::new(&client_binary)
        .arg(port.to_string())
        .env("HTTP2_CA", fixtures().join("ca.crt"))
        .env("YASHY_LEAK_REPORT", "1")
        .current_dir(&dir)
        .output()
        .expect("the HTTP/2 client must run");
    stop_server(&mut server);

    assert!(
        run.status.success(),
        "the HTTP/2 client exited with {:?}:\n{}\n{}",
        run.status.code(),
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(stdout.contains("negotiated h2"), "ALPN h2:\n{stdout}");
    assert!(
        stdout.contains("h2 200 xxxxx"),
        "the h2 response:\n{stdout}"
    );
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        stderr.contains("yashy: leak report: 0 live allocations"),
        "the HTTP/2 client leaked:\n{stderr}"
    );
}
