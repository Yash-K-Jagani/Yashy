//! The 50-client shop load gate: the shop example serving keep-alive
//! requests from 50 concurrent load workers (20 requests each, 1,000 in
//! all) over a bounded worker set (`max_workers = 50` in the shop's serve
//! config) and a file-backed store. Each worker prints one latency per
//! request plus an `ok/total` line; this harness aggregates the latencies,
//! records the p99 to stderr, and requires zero failures and a zero leak
//! report from every worker.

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
            panic!("the shop server exited early with {status}");
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the shop server never started listening");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Stop the server and reap it before any assertion can panic and orphan
/// it holding the harness's output pipe open.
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
fn shop_load_fifty_clients_a_thousand_keep_alive_requests() {
    let root = root();
    let shop = root.join("examples/shop");
    let paths = common::search_path(&[
        root.join("crates/yashy-stdlib/yashy"),
        root.join("packages/http/src"),
        root.join("packages/net/src"),
        root.join("packages/tls/src"),
        root.join("packages/sqlite/src"),
        root.join("packages/db/src"),
    ]);
    let dir = common::work_dir("shop-load");
    let build = |program: &str, name: &str| {
        let binary = common::exe(&dir, name);
        let built = Command::new(common::yashyc())
            .arg("build")
            .arg(shop.join(program))
            .arg("-o")
            .arg(&binary)
            .env("YASHY_PATH", &paths)
            .current_dir(&root)
            .output()
            .expect("the compiler must run");
        assert!(
            built.status.success(),
            "building {program} failed:\n{}",
            String::from_utf8_lossy(&built.stderr)
        );
        binary
    };
    let server_binary = build("main.ya", "shop-server");
    let load_binary = build("load.ya", "shop-load");

    let port = free_port();
    let db_path = dir.join("shop.db");
    let mut server = Command::new(&server_binary)
        .arg("listen")
        .arg(port.to_string())
        .env("YASHY_SHOP_DB", &db_path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the shop server must start");
    wait_ready(port, &mut server);

    let outputs: Vec<std::process::Output> = std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for _ in 0..50 {
            let load = &load_binary;
            let dir = &dir;
            handles.push(scope.spawn(move || {
                Command::new(load)
                    .arg(port.to_string())
                    .arg("20")
                    .env("YASHY_LEAK_REPORT", "1")
                    .current_dir(dir)
                    .output()
                    .expect("a load worker must run")
            }));
        }
        handles
            .into_iter()
            .map(|handle| handle.join().expect("the worker thread must finish"))
            .collect()
    });
    stop_server(&mut server);

    assert_eq!(outputs.len(), 50, "fifty load workers ran");
    assert!(db_path.is_file(), "the shop store is file-backed");
    let mut latencies: Vec<u64> = Vec::new();
    for run in &outputs {
        assert!(
            run.status.success(),
            "a load worker exited with {:?}:\n{}",
            run.status.code(),
            String::from_utf8_lossy(&run.stderr)
        );
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert!(
            stderr.contains("yashy: leak report: 0 live allocations"),
            "a load worker leaked:\n{stderr}"
        );
        let stdout = String::from_utf8_lossy(&run.stdout);
        assert!(
            stdout.lines().any(|line| line == "20/20"),
            "every worker completes 20/20:\n{stdout}"
        );
        for line in stdout.lines() {
            if let Some(rest) = line.strip_prefix("latency_us ") {
                latencies.push(rest.trim().parse().expect("a latency value"));
            }
        }
    }
    assert_eq!(latencies.len(), 1000, "1,000 completed requests");

    latencies.sort_unstable();
    let rank = (99 * latencies.len()).div_ceil(100);
    let p99 = latencies[rank.saturating_sub(1)];
    let max = *latencies.last().expect("latencies are present");
    eprintln!("shop_load p99_us={p99} max_us={max}");
    assert!(p99 < 5_000_000, "p99 latency {p99}us must stay under 5s");
}
