//! A generic helper bounded by a trait.
//!
//! The bound is checked at the call site, so the body is checked once without
//! knowing the concrete recorder type.

use yashy_common::SourceMap;
use yashy_lexer::Lexer;
use yashy_parser::Parser;
use yashy_sema::{check_program_with, CheckOptions, HirProgram};

fn check_source(src: &str) -> Result<HirProgram, Vec<yashy_common::Diagnostic>> {
    let mut sm = SourceMap::new();
    let file = sm.add_file("bounds.ya", src.to_string());
    let tokens = Lexer::new(src).tokenize().expect("lexer must succeed");
    let mut parser = Parser::new(tokens, &sm, file);
    let ast = parser.parse_program().expect("parser must succeed");
    check_program_with(&ast, &sm, file, CheckOptions::default())
}

#[test]
fn a_generic_helper_can_call_a_bounded_method() {
    let source = "
pub trait Recorder {
    fn record(self: *mut Self, string name);
}
pub struct Mock { calls: string }
impl Recorder for Mock {
    fn record(self: *mut Self, string name) {
        const current = self[0].calls;
        self[0].calls = current + name;
    }
}
pub fn call_twice[T: Recorder](T value) {
    let local = value;
    local.record(\"a\");
    local.record(\"b\");
}
fn main() {
    let m = Mock { calls: \"\" };
    call_twice(m);
}
";
    let hir = check_source(source).expect("the bounded generic helper must check");
    assert!(!hir.items.is_empty());
}

#[test]
fn an_unbounded_argument_cannot_call_the_method() {
    let source = "
pub trait Recorder {
    fn record(self: *mut Self, string name);
}
pub fn call_once[T](T value) {
    value.record(\"a\");
}
fn main() { call_once(42); }
";
    let diags = check_source(source).expect_err("an unbounded parameter must not call the method");
    assert!(
        diags
            .iter()
            .any(|d| d.message.contains("no method `record`")),
        "expected the method to be refused, got {:?}",
        diags
            .iter()
            .map(|d| (d.code, &d.message))
            .collect::<Vec<_>>()
    );
}

#[test]
fn a_generic_instantiation_never_collides_with_a_concrete_name() {
    // `expect_eq[bool]` mangles to `expect_eq__bool`, never to the
    // hand-written `expect_eq_bool` beside it: the two definitions must
    // coexist without the backend seeing a duplicate symbol.
    let source = "
pub fn pick[T](T value) -> T { return value; }
pub fn pick_bool(bool value) -> bool { return value; }
fn main() {
    let a = pick(true);
    let b = pick_bool(true);
    print(a);
    print(b);
}
";
    let hir = check_source(source).expect("the concrete and generic spellings must coexist");
    let names: Vec<&str> = hir
        .items
        .iter()
        .filter_map(|item| match item {
            yashy_sema::HirItem::Fn(function) => Some(function.name.as_str()),
            _ => None,
        })
        .collect();
    assert!(names.contains(&"pick__bool"), "instantiations: {names:?}");
    assert!(names.contains(&"pick_bool"), "the concrete fn: {names:?}");
}

#[test]
fn primitives_satisfy_a_display_bound_without_an_impl() {
    // `Display` is compiler-known for the renderable primitives: impls
    // attach to named types only, so `int`/`string`/friends satisfy the
    // bound through the builtin renderings `display` resolves to.
    let source = "
pub trait Display {
    fn display(self) -> string;
}
pub fn render[T: Display](T value) -> string {
    return value.display();
}
fn main() {
    let a = render(42);
    let b = render(1.5);
    let c = render(true);
    let d = render('x');
    let e = render(\"hi\");
    let f = Display::display(7);
    print(a);
    print(b);
    print(c);
    print(d);
    print(e);
    print(f);
}
";
    let hir = check_source(source).expect("primitive Display instantiations must check");
    assert!(!hir.items.is_empty());
}

#[test]
fn a_display_trait_with_another_signature_gives_no_primitive_impls() {
    // The compiler-known impls exist only for the rendering signature;
    // a trait that merely shares the name does not acquire them.
    let source = "
pub trait Display {
    fn display(self) -> int;
}
pub fn render[T: Display](T value) -> int {
    return value.display();
}
fn main() {
    print(render(42));
}
";
    let diags = check_source(source).expect_err("the wrong signature must not satisfy primitives");
    assert!(
        diags.iter().any(|d| d.code == Some("E1503")),
        "expected an unsatisfied bound, got {:?}",
        diags
            .iter()
            .map(|d| (d.code, &d.message))
            .collect::<Vec<_>>()
    );
}

#[test]
fn a_named_type_still_needs_its_display_impl() {
    let source = "
pub trait Display {
    fn display(self) -> string;
}
pub struct Point { x: int }
pub fn render[T: Display](T value) -> string {
    return value.display();
}
fn main() {
    let p = Point { x: 1 };
    print(render(p));
}
";
    let diags = check_source(source).expect_err("a named type without the impl must not satisfy");
    assert!(
        diags.iter().any(|d| d.code == Some("E1503")),
        "expected an unsatisfied bound, got {:?}",
        diags
            .iter()
            .map(|d| (d.code, &d.message))
            .collect::<Vec<_>>()
    );
}
