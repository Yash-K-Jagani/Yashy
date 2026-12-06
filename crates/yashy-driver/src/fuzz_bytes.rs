//! `yashyc fuzz --run-bytes`: seeded byte campaigns over a `[]char -> void`
//! target, run out of process.
//!
//! The string campaign (`--run`) calls its target in-process, which a
//! crashing or hanging target makes impossible to survive. A byte target
//! has no verdict to return — `pub fn fuzz_target([]char data)` either
//! comes back or it does not — so the finding *is* the fault: a nonzero
//! exit (panic, abort) or a timeout. Each input therefore runs in its own
//! harness process under a wall-clock budget, and the first fault stops
//! the campaign with a record beside the usual findings directory:
//! `seed=`, `iteration=`, the input as hex, and `crash=exit|timeout`.
//! `--replay` rebuilds the harness and reruns the recorded input once.
//!
//! Inputs travel to the harness as hex on stdin (arbitrary bytes cannot
//! ride a text string), and generation is a seeded SplitMix64 stream in
//! this module, so a seed plus an iteration count reproduces every input.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::mutate_run::run_with_timeout;

/// Campaign knobs for one byte run.
#[derive(Clone, Debug)]
pub struct BytesOptions {
    pub seed: i64,
    pub iterations: usize,
    pub timeout: Duration,
    /// Where the finding record goes; `None` is the hashed default under
    /// `fuzz/findings/` beside the working directory.
    pub findings: Option<PathBuf>,
}

/// What a byte campaign came back with.
#[derive(Clone, Debug)]
pub enum BytesOutcome {
    Clean,
    Finding { path: PathBuf, record: String },
}

/// One recorded byte finding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ByteRecord {
    pub seed: i64,
    pub iteration: usize,
    pub input_hex: String,
    pub crash: String,
}

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// The seeded input stream: `iterations` inputs of 1..=64 bytes each.
pub fn byte_inputs(seed: i64, iterations: usize) -> Vec<Vec<u8>> {
    let mut state = seed as u64;
    (0..iterations)
        .map(|_| {
            let length = 1 + (splitmix64(&mut state) % 64) as usize;
            (0..length)
                .map(|_| (splitmix64(&mut state) & 0xFF) as u8)
                .collect()
        })
        .collect()
}

/// Lowercase hex, the stdin and record spelling of one input.
pub fn hex_of(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// The finding record text.
pub fn record_text(seed: i64, iteration: usize, input_hex: &str, crash: &str) -> String {
    format!("seed={seed}\niteration={iteration}\ninput={input_hex}\ncrash={crash}\n")
}

/// Parse a finding record back. `input=` is required; the rest default.
pub fn parse_record(text: &str) -> Option<ByteRecord> {
    let mut record = ByteRecord {
        seed: 0,
        iteration: 0,
        input_hex: String::new(),
        crash: String::new(),
    };
    let mut have_input = false;
    for token in text.split_whitespace() {
        if let Some(value) = token.strip_prefix("seed=") {
            record.seed = value.parse().ok()?;
        } else if let Some(value) = token.strip_prefix("iteration=") {
            record.iteration = value.parse().ok()?;
        } else if let Some(value) = token.strip_prefix("input=") {
            record.input_hex = value.to_string();
            have_input = true;
        } else if let Some(value) = token.strip_prefix("crash=") {
            record.crash = value.to_string();
        }
    }
    have_input.then_some(record)
}

const HARNESS: &str = "\
import io;
import text;
import target;

fn main() {
    const raw = io.read_all();
    if let Ok(hex) = raw {
        if let Ok(bytes) = text.hex_decode(hex) {
            target.fuzz_target(bytes);
        }
    }
}
";

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Copy the target in as module `target`, write the harness, build it once.
/// Returns the harness binary.
fn build_harness(target: &Path, dir: &Path) -> Result<PathBuf, String> {
    let app_dir = dir.join("app");
    let target_dir = dir.join("targetsrc");
    std::fs::create_dir_all(&app_dir)
        .map_err(|error| format!("cannot create {}: {error}", app_dir.display()))?;
    std::fs::create_dir_all(&target_dir)
        .map_err(|error| format!("cannot create {}: {error}", target_dir.display()))?;
    let source = std::fs::read_to_string(target)
        .map_err(|error| format!("cannot read {}: {error}", target.display()))?;
    std::fs::write(target_dir.join("target.ya"), &source)
        .map_err(|error| format!("cannot write the target copy: {error}"))?;
    std::fs::write(app_dir.join("main.ya"), HARNESS)
        .map_err(|error| format!("cannot write the harness: {error}"))?;

    let compiler = std::env::current_exe()
        .map_err(|error| format!("cannot locate the yashyc binary: {error}"))?;
    let root = workspace_root();
    let parent = target
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let separator = if cfg!(windows) { ";" } else { ":" };
    let paths = [
        target_dir.display().to_string(),
        parent.display().to_string(),
        root.join("crates/yashy-stdlib/yashy").display().to_string(),
    ]
    .join(separator);
    let binary = dir.join(format!("program{}", std::env::consts::EXE_SUFFIX));
    let build = Command::new(&compiler)
        .arg("build")
        .arg(app_dir.join("main.ya"))
        .arg("-o")
        .arg(&binary)
        .env("YASHY_PATH", &paths)
        .current_dir(&root)
        .output()
        .map_err(|error| format!("cannot run the compiler: {error}"))?;
    if !build.status.success() {
        return Err(format!(
            "the byte-target harness does not build:\n{}",
            String::from_utf8_lossy(&build.stderr)
        ));
    }
    Ok(binary)
}

/// Run one input; `Some(kind)` is the crash kind when the run faults.
fn run_once(
    binary: &Path,
    input_hex: &str,
    timeout: Duration,
) -> Result<Option<&'static str>, String> {
    let mut command = Command::new(binary);
    let outcome = run_with_timeout(&mut command, timeout, Some(input_hex.as_bytes()))?;
    if outcome.timed_out {
        Ok(Some("timeout"))
    } else if outcome.status.is_some_and(|status| status.success()) {
        Ok(None)
    } else {
        Ok(Some("exit"))
    }
}

