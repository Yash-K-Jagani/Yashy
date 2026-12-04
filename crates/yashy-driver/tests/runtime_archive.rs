//! The runtime archive: a default build links the runtime the compiler was
//! built with, and `--runtime-source` remains the development path with the
//! same behaviour.
//!
//! The two modes are told apart by what they leave in a private cache: the
//! archive mode writes the embedded archive and compiles no C, while source
//! mode compiles the eight runtime translation units and never writes the
//! archive.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const PROGRAM: &str = "fn main() {\n    print(\"runtime archive\");\n}\n";

fn build(dir: &Path, cache: &Path, out: &str, source_mode: bool) -> Output {
    let mut command = Command::new(common::yashyc());
    command
        .arg("build")
        .arg(dir.join("main.ya"))
        .arg("-o")
        .arg(dir.join(out))
        .env("YASHY_CACHE_DIR", cache);
    if source_mode {
        command.arg("--runtime-source");
    }
    command.output().expect("the compiler must run")
}

fn run(path: &Path) -> (String, String) {
    let output = Command::new(path)
        .env("YASHY_LEAK_REPORT", "1")
        .output()
        .expect("the program must run");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn entries(cache: &Path) -> Vec<PathBuf> {
    fs::read_dir(cache)
        .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default()
}

fn bundled_archive(cache: &Path) -> Option<PathBuf> {
    entries(cache).into_iter().find(|path| {
        path.file_name()
            .map(|name| name.to_string_lossy().starts_with("runtime-bundled-"))
            .unwrap_or(false)
    })
}

fn compiled_runtime(cache: &Path) -> bool {
    entries(cache).into_iter().any(|path| {
        path.file_name()
            .map(|name| {
                let name = name.to_string_lossy();
                name.starts_with("yashy-runtime-") && name.ends_with(".o")
            })
            .unwrap_or(false)
    })
}

#[test]
fn the_default_build_links_the_embedded_archive_and_source_mode_compiles_c() {
    let dir = common::work_dir("runtime-archive");
    common::write(&dir, "main.ya", PROGRAM);
    let archive_cache = dir.join("cache-archive");
    let source_cache = dir.join("cache-source");

    let bundled = build(&dir, &archive_cache, "bundled.exe", false);
    assert!(
        bundled.status.success(),
        "the default build must succeed:\n{}",
        String::from_utf8_lossy(&bundled.stderr)
    );
    assert!(
        bundled_archive(&archive_cache).is_some(),
        "the default build must write the embedded archive into the cache"
    );
    assert!(
        !compiled_runtime(&archive_cache),
        "the default build must not compile the runtime C sources"
    );

    let source = build(&dir, &source_cache, "source.exe", true);
    assert!(
        source.status.success(),
        "`--runtime-source` must succeed:\n{}",
        String::from_utf8_lossy(&source.stderr)
    );
    assert!(
        compiled_runtime(&source_cache),
        "`--runtime-source` must compile the runtime C sources"
    );
    assert!(
        bundled_archive(&source_cache).is_none(),
        "`--runtime-source` must not link the embedded archive"
    );

    let (from_archive, archive_stderr) = run(&dir.join("bundled.exe"));
    let (from_source, source_stderr) = run(&dir.join("source.exe"));
    assert_eq!(from_archive, from_source, "the two modes must agree");
    assert!(from_archive.contains("runtime archive"), "{from_archive}");
    for stderr in [archive_stderr, source_stderr] {
        assert!(
            stderr.contains("yashy: leak report: 0 live allocations"),
            "{stderr}"
        );
    }
}

#[test]
fn doctor_reports_the_runtime_archive_and_its_hash() {
    let output = Command::new(common::yashyc())
        .args(["doctor", "--json"])
        .output()
        .expect("the compiler must run");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("\"runtime\""), "{text}");
    assert!(text.contains("\"mode\": \"bundled\""), "{text}");
    let hash = text
        .split("\"sha256\": \"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap_or_default();
    assert_eq!(
        hash.len(),
        64,
        "the archive hash must be a SHA-256:\n{text}"
    );
    assert!(
        hash.chars().all(|c| c.is_ascii_hexdigit()),
        "the archive hash must be hex:\n{text}"
    );
}
