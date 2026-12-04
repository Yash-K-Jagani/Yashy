//! `yashyc outline`, `yashyc graph` and `yashyc search`.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

fn yashyc() -> &'static str {
    common::yashyc()
}

fn run(args: &[&str]) -> (bool, String, String) {
    let output = Command::new(yashyc())
        .args(args)
        .output()
        .expect("the yashyc CLI must be runnable");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn fixture_dir(name: &str) -> PathBuf {
    let dir = common::work_dir(name);
    common::write(
        &dir,
        "main.ya",
        "/// Adds two numbers.\npure fn add(int a, int b) -> int {\n    return a + b;\n}\nfn main() {\n    print(add(1, 2));\n}\n",
    );
    dir
}

#[test]
fn outline_order_equals_source_order() {
    let dir = fixture_dir("outline-order");
    let source = dir.join("main.ya");
    let (ok, stdout, stderr) = run(&["outline", source.to_str().unwrap()]);
    assert!(ok, "outline must succeed: {stderr}");
    let add = stdout.find("fn add").expect("add is outlined");
    let main = stdout.find("fn main").expect("main is outlined");
    assert!(add < main, "source order:\n{stdout}");
}

#[test]
fn graph_has_one_edge_per_import() {
    let dir = common::work_dir("graph-imports");
    common::write(&dir, "helper.ya", "pub pure fn helper() -> int {\n    return 1;\n}\n");
    common::write(
        &dir,
        "main.ya",
        "import helper;\nfn main() {\n    print(helper());\n}\n",
    );
    let (ok, stdout, stderr) = run(&["graph", "--json", dir.to_str().unwrap()]);
    assert!(ok, "graph must succeed: {stderr}");
    assert!(
        stdout.contains("\"kind\": \"import\""),
        "an import edge:\n{stdout}"
    );
    assert!(
        stdout.contains("\"to\": \"helper\""),
        "the imported module is named:\n{stdout}"
    );
}

#[test]
fn graph_carries_the_same_symbol_facts_as_the_index() {
    let dir = common::work_dir("graph-symbol-facts");
    common::write(
        &dir,
        "main.ya",
        "/// Releases its buffer.\npub pure fn release() {\n    let p = alloc(8);\n    defer p.free();\n}\n",
    );
    let (ok, graph, stderr) = run(&["graph", "--json", dir.to_str().unwrap()]);
    assert!(ok, "graph must succeed: {stderr}");
    let (ok, index, stderr) = run(&["index", "--json", dir.to_str().unwrap()]);
    assert!(ok, "index must succeed: {stderr}");
    for field in [
        "\"name\": \"release\"",
        "\"signature\": \"fn release()",
        "\"kind\": \"defer\"",
        "\"kind\": \"free\"",
        "\"contracts\": []",
        "\"effects\": {",
    ] {
        assert!(graph.contains(field), "the graph fact {field}:\n{graph}");
    }
    // The graph and the index render one model, so the fact that names this
    // item is byte-identical in both surfaces.
    let symbol = |text: &str| {
        text.split("\"name\": \"release\"")
            .nth(1)
            .map(|tail| &tail[..tail.len().min(600)])
            .unwrap_or("")
            .to_string()
    };
    assert_eq!(
        symbol(&graph),
        symbol(&index),
        "graph and index must render the same symbol facts"
    );
}

#[test]
fn graph_carries_owns_and_raises_edges_from_symbol_sources() {
    let dir = common::work_dir("graph-owns-raises");
    common::write(
        &dir,
        "main.ya",
        "fn make() -> int {\n    let buffer = alloc(8);\n    buffer.free();\n    return 0;\n}\nfn fallible() -> int {\n    let value = parse_i64(\"1\")?;\n    return value;\n}\nfn main() {}\n",
    );
    let (ok, stdout, stderr) = run(&["graph", "--json", dir.to_str().unwrap()]);
    assert!(ok, "graph must succeed: {stderr}");
    assert!(stdout.contains("\"kind\": \"owns\""), "{stdout}");
    assert!(stdout.contains("\"to\": \"alloc\""), "{stdout}");
    assert!(stdout.contains("\"to\": \"free\""), "{stdout}");
    assert!(stdout.contains("\"kind\": \"raises\""), "{stdout}");
    assert!(stdout.contains("\"capability_reads\""), "{stdout}");

    let (ok, scoped, stderr) = run(&[
        "graph",
        "--from",
        "make",
        "--depth",
        "1",
        "--edges",
        "owns",
        dir.to_str().unwrap(),
    ]);
    assert!(ok, "a scoped query must succeed: {stderr}");
    assert!(scoped.contains("\"kind\": \"owns\""), "{scoped}");
    assert!(!scoped.contains("\"kind\": \"raises\""), "{scoped}");
}

#[test]
fn a_capability_read_is_an_edge_to_the_permission_name() {
    let dir = common::work_dir("graph-capability");
    common::write(
        &dir,
        "yashy.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[capabilities]\nnet = [\"*\"]\n",
    );
    // `net` is an ordinary identifier here; the manifest's closed name set is
    // what makes the read a fact, so the graph can point at the exact token.
    let source = "pub fn listen(int net) -> int {\n    return net + 1;\n}\nfn main() {}\n";
    common::write(&dir, "main.ya", source);

    let (ok, graph, stderr) = run(&["graph", "--json", dir.to_str().unwrap()]);
    assert!(ok, "graph must succeed: {stderr}");
    assert!(graph.contains("\"kind\": \"capability\""), "{graph}");
    assert!(graph.contains("\"to\": \"net\""), "{graph}");

    let offset = source
        .find("net) ->")
        .expect("the parameter is in the fixture");
    assert!(
        graph.contains(&format!("\"start\": {offset}")),
        "the edge points at the read, not the symbol:\n{graph}"
    );

    let (ok, scoped, stderr) = run(&[
        "graph",
        "--from",
        "listen",
        "--depth",
        "1",
        "--edges",
        "capability",
        dir.to_str().unwrap(),
    ]);
    assert!(ok, "a scoped capability query must succeed: {stderr}");
    assert!(scoped.contains("\"kind\": \"capability\""), "{scoped}");
    assert!(!scoped.contains("\"kind\": \"call\""), "{scoped}");
}

#[test]
fn the_dot_output_is_a_digraph() {
    let dir = fixture_dir("graph-dot");
    let (ok, stdout, stderr) = run(&["graph", "--dot", dir.to_str().unwrap()]);
    assert!(ok, "graph must succeed: {stderr}");
    assert!(stdout.starts_with("digraph yashyc {"), "a digraph:\n{stdout}");
    assert!(stdout.trim_end().ends_with('}'), "closed:\n{stdout}");
}

#[test]
fn search_ranks_the_exact_name_first() {
    let dir = fixture_dir("search-exact");
    let (ok, stdout, stderr) = run(&["search", "add", dir.to_str().unwrap()]);
    assert!(ok, "search must succeed: {stderr}");
    let first = stdout.lines().next().expect("a result line");
    assert!(
        first.starts_with("fn add"),
        "the exact name ranks first:\n{stdout}"
    );
}

#[test]
fn search_with_no_match_exits_zero_with_an_empty_result() {
    let dir = fixture_dir("search-empty");
    let (ok, stdout, stderr) = run(&["search", "nosuchsymbol", dir.to_str().unwrap()]);
    assert!(ok, "no match is not an error: {stderr}");
    assert!(stdout.is_empty(), "an empty result set:\n{stdout}");
}

#[test]
fn search_finds_doc_text() {
    let dir = fixture_dir("search-docs");
    let (ok, stdout, stderr) = run(&["search", "Adds two", dir.to_str().unwrap()]);
    assert!(ok, "search must succeed: {stderr}");
    assert!(stdout.contains("fn add"), "a doc match:\n{stdout}");
}
