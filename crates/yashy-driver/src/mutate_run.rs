//! `yashyc mutate run`: execute mutation campaigns against one program.
//!
//! A campaign applies each mutant the walker finds — operator swaps,
//! literal tweaks, `Some`→`None`, dropped `?`/`move`, swapped switch-arm
//! bodies, deleted `.free()` statements — by splicing the change into the
//! source text at the mutant's span, then rebuilds and reruns the program.
//! The verdict vocabulary is the report's: a mutant that does not build is
//! killed (no test can pass against a program that does not compile), a
//! nonzero exit or a nonzero leak report is killed, a timeout is reported
//! separately, and anything else survived. Equivalence is never guessed:
//! `equivalent` stays zero and a surviving mutant the reader believes
//! equivalent is the reader's fact to record, not the runner's.
//!
//! The target is one self-contained program (the shape every test program
//! in this repository already has). Its directory is prepended to
//! `YASHY_PATH` for mutant builds so sibling-module imports keep resolving
//! to the unmutated originals.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use yashy_common::{FileId, Json, SourceMap, Span};
use yashy_lexer::Lexer;
use yashy_mutate::MutationReport;
use yashy_parser::ast::{
    Block, CallArg, Expr, InterpPart, Item, Literal, Program, SliceElement, Stmt, SwitchArm,
};
use yashy_parser::Parser;

/// One textual replacement: the byte range `[start, end)` becomes
/// `replacement`. Ranges come from AST spans, so they land on character
/// boundaries by construction.
#[derive(Clone, Debug)]
pub struct Edit {
    pub start: usize,
    pub end: usize,
    pub replacement: String,
}

/// One mutation site: an operator, where it sits, and the edits that apply
/// it. A site may carry several edits (an arm swap exchanges two bodies).
#[derive(Clone, Debug)]
pub struct Site {
    pub operator: String,
    pub line: u32,
    pub col: u32,
    pub edits: Vec<Edit>,
}

/// How one mutant came out.
#[derive(Clone, Debug)]
pub struct MutantOutcome {
    pub operator: String,
    pub line: u32,
    pub col: u32,
    pub verdict: &'static str,
    pub reason: &'static str,
}

/// The whole campaign: counts plus the per-mutant record.
#[derive(Clone, Debug)]
pub struct CampaignReport {
    pub counts: MutationReport,
    pub mutants: Vec<MutantOutcome>,
}

impl CampaignReport {
    /// The schema-v1 report plus the per-mutant record a reader needs to
    /// act on a survivor.
    pub fn to_json(&self) -> Json {
        let mut report = self.counts.to_json();
        let entries: Vec<Json> = self
            .mutants
            .iter()
            .map(|mutant| {
                let mut object = Json::object();
                object.set("operator", Json::string(&mutant.operator));
                object.set("line", Json::number(mutant.line as i64));
                object.set("column", Json::number(mutant.col as i64));
                object.set("verdict", Json::string(mutant.verdict));
                object.set("reason", Json::string(mutant.reason));
                object
            })
            .collect();
        report.set("mutants", Json::array(entries));
        report
    }
}

/// Why a campaign could not run.
#[derive(Clone, Debug)]
pub enum CampaignError {
    /// The unmutated program does not parse, build or pass: a campaign
    /// against it would measure the target, not the suite.
    Baseline(String),
    /// The runner itself failed (no compiler binary, no temp directory).
    Internal(String),
}

impl std::fmt::Display for CampaignError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CampaignError::Baseline(message) => write!(f, "{message}"),
            CampaignError::Internal(message) => write!(f, "{message}"),
        }
    }
}

/// Campaign knobs.
#[derive(Clone, Debug)]
pub struct CampaignOptions {
    /// Per-mutant wall-clock budget.
    pub timeout: Duration,
    /// Run only this operator's mutants, when set.
    pub operator: Option<String>,
}

