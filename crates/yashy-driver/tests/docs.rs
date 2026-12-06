//! Documentation links are part of the product: a quickstart that points at a
//! missing page is a broken install path. These tests keep the local links
//! honest without requiring a network.

use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

/// Remove fenced and inline code before looking for links. A code sample such
/// as `identity[T](x: T)` contains `](` but is not a link.
fn prose_only(markdown: &str) -> String {
    let mut out = String::new();
    let mut fenced = false;
    for line in markdown.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        let mut in_code = false;
        for character in line.chars() {
            if character == '`' {
                in_code = !in_code;
                continue;
            }
            if !in_code {
                out.push(character);
            }
        }
        out.push('\n');
    }
    out
}

fn local_links(markdown: &str) -> Vec<String> {
    let markdown = prose_only(markdown);
    let mut links = Vec::new();
    let mut rest = markdown.as_str();
    while let Some(start) = rest.find("](") {
        let after = &rest[start + 2..];
        let Some(end) = after.find(')') else {
            break;
        };
        let target = after[..end].trim();
        rest = &after[end + 1..];

        if target.is_empty()
            || target.starts_with('#')
            || target.starts_with("http://")
            || target.starts_with("https://")
            || target.starts_with("mailto:")
        {
            continue;
        }
        let path = target.split('#').next().unwrap_or(target);
        links.push(path.to_string());
    }
    links
}

fn assert_links_resolve(relative: &str) {
    let path = root().join(relative);
    let markdown = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("{} must be readable: {error}", path.display()));
    let base = path.parent().expect("a document must have a parent");

    for link in local_links(&markdown) {
        let target = base.join(&link);
        assert!(
            target.exists(),
            "{relative} links to `{link}`, which does not exist at {}",
            target.display()
        );
    }
}

#[test]
fn llms_links_resolve() {
    assert_links_resolve("llms.txt");
}

#[test]
fn repo_agents_links_resolve() {
    assert_links_resolve("AGENTS.md");
}

/// The normative reference is a directory, not a fixed list: a page added
/// later must have links that resolve just like the pages here.
#[test]
fn reference_pages_resolve() {
    let directory = root().join("docs/reference");
    let mut pages: Vec<_> = std::fs::read_dir(&directory)
        .unwrap_or_else(|error| panic!("{} must be readable: {error}", directory.display()))
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("md"))
        .collect();
    pages.sort();
    assert!(!pages.is_empty(), "docs/reference must not be empty");
    for page in pages {
        let relative = page
            .strip_prefix(root())
            .unwrap_or(&page)
            .to_string_lossy()
            .replace('\\', "/");
        assert_links_resolve(&relative);
    }
}

#[test]
fn quickstart_and_reference_links_resolve() {
    for document in [
        "README.md",
        "docs/quickstart.md",
        "docs/cli.md",
        "docs/packages.md",
        "docs/stdlib.md",
        "docs/optimization.md",
        "docs/bench-policy.md",
        "docs/ci.md",
        "docs/traceability.md",
        "docs/rules.md",
        "docs/const-eval.md",
        "docs/errors.md",
        "docs/release-notes-template.md",
        "docs/tutorial/00-intro.md",
        "docs/tutorial/11-functions.md",
        "docs/tutorial/12-first-cli.md",
    ] {
        assert_links_resolve(document);
    }
}

/// The governance documents are part of the repo, not a slide deck. The RFC
/// template must carry every field the design names, and every local link in
/// the new pages must resolve.
#[test]
fn governance_documents_are_present_and_complete() {
    for document in [
        "docs/rfcs/README.md",
        "docs/rfcs/0000-template.md",
        "docs/lts.md",
        "docs/deprecation.md",
        "docs/editions.md",
        "docs/governance.md",
    ] {
        assert_links_resolve(document);
    }
    let path = root().join("docs/rfcs/0000-template.md");
    let template = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("{} must be readable: {error}", path.display()));
    for field in [
        "## Motivation",
        "## Syntax",
        "## HIR and desugaring",
        "## Verifier rules",
        "## Diagnostics",
        "## Determinism",
        "## Migration",
        "## Conformance",
        "## Benchmark",
        "## Documentation impact",
        "## Decision",
    ] {
        assert!(
            template.contains(field),
            "the RFC template is missing `{field}`"
        );
    }
}

