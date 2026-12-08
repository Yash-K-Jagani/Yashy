//! Threads, mutexes and channels at the checking edge.
//!
//! `thread_spawn`, `thread_join`, `mutex_new` and `chan_new` are free
//! constructors; a mutex or channel handle then carries `lock`, `unlock`,
//! `send`, `recv`, `close` and `free` as methods. The method layer lowered
//! those operations to the same runtime entry points the old flat spellings
//! used, so the ownership rules did not change with the spelling.
//!
//! What these pin, in order: a spawned body is an ordinary function checked on
//! its own; `thread_spawn` needs that function and its arguments to agree; a
//! channel's element type is fixed by its binding and checked on every send and
//! receive; handles are linear; and receiving answers `Option[T]`, because the
//! only value a closed and drained channel can give back is `None`.

use yashy_common::{Diagnostic, SourceMap};
use yashy_lexer::Lexer;
use yashy_parser::Parser;
use yashy_sema::{check_program, HirProgram};

fn check(src: &str) -> Result<HirProgram, Vec<Diagnostic>> {
    let mut sources = SourceMap::new();
    let file = sources.add_file("test.ya", src.to_string());
    let tokens = Lexer::new(src).tokenize().expect("the lexer must not panic");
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
fn a_thread_body_is_checked_like_any_other_function() {
    check(
        "fn work(int n) { print(n); } \
         fn main() { let int h = thread_spawn(work, 7); thread_join(h); }",
    )
    .expect("a body with a matching parameter is accepted");

    // The body is an ordinary function, so an error inside it is reported even
    // though nothing but `thread_spawn` refers to it.
    assert_rejected(
        "fn work(int n) { let int x = true; } \
         fn main() { let int h = thread_spawn(work, 7); thread_join(h); }",
        "expected `int`, found `bool`",
    );
}

#[test]
fn spawn_requires_a_function_and_matching_arguments() {
    assert_rejected(
        "fn main() { let int x = 1; let int h = thread_spawn(x); }",
        "`thread_spawn` needs a function",
    );
    assert_rejected(
        "fn work(int n) { print(n); } fn main() { let int h = thread_spawn(work); }",
        "expected 1 arguments, found 0",
    );
    assert_rejected(
        "fn work(int n) { print(n); } fn main() { let int h = thread_spawn(work, true); }",
        "expected `int`, found `bool`",
    );
    assert_rejected(
        "fn work(int n) -> int { return n; } \
         fn main() { let int h = thread_spawn(work, 1); }",
        "a thread body must return `void`",
    );
}

#[test]
fn channel_element_type_is_fixed_at_creation() {
    check(
        "fn main() { \
           let Channel[int] c = chan_new(4); \
           let bool ok = c.send(1); \
           let Option[int] got = c.recv(); \
           c.close(); \
           c.free(); \
         }",
    )
    .expect("a channel of int round-trips");

    assert_rejected(
        "fn main() { let Channel[int] c = chan_new(4); c.send(true); }",
        "expected `int`, found `bool`",
    );
    assert_rejected(
        "fn main() { let Channel[float] c = chan_new(4); let int n = c.recv(); }",
        "found `Option[float]`",
    );
    assert_rejected(
        "fn main() { let c = chan_new(4); }",
        "cannot infer the channel's element type",
    );
    // A string slot would be one pointer with one refcount, shared by sender
    // and receiver with no owner; the first release would dangle the other.
    assert_rejected(
        "fn main() { let Channel[string] c = chan_new(1); }",
        "cannot carry `string`",
    );
}

#[test]
fn mutex_and_channel_handles_are_linear() {
    check(
        "fn main() { \
           let Mutex m = mutex_new(); \
           m.lock(); \
           m.unlock(); \
           m.free(); \
         }",
    )
    .expect("lock and unlock borrow, free consumes");

    assert_rejected(
        "fn main() { let Mutex m = mutex_new(); let Mutex n = m; m.free(); }",
        "without `move`",
    );
    assert_rejected(
        "fn main() { let Mutex m = mutex_new(); m.free(); m.free(); }",
        "moved",
    );
    assert_rejected(
        "fn main() { let Channel[int] c = chan_new(1); let Channel[int] d = c; }",
        "without `move`",
    );
}

#[test]
fn recv_yields_an_option_not_a_blocking_value() {
    check("fn main() { let Channel[int] c = chan_new(1); let Option[int] got = c.recv(); }")
        .expect("recv is an Option");
    assert_rejected(
        "fn main() { let Channel[int] c = chan_new(1); let int n = c.recv(); }",
        "found `Option[int]`",
    );
}

#[test]
fn a_spawn_argument_may_share_a_handle_or_a_string() {
    // A channel argument is borrowed, not moved: the parent still frees it
    // after the join, which is the only way two threads share a handle.
    check(
        "fn work(Channel[int] c) { c.close(); } \
         fn main() { \
           let Channel[int] c = chan_new(1); \
           let int h = thread_spawn(work, c); \
           thread_join(h); \
           c.free(); \
         }",
    )
    .expect("a channel handle is shared with the thread and freed by the parent");

    // A string is copy-typed, so the parent keeps its binding while the thread
    // holds a retained reference.
    check(
        "fn work(string s) { print(s); } \
         fn main() { \
           let string s = \"hello\"; \
           let int h = thread_spawn(work, s); \
           thread_join(h); \
           print(s); \
         }",
    )
    .expect("a string is shared by retain");
}

#[test]
fn a_linear_container_cannot_cross_a_thread_boundary_yet() {
    assert_rejected(
        "fn work([]int xs) { } \
         fn main() { let []int xs = []int { 1, 2 }; let int h = thread_spawn(work, xs); }",
        "cannot cross a thread boundary",
    );
    // A struct that wraps the array is not a way around the rule: the thread
    // would receive a copy of the header while the parent still owns it.
    assert_rejected(
        "struct Holder { xs: []int } \
         fn work(Holder h) { } \
         fn main() { \
           const h = Holder { xs: []int { 1, 2 } }; \
           let int t = thread_spawn(work, h); \
           thread_join(t); \
         }",
        "cannot cross a thread boundary",
    );
}

#[test]
fn pointer_fields_are_admitted_but_pointer_wrappers_are_not() {
    // Bare pointer fields/enum payloads ride the copy discipline (free
    // exactly once through a bound copy; the verifier withholds
    // bare-pointer facts where they are touched). A wrapper of a pointer
    // is still refused: the aggregate is copied by value with no
    // destructor, so a second copy would free the one handle twice.
    assert!(
        check("struct Buf { p: *mut int } fn main() { }").is_ok(),
        "a bare pointer struct field is admitted"
    );
    assert!(
        check("enum E { One(*mut int) } fn main() { }").is_ok(),
        "a bare pointer enum payload is admitted"
    );
    assert_rejected(
        "struct Maybe { p: Option[*mut int] } fn main() { }",
        "a struct field cannot hold `Option[*mut int]` yet",
    );
}
