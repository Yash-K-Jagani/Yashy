//! The HTTPS load gate: a TLS-terminating `serve_tls` server under 50
//! concurrent client processes, each holding one verified TLS connection
//! for 20 keep-alive requests (1,000 requests in all). Each client prints
//! one latency per request; this harness parses them across all processes,
//! records the p99 to stderr, and requires zero failures and a zero leak
//! report from every client.

mod common;

use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("a loopback listener must bind")
        .local_addr()
        .expect("the listener must name its port")
        .port()
}

fn wait_ready(port: u16, child: &mut std::process::Child) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return;
        }
        if let Some(status) = child.try_wait().expect("the server status must read") {
            panic!("the HTTPS server exited early with {status}");
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the HTTPS server never started listening");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Stop the server and reap it. SIGTERM where the platform has it (the
/// graceful shutdown path), a plain kill elsewhere. Bounded either way: a
/// wedged server must fail the test, not hang the suite or orphan itself
/// holding the harness's output pipe open.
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
fn https_load_fifty_clients_a_thousand_requests() {
    let root = root();
    let fixtures = root.join("packages/tls/tests/fixtures");
    let paths = common::search_path(&[
        root.join("crates/yashy-stdlib/yashy"),
        root.join("packages/net/src"),
        root.join("packages/tls/src"),
        root.join("packages/http/src"),
    ]);
    let dir = common::work_dir("https-load");
    let build = |program: &str, name: &str| {
        let binary = common::exe(&dir, name);
        let built = Command::new(common::yashyc())
            .arg("build")
            .arg(root.join("packages/http/tests").join(program))
            .arg("-o")
            .arg(&binary)
            .env("YASHY_PATH", &paths)
            .current_dir(&root.join("packages/http"))
            .output()
            .expect("the compiler must run");
        assert!(
            built.status.success(),
            "building {program} failed:\n{}",
            String::from_utf8_lossy(&built.stderr)
        );
        binary
    };
    let server_binary = build("https_server.ya", "https-server");
    let client_binary = build("https_load_client.ya", "https-load-client");

    let port = free_port();
    // Keep the server's output. When a client cannot connect, the client's
    // line alone cannot say whether the server refused it (a failed start)
    // or had already stopped accepting; the accepted count can.
    let log_path = dir.join("https-server.log");
    let log_out = std::fs::File::create(&log_path).expect("the server log must open");
    let log_err = log_out.try_clone().expect("the server log must duplicate");
    let mut server = Command::new(&server_binary)
        .arg(port.to_string())
        .arg(fixtures.join("server.crt"))
        .arg(fixtures.join("server.key"))
        .stdout(Stdio::from(log_out))
        .stderr(Stdio::from(log_err))
        .spawn()
        .expect("the HTTPS server must start");
    wait_ready(port, &mut server);

    // Fifty client processes at once, each verified TLS and keep-alive.
    // Processes, not threads in one binary: the gate is about concurrent
    // *clients* against the server, and it sidesteps thread-runtime noise
    // in the client while the server still sees 50 simultaneous sessions.
    let ca = fixtures.join("ca.crt");
    let outputs: Vec<std::process::Output> = std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for _ in 0..50 {
            let client = &client_binary;
            let dir = &dir;
            let ca = &ca;
            handles.push(scope.spawn(move || {
                Command::new(client)
                    .arg(port.to_string())
                    .env("YASHY_HTTPS_CA", ca)
                    .env("YASHY_LEAK_REPORT", "1")
                    .current_dir(dir)
                    .output()
                    .expect("a load client must run")
            }));
        }
        handles
            .into_iter()
            .map(|handle| handle.join().expect("the client thread must finish"))
            .collect()
    });
    // Stop the server before any assertion: a panic here must not orphan
    // the server holding this process's output pipe open.
    let exited_early = server.try_wait().expect("the server status must read");
    stop_server(&mut server);
    let server_log = std::fs::read_to_string(&log_path).unwrap_or_default();
    assert!(
        exited_early.is_none(),
        "the HTTPS server exited before the clients finished ({exited_early:?}):\n{server_log}"
    );
    let served: usize = server_log
        .lines()
        .find_map(|line| line.strip_prefix("served "))
        .and_then(|count| count.trim().parse().ok())
        .unwrap_or(0);
    // Windows stops the server with a plain kill (there is no SIGTERM path
    // here), so it never prints what it accepted: the liveness check above
    // is the fact that platform can assert. Where the graceful stop exists,
    // the count is the direct evidence that the listener kept accepting
    // through the burst.
    #[cfg(unix)]
    assert!(
        served >= 50,
        "the server accepted every client; it accepted {served}:\n{server_log}"
    );
    let _ = served;
    assert_eq!(outputs.len(), 50, "fifty client processes ran");
    for run in &outputs {
        assert!(
            run.status.success(),
            "a load client exited with {:?}:\n{}",
            run.status.code(),
            String::from_utf8_lossy(&run.stderr)
        );
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert!(
            stderr.contains("yashy: leak report: 0 live allocations"),
            "a load client leaked:\n{stderr}"
        );
        let stdout = String::from_utf8_lossy(&run.stdout);
        assert!(
            stdout.contains("completed=20"),
            "every client completes its 20 requests:\n{stdout}"
        );
        assert!(
            stdout.contains("failures=0"),
            "every client reports zero failures:\n{stdout}"
        );
    }

    let mut latencies: Vec<u64> = Vec::new();
    let mut failure_lines = 0usize;
    for run in &outputs {
        let stdout = String::from_utf8_lossy(&run.stdout);
        for line in stdout.lines() {
            if let Some(rest) = line.strip_prefix("latency_us ") {
                latencies.push(rest.trim().parse().expect("a latency value"));
            } else if line.starts_with("failure ") {
                failure_lines += 1;
            }
        }
    }
    assert_eq!(latencies.len(), 1000, "1000 completed requests");
    assert_eq!(failure_lines, 0, "no failure lines");

    latencies.sort_unstable();
    let rank = (99 * latencies.len()).div_ceil(100);
    let p99 = latencies[rank.saturating_sub(1)];
    let max = *latencies.last().expect("latencies are present");
    eprintln!("https_load p99_us={p99} max_us={max}");
    assert!(p99 < 5_000_000, "p99 latency {p99}us must stay under 5s");
}
