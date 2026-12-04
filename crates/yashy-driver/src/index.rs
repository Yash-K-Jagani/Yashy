//! The symbol index: one fact, two renderings.
//!
//! `yashyc index` walks a directory (or a single file), loads and checks every
//! program in it, and answers what the compiler knows about its symbols:
//! what they are, where they are, what they do, what they promise and what
//! they touch. The human table and the `--json` document are two renderings
//! of the same [`IndexModel`], so an agent and a person cannot drift.
//!
//! Every field the compiler does not know is `null`, never omitted and never
//! invented: a function in a file that does not check still gets a symbol,
//! whose effects and contracts are `null` because the verifier never ran.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::pipeline::check_and_verify;
use yashy_common::{FileId, Json, SourceMap, Span};
use yashy_lexer::{Lexer, TokenKind};
use yashy_parser::ast::Item;
use yashy_parser::Parser;
use yashy_sema::hir::{HirExpr, HirFn, HirItem, HirProgram, HirStmt};
use yashy_sema::ty::TypeKind;
use yashy_verify::{ContractMode, VerifyOptions};

/// One source site named on a symbol.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Site {
    pub kind: String,
    pub start: u32,
    pub end: u32,
}

/// Tokens that make a symbol's ownership or unsafe obligations visible.
///
/// These are lexer sites, not a whole-program ownership proof: a keyword in a
/// string or a comment cannot appear here, so every consumer names exactly
/// what the source says. The verifier remains the authority on whether the
/// obligations are satisfied.
pub fn sites_in(
    tokens: &[yashy_lexer::Token],
    source: &str,
    span: Span,
) -> (Vec<Site>, Vec<Site>) {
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
            TokenKind::Unsafe => unsafe_sites.push(Site {
                kind: "unsafe".into(),
                start: token.span.start,
                end: token.span.end,
            }),
            TokenKind::Move => ownership_sites.push(Site {
                kind: "move".into(),
                start: token.span.start,
                end: token.span.end,
            }),
            TokenKind::Defer => ownership_sites.push(Site {
                kind: "defer".into(),
                start: token.span.start,
                end: token.span.end,
            }),
            TokenKind::Ident if previous_dot && text == Some("free") => {
                ownership_sites.push(Site {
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

/// One symbol the compiler knows about.
#[derive(Clone, Debug)]
pub struct Symbol {
    pub name: String,
    pub kind: String,
    pub file: String,
    pub span: Span,
    pub signature: String,
    pub effects: Option<(bool, bool, bool)>,
    pub contracts: Vec<(String, String, Span)>,
    pub typestate: Option<String>,
    pub visibility: String,
    pub docs: Option<String>,
    /// Ownership obligations in this symbol's own source: `move`, `defer` and
    /// `.free()` sites, or empty when the symbol came from another module.
    pub ownership_sites: Vec<Site>,
    /// Unsafe sites in this symbol's own source.
    pub unsafe_sites: Vec<Site>,
    /// Manifest capability names read by a call in this symbol's own source.
    /// The names come from the manifest's closed set, so a string or a comment
    /// mentioning one is not a read.
    pub capability_reads: Vec<String>,
    /// Where each capability name is read, as `kind` = the capability name.
    /// A name can be read at more than one site; this is the span the graph
    /// edge points at, so an agent can go to the call instead of the symbol.
    pub capability_sites: Vec<Site>,
}

/// The spelling a `derive(..)` clause contributes to a symbol's signature.
/// Empty when the item wrote no clause, so unchanged items keep their old
/// signature byte-for-byte.
fn derive_suffix(names: &[String]) -> String {
    if names.is_empty() {
        String::new()
    } else {
        format!(" derive({})", names.join(", "))
    }
}

impl Symbol {
    pub fn is_public(&self) -> bool {
        self.visibility == "pub"
    }
}

/// One `import` edge.
#[derive(Clone, Debug)]
pub struct ImportEdge {
    pub from: String,
    pub path: Vec<String>,
    pub alias: Option<String>,
    pub span: Span,
}

/// A test program and the functions it calls.
#[derive(Clone, Debug)]
pub struct TestProgram {
    pub file: String,
    pub calls: Vec<String>,
}

/// The whole index, before either rendering.
#[derive(Clone, Debug, Default)]
pub struct IndexModel {
    pub files: Vec<String>,
    pub symbols: Vec<Symbol>,
    pub imports: Vec<ImportEdge>,
    pub tests: Vec<TestProgram>,
    /// The capability names declared by the root manifest, sorted. Part of
    /// the model so a review can compare two revisions without reading a
    /// second file.
    pub capabilities: Vec<String>,
}

/// The effects a `pure` check reads: nothing but this.
fn effect_of(
    effects: &BTreeMap<String, yashy_common::Effect>,
    name: &str,
) -> Option<(bool, bool, bool)> {
    effects
        .get(name)
        .map(|effect| (effect.io, effect.unsafe_, effect.async_))
}

/// `fn fetch(string url) -> Result[string, io.Error]` from the checked item.
pub fn signature_of(f: &HirFn) -> String {
    let params: Vec<String> = f
        .params
        .iter()
        .map(|param| format!("{} {}", param.ty, param.name))
        .collect();
    let ret = match &f.ret.kind {
        yashy_sema::ty::TypeKind::Task(inner) => inner.to_string(),
        _ => f.ret.to_string(),
    };
    let prefix = if f.is_async { "async fn " } else { "fn " };
    let name = f.name.rsplit('.').next().unwrap_or(&f.name).to_string();
    format!("{prefix}{name}({}) -> {ret}", params.join(", "))
}

/// One public generic function, rendered from the AST.
///
/// A generic function is not a value until a call says what its type
/// parameters are, so the checker keeps it in a table of schemes and never
/// builds a checked item for it: the HIR carries no entry, and the reference
/// the documentation renders has to come from the AST -- the declaration as the
/// source wrote it.
#[derive(Clone, Debug)]
pub struct GenericFn {
    pub name: String,
    pub signature: String,
    pub docs: Option<String>,
    pub span: Span,
}

/// The public generic functions a parsed file declares, in declaration order.
///
/// A generic function is invisible to the HIR, so this is the only place the
/// index and the documentation learn about one. The walk keeps the same facts
/// the AST holds: whether the item is `pub`, and the doc block above it.
pub fn generic_functions(program: &yashy_parser::ast::Program) -> Vec<GenericFn> {
    fn walk(item: &Item, public: bool, docs: Vec<String>, out: &mut Vec<GenericFn>) {
        match item {
            Item::Public { item, .. } => walk(item, true, docs, out),
            Item::Effect { item, .. } => walk(item, public, docs, out),
            Item::Documented { docs, item, .. } => walk(item, public, docs.clone(), out),
            // A `cfg` guards the item; the index describes the source, so the
            // guarded item is still a symbol the reader can find.
            Item::Cfg { item, .. } => walk(item, public, docs, out),
            Item::Fn {
                name,
                type_params,
                params,
                ret,
                span,
                ..
            } => {
                if !public || type_params.is_empty() {
                    return;
                }
                let type_list = type_params
                    .iter()
                    .map(|param| {
                        if param.bounds.is_empty() {
                            param.name.clone()
                        } else {
                            format!("{}: {}", param.name, param.bounds.join(" + "))
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                let arguments = params
                    .iter()
                    .map(|param| format!("{} {}", param.ty, param.name))
                    .collect::<Vec<_>>()
                    .join(", ");
                let returns = ret
                    .as_ref()
                    .map(|ty| ty.to_string())
                    .unwrap_or_else(|| "void".to_string());
                out.push(GenericFn {
                    name: name.clone(),
                    signature: format!("fn {name}[{type_list}]({arguments}) -> {returns}"),
                    docs: if docs.is_empty() {
                        None
                    } else {
                        Some(docs.join("\n"))
                    },
                    span: *span,
                });
            }
            _ => {}
        }
    }
    let mut found = Vec::new();
    for item in &program.items {
        walk(item, false, Vec::new(), &mut found);
    }
    found
}

/// The doc block above each `struct` and `enum` declaration, keyed by name.
///
/// Type documentation is an AST fact for the same reason `pub` is: the HIR
/// keeps the declaration's shape and drops the wrapper that carried the prose.
/// A name appears only when the declaration had a doc block.
pub fn type_docs(program: &yashy_parser::ast::Program) -> BTreeMap<String, String> {
    fn walk(item: &Item, docs: Vec<String>, out: &mut BTreeMap<String, String>) {
        match item {
            Item::Public { item, .. } => walk(item, docs, out),
            Item::Effect { item, .. } => walk(item, docs, out),
            Item::Cfg { item, .. } => walk(item, docs, out),
            Item::Documented { docs, item, .. } => walk(item, docs.clone(), out),
            Item::Struct { name, .. } | Item::Enum { name, .. } => {
                if !docs.is_empty() {
                    out.insert(name.clone(), docs.join("\n"));
                }
            }
            _ => {}
        }
    }
    let mut found = BTreeMap::new();
    for item in &program.items {
        walk(item, Vec::new(), &mut found);
    }
    found
}

/// Every name this function body calls, in first-use order, deduplicated.
fn calls_of(f: &HirFn, out: &mut Vec<String>) {
    fn walk(e: &HirExpr, out: &mut Vec<String>) {
        match e {
            HirExpr::Call { callee, args, .. } => {
                if let Some(name) = callee.last() {
                    if !out.iter().any(|seen| seen == name) {
                        out.push(name.clone());
                    }
                }
                for arg in args {
                    walk(arg, out);
                }
            }
            HirExpr::Binary { lhs, rhs, .. } => {
                walk(lhs, out);
                walk(rhs, out);
            }
            HirExpr::Unary { operand, .. } => walk(operand, out),
            HirExpr::Move(inner, ..) => walk(inner, out),
            HirExpr::Try { expr, .. } | HirExpr::Await { expr, .. } => walk(expr, out),
            HirExpr::Cast { expr, .. } => walk(expr, out),
            HirExpr::StructLit { fields, .. } => {
                for (_, value, _) in fields {
                    walk(value, out);
                }
            }
            HirExpr::SliceLit { elements, .. } => {
                for element in elements {
                    walk(element, out);
                }
            }
            HirExpr::FixedArrayLit { elements, .. } => {
                for element in elements {
                    walk(element, out);
                }
            }
            HirExpr::FieldAccess { base, .. } => walk(base, out),
            HirExpr::Index { base, index, .. } => {
                walk(base, out);
                walk(index, out);
            }
            HirExpr::Spawn { callee, args, .. } => {
                walk(callee, out);
                for arg in args {
                    walk(arg, out);
                }
            }
            _ => {}
        }
    }
    fn stmt(s: &HirStmt, out: &mut Vec<String>) {
        match s {
            HirStmt::Expr(e, ..) => walk(e, out),
            HirStmt::Var { init, .. } | HirStmt::Const { init, .. } => walk(init, out),
            HirStmt::Assign { value, .. } => walk(value, out),
            HirStmt::Return(Some(e), ..) => walk(e, out),
            HirStmt::Return(None, ..) => {}
            HirStmt::If {
                init,
                cond,
                then_block,
                else_block,
                ..
            } => {
                if let Some(init) = init {
                    stmt(init, out);
                }
                walk(cond, out);
                for inner in &then_block.stmts {
                    stmt(inner, out);
                }
                if let Some(block) = else_block {
                    for inner in &block.stmts {
                        stmt(inner, out);
                    }
                }
            }
            _ => {}
        }
    }
    for statement in &f.body.stmts {
        stmt(statement, out);
    }
}

/// One `.ya` file: the checked program's symbols plus the import edges.
/// Whether the HirFn `f` in `path`'s AST is `pub`.
pub fn is_public(path: &Path, f: &HirFn) -> bool {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(_) => return false,
    };
    let mut sources = SourceMap::new();
    let file = sources.add_file(path.to_string_lossy().into_owned(), text.clone());
    let tokens = Lexer::with_file(&text, file).tokenize().unwrap_or_default();
    let Ok(program) = Parser::new(tokens, &sources, file).parse_program() else {
        return false;
    };
    fn find(item: &Item, pubbed: bool, name: &str, span_start: u32) -> Option<bool> {
        match item {
            Item::Public { item, .. } => find(item, true, name, span_start),
            Item::Documented { item, .. } => find(item, pubbed, name, span_start),
            Item::Effect { item, .. } => find(item, pubbed, name, span_start),
            Item::Cfg { item, .. } => find(item, pubbed, name, span_start),
            Item::Fn {
                name: item_name,
                span,
                ..
            } => {
                if item_name == name && span.start == span_start {
                    Some(pubbed)
                } else {
                    None
                }
            }
            Item::Impl { methods, .. } => {
                for method in methods {
                    if let found @ Some(_) = find(method, pubbed, name, span_start) {
                        return found;
                    }
                }
                None
            }
            _ => None,
        }
    }
    for item in &program.items {
        if let Some(found) = find(
            item,
            false,
            &f.name.rsplit('.').next().unwrap_or(&f.name),
            f.span.start,
        ) {
            return found;
        }
    }
    false
}

fn collect_file(
    path: &Path,
    sources: &mut SourceMap,
    file: FileId,
    hir: &HirProgram,
    effects: &BTreeMap<String, yashy_common::Effect>,
    model: &mut IndexModel,
) {
    let file_text = sources.file(file).to_string();
    let display = path.to_string_lossy().replace('\\', "/");
    model.files.push(display.clone());
    // Visibility and doc blocks are the AST's facts; the HIR dropped the
    // `pub` wrapper, so read them from the parsed items.
    let tokens = Lexer::with_file(&file_text, file)
        .tokenize()
        .unwrap_or_default();
    // Keep the tokens: the same lexer pass also names each function's
    // ownership and unsafe sites below, and a string or comment must not be
    // mistaken for one.
    let program = Parser::new(tokens.clone(), sources, file)
        .parse_program()
        .unwrap_or(yashy_parser::ast::Program { items: Vec::new() });
    fn item_facts(
        item: &Item,
        pubbed: bool,
        docs: Vec<String>,
        out: &mut Vec<(String, Span, String, Option<String>)>,
    ) {
        match item {
            Item::Public { item, .. } => item_facts(item, true, docs, out),
            Item::Documented { docs, item, .. } => item_facts(item, pubbed, docs.clone(), out),
            Item::Effect { item, .. } => item_facts(item, pubbed, docs, out),
            Item::Cfg { item, .. } => item_facts(item, pubbed, docs, out),
            Item::Fn { name, span, .. } => out.push((
                name.clone(),
                *span,
                if pubbed {
                    "pub".to_string()
                } else {
                    "private".to_string()
                },
                if docs.is_empty() {
                    None
                } else {
                    Some(docs.join("\n"))
                },
            )),
            Item::Struct { name, span, .. } | Item::Enum { name, span, .. } => out.push((
                name.clone(),
                *span,
                if pubbed {
                    "pub".to_string()
                } else {
                    "private".to_string()
                },
                if docs.is_empty() {
                    None
                } else {
                    Some(docs.join("\n"))
                },
            )),
            Item::Impl { methods, .. } => {
                for method in methods {
                    item_facts(method, pubbed, docs.clone(), out);
                }
            }
            _ => {}
        }
    }
    let mut facts = Vec::new();
    for item in &program.items {
        item_facts(item, false, Vec::new(), &mut facts);
    }
    for item in &hir.items {
        match item {
            HirItem::Fn(f) => {
                let doc = if f.docs.is_empty() {
                    None
                } else {
                    Some(f.docs.join("\n"))
                };
                let (visibility, _) = facts
                    .iter()
                    .find(|(name, span, ..)| name == &f.name && span.start == f.span.start)
                    .map(|(_, _, visibility, _)| (visibility.clone(), ()))
                    .unwrap_or_else(|| ("private".to_string(), ()));
                let (unsafe_sites, ownership_sites) = if f.file == file {
                    sites_in(&tokens, &file_text, f.span)
                } else {
                    (Vec::new(), Vec::new())
                };
                model.symbols.push(Symbol {
                    name: f.name.clone(),
                    kind: "fn".to_string(),
                    file: display.clone(),
                    span: f.span,
                    signature: signature_of(f),
                    effects: effect_of(effects, &f.name),
                    contracts: f
                        .requires
                        .iter()
                        .map(|c| {
                            (
                                "requires".to_string(),
                                contract_text(sources, file, c.span),
                                c.span,
                            )
                        })
                        .chain(f.ensures.iter().map(|c| {
                            (
                                "ensures".to_string(),
                                contract_text(sources, file, c.span),
                                c.span,
                            )
                        }))
                        .collect(),
                    typestate: None,
                    visibility,
                    docs: doc,
                    ownership_sites,
                    unsafe_sites,
                    capability_reads: Vec::new(),
                    capability_sites: Vec::new(),
                });
            }
            HirItem::Struct(s) => {
                let (_, span, visibility, docs) = facts
                    .iter()
                    .find(|(name, span, ..)| name == &s.name && span.start == s.span.start)
                    .cloned()
                    .unwrap_or_else(|| (s.name.clone(), s.span, "private".to_string(), None));
                model.symbols.push(Symbol {
                    name: s.name.clone(),
                    kind: "struct".to_string(),
                    file: display.clone(),
                    span,
                    signature: format!("struct {}{}", s.name, derive_suffix(&s.derives)),
                    effects: None,
                    contracts: Vec::new(),
                    typestate: None,
                    visibility,
                    docs,
                    ownership_sites: Vec::new(),
                    unsafe_sites: Vec::new(),
                    capability_reads: Vec::new(),
                    capability_sites: Vec::new(),
                });
            }
            HirItem::Enum(e) => {
                let (_, span, visibility, docs) = facts
                    .iter()
                    .find(|(name, span, ..)| name == &e.name && span.start == e.span.start)
                    .cloned()
                    .unwrap_or_else(|| (e.name.clone(), e.span, "private".to_string(), None));
                model.symbols.push(Symbol {
                    name: e.name.clone(),
                    kind: "enum".to_string(),
                    file: display.clone(),
                    span,
                    signature: format!("enum {}{}", e.name, derive_suffix(&e.derives)),
                    effects: None,
                    contracts: Vec::new(),
                    typestate: None,
                    visibility,
                    docs,
                    ownership_sites: Vec::new(),
                    unsafe_sites: Vec::new(),
                    capability_reads: Vec::new(),
                    capability_sites: Vec::new(),
                });
            }
            HirItem::Import(_) => {}
            HirItem::Extern(_) => {}
        }
    }
    // A generic function has no HIR item, so the AST is where the index
    // learns about it. Its effects and contracts are unknown: the checker
    // never analysed a body, because there is no body to analyse until a call
    // says what the type parameters are.
    for function in generic_functions(&program) {
        model.symbols.push(Symbol {
            name: function.name,
            kind: "fn".to_string(),
            file: display.clone(),
            span: function.span,
            signature: function.signature,
            effects: None,
            contracts: Vec::new(),
            typestate: None,
            visibility: "pub".to_string(),
            docs: function.docs,
            ownership_sites: Vec::new(),
            unsafe_sites: Vec::new(),
            capability_reads: Vec::new(),
            capability_sites: Vec::new(),
        });
    }
    for item in &program.items {
        if let Item::Import { path, alias, span } = item {
            model.imports.push(ImportEdge {
                from: display.clone(),
                path: path.clone(),
                alias: alias.clone(),
                span: *span,
            });
        }
    }
}

fn contract_text(sources: &SourceMap, file: FileId, span: Span) -> String {
    sources
        .file(file)
        .get(span.start as usize..span.end as usize)
        .unwrap_or("")
        .trim()
        .to_string()
}

/// Walk `root` and index every `.ya` program in it.
pub fn build_index(root: &Path) -> Result<IndexModel, String> {
    let mut files = Vec::new();
    collect_ya_files(root, &mut files);
    files.sort();
    let mut model = IndexModel::default();
    for path in &files {
        // One source map per program: the query database requires module
        // file ids to be registered in order, so a map shared across
        // programs would hand it ids out of order.
        let mut sources = SourceMap::new();
        let entry_source = std::fs::read_to_string(path)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        // Not added to `sources` here: the loader registers the entry
        // itself, and a second registration would put its file id out of
        // order for the query database.
        let file = FileId::from_index(0);
        let checked = check_and_verify(
            &mut sources,
            path,
            entry_source.clone(),
            false,
            &VerifyOptions {
                contracts: ContractMode::Enforce,
            },
            1,
        );
        match checked {
            Ok((hir, report)) => {
                // The entry file is always the last one added for this
                // program; later imports are appended after it.
                collect_file(path, &mut sources, file, &hir, &report.effects, &mut model);
                if path
                    .components()
                    .any(|component| component.as_os_str() == "tests")
                {
                    let mut calls = Vec::new();
                    for item in &hir.items {
                        if let HirItem::Fn(f) = item {
                            calls_of(f, &mut calls);
                        }
                    }
                    model.tests.push(TestProgram {
                        file: path.to_string_lossy().replace('\\', "/"),
                        calls,
                    });
                }
            }
            Err(_) => {
                // A file that does not check is still indexed from its AST:
                // symbols with null effects and contracts.
                model.files.push(path.to_string_lossy().replace('\\', "/"));
                let tokens = Lexer::with_file(&entry_source, file)
                    .tokenize()
                    .unwrap_or_default();
                if let Ok(program) = Parser::new(tokens, &sources, file).parse_program() {
                    // The AST fallback describes the declaration as written:
                    // the wrapper carries `pub`, the item carries the name,
                    // the span and, for a type, its `derive` clause. The HIR
                    // path renders the same facts from the checked program,
                    // so a file that does not check is indexed, not skipped.
                    fn walk(item: &Item, pubbed: bool, path: &Path, out: &mut Vec<Symbol>) {
                        let (pubbed, item) = match item {
                            Item::Public { item, .. } => (true, item.as_ref()),
                            Item::Effect { item, .. }
                            | Item::Documented { item, .. }
                            | Item::Cfg { item, .. } => (pubbed, item.as_ref()),
                            other => (pubbed, other),
                        };
                        let (name, span, kind, signature) = match item {
                            Item::Fn { name, span, .. } => {
                                (name.clone(), *span, "fn", format!("fn {name}"))
                            }
                            Item::Struct {
                                name,
                                span,
                                derives,
                                ..
                            } => (
                                name.clone(),
                                *span,
                                "struct",
                                format!("struct {name}{}", derive_suffix(derives)),
                            ),
                            Item::Enum {
                                name,
                                span,
                                derives,
                                ..
                            } => (
                                name.clone(),
                                *span,
                                "enum",
                                format!("enum {name}{}", derive_suffix(derives)),
                            ),
                            _ => return,
                        };
                        out.push(Symbol {
                            name,
                            kind: kind.to_string(),
                            file: path.to_string_lossy().replace('\\', "/"),
                            span,
                            signature,
                            effects: None,
                            contracts: Vec::new(),
                            typestate: None,
                            visibility: if pubbed { "pub" } else { "private" }.to_string(),
                            docs: None,
                            ownership_sites: Vec::new(),
                            unsafe_sites: Vec::new(),
                            capability_reads: Vec::new(),
                            capability_sites: Vec::new(),
                        });
                    }
                    for item in &program.items {
                        walk(item, false, path, &mut model.symbols);
                    }
                }
            }
        }
    }
    model
        .symbols
        .sort_by(|a, b| (&a.file, a.span.start).cmp(&(&b.file, b.span.start)));
    model.files.sort();
    model.capabilities = std::fs::read_to_string(root.join("yashy.toml"))
        .ok()
        .and_then(|text| yashy_manifest::Manifest::parse(&text).ok())
        .and_then(|manifest| manifest.capabilities)
        .map(|set| {
            let mut names: Vec<String> = set
                .entries()
                .iter()
                .map(|(name, _)| name.to_string())
                .collect();
            names.sort();
            names
        })
        .unwrap_or_default();
    // Capability reads are manifest names used as identifiers inside a symbol's
    // own span. The manifest's closed set is the source of the names, so a
    // string or a comment that spells one is not reported as a read.
    for symbol in &mut model.symbols {
        if model.capabilities.is_empty() {
            break;
        }
        let path = Path::new(&symbol.file);
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        let tokens = Lexer::new(&text).tokenize().unwrap_or_default();
        for token in tokens {
            if token.kind != TokenKind::Ident
                || token.span.start < symbol.span.start
                || token.span.start >= symbol.span.end
            {
                continue;
            }
            let Some(name) = text.get(token.span.start as usize..token.span.end as usize) else {
                continue;
            };
            if model.capabilities.iter().any(|capability| capability == name) {
                if !symbol.capability_reads.iter().any(|read| read == name) {
                    symbol.capability_reads.push(name.to_string());
                }
                if !symbol
                    .capability_sites
                    .iter()
                    .any(|site| site.kind == name && site.start == token.span.start)
                {
                    symbol.capability_sites.push(Site {
                        kind: name.to_string(),
                        start: token.span.start,
                        end: token.span.end,
                    });
                }
            }
        }
    }
    Ok(model)
}

/// Walk `root` and collect every `.ya` file in it.
pub fn collect_files_from(dir: &Path, out: &mut Vec<PathBuf>) {
    collect_ya_files(dir, out);
}

fn collect_ya_files(dir: &Path, out: &mut Vec<PathBuf>) {
    if dir.is_file() {
        if dir.extension().and_then(|ext| ext.to_str()) == Some("ya") {
            out.push(dir.to_path_buf());
        }
        return;
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            if name != "target" && !name.starts_with('.') {
                collect_ya_files(&path, out);
            }
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("ya") {
            out.push(path);
        }
    }
}

/// The JSON envelope every command shares: `{"schema_version":1,"tool":"yashyc",…}`.
pub fn to_json(model: &IndexModel) -> Json {
    let mut root = Json::object();
    root.set("schema_version", Json::number(1));
    root.set("tool", Json::string("yashyc"));
    root.set(
        "files",
        Json::array(model.files.iter().map(|file| Json::string(file)).collect()),
    );
    root.set(
        "symbols",
        Json::array(
            model
                .symbols
                .iter()
                .map(|symbol| symbol_json(symbol))
                .collect(),
        ),
    );
    root.set(
        "imports",
        Json::array(
            model
                .imports
                .iter()
                .map(|edge| {
                    let mut entry = Json::object();
                    entry.set("from", Json::string(&edge.from));
                    entry.set(
                        "path",
                        Json::array(
                            edge.path
                                .iter()
                                .map(|segment| Json::string(segment))
                                .collect(),
                        ),
                    );
                    match &edge.alias {
                        Some(alias) => {
                            entry.set("alias", Json::string(alias));
                        }
                        None => {
                            entry.set("alias", Json::null());
                        }
                    }
                    entry
                })
                .collect(),
        ),
    );
    root.set(
        "tests",
        Json::array(
            model
                .tests
                .iter()
                .map(|test| {
                    let mut entry = Json::object();
                    entry.set("file", Json::string(&test.file));
                    entry.set(
                        "calls",
                        Json::array(test.calls.iter().map(|call| Json::string(call)).collect()),
                    );
                    entry
                })
                .collect(),
        ),
    );
    root.set(
        "capabilities",
        Json::array(
            model
                .capabilities
                .iter()
                .map(|name| Json::string(name))
                .collect(),
        ),
    );
    root
}

fn span_json(span: Span) -> Json {
    let mut entry = Json::object();
    entry.set("start", Json::number(span.start as i64));
    entry.set("end", Json::number(span.end as i64));
    entry
}

pub fn site_json(site: &Site) -> Json {
    let mut entry = Json::object();
    entry.set("kind", Json::string(&site.kind));
    entry.set("start", Json::number(site.start as i64));
    entry.set("end", Json::number(site.end as i64));
    entry
}

pub fn symbol_json(symbol: &Symbol) -> Json {
    let mut entry = Json::object();
    entry.set("name", Json::string(&symbol.name));
    entry.set("kind", Json::string(&symbol.kind));
    entry.set("file", Json::string(&symbol.file));
    entry.set("span", span_json(symbol.span));
    entry.set("signature", Json::string(&symbol.signature));
    match symbol.effects {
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
    entry.set(
        "contracts",
        Json::array(
            symbol
                .contracts
                .iter()
                .map(|(kind, text, span)| {
                    let mut entry = Json::object();
                    entry.set("kind", Json::string(kind));
                    entry.set("text", Json::string(text));
                    entry.set("span", span_json(*span));
                    entry
                })
                .collect(),
        ),
    );
    match &symbol.typestate {
        Some(text) => {
            entry.set("typestate", Json::string(text));
        }
        None => {
            entry.set("typestate", Json::null());
        }
    }
    entry.set(
        "ownership_sites",
        Json::array(symbol.ownership_sites.iter().map(site_json).collect()),
    );
    entry.set(
        "unsafe_sites",
        Json::array(symbol.unsafe_sites.iter().map(site_json).collect()),
    );
    entry.set(
        "capability_reads",
        Json::array(
            symbol
                .capability_reads
                .iter()
                .map(|name| Json::string(name))
                .collect(),
        ),
    );
    entry.set(
        "capability_sites",
        Json::array(symbol.capability_sites.iter().map(site_json).collect()),
    );
    entry.set("visibility", Json::string(&symbol.visibility));
    match &symbol.docs {
        Some(text) => {
            entry.set("docs", Json::string(text));
        }
        None => {
            entry.set("docs", Json::null());
        }
    }
    entry
}

/// The human table: the same model, one line per symbol.
pub fn render_human(model: &IndexModel) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "{} symbols in {} files\n",
        model.symbols.len(),
        model.files.len()
    ));
    for symbol in &model.symbols {
        let effects = match symbol.effects {
            Some((io, unsafe_, async_)) => {
                let mut flags = Vec::new();
                if io {
                    flags.push("io");
                }
                if unsafe_ {
                    flags.push("unsafe");
                }
                if async_ {
                    flags.push("async");
                }
                if flags.is_empty() {
                    "pure".to_string()
                } else {
                    flags.join(", ")
                }
            }
            None => "unknown".to_string(),
        };
        out.push_str(&format!(
            "{} {} {} [{}]\n",
            symbol.kind, symbol.name, symbol.signature, effects
        ));
    }
    out
}