/// The traceability page is rendered from the same matrix `yashyc trace`
/// prints. `UPDATE_GOLDEN=1` rewrites the page instead of comparing it.
#[test]
fn traceability_page_is_generated_from_the_rule_matrix() {
    let matrix = yashy_driver::trace::matrix(&root())
        .expect("the rule matrix must build from the registry and tests");
    let text = yashy_driver::trace::to_markdown(&matrix.rows);
    let page = root().join("docs").join("traceability.md");
    if std::env::var("UPDATE_GOLDEN").is_ok() {
        std::fs::write(&page, &text)
            .unwrap_or_else(|error| panic!("writing {} failed: {error}", page.display()));
        return;
    }
    let pinned = std::fs::read_to_string(&page)
        .unwrap_or_else(|error| panic!("{} must be readable: {error}", page.display()));
    assert_eq!(
        text, pinned,
        "docs/traceability.md is stale; rerun with UPDATE_GOLDEN=1"
    );
}

/// `docs/stdlib.md` is generated from the same documentation model `yashyc doc`
/// renders, so the reference cannot drift from the doc blocks.
///
/// `UPDATE_GOLDEN=1` rewrites the page instead of comparing it.
#[test]
fn stdlib_reference_is_generated_from_doc_blocks() {
    let stdlib = root().join("crates").join("yashy-stdlib").join("yashy");
    let model = yashy_driver::doc::build_doc(&stdlib, false)
        .expect("the standard library must build a documentation model");
    // `build_doc` skips a module that does not check, so compare the model
    // against the files: a module that stops checking must fail this test
    // rather than quietly leave the reference.
    let mut expected: Vec<String> = std::fs::read_dir(&stdlib)
        .expect("the stdlib directory must be readable")
        .map(|entry| entry.expect("a stdlib entry must be readable").path())
        .filter(|path| path.extension().and_then(|value| value.to_str()) == Some("ya"))
        .map(|path| yashy_driver::doc::module_name(&path))
        .collect();
    expected.sort();
    let documented: Vec<String> = model
        .modules
        .iter()
        .map(|module| module.name.clone())
        .collect();
    assert_eq!(
        documented, expected,
        "every stdlib module must check; one that fails is absent from the reference"
    );

    let mut text = String::from(
        "# The standard library\n\n\
         Generated from the `///` and `/** */` doc blocks by `yashyc doc`; edit the\n\
         module, not this page. `cargo test -p yashy-driver --test docs` fails\n\
         when the page and the compiler's tables disagree.\n",
    );
    for module in &model.modules {
        text.push_str(&format!("\n## `{}`\n", module.name));
        for item in &module.items {
            text.push_str(&format!(
                "\n### `{}`\n\n```yashy\n{}\n```\n",
                item.name, item.signature
            ));
            match &item.docs {
                Some(docs) => text.push_str(&format!("\n{}\n", docs.trim())),
                // A type carries no doc block in the compiler's model; its
                // signature above is the whole entry. A public function without
                // one is caught by `stdlib_coverage`, not by filler here.
                None => {}
            }
        }
    }

    let page = root().join("docs").join("stdlib.md");
    if std::env::var("UPDATE_GOLDEN").is_ok() {
        std::fs::write(&page, &text)
            .unwrap_or_else(|error| panic!("writing {} failed: {error}", page.display()));
        return;
    }
    let pinned = std::fs::read_to_string(&page)
        .unwrap_or_else(|error| panic!("{} must be readable: {error}", page.display()));
    assert_eq!(
        text, pinned,
        "docs/stdlib.md is stale; rerun with UPDATE_GOLDEN=1"
    );
}

/// One row of the interop matrix: a language, the direction it crosses, what
/// crosses, who owns it, and the test that proves the row.
struct Bridge {
    host: &'static str,
    direction: &'static str,
    types: &'static str,
    ownership: &'static str,
    threads: &'static str,
    asynchronous: &'static str,
    status: &'static str,
    proof: &'static str,
}

