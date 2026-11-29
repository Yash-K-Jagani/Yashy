//! `yashyc doc`: the public surface rendered from the compiler's own tables.
//!
//! One fact, two renderings: `--json` emits the same model the Markdown is
//! rendered from. Items are sorted by (kind, name); the Markdown has no
//! paths in the body and no timestamps, so the same source produces
//! byte-identical output on both OSes and a CI job can assert the committed
//! docs are current.
//!
//! HTML is out of scope: an HTML renderer is a template engine and a CSS
//! surface, and this project has neither. The Markdown is what `llms.txt`
//! and the index already consume.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::pipeline::check_and_verify;
use yashy_common::{FileId, Json, SourceMap};
use yashy_lexer::Lexer;
use yashy_parser::Parser;
use yashy_sema::hir::{HirItem, HirProgram};
use yashy_verify::VerifyOptions;

/// One source site named on a documented item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocSite {
    pub kind: String,
    pub start: u32,
    pub end: u32,
}

/// One documented item.
#[derive(Clone, Debug)]
pub struct DocItem {
    pub name: String,
    pub kind: String,
    pub signature: String,
    pub docs: Option<String>,
    pub effects: Option<(bool, bool, bool)>,
    pub contracts: Vec<(String, String)>,
    /// Sites where this item enters unsafe code: an `unsafe` declaration or
    /// block, or an `unsafe` call.
    pub unsafe_sites: Vec<DocSite>,
    /// Sites where ownership is explicit: `move`, `defer` and `.free()` calls.
    pub ownership_sites: Vec<DocSite>,
}

/// Tokens that make an item's ownership or unsafe obligations visible.
///
/// These are lexer sites, not a whole-program ownership proof: a keyword in a
/// string or a comment cannot appear here, so the page names exactly what the
/// source says. The verifier remains the authority on whether the obligations
/// are satisfied.
fn sites_in(
    tokens: &[yashy_lexer::Token],
    source: &str,
    span: yashy_common::Span,
) -> (Vec<DocSite>, Vec<DocSite>) {
    use yashy_lexer::TokenKind;
    let mut unsafe_sites = Vec::new();
    let mut ownership_sites = Vec::new();
    let mut previous_dot = false;
    for token in tokens {
        if token.span.start < span.start || token.span.start >= span.end {
            previous_dot = token.kind == TokenKind::Dot;
            continue;
        }
        let text = source.get(token.span.start as usize..token.span.end as usize);
        match token.kind {
            TokenKind::Unsafe => unsafe_sites.push(DocSite {
                kind: "unsafe".into(),
                start: token.span.start,
                end: token.span.end,
            }),
            TokenKind::Move => ownership_sites.push(DocSite {
                kind: "move".into(),
                start: token.span.start,
                end: token.span.end,
            }),
            TokenKind::Defer => ownership_sites.push(DocSite {
                kind: "defer".into(),
                start: token.span.start,
                end: token.span.end,
            }),
            TokenKind::Ident if previous_dot && text == Some("free") => {
                ownership_sites.push(DocSite {
                    kind: "free".into(),
                    start: token.span.start,
                    end: token.span.end,
                });
            }
            _ => {}
        }
        previous_dot = token.kind == TokenKind::Dot;
    }
    (unsafe_sites, ownership_sites)
}

/// One module and its items.
#[derive(Clone, Debug)]
pub struct DocModule {
    pub name: String,
    pub items: Vec<DocItem>,
}

impl DocModel {
    /// Render every module into `out` and an `index.md` beside them.
    pub fn write_to(&self, out: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(out)?;
        for module in &self.modules {
            let mut text = format!("# {}\n", module.name);
            for item in &module.items {
                text.push_str(&format!(
                    "\n## {} {}\n\n```\n{}\n```\n",
                    item.kind, item.name, item.signature
                ));
                match &item.docs {
                    Some(docs) => text.push_str(&format!("\n{}\n", indented(docs))),
                    None => text.push_str("\nNo documentation.\n"),
                }
                if !item.unsafe_sites.is_empty() {
                    text.push_str("\nUnsafe sites: ");
                    text.push_str(
                        &item
                            .unsafe_sites
                            .iter()
                            .map(|site| format!("{} @ {}..{}", site.kind, site.start, site.end))
                            .collect::<Vec<_>>()
                            .join(", "),
                    );
                    text.push('\n');
                }
                if !item.ownership_sites.is_empty() {
                    text.push_str("\nOwnership sites: ");
                    text.push_str(
                        &item
                            .ownership_sites
                            .iter()
                            .map(|site| format!("{} @ {}..{}", site.kind, site.start, site.end))
                            .collect::<Vec<_>>()
                            .join(", "),
                    );
                    text.push('\n');
                }
            }
            std::fs::write(out.join(format!("{}.md", module.name)), text)?;
        }
        let mut index = String::from("# Modules\n");
        for module in &self.modules {
            index.push_str(&format!("- [{0}]({0}.md)\n", module.name));
        }
        std::fs::write(out.join("index.md"), index)
    }
}

