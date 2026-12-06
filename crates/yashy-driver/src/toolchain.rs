//! Finding the LLVM toolchain that turns our IR text into native code.

use std::env;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// Environment variable that overrides the `llc` lookup entirely.
pub const LLC_ENV_VAR: &str = "YASHY_LLC";

/// Environment variable that names the archiver `--emit=staticlib` uses.
pub const AR_ENV_VAR: &str = "YASHY_AR";

/// An archiver located for `--emit=staticlib`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Archiver {
    /// `llvm-ar`, GNU `ar` or BSD `ar`: `ar rcs <out> <objects...>`.
    Ar(PathBuf),
    /// MSVC `lib`: `lib /OUT:<out> <objects...>`.
    Lib(PathBuf),
}

/// Locates the archiver for a static library.
///
/// `llvm-ar` comes first because it is the one that travels with the LLVM the
/// compiler already needs and writes both GNU archives and MSVC `.lib` files.
/// GNU `ar` is the usual fallback on Linux and the BSD one on macOS; MSVC `lib`
/// is the last resort on a Windows install with no LLVM tools on `PATH`.
pub(crate) fn find_archiver() -> Option<Archiver> {
    if let Some(value) = env::var_os(AR_ENV_VAR) {
        let path = PathBuf::from(value);
        if is_usable(&path) {
            return Some(classify_archiver(path));
        }
    }
    for name in ["llvm-ar", "ar", "lib"] {
        if let Some(path) = which(name) {
            return Some(classify_archiver(path));
        }
    }
    None
}

/// MSVC's archiver is the one that spells its arguments differently, so the
/// decision is made once here rather than at the call site.
fn classify_archiver(path: PathBuf) -> Archiver {
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default();
    if stem.eq_ignore_ascii_case("lib") {
        Archiver::Lib(path)
    } else {
        Archiver::Ar(path)
    }
}

/// The binaries we know how to drive, in preference order.
///
/// `clang` comes first because the pipeline's single invocation compiles the C
/// runtime sources, assembles the IR, and links an executable; only a C driver
/// can do that. `llc` turns IR into an object and nothing else, so a machine
/// that has both must not hand the link line to `llc`. It stays a candidate so
/// `check` and `--emit-ir` still work on a machine with `llc` and no `clang`,
/// and so the "no toolchain" message can name both.
const CANDIDATES: [&str; 2] = ["clang", "llc"];

/// A located LLVM toolchain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toolchain {
    /// Path to the selected executable.
    ///
    /// The field is named for `llc`, the original backend, and is kept for the
    /// public surface's sake; it now usually holds `clang`. Read
    /// [`Toolchain::found`] to know which candidate this is.
    pub llc: PathBuf,

    /// Which candidate was selected: `"llc"` or `"clang"`.
    ///
    /// Callers must not infer this from `llc`'s file name: `YASHY_LLC` may
    /// legitimately point at something called anything at all.
    pub found: &'static str,

    /// The `llc` executable beside the selected tool, when one exists.
    ///
    /// `clang` stays the link driver (it compiles the C runtime sources
    /// and resolves the platform libraries), but object emission can go
    /// through `llc` directly: per-module IR becomes an object with
    /// `llc -filetype=obj` instead of a `clang -c` invocation. `None`
    /// when no `llc` sits beside the selected tool, on `PATH`, or at
    /// `$YASHY_LLC`.
    pub llc_tool: Option<PathBuf>,

    /// The linker to use, detected once per run.
    pub linker: Linker,
}

/// The linker used to link the final binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Linker {
    Mold,
    Lld,
    System,
}

/// Locates the LLVM toolchain, honouring `YASHY_LLC` and then `PATH`.
///
/// The error message names every location that was tried, so a user with no
/// LLVM installed is told what to install rather than just "not found".
pub fn detect() -> Result<Toolchain, String> {
    detect_with(probe_environment)
}

