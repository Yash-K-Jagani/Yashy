//! The read-through remote cache, end to end.
//!
//! A `cache serve` process on loopback seeds itself from the first
//! build; a second build with a fresh local cache fetches the entry
//! instead of emitting, and links a byte-identical binary. Corrupting
//! the served bytes turns the fetch into a normal local build — the
//! remote is an optimization and never a requirement.

mod common;

use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn free_port() -> u16 {
    TcpListener::bind(("127.0.0.1", 0))
        .expect("bind an ephemeral port")
        .local_addr()
        .expect("the bound port")
        .port()
}

fn wait_up(port: u16) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return;
        }
        assert!(Instant::now() < deadline, "the cache server never came up");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn build(source: &Path, cache_dir: &Path, remote: &str, out: &Path) -> Vec<u8> {
    let mut command = Command::new(common::yashyc());
    command
        .args(["build", "--reproducible"])
        .arg(&format!("--cache-remote={remote}"))
        .arg(source)
        .arg("-o")
        .arg(out)
        .env("YASHY_CACHE_DIR", cache_dir);
    let output = command.output().expect("the yashyc CLI must run");
    assert!(
        output.status.success(),
        "build failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    std::fs::read(out).expect("the built binary")
}

fn entry_dirs(root: &Path) -> Vec<PathBuf> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(root)
        .expect("the store root")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    entries.sort();
    entries
}

#[test]
fn a_remote_hit_links_the_cleancut_binary_and_corruption_falls_back() {
    let dir = common::work_dir("remote-cache");
    let source = dir.join("main.ya");
    common::write(&dir, "main.ya", "fn main() { print(41); }\n");

    let server_root = dir.join("server-store");
    let port = free_port();
    let mut server: Child = Command::new(common::yashyc())
        .args(["cache", "serve"])
        .arg(&server_root)
        .arg(port.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the cache server must start");
    let remote = format!("http://127.0.0.1:{port}");

    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        wait_up(port);

        // Every build writes the same output basename in its own
        // directory: Mach-O embeds the output file name in the binary,
        // so differently-named outputs differ by that name alone and
        // the byte comparison below would measure the name, not the
        // cache.
        for sub in ["a", "b", "c"] {
            std::fs::create_dir_all(dir.join(sub)).expect("the output directory");
        }

        // First build: local miss, local emit, remote receives the entry.
        let first = build(
            &source,
            &dir.join("cache-a"),
            &remote,
            &dir.join("a").join("prog.exe"),
        );
        let served = entry_dirs(&server_root);
        assert_eq!(served.len(), 1, "one entry must reach the server");

        // Second build, fresh local cache: the entry comes from the
        // remote, is seeded locally, and links the identical binary.
        let second = build(
            &source,
            &dir.join("cache-b"),
            &remote,
            &dir.join("b").join("prog.exe"),
        );
        assert_eq!(first, second, "a remote hit must link the identical binary");
        assert_eq!(
            entry_dirs(&dir.join("cache-b").join("ir")).len(),
            1,
            "the fetched entry must seed the local store"
        );

        // Corrupt the served IR: the checksum no longer matches, the
        // fetch is a miss, and the build still succeeds byte-identically.
        let ir = served[0].join("ir.ll");
        let mut corrupted = std::fs::read(&ir).expect("the served ir");
        corrupted.extend_from_slice(b"junk");
        std::fs::write(&ir, &corrupted).expect("corrupt the served entry");
        let third = build(
            &source,
            &dir.join("cache-c"),
            &remote,
            &dir.join("c").join("prog.exe"),
        );
        assert_eq!(first, third, "a corrupt remote entry must fall back");

        // And the fetched-and-run binary still answers.
        let output = Command::new(dir.join("b").join("prog.exe"))
            .output()
            .expect("the fetched binary must run");
        assert_eq!(String::from_utf8_lossy(&output.stdout), "41\n");
    }));

    let _ = server.kill();
    let _ = server.wait();
    if let Err(payload) = outcome {
        std::panic::resume_unwind(payload);
    }
}
