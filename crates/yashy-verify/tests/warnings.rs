//! The warning pass, end to end.
//!
//! Parse and check a whole program, then run the warnings pass the way the
//! driver does (the verifier proper does not include it) and read the codes.

use yashy_common::{Diagnostic, SourceMap};
use yashy_lexer::Lexer;
use yashy_parser::Parser;
use yashy_sema::check_program;

/// Parse and check `source`, then collect the warning pass's diagnostics.
fn warnings_of(source: &str) -> Vec<Diagnostic> {
    let mut sources = SourceMap::new();
    let file = sources.add_file("warnings.ya", source.to_string());
    let tokens = Lexer::new(source)
        .tokenize()
        .expect("the fixture's lexer must succeed");
    let mut parser = Parser::new(tokens, &sources, file);
    let program = parser.parse_program().expect("the fixture must parse");
    let hir = check_program(&program, &sources, file).expect("the fixture must check");
    let mut diagnostics = Vec::new();
    yashy_verify::pass::warnings::check(&hir, &Default::default(), &mut diagnostics);
    diagnostics
}

fn codes(diagnostics: &[Diagnostic]) -> Vec<&'static str> {
    diagnostics
        .iter()
        .map(|diagnostic| diagnostic.code.unwrap_or("<uncoded>"))
        .collect()
}

#[test]
fn an_await_operand_counts_as_a_read() {
    let source = "\
async fn g() -> int { return 41; }
async fn f() -> int {
    let t = spawn(g);
    return t.await;
}
fn main() { print(block_on(f())); }
";
    let diagnostics = warnings_of(source);
    assert!(
        !codes(&diagnostics).contains(&"E2000"),
        "the awaited binding must not look unused: {:?}",
        diagnostics
    );
}

#[test]
fn a_spawn_argument_counts_as_a_read() {
    let source = "\
async fn g(int v) -> int { return v; }
async fn f() -> int {
    let x = 41;
    let t = spawn(g, x);
    return t.await;
}
fn main() { print(block_on(f())); }
";
    let diagnostics = warnings_of(source);
    assert!(
        !codes(&diagnostics).contains(&"E2000"),
        "the spawned argument must not look unused: {:?}",
        diagnostics
    );
}

#[test]
fn an_ignored_self_receiver_is_not_an_unused_parameter() {
    // A stateless impl ignores `self` legitimately, and the receiver's
    // spelling cannot be renamed to `_self`.
    let source = "\
struct S { id: int }
impl S {
    fn get(self) -> int { return 0; }
    fn bump(self: *mut S) { }
}
fn main() {
    let s = S { id: 1 };
    print(s.get());
}
";
    let diagnostics = warnings_of(source);
    assert!(
        !codes(&diagnostics).contains(&"E2003"),
        "the mandatory receiver spelling must not warn: {:?}",
        diagnostics
    );
}

#[test]
fn an_ignored_plain_parameter_still_warns() {
    let source = "\
fn f(int x) -> int { return 0; }
fn main() { print(f(1)); }
";
    let diagnostics = warnings_of(source);
    assert!(
        codes(&diagnostics).contains(&"E2003"),
        "a plain unused parameter must still warn: {:?}",
        diagnostics
    );
}