/// Probe which linker clang supports, in preference order mold > lld > system.
pub fn detect_linker(clang: &std::path::Path) -> Linker {
    for flag in ["-fuse-ld=mold", "-fuse-ld=lld"] {
        let tmp = std::env::temp_dir().join("yashy-linker-probe.c");
        let _ = std::fs::write(&tmp, "int main(){return 0;}\n");
        let out = std::env::temp_dir().join("yashy-linker-probe");
        let status = std::process::Command::new(clang)
            .arg(flag)
            .arg(&tmp)
            .arg("-o")
            .arg(&out)
            .stderr(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .status();
        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_file(&out);
        if status.map(|s| s.success()).unwrap_or(false) {
            return if flag == "-fuse-ld=mold" {
                Linker::Mold
            } else {
                Linker::Lld
            };
        }
    }
    Linker::System
}

/// `detect`, with the "where could this binary be?" question handed to `probe`.
///
/// The probe is generic rather than `&dyn Fn` so that a closure literal can be
/// passed straight in; `&closure` satisfies the same bound. Tests drive this
/// with a probe that answers from a table instead of the real filesystem, so
/// they never depend on what is installed on the machine running them. A
/// candidate path is only accepted if it really is a file: a probe that hands
/// back a stale or bogus path still produces the failure path rather than a
/// toolchain that cannot be run.
pub fn detect_with<F>(probe: F) -> Result<Toolchain, String>
where
    F: Fn(&str) -> Option<PathBuf>,
{
    let mut tried: Vec<String> = Vec::with_capacity(CANDIDATES.len());

    for name in CANDIDATES {
        match probe(name) {
            Some(path) if path.is_file() => {
                let linker = detect_linker(&path);
                // The object emitter beside the selected tool: the tool
                // itself when `llc` was selected, else a sibling `llc`,
                // else whatever the probe answers for `llc` (which, on
                // the real probe, honours `$YASHY_LLC` first).
                let llc_tool = if name == "llc" {
                    Some(path.clone())
                } else {
                    let sibling = path
                        .parent()
                        .map(|parent| parent.join(exe_name("llc")))
                        .filter(|candidate| candidate.is_file());
                    sibling.or_else(|| probe("llc").filter(|candidate| candidate.is_file()))
                };
                return Ok(Toolchain {
                    llc: path,
                    found: name,
                    linker,
                    llc_tool,
                });
            }
            Some(path) => {
                tried.push(format!(
                    "{name} at {} (not an existing file)",
                    path.display()
                ));
            }
            None => tried.push(format!("{name} (no candidate found)")),
        }
    }

    Err(format!(
        "no LLVM toolchain found: Yashy needs `clang` to compile the runtime and link a binary. \
         Set {LLC_ENV_VAR} to the executable, or put it on PATH. {} Tried: {}",
        install_hint(),
        tried.join("; ")
    ))
}

/// How to get an LLVM toolchain on this platform.
///
/// A "not found" message that does not say what to install leaves the user to
/// guess, which is the difference between a two-minute fix and giving up. On
/// Linux the answer depends on the distribution, so `/etc/os-release` is read
/// at runtime rather than compiling in one package manager.
pub fn install_hint() -> String {
    if cfg!(windows) {
        "Install it with `winget install LLVM.LLVM`.".to_string()
    } else if cfg!(target_os = "macos") {
        "Install it with `brew install llvm`.".to_string()
    } else {
        let os_release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
        install_hint_for(&os_release).to_string()
    }
}

/// The Linux half of [`install_hint`], split out so tests can drive every
/// distribution without depending on the machine running them.
fn install_hint_for(os_release: &str) -> &'static str {
    let id = field(os_release, "ID")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let like = field(os_release, "ID_LIKE")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let combined = format!("{id} {like}");

    if combined.contains("ubuntu") || combined.contains("debian") {
        "Install it with `sudo apt install clang llvm`."
    } else if combined.contains("fedora")
        || combined.contains("rhel")
        || combined.contains("centos")
    {
        "Install it with `sudo dnf install clang llvm`."
    } else if combined.contains("arch") {
        "Install it with `sudo pacman -S clang llvm`."
    } else {
        "Install clang and LLVM with your package manager."
    }
}

/// One `KEY=value` field from an os-release file, with the quotes removed.
fn field<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().find_map(|line| {
        let (name, value) = line.split_once('=')?;
        if name.trim() == key {
            Some(value.trim().trim_matches('"'))
        } else {
            None
        }
    })
}

/// The real probe: `YASHY_LLC` first for `llc`, then every directory on `PATH`.
///
/// Both inputs are threaded in as parameters so tests can drive the precedence
/// rules without touching the process environment.
fn probe_environment(name: &str) -> Option<PathBuf> {
    let env_value = env::var_os(LLC_ENV_VAR);
    probe_environment_with(name, env_value.as_deref(), &which)
}

