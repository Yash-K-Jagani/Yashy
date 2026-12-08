//! Parameter attributes are a promise the optimizer may rely on, so they come
//! from verifier facts and from nowhere else.
//!
//! Every positive test has a counterpart that must *not* get the attribute:
//! a parameter that escapes gets neither `noalias` nor `readonly`, an
//! `Option`-carried pointer is not a bare pointer, and a caller with no
//! verifier at all gets no attributes. The conservative path is the default.

use yashy_common::{ProofFacts, SourceMap};
use yashy_lexer::Lexer;
use yashy_parser::Parser;
use yashy_sema::check_program;

use yashy_codegen::{emit_program, emit_program_with_notes, emit_units, CodegenOptions, OptKind};
use yashy_verify::{verify, VerifyOptions};

/// Lex, parse, check and emit `src` as one module, then emit it again with the
/// facts the verifier proved.
///
/// Returning both IRs is what lets the last test compare the two paths: the
/// same program with no facts must be attribute-free.
fn lower(src: &str) -> (String, String) {
    let mut sources = SourceMap::new();
    let file = sources.add_file("attributes.ya", src.to_string());
    let tokens = Lexer::new(src)
        .tokenize()
        .expect("the fixture's lexer must succeed");
    let mut parser = Parser::new(tokens, &sources, file);
    let ast = parser.parse_program().expect("the fixture must parse");
    let hir = check_program(&ast, &sources, file).expect("the fixture must check");

    let report = verify(&hir, &VerifyOptions::default());
    assert_eq!(
        report.error_count(),
        0,
        "the fixture must verify: {:?}",
        report.diagnostics
    );

    let verified = emit_program(
        &hir,
        "attributes.ya",
        CodegenOptions::default(),
        &report.facts,
    );
    let bare = emit_program(
        &hir,
        "attributes.ya",
        CodegenOptions::default(),
        &ProofFacts::empty(),
    );
    (verified, bare)
}

/// The `define` line that declares the symbol `symbol`.
///
/// A Yashy function's symbol carries the prefix that keeps it apart from the
/// C library's names, so the tests ask for the symbol the compiler writes:
/// [`yashy_codegen::ir::fn_symbol`].
fn signature<'a>(ir: &'a str, symbol: &str) -> &'a str {
    let needle = format!("@{symbol}(");
    ir.lines()
        .find(|line| line.starts_with("define ") && line.contains(&needle))
        .unwrap_or_else(|| panic!("no `define` for `{symbol}` in:\n{ir}"))
}

const READ_ONLY: &str = "\
fn read(*mut int p, int n) -> int {
    let sum = 0;
    let i = 0;
    while i < n {
        sum += p[i];
        i += 1;
    }
    return sum;
}
fn main() { }
";

const WRITES: &str = "\
fn fill(*mut int p, int n) {
    let i = 0;
    while i < n {
        p[i] = i;
        i += 1;
    }
}
fn main() { }
";

const RETURNS: &str = "\
fn give(*mut int p) -> *mut int {
    return p;
}
fn main() { }
";

/// A pointer hidden inside an aggregate that is then returned. A struct cannot
/// hold an owned handle and a tuple refuses one too, so the `Option` payload is
/// the shape a source program can still write; the escape analysis has to look
/// through it all the same.
const STORES: &str = "\
fn keep(*mut int p) -> Option[*mut int] {
    return Some(p);
}
fn main() { }
";

const OPTION: &str = "\
fn maybe(Option[*mut int] p) -> int {
    return 0;
}
fn main() { }
";

#[test]
fn a_small_hot_function_gets_the_inline_attribute() {
    let (ir, _) = lower(
        "fn small(int x) -> int {\n\
             return x + 1;\n\
         }\n\
         fn main() {\n\
             print(small(1));\n\
             print(small(2));\n\
         }\n",
    );
    assert!(
        ir.contains("alwaysinline {") && ir.contains("@yashy_fn_small"),
        "the policy must ask LLVM to inline the small hot callee:\n{ir}"
    );
}

#[test]
fn a_large_cold_function_stays_out_of_line() {
    let mut source = String::from("fn large() -> int {\n");
    for index in 0..65 {
        source.push_str(&format!("    let x{index} = {index};\n"));
    }
    source.push_str("    return 0;\n}\nfn main() { }\n");
    let (ir, _) = lower(&source);
    assert!(
        ir.contains("@yashy_fn_large(") && ir.contains("noinline {"),
        "a large uncalled body must not be inlined:\n{ir}"
    );
}

