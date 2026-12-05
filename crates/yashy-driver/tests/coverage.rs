//! Source-based coverage: the report names the source lines clang mapped, not
//! LLVM instructions. Yashy compiles to textual IR, so the mapping covers the
//! runtime's C sources today (a named exception in `docs/gates.md`); the test
//! asserts the mapped report rather than a Yashy line it cannot yet produce.
//! It skips on a machine without the LLVM coverage tools, which is the same
//! answer the CLI gives there rather than a fake success.

mod common;

use std::process::Command;

fn coverage_tools_available() -> bool {
    let Ok(toolchain) = yashy_driver::toolchain::detect() else {
        return false;
    };
    yashy_driver::coverage::available(&toolchain, yashy_codegen::host_target_triple())
}

#[test]
fn coverage_reports_the_mapped_source_lines() {
    if !coverage_tools_available() {
        return;
    }
    let dir = common::work_dir("coverage-cli");
    common::write(
        &dir,
        "main.ya",
        "fn hot() -> int {\n    return 1;\n}\n\nfn cold() -> int {\n    return 2;\n}\n\n\
         fn main() {\n    print(hot());\n}\n",
    );
    let output = Command::new(common::yashyc())
        .args(["coverage", "--json", "main.ya"])
        .current_dir(&dir)
        .output()
        .expect("yashyc must run");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "coverage must succeed:\n{}\n{stdout}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("\"files\""), "{stdout}");
    // The mapped sources are the runtime's C files; the `source` field still
    // names the Yashy program the run measured.
    assert!(
        stdout.contains(".c\""),
        "the report must name a mapped source file: {stdout}"
    );
    assert!(
        stdout.contains("\"source\": \"main.ya\""),
        "the report must name the measured program: {stdout}"
    );
    assert!(stdout.contains("\"total_lines\""), "{stdout}");
}

#[test]
fn a_test_suite_is_merged_into_one_report() {
    if !coverage_tools_available() {
        return;
    }
    let dir = common::work_dir("coverage-suite");
    // Two tests, two instrumented binaries, one merged profile. The report
    // covers the mapped runtime sources (Yashy line mapping is the named
    // exception); what this test pins is that the suite run merges both
    // binaries' profiles and produces one report naming the suite.
    common::write(
        &dir,
        "tests/hot.ya",
        "fn hot() -> int {\n    return 1;\n}\n\nfn main() {\n    assert(hot() == 1);\n}\n",
    );
    common::write(
        &dir,
        "tests/cold.ya",
        "fn cold() -> int {\n    return 2;\n}\n\nfn main() {\n    assert(cold() == 2);\n}\n",
    );
    let output = Command::new(common::yashyc())
        .args(["coverage", "--tests", "--json"])
        .current_dir(&dir)
        .output()
        .expect("yashyc must run");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "suite coverage must succeed:\n{}\n{stdout}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("\"files\""), "{stdout}");
    assert!(stdout.contains(".c\""), "{stdout}");
    assert!(stdout.contains("\"source\": \"tests\""), "{stdout}");
    let percent = stdout
        .split("\"percent\":")
        .nth(1)
        .and_then(|rest| rest.split([',', '}']).next())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(0);
    assert!(
        percent > 0,
        "the merged suite must cover something: {stdout}"
    );
}