/// Run the campaign. The harness builds once; every input is its own
/// process under `options.timeout`, and the first fault wins.
pub fn run_campaign(target: &Path, options: &BytesOptions) -> Result<BytesOutcome, String> {
    let dir = std::env::temp_dir().join(format!("yashy-fuzz-bytes-{}", std::process::id()));
    let result = run_campaign_in(target, options, &dir);
    let _ = std::fs::remove_dir_all(&dir);
    result
}

fn run_campaign_in(
    target: &Path,
    options: &BytesOptions,
    dir: &Path,
) -> Result<BytesOutcome, String> {
    let binary = build_harness(target, dir)?;
    for (iteration, input) in byte_inputs(options.seed, options.iterations)
        .into_iter()
        .enumerate()
    {
        let hex = hex_of(&input);
        if let Some(crash) = run_once(&binary, &hex, options.timeout)? {
            let record = record_text(options.seed, iteration, &hex, crash);
            let path = match &options.findings {
                Some(path) => path.clone(),
                None => {
                    let findings_dir = PathBuf::from("fuzz/findings");
                    std::fs::create_dir_all(&findings_dir).map_err(|error| {
                        format!("cannot create {}: {error}", findings_dir.display())
                    })?;
                    let hash = crate::record::program_hash(&record);
                    findings_dir.join(format!("{hash}.bin"))
                }
            };
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            std::fs::write(&path, &record)
                .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
            return Ok(BytesOutcome::Finding { path, record });
        }
    }
    Ok(BytesOutcome::Clean)
}

/// Rerun one recorded input. `Ok(true)` means the fault reproduced.
pub fn replay(target: &Path, record: &ByteRecord, timeout: Duration) -> Result<bool, String> {
    let dir = std::env::temp_dir().join(format!("yashy-fuzz-replay-{}", std::process::id()));
    let result = replay_in(target, record, timeout, &dir);
    let _ = std::fs::remove_dir_all(&dir);
    result
}

fn replay_in(
    target: &Path,
    record: &ByteRecord,
    timeout: Duration,
    dir: &Path,
) -> Result<bool, String> {
    let binary = build_harness(target, dir)?;
    Ok(run_once(&binary, &record.input_hex, timeout)?.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inputs_are_seeded_and_bounded() {
        let first = byte_inputs(7, 8);
        assert_eq!(
            first,
            byte_inputs(7, 8),
            "the same seed must redraw the same stream"
        );
        assert_ne!(
            first,
            byte_inputs(8, 8),
            "a different seed is a different stream"
        );
        assert!(
            first
                .iter()
                .all(|input| !input.is_empty() && input.len() <= 64),
            "lengths stay in 1..=64: {first:?}"
        );
    }

    #[test]
    fn hex_and_records_round_trip() {
        assert_eq!(hex_of(&[0x00, 0x0f, 0xAB, 0xFF]), "000fabff");
        let text = record_text(11, 3, "deadbeef", "exit");
        let parsed = parse_record(&text).expect("the record must parse");
        assert_eq!(parsed.seed, 11);
        assert_eq!(parsed.iteration, 3);
        assert_eq!(parsed.input_hex, "deadbeef");
        assert_eq!(parsed.crash, "exit");
        assert!(parse_record("seed=1\n").is_none(), "input is required");
    }
}
