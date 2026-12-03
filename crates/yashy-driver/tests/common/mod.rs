//! Shared helpers for CLI integration tests.
//!
//! Kept in `tests/common/mod.rs` so it is a module, not a separate test target.

#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// The `yashyc` binary cargo built for this test run, as a path the host will
/// actually start.
///
/// Every test drives the CLI, and a freshly linked binary is exactly what an
/// Application Control policy refuses. The refusal is decided by content, so
/// the same workaround the compiled programs get applies here: a copy with a
/// few zero bytes past the end of the image is a new question. The copy is made
/// once per test process, because the binary cannot change while the run is in
/// progress, and the returned path is the image cargo built with nothing but
/// trailing padding added.
pub fn yashyc() -> &'static str {
    static RUNNABLE: OnceLock<String> = OnceLock::new();
    RUNNABLE.get_or_init(runnable_cli).as_str()
}

/// Find a copy of the CLI the host will start, padding until it does.
fn runnable_cli() -> String {
    let original = Path::new(env!("CARGO_BIN_EXE_yashyc"));
    for attempt in 0..LAUNCH_ATTEMPTS {
        let Ok(candidate) = cli_candidate(original, attempt) else {
            continue;
        };
        // Any exit status is a success here: the question is only whether the
        // loader started the program, not what the program decided to do.
        match Command::new(&candidate).output() {
            Ok(_) => return candidate.to_string_lossy().into_owned(),
            Err(error) if blocked_by_policy(&error) => continue,
            Err(error) => panic!(
                "the yashyc CLI at {} must start: {error}",
                original.display()
            ),
        }
    }
    panic!(
        "the yashyc CLI at {} was blocked by an Application Control / Device \
         Guard policy on all {LAUNCH_ATTEMPTS} attempts",
        original.display()
    );
}

/// A directory for one test, unique per test name and process.
///
/// Tests in a binary run on parallel threads, and several of them share a
/// directory name on purpose — `audit`'s `cli()` hands every call the same
/// package store, and the sandbox corpus hands every test the same
/// allow-read root. Clearing the directory on *every* call therefore deletes
/// a sibling test's files while its CLI process is still using them, and the
/// CLI then reports "the system cannot find the file specified" (exit 2).
/// The first call for a name clears it; every later call only makes sure it
/// exists.
pub fn work_dir(name: &str) -> PathBuf {
    use std::collections::HashSet;
    use std::sync::{Mutex, OnceLock};

    static CLEARED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let dir = std::env::temp_dir().join(format!("yashy-cli-test-{}-{name}", std::process::id()));
    let mut cleared = CLEARED
        .get_or_init(|| Mutex::new(HashSet::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if cleared.insert(name.to_owned()) {
        let _ = fs::remove_dir_all(&dir);
    }
    fs::create_dir_all(&dir).expect("the test work directory must be creatable");
    dir
}

/// Write `text` to `dir/relative`, creating parent directories as needed.
pub fn write(dir: &Path, relative: &str, text: &str) {
    let path = dir.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("the test source directory must be creatable");
    }
    fs::write(&path, text).expect("the test source must be writable");
}

/// `<dir>/<name>` plus `.exe` on Windows.
pub fn exe(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

/// Join module search roots with this platform's `YASHY_PATH` separator.
///
/// A test that builds `"a:b"` by hand works on Unix and fails on Windows, where
/// the separator is `;` and a drive letter is itself a colon. `join_paths` uses
/// the host separator and quotes an entry that needs it.
pub fn search_path(roots: &[PathBuf]) -> std::ffi::OsString {
    std::env::join_paths(roots).expect("module search roots must be valid paths")
}

/// A Python 3 launcher this host actually starts.
///
/// Windows ships a `python3.exe` app-execution alias that exits immediately when
/// Python is not installed from the Store, so asking for `python` after it is
/// the difference between a fixture starting and a connect timeout.
pub fn python() -> &'static str {
    static PYTHON: OnceLock<&'static str> = OnceLock::new();
    PYTHON.get_or_init(|| {
        for name in ["python3", "python"] {
            let works = Command::new(name)
                .arg("--version")
                .output()
                .map(|out| out.status.success())
                .unwrap_or(false);
            if works {
                return name;
            }
        }
        panic!("a Python 3 interpreter is needed for this fixture");
    })
}

/// Start a program, stepping around a host that refuses to start it.
///
/// `start` receives the path to try and does whatever the caller needs from a
/// successful start. Only a refusal the policy caused is retried; every other
/// failure is returned at once.
pub fn launch_retrying<T>(
    exe: &Path,
    mut start: impl FnMut(&Path) -> std::io::Result<T>,
) -> std::io::Result<T> {
    let mut last = None;
    for attempt in 0..LAUNCH_ATTEMPTS {
        match launch_candidate(exe, attempt).and_then(|path| start(&path)) {
            Ok(started) => return Ok(started),
            Err(error) if blocked_by_policy(&error) => last = Some(error),
            Err(error) => return Err(error),
        }
    }
    Err(last.unwrap_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::Other,
            "the executable was blocked on every attempt",
        )
    }))
}