#[test]
fn the_single_unit_reference_path_emits_the_same_ir() {
    // The driver's per-module cache emits one unit per source file. With one
    // unit that is the reference path: an attribute must not depend on which
    // entry point produced the module.
    for (name, source) in [("read", READ_ONLY), ("fill", WRITES), ("escape", RETURNS)] {
        let mut sources = SourceMap::new();
        let file = sources.add_file("attributes.ya".to_string(), source.to_string());
        let tokens = Lexer::new(source)
            .tokenize()
            .expect("the fixture's lexer must succeed");
        let mut parser = Parser::new(tokens, &sources, file);
        let ast = parser.parse_program().expect("the fixture must parse");
        let hir = check_program(&ast, &sources, file).expect("the fixture must check");
        let report = verify(&hir, &VerifyOptions::default());
        assert_eq!(report.error_count(), 0, "{name} must verify");

        let whole = emit_program(
            &hir,
            "attributes.ya",
            CodegenOptions::default(),
            &report.facts,
        );
        let units = emit_units(
            &hir,
            &[(file, "attributes.ya".to_string())],
            CodegenOptions::default(),
            &report.facts,
        );
        assert_eq!(units.len(), 1, "one source file is one unit");
        assert_eq!(
            whole, units[0],
            "the reference path and the unit path disagree"
        );
    }
}

#[test]
fn a_read_only_pointer_gets_noalias_nonnull_readonly_and_alignment() {
    let (ir, _) = lower(READ_ONLY);
    assert_eq!(
        signature(&ir, &yashy_codegen::ir::fn_symbol("read")),
        "define i64 @yashy_fn_read(i8* noalias nonnull readonly align 8 %arg0, i64 %arg1) {"
    );
}

#[test]
fn a_pointer_written_through_gets_noalias_but_not_readonly() {
    let (ir, _) = lower(WRITES);
    assert_eq!(
        signature(&ir, &yashy_codegen::ir::fn_symbol("fill")),
        "define void @yashy_fn_fill(i8* noalias nonnull align 8 %arg0, i64 %arg1) {"
    );
}

#[test]
fn a_returned_pointer_escapes_and_loses_noalias_and_readonly() {
    let (ir, _) = lower(RETURNS);
    assert_eq!(
        signature(&ir, &yashy_codegen::ir::fn_symbol("give")),
        "define i8* @yashy_fn_give(i8* nonnull align 8 %arg0) {"
    );
}

#[test]
fn a_pointer_returned_in_an_option_escapes_too() {
    // `Option[*mut T]` uses the null niche, so the return is the bare
    // pointer (null for `None`), exactly as a plain `*mut T` return.
    let (ir, _) = lower(STORES);
    assert_eq!(
        signature(&ir, &yashy_codegen::ir::fn_symbol("keep")),
        "define i8* @yashy_fn_keep(i8* nonnull align 8 %arg0) {"
    );
}

#[test]
fn an_option_carried_pointer_is_a_bare_pointer_without_attributes() {
    // The niche makes the parameter a bare pointer, but it may be null
    // (`None`), so the bare-pointer attributes verifier facts prove about
    // a plain `*mut T` parameter must not attach to it.
    let (ir, _) = lower(OPTION);
    let line = signature(&ir, &yashy_codegen::ir::fn_symbol("maybe"));
    assert!(
        line.contains("i8* %arg0"),
        "the niche payload is the bare pointer: {line}"
    );
    for attribute in ["noalias", "nonnull", "readonly", "align"] {
        assert!(
            !line.contains(attribute),
            "`{attribute}` is a claim about a pointer parameter: {line}"
        );
    }
}

#[test]
fn a_lambda_parameter_gets_the_same_attributes_as_a_named_one() {
    let source = "\
fn main() {
    let f = |*mut int p| -> int {
        let x = p[0];
        p.free();
        return x;
    };
    let buf = alloc(1);
    buf[0] = 7;
    print(f(buf));
    print(\"\");
}
";
    let (ir, _) = lower(source);
    assert_eq!(
        signature(&ir, "__lambda_0"),
        "define i64 @__lambda_0(i8* %env, i8* noalias nonnull align 8 %arg0) {"
    );
}

#[test]
fn without_facts_no_attribute_is_emitted() {
    let (_, bare) = lower(READ_ONLY);
    let line = signature(&bare, &yashy_codegen::ir::fn_symbol("read"));
    assert_eq!(line, "define i64 @yashy_fn_read(i8* %arg0, i64 %arg1) {");
}

/// Compile with notes enabled, returning the opt report's reasons.
fn reasons(src: &str) -> Vec<String> {
    let mut sources = SourceMap::new();
    let file = sources.add_file("attributes.ya".to_string(), src.to_string());
    let tokens = Lexer::new(src)
        .tokenize()
        .expect("the fixture's lexer must succeed");
    let mut parser = Parser::new(tokens, &sources, file);
    let ast = parser.parse_program().expect("the fixture must parse");
    let hir = check_program(&ast, &sources, file).expect("the fixture must check");
    let report = verify(&hir, &VerifyOptions::default());
    assert_eq!(report.error_count(), 0, "the fixture must verify");
    let (_, notes) = emit_program_with_notes(
        &hir,
        "attributes.ya",
        CodegenOptions::default(),
        &report.facts,
    );
    notes
        .functions
        .iter()
        .flat_map(|f| f.items.iter())
        .filter(|item| item.kind == OptKind::Attribute)
        .map(|item| item.reason.clone())
        .collect()
}

