//! Query builder and codec programs for the db package.

mod common;

use std::process::Command;

fn build_and_run(root: &std::path::Path, source: &str, name: &str, expected: &str) {
    let paths = common::search_path(&[
        root.join("crates/yashy-stdlib/yashy"),
        root.join("packages/db/src"),
    ]);
    let dir = common::work_dir(name);
    let binary = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let build = Command::new(common::yashyc())
        .arg("build")
        .arg(root.join(source))
        .arg("-o")
        .arg(&binary)
        .env("YASHY_PATH", &paths)
        .current_dir(root)
        .output()
        .expect("the compiler must run");
    assert!(
        build.status.success(),
        "building {name} failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new(&binary)
        .env("YASHY_LEAK_REPORT", "1")
        .output()
        .expect("the program must run");
    assert!(
        run.status.success(),
        "{name} exited with {:?}:\n{}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert_eq!(
        stdout,
        format!("{expected}\n"),
        "unexpected output: {stdout}"
    );
    assert!(
        String::from_utf8_lossy(&run.stderr).contains("yashy: leak report: 0 live allocations"),
        "{name} leaked:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn query_builder_program_is_parameter_bound() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    build_and_run(
        &root,
        "packages/db/tests/query_test.ya",
        "db-query",
        "query-ok",
    );
    build_and_run(
        &root,
        "crates/yashy-driver/tests/programs/db_query_full.ya",
        "db-query-full",
        "query-full-ok",
    );
}

#[test]
fn codec_program_round_trips_every_field() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    build_and_run(
        &root,
        "crates/yashy-driver/tests/programs/db_codec.ya",
        "db-codec",
        "codec-ok",
    );
}

#[test]
fn migration_and_pool_program_reports_checksums_and_counts() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    build_and_run(
        &root,
        "crates/yashy-driver/tests/programs/db_migrate.ya",
        "db-migrate",
        "migrate-ok",
    );
}

#[test]
fn shop_db_migrate_task_applies_migrations_from_disk() {
    // The shop's `db.migrate` task loads `migrations/*.sql` from disk,
    // records each in schema_migrations with a timestamp, and is a
    // no-op the second time.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let shop = root.join("examples/shop");
    let dir = common::work_dir("shop-migrate-task");
    for (from, to) in [
        ("yashy.toml", "yashy.toml"),
        ("tools/migrate.ya", "tools/migrate.ya"),
        ("migrations/0001_products.sql", "migrations/0001_products.sql"),
    ] {
        let target = dir.join(to);
        std::fs::create_dir_all(target.parent().expect("parent")).expect("mkdir");
        std::fs::copy(shop.join(from), &target).expect("copy shop fixture");
    }
    let paths = common::search_path(&[
        root.join("crates/yashy-stdlib/yashy"),
        root.join("packages/db/src"),
        root.join("packages/sqlite/src"),
    ]);
    let run_task = |args: &[&str]| {
        Command::new(common::yashyc())
            .args(args)
            .current_dir(&dir)
            .env("YASHY_PATH", &paths)
            .output()
            .expect("the CLI must run")
    };
    let listed = run_task(&["task", "--list"]);
    assert!(listed.status.success(), "{}", String::from_utf8_lossy(&listed.stderr));
    assert!(
        String::from_utf8_lossy(&listed.stdout).contains("db.migrate"),
        "{}",
        String::from_utf8_lossy(&listed.stdout)
    );

    let first = run_task(&["task", "db.migrate"]);
    assert!(
        first.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&first.stdout),
        String::from_utf8_lossy(&first.stderr)
    );
    assert!(
        String::from_utf8_lossy(&first.stdout).contains("applied 1 migration(s)"),
        "{}",
        String::from_utf8_lossy(&first.stdout)
    );
    assert!(dir.join("shop.db").is_file(), "the task creates the database");

    let second = run_task(&["task", "db.migrate"]);
    assert!(
        second.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&second.stdout),
        String::from_utf8_lossy(&second.stderr)
    );
    assert!(
        String::from_utf8_lossy(&second.stdout).contains("applied 0 migration(s)"),
        "a second run applies nothing:\n{}",
        String::from_utf8_lossy(&second.stdout)
    );
}
