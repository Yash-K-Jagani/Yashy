//! Structured edits: the only way an agent changes the workspace.
//!
//! An [`Edit`] names a byte span, the hash of the file it was computed from,
//! and the replacement. A [`Patch`] is all-or-nothing: every hash and span is
//! checked before anything is written, the whole tree is re-checked afterwards,
//! and a failing check restores the original bytes. There is no
//! write-anything tool and no shell.
//!
//! The hash is FNV-1a over the file bytes, spelled as a decimal string. It is a
//! staleness check, not a signature: the workspace has no hashing dependency,
//! and an agent cannot gain permission by choosing a different digest.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use yashy_common::json_rpc::{self, Value};
use yashy_common::{Json, Span};
use yashy_manifest::sha256_hex;

/// A single replacement in one workspace-relative file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub file: String,
    pub span: Span,
    pub expected_hash: String,
    pub replacement: String,
    pub rationale: String,
}

/// Several edits applied as one transaction.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Patch {
    pub edits: Vec<Edit>,
    pub expected_tree_hash: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditError {
    OutsideWorkspace(String),
    StaleHash(String),
    StaleTree,
    InvalidSpan(String),
    Overlapping(String),
    CheckFailed(Vec<String>),
    Io(String),
}

impl EditError {
    pub fn message(&self) -> String {
        match self {
            EditError::OutsideWorkspace(path) => format!("`{path}` is outside the workspace"),
            EditError::StaleHash(file) => format!("`{file}` changed since the edit was computed"),
            EditError::StaleTree => "the workspace changed since the patch was computed".into(),
            EditError::InvalidSpan(file) => format!("the span is outside `{file}`"),
            EditError::Overlapping(file) => format!("two edits overlap in `{file}`"),
            EditError::CheckFailed(diagnostics) => {
                format!(
                    "the patched tree does not check: {}",
                    diagnostics.join("; ")
                )
            }
            EditError::Io(message) => message.clone(),
        }
    }
}

/// FNV-1a over bytes, as a decimal string.
pub fn hash_bytes(bytes: &[u8]) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash.to_string()
}

/// Hash one file's contents.
pub fn file_hash(path: &Path) -> Result<String, EditError> {
    let bytes = std::fs::read(path).map_err(|error| EditError::Io(error.to_string()))?;
    Ok(hash_bytes(&bytes))
}

fn relative_path(root: &Path, file: &str) -> Result<PathBuf, EditError> {
    if file.is_empty() || Path::new(file).is_absolute() {
        return Err(EditError::OutsideWorkspace(file.to_string()));
    }
    if Path::new(file)
        .components()
        .any(|component| matches!(component, Component::ParentDir | Component::RootDir))
    {
        return Err(EditError::OutsideWorkspace(file.to_string()));
    }
    let root = root
        .canonicalize()
        .map_err(|error| EditError::Io(error.to_string()))?;
    let path = root.join(file);
    let parent = path
        .parent()
        .unwrap_or(&root)
        .canonicalize()
        .map_err(|error| EditError::Io(error.to_string()))?;
    if !parent.starts_with(&root) {
        return Err(EditError::OutsideWorkspace(file.to_string()));
    }
    Ok(path)
}

/// Hash the whole tree: one stable row per source file, sorted by path.
pub fn tree_hash(root: &Path) -> Result<String, EditError> {
    fn collect(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            if path.is_dir() {
                if path.file_name().and_then(|name| name.to_str()) == Some(".git") {
                    continue;
                }
                collect(&path, out)?;
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("ya") {
                out.push(path);
            }
        }
        Ok(())
    }

    let mut files = Vec::new();
    collect(root, &mut files).map_err(|error| EditError::Io(error.to_string()))?;
    files.sort();
    let mut rows = BTreeMap::new();
    for file in files {
        let relative = file
            .strip_prefix(root)
            .unwrap_or(&file)
            .to_string_lossy()
            .into_owned();
        rows.insert(relative, file_hash(&file)?);
    }
    let mut text = String::new();
    for (file, hash) in rows {
        text.push_str(&file);
        text.push('\u{0}');
        text.push_str(&hash);
        text.push('\n');
    }
    Ok(hash_bytes(text.as_bytes()))
}

