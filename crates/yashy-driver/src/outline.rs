//! `yashyc outline`, `yashyc graph` and `yashyc search`: three views over the
//! index model of [`crate::index`].
//!
//! All three read the same model, so their answers cannot disagree: the
//! outline is the model's symbols in source order, the graph is its imports
//! plus the call edges the model carries, and search ranks the model's
//! symbols and doc text.

use yashy_common::Json;

use crate::index::{build_index, IndexModel};

/// The outline of one file: one line per symbol, in source order.
pub fn outline_of(model: &IndexModel, file: &str) -> Vec<String> {
    model
        .symbols
        .iter()
        .filter(|symbol| symbol.file == file)
        .map(|symbol| {
            let flags = match symbol.effects {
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
                        String::new()
                    } else {
                        format!("  [{}]", flags.join(", "))
                    }
                }
                None => "  [unknown]".to_string(),
            };
            format!("{}{}{}", symbol.signature, flags, "")
        })
        .collect()
}

/// The module graph:
/// `{"nodes":[…],"edges":[{"from","to","kind","span"}]}`. `kind` is `import`,
/// `call`, `owns`, `raises` or `capability`; every edge derived from a symbol's
/// source also carries the byte `span` of the occurrence it names.
pub fn graph_json(model: &IndexModel) -> Json {
    let mut nodes: Vec<String> = model.files.clone();
    nodes.sort();
    nodes.dedup();
    let mut edges = Vec::new();
    for import in &model.imports {
        let mut edge = Json::object();
        edge.set("from", Json::string(&import.from));
        edge.set("to", Json::string(import.path.join(".")));
        edge.set("kind", Json::string("import"));
        edges.push(edge);
    }
    for test in &model.tests {
        for call in &test.calls {
            let mut edge = Json::object();
            edge.set("from", Json::string(&test.file));
            edge.set("to", Json::string(call));
            edge.set("kind", Json::string("call"));
            edges.push(edge);
        }
    }
    // Owns and raises are additive edge kinds over the same symbol spans the
    // index renders. The names are lexer facts inside a symbol's own source:
    // allocation/release builtins for `owns`, `?` for fallible propagation.
    // Each edge carries the byte span of the occurrence it names, so a reader
    // can go to the call rather than to the enclosing symbol.
    for symbol in &model.symbols {
        let Ok(text) = std::fs::read_to_string(&symbol.file) else {
            continue;
        };
        let tokens = yashy_lexer::Lexer::new(&text)
            .tokenize()
            .unwrap_or_default();
        let mut seen: Vec<(String, String)> = Vec::new();
        for token in tokens {
            if token.span.start < symbol.span.start || token.span.start >= symbol.span.end {
                continue;
            }
            let name = text.get(token.span.start as usize..token.span.end as usize).unwrap_or("");
            let (kind, target) = match token.kind {
                yashy_lexer::TokenKind::Ident
                    if matches!(name, "alloc" | "free" | "global_alloc" | "arena_alloc" | "free_slice") =>
                {
                    ("owns", name.to_string())
                }
                yashy_lexer::TokenKind::Question => ("raises", "Result".to_string()),
                _ => continue,
            };
            if seen.iter().any(|(k, t)| k == kind && t == &target) {
                continue;
            }
            seen.push((kind.to_string(), target.clone()));
            let mut edge = Json::object();
            edge.set("from", Json::string(&symbol.name));
            edge.set("to", Json::string(&target));
            edge.set("kind", Json::string(kind));
            edge.set("span", span_json(token.span.start, token.span.end));
            edges.push(edge);
        }
        // A capability read is an edge from the symbol to the permission name,
        // one per read site: the index already knows the sites, so the graph
        // does not re-lex for them.
        for site in &symbol.capability_sites {
            let mut edge = Json::object();
            edge.set("from", Json::string(&symbol.name));
            edge.set("to", Json::string(&site.kind));
            edge.set("kind", Json::string("capability"));
            edge.set("span", span_json(site.start, site.end));
            edges.push(edge);
        }
    }
    let mut root = Json::object();
    root.set(
        "nodes",
        Json::array(nodes.into_iter().map(Json::string).collect()),
    );
    root.set("edges", Json::array(edges));
    // The graph carries the facts an agent asks about from a call site: what a
    // symbol is, what it does, what it promises and where its ownership and
    // unsafe obligations sit. The nodes and edges above stay schema v1; this
    // is an additive field rendered from the same symbol model `index --json`
    // uses, so the two surfaces cannot disagree.
    root.set(
        "symbols",
        Json::array(
            model
                .symbols
                .iter()
                .map(crate::index::symbol_json)
                .collect(),
        ),
    );
    root
}

