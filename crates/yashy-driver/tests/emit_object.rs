//! Object emission: `--emit-object` writes one stable object per module,
//! and `--object-emitter llc` turns IR into objects with `llc` directly
//! while the link stays with the C driver.

mod common;

use std::fs;
use std::path::Path;
use std::process::Command;

fn build(dir: &Path, extra: &[&str]) -> (bool, String) {
    let exe = dir.join(format!("app{}", std::env::consts::EXE_SUFFIX));
    let mut command = Command::new(common::yashyc());
    command
        .args(["build", "main.ya", "-o"])
        .arg(&exe)
        .args(extra)
        .current_dir(dir);
    let output = command.output().expect("the CLI must run");
    let ok = output.status.success();
    let text = String::from_utf8_lossy(&output.stderr).into_owned();
    (ok, text)
}

fn run_output(dir: &Path) -> String {
    let exe = dir.join(format!("app{}", std::env::consts::EXE_SUFFIX));
    let output = Command::new(&exe)
        .current_dir(dir)
        .output()
        .expect("the program must run");
    assert!(output.status.success(), "exit {:?}", output.status.code());
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

fn workspace(name: &str) -> std::path::PathBuf {
    let dir = common::work_dir(name);
    common::write(
        &dir,
        "helper.ya",
        "pub fn answer() -> int {\n    return 42;\n}\n",
    );
    common::write(
        &dir,
        "main.ya",
        "import helper;\n\nfn main() {\n    print(helper.answer());\n}\n",
    );
    dir
}

#[test]
fn emit_object_writes_one_object_per_module() {
    let dir = workspace("emit-object");
    let objs = dir.join("objs");
    let (ok, stderr) = build(&dir, &["--emit-object", objs.to_str().expect("utf8 path")]);
    assert!(ok, "build failed:\n{stderr}");
    let unit0 = objs.join("unit-00.o");
    let unit1 = objs.join("unit-01.o");
    assert!(unit0.is_file(), "unit-00.o missing in {}", objs.display());
    assert!(unit1.is_file(), "unit-01.o missing in {}", objs.display());
    // Objects are binary, not IR text.
    let bytes = fs::read(&unit0).expect("unit-00.o readable");
    assert!(!bytes.starts_with(b";"), "unit-00.o looks like IR text");
    assert_eq!(run_output(&dir), "42\n");
}

#[test]
fn llc_object_emission_builds_and_runs() {
    // llc beside the selected clang, on PATH, or named by $YASHY_LLC.
    let has_llc = Command::new("llc")
        .arg("--version")
        .output()
        .map(|out| out.status.success())
        .unwrap_or(false)
        || std::env::var_os("YASHY_LLC").is_some();
    if !has_llc {
        eprintln!("skipping: no llc beside clang, on PATH, or in $YASHY_LLC");
        return;
    }
    let dir = workspace("emit-object-llc");
    let objs = dir.join("objs");
    let (ok, stderr) = build(
        &dir,
        &[
            "--object-emitter",
            "llc",
            "--emit-object",
            objs.to_str().expect("utf8 path"),
        ],
    );
    assert!(ok, "llc build failed:\n{stderr}");
    assert!(objs.join("unit-00.o").is_file(), "llc objects missing");
    assert_eq!(run_output(&dir), "42\n");
}