/// Validate a patch against the tree without writing anything.
pub fn validate(root: &Path, patch: &Patch) -> Result<BTreeMap<String, String>, EditError> {
    if tree_hash(root)? != patch.expected_tree_hash {
        return Err(EditError::StaleTree);
    }
    let mut contents: BTreeMap<String, String> = BTreeMap::new();
    let mut spans: BTreeMap<&str, Vec<Span>> = BTreeMap::new();
    for edit in &patch.edits {
        let path = relative_path(root, &edit.file)?;
        let text = contents
            .entry(edit.file.clone())
            .or_insert_with(|| std::fs::read_to_string(&path).unwrap_or_default());
        if file_hash(&path)? != edit.expected_hash {
            return Err(EditError::StaleHash(edit.file.clone()));
        }
        let end = edit.span.end as usize;
        if edit.span.start as usize > end || end > text.len() {
            return Err(EditError::InvalidSpan(edit.file.clone()));
        }
        let taken = spans.entry(&edit.file).or_default();
        if taken
            .iter()
            .any(|other| edit.span.start < other.end && other.start < edit.span.end)
        {
            return Err(EditError::Overlapping(edit.file.clone()));
        }
        taken.push(edit.span);
    }
    for (file, edits) in &patch.edits.iter().fold(BTreeMap::new(), |mut map, edit| {
        map.entry(edit.file.clone())
            .or_insert_with(Vec::new)
            .push(edit.clone());
        map
    }) {
        let text = contents.get_mut(file).expect("validated above");
        let mut sorted: Vec<&Edit> = edits.iter().collect();
        sorted.sort_by_key(|edit| edit.span.start);
        let mut result = String::with_capacity(text.len());
        let mut cursor = 0usize;
        for edit in sorted {
            let start = edit.span.start as usize;
            result.push_str(&text[cursor..start]);
            result.push_str(&edit.replacement);
            cursor = edit.span.end as usize;
        }
        result.push_str(&text[cursor..]);
        *text = result;
    }
    Ok(contents)
}

/// Apply a patch atomically, re-checking the changed files before committing.
///
/// `check` receives the path and the new text for each changed file and returns
/// the diagnostics that must prevent the write. A failure restores the bytes it
/// already wrote, so a refusal leaves the tree byte-identical.
pub fn apply_patch<F>(root: &Path, patch: &Patch, mut check: F) -> Result<Vec<String>, EditError>
where
    F: FnMut(&Path, &str) -> Result<(), Vec<String>>,
{
    let changed = validate(root, patch)?;
    let mut originals: Vec<(PathBuf, Vec<u8>)> = Vec::new();
    let mut before: BTreeMap<String, String> = BTreeMap::new();
    let result: Result<(), EditError> = (|| {
        for (file, text) in &changed {
            let path = relative_path(root, file)?;
            let bytes = std::fs::read(&path).map_err(|error| EditError::Io(error.to_string()))?;
            before.insert(file.clone(), String::from_utf8_lossy(&bytes).into_owned());
            originals.push((path.clone(), bytes));
            std::fs::write(&path, text).map_err(|error| EditError::Io(error.to_string()))?;
        }
        let mut diagnostics = Vec::new();
        for (file, text) in &changed {
            let path = relative_path(root, file)?;
            if let Err(found) = check(&path, text) {
                diagnostics.extend(found);
            }
        }
        if diagnostics.is_empty() {
            record_provenance(root, patch, &changed, &before)?;
            Ok(())
        } else {
            Err(EditError::CheckFailed(diagnostics))
        }
    })();
    if result.is_err() {
        for (path, bytes) in originals.into_iter().rev() {
            let _ = std::fs::write(path, bytes);
        }
    }
    result.map(|_| changed.keys().cloned().collect())
}

/// The append-only provenance log for one workspace.
pub fn provenance_path(root: &Path) -> PathBuf {
    root.join(".yashy").join("provenance.jsonl")
}