#[test]
fn the_inline_note_names_the_callers() {
    let source = "fn small(int x) -> int {\n    return x + 1;\n}\nfn main() {\n    print(small(1));\n    print(small(2));\n}\n";
    let mut sources = SourceMap::new();
    let file = sources.add_file("attributes.ya".to_string(), source.to_string());
    let tokens = Lexer::new(source)
        .tokenize()
        .expect("the fixture's lexer must succeed");
    let mut parser = Parser::new(tokens, &sources, file);
    let ast = parser.parse_program().expect("the fixture must parse");
    let hir = check_program(&ast, &sources, file).expect("the fixture must check");
    let report = verify(&hir, &VerifyOptions::default());
    assert_eq!(report.error_count(), 0, "the fixture must verify");
    let (_, notes) = emit_program_with_notes(
        &hir,
        "attributes.ya",
        CodegenOptions::default(),
        &report.facts,
    );
    let reasons: Vec<String> = notes
        .functions
        .iter()
        .flat_map(|f| f.items.iter())
        .filter(|item| item.kind == OptKind::Inline)
        .map(|item| item.reason.clone())
        .collect();
    assert!(
        reasons
            .iter()
            .any(|reason| reason.contains("2 call sites from main")),
        "the inline note must name the caller: {reasons:?}"
    );
}

#[test]
fn every_emitted_attribute_names_the_fact_that_licensed_it() {
    let found = reasons(READ_ONLY);
    assert!(
        found
            .iter()
            .any(|reason| reason.starts_with("noalias:") && reason.contains("ALIAS-1")),
        "noalias must name ALIAS-1: {found:?}"
    );
    assert!(
        found.iter().any(|reason| reason.starts_with("nonnull:")),
        "nonnull must be explained: {found:?}"
    );
    assert!(
        found
            .iter()
            .any(|reason| reason.starts_with("readonly:") && reason.contains("ALIAS-1")),
        "readonly must name ALIAS-1: {found:?}"
    );
    assert!(
        found
            .iter()
            .any(|reason| reason.starts_with("align 8:") && reason.contains("DET-5")),
        "align must name DET-5: {found:?}"
    );
}

#[test]
fn an_escaping_pointer_gets_no_noalias_note() {
    let found = reasons(RETURNS);
    assert!(
        !found.iter().any(|reason| reason.starts_with("noalias:")),
        "an escaping pointer has no noalias promise to explain: {found:?}"
    );
    assert!(
        found.iter().any(|reason| reason.starts_with("nonnull:")),
        "the pointer is still nonnull: {found:?}"
    );
}

// ALIAS-4 — no aliasing assumption crosses a safe call. Safe Yashy has no
// references, so there is no exclusivity for a caller to assert and a callee
// to misread: every attribute on a definition is proved from that body's own
// facts (ALIAS-1), never assumed at the call site. A callee whose parameter
// escapes by returning it therefore gets no `noalias` even when a real caller
// hands it the caller's one allocation across a safe call.
#[test]
fn alias_4_no_aliasing_assumption_crosses_a_safe_call() {
    let source = "\
fn give(*mut int p) -> *mut int {
    return p;
}
fn main() {
    let buf = alloc(1);
    let out = give(buf);
    out.free();
}
";
    let (ir, _) = lower(source);
    let line = signature(&ir, &yashy_codegen::ir::fn_symbol("give"));
    assert!(
        !line.contains("noalias"),
        "ALIAS-4: a safe call must not manufacture a noalias promise: {line}"
    );
    let found = reasons(source);
    assert!(
        !found.iter().any(|reason| reason.starts_with("noalias:")),
        "ALIAS-4: no noalias fact may be reported for the escaping callee: {found:?}"
    );
}

#[test]
fn without_facts_no_attribute_note_is_emitted() {
    let mut sources = SourceMap::new();
    let file = sources.add_file("attributes.ya".to_string(), READ_ONLY.to_string());
    let tokens = Lexer::new(READ_ONLY)
        .tokenize()
        .expect("the fixture's lexer must succeed");
    let mut parser = Parser::new(tokens, &sources, file);
    let ast = parser.parse_program().expect("the fixture must parse");
    let hir = check_program(&ast, &sources, file).expect("the fixture must check");
    let (_, notes) = emit_program_with_notes(
        &hir,
        "attributes.ya",
        CodegenOptions::default(),
        &ProofFacts::empty(),
    );
    let found: Vec<_> = notes
        .functions
        .iter()
        .flat_map(|f| f.items.iter())
        .filter(|item| item.kind == OptKind::Attribute)
        .collect();
    assert!(
        found.is_empty(),
        "no facts means no attribute notes: {found:?}"
    );
}