/// Host languages that call a Yashy library. A row is not a plan: it is a
/// bridge whose proof test links or loads the library.
const INBOUND: &[Bridge] = &[
    Bridge {
        host: "C (`clang`)",
        direction: "static archive",
        types: "`int`, `bool`, `double`, `string`, raw pointer",
        ownership: "a string crosses by value; the caller releases an owned result with `yashy_str_release`",
        threads: "no thread-local is assumed",
        asynchronous: "not exported",
        status: "verified",
        proof: "a_c_caller_links_the_static_library_through_the_generated_header",
    },
    Bridge {
        host: "C++ (`clang++`)",
        direction: "static archive",
        types: "the C row, through the header's `extern \"C\"` block",
        ownership: "the C row",
        threads: "no thread-local is assumed",
        asynchronous: "not exported",
        status: "verified",
        proof: "a_cpp_caller_gets_c_linkage_from_the_header_guard",
    },
    Bridge {
        host: "Python 3 (`ctypes`)",
        direction: "shared object",
        types: "`int`; a string needs the `yashy_str` structure and is not exercised",
        ownership: "not exercised for a string",
        threads: "the caller's thread enters the runtime directly",
        asynchronous: "not exported",
        status: "partial",
        proof: "python_ctypes_loads_the_shared_library_and_calls_an_export",
    },
    Bridge {
        host: "Ruby (`Fiddle`)",
        direction: "shared object",
        types: "`int`, `bool`, `double`, raw pointer; a string is named unbridged",
        ownership: "a pointer parameter or result is borrowed; ownership stays in Yashy",
        threads: "the caller's thread enters the runtime directly",
        asynchronous: "not exported",
        status: "partial",
        proof: "ruby_fiddle_calls_the_shared_library",
    },
    Bridge {
        host: "Go (`cgo`)",
        direction: "shared object; an import library is linked on Windows",
        types: "`int`, `bool`, `double`, `string`, raw pointer",
        ownership: "a pointer parameter or result is borrowed; ownership stays in Yashy",
        threads: "the caller's thread enters the runtime directly",
        asynchronous: "not exported",
        status: "partial",
        proof: "go_cgo_calls_the_shared_library",
    },
    Bridge {
        host: ".NET (`P/Invoke`)",
        direction: "shared object",
        types: "`int`, `bool`, `double`, `string`, raw pointer",
        ownership: "a pointer parameter or result is borrowed; ownership stays in Yashy",
        threads: "the caller's thread enters the runtime directly",
        asynchronous: "not exported",
        status: "partial",
        proof: "dotnet_pinvoke_calls_the_shared_library",
    },
    Bridge {
        host: "Java (`JNI`)",
        direction: "shared object, through a generated C stub",
        types: "`int`, `bool`, `double`, `string`, raw pointer",
        ownership: "a pointer parameter or result is borrowed; ownership stays in Yashy",
        threads: "the caller's thread enters the runtime directly",
        asynchronous: "not exported",
        status: "partial",
        proof: "java_jni_calls_the_shared_library",
    },
    Bridge {
        host: "Java (`Panama FFM`)",
        direction: "shared object, no C stub",
        types: "`int`, `bool`, `double`, `string`, raw pointer",
        ownership: "a pointer parameter or result is borrowed; ownership stays in Yashy",
        threads: "the caller's thread enters the runtime directly",
        asynchronous: "not exported",
        status: "partial",
        proof: "java_panama_ffm_calls_the_shared_library",
    },
    Bridge {
        host: "R (`.Call`)",
        direction: "shared object, through a generated C wrapper",
        types: "`int` as numeric, `bool`, `double`, `string`, raw pointer",
        ownership: "a pointer parameter or result is borrowed; ownership stays in Yashy",
        threads: "the caller's thread enters the runtime directly",
        asynchronous: "not exported",
        status: "partial",
        proof: "r_dotcall_calls_the_shared_library",
    },
    Bridge {
        host: "Swift (C module)",
        direction: "shared object, through a generated module map",
        types: "`int`, `bool`, `double`, `string`, raw pointer",
        ownership: "a pointer parameter or result is borrowed; ownership stays in Yashy",
        threads: "the caller's thread enters the runtime directly",
        asynchronous: "not exported",
        status: "partial",
        proof: "swift_calls_the_shared_library",
    },
    Bridge {
        host: "Lua (C module)",
        direction: "shared object, through a generated C module",
        types: "`int`, `bool`, `double`, `string`, raw pointer",
        ownership: "a pointer parameter or result is borrowed; ownership stays in Yashy",
        threads: "the caller's thread enters the runtime directly",
        asynchronous: "not exported",
        status: "partial",
        proof: "lua_module_calls_the_shared_library",
    },
    Bridge {
        host: "Node (`node:ffi`)",
        direction: "shared object, through the built-in FFI",
        types: "`int` as BigInt, `bool`, `double`, raw pointer; a string is named unbridged",
        ownership: "a pointer parameter or result is borrowed; ownership stays in Yashy",
        threads: "the caller's thread enters the runtime directly",
        asynchronous: "not exported",
        status: "partial",
        proof: "node_ffi_calls_the_shared_library",
    },
    Bridge {
        host: "PHP (`FFI`)",
        direction: "shared object, through ext-ffi",
        types: "`int`, `bool`, `double`, `string`, raw pointer",
        ownership: "a pointer parameter or result is borrowed; ownership stays in Yashy",
        threads: "the caller's thread enters the runtime directly",
        asynchronous: "not exported",
        status: "partial",
        proof: "php_ffi_calls_the_shared_library",
    },
];