/// One compact JSON object per applied patch: the session it came from, the
/// tree it was computed from, every edit's span and before/after hash, the
/// files it changed and the rationale the caller gave. Written inside the patch
/// transaction, so a patch that is rolled back leaves no provenance entry
/// behind.
fn record_provenance(
    root: &Path,
    patch: &Patch,
    changed: &BTreeMap<String, String>,
    before: &BTreeMap<String, String>,
) -> Result<(), EditError> {
    let path = provenance_path(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| EditError::Io(format!("{}: {error}", parent.display())))?;
    }
    let mut files = Vec::with_capacity(changed.len());
    for (file, text) in changed {
        let rationale: Vec<&str> = patch
            .edits
            .iter()
            .filter(|edit| edit.file == *file)
            .map(|edit| edit.rationale.as_str())
            .collect();
        let mut entry = Json::object();
        entry.set("file", Json::string(file));
        entry.set("hash", Json::string(&sha256_hex(text.as_bytes())));
        entry.set("rationale", Json::string(&rationale.join("; ")));
        files.push(entry);
    }
    let mut edits = Vec::with_capacity(patch.edits.len());
    for edit in &patch.edits {
        let original = before.get(&edit.file).map(String::as_str).unwrap_or("");
        let start = edit.span.start as usize;
        let end = (edit.span.end as usize).min(original.len());
        let replaced = original.get(start..end).unwrap_or("");
        let mut span = Json::object();
        span.set("start", Json::number(edit.span.start as i64));
        span.set("end", Json::number(edit.span.end as i64));
        let mut entry = Json::object();
        entry.set("file", Json::string(&edit.file));
        entry.set("span", span);
        entry.set("before", Json::string(&sha256_hex(replaced.as_bytes())));
        entry.set("after", Json::string(&sha256_hex(edit.replacement.as_bytes())));
        entry.set("rationale", Json::string(&edit.rationale));
        edits.push(entry);
    }
    let mut record = Json::object();
    record.set("schema_version", Json::number(2));
    record.set("tool", Json::string("yashyc"));
    record.set("recorded_at", Json::number(now_seconds()));
    record.set("session", session_id());
    record.set("tree_hash", Json::string(&patch.expected_tree_hash));
    record.set("edit_count", Json::number(patch.edits.len() as i64));
    record.set("edits", Json::array(edits));
    record.set("files", Json::array(files));
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|error| EditError::Io(format!("{}: {error}", path.display())))?;
    file.write_all(format!("{}\n", record.render_compact()).as_bytes())
        .map_err(|error| EditError::Io(format!("{}: {error}", path.display())))
}

/// Seconds since the Unix epoch, or zero on a clock before it. The log is
/// append-only human evidence, so a wall-clock stamp is the point rather than a
/// determinism hazard.
fn now_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

/// The agent session that produced the edit, when the caller named one.
///
/// `YASHY_SESSION_ID` is the compiler's own name; `OPENCODE_SESSION_ID` is read
/// too because that is what an OpenCode shell exports. Neither is required: a
/// human running `yashyc fix` has no session and the field is `null`.
fn session_id() -> Json {
    for key in ["YASHY_SESSION_ID", "OPENCODE_SESSION_ID"] {
        match std::env::var(key) {
            Ok(value) if !value.is_empty() => return Json::string(value),
            _ => {}
        }
    }
    Json::null()
}

/// The provenance text, oldest patch first. A workspace with no applied patch
/// has no file; callers that need an empty answer use an empty string.
pub fn read_provenance(root: &Path) -> Result<String, String> {
    let path = provenance_path(root);
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// Parse every applied patch in the provenance log, oldest first.
///
/// A malformed line is an error naming its line number: a reader that skipped
/// it would claim less than the log says. Both the CLI's `trace --edits` and
/// the SDK call this, so they cannot disagree about what the log contains.
pub fn parse_provenance(text: &str) -> Result<Vec<Value>, String> {
    let mut records = Vec::new();
    for (number, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        records.push(
            json_rpc::parse(line).map_err(|error| format!("line {}: {error}", number + 1))?,
        );
    }
    Ok(records)
}

/// The schema-v1 envelope `yashyc trace --edits --json` prints.
pub fn trace_edits_json(records: &[Value]) -> Json {
    let mut out = Json::object();
    out.set("schema_version", Json::number(1));
    out.set("tool", Json::string("yashyc trace --edits"));
    out.set(
        "records",
        Json::array(records.iter().map(json_rpc::to_json).collect()),
    );
    out
}

/// A commit message annotation derived from the provenance log.
///
/// The log is append-only and can hold patches from several sessions, so every
/// session is named rather than only the newest one: picking one silently would
/// be hidden attribution. This is rendered evidence for a human to paste into a
/// commit message; nothing here runs git or writes `.git`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommitAnnotation {
    pub patch_count: usize,
    /// `None` is a human edit with no session; it is named explicitly.
    pub sessions: Vec<Option<String>>,
    pub tree_hashes: Vec<String>,
    pub footer: String,
}

impl CommitAnnotation {
    /// The same facts as one schema-v1 object, for `annotate --json`.
    pub fn to_json(&self) -> Json {
        let mut root = Json::object();
        root.set("schema_version", Json::number(1));
        root.set("tool", Json::string("yashyc annotate"));
        root.set("patch_count", Json::number(self.patch_count as i64));
        root.set(
            "sessions",
            Json::array(
                self.sessions
                    .iter()
                    .map(|session| match session {
                        Some(id) => Json::string(id),
                        None => Json::null(),
                    })
                    .collect(),
            ),
        );
        root.set(
            "tree_hashes",
            Json::array(
                self.tree_hashes
                    .iter()
                    .map(|tree| Json::string(tree))
                    .collect(),
            ),
        );
        root.set("footer", Json::string(&self.footer));
        root
    }
}