/// A byte span rendered the same way the index renders a site.
fn span_json(start: u32, end: u32) -> Json {
    let mut span = Json::object();
    span.set("start", Json::number(start as i64));
    span.set("end", Json::number(end as i64));
    span
}

/// The graph restricted to nodes reachable from `from` within `depth` edges.
///
/// `edges` names the kinds to follow (`import`, `call`, `owns`, `raises`,
/// `capability`); an empty slice follows every kind. Edges are followed by
/// their `from`/`to` names; a symbol with no outgoing edge returns just itself.
/// The shape is the same as [`graph_json`], so a consumer does not need a
/// second parser.
pub fn graph_scope_json(model: &IndexModel, from: &str, depth: usize, edges: &[&str]) -> Json {
    fn field<'a>(value: &'a Json, key: &str) -> Option<&'a str> {
        let Json::Object(fields) = value else {
            return None;
        };
        let (_, found) = fields.iter().find(|(name, _)| name == key)?;
        match found {
            Json::String(text) => Some(text),
            _ => None,
        }
    }

    let root = graph_json(model);
    let Json::Object(fields) = &root else {
        unreachable!("graph_json always returns an object")
    };
    let Json::Array(all_edges) = fields
        .iter()
        .find(|(name, _)| name == "edges")
        .map(|(_, value)| value.clone())
        .unwrap_or_else(|| Json::Array(Vec::new()))
    else {
        unreachable!("graph_json always sets an edge array")
    };
    fn matches(source: &str, wanted: &str) -> bool {
        let plain = source.trim_start_matches("./");
        plain == wanted
            || std::path::Path::new(plain)
                .file_name()
                .and_then(|name| name.to_str())
                == Some(wanted)
    }

    let mut included = Vec::new();
    let mut seen = vec![from.to_string()];
    let mut frontier = vec![from.to_string()];
    for _ in 0..depth {
        let mut next = Vec::new();
        for edge in &all_edges {
            let kind = field(edge, "kind").unwrap_or("");
            if !edges.is_empty() && !edges.iter().any(|wanted| *wanted == kind) {
                continue;
            }
            let source = field(edge, "from").unwrap_or("");
            if !frontier.iter().any(|name| matches(source, name)) {
                continue;
            }
            included.push(edge.clone());
            if let Some(target) = field(edge, "to") {
                if !seen.iter().any(|name| name == target) {
                    seen.push(target.to_string());
                    next.push(target.to_string());
                }
            }
        }
        frontier = next;
        if frontier.is_empty() {
            break;
        }
    }
    let mut root = Json::object();
    root.set(
        "nodes",
        Json::array(seen.into_iter().map(Json::string).collect()),
    );
    root.set("edges", Json::array(included));
    root
}

/// Graphviz DOT for the same graph.
pub fn graph_dot(model: &IndexModel) -> String {
    let mut out = String::from("digraph yashyc {\n");
    for import in &model.imports {
        out.push_str(&format!(
            "  {:?} -> {:?} [label=\"import\"];\n",
            import.from,
            import.path.join(".")
        ));
    }
    for test in &model.tests {
        for call in &test.calls {
            out.push_str(&format!(
                "  {:?} -> {:?} [label=\"call\"];\n",
                test.file, call
            ));
        }
    }
    out.push_str("}\n");
    out
}

/// Search the symbols: an exact name match ranks before a prefix match,
/// which ranks before a doc match; ties break by file then span.
pub fn search(model: &IndexModel, query: &str) -> Vec<String> {
    let query = query.trim();
    if query.is_empty() {
        return Vec::new();
    }
    let mut exact: Vec<_> = model
        .symbols
        .iter()
        .filter(|symbol| symbol.name == query)
        .collect();
    let mut prefix: Vec<_> = model
        .symbols
        .iter()
        .filter(|symbol| symbol.name != query && symbol.name.starts_with(query))
        .collect();
    let mut doc: Vec<_> = model
        .symbols
        .iter()
        .filter(|symbol| {
            symbol.name != query
                && !symbol.name.starts_with(query)
                && symbol
                    .docs
                    .as_ref()
                    .map(|docs| docs.contains(query))
                    .unwrap_or(false)
        })
        .collect();
    let by_file_span = |a: &&crate::index::Symbol, b: &&crate::index::Symbol| {
        (&a.file, a.span.start).cmp(&(&b.file, b.span.start))
    };
    exact.sort_by(by_file_span);
    prefix.sort_by(by_file_span);
    doc.sort_by(by_file_span);
    exact
        .into_iter()
        .chain(prefix)
        .chain(doc)
        .map(|symbol| format!("{} {}", symbol.signature, symbol.file))
        .collect()
}

/// Load the model for a root, for the CLI.
pub fn load(root: &std::path::Path) -> Result<IndexModel, String> {
    build_index(root)
}
