//! `yashyc agent docs`: the workspace's `AGENTS.md` and `llms.txt`.
//!
//! Both files are generated from the same [`IndexModel`] every other surface
//! reads (`index --json`, `context`, `doc`, the LSP and MCP), so the agent's
//! map of the project and the compiler's map cannot disagree. Generation is
//! deterministic: files and symbols are sorted, and nothing in either file
//! carries a timestamp or a host path, so two runs are byte-identical and a
//! stale checked-in copy is a diff rather than a guess.

use crate::index::IndexModel;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const AGENTS_FILE: &str = "AGENTS.md";
pub const LLMS_FILE: &str = "llms.txt";

/// Name every path relative to the workspace root.
///
/// The index carries the paths the loader opened, which are absolute when the
/// caller passed an absolute root. Writing those into a checked-in file would
/// put one machine's checkout path into the bytes and break both byte-stability
/// and `--check` on a second clone. Project paths are always spelled with `/`,
/// including on Windows, so the same workspace renders the same bytes on both
/// OSes.
fn relative(path: &str, root: &Path) -> String {
    let candidate = Path::new(path);
    let roots = [root.to_path_buf(), std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf())];
    let stripped = roots
        .iter()
        .find_map(|base| candidate.strip_prefix(base).ok())
        .unwrap_or(candidate);
    let text = stripped.to_string_lossy().replace('\\', "/");
    if text.is_empty() {
        ".".to_string()
    } else {
        text
    }
}

/// Rebase an index's paths onto `root` before rendering. The model is cloned
/// so every other consumer of the index keeps the loader's own spelling.
pub fn rebase_paths(index: &IndexModel, root: &Path) -> IndexModel {
    let mut rebased = index.clone();
    for file in &mut rebased.files {
        *file = relative(file, root);
    }
    for symbol in &mut rebased.symbols {
        symbol.file = relative(&symbol.file, root);
    }
    for edge in &mut rebased.imports {
        edge.from = relative(&edge.from, root);
    }
    for test in &mut rebased.tests {
        test.file = relative(&test.file, root);
    }
    rebased
}

/// The commands an agent runs in a Yashy workspace, in the order it should
/// learn them: check, then test, then verify, then build.
const COMMANDS: &[(&str, &str)] = &[
    (
        "yashyc check <file.ya> --json",
        "type-check one file and print schema v1 diagnostics",
    ),
    ("yashyc test --json", "compile and run every program under `tests/`"),
    (
        "yashyc verify <file.ya> --json",
        "prove soundness; `build` and `run` refuse an unsound program",
    ),
    ("yashyc build <file.ya> -o <out>", "link a native binary"),
    (
        "yashyc explain <code>",
        "print the offline page for a diagnostic code",
    ),
];

/// The language's identity, stated once per generated file so an agent does
/// not reach for a feature the design excludes.
const RULES: &[&str] = &[
    "A declaration writes the type first: `let int x = 5;`, `fn add(int a, int b) -> int`. The name-first spelling `let x: int = 5;` is `E0109`.",
    "Errors are values: `Option[T]` for a missing value and `Result[T, E]` for a fallible call; `?` propagates. There are no exceptions.",
    "Ownership is explicit: `move` transfers, `defer` releases at scope exit, and arrays, maps, channels, mutexes and built strings use `.free()`.",
    "Patterns in binding position (`let`, `const`, `for`) are irrefutable; a refutable pattern there is `E0100` with the fix \"use `switch`\".",
    "There is no garbage collector, borrow checker, inheritance, `Drop`, operator overloading or implicit coercion. A type never gains a parent; a trait never gains fields.",
    "`switch` is exhaustive; every alternative of an or-pattern binds the same names with the same types (`E1002` otherwise).",
    "A private item in another module is `E0801`; a cross-file call needs `pub` and an `import`.",
];

/// The codes an agent meets first, with the one-line meaning it needs to act.
/// The long-form page is always `yashyc explain <code>`.
const DIAGNOSTICS: &[(&str, &str)] = &[
    ("E0100", "a refutable pattern in binding position, or a type mismatch"),
    ("E0109", "a name-first declaration; write the type first"),
    ("E0500", "use of a moved value"),
    ("E0801", "a private item called from another module"),
    ("E1000", "a linear value that is never released"),
    ("E1900", "a sandbox capability outside the allowlist"),
];

