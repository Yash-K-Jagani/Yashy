//! The `tls` package end to end: a Yashy client against a local mbedTLS
//! server fixture, both built from the package's vendored sources.
//!
//! The good case proves ALPN selection (`h2` over `http/1.1`), one echoed
//! application message and a clean close under the leak report. The other
//! four prove the verification failures are distinct values: each fixture
//! certificate is refused for its own named cause — expired, wrong name,
//! untrusted chain, revoked on the CRL — because a TLS client that cannot
//! say *why* it refused has not finished the job.

mod common;

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn fixtures() -> PathBuf {
    root().join("packages/tls/tests/fixtures")
}

/// The triple the compiler was built for, read from its own machine report.
fn host_target() -> String {
    let output = Command::new(common::yashyc())
        .args(["doctor", "--json"])
        .output()
        .expect("the compiler must run");
    let text = String::from_utf8_lossy(&output.stdout);
    text.split("\"target\": \"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .map(str::to_string)
        .unwrap_or_else(|| panic!("doctor --json names the target:\n{text}"))
}

/// A port nothing is listening on yet (the server fixture binds it next).
fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("an ephemeral port must bind")
        .local_addr()
        .expect("the listener must name its port")
        .port()
}

/// Build the one-shot server fixture from the vendored mbedTLS sources.
fn build_server(dir: &Path) -> PathBuf {
    let native = root().join("packages/tls/native/mbedtls");
    let mut sources: Vec<PathBuf> = std::fs::read_dir(native.join("library"))
        .expect("the vendored library must be readable")
        .map(|entry| entry.expect("a library entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "c"))
        .collect();
    sources.sort();
    let target = host_target();
    let binary = common::exe(dir, "tls-server");
    let mut command = Command::new("clang");
    command
        .arg(format!("--target={target}"))
        .arg(format!("-I{}", native.join("include").display()))
        .arg(root().join("packages/tls/tests/server.c"))
        .args(&sources)
        .arg("-o")
        .arg(&binary);
    if target.contains("windows") {
        command.args(["-lws2_32", "-lbcrypt"]);
    } else if target.contains("linux") {
        command.arg("-lpthread");
    }
    let built = command.output().expect("the C compiler must run");
    assert!(
        built.status.success(),
        "the server fixture must build:\n{}",
        String::from_utf8_lossy(&built.stderr)
    );
    binary
}

/// Build the Yashy client once; every scenario reuses it.
fn build_client(dir: &Path) -> PathBuf {
    let binary = common::exe(dir, "tls-client");
    let stdlib = root().join("crates/yashy-stdlib/yashy");
    let tls_src = root().join("packages/tls/src");
    let built = Command::new(common::yashyc())
        .arg("build")
        .arg(root().join("packages/tls/tests/client.ya"))
        .arg("-o")
        .arg(&binary)
        .env("YASHY_PATH", common::search_path(&[stdlib, tls_src]))
        .output()
        .expect("the compiler must run");
    assert!(
        built.status.success(),
        "the TLS client must build:\n{}",
        String::from_utf8_lossy(&built.stderr)
    );
    binary
}

/// Run one scenario: server with `cert`/`key`, client with the given env.
/// Returns the client's stdout; the server must have exited on its own.
fn scenario(server: &Path, client: &Path, cert: &str, key: &str, crl: bool) -> String {
    let port = free_port();
    let mut server_process: Child = Command::new(server)
        .arg(port.to_string())
        .arg(fixtures().join(cert))
        .arg(fixtures().join(key))
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("the server fixture must start");

    // The fixture prints `ready` after binding and before accepting its one
    // connection. (Probing with a real connect would consume that accept.)
    {
        use std::io::{BufRead, BufReader};
        let stdout = server_process
            .stdout
            .take()
            .expect("the server's stdout is piped");
        let mut line = String::new();
        let read = BufReader::new(stdout).read_line(&mut line);
        assert!(
            matches!(read, Ok(n) if n > 0) && line.trim() == "ready",
            "the server fixture must announce readiness, got {line:?} ({read:?})"
        );
    }

    let ca = fixtures().join("ca.crt");
    let crl_path = fixtures().join("crl.pem");
    let mut run = Command::new(client);
    run.env("TLS_PORT", port.to_string())
        .env("TLS_HOST", "localhost")
        .env("TLS_CA", &ca)
        .env("YASHY_LEAK_REPORT", "1");
    if crl {
        run.env("TLS_CRL", &crl_path);
    }
    let output = run.output().expect("the TLS client must run");
    assert!(
        output.status.success(),
        "the TLS client exited with {:?}:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("yashy: leak report: 0 live allocations"),
        "the TLS client leaked:\n{stderr}"
    );

    // The one-shot fixture exits after its one connection; give it a bounded
    // moment, then stop it so a hung fixture cannot hang the suite.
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
                panic!("the server fixture did not exit after its one connection");
            }
        }
    }
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn tls_verifies_negotiates_and_refuses_by_name() {
    let dir = common::work_dir("tls-package");
    let server = build_server(&dir);
    let client = build_client(&dir);

    let good = scenario(&server, &client, "server.crt", "server.key", false);
    for line in ["alpn h2", "wrote 9", "read hello tls", "closed"] {
        assert!(
            good.contains(line),
            "the good case must print `{line}`:\n{good}"
        );
    }

    let expired = scenario(&server, &client, "expired.crt", "expired.key", false);
    assert!(
        expired.contains("connect error certificate expired"),
        "an expired certificate must be refused as expired:\n{expired}"
    );

    let wronghost = scenario(&server, &client, "wronghost.crt", "wronghost.key", false);
    assert!(
        wronghost.contains("connect error certificate name mismatch"),
        "a wrong-name certificate must be refused as a name mismatch:\n{wronghost}"
    );

    let untrusted = scenario(&server, &client, "selfsigned.crt", "selfsigned.key", false);
    assert!(
        untrusted.contains("connect error certificate not trusted"),
        "a self-signed certificate must be refused as untrusted:\n{untrusted}"
    );

    // server.crt is the certificate the fixture CRL revokes (serial 1000).
    let revoked = scenario(&server, &client, "server.crt", "server.key", true);
    assert!(
        revoked.contains("connect error certificate revoked"),
        "a revoked certificate must be refused as revoked:\n{revoked}"
    );
}