/// The other direction: a Yashy program calling a C library.
const OUTBOUND: &[Bridge] = &[
    Bridge {
        host: "Yashy",
        direction: "`extern \"C\"` with `link` inputs",
        types: "`int`, `bool`, `double`, `string`, raw pointer",
        ownership: "a string parameter is borrowed; a returned string is owned by the caller",
        threads: "the C call runs on the calling thread",
        asynchronous: "no; a call is synchronous",
        status: "verified",
        proof: "programs/libc.ya",
    },
    Bridge {
        host: "Yashy (`yashyc bindgen`)",
        direction: "`extern \"C\"` from a generated header",
        types: "`repr(C)` structs, typedefs, enum constants, scalar and variadic functions; a bitfield, union, macro or function pointer is named in `skipped`",
        ownership: "a pointer parameter is borrowed; a returned string is owned by the caller",
        threads: "the C call runs on the calling thread",
        asynchronous: "no; a call is synchronous",
        status: "verified",
        proof: "bindgen_generates_bindings_that_call_the_library",
    },
];

fn render_bridge_table(out: &mut String, rows: &[Bridge]) {
    out.push_str(
        "| Host | Direction | Types | Ownership | Threads | Async | Status | Proof |\n\
         |---|---|---|---|---|---|---|---|\n",
    );
    for row in rows {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} | `{}` |\n",
            row.host,
            row.direction,
            row.types,
            row.ownership,
            row.threads,
            row.asynchronous,
            row.status,
            row.proof
        ));
    }
}

fn interop_matrix() -> String {
    let mut text = String::from(
        "# Interop matrix\n\n\
         Generated by `cargo test -p yashy-driver --test docs` from the bridge\n\
         rows in that test and the tests they name. Edit a bridge, then rerun with\n\
         `UPDATE_GOLDEN=1`; the test fails when a row names a proof that does not\n\
         exist, so a host is never claimed on a build alone.\n\n\
         The contract is the C ABI. `yashyc build --emit=staticlib --header`\n\
         writes the archive and the declarations; `--emit=cdylib` writes a shared\n\
         object. Strings cross by value as `yashy_str` (ABI version 3), and a\n\
         short string keeps its bytes in the header. See [C, C++ and Python\n\
         callers](library.md).\n\n\
         ## Host languages calling a Yashy library\n\n",
    );
    render_bridge_table(&mut text, INBOUND);
    text.push_str("\n## Yashy calling a C library\n\n");
    render_bridge_table(&mut text, OUTBOUND);
    text.push_str(
        "\n## Verified hosts\n\n\
         A row is added after the suite passes on that host, not when a build\n\
         succeeds on it.\n\n\
         | Host | Triple | Verified | Evidence |\n\
         |---|---|---|---|\n\
         | Windows x86-64 (GNU) | `x86_64-pc-windows-gnu` | 2026-12-04 | local `--test library_interop` 3/3; `--test library` 6/6 |\n\
         | Windows x86-64 (MSVC) | `x86_64-pc-windows-msvc` | 2026-12-06 | CI run 47611116053, `--test library_interop` 3/3 |\n\
         | Linux x86-64 | `x86_64-unknown-linux-gnu` | 2026-12-06 | CI run 47611116053, `--test library_interop` 3/3 |\n\
         | macOS arm64 | `aarch64-apple-darwin` | 2026-12-06 | CI run 47611116053, `--test library_interop` 3/3; no signed release archive ships yet |\n\n\
         ## Named exceptions\n\n\
         These are not claimed. Each is a bridge this checkout does not generate,\n\
         and the reason is the missing piece rather than a missing test.\n\n\
         - **Node through the `ffi-napi` package**: not generated\n\
           (Node ships the built-in `node:ffi` bridge, above).\n\
         - **A `Result`, callback or struct signature in a generated\n\
           bridge**: the bridges cover the scalar ABI plus `string` where the\n\
           host can pass it by value (Go, .NET, Java JNI and Panama, R, Swift, Lua, PHP); Ruby and Node\n\
           name string signatures unbridged. The C header still exports\n\
           strings by value.\n\
         - **WASM and cross targets**: the host has no wasm runtime or target SDK,\n\
           so `wasm32-unknown-unknown` and the cross matrix are not measured.\n\
         - **Embedding an interpreter**: a Yashy program cannot yet embed Lua,\n\
           Python or QuickJS through a capability-gated package.\n\
         - **Portable SIMD**, **the `-sys` package convention** and\n\
           **the embedding matrix**: named in the Phase 12 plan, not shipped.\n\
         \n\
         A shared library can also be loaded at run time: `os.open` resolves a\n\
         path, `Library.symbol` resolves one name, and both answer `Result`. The\n\
         loader is capability-gated and, under the sandbox, confined to the read\n\
         allowlist. See [FFI conformance](ffi.md).\n",
    );
    text
}