/// The whole documentation model.
#[derive(Clone, Debug, Default)]
pub struct DocModel {
    pub modules: Vec<DocModule>,
}

/// Build the model for a root: check every program, keep the public items.
pub fn build_doc(root: &Path, private: bool) -> Result<DocModel, String> {
    let mut files = Vec::new();
    crate::index::collect_files_from(root, &mut files);
    files.sort();
    let mut model = DocModel::default();
    for path in &files {
        let entry_source = std::fs::read_to_string(path)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        let mut sources = SourceMap::new();
        let checked = crate::pipeline::check_and_verify(
            &mut sources,
            path,
            entry_source.clone(),
            false,
            &VerifyOptions {
                contracts: yashy_verify::ContractMode::Enforce,
            },
            1,
        );
        let Ok((hir, report)) = checked else {
            continue;
        };
        // The loader numbers files after resolving imports, so the entry is not
        // necessarily file zero. Find the id of the text we opened before
        // asking which HIR items belong to it: a site from another module must
        // never be reported against this file's bytes.
        let entry_file = (0..sources.len() as u32)
            .map(FileId::from_index)
            .find(|id| sources.file(*id) == entry_source);
        let module = doc_module(path, &hir, &report.effects, private, &entry_source, entry_file);
        if !module.items.is_empty() || private {
            model.modules.push(module);
        }
    }
    model.modules.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(model)
}

/// The index command's file collector, shared so `index` and `doc` agree on
/// which programs exist.
pub fn module_name(path: &Path) -> String {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("module")
        .to_string()
}

fn doc_module(
    path: &Path,
    hir: &HirProgram,
    effects: &BTreeMap<String, yashy_common::Effect>,
    private: bool,
    source: &str,
    entry_file: Option<FileId>,
) -> DocModule {
    let mut items: Vec<DocItem> = Vec::new();
    // The HIR keeps each item's file and span. Sites can only be read from the
    // source that span indexes, so an item from an imported module keeps empty
    // site lists rather than being reported against the wrong text.
    let tokens = Lexer::with_file(source, FileId::from_index(0))
        .tokenize()
        .unwrap_or_default();
    for item in &hir.items {
        match item {
            HirItem::Fn(f) => {
                // Visibility is not in the HIR; the item this function was
                // declared from decides. The index answers the same question
                // from the same model: a private item is skipped unless
                // `--private` was asked.
                let public = crate::index::is_public(path, f);
                if !public && !private {
                    continue;
                }
                let docs = if f.docs.is_empty() {
                    None
                } else {
                    Some(f.docs.join("\n"))
                };
                let (unsafe_sites, ownership_sites) = match entry_file {
                    Some(id) if f.file == id => sites_in(&tokens, source, f.span),
                    _ => (Vec::new(), Vec::new()),
                };
                items.push(DocItem {
                    name: f.name.clone(),
                    kind: "fn".to_string(),
                    signature: crate::index::signature_of(f),
                    docs,
                    effects: effects
                        .get(&f.name)
                        .map(|effect| (effect.io, effect.unsafe_, effect.async_)),
                    contracts: f
                        .requires
                        .iter()
                        .map(|_| ("requires".to_string(), String::new()))
                        .chain(
                            f.ensures
                                .iter()
                                .map(|_| ("ensures".to_string(), String::new())),
                        )
                        .collect(),
                    unsafe_sites,
                    ownership_sites,
                });
            }
            HirItem::Struct(s) => items.push(DocItem {
                name: s.name.clone(),
                kind: "struct".to_string(),
                signature: format!("struct {}", s.name),
                docs: None,
                effects: None,
                contracts: Vec::new(),
                unsafe_sites: Vec::new(),
                ownership_sites: Vec::new(),
            }),
            HirItem::Enum(e) => items.push(DocItem {
                name: e.name.clone(),
                kind: "enum".to_string(),
                signature: format!("enum {}", e.name),
                docs: None,
                effects: None,
                contracts: Vec::new(),
                unsafe_sites: Vec::new(),
                ownership_sites: Vec::new(),
            }),
            _ => {}
        }
    }
    // A generic function has no HIR item: the checker keeps it as a scheme
    // until a call says what its type parameters are. The reference still has
    // to show it, so it is rendered from the AST -- the declaration as the
    // source wrote it. The same parse carries the doc block above each struct
    // and enum, which the HIR also drops.
    if let Some(program) = parse_source(source) {
        for function in crate::index::generic_functions(&program) {
            items.push(DocItem {
                name: function.name,
                kind: "fn".to_string(),
                signature: function.signature,
                docs: function.docs,
                effects: None,
                contracts: Vec::new(),
                unsafe_sites: Vec::new(),
                ownership_sites: Vec::new(),
            });
        }
        let type_docs = crate::index::type_docs(&program);
        for item in &mut items {
            if item.docs.is_none() {
                item.docs = type_docs.get(&item.name).cloned();
            }
        }
    }
    items.sort_by(|a, b| (&a.kind, &a.name).cmp(&(&b.kind, &b.name)));
    DocModule {
        name: module_name(path),
        items,
    }
}