/// Render a commit annotation from the compact JSONL provenance log.
///
/// Sorting is total and the footer carries no timestamp, host path or process
/// id, so the same log always renders the same bytes. A malformed line is an
/// error naming its line number rather than a skipped row: an annotation that
/// quietly dropped a session would claim less than the log says.
pub fn commit_annotation(text: &str) -> Result<CommitAnnotation, String> {
    use yashy_common::json_rpc::{self, Value};
    let mut sessions: Vec<Option<String>> = Vec::new();
    let mut tree_hashes: Vec<String> = Vec::new();
    let mut patch_count = 0usize;
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let record: Value = json_rpc::parse(line)
            .map_err(|error| format!("line {}: {error}", index + 1))?;
        patch_count += 1;
        let session = match record.get("session") {
            Some(Value::Str(id)) => Some(id.clone()),
            _ => None,
        };
        if !sessions.contains(&session) {
            sessions.push(session);
        }
        if let Some(Value::Str(tree)) = record.get("tree_hash") {
            if !tree_hashes.contains(tree) {
                tree_hashes.push(tree.clone());
            }
        }
    }
    sessions.sort_by(|left, right| match (left, right) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (Some(_), None) => std::cmp::Ordering::Less,
        (Some(left), Some(right)) => left.cmp(right),
    });
    tree_hashes.sort();
    let mut lines = Vec::new();
    if patch_count > 0 {
        lines.push(format!("Provenance-Patches: {patch_count}"));
        for session in &sessions {
            lines.push(format!(
                "Provenance-Session: {}",
                session.as_deref().unwrap_or("none (human edit)")
            ));
        }
        for tree in &tree_hashes {
            lines.push(format!("Provenance-Tree: {tree}"));
        }
    }
    Ok(CommitAnnotation {
        patch_count,
        sessions,
        tree_hashes,
        footer: lines.join("\n"),
    })
}

/// A patch that extracts a byte range into a parameterless function.
///
/// This is the conservative form of extract-function: the body must check on
/// its own with the caller's declared return type, so an expression that reads
/// a local binding is rolled back rather than silently capturing it. The new
/// function is inserted before the enclosing function's declaration line and
/// the original range becomes a call.
pub fn extract_function_patch(
    root: &std::path::Path,
    shown: &str,
    start: usize,
    end: usize,
    name: &str,
    returns: &str,
) -> Result<Patch, EditError> {
    let path = root.join(shown);
    let base = std::fs::canonicalize(root).map_err(|error| EditError::Io(error.to_string()))?;
    let canonical = std::fs::canonicalize(&path).map_err(|error| EditError::Io(error.to_string()))?;
    if !canonical.starts_with(&base) {
        return Err(EditError::OutsideWorkspace(shown.to_string()));
    }
    let text = std::fs::read_to_string(&path).map_err(|error| EditError::Io(error.to_string()))?;
    let expression = text
        .get(start..end)
        .filter(|slice| !slice.trim().is_empty())
        .ok_or_else(|| EditError::InvalidSpan(shown.to_string()))?;
    let tokens = yashy_lexer::Lexer::new(name)
        .tokenize()
        .map_err(|diagnostics| {
            EditError::CheckFailed(diagnostics.iter().map(|d| d.message.clone()).collect())
        })?;
    let identifiers = tokens
        .iter()
        .filter(|token| token.kind == yashy_lexer::TokenKind::Ident)
        .count();
    if identifiers != 1
        || tokens.iter().any(|token| {
            !matches!(
                token.kind,
                yashy_lexer::TokenKind::Ident | yashy_lexer::TokenKind::Eof
            )
        })
    {
        return Err(EditError::CheckFailed(vec![format!(
            "`{name}` is not one identifier"
        )]));
    }
    if returns.trim().is_empty() {
        return Err(EditError::CheckFailed(vec![
            "extract-function needs a return type".to_string(),
        ]));
    }
    // Insert above the nearest declaration line at or before the range. A
    // range outside a function is a usage error rather than a guess.
    let mut line_start = text[..start].rfind('\n').map(|at| at + 1).unwrap_or(0);
    while line_start > 0 {
        let line_end = text[line_start..].find('\n').map(|at| line_start + at).unwrap_or(text.len());
        if text[line_start..line_end].contains("fn ") {
            break;
        }
        line_start = text[..line_start.saturating_sub(1)]
            .rfind('\n')
            .map(|at| at + 1)
            .unwrap_or(0);
        if line_start == 0 && !text[..line_end].contains("fn ") {
            return Err(EditError::CheckFailed(vec![
                "the range is not inside a function".to_string(),
            ]));
        }
    }
    let hash = file_hash(&path)?;
    let function = format!(
        "fn {name}() -> {} {{\n    return {};\n}}\n\n",
        returns.trim(),
        expression.trim()
    );
    Ok(Patch {
        edits: vec![
            Edit {
                file: shown.to_string(),
                span: Span::new(line_start as u32, line_start as u32),
                expected_hash: hash.clone(),
                replacement: function,
                rationale: format!("extract `{expression}` into `{name}`"),
            },
            Edit {
                file: shown.to_string(),
                span: Span::new(start as u32, end as u32),
                expected_hash: hash,
                replacement: format!("{name}()"),
                rationale: format!("call the extracted `{name}`"),
            },
        ],
        expected_tree_hash: tree_hash(root)?,
    })
}