/// `docs/interop-matrix.md` is rendered from the bridge rows above. Every row
/// names a test, and the test must exist: the matrix cannot claim a host whose
/// proof is missing.
///
/// `UPDATE_GOLDEN=1` rewrites the page instead of comparing it.
#[test]
fn interop_matrix_is_generated_from_the_bridges() {
    let tests = root().join("crates").join("yashy-driver").join("tests");
    let interop = std::fs::read_to_string(tests.join("library_interop.rs"))
        .expect("the interop tests must be readable");
    let bridges = std::fs::read_to_string(tests.join("bridge.rs"))
        .expect("the bridge tests must be readable");
    let bindgen = std::fs::read_to_string(tests.join("bindgen.rs"))
        .expect("the bindgen test must be readable");
    for bridge in INBOUND.iter().chain(OUTBOUND) {
        if bridge.proof.ends_with(".ya") {
            assert!(
                tests.join(bridge.proof).is_file(),
                "the matrix names a program that does not exist: {}",
                bridge.proof
            );
        } else {
            assert!(
                interop.contains(&format!("fn {}(", bridge.proof))
                    || bridges.contains(&format!("fn {}(", bridge.proof))
                    || bindgen.contains(&format!("fn {}(", bridge.proof)),
                "the matrix names a test that does not exist: {}",
                bridge.proof
            );
        }
    }

    let text = interop_matrix();
    let page = root().join("docs").join("interop-matrix.md");
    if std::env::var("UPDATE_GOLDEN").is_ok() {
        std::fs::write(&page, &text)
            .unwrap_or_else(|error| panic!("writing {} failed: {error}", page.display()));
        return;
    }
    let pinned = std::fs::read_to_string(&page)
        .unwrap_or_else(|error| panic!("{} must be readable: {error}", page.display()));
    assert_eq!(
        text, pinned,
        "docs/interop-matrix.md is stale; rerun with UPDATE_GOLDEN=1"
    );
}

/// Every normative section of the language reference names a corpus path, and
/// that path exists. A section without one is prose no test can contradict.
#[test]
fn every_reference_section_names_a_corpus() {
    let reference = root().join("docs").join("reference");
    let mut pages: Vec<PathBuf> = std::fs::read_dir(&reference)
        .expect("docs/reference must be readable")
        .map(|entry| entry.expect("a reference entry must be readable").path())
        .filter(|path| path.extension().and_then(|value| value.to_str()) == Some("md"))
        .filter(|path| path.file_name().and_then(|value| value.to_str()) != Some("README.md"))
        .collect();
    pages.sort();
    assert!(
        !pages.is_empty(),
        "docs/reference must hold the normative pages"
    );

    for page in pages {
        let text = std::fs::read_to_string(&page)
            .unwrap_or_else(|error| panic!("{} must be readable: {error}", page.display()));
        let name = page
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("?");

        let mut sections: Vec<(String, String)> = Vec::new();
        for line in text.lines() {
            match line.strip_prefix("## ") {
                Some(title) => sections.push((title.to_string(), String::new())),
                None => {
                    if let Some((_, body)) = sections.last_mut() {
                        body.push_str(line);
                        body.push('\n');
                    }
                }
            }
        }
        assert!(!sections.is_empty(), "{name} has no normative sections");

        for (title, body) in sections {
            let lines: Vec<&str> = body.lines().collect();
            let start = lines
                .iter()
                .position(|line| line.trim_start().starts_with("Corpus:"))
                .unwrap_or_else(|| panic!("{name} section `{title}` has no `Corpus:` line"));
            let block = lines[start..]
                .iter()
                .take_while(|line| !line.trim().is_empty())
                .copied()
                .collect::<Vec<_>>()
                .join(" ");

            let mut linked = 0;
            for rest in block.split("](").skip(1) {
                let target = rest.split(')').next().unwrap_or("");
                let path = page
                    .parent()
                    .expect("a reference page has a parent")
                    .join(target);
                assert!(
                    path.is_file(),
                    "{name} section `{title}` names a corpus that does not exist: {target}"
                );
                linked += 1;
            }
            assert!(linked > 0, "{name} section `{title}` names no corpus link");
        }
    }
}
