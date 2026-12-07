//! The crypto package's native dependencies are pinned by exact bytes.
//!
//! `packages/crypto/NATIVE.lock` is the lockfile for the C sources the driver
//! compiles into a program. There is no Cargo or Yashy manifest row for them
//! yet, so this test is the gate: a source edit without a lockfile update is
//! a failure, the same way a stale `yashy.lock` is for a Yashy package.

use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
}

fn bytes(path: &Path) -> Vec<u8> {
    let raw = std::fs::read(path)
        .unwrap_or_else(|error| panic!("{} must be readable: {error}", path.display()));
    // The pin is over the bytes git stores, and git stores text with LF. A
    // Windows checkout may rewrite them to CRLF, so normalise before hashing:
    // the lock must name the same file on every host.
    let mut normalised = Vec::with_capacity(raw.len());
    let mut index = 0;
    while index < raw.len() {
        if raw[index] == b'\r' && raw.get(index + 1) == Some(&b'\n') {
            index += 1;
            continue;
        }
        normalised.push(raw[index]);
        index += 1;
    }
    normalised
}

fn files_for(name: &str) -> Vec<&'static str> {
    match name {
        "monocypher" => vec![
            "native/monocypher.c",
            "native/monocypher.h",
            "native/optional/monocypher-ed25519.c",
            "native/optional/monocypher-ed25519.h",
        ],
        "miniz" => vec!["native/miniz.c"],
        "tiny_sha3" => vec!["native/sha3/sha3.c", "native/sha3/sha3.h", "native/sha3/LICENSE"],
        "zstd" => vec![
            "native/zstd/zstd.c",
            "native/zstd/zstd.h",
            "native/zstd/zstd_errors.h",
        ],
        other => panic!("{other} has no file list in the pin test"),
    }
}

#[test]
fn native_lock_matches_the_compiled_sources() {
    let lock = root().join("packages/crypto/NATIVE.lock");
    let text = std::fs::read_to_string(&lock)
        .unwrap_or_else(|error| panic!("{} must be readable: {error}", lock.display()));
    let mut rows = 0;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (id, pinned) = line
            .split_once('=')
            .unwrap_or_else(|| panic!("malformed pin row: {line}"));
        let (_version, expected) = pinned
            .split_once(':')
            .unwrap_or_else(|| panic!("malformed pin row: {line}"));
        let mut all = Vec::new();
        for relative in files_for(id) {
            all.extend(bytes(&root().join("packages/crypto").join(relative)));
        }
        let actual = yashy_manifest::lock::sha256_hex(&all);
        assert_eq!(actual, expected, "{id}: VENDOR.md and NATIVE.lock disagree");
        rows += 1;
    }
    assert_eq!(rows, 4, "all four native dependencies must be pinned");
}

/// Every file under `packages/tls/native/mbedtls/`, relative to the package
/// root with `/` separators, sorted: the order the lock hash is computed in.
fn tls_vendored_files() -> Vec<String> {
    fn walk(dir: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).expect("a vendored directory must read") {
            let path = entry.expect("a vendored entry").path();
            if path.is_dir() {
                walk(&path, out);
            } else {
                let relative = path
                    .strip_prefix(root().join("packages/tls"))
                    .expect("vendored files live under the package")
                    .to_string_lossy()
                    .replace('\\', "/");
                out.push(relative);
            }
        }
    }
    let mut files = Vec::new();
    walk(&root().join("packages/tls/native/mbedtls"), &mut files);
    files.sort();
    files
}

#[test]
fn tls_native_lock_matches_the_vendored_sources() {
    let lock = root().join("packages/tls/NATIVE.lock");
    let text = std::fs::read_to_string(&lock)
        .unwrap_or_else(|error| panic!("{} must be readable: {error}", lock.display()));
    let mut rows = 0;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (id, pinned) = line
            .split_once('=')
            .unwrap_or_else(|| panic!("malformed pin row: {line}"));
        assert_eq!(id, "mbedtls", "the tls package pins exactly mbedTLS");
        let (_version, expected) = pinned
            .split_once(':')
            .unwrap_or_else(|| panic!("malformed pin row: {line}"));
        let mut all = Vec::new();
        for relative in tls_vendored_files() {
            all.extend(bytes(&root().join("packages/tls").join(relative)));
        }
        let actual = yashy_manifest::lock::sha256_hex(&all);
        assert_eq!(actual, expected, "{id}: VENDOR.md and NATIVE.lock disagree");
        rows += 1;
    }
    assert_eq!(
        rows, 1,
        "the tls package must pin its one native dependency"
    );
}

#[test]
fn tls_vendored_sources_are_referenced_by_link_clauses() {
    let module = root().join("packages/tls/src/tls.ya");
    let text = std::fs::read_to_string(&module).expect("the tls module must be readable");
    for needle in ["native/yashy_tls_shim.c", "native/mbedtls/library/*.c"] {
        assert!(text.contains(needle), "no link clause for {needle}");
    }
    let manifest = root().join("packages/tls/yashy.toml");
    let text = std::fs::read_to_string(&manifest).expect("the tls manifest must be readable");
    assert!(
        text.contains("native/mbedtls/include"),
        "the manifest must carry the vendored include path"
    );
}