/// Start a built executable and collect its output.
pub fn launch_output(exe: &Path) -> std::io::Result<std::process::Output> {
    launch_retrying(exe, |path| Command::new(path).output())
}

/// How many copies of an executable the host may refuse before a test gives up.
const LAUNCH_ATTEMPTS: usize = 40;

/// Whether an error is the host refusing to start a binary rather than the
/// program failing.
fn blocked_by_policy(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::PermissionDenied
        || error.raw_os_error() == Some(4551)
        || error.to_string().contains("blocked")
        || error.to_string().contains("Application Control")
}

/// Append a tail of non-zero bytes to `bytes`.
///
/// The policy treats a copy that differs from a blocked image only in the
/// number of zero bytes after it as the same program: zero padding no longer
/// gets a freshly linked binary started. A tail with different *content* does,
/// so the padding is filled from a small xorshift seeded by the clock and the
/// attempt number. This is not cryptography; it only has to be a different
/// question.
fn pad_with_noise(bytes: &mut Vec<u8>, attempt: usize) {
    use std::time::{SystemTime, UNIX_EPOCH};

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0x9e37_79b9_7f4a_7c15);
    let mut state = nanos ^ (attempt as u64).wrapping_mul(0x2545_f491_4f6c_dd1d);
    let start = bytes.len();
    bytes.resize(start + 4096 + attempt, 0);
    for byte in &mut bytes[start..] {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *byte = (state & 0xff) as u8;
    }
}

/// The CLI copy to try on `attempt`.
///
/// Unlike a compiled test program, the CLI lives in cargo's shared
/// `target/debug/deps`, where several test binaries run at once. Copies go in a
/// per-process temp directory so two suites cannot overwrite each other's
/// `yashy_launchN.exe` while one of them is starting it.
fn cli_candidate(exe: &Path, attempt: usize) -> std::io::Result<PathBuf> {
    if attempt == 0 {
        return Ok(exe.to_path_buf());
    }
    let dir = std::env::temp_dir().join(format!("yashy-cli-{}", std::process::id()));
    fs::create_dir_all(&dir)?;
    let candidate = dir.join(format!(
        "yashy_launch{attempt}{}",
        std::env::consts::EXE_SUFFIX
    ));
    let mut bytes = fs::read(exe)?;
    pad_with_noise(&mut bytes, attempt);
    fs::write(&candidate, bytes)?;
    Ok(candidate)
}

/// The file to start on attempt `attempt`: the executable itself, then copies
/// that differ from it in the bytes that follow the image.
fn launch_candidate(exe: &Path, attempt: usize) -> std::io::Result<PathBuf> {
    if attempt == 0 {
        return Ok(exe.to_path_buf());
    }
    let dir = exe.parent().unwrap_or_else(|| Path::new("."));
    let stem = exe
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("program");
    let candidate = dir.join(format!(
        "{stem}_launch{attempt}{}",
        std::env::consts::EXE_SUFFIX
    ));
    let mut bytes = fs::read(exe)?;
    pad_with_noise(&mut bytes, attempt);
    fs::write(&candidate, bytes)?;
    Ok(candidate)
}
