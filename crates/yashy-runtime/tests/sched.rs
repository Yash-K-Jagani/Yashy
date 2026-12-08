//! Builds and runs `tests/sched.c` against the real runtime's scheduler engine.
//!
//! The engine is a single-threaded cooperative fiber scheduler; the property it
//! must have is that the same ordered program prints the same bytes at 1, 2, 4
//! and 8 workers. The C program is compiled the same way `tests/threads.rs`
//! compiles its program, so this adds no new toolchain requirement.

use std::path::PathBuf;
use std::process::Command;

fn runtime_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn output_dir() -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("yashy-sched-{}-{stamp}", std::process::id()))
}

fn build_sched_program() -> PathBuf {
    if std::env::var_os("OPT_LEVEL").is_none() {
        std::env::set_var("OPT_LEVEL", "0");
    }
    if std::env::var_os("TARGET").is_none() {
        std::env::set_var("TARGET", env!("YASHY_TARGET"));
    }
    if std::env::var_os("HOST").is_none() {
        std::env::set_var("HOST", env!("YASHY_HOST"));
    }

    let root = runtime_dir();
    let out_dir = output_dir();
    std::fs::create_dir_all(&out_dir).expect("create the sched test directory");

    let executable = out_dir.join(if cfg!(windows) { "sched.exe" } else { "sched" });
    let include = root.join("include");
    let sources = [
        root.join("tests").join("sched.c"),
        root.join("runtime.c"),
        root.join("hashmap.c"),
        root.join("src").join("alloc_interface.c"),
        root.join("src").join("executor.c"),
        root.join("src").join("platform.c"),
        root.join("src").join("sched.c"),
        root.join("src").join("startup.c"),
    ];

    let compiler = cc::Build::new().cargo_metadata(false).get_compiler();
    let mut sources = sources;
    if compiler.is_like_msvc() {
        // cl names each object after its source's basename, so `tests/sched.c`
        // and the runtime's `src/sched.c` would both become `sched.obj`; the
        // second is ignored and the scheduler engine's symbols go missing.
        // Give the test program a distinct basename.
        let copy = out_dir.join("sched_program.c");
        std::fs::copy(&sources[0], &copy).expect("copy tests/sched.c into the build directory");
        sources[0] = copy;
    }
    let mut command = compiler.to_command();
    command.current_dir(&out_dir);

    if compiler.is_like_msvc() {
        command.arg("/nologo");
        command.arg(format!("/I{}", include.display()));
        command.args(&sources);
        // `platform.c` calls `BCryptGenRandom`, which lives in `bcrypt.lib`
        // and is not one of cl's default libraries.
        command.arg("bcrypt.lib");
        command.arg(format!("/Fe:{}", executable.display()));
    } else {
        command.args(["-std=c11", "-O1", "-g", "-Wall", "-Wextra"]);
        if !cfg!(windows) {
            command.arg("-pthread");
        }
        command.arg(format!("-I{}", include.display()));
        command.args(&sources);
        command.arg("-o").arg(&executable);
        if cfg!(windows) {
            // platform.c's entropy uses BCryptGenRandom via bcrypt.dll.
            command.arg("-lbcrypt");
        } else {
            command.arg("-lm");
        }
    }

    let built = command
        .output()
        .expect("run the C compiler on tests/sched.c");
    assert!(
        built.status.success(),
        "building tests/sched.c failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&built.stdout),
        String::from_utf8_lossy(&built.stderr)
    );

    executable
}

#[test]
fn the_scheduler_trace_is_identical_at_one_and_many_workers() {
    let executable = build_sched_program();
    let dir = executable.parent().expect("the executable has a parent");

    let mut outputs = Vec::new();
    for workers in ["1", "2", "4", "8"] {
        let run = Command::new(&executable)
            .arg(workers)
            .arg("2000")
            .output()
            .expect("run the scheduler test program");
        assert!(
            run.status.success(),
            "workers {workers} failed with {:?}:\nstdout:\n{}\nstderr:\n{}",
            run.status.code(),
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
        outputs.push(String::from_utf8_lossy(&run.stdout).to_string());
    }

    for pair in outputs.windows(2) {
        assert_eq!(
            pair[0], pair[1],
            "the ordered result diverged between worker counts"
        );
    }
    assert!(
        outputs[0].contains("sum "),
        "the checksum line must be present:\n{}",
        outputs[0]
    );
    assert!(
        outputs[0].contains("elapsed 5"),
        "the virtual clock must advance by the slept interval:\n{}",
        outputs[0]
    );

    let _ = std::fs::remove_dir_all(dir);
}

/// The checkpoint-ring scenario: one checkpoint per event, then a
/// rewind to the nearest checkpoint at or before event 2 and a forward
/// replay whose per-step heap snapshots must match the first pass.
/// Windows has no copyable fiber context, so there the scenario must
/// report `unsupported`.
#[test]
fn checkpoint_ring_replays_to_the_recorded_state() {
    let executable = build_sched_program();
    let dir = executable.parent().expect("the executable has a parent");
    let run = Command::new(&executable)
        .arg("ring")
        .output()
        .expect("run the checkpoint-ring scenario");
    assert!(
        run.status.success(),
        "the checkpoint-ring scenario failed with {:?}:\nstdout:\n{}\nstderr:\n{}",
        run.status.code(),
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let stdout = String::from_utf8_lossy(&run.stdout);
    if cfg!(windows) {
        assert!(
            stdout.contains("ring: unsupported"),
            "Windows must have no checkpoint ring:\n{stdout}"
        );
    } else {
        assert!(
            stdout.contains("ring: ok"),
            "the ring must rewind to the nearest checkpoint and replay identically:\n{stdout}"
        );
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// The checkpoint scenario: capture inside a worker, receive its
/// values, restore, and receive the rewound worker's marker and
/// repeated sends. Windows fibers cannot be copied, so there the
/// scenario must report `unsupported` rather than pass — the
/// restart-and-replay mechanism covers that platform instead.
#[test]
fn checkpoint_rewind_replays_the_worker() {
    let executable = build_sched_program();
    let dir = executable.parent().expect("the executable has a parent");
    let run = Command::new(&executable)
        .arg("checkpoint")
        .output()
        .expect("run the checkpoint scenario");
    assert!(
        run.status.success(),
        "the checkpoint scenario failed with {:?}:\nstdout:\n{}\nstderr:\n{}",
        run.status.code(),
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let stdout = String::from_utf8_lossy(&run.stdout);
    if cfg!(windows) {
        assert!(
            stdout.contains("checkpoint: unsupported"),
            "Windows capture must refuse by name:\n{stdout}"
        );
    } else {
        assert!(
            stdout.contains("checkpoint: ok"),
            "the rewound worker must replay its sends with the mutex handed back:\n{stdout}"
        );
    }
    let _ = std::fs::remove_dir_all(dir);
}
