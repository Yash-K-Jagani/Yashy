//! `yashyc doc`: the public surface from the compiler's own tables.

mod common;

use std::path::PathBuf;
use std::process::Command;

fn yashyc() -> &'static str {
    common::yashyc()
}

fn run(args: &[&str]) -> (i32, String, String) {
    let output = Command::new(yashyc())
        .args(args)
        .output()
        .expect("the yashyc CLI must be runnable");
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn library_dir(name: &str) -> PathBuf {
    let dir = common::work_dir(name);
    common::write(
        &dir,
        "lib.ya",
        "/// Adds two numbers.\npub pure fn add(int a, int b) -> int {\n    return a + b;\n}\nfn hidden() -> int {\n    return 0;\n}\npub fn undocumented() -> int {\n    return 1;\n}\n",
    );
    dir
}

#[test]
fn a_documented_pub_fn_appears_with_its_text_and_signature() {
    let dir = library_dir("doc-documented");
    let out = dir.join("out");
    let (code, stdout, stderr) = run(&["doc", "--out", out.to_str().unwrap(), dir.to_str().unwrap()]);
    assert_eq!(code, 0, "stderr: {stderr}");
    assert!(stdout.contains("1 modules"), "the model counts modules:\n{stdout}");
    let page = std::fs::read_to_string(out.join("lib.md")).expect("lib.md is written");
    assert!(
        page.contains("Adds two numbers."),
        "the doc text:\n{page}"
    );
    assert!(
        page.contains("fn add(int a, int b) -> int"),
        "the signature:\n{page}"
    );
}

#[test]
fn an_undocumented_pub_fn_says_no_documentation() {
    let dir = library_dir("doc-undocumented");
    let out = dir.join("out");
    let (code, _, stderr) = run(&["doc", "--out", out.to_str().unwrap(), dir.to_str().unwrap()]);
    assert_eq!(code, 0, "stderr: {stderr}");
    let page = std::fs::read_to_string(out.join("lib.md")).expect("lib.md is written");
    assert!(
        page.contains("No documentation."),
        "an undocumented item is still rendered:\n{page}"
    );
    assert!(page.contains("fn undocumented"), "the item:\n{page}");
}

#[test]
fn a_private_item_is_absent_by_default_and_present_with_private_flag() {
    let dir = library_dir("doc-private");
    let out = dir.join("out");
    let (code, _, stderr) = run(&["doc", "--out", out.to_str().unwrap(), dir.to_str().unwrap()]);
    assert_eq!(code, 0, "stderr: {stderr}");
    let page = std::fs::read_to_string(out.join("lib.md")).expect("lib.md is written");
    assert!(
        !page.contains("hidden"),
        "a private item is not in the public surface:\n{page}"
    );
    let out = dir.join("out-private");
    let (code, _, stderr) = run(&[
        "doc",
        "--private",
        "--out",
        out.to_str().unwrap(),
        dir.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "stderr: {stderr}");
    let page = std::fs::read_to_string(out.join("lib.md")).expect("lib.md is written");
    assert!(
        page.contains("hidden"),
        "with --private it appears:\n{page}"
    );
}

#[test]
fn the_output_is_byte_identical_across_two_runs() {
    let dir = library_dir("doc-stable");
    let first = dir.join("first");
    let second = dir.join("second");
    let (code, _, stderr) = run(&["doc", "--out", first.to_str().unwrap(), dir.to_str().unwrap()]);
    assert_eq!(code, 0, "stderr: {stderr}");
    let (code, _, stderr) = run(&["doc", "--out", second.to_str().unwrap(), dir.to_str().unwrap()]);
    assert_eq!(code, 0, "stderr: {stderr}");
    let a = std::fs::read(first.join("lib.md")).expect("first lib.md");
    let b = std::fs::read(second.join("lib.md")).expect("second lib.md");
    assert_eq!(a, b, "the same source, the same bytes");
}

#[test]
fn the_json_carries_every_field() {
    let dir = library_dir("doc-json");
    let (code, stdout, stderr) = run(&["doc", "--json", dir.to_str().unwrap()]);
    assert_eq!(code, 0, "stderr: {stderr}");
    for field in ["\"name\"", "\"kind\"", "\"signature\"", "\"docs\"", "\"effects\"", "\"contracts\"", "\"typestate\"", "\"unsafe_sites\"", "\"ownership_sites\""] {
        assert!(stdout.contains(field), "the {field} field:\n{stdout}");
    }
}

#[test]
fn sites_survive_an_import_because_the_entry_is_not_necessarily_file_zero() {
    let dir = common::work_dir("doc-sites-import");
    common::write(&dir, "lib.ya", "pub fn helper() -> int { return 1; }\n");
    common::write(
        &dir,
        "main.ya",
        "import lib;\n/// Releases.\npub fn release() {\n    let p = alloc(8);\n    defer p.free();\n}\n",
    );
    let (code, stdout, stderr) = run(&["doc", "--json", dir.to_str().unwrap()]);
    assert_eq!(code, 0, "stderr: {stderr}");
    assert!(stdout.contains("\"kind\": \"defer\""), "{stdout}");
    assert!(stdout.contains("\"kind\": \"free\""), "{stdout}");
}

#[test]
fn a_symbol_page_names_its_unsafe_and_ownership_sites() {
    let dir = common::work_dir("doc-sites");
    common::write(
        &dir,
        "lib.ya",
        "/// Releases its buffer.\npub fn release() {\n    let p = alloc(8);\n    defer p.free();\n    unsafe { let x = 1; }\n}\n",
    );
    let out = dir.join("out");
    let (code, _, stderr) = run(&["doc", "--out", out.to_str().unwrap(), dir.to_str().unwrap()]);
    assert_eq!(code, 0, "stderr: {stderr}");
    let page = std::fs::read_to_string(out.join("lib.md")).expect("lib.md is written");
    assert!(page.contains("Unsafe sites: unsafe @"), "the unsafe site:\n{page}");
    assert!(page.contains("Ownership sites: defer @"), "the defer site:\n{page}");
    assert!(page.contains("free @"), "the free site:\n{page}");

    let (code, stdout, stderr) = run(&["doc", "--json", dir.to_str().unwrap()]);
    assert_eq!(code, 0, "stderr: {stderr}");
    assert!(stdout.contains("\"kind\": \"unsafe\""), "{stdout}");
    assert!(stdout.contains("\"kind\": \"defer\""), "{stdout}");
    assert!(stdout.contains("\"kind\": \"free\""), "{stdout}");
    // A string or a comment carrying the same word is not a site.
    common::write(
        &dir,
        "lib.ya",
        "/// defer free unsafe\npub fn release() {\n    let note = \"defer free unsafe\";\n}\n",
    );
    let (code, stdout, stderr) = run(&["doc", "--json", dir.to_str().unwrap()]);
    assert_eq!(code, 0, "stderr: {stderr}");
    assert!(!stdout.contains("\"kind\": \"defer\""), "{stdout}");
    assert!(!stdout.contains("\"kind\": \"unsafe\""), "{stdout}");
    assert!(!stdout.contains("\"kind\": \"free\""), "{stdout}");
}