/// The body of [`probe_environment`], with its two environment reads injected.
///
/// A `YASHY_LLC` that does not point at a real file is ignored rather than
/// fatal: the search continues with `which(name)` for the *same* candidate, so
/// a stale override degrades to the `PATH` lookup instead of skipping `llc`.
fn probe_environment_with(
    name: &str,
    env_value: Option<&OsStr>,
    which: &dyn Fn(&str) -> Option<PathBuf>,
) -> Option<PathBuf> {
    if name == "llc" {
        if let Some(from_env) = llc_from_env_value(env_value) {
            if from_env.is_file() {
                return Some(from_env);
            }
        }
    }
    which(name)
}

/// Interprets an `YASHY_LLC` value, which may name either the executable or its
/// directory.
///
/// An empty or whitespace-only value is treated as unset, so `YASHY_LLC=` does
/// not silently break the lookup. Returns `None` when there is nothing to use;
/// whether the result actually exists is the caller's decision.
fn llc_from_env_value(raw: Option<&OsStr>) -> Option<PathBuf> {
    let raw = raw?;
    let trimmed = raw.to_string_lossy().trim().to_string();
    if trimmed.is_empty() {
        return None;
    }
    let path = PathBuf::from(trimmed);
    Some(if path.is_dir() {
        path.join(exe_name("llc"))
    } else {
        path
    })
}

/// Looks `name` up in every directory on `PATH`.
///
/// `PATH` is environment-derived, so a malformed or absent `PATH` yields
/// `None` rather than a panic.
fn which(name: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    env::split_paths(&path_var)
        .map(|dir| dir.join(exe_name(name)))
        .find(|candidate| is_usable(candidate))
}