fn expr_span(expr: &Expr) -> Span {
    match expr {
        Expr::Literal(_, s)
        | Expr::Ident(_, s)
        | Expr::Binary { span: s, .. }
        | Expr::Range { span: s, .. }
        | Expr::CompareChain { span: s, .. }
        | Expr::Is { span: s, .. }
        | Expr::UnsafeBlock { span: s, .. }
        | Expr::Unary { span: s, .. }
        | Expr::Move(_, s)
        | Expr::Call { span: s, .. }
        | Expr::StructLit { span: s, .. }
        | Expr::SliceLit { span: s, .. }
        | Expr::FieldAccess { span: s, .. }
        | Expr::Index { span: s, .. }
        | Expr::FixedArrayLit { span: s, .. }
        | Expr::TupleLit { span: s, .. }
        | Expr::IndexRange { span: s, .. }
        | Expr::Interp { span: s, .. }
        | Expr::Cast { span: s, .. }
        | Expr::Try { span: s, .. }
        | Expr::Await { span: s, .. }
        | Expr::Spawn { span: s, .. }
        | Expr::SwitchExpr { span: s, .. }
        | Expr::MethodCall { span: s, .. }
        | Expr::Lambda { span: s, .. }
        | Expr::TypePath { span: s, .. }
        | Expr::TypePathCall { span: s, .. }
        | Expr::ArrayComp { span: s, .. }
        | Expr::MapComp { span: s, .. } => *s,
    }
}

/// The byte range one expression covers in the source.
fn range_of(span: Span) -> (usize, usize) {
    (span.start as usize, span.end as usize)
}

/// Find an operator token inside `src[lo..hi]` — the gap between two operand
/// spans holds nothing but the operator and its spacing.
fn find_operator(src: &str, lo: usize, hi: usize, symbol: &str) -> Option<Edit> {
    let region = src.get(lo..hi)?;
    let at = region.find(symbol)?;
    Some(Edit {
        start: lo + at,
        end: lo + at + symbol.len(),
        replacement: String::new(),
    })
}

struct Collector<'a> {
    src: &'a str,
    sources: &'a SourceMap,
    file: FileId,
    sites: Vec<Site>,
}

impl<'a> Collector<'a> {
    fn push(&mut self, operator: &str, span: Span, mut edits: Vec<Edit>) {
        if edits.is_empty() {
            return;
        }
        edits.sort_by_key(|edit| edit.start);
        let location = self.sources.locate(self.file, span);
        self.sites.push(Site {
            operator: operator.to_string(),
            line: location.line,
            col: location.col,
            edits,
        });
    }

    /// Convert one AST mutant of `original` into source edits.
    fn convert(&mut self, original: &Expr, mutant: &yashy_mutate::Mutant) {
        let span = expr_span(original);
        let edits = match (original, &mutant.expr) {
            (Expr::Binary { op, lhs, rhs, .. }, Expr::Binary { op: replaced, .. }) => {
                let (lo, _) = range_of(expr_span(lhs));
                let (_, hi) = range_of(expr_span(rhs));
                find_operator(self.src, lo, hi, op.symbol()).map(|mut edit| {
                    edit.replacement = replaced.symbol().to_string();
                    vec![edit]
                })
            }
            (
                Expr::CompareChain { operands, ops, .. },
                Expr::CompareChain { ops: replaced, .. },
            ) => ops.iter().enumerate().find_map(|(index, op)| {
                if replaced[index] == *op {
                    return None;
                }
                let lo = range_of(expr_span(&operands[index])).1;
                let hi = range_of(expr_span(&operands[index + 1])).0;
                find_operator(self.src, lo, hi, op.symbol()).map(|mut edit| {
                    edit.replacement = replaced[index].symbol().to_string();
                    vec![edit]
                })
            }),
            (Expr::Literal(_, _), Expr::Literal(replacement, _)) => {
                let text = match replacement {
                    Literal::Bool(value) => value.to_string(),
                    Literal::I64(value) => value.to_string(),
                    _ => return,
                };
                let (start, end) = range_of(span);
                Some(vec![Edit {
                    start,
                    end,
                    replacement: text,
                }])
            }
            (Expr::Call { .. }, Expr::Ident(path, _)) if path.len() == 1 && path[0] == "None" => {
                let (start, end) = range_of(span);
                Some(vec![Edit {
                    start,
                    end,
                    replacement: "None".to_string(),
                }])
            }
            (Expr::Try { expr, .. }, _) => {
                let (_, inner_end) = range_of(expr_span(expr));
                let (_, outer_end) = range_of(span);
                Some(vec![Edit {
                    start: inner_end,
                    end: outer_end,
                    replacement: String::new(),
                }])
            }
            (Expr::Move(inner, _), _) => {
                let (start, _) = range_of(span);
                let (inner_start, _) = range_of(expr_span(inner));
                Some(vec![Edit {
                    start,
                    end: inner_start,
                    replacement: String::new(),
                }])
            }
            _ => None,
        };
        if let Some(edits) = edits {
            self.push(mutant.operator, span, edits);
        }
    }