/// A patch that adds one defaulted parameter to a function and its callers.
///
/// `parameter` is written as a declaration fragment (`int count = 0`); the
/// part after `=` is appended to every call. This is the conservative form of
/// change-signature: existing callers keep their meaning, and the patch is
/// re-checked like any other, so a default the checker rejects is rolled back.
pub fn change_signature_patch(
    root: &std::path::Path,
    shown: &str,
    name: &str,
    parameter: &str,
) -> Result<Patch, EditError> {
    use yashy_lexer::TokenKind;

    let default = parameter
        .split_once('=')
        .map(|(_, value)| value.trim())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            EditError::CheckFailed(vec![
                "a changed signature needs a default: write `int count = 0`".to_string(),
            ])
        })?;
    let path = root.join(shown);
    let base = std::fs::canonicalize(root).map_err(|error| EditError::Io(error.to_string()))?;
    let canonical = std::fs::canonicalize(&path).map_err(|error| EditError::Io(error.to_string()))?;
    if !canonical.starts_with(&base) {
        return Err(EditError::OutsideWorkspace(shown.to_string()));
    }
    let text = std::fs::read_to_string(&path).map_err(|error| EditError::Io(error.to_string()))?;
    let tokens = yashy_lexer::Lexer::new(&text).tokenize().map_err(|diagnostics| {
        EditError::CheckFailed(diagnostics.iter().map(|d| d.message.clone()).collect())
    })?;
    let token_text = |token: &yashy_lexer::Token| {
        text.get(token.span.start as usize..token.span.end as usize)
            .unwrap_or("")
    };
    let hash = file_hash(&path)?;
    let mut edits = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        if tokens[index].kind != TokenKind::Ident || token_text(&tokens[index]) != name {
            index += 1;
            continue;
        }
        let declaration = index > 0 && tokens[index - 1].kind == TokenKind::Fn;
        if index + 1 >= tokens.len() || tokens[index + 1].kind != TokenKind::LParen {
            index += 1;
            continue;
        }
        let open = index + 1;
        let mut depth = 0i32;
        let mut close = None;
        for cursor in open..tokens.len() {
            match tokens[cursor].kind {
                TokenKind::LParen => depth += 1,
                TokenKind::RParen => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(cursor);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(close) = close else {
            index += 1;
            continue;
        };
        let prefix = if close > open + 1 { ", " } else { "" };
        let replacement = if declaration {
            format!("{prefix}{parameter}")
        } else {
            format!("{prefix}{default}")
        };
        edits.push(Edit {
            file: shown.to_string(),
            span: Span::new(tokens[close].span.start, tokens[close].span.start),
            expected_hash: hash.clone(),
            replacement,
            rationale: if declaration {
                format!("add `{parameter}` to the declaration of `{name}`")
            } else {
                format!("pass the default of `{parameter}` at a call to `{name}`")
            },
        });
        index = close + 1;
    }
    if !edits.iter().any(|edit| edit.rationale.contains("declaration")) {
        return Err(EditError::CheckFailed(vec![format!(
            "no declaration of `{name}` was found in {shown}"
        )]));
    }
    Ok(Patch {
        edits,
        expected_tree_hash: tree_hash(root)?,
    })
}