/// The file name to look for: `llc` on Unix, `llc.exe` on Windows.
fn exe_name(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

fn is_usable(path: &Path) -> bool {
    path.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A path guaranteed to exist and to be a *file*, so these tests never
    /// depend on what happens to be installed on the machine.
    ///
    /// The existence check is not paranoia for its own sake: a stand-in path
    /// that silently stops existing turns every ordering assertion into a
    /// no-op, because `detect_with` would reject the phantom and fall through
    /// to the other candidate anyway.
    fn an_existing_file() -> PathBuf {
        existing_fixture("Cargo.toml")
    }

    /// A second, distinct existing file, so a per-name table can tell the two
    /// candidates apart.
    fn another_existing_file() -> PathBuf {
        existing_fixture("src/main.rs")
    }

    fn existing_fixture(relative: &str) -> PathBuf {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(relative);
        assert!(
            path.is_file(),
            "test fixture {} must exist, or this test proves nothing",
            path.display()
        );
        path
    }

    /// A path guaranteed not to exist.
    fn a_missing_file() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("no-such-file-yashy-test")
    }

    #[test]
    fn clang_wins_when_both_candidates_resolve() {
        // Distinct existing paths per name, and the assertion names the exact
        // path, so reversing CANDIDATES makes this fail rather than pass.
        let llc = an_existing_file();
        let clang = another_existing_file();
        assert_ne!(llc, clang, "the two stand-ins must be distinguishable");

        let toolchain = detect_with(|name| match name {
            "llc" => Some(llc.clone()),
            "clang" => Some(clang.clone()),
            other => panic!("unexpected candidate probed: {other}"),
        });

        let toolchain = match toolchain {
            Ok(toolchain) => toolchain,
            Err(message) => panic!("both candidates resolve, so this must succeed: {message}"),
        };
        assert_eq!(
            toolchain.llc, clang,
            "clang must win: the link line needs a C driver"
        );
        assert_eq!(toolchain.found, "clang");
    }

    #[test]
    fn clang_is_used_when_llc_is_absent() {
        let clang = an_existing_file();

        let toolchain = detect_with(|name| match name {
            "clang" => Some(clang.clone()),
            _ => None,
        });

        let toolchain = match toolchain {
            Ok(toolchain) => toolchain,
            Err(message) => panic!("clang resolves, so this must succeed: {message}"),
        };
        assert_eq!(toolchain.llc, clang);
        assert_eq!(toolchain.found, "clang");
    }

    #[test]
    fn a_candidate_that_is_not_a_file_is_rejected() {
        // Same shape as the brief's integration test: the probe answers, but
        // the answer is a path to nothing.
        let result = detect_with(|name| match name {
            "llc" => Some(a_missing_file()),
            _ => None,
        });
        assert!(result.is_err(), "a nonexistent path must not be accepted");
    }

    #[test]
    fn error_names_every_candidate() {
        let err = match detect_with(|_name| None) {
            Ok(toolchain) => panic!("no candidate resolves, yet found {:?}", toolchain.found),
            Err(message) => message,
        };
        assert!(err.contains("llc"), "{err}");
        assert!(err.contains("clang"), "{err}");
    }

    #[test]
    fn env_override_wins_over_the_path_lookup() {
        let from_env = an_existing_file();
        let from_path = another_existing_file();
        let which_never_called = |_name: &str| -> Option<PathBuf> { None };

        let probe = probe_environment_with("llc", Some(from_env.as_os_str()), &which_never_called);
        assert_eq!(probe, Some(from_env.clone()));

        // The same override must be ignored for clang: it names llc only.
        let probe =
            probe_environment_with("clang", Some(from_path.as_os_str()), &which_never_called);
        assert_eq!(probe, None, "YASHY_LLC must not hijack the clang lookup");
    }

    #[test]
    fn a_stale_env_override_falls_back_to_the_path_lookup_for_llc() {
        // The bug this pins: a bad YASHY_LLC used to make the search move on to
        // the *next candidate name*, silently handing back clang.
        let path_llc = an_existing_file();
        let which_returns_llc = |name: &str| match name {
            "llc" => Some(path_llc.clone()),
            _ => None,
        };

        let probe = probe_environment_with(
            "llc",
            Some(a_missing_file().as_os_str()),
            &which_returns_llc,
        );
        assert_eq!(
            probe,
            Some(path_llc.clone()),
            "must fall back to llc on PATH"
        );

        let toolchain = match detect_with(|name| {
            probe_environment_with(name, Some(a_missing_file().as_os_str()), &which_returns_llc)
        }) {
            Ok(toolchain) => toolchain,
            Err(message) => panic!("PATH still has an llc: {message}"),
        };
        assert_eq!(
            toolchain.llc, path_llc,
            "a stale override must not demote llc to clang"
        );
        assert_eq!(toolchain.found, "llc");
    }

    #[test]
    fn an_unusable_env_override_still_allows_clang() {
        let clang = an_existing_file();
        let which_returns_clang = |name: &str| match name {
            "clang" => Some(clang.clone()),
            _ => None,
        };

        let probe = probe_environment_with(
            "clang",
            Some(a_missing_file().as_os_str()),
            &which_returns_clang,
        );
        assert_eq!(probe, Some(clang));
    }

    #[test]
    fn install_hint_names_the_distribution_package_manager() {
        assert!(install_hint_for("ID=ubuntu\n").contains("apt"));
        assert!(install_hint_for("ID=debian\n").contains("apt"));
        assert!(install_hint_for("ID=\"fedora\"\n").contains("dnf"));
        assert!(install_hint_for("ID=centos\nID_LIKE=\"rhel fedora\"\n").contains("dnf"));
        assert!(install_hint_for("ID=arch\n").contains("pacman"));
        assert!(install_hint_for("ID=alpine\n").contains("package manager"));
    }

    #[test]
    fn os_release_fields_ignore_quotes_and_other_keys() {
        let text = "NAME=\"Ubuntu\"\nID=ubuntu\nID_LIKE=debian\n";
        assert_eq!(field(text, "ID"), Some("ubuntu"));
        assert_eq!(field(text, "ID_LIKE"), Some("debian"));
        assert_eq!(field(text, "MISSING"), None);
    }

    #[test]
    fn env_value_may_name_a_directory_or_an_executable() {
        assert_eq!(llc_from_env_value(None), None);
        assert_eq!(llc_from_env_value(Some(OsStr::new("   "))), None);

        let exe = an_existing_file();
        assert_eq!(llc_from_env_value(Some(exe.as_os_str())), Some(exe.clone()));

        // A directory gets the platform's executable name appended.
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let expected = dir.join(exe_name("llc"));
        assert_eq!(llc_from_env_value(Some(dir.as_os_str())), Some(expected));
    }
}
