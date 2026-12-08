//! `xs.reserve(capacity)`: room for at least `capacity` elements, keeping the
//! ones already stored.

use yashy_common::{Diagnostic, SourceMap};
use yashy_lexer::Lexer;
use yashy_parser::Parser;
use yashy_sema::{check_program, HirBlock, HirExpr, HirProgram, HirStmt};

fn check(src: &str) -> Result<HirProgram, Vec<Diagnostic>> {
    let mut sources = SourceMap::new();
    let file = sources.add_file("test.ya", src.to_string());
    let tokens = Lexer::new(src)
        .tokenize()
        .expect("the lexer must not panic");
    let mut parser = Parser::new(tokens, &sources, file);
    let program = parser
        .parse_program()
        .expect("the parser must accept the program");
    check_program(&program, &sources, file)
}

fn main_body(program: &HirProgram) -> HirBlock {
    let yashy_sema::HirItem::Fn(f) = program
        .items
        .iter()
        .find(|item| matches!(item, yashy_sema::HirItem::Fn(f) if f.name == "main"))
        .expect("a main function")
    else {
        panic!("expected a function item");
    };
    f.body.clone()
}

#[test]
fn reserve_lowers_to_the_slice_reserve_builtin() {
    let program = check("fn main() { let xs = []int { 1 }; xs.reserve(8); xs.free(); }")
        .expect("reserving on a binding checks");
    let body = main_body(&program);
    let Some(HirStmt::Expr(HirExpr::Call { callee, args, .. }, ..)) = body.stmts.get(1) else {
        panic!("expected the reserve call, got {:?}", body.stmts);
    };
    assert_eq!(callee, &vec!["slice_reserve".to_string()]);
    assert_eq!(args.len(), 2, "the receiver and the capacity");
}

#[test]
fn reserve_on_an_empty_array_checks() {
    check("fn main() { let xs = []int {}; xs.reserve(8); xs.free(); }")
        .expect("reserving before the first push checks");
}

#[test]
fn reserve_takes_an_int_capacity() {
    match check(r#"fn main() { let xs = []int { 1 }; xs.reserve("eight"); }"#) {
        Ok(_) => panic!("expected an error"),
        Err(diagnostics) => assert!(
            diagnostics
                .iter()
                .any(|d| d.message.contains("expected `int`")),
            "expected the int error, got {diagnostics:?}"
        ),
    }
}

#[test]
fn reserve_takes_exactly_one_argument() {
    for src in [
        "fn main() { let xs = []int { 1 }; xs.reserve(); }",
        "fn main() { let xs = []int { 1 }; xs.reserve(1, 2); }",
    ] {
        match check(src) {
            Ok(_) => panic!("expected an error for {src}"),
            Err(diagnostics) => assert!(
                diagnostics
                    .iter()
                    .any(|d| d.message.contains("`reserve` takes 1 argument")),
                "expected the arity error for {src}, got {diagnostics:?}"
            ),
        }
    }
}

#[test]
fn reserve_needs_a_binding_not_a_field() {
    match check(
        "struct Bag { xs: []int } \
         fn main() { let bag = Bag { xs: []int { 1 } }; bag.xs.reserve(8); }",
    ) {
        Ok(_) => panic!("expected an error"),
        Err(diagnostics) => assert!(
            diagnostics
                .iter()
                .any(|d| d.message.contains("needs an array binding as the receiver")),
            "expected the binding error, got {diagnostics:?}"
        ),
    }
}

#[test]
fn reserve_is_refused_while_a_view_of_the_array_is_alive() {
    match check(
        "fn main() { let xs = []int { 7, 8, 9 }; let v = xs[0..2]; xs.reserve(8); print(v.len()); }",
    ) {
        Ok(_) => panic!("expected an error"),
        Err(diagnostics) => assert!(
            diagnostics.iter().any(|d| d
                .message
                .contains("cannot change `xs` while a view of it is alive")),
            "expected the view error, got {diagnostics:?}"
        ),
    }
}