    /// Arm-swap sites for one arm list, in either switch position: the
    /// same adjacent-body exchange `yashy_mutate::switch_mutants` builds
    /// at the AST level, applied here to source spans so both the
    /// expression and statement spellings share one rule.
    fn arm_sites(&mut self, arms: &[SwitchArm]) {
        for index in 0..arms.len().saturating_sub(1) {
            let first = range_of(expr_span(&arms[index].body));
            let second = range_of(expr_span(&arms[index + 1].body));
            let (Some(first_text), Some(second_text)) = (
                self.src.get(first.0..first.1),
                self.src.get(second.0..second.1),
            ) else {
                continue;
            };
            self.push(
                "ARM",
                arms[index].span,
                vec![
                    Edit {
                        start: first.0,
                        end: first.1,
                        replacement: second_text.to_string(),
                    },
                    Edit {
                        start: second.0,
                        end: second.1,
                        replacement: first_text.to_string(),
                    },
                ],
            );
        }
    }

    fn expr(&mut self, expr: &Expr) {
        for mutant in yashy_mutate::mutants(expr) {
            self.convert(expr, &mutant);
        }
        if let Expr::SwitchExpr { arms, .. } = expr {
            // Recorded through the same adjacent-swap rule the AST-level
            // operator uses; the conversion works on spans, not trees.
            self.arm_sites(arms);
        }
        match expr {
            Expr::Literal(..) | Expr::Ident(..) | Expr::TypePath { .. } => {}
            Expr::Binary { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            Expr::CompareChain { operands, .. } => {
                for operand in operands {
                    self.expr(operand);
                }
            }
            Expr::Range { start, end, .. } => {
                self.expr(start);
                self.expr(end);
            }
            Expr::Unary { operand, .. } => self.expr(operand),
            Expr::Move(inner, _) => self.expr(inner),
            Expr::UnsafeBlock { body, .. } => self.block(body),
            Expr::Call { args, .. } => {
                for arg in args {
                    self.call_arg(arg);
                }
            }
            Expr::StructLit { fields, spread, .. } => {
                for (_, value, _) in fields {
                    self.expr(value);
                }
                if let Some(spread) = spread {
                    self.expr(spread);
                }
            }
            Expr::FieldAccess { base, .. } => self.expr(base),
            Expr::Index { base, index, .. } => {
                self.expr(base);
                self.expr(index);
            }
            Expr::SliceLit { elements, .. } => {
                for element in elements {
                    match element {
                        SliceElement::Value(value) => self.expr(value),
                        SliceElement::Spread(value) => self.expr(value),
                    }
                }
            }
            Expr::FixedArrayLit { elements, .. } => {
                for element in elements {
                    self.expr(element);
                }
            }
            Expr::ArrayComp {
                expr,
                iterable,
                filter,
                ..
            } => {
                self.expr(expr);
                self.expr(iterable);
                if let Some(filter) = filter {
                    self.expr(filter);
                }
            }
            Expr::MapComp {
                key,
                value,
                iterable,
                filter,
                ..
            } => {
                self.expr(key);
                self.expr(value);
                self.expr(iterable);
                if let Some(filter) = filter {
                    self.expr(filter);
                }
            }
            Expr::TupleLit { elements, .. } => {
                for element in elements {
                    self.expr(element);
                }
            }
            Expr::IndexRange {
                base, start, end, ..
            } => {
                self.expr(base);
                self.expr(start);
                self.expr(end);
            }
            Expr::Interp { parts, .. } => {
                for part in parts {
                    if let InterpPart::Expr(inner, _) = part {
                        self.expr(inner);
                    }
                }
            }
            Expr::Cast { expr, .. } => self.expr(expr),
            Expr::Try { expr, .. } => self.expr(expr),
            Expr::Await { expr, .. } => self.expr(expr),
            Expr::Spawn { callee, args, .. } => {
                self.expr(callee);
                for arg in args {
                    self.call_arg(arg);
                }
            }
            Expr::Is { lhs, .. } => self.expr(lhs),
            Expr::SwitchExpr { subject, arms, .. } => {
                self.expr(subject);
                for arm in arms {
                    if let Some(guard) = &arm.guard {
                        self.expr(guard);
                    }
                    self.expr(&arm.body);
                }
            }
            Expr::TypePathCall { args, .. } => {
                for arg in args {
                    self.call_arg(arg);
                }
            }
            Expr::MethodCall { receiver, args, .. } => {
                self.expr(receiver);
                for arg in args {
                    self.expr(arg);
                }
            }
            Expr::Lambda { body, .. } => self.block(body),
        }
    }

    fn call_arg(&mut self, arg: &CallArg) {
        self.expr(&arg.value);
    }

    fn block(&mut self, block: &Block) {
        for stmt in &block.stmts {
            self.stmt(stmt);
        }
    }

    fn stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Expr(expr, span) => {
                if is_free_call(expr) {
                    self.push(
                        "DEL",
                        *span,
                        vec![Edit {
                            start: span.start as usize,
                            end: span.end as usize,
                            replacement: String::new(),
                        }],
                    );
                }
                self.expr(expr);
            }
            Stmt::Const { init, .. } | Stmt::Let { init, .. } => self.expr(init),
            Stmt::LetPattern {
                init, else_block, ..
            } => {
                self.expr(init);
                if let Some(block) = else_block {
                    self.block(block);
                }
            }
            Stmt::Assign { target, value, .. } => {
                self.expr(target);
                self.expr(value);
            }
            Stmt::Return(expr, _) => {
                if let Some(expr) = expr {
                    self.expr(expr);
                }
            }
            Stmt::If {
                init,
                cond,
                then_block,
                else_block,
                ..
            } => {
                if let Some(init) = init {
                    self.stmt(init);
                }
                self.expr(cond);
                self.block(then_block);
                if let Some(block) = else_block {
                    self.block(block);
                }
            }
            Stmt::IfLet {
                value,
                then_block,
                else_block,
                ..
            } => {
                self.expr(value);
                self.block(then_block);
                if let Some(block) = else_block {
                    self.block(block);
                }
            }
            Stmt::WhileLet { value, body, .. } => {
                self.expr(value);
                self.block(body);
            }
            Stmt::ForRange {
                start, end, body, ..
            } => {
                self.expr(start);
                self.expr(end);
                self.block(body);
            }
            Stmt::ForIn { iterable, body, .. } => {
                self.expr(iterable);
                self.block(body);
            }
            Stmt::ForC {
                init,
                cond,
                update,
                body,
                ..
            } => {
                if let Some(init) = init {
                    self.stmt(init);
                }
                if let Some(cond) = cond {
                    self.expr(cond);
                }
                if let Some(update) = update {
                    self.expr(update);
                }
                self.block(body);
            }
            Stmt::Switch { subject, arms, .. } => {
                self.expr(subject);
                self.arm_sites(arms);
                for arm in arms {
                    if let Some(guard) = &arm.guard {
                        self.expr(guard);
                    }
                    self.expr(&arm.body);
                }
            }
            Stmt::Break(..) | Stmt::Continue(..) => {}
            Stmt::Defer { body, .. } | Stmt::Arena { body, .. } | Stmt::Scope { body, .. } => {
                self.block(body);
            }
            Stmt::Cfg { block, .. } => self.block(block),
            Stmt::Invariant(contract) => self.expr(&contract.expr),
        }
    }

    fn item(&mut self, item: &Item) {
        match item {
            Item::Fn {
                requires,
                ensures,
                body,
                ..
            } => {
                for contract in requires.iter().chain(ensures.iter()) {
                    self.expr(&contract.expr);
                }
                self.block(body);
            }
            Item::ConstFn { body, .. } => self.block(body),
            Item::Impl { methods, .. } => {
                for method in methods {
                    self.item(method);
                }
            }
            Item::Object {
                fields, methods, ..
            } => {
                for field in fields {
                    if let Some(default) = &field.default {
                        self.expr(default);
                    }
                }
                for method in methods {
                    self.item(method);
                }
            }
            Item::Public { item, .. }
            | Item::Effect { item, .. }
            | Item::Documented { item, .. }
            | Item::Cfg { item, .. } => self.item(item),
            Item::Struct { fields, .. } => {
                for field in fields {
                    if let Some(default) = &field.default {
                        self.expr(default);
                    }
                }
            }
            _ => {}
        }
    }
}