/// The public symbols of one file, in the index's order.
fn symbols_by_file(index: &IndexModel) -> BTreeMap<&str, Vec<&crate::index::Symbol>> {
    let mut by_file: BTreeMap<&str, Vec<&crate::index::Symbol>> = BTreeMap::new();
    for symbol in &index.symbols {
        if !symbol.is_public() {
            continue;
        }
        by_file.entry(symbol.file.as_str()).or_default().push(symbol);
    }
    for symbols in by_file.values_mut() {
        symbols.sort_by(|left, right| left.name.cmp(&right.name));
    }
    by_file
}

fn project_name(index: &IndexModel) -> String {
    index
        .files
        .iter()
        .find_map(|file| {
            std::path::Path::new(file)
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "workspace".to_string())
}

/// Render `AGENTS.md` for one workspace.
pub fn render_agents_md(index: &IndexModel) -> String {
    let project = project_name(index);
    let by_file = symbols_by_file(index);
    let mut out = String::new();
    out.push_str("# AGENTS.md\n\n");
    out.push_str(&format!(
        "This file describes `{project}` to a coding agent. It is generated by \
         `yashyc agent docs` from the workspace's own index, so it names the modules \
         and items that actually exist. Do not edit it by hand: change the code, then \
         regenerate. `yashyc agent docs --check` fails when the checked-in copy is stale.\n\n"
    ));

    out.push_str("## Commands\n\n```text\n");
    for (command, _) in COMMANDS {
        out.push_str(command);
        out.push('\n');
    }
    out.push_str("```\n\n");
    for (command, meaning) in COMMANDS {
        out.push_str(&format!("- `{command}`: {meaning}.\n"));
    }
    out.push('\n');

    out.push_str("## Module map\n\n");
    if by_file.is_empty() {
        out.push_str("No public items yet.\n\n");
    } else {
        out.push_str("| File | Public items |\n|---|---|\n");
        for (file, symbols) in &by_file {
            let names: Vec<String> = symbols
                .iter()
                .map(|symbol| format!("`{}`", symbol.name))
                .collect();
            out.push_str(&format!("| `{file}` | {} |\n", names.join(", ")));
        }
        out.push('\n');
        out.push_str("Signatures:\n\n");
        for (file, symbols) in &by_file {
            out.push_str(&format!("### `{file}`\n\n```text\n"));
            for symbol in symbols {
                out.push_str(&symbol.signature);
                out.push('\n');
            }
            out.push_str("```\n\n");
        }
    }

    out.push_str("## Rules\n\n");
    for rule in RULES {
        out.push_str(&format!("- {rule}\n"));
    }
    out.push('\n');

    out.push_str("## Diagnostics\n\n");
    out.push_str("Run `yashyc explain <code>` for the cause, a minimal example and the fix.\n\n");
    out.push_str("| Code | Meaning |\n|---|---|\n");
    for (code, meaning) in DIAGNOSTICS {
        out.push_str(&format!("| `{code}` | {meaning} |\n"));
    }
    out.push('\n');

    out.push_str("## Regenerating\n\n```text\nyashyc agent docs\nyashyc agent docs --check\n```\n");
    out
}

/// Render `llms.txt` for one workspace: the index an agent reads first.
pub fn render_llms_txt(index: &IndexModel) -> String {
    let project = project_name(index);
    let by_file = symbols_by_file(index);
    let mut out = String::new();
    out.push_str(&format!("# {project}\n\n"));
    out.push_str(
        "> Generated by `yashyc agent docs` from the workspace index. One line per \
         module; every name is a public item the compiler resolved.\n\n",
    );
    out.push_str("## Modules\n\n");
    if by_file.is_empty() {
        out.push_str("- No public items yet.\n");
    } else {
        for (file, symbols) in &by_file {
            let names: Vec<String> = symbols
                .iter()
                .map(|symbol| format!("`{}`", symbol.name))
                .collect();
            out.push_str(&format!("- [{file}]({file}): {}\n", names.join(", ")));
        }
    }
    if !index.tests.is_empty() {
        out.push_str("\n## Tests\n\n");
        for test in &index.tests {
            out.push_str(&format!("- [{0}]({0})\n", test.file));
        }
    }
    out
}
