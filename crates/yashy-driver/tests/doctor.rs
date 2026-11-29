mod common;

use common::yashyc;
use std::process::Command;

#[test]
fn doctor_reports_the_toolchain_and_stdlib() {
    let output = Command::new(yashyc())
        .arg("doctor")
        .output()
        .expect("the yashyc CLI must be runnable");
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert!(
        output.status.success(),
        "doctor must succeed on a working development machine:\n{}\n{}",
        stdout,
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("yashyc"), "stdout:\n{stdout}");
    assert!(stdout.contains("clang"), "stdout:\n{stdout}");
    assert!(stdout.contains("stdlib"), "stdout:\n{stdout}");
}

#[test]
fn doctor_rejects_a_clang_that_cannot_run() {
    let dir = std::env::temp_dir().join(format!("yashy-doctor-bad-clang-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the fake toolchain directory must be creatable");

    let fake = dir.join(if cfg!(windows) { "clang.exe" } else { "clang" });
    std::fs::write(&fake, "this is not a runnable compiler\n")
        .expect("the fake compiler must be writable");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(&fake)
            .expect("the fake compiler must exist")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&fake, permissions).expect("the fake compiler must be executable");
    }

    let output = Command::new(yashyc())
        .arg("doctor")
        .env("PATH", &dir)
        .env_remove("YASHY_LLC")
        .output()
        .expect("the yashyc CLI must be runnable");

    assert!(
        !output.status.success(),
        "doctor must not pass a clang it cannot run:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("clang"), "stderr:\n{stderr}");
    assert!(
        stderr.contains("next:"),
        "the failure must end with a next step:\n{stderr}"
    );
}

#[test]
fn doctor_json_reports_the_same_facts() {
    let output = Command::new(yashyc())
        .arg("doctor")
        .arg("--json")
        .output()
        .expect("the yashyc CLI must be runnable");
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert!(
        output.status.success(),
        "doctor --json must succeed on a working development machine:\n{}\n{}",
        stdout,
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.starts_with('{'), "stdout:\n{stdout}");
    assert!(stdout.trim_end().ends_with('}'), "stdout:\n{stdout}");
    assert!(
        stdout.contains("\"schema_version\": 1"),
        "stdout:\n{stdout}"
    );
    assert!(stdout.contains("\"tool\": \"doctor\""), "stdout:\n{stdout}");
    assert!(stdout.contains("\"ok\": true"), "stdout:\n{stdout}");
    assert!(stdout.contains("\"yashy_version\":"), "stdout:\n{stdout}");
    assert!(stdout.contains("\"target\":"), "stdout:\n{stdout}");
    assert!(stdout.contains("\"clang\":"), "stdout:\n{stdout}");
    assert!(stdout.contains("\"stdlib\":"), "stdout:\n{stdout}");
    assert!(stdout.contains("\"path\":"), "stdout:\n{stdout}");
    assert!(stdout.contains("\"next\": null"), "stdout:\n{stdout}");
}

#[test]
fn doctor_names_every_sandbox_limit_and_its_enforcer() {
    let output = Command::new(yashyc())
        .arg("doctor")
        .arg("--json")
        .output()
        .expect("the yashyc CLI must be runnable");
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert!(
        output.status.success(),
        "doctor --json must succeed on a working development machine:\n{}\n{}",
        stdout,
        String::from_utf8_lossy(&output.stderr)
    );
    // The section is a fact about this build: every limit `run --sandbox`
    // enforces is named, with what enforces it, so a platform that cannot
    // enforce one says so instead of pretending.
    for limit in [
        "time", "output", "fs-read", "fs-write", "net", "spawn", "memory", "processes",
    ] {
        assert!(
            stdout.contains(&format!("{{ \"limit\": \"{limit}\", \"enforced_by\": ")),
            "the sandbox section must name the `{limit}` limit:\n{stdout}"
        );
    }
    assert!(
        stdout.contains("\"enforced_by\": \"driver\""),
        "the driver must own time and output:\n{stdout}"
    );
    assert!(
        stdout.contains("\"enforced_by\": \"job-object\"")
            || stdout.contains("\"enforced_by\": \"rlimit\""),
        "memory and processes must name the OS primitive:\n{stdout}"
    );
    assert!(
        stdout.contains("\"sandbox\": {"),
        "the report must carry a sandbox section:\n{stdout}"
    );
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    assert!(
        stdout.contains("\"limit\": \"syscalls\", \"enforced_by\": \"seccomp\""),
        "Linux/x86-64 must name the syscall filter:\n{stdout}"
    );
}

#[test]
fn doctor_human_output_names_the_sandbox_limits() {
    let output = Command::new(yashyc())
        .arg("doctor")
        .output()
        .expect("the yashyc CLI must be runnable");
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert!(
        output.status.success(),
        "doctor must succeed on a working development machine:\n{}\n{}",
        stdout,
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.contains("sandbox: "),
        "the human report must print the sandbox line:\n{stdout}"
    );
    assert!(
        stdout.contains("time (driver)"),
        "the human report must name the enforcer:\n{stdout}"
    );
}

#[test]
fn doctor_json_reports_failures_without_human_output() {
    let dir = std::env::temp_dir().join(format!("yashy-doctor-json-fail-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the fake toolchain directory must be creatable");
    let empty_stdlib = dir.join("stdlib");
    std::fs::create_dir_all(&empty_stdlib).expect("the empty stdlib directory must be creatable");

    let output = Command::new(yashyc())
        .arg("doctor")
        .arg("--json")
        .env("PATH", &dir)
        .env("YASHY_STDLIB", &empty_stdlib)
        .env_remove("YASHY_LLC")
        .output()
        .expect("the yashyc CLI must be runnable");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(
        !output.status.success(),
        "doctor must fail:\n{stdout}\n{stderr}"
    );
    assert!(
        stderr.is_empty(),
        "JSON mode must not print human errors:\n{stderr}"
    );
    assert!(stdout.contains("\"ok\": false"), "stdout:\n{stdout}");
    assert!(stdout.contains("\"clang\":"), "stdout:\n{stdout}");
    assert!(stdout.contains("\"stdlib\":"), "stdout:\n{stdout}");
    assert!(stdout.contains("\"next\":"), "stdout:\n{stdout}");
    assert!(!stdout.contains("\"next\": null"), "stdout:\n{stdout}");
}

#[test]
fn doctor_hint_matches_the_platform() {
    let dir = std::env::temp_dir().join(format!("yashy-doctor-hint-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the empty PATH directory must be creatable");

    let output = Command::new(yashyc())
        .arg("doctor")
        .env("PATH", &dir)
        .env_remove("YASHY_LLC")
        .output()
        .expect("the yashyc CLI must be runnable");
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(
        !output.status.success(),
        "doctor must fail without clang:\n{stderr}"
    );
    assert!(stderr.contains("next:"), "stderr:\n{stderr}");
    if cfg!(windows) {
        assert!(stderr.contains("winget"), "stderr:\n{stderr}");
    } else if cfg!(target_os = "linux") {
        let os_release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
        if os_release.contains("ubuntu") || os_release.contains("debian") {
            assert!(stderr.contains("apt"), "stderr:\n{stderr}");
        } else if os_release.contains("fedora") || os_release.contains("rhel") {
            assert!(stderr.contains("dnf"), "stderr:\n{stderr}");
        } else if os_release.contains("arch") {
            assert!(stderr.contains("pacman"), "stderr:\n{stderr}");
        }
    }
}
