//! SMTP STARTTLS delivery against a local Yashy fixture server.
//!
//! The fixture speaks greeting/EHLO/STARTTLS in plaintext, upgrades with
//! `tls.tls_accept_fd`, then takes one MAIL/RCPT/DATA transaction inside
//! TLS. The client program sends through `smtp.send_starttls` with the
//! fixture CA (accept) and with a self-signed CA (refused as a TLS error),
//! each under a zero leak report.

mod common;

use std::net::TcpListener;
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
        .expect("an ephemeral port must bind")
        .local_addr()
        .expect("the listener must name its port")
        .port()
}

fn build(dir: &Path, program: &str, name: &str) -> PathBuf {
    let binary = common::exe(dir, name);
    let paths = common::search_path(&[
        root().join("crates/yashy-stdlib/yashy"),
        root().join("packages/net/src"),
        root().join("packages/tls/src"),
        root().join("packages/mail/src"),
    ]);
    let built = Command::new(common::yashyc())
        .arg("build")
        .arg(root().join("packages/mail/tests").join(program))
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

/// One scenario: fixture server on a free port, client with `ca` as its
/// trust anchor. Returns (client stdout, client success).
fn scenario(server: &Path, client: &Path, ca: &Path) -> (String, bool) {
    let port = free_port();
    let mut server_process = Command::new(server)
        .arg(port.to_string())
        .arg(fixtures().join("server.crt"))
        .arg(fixtures().join("server.key"))
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the SMTP fixture must start");

    // Readiness is announced on stderr (flushed per line); stdout would sit
    // in the pipe buffer. Probing with a real connect would consume the
    // one accepted connection.
    {
        use std::io::{BufRead, BufReader};
        let stderr = server_process
            .stderr
            .take()
            .expect("the server's stderr is piped");
        let mut line = String::new();
        let read = BufReader::new(stderr).read_line(&mut line);
        assert!(
            matches!(read, Ok(n) if n > 0) && line.trim() == "ready",
            "the SMTP fixture must announce readiness, got {line:?} ({read:?})"
        );
    }

    let output = Command::new(client)
        .arg(port.to_string())
        .env("SMTP_CA", ca)
        .env("YASHY_LEAK_REPORT", "1")
        .output()
        .expect("the SMTP client must run");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("yashy: leak report: 0 live allocations"),
        "the SMTP client leaked:\n{stderr}"
    );

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match server_process
            .try_wait()
            .expect("the server status must read")
        {
            Some(_) => break,
            None if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            None => {
                let _ = server_process.kill();
                panic!("the SMTP fixture did not exit after its one connection");
            }
        }
    }
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        output.status.success(),
    )
}

#[test]
fn starttls_delivery_and_refusal_run_against_a_local_fixture() {
    let dir = common::work_dir("mail-smtp");
    let server = build(&dir, "smtp_server.ya", "smtp-server");
    let client = build(&dir, "smtp_send.ya", "smtp-client");

    let (good, ok) = scenario(&server, &client, &fixtures().join("ca.crt"));
    assert!(ok, "the verified send must succeed:\n{good}");
    assert!(
        good.contains("sent 250"),
        "the client reports the 250:\n{good}"
    );

    let (bad, ok) = scenario(&server, &client, &fixtures().join("selfsigned.crt"));
    assert!(!ok, "an untrusted CA must refuse the send:\n{bad}");
    assert!(
        bad.contains("send error tls:"),
        "the refusal is a TLS error:\n{bad}"
    );
}
