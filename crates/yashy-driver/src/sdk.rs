//! The compiler's public API surface: one adapter per verb.
//!
//! The CLI, the LSP, the MCP server and the `yashy-sdk` crate all reach these
//! functions. There is no second parser, checker or renderer here: every call
//! is a thin adapter over a driver module that the command line also uses, and
//! JSON results are built by the same function both surfaces print. Keeping the
//! surface in the driver (rather than in a crate that depends on it) means the
//! command line can call it without a dependency cycle.

use std::path::{Path, PathBuf};

use yashy_common::{Diagnostic, FileId, Json, Severity, SourceMap, Span};
use yashy_verify::{ContractMode, VerifyOptions};

/// The result of a check: JSON in the same schema as `yashyc check --json`.
#[derive(Debug)]
pub struct CheckResult {
    pub success: bool,
    pub diagnostics: Vec<Diagnostic>,
}

impl CheckResult {
    pub fn to_json(&self) -> Json {
        let mut root = Json::object();
        root.set("schema_version", Json::number(1));
        root.set("tool", Json::string("yashyc"));
        root.set("success", Json::bool(self.success));
        root.set(
            "diagnostics",
            Json::array(
                self.diagnostics
                    .iter()
                    .map(diagnostic_json)
                    .collect(),
            ),
        );
        root
    }
}

/// The compact client view of one diagnostic.
pub fn diagnostic_json(diagnostic: &Diagnostic) -> Json {
    let mut entry = Json::object();
    entry.set(
        "severity",
        Json::string(format!("{:?}", diagnostic.severity).to_ascii_lowercase()),
    );
    entry.set(
        "code",
        match diagnostic.code {
            Some(code) => Json::string(code),
            None => Json::Null,
        },
    );
    entry.set("message", Json::string(&diagnostic.message));
    entry
}

/// Check and verify one source file, with the same options a build uses.
pub fn check(path: &Path, source: &str, enforce_contracts: bool) -> CheckResult {
    let mut sources = SourceMap::new();
    let options = VerifyOptions {
        contracts: if enforce_contracts {
            ContractMode::Enforce
        } else {
            ContractMode::Warn
        },
    };
    match crate::pipeline::check_and_verify(
        &mut sources,
        path,
        source.to_string(),
        false,
        &options,
        1,
    ) {
        Ok((_, report)) => CheckResult {
            success: report.error_count() == 0,
            diagnostics: report.diagnostics,
        },
        Err(diagnostics) => CheckResult {
            success: false,
            diagnostics,
        },
    }
}

/// Verify a source with contracts enforced. Same pipeline as `check`, with a
/// different promise mode; there is no second verifier.
pub fn verify(path: &Path, source: &str) -> CheckResult {
    check(path, source, true)
}

/// Build one source file into an executable at `out`.
pub fn build(
    source: &str,
    entry_name: &str,
    out: &Path,
    options: crate::pipeline::BuildOptions,
) -> Result<(), Vec<Diagnostic>> {
    let toolchain = crate::toolchain::detect().map_err(|error| {
        vec![Diagnostic::new(
            Severity::Error,
            FileId::from_index(0),
            Span::SYNTHETIC,
            error.to_string(),
        )]
    })?;
    crate::pipeline::compile_to_binary(source, entry_name, out, &toolchain, options)
}

/// The compiler's symbol index for a workspace, as JSON.
pub fn index(root: &Path) -> Result<Json, String> {
    crate::index::build_index(root).map(|model| crate::index::to_json(&model))
}

/// The typed index model, for callers that render both JSON and human views.
pub fn index_model(root: &Path) -> Result<crate::index::IndexModel, String> {
    crate::index::build_index(root)
}

/// The typed documentation model, for callers that render Markdown and JSON.
pub fn doc_model(root: &Path, private: bool) -> Result<crate::doc::DocModel, String> {
    crate::doc::build_doc(root, private)
}

/// The graph JSON for a model already obtained from this surface.
pub fn graph_from_model(model: &crate::index::IndexModel) -> Json {
    crate::outline::graph_json(model)
}

/// Semantic review against an index snapshot, as JSON.
pub fn review(root: &Path, baseline: &str) -> Result<Json, String> {
    crate::review::review(root, baseline).map(|review| review.to_json())
}

/// Impact from a review, as JSON.
pub fn impact(root: &Path, baseline: &str) -> Result<Json, String> {
    let review = crate::review::review(root, baseline)?;
    crate::impact::impact(root, baseline, &review).map(|impact| impact.to_json())
}

/// A token-budgeted context pack, as JSON.
pub fn context(root: &Path, task: &str, budget: usize) -> Result<Json, String> {
    crate::context::build_context(root, task, budget, None).map(|pack| pack.to_json())
}

/// The catalog entry for a code, as JSON, or `None` when the code is unknown.
pub fn explain(code: &str) -> Option<Json> {
    let entry = yashy_common::codes::find(code)?;
    Some(yashy_common::codes::to_json(
        entry,
        env!("CARGO_PKG_VERSION"),
    ))
}

/// A structured context pack, as JSON, with the same request the CLI builds.
pub fn pack(root: &Path, request: crate::pack::PackRequest) -> Result<Json, String> {
    crate::pack::context_pack(root, &request).map(|pack| pack.to_json())
}

/// The parsed edit log as `yashyc trace --edits --json` prints it.
pub fn trace_edits(root: &Path) -> Result<Json, String> {
    let text = crate::edit::read_provenance(root)?;
    let records = crate::edit::parse_provenance(&text)?;
    Ok(crate::edit::trace_edits_json(&records))
}

/// The commit annotation derived from a workspace's edit provenance.
pub fn annotate(root: &Path) -> Result<Json, String> {
    let text = crate::edit::read_provenance(root)?;
    crate::edit::commit_annotation(&text).map(|annotation| annotation.to_json())
}

/// The module and call graph, plus each symbol's facts.
pub fn graph(root: &Path) -> Result<Json, String> {
    crate::outline::load(root).map(|model| crate::outline::graph_json(&model))
}

/// The public documentation model, as `yashyc doc --json` prints it.
pub fn doc(root: &Path, private: bool) -> Result<Json, String> {
    crate::doc::build_doc(root, private).map(|model| crate::doc::to_json(&model))
}

/// The workspace root for a path: the nearest ancestor with `yashy.toml`.
pub fn workspace_root(path: &Path) -> PathBuf {
    let mut at = path.to_path_buf();
    loop {
        if at.join("yashy.toml").is_file() {
            return at;
        }
        if !at.pop() {
            return path.to_path_buf();
        }
    }
}

/// The verbs whose JSON is produced by exactly this module in every surface.
pub const PARITY_VERBS: [&str; 7] = [
    "explain", "index", "context", "annotate", "trace --edits", "graph", "doc",
];