/// The parsed source, or `None` when it does not parse.
///
/// A file that does not parse has no generic functions and no type doc blocks
/// to report; the checker has already said why.
fn parse_source(source: &str) -> Option<yashy_parser::ast::Program> {
    let mut sources = SourceMap::new();
    let file = sources.add_file("stdlib.ya".to_string(), source.to_string());
    let tokens = Lexer::with_file(source, file)
        .tokenize()
        .unwrap_or_default();
    Parser::new(tokens, &sources, file).parse_program().ok()
}

/// The JSON form of the model.
pub fn to_json(model: &DocModel) -> Json {
    let mut root = Json::object();
    root.set("schema_version", Json::number(1));
    root.set("tool", Json::string("yashyc"));
    root.set(
        "modules",
        Json::array(
            model
                .modules
                .iter()
                .map(|module| {
                    let mut entry = Json::object();
                    entry.set("name", Json::string(&module.name));
                    entry.set(
                        "items",
                        Json::array(
                            module
                                .items
                                .iter()
                                .map(|item| {
                                    let mut entry = Json::object();
                                    entry.set("name", Json::string(&item.name));
                                    entry.set("kind", Json::string(&item.kind));
                                    entry.set("signature", Json::string(&item.signature));
                                    match &item.docs {
                                        Some(text) => {
                                            entry.set("docs", Json::string(text));
                                        }
                                        None => {
                                            entry.set("docs", Json::null());
                                        }
                                    }
                                    match item.effects {
                                        Some((io, unsafe_, async_)) => {
                                            let mut effects = Json::object();
                                            effects.set("io", Json::bool(io));
                                            effects.set("unsafe", Json::bool(unsafe_));
                                            effects.set("async", Json::bool(async_));
                                            entry.set("effects", effects);
                                        }
                                        None => {
                                            entry.set("effects", Json::null());
                                        }
                                    }
                                    let sites = |sites: &[DocSite]| {
                                        Json::array(
                                            sites
                                                .iter()
                                                .map(|site| {
                                                    let mut entry = Json::object();
                                                    entry.set(
                                                        "kind",
                                                        Json::string(&site.kind),
                                                    );
                                                    entry.set(
                                                        "start",
                                                        Json::number(site.start as i64),
                                                    );
                                                    entry.set(
                                                        "end",
                                                        Json::number(site.end as i64),
                                                    );
                                                    entry
                                                })
                                                .collect(),
                                        )
                                    };
                                    entry.set(
                                        "contracts",
                                        Json::array(
                                            item.contracts
                                                .iter()
                                                .map(|(kind, text)| {
                                                    let mut entry = Json::object();
                                                    entry.set("kind", Json::string(kind));
                                                    entry.set("detail", Json::string(text));
                                                    entry
                                                })
                                                .collect(),
                                        ),
                                    );
                                    entry.set("unsafe_sites", sites(&item.unsafe_sites));
                                    entry.set("ownership_sites", sites(&item.ownership_sites));
                                    entry.set("typestate", Json::null());
                                    entry
                                })
                                .collect(),
                        ),
                    );
                    entry
                })
                .collect(),
        ),
    );
    root
}

/// Escape a doc line that starts with `#` or `|` so it cannot become a
/// heading or a table row in the surrounding document.
fn indented(text: &str) -> String {
    text.lines()
        .map(|line| {
            if line.starts_with('#') || line.starts_with('|') {
                format!("    {line}")
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}
