//! `guard` at the checking edge.
//!
//! `guard(f, args...)` runs `f` at a fault boundary and answers `Option[R]`.
//! The checker resolves the first argument as a function (or a binding of
//! function type), checks the rest against its parameters exactly as a direct
//! call would, and rejects a body that returns nothing: `Some` needs a value.
//!
//! These pin the accepted shape and the four diagnostics that keep a mistake
//! from reaching codegen.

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
fn a_guarded_call_answers_an_option_of_its_result() {
    // An `int` result and a `string` result both preserve their type inside
    // the `Option`, which is what the binding annotation checks.
    check(
        "fn count(int n) -> int { return n + 1; } \
         fn label(string name) -> string { return name; } \
         fn main() { \
           let Option[int] a = guard(count, 4); \
           let Option[string] b = guard(label, \"x\"); \
         }",
    )
    .expect("an int and a string body are both accepted");

    // A parameter of function type works exactly like a named function, which
    // is how the HTTP server guards its own handler.
    check(
        "fn apply(fn (int) -> int body, int value) -> int { \
           let Option[int] held = guard(body, value); \
           return switch held { \
             case Some(answer) { answer } \
             case None { -1 } \
           }; \
         } \
         fn main() { print(apply(|int n| -> int { return n; }, 3)); }",
    )
    .expect("a function-typed parameter is a guardable call");
}

#[test]
fn guard_requires_a_function() {
    assert_rejected(
        "fn main() { let int x = 1; let Option[int] v = guard(x); }",
        "`guard` needs a function, `x` is `int`",
    );
    assert_rejected(
        "fn main() { let Option[int] v = guard(missing, 1); }",
        "`guard` needs a function, `missing` is not declared",
    );
    assert_rejected(
        "fn main() { let Option[int] v = guard(1 + 2, 1); }",
        "`guard` needs a function as its first argument",
    );
}

#[test]
fn guard_requires_a_value_to_return() {
    assert_rejected(
        "fn note(int n) { print(n); } \
         fn main() { let Option[int] v = guard(note, 1); }",
        "`guard` needs a function that returns a value",
    );
}

#[test]
fn guard_checks_its_arguments_like_a_direct_call() {
    assert_rejected(
        "fn count(int n) -> int { return n; } \
         fn main() { let Option[int] v = guard(count); }",
        "expected 1 arguments, found 0",
    );
    assert_rejected(
        "fn count(int n) -> int { return n; } \
         fn main() { let Option[int] v = guard(count, true); }",
        "expected `int`, found `bool`",
    );
}

#[test]
fn a_linear_argument_is_moved_like_a_direct_call() {
    // The callee takes ownership of `xs`, so the guard site moves the bare
    // name out; reading it afterwards is the same error a direct call gives.
    assert_rejected(
        "fn first([]int xs) -> int { \
           let int n = xs.len(); xs.free(); return n; \
         } \
         fn main() { \
           let xs = []int { 1, 2 }; \
           let Option[int] held = guard(first, xs); \
           print(xs.len()); \
         }",
        "value `xs` has already been moved",
    );
}
