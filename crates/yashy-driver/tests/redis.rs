//! RESP parser and client against a loopback fixture.
//!
//! The fixture is a small Python server that speaks RESP and splits replies
//! across TCP writes so the client's buffer assembly is exercised.

mod common;

use std::net::TcpListener;
use std::process::Command;

fn fixture() -> (u16, std::process::Child) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind the RESP fixture");
    let port = listener.local_addr().expect("fixture address").port();
    drop(listener);
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let server = Command::new(common::python())
        .arg(root.join("crates/yashy-driver/tests/fixtures/redis_server.py"))
        .arg(port.to_string())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("the RESP fixture must start");
    std::thread::sleep(std::time::Duration::from_millis(400));
    (port, server)
}

#[test]
fn redis_client_program_runs_without_leaks() {
    let (port, mut server) = fixture();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let paths = common::search_path(&[
        root.join("crates/yashy-stdlib/yashy"),
        root.join("packages/net/src"),
        root.join("packages/redis/src"),
    ]);
    let dir = common::work_dir("redis-client");
    let binary = dir.join(format!("redisclient{}", std::env::consts::EXE_SUFFIX));
    let build = Command::new(common::yashyc())
        .arg("build")
        .arg(root.join("packages/redis/tests/client_test.ya"))
        .arg("-o")
        .arg(&binary)
        .env("YASHY_PATH", &paths)
        .current_dir(&root)
        .output()
        .expect("the compiler must run");
    assert!(
        build.status.success(),
        "building the Redis test failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new(&binary)
        .arg(port.to_string())
        .env("YASHY_LEAK_REPORT", "1")
        .output()
        .expect("the Redis test must run");
    let _ = server.kill();
    assert!(
        run.status.success(),
        "the Redis test exited with {:?}:\n{}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert_eq!(stdout, "redis-ok\n", "unexpected output: {stdout}");
    assert!(
        String::from_utf8_lossy(&run.stderr).contains("yashy: leak report: 0 live allocations"),
        "the Redis test leaked:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn resp_corpus_verdicts_match_the_parser() {
    // Every committed corpus file gets one verdict line: a full type or a
    // typed error or more-bytes-needed, never a panic. The expected
    // verdicts are pinned beside the files they describe.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let paths = common::search_path(&[
        root.join("crates/yashy-stdlib/yashy"),
        root.join("packages/redis/src"),
    ]);
    let dir = common::work_dir("redis-corpus");
    let binary = dir.join(format!("respcorpus{}", std::env::consts::EXE_SUFFIX));
    let build = Command::new(common::yashyc())
        .arg("build")
        .arg(root.join("packages/redis/tests/parse_corpus.ya"))
        .arg("-o")
        .arg(&binary)
        .env("YASHY_PATH", &paths)
        .current_dir(&root)
        .output()
        .expect("the compiler must run");
    assert!(
        build.status.success(),
        "building the corpus runner failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let corpus = root.join("packages/redis/tests/corpus");
    let mut files: Vec<_> = std::fs::read_dir(&corpus)
        .expect("the corpus directory must be readable")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "resp"))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "the corpus must not be empty");
    let mut command = Command::new(&binary);
    command.env("YASHY_LEAK_REPORT", "1");
    for file in &files {
        command.arg(file);
    }
    let run = command.output().expect("the corpus runner must run");
    assert!(
        run.status.success(),
        "the corpus runner exited with {:?}:\n{}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
    let expected: std::collections::BTreeMap<&str, &str> = [
        ("01_simple", "ok 1"),
        ("02_integer", "ok 3"),
        ("03_bulk", "ok 4"),
        ("04_nil", "ok 5"),
        ("05_array", "ok 6"),
        ("06_big_number", "ok 7"),
        ("07_double", "ok 8"),
        ("08_boolean", "ok 9"),
        ("09_blob_error", "ok 10"),
        ("10_verbatim", "ok 11"),
        ("11_map", "ok 12"),
        ("12_set", "ok 13"),
        ("13_push", "ok 14"),
        ("14_null", "ok 5"),
        ("20_bad_prefix", "error"),
        ("21_bad_bulk_len", "error"),
        ("22_bad_big", "error"),
        ("23_bad_bool", "error"),
        ("24_truncated_bulk", "incomplete"),
        ("25_truncated_array", "incomplete"),
        ("26_huge_bulk", "error"),
        ("27_bad_double", "error"),
        ("28_bad_verbatim", "error"),
        ("29_bad_map_len", "error"),
    ]
    .into_iter()
    .collect();
    let stdout = String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n");
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), files.len(), "one verdict per corpus file:\n{stdout}");
    for (line, file) in lines.iter().zip(&files) {
        let stem = file.file_stem().expect("corpus stem").to_string_lossy();
        let verdict = expected
            .get(stem.as_ref())
            .unwrap_or_else(|| panic!("no pinned verdict for {stem}"));
        assert!(
            line.ends_with(&format!(" {verdict}")),
            "{stem}: expected `{verdict}`, got `{line}`"
        );
    }
    assert!(
        String::from_utf8_lossy(&run.stderr).contains("yashy: leak report: 0 live allocations"),
        "the corpus runner leaked:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
}