fn is_free_call(expr: &Expr) -> bool {
    match expr {
        Expr::Call { callee, .. } => callee.last().is_some_and(|name| name == "free"),
        Expr::MethodCall { method, .. } => method == "free",
        _ => false,
    }
}

/// Every mutation site in a parsed program, in source order.
pub fn collect_sites(
    source: &str,
    program: &Program,
    sources: &SourceMap,
    file: FileId,
) -> Vec<Site> {
    let mut collector = Collector {
        src: source,
        sources,
        file,
        sites: Vec::new(),
    };
    for item in &program.items {
        collector.item(item);
    }
    collector.sites.sort_by(|a, b| {
        let start = |site: &Site| site.edits.first().map_or(0, |edit| edit.start);
        start(a)
            .cmp(&start(b))
            .then_with(|| a.operator.cmp(&b.operator))
            .then_with(|| a.edits.len().cmp(&b.edits.len()))
    });
    collector.sites
}

/// Apply one site's edits to the source.
pub fn apply_site(source: &str, site: &Site) -> String {
    let mut out = source.to_string();
    let mut edits: Vec<&Edit> = site.edits.iter().collect();
    edits.sort_by_key(|edit| std::cmp::Reverse(edit.start));
    for edit in edits {
        out.replace_range(edit.start..edit.end, &edit.replacement);
    }
    out
}