/// The libpq headers `packages/postgres` compiles against, in pin order.
const POSTGRES_HEADERS: [&str; 2] = ["native/include/libpq-fe.h", "native/include/postgres_ext.h"];

#[test]
fn postgres_native_lock_matches_the_vendored_headers() {
    let lock = root().join("packages/postgres/NATIVE.lock");
    let text = std::fs::read_to_string(&lock)
        .unwrap_or_else(|error| panic!("{} must be readable: {error}", lock.display()));
    let mut rows = 0;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (id, pinned) = line
            .split_once('=')
            .unwrap_or_else(|| panic!("malformed pin row: {line}"));
        assert_eq!(id, "libpq-headers");
        let (_version, expected) = pinned
            .split_once(':')
            .unwrap_or_else(|| panic!("malformed pin row: {line}"));
        let mut all = Vec::new();
        for relative in POSTGRES_HEADERS {
            all.extend(bytes(&root().join("packages/postgres").join(relative)));
        }
        let actual = yashy_manifest::lock::sha256_hex(&all);
        assert_eq!(
            actual, expected,
            "libpq-headers: VENDOR.md and NATIVE.lock disagree"
        );
        rows += 1;
    }
    assert_eq!(rows, 1);
}

#[test]
fn postgres_shim_links_through_the_native_table() {
    let module = root().join("packages/postgres/src/postgres.ya");
    let text = std::fs::read_to_string(&module).expect("the postgres module must be readable");
    assert!(
        text.contains("native/yashy_pg_shim.c"),
        "the module must link its shim"
    );
    let manifest = root().join("packages/postgres/yashy.toml");
    let text = std::fs::read_to_string(&manifest).expect("the postgres manifest must be readable");
    for needle in [
        "native/include",
        "${YASHY_POSTGRES_HOME}/lib",
        "libs = [\"pq\"]",
    ] {
        assert!(text.contains(needle), "the manifest must name {needle}");
    }
}

/// The MariaDB Connector/C headers `packages/mysql` compiles against, in the
/// order the pin hashes them: every `.h` under `native/include`, by name.
fn mysql_headers() -> Vec<String> {
    let dir = root().join("packages/mysql/native/include");
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap_or_else(|error| panic!("{} must be readable: {error}", dir.display()))
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().to_string_lossy().into_owned();
            name.ends_with(".h").then_some(name)
        })
        .collect();
    names.sort();
    assert!(
        !names.is_empty(),
        "the mysql package must vendor its headers"
    );
    names
        .into_iter()
        .map(|name| format!("native/include/{name}"))
        .collect()
}

#[test]
fn mysql_native_lock_matches_the_vendored_headers() {
    let lock = root().join("packages/mysql/NATIVE.lock");
    let text = std::fs::read_to_string(&lock)
        .unwrap_or_else(|error| panic!("{} must be readable: {error}", lock.display()));
    let mut rows = 0;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (id, pinned) = line
            .split_once('=')
            .unwrap_or_else(|| panic!("malformed pin row: {line}"));
        assert_eq!(id, "mariadb-headers");
        let (_version, expected) = pinned
            .split_once(':')
            .unwrap_or_else(|| panic!("malformed pin row: {line}"));
        let mut all = Vec::new();
        for relative in mysql_headers() {
            all.extend(bytes(&root().join("packages/mysql").join(relative)));
        }
        let actual = yashy_manifest::lock::sha256_hex(&all);
        assert_eq!(
            actual, expected,
            "mariadb-headers: VENDOR.md and NATIVE.lock disagree"
        );
        rows += 1;
    }
    assert_eq!(rows, 1);
}

#[test]
fn mysql_shim_links_through_the_native_table() {
    let module = root().join("packages/mysql/src/mysql.ya");
    let text = std::fs::read_to_string(&module).expect("the mysql module must be readable");
    assert!(
        text.contains("native/yashy_my_shim.c"),
        "the module must link its shim"
    );
    let manifest = root().join("packages/mysql/yashy.toml");
    let text = std::fs::read_to_string(&manifest).expect("the mysql manifest must be readable");
    for needle in [
        "native/include",
        "${YASHY_MARIADB_HOME}/lib",
        "libs = [\"mariadb\"]",
    ] {
        assert!(text.contains(needle), "the manifest must name {needle}");
    }
}

#[test]
fn every_pinned_source_is_referenced_by_a_link_clause() {
    let module = root().join("crates/yashy-stdlib/yashy/crypto.ya");
    let text = std::fs::read_to_string(&module).expect("the crypto module must be readable");
    for needle in [
        "native/yashy_crypto_shim.c",
        "native/monocypher.c",
        "native/optional/monocypher-ed25519.c",
        "native/miniz.c",
        "native/sha3/sha3.c",
        "native/zstd/zstd.c",
    ] {
        assert!(text.contains(needle), "no link clause for {needle}");
    }
}
