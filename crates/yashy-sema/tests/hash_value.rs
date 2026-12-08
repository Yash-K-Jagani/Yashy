//! `hash_value` at the checking edge.
//!
//! `hash_value(x)` answers the `int` hash of a value whose type has equality.
//! It is the lowering point `collections.Set` builds its index on, so the
//! checker has to accept every key type a set accepts and refuse the rest
//! before codegen ever sees them.

use yashy_common::{Diagnostic, SourceMap};
use yashy_lexer::Lexer;
use yashy_parser::Parser;
use yashy_sema::{check_program, HirProgram};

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

fn assert_rejected(src: &str, needle: &str) {
    match check(src) {
        Ok(_) => panic!("expected an error containing `{needle}`"),
        Err(diagnostics) => assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.message.contains(needle)),
            "expected an error containing `{needle}`, got {diagnostics:?}"
        ),
    }
}

#[test]
fn hash_value_answers_an_int_for_every_equality_type() {
    check(
        "struct Point { x: int, y: int } \
         fn main() { \
           let int a = hash_value(4); \
           let int b = hash_value(-1.5); \
           let int c = hash_value(true); \
           let int d = hash_value('z'); \
           let int e = hash_value(\"name\"); \
           let int f = hash_value(Point { x: 1, y: 2 }); \
           print(a + b + c + d + e + f); \
         }",
    )
    .expect("int, float, bool, char, string and a struct all hash");
}

#[test]
fn hash_value_refuses_a_type_without_equality() {
    assert_rejected(
        "fn main() { let int h = hash_value([]int { 1 }); print(h); }",
        "`hash_value` needs a value with equality",
    );
}

#[test]
fn hash_value_takes_exactly_one_argument() {
    assert_rejected(
        "fn main() { let int h = hash_value(); print(h); }",
        "expected 1 arguments, found 0",
    );
    assert_rejected(
        "fn main() { let int h = hash_value(1, 2); print(h); }",
        "expected 1 arguments, found 2",
    );
}