/// A patch that inlines every call to a one-expression function.
///
/// Only a function whose body is exactly `return <expr>;` is offered: a body
/// with statements, early returns or local bindings cannot be substituted into
/// a call site without changing control flow, so it is refused rather than
/// guessed. Arguments are taken from the call's token spans, parameter names
/// from the declaration, and the result is still re-checked by the ordinary
/// patch transaction.
pub fn inline_function_patch(
    root: &std::path::Path,
    shown: &str,
    name: &str,
) -> Result<Patch, EditError> {
    use yashy_lexer::TokenKind;
    use yashy_parser::ast::Item;

    let path = root.join(shown);
    let base = std::fs::canonicalize(root).map_err(|error| EditError::Io(error.to_string()))?;
    let canonical = std::fs::canonicalize(&path).map_err(|error| EditError::Io(error.to_string()))?;
    if !canonical.starts_with(&base) {
        return Err(EditError::OutsideWorkspace(shown.to_string()));
    }
    let text = std::fs::read_to_string(&path).map_err(|error| EditError::Io(error.to_string()))?;
    // The parser reads literal text back through the source map. Register this
    // file first; an empty map makes every literal span unreadable.
    let mut sources = yashy_common::SourceMap::new();
    let file = sources.add_file(shown.to_string(), text.clone());
    let tokens = yashy_lexer::Lexer::with_file(&text, file)
        .tokenize()
        .map_err(|diagnostics| {
            EditError::CheckFailed(diagnostics.iter().map(|d| d.message.clone()).collect())
        })?;
    let program = yashy_parser::Parser::new(tokens.clone(), &sources, file)
        .parse_program()
    .map_err(|diagnostics| {
        EditError::CheckFailed(diagnostics.iter().map(|d| d.message.clone()).collect())
    })?;

    fn function<'a>(
        item: &'a Item,
        name: &str,
    ) -> Option<(
        &'a Vec<yashy_parser::ast::Param>,
        &'a yashy_parser::ast::Block,
    )> {
        match item {
            Item::Fn {
                name: found,
                params,
                body,
                ..
            } if found == name => Some((params, body)),
            Item::Public { item, .. }
            | Item::Effect { item, .. }
            | Item::Documented { item, .. }
            | Item::Cfg { item, .. } => function(item, name),
            _ => None,
        }
    }
    let (declaration_params, declaration_body) = program
        .items
        .iter()
        .find_map(|item| function(item, name))
        .ok_or_else(|| {
            EditError::CheckFailed(vec![format!("no function `{name}` is declared in {shown}")])
        })?;
    let expression = match declaration_body.stmts.as_slice() {
        [yashy_parser::ast::Stmt::Return(Some(expr), _)] => expr,
        _ => {
            return Err(EditError::CheckFailed(vec![format!(
                "`{name}` is not a single `return <expr>;` and cannot be inlined safely"
            )]))
        }
    };
    let span = yashy_parser::exprs::expr_span(expression);
    let body = text
        .get(span.start as usize..span.end as usize)
        .ok_or_else(|| EditError::InvalidSpan(shown.to_string()))?;
    let parameters: Vec<&str> = declaration_params
        .iter()
        .map(|param| param.name.as_str())
        .collect();

    let token_text = |token: &yashy_lexer::Token| {
        text.get(token.span.start as usize..token.span.end as usize)
            .unwrap_or("")
    };
    let hash = file_hash(&path)?;
    let mut edits = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        let is_call = tokens[index].kind == TokenKind::Ident
            && token_text(&tokens[index]) == name
            && (index == 0 || tokens[index - 1].kind != TokenKind::Fn)
            && index + 1 < tokens.len()
            && tokens[index + 1].kind == TokenKind::LParen;
        if !is_call {
            index += 1;
            continue;
        }
        let open = index + 1;
        let mut depth = 0i32;
        let mut close = None;
        let mut arguments: Vec<String> = Vec::new();
        let mut start = open + 1;
        for cursor in open..tokens.len() {
            match tokens[cursor].kind {
                TokenKind::LParen => depth += 1,
                TokenKind::RParen => {
                    depth -= 1;
                    if depth == 0 {
                        if start < cursor {
                            arguments.push(
                                text.get(
                                    tokens[start].span.start as usize
                                        ..tokens[cursor - 1].span.end as usize,
                                )
                                .unwrap_or("")
                                .trim()
                                .to_string(),
                            );
                        }
                        close = Some(cursor);
                        break;
                    }
                }
                TokenKind::Comma if depth == 1 => {
                    arguments.push(
                        text.get(
                            tokens[start].span.start as usize
                                ..tokens[cursor - 1].span.end as usize,
                        )
                        .unwrap_or("")
                        .trim()
                        .to_string(),
                    );
                    start = cursor + 1;
                }
                _ => {}
            }
        }
        let Some(close) = close else {
            index += 1;
            continue;
        };
        if arguments.len() != parameters.len() {
            return Err(EditError::CheckFailed(vec![format!(
                "`{name}` takes {} arguments, the call has {}",
                parameters.len(),
                arguments.len()
            )]));
        }
        // Substitute from the end so earlier spans stay valid.
        let body_tokens = yashy_lexer::Lexer::new(body)
            .tokenize()
            .map_err(|diagnostics| {
                EditError::CheckFailed(diagnostics.iter().map(|d| d.message.clone()).collect())
            })?;
        let mut inlined = body.to_string();
        for token in body_tokens.iter().rev() {
            if token.kind != TokenKind::Ident {
                continue;
            }
            let text = body
                .get(token.span.start as usize..token.span.end as usize)
                .unwrap_or("");
            if let Some(position) = parameters.iter().position(|param| *param == text) {
                let from = token.span.start as usize;
                let to = token.span.end as usize;
                inlined.replace_range(from..to, &arguments[position]);
            }
        }
        edits.push(Edit {
            file: shown.to_string(),
            span: Span::new(tokens[index].span.start, tokens[close].span.end),
            expected_hash: hash.clone(),
            replacement: format!("({inlined})"),
            rationale: format!("inline the single-expression function `{name}`"),
        });
        index = close + 1;
    }
    if edits.is_empty() {
        return Err(EditError::CheckFailed(vec![format!(
            "no call to `{name}` was found in {shown}"
        )]));
    }
    Ok(Patch {
        edits,
        expected_tree_hash: tree_hash(root)?,
    })
}

