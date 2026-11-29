#![forbid(unsafe_code)]
//! The Yashy SDK: the compiler's verbs as library calls, not a second pipeline.
//!
//! This crate is now a re-export of [`yashy_driver::sdk`]. The adapter functions
//! live in the driver so the CLI, the LSP, the MCP server and library clients
//! can call one surface without a dependency cycle (a crate that depends on the
//! driver cannot in turn be depended on by it). Values are JSON where the CLI
//! prints JSON, so a client and the command line cannot drift.

pub use yashy_driver::sdk::{
    annotate, build, check, context, doc, diagnostic_json, explain, graph, impact, index, pack,
    review, trace_edits, verify, workspace_root, CheckResult, PARITY_VERBS,
};