/// The verdict for one mutant run: `(verdict, reason)`.
fn verdict_of(
    build_ok: bool,
    timed_out: bool,
    exited_ok: bool,
    leak_live: i64,
) -> (&'static str, &'static str) {
    if !build_ok {
        ("killed", "build")
    } else if timed_out {
        ("timed_out", "timeout")
    } else if !exited_ok {
        ("killed", "exit")
    } else if leak_live > 0 {
        ("killed", "leak")
    } else {
        ("survived", "pass")
    }
}

/// The live-allocation count in a leak report, or 0 when there is none.
fn leak_live(stderr: &[u8]) -> i64 {
    let text = String::from_utf8_lossy(stderr);
    let Some(at) = text.find("leak report: ") else {
        return 0;
    };
    let rest = &text[at + "leak report: ".len()..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().unwrap_or(0)
}

/// The outcome of one timed run.
pub struct RunOutcome {
    pub timed_out: bool,
    pub status: Option<ExitStatus>,
    pub stderr: Vec<u8>,
}

/// Run a command under a wall-clock budget, killing it past the deadline.
/// `input`, when set, is written to the child's stdin before waiting.
pub fn run_with_timeout(
    command: &mut Command,
    timeout: Duration,
    input: Option<&[u8]>,
) -> Result<RunOutcome, String> {
    if input.is_some() {
        command.stdin(Stdio::piped());
    }
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| {
            format!(
                "cannot start {}: {error}",
                command.get_program().to_string_lossy()
            )
        })?;
    if let Some(bytes) = input {
        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write;
            let _ = stdin.write_all(bytes);
        }
    }
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let output = child
                    .wait_with_output()
                    .map_err(|error| format!("cannot read output: {error}"))?;
                return Ok(RunOutcome {
                    timed_out: false,
                    status: Some(status),
                    stderr: output.stderr,
                });
            }
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(None) => {
                let _ = child.kill();
                let output = child
                    .wait_with_output()
                    .map_err(|error| format!("cannot read output: {error}"))?;
                return Ok(RunOutcome {
                    timed_out: true,
                    status: None,
                    stderr: output.stderr,
                });
            }
            Err(error) => return Err(format!("cannot wait on the child: {error}")),
        }
    }
}