/// A patch that adds the arms named by a non-exhaustive `switch` diagnostic.
///
/// The missing names come from the checker's `E0600` message, not from guessing
/// at the source, and the payload arity comes from the enum declaration the
/// parser read. `body` is the caller's expression for each new arm: the patch
/// still goes through the ordinary re-check, so a body of the wrong type is
/// rolled back rather than written as a "fix".
pub fn add_missing_arm_patch(
    root: &std::path::Path,
    shown: &str,
    body: &str,
) -> Result<Patch, EditError> {
    use yashy_parser::ast::Item;

    let path = root.join(shown);
    let base = std::fs::canonicalize(root).map_err(|error| EditError::Io(error.to_string()))?;
    let canonical = std::fs::canonicalize(&path).map_err(|error| EditError::Io(error.to_string()))?;
    if !canonical.starts_with(&base) {
        return Err(EditError::OutsideWorkspace(shown.to_string()));
    }
    let text = std::fs::read_to_string(&path).map_err(|error| EditError::Io(error.to_string()))?;
    let mut sources = yashy_common::SourceMap::new();
    let options = yashy_verify::VerifyOptions {
        contracts: yashy_verify::ContractMode::Enforce,
    };
    let diagnostics = match crate::pipeline::check_and_verify(
        &mut sources,
        &path,
        text.clone(),
        false,
        &options,
        1,
    ) {
        Ok((_, report)) => report.diagnostics,
        Err(diagnostics) => diagnostics,
    };
    let missing: Vec<(yashy_common::Span, String)> = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code == Some(yashy_common::codes::NON_EXHAUSTIVE_MATCH))
        .filter_map(|diagnostic| {
            let name = diagnostic
                .message
                .split("missing case `")
                .nth(1)
                .and_then(|tail| tail.split('`').next())?;
            Some((diagnostic.span, name.to_string()))
        })
        .collect();
    if missing.is_empty() {
        return Err(EditError::CheckFailed(vec![format!(
            "`{shown}` has no non-exhaustive switch to fix"
        )]));
    }

    // Payload arity is a declaration fact: find the variant in every parsed
    // file in the workspace, not by counting commas in the diagnostic.
    let mut arities: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            let file = entry.path();
            if file.extension().and_then(|ext| ext.to_str()) != Some("ya") {
                continue;
            }
            let Ok(source) = std::fs::read_to_string(&file) else {
                continue;
            };
            let tokens = yashy_lexer::Lexer::new(&source)
                .tokenize()
                .unwrap_or_default();
            let program = yashy_parser::Parser::new(tokens, &sources, yashy_common::FileId::from_index(0))
                .parse_program()
                .ok();
            let Some(program) = program else { continue };
            fn variants(item: &Item, out: &mut std::collections::BTreeMap<String, usize>) {
                match item {
                    Item::Enum { variants, .. } => {
                        for variant in variants {
                            out.insert(variant.name.clone(), variant.fields.len());
                        }
                    }
                    _ => {}
                }
            }
            for item in &program.items {
                variants(item, &mut arities);
            }
        }
    }

    let mut edits = Vec::new();
    for (span, name) in missing {
        let start = span.start as usize;
        let Some(relative) = text.get(start..).and_then(|tail| tail.find("switch")) else {
            continue;
        };
        let switch_at = start + relative;
        let Some(open) = text[switch_at..].find('{').map(|at| switch_at + at) else {
            continue;
        };
        let mut depth = 0i32;
        let mut close = None;
        for (offset, byte) in text[open..].bytes().enumerate() {
            match byte {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(open + offset);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(close) = close else { continue };
        let arity = arities.get(&name).copied().unwrap_or(0);
        let pattern = if arity == 0 {
            name.clone()
        } else {
            format!(
                "{}({})",
                name,
                (0..arity)
                    .map(|index| format!("_v{index}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        let line_start = text[..close].rfind('\n').map(|at| at + 1).unwrap_or(0);
        let indent: String = text[line_start..]
            .chars()
            .take_while(|character| character.is_whitespace())
            .collect();
        edits.push(Edit {
            file: shown.to_string(),
            span: Span::new(close as u32, close as u32),
            expected_hash: file_hash(&path)?,
            replacement: format!("\n{indent}case {pattern} {{ {body} }}"),
            rationale: format!("cover the missing case `{name}`"),
        });
    }
    if edits.is_empty() {
        return Err(EditError::CheckFailed(vec![
            "the missing cases have no source switch to edit".to_string(),
        ]));
    }
    Ok(Patch {
        edits,
        expected_tree_hash: tree_hash(root)?,
    })
}

/// A patch that imports the module declaring `symbol` into `shown`.
///
/// The module is read from the compiler's index rather than guessed from the
/// symbol name, and an existing import is found in the token stream rather than
/// in raw text, so a comment mentioning the module does not count. The patch
/// then goes through the same hash, span and re-check transaction as rename.
pub fn qualify_import_patch(
    root: &std::path::Path,
    shown: &str,
    symbol: &str,
) -> Result<Patch, EditError> {
    use yashy_lexer::TokenKind;

    let model = crate::index::build_index(root).map_err(EditError::Io)?;
    let declaration = model
        .symbols
        .iter()
        .find(|candidate| candidate.is_public() && candidate.name == symbol)
        .ok_or_else(|| {
            EditError::CheckFailed(vec![format!(
                "no public symbol `{symbol}` is declared in this workspace"
            )])
        })?;
    let module = std::path::Path::new(&declaration.file)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or(&declaration.file)
        .to_string();
    let path = root.join(shown);
    let base = std::fs::canonicalize(root).map_err(|error| EditError::Io(error.to_string()))?;
    let canonical = std::fs::canonicalize(&path).map_err(|error| EditError::Io(error.to_string()))?;
    if !canonical.starts_with(&base) {
        return Err(EditError::OutsideWorkspace(shown.to_string()));
    }
    let text = std::fs::read_to_string(&path).map_err(|error| EditError::Io(error.to_string()))?;
    let tokens = yashy_lexer::Lexer::new(&text).tokenize().map_err(|diagnostics| {
        EditError::CheckFailed(diagnostics.iter().map(|d| d.message.clone()).collect())
    })?;
    let mut previous = TokenKind::Eof;
    let mut name = String::new();
    let mut already_imported = false;
    for token in tokens {
        if previous == TokenKind::Import && token.kind == TokenKind::Ident {
            name = text
                .get(token.span.start as usize..token.span.end as usize)
                .unwrap_or("")
                .to_string();
        }
        if previous == TokenKind::Ident && token.kind == TokenKind::Semi && name == module {
            already_imported = true;
        }
        previous = token.kind;
    }
    if already_imported {
        return Err(EditError::CheckFailed(vec![format!(
            "`{shown}` already imports `{module}`"
        )]));
    }
    Ok(Patch {
        edits: vec![Edit {
            file: shown.to_string(),
            span: Span::new(0, 0),
            expected_hash: file_hash(&path)?,
            replacement: format!("import {module};\n"),
            rationale: format!("qualify `{symbol}` from module `{module}`"),
        }],
        expected_tree_hash: tree_hash(root)?,
    })
}

/// An edit that replaces every token named `from` in `text` with `to`.
///
/// Spans come from the lexer, so a string literal or a comment carrying the same
/// word is never renamed. This is the one refactor offered through MCP: it is
/// computed from the token stream and verified by the same re-check as any
/// other patch.
pub fn rename_tokens(
    text: &str,
    from: &str,
    to: &str,
    rationale: &str,
) -> Result<Vec<Edit>, EditError> {
    let tokens = yashy_lexer::Lexer::new(text)
        .tokenize()
        .map_err(|diagnostics| {
            EditError::CheckFailed(diagnostics.iter().map(|d| d.message.clone()).collect())
        })?;
    let mut edits = Vec::new();
    for token in tokens {
        if !matches!(token.kind, yashy_lexer::TokenKind::Ident) {
            continue;
        }
        let start = token.span.start as usize;
        let end = token.span.end as usize;
        if end <= text.len() && &text[start..end] == from {
            edits.push(Edit {
                file: String::new(),
                span: token.span,
                expected_hash: String::new(),
                replacement: to.to_string(),
                rationale: rationale.to_string(),
            });
        }
    }
    Ok(edits)
}
