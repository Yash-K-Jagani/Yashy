//! SQLite CRUD against the pinned amalgamation.
//!
//! The fixture is an in-memory database, so the test runs on every host. A
//! zero leak report is asserted alongside the program output.

mod common;

use std::process::Command;

#[test]
fn sqlite_crud_program_runs_without_leaks() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let paths = common::search_path(&[
        root.join("crates/yashy-stdlib/yashy"),
        root.join("packages/db/src"),
        root.join("packages/sqlite/src"),
    ]);
    let dir = common::work_dir("sqlite-crud");
    let binary = dir.join(format!("sqlite{}", std::env::consts::EXE_SUFFIX));
    let build = Command::new(common::yashyc())
        .arg("build")
        .arg(root.join("packages/sqlite/tests/crud.ya"))
        .arg("-o")
        .arg(&binary)
        .env("YASHY_PATH", &paths)
        .current_dir(&root)
        .output()
        .expect("the compiler must run");
    assert!(
        build.status.success(),
        "building the SQLite test failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new(&binary)
        .env("YASHY_LEAK_REPORT", "1")
        .output()
        .expect("the SQLite test must run");
    assert!(
        run.status.success(),
        "the SQLite test exited with {:?}:\n{}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert_eq!(stdout, "sqlite-ok\n", "unexpected output: {stdout}");
    assert!(
        String::from_utf8_lossy(&run.stderr).contains("yashy: leak report: 0 live allocations"),
        "the SQLite test leaked:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn sqlite_rows_map_into_the_shared_db_values() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let paths = common::search_path(&[
        root.join("crates/yashy-stdlib/yashy"),
        root.join("packages/db/src"),
        root.join("packages/sqlite/src"),
    ]);
    let dir = common::work_dir("sqlite-values");
    let binary = dir.join(format!("sqlite{}", std::env::consts::EXE_SUFFIX));
    let build = Command::new(common::yashyc())
        .arg("build")
        .arg(root.join("packages/sqlite/tests/values.ya"))
        .arg("-o")
        .arg(&binary)
        .env("YASHY_PATH", &paths)
        .current_dir(&root)
        .output()
        .expect("the compiler must run");
    assert!(
        build.status.success(),
        "building the SQLite values test failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new(&binary)
        .env("YASHY_LEAK_REPORT", "1")
        .output()
        .expect("the SQLite values test must run");
    assert!(
        run.status.success(),
        "the SQLite values test exited with {:?}:\n{}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert_eq!(stdout, "sqlite-values-ok\n", "unexpected output: {stdout}");
    assert!(
        String::from_utf8_lossy(&run.stderr).contains("yashy: leak report: 0 live allocations"),
        "the SQLite values test leaked:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

/// Build and run one `packages/sqlite/tests/<program>.ya` in its own
/// work directory (file-backed fixtures land there), requiring the exact
/// stdout and a zero leak report.
fn run_sqlite_program(name: &str, program: &str, expected: &str) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let paths = common::search_path(&[
        root.join("crates/yashy-stdlib/yashy"),
        root.join("packages/db/src"),
        root.join("packages/sqlite/src"),
    ]);
    let dir = common::work_dir(name);
    let binary = dir.join(format!("sqlite{}", std::env::consts::EXE_SUFFIX));
    let build = Command::new(common::yashyc())
        .arg("build")
        .arg(root.join("packages/sqlite/tests").join(program))
        .arg("-o")
        .arg(&binary)
        .env("YASHY_PATH", &paths)
        .current_dir(&dir)
        .output()
        .expect("the compiler must run");
    assert!(
        build.status.success(),
        "building {program} failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new(&binary)
        .env("YASHY_LEAK_REPORT", "1")
        .current_dir(&dir)
        .output()
        .expect("the SQLite program must run");
    assert!(
        run.status.success(),
        "{program} exited with {:?}:\n{}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&run.stdout),
        expected,
        "unexpected output from {program}"
    );
    assert!(
        String::from_utf8_lossy(&run.stderr).contains("yashy: leak report: 0 live allocations"),
        "{program} leaked:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn sqlite_file_backed_busy_timeout_is_respected() {
    run_sqlite_program("sqlite-busy", "busy.ya", "sqlite-busy-ok\n");
}

#[test]
fn sqlite_statement_cache_reuses_prepared_statements() {
    run_sqlite_program("sqlite-cache", "cache.ya", "sqlite-cache-ok\n");
}

#[test]
fn sqlite_wal_mode_opt_in_persists() {
    run_sqlite_program("sqlite-wal", "wal.ya", "sqlite-wal-ok\n");
}