fn compiler() -> Result<PathBuf, CampaignError> {
    std::env::current_exe().map_err(|error| {
        CampaignError::Internal(format!("cannot locate the yashyc binary: {error}"))
    })
}

/// Build one source file; `extra_path` prepends a directory to `YASHY_PATH`.
fn build(
    compiler: &Path,
    source_file: &Path,
    binary: &Path,
    cwd: &Path,
    extra_path: Option<&Path>,
) -> bool {
    let mut command = Command::new(compiler);
    command
        .arg("build")
        .arg(source_file)
        .arg("-o")
        .arg(binary)
        .current_dir(cwd);
    if let Some(dir) = extra_path {
        let separator = if cfg!(windows) { ";" } else { ":" };
        let joined = match std::env::var("YASHY_PATH") {
            Ok(existing) if !existing.is_empty() => {
                format!("{}{separator}{existing}", dir.display())
            }
            _ => dir.display().to_string(),
        };
        command.env("YASHY_PATH", joined);
    }
    command
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

/// Run one built program under the leak report and classify it.
fn classify_run(binary: &Path, timeout: Duration) -> Result<(&'static str, &'static str), String> {
    // The build verdict is decided by the caller; this helper only runs.
    let mut command = Command::new(binary);
    command.env("YASHY_LEAK_REPORT", "1");
    let outcome = run_with_timeout(&mut command, timeout, None)?;
    let exited_ok = outcome.status.is_some_and(|status| status.success());
    let leaked = if outcome.timed_out {
        0
    } else {
        leak_live(&outcome.stderr)
    };
    Ok(verdict_of(true, outcome.timed_out, exited_ok, leaked))
}

/// Run a full campaign against `target`.
///
/// The baseline runs first: if the unmutated program does not parse, build
/// and pass cleanly (zero leaks included), the campaign refuses rather
/// than reporting verdicts against a broken suite.
pub fn run_campaign(
    target: &Path,
    options: &CampaignOptions,
) -> Result<CampaignReport, CampaignError> {
    let source = std::fs::read_to_string(target).map_err(|error| {
        CampaignError::Internal(format!("cannot read {}: {error}", target.display()))
    })?;
    let mut sources = SourceMap::new();
    let file = sources.add_file(target.display().to_string(), source.clone());
    let tokens = Lexer::new(&source)
        .tokenize()
        .map_err(|diags| CampaignError::Baseline(format!("the target does not lex: {diags:?}")))?;
    let mut parser = Parser::new(tokens, &sources, file);
    let program = parser.parse_program().map_err(|diags| {
        CampaignError::Baseline(format!("the target does not parse: {diags:?}"))
    })?;

    let mut sites = collect_sites(&source, &program, &sources, file);
    if let Some(operator) = &options.operator {
        sites.retain(|site| &site.operator == operator);
    }

    let compiler = compiler()?;
    let parent = target
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let dir = std::env::temp_dir().join(format!("yashy-mutate-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|error| {
        CampaignError::Internal(format!("cannot create {}: {error}", dir.display()))
    })?;

    let result = run_sites(&compiler, &parent, &dir, target, &source, &sites, options);
    let _ = std::fs::remove_dir_all(&dir);
    result
}

fn run_sites(
    compiler: &Path,
    parent: &Path,
    dir: &Path,
    target: &Path,
    source: &str,
    sites: &[Site],
    options: &CampaignOptions,
) -> Result<CampaignReport, CampaignError> {
    // Baseline: the program as written must build and pass with no leaks.
    let baseline_binary = dir.join(format!("baseline{}", std::env::consts::EXE_SUFFIX));
    if !build(compiler, target, &baseline_binary, parent, None) {
        return Err(CampaignError::Baseline(
            "the baseline program does not build".to_string(),
        ));
    }
    let baseline =
        classify_run(&baseline_binary, options.timeout).map_err(CampaignError::Internal)?;
    if baseline != ("survived", "pass") {
        return Err(CampaignError::Baseline(format!(
            "the baseline program does not pass cleanly ({}: {})",
            baseline.0, baseline.1
        )));
    }

    let mut counts = MutationReport {
        killed: 0,
        survived: 0,
        timed_out: 0,
        equivalent: 0,
    };
    let mut mutants = Vec::new();
    for (index, site) in sites.iter().enumerate() {
        let mutated = apply_site(source, site);
        let mutant_file = dir.join(format!("mutant{index}.ya"));
        let binary = dir.join(format!("mutant{index}{}", std::env::consts::EXE_SUFFIX));
        let verdict = match std::fs::write(&mutant_file, &mutated) {
            Ok(()) if build(compiler, &mutant_file, &binary, parent, Some(parent)) => {
                classify_run(&binary, options.timeout).map_err(CampaignError::Internal)?
            }
            Ok(()) => verdict_of(false, false, false, 0),
            Err(error) => {
                return Err(CampaignError::Internal(format!(
                    "cannot write the mutant source: {error}"
                )))
            }
        };
        match verdict.0 {
            "killed" => counts.killed += 1,
            "timed_out" => counts.timed_out += 1,
            _ => counts.survived += 1,
        }
        mutants.push(MutantOutcome {
            operator: site.operator.clone(),
            line: site.line,
            col: site.col,
            verdict: verdict.0,
            reason: verdict.1,
        });
    }
    Ok(CampaignReport { counts, mutants })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verdicts_name_their_reason() {
        assert_eq!(verdict_of(false, false, false, 0), ("killed", "build"));
        assert_eq!(verdict_of(true, true, false, 0), ("timed_out", "timeout"));
        assert_eq!(verdict_of(true, false, false, 9), ("killed", "exit"));
        assert_eq!(verdict_of(true, false, true, 9), ("killed", "leak"));
        assert_eq!(verdict_of(true, false, true, 0), ("survived", "pass"));
    }

    #[test]
    fn leak_counts_parse_from_the_report() {
        assert_eq!(leak_live(b"yashy: leak report: 0 live allocations"), 0);
        assert_eq!(leak_live(b"yashy: leak report: 12 live allocations"), 12);
        assert_eq!(leak_live(b"nothing here"), 0);
    }

    fn sites_of(source: &str) -> Vec<Site> {
        let mut sources = SourceMap::new();
        let file = sources.add_file("case.ya".to_string(), source.to_string());
        let tokens = Lexer::new(source).tokenize().expect("must lex");
        let mut parser = Parser::new(tokens, &sources, file);
        let program = parser.parse_program().expect("must parse");
        collect_sites(source, &program, &sources, file)
    }

    #[test]
    fn sites_cover_operators_arms_moves_and_frees() {
        let source = "\
fn main() {
    let total = 1 + 2;
    let p = alloc(1);
    let q = move p;
    q.free();
    const reply = switch Ok(3) {
        case Ok(v) { v }
        case Err(_) { 0 }
    };
    print(total + reply);
}
";
        let sites = sites_of(source);
        let has = |operator: &str| sites.iter().any(|site| site.operator == operator);
        assert!(has("AOR"), "sites: {sites:?}");
        assert!(has("MOV"), "sites: {sites:?}");
        assert!(has("DEL"), "sites: {sites:?}");
        assert!(has("ARM"), "sites: {sites:?}");
        // Applying every site yields a parseable program again.
        for site in &sites {
            let mutated = apply_site(source, site);
            let mut sources = SourceMap::new();
            let file = sources.add_file("mutant.ya".to_string(), mutated.clone());
            let tokens = Lexer::new(&mutated).tokenize().expect("mutant must lex");
            let mut parser = Parser::new(tokens, &sources, file);
            parser.parse_program().unwrap_or_else(|diags| {
                panic!("{} mutant must parse: {diags:?}\n{mutated}", site.operator)
            });
        }
    }
}
