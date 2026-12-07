//! FFI conformance: the C boundary is one matrix, and every row is proved by
//! running the same case on both sides.
//!
//! `conformance.c` is the C half. `main.ya` calls each function and prints the
//! answer; `twin.c` includes the same C file and prints the same values from C.
//! The test compiles both with the host's `clang`, runs them, and compares the
//! transcripts byte for byte. A row that the language refuses is a diagnostic
//! with a code, not a crash and not a link error, and that diagnostic has its
//! own test here.
//!
//! `docs/ffi.md` is rendered from [`MATRIX`] by
//! [`docs_ffi_is_generated_from_the_matrix`], so a new case appears in the page
//! when it appears in this file. `UPDATE_GOLDEN=1` rewrites the page.

mod common;

use std::process::{Command, Output};

use common::{write, yashyc};

/// One row of the conformance matrix.
struct Row {
    /// The property under test.
    case: &'static str,
    /// How C spells the value in a declaration.
    c: &'static str,
    /// How Yashy spells it in an `extern` declaration.
    yashy: &'static str,
    /// What the test proves, or why it cannot.
    status: &'static str,
    /// The function or test that is the proof.
    proof: &'static str,
}

const MATRIX: &[Row] = &[
    Row {
        case: "integer widths and signedness",
        c: "`int8_t` … `uint64_t`, `size_t`",
        yashy: "`i8` … `u64`, `usize`",
        status: "verified",
        proof: "`widen_i8` … `widen_usize`",
    },
    Row {
        case: "`bool`",
        c: "`bool`",
        yashy: "`bool`",
        status: "verified",
        proof: "`flip`",
    },
    Row {
        case: "`char`",
        c: "`char`",
        yashy: "`char`",
        status: "verified",
        proof: "`next_char`",
    },
    Row {
        case: "enum representation",
        c: "`enum color` (an `int`)",
        yashy: "`repr(C) enum Color`",
        status: "verified",
        proof: "`color_index`, `color_of`",
    },
    Row {
        case: "struct by pointer",
        c: "`const point *`",
        yashy: "`*const Point`",
        status: "verified",
        proof: "`point_sum`",
    },
    Row {
        case: "struct by value",
        c: "`point`",
        yashy: "`Point`",
        status: "refused: E0903",
        proof: "`an_aggregate_by_value_is_a_diagnostic_not_a_crash`",
    },
    Row {
        case: "arrays",
        c: "`const int32_t *` and a length",
        yashy: "`*const i32` and an `int`",
        status: "verified",
        proof: "`sum_array`",
    },
    Row {
        case: "function pointers",
        c: "`int (*)(int)`",
        yashy: "none: a Yashy function value is a closure",
        status: "refused: E0903",
        proof: "`an_aggregate_by_value_is_a_diagnostic_not_a_crash`",
    },
    Row {
        case: "variadic arguments",
        c: "`int (int, ...)`",
        yashy: "`extern \"C\"` with `...`",
        status: "verified",
        proof: "`variadic_sum`",
    },
    Row {
        case: "null pointers as `Option`",
        c: "`const char *` that may be `NULL`",
        yashy: "`Option[*const u8]`",
        status: "verified",
        proof: "`maybe_name`, `is_null`",
    },
    Row {
        case: "ABI strings `\"C\"` and `\"system\"`",
        c: "the platform's default convention",
        yashy: "`extern \"C\"`, `extern \"system\"`",
        status: "verified",
        proof: "`system_identity`",
    },
    Row {
        case: "ABI strings `\"stdcall\"`, `\"fastcall\"`, `\"vectorcall\"`",
        c: "32-bit x86 conventions, or an unemitted vector ABI",
        yashy: "not accepted",
        status: "refused: E0904",
        proof: "`an_unsupported_abi_is_a_diagnostic_not_a_link_error`",
    },
    Row {
        case: "dynamic loading (`dlopen`)",
        c: "`LoadLibrary` / `dlopen`, `GetProcAddress` / `dlsym`",
        yashy: "`os.open`, `Library.symbol`, `Library.close`",
        status: "verified",
        proof: "`dlopen_loads_resolves_and_refuses`",
    },
    Row {
        case: "callback from C into Yashy",
        c: "a function-pointer parameter",
        yashy: "none yet: C calls an exported symbol instead",
        status: "exception: see `docs/library.md`",
        proof: "`crates/yashy-driver/tests/library_interop.rs`",
    },
];

const C_FIXTURE: &str = r#"#include <stdarg.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

/* Integer widths and signedness: each function answers exactly what it was
 * given, so the printed value proves the width and the sign the ABI carried. */
int8_t widen_i8(int8_t v) { return v; }
uint8_t widen_u8(uint8_t v) { return v; }
int16_t widen_i16(int16_t v) { return v; }
uint16_t widen_u16(uint16_t v) { return v; }
int32_t widen_i32(int32_t v) { return v; }
uint32_t widen_u32(uint32_t v) { return v; }
int64_t widen_i64(int64_t v) { return v; }
uint64_t widen_u64(uint64_t v) { return v; }
size_t widen_usize(size_t v) { return v; }

char next_char(char c) { return (char)(c + 1); }
bool flip(bool b) { return !b; }

/* A C enum is an int. */
enum color { RED, GREEN };

int color_index(enum color c) { return (int)c; }
enum color color_of(int index) { return (enum color)index; }

/* A struct crosses by pointer: C owns it and Yashy borrows it. */
typedef struct { int32_t x; int32_t y; } point;

static const point origin = { 3, 4 };

const point *origin_point(void) { return &origin; }
int point_sum(const point *p) { return p->x + p->y; }

/* An array parameter is a pointer plus a length. */
static const int32_t numbers[3] = { 10, 20, 12 };

const int32_t *numbers_ptr(void) { return numbers; }
int sum_array(const int32_t *values, int len) {
    int total = 0;
    for (int i = 0; i < len; i++) total += values[i];
    return total;
}

/* Variadic arguments are read by the callee's own rules. */
int variadic_sum(int count, ...) {
    va_list ap;
    va_start(ap, count);
    int total = 0;
    for (int i = 0; i < count; i++) total += va_arg(ap, int);
    va_end(ap);
    return total;
}

/* A null pointer is the only `Option` the boundary carries. */
const char *maybe_name(int present) { return present ? "yashy" : NULL; }
int is_null(const char *p) { return p == NULL; }

/* `system` is the platform's default convention. */
int system_identity(int v) { return v; }
"#;

const YASHY_PROGRAM: &str = r#"// The Yashy half of the conformance matrix. `twin.c` prints the same values
// from C; the test compares the two transcripts.

repr(C) pub struct Point {
    pub x: i32,
    pub y: i32,
}

repr(C) pub enum Color {
    Red,
    Green,
}

extern "C" link "conformance.c" {
    unsafe fn widen_i8(i8 v) -> i8;
    unsafe fn widen_u8(u8 v) -> u8;
    unsafe fn widen_i16(i16 v) -> i16;
    unsafe fn widen_u16(u16 v) -> u16;
    unsafe fn widen_i32(i32 v) -> i32;
    unsafe fn widen_u32(u32 v) -> u32;
    unsafe fn widen_i64(int v) -> int;
    unsafe fn widen_u64(u64 v) -> u64;
    unsafe fn widen_usize(usize v) -> usize;
    unsafe fn next_char(char c) -> char;
    unsafe fn flip(bool b) -> bool;
    unsafe fn color_index(Color c) -> int;
    unsafe fn color_of(int index) -> Color;
    unsafe fn origin_point() -> *const Point;
    unsafe fn point_sum(*const Point p) -> int;
    unsafe fn numbers_ptr() -> *const i32;
    unsafe fn sum_array(*const i32 values, int len) -> int;
    unsafe fn variadic_sum(int count, ...) -> int;
    unsafe fn maybe_name(int present) -> Option[*const u8];
    unsafe fn is_null(Option[*const u8] p) -> int;
}

extern "system" link "conformance.c" {
    unsafe fn system_identity(int v) -> int;
}

fn main() {
    const int small = -8;
    const int medium = -300;
    const int large = -70000;
    print(widen_i8(small as i8) as int);
    print(widen_u8(200 as u8) as int);
    print(widen_i16(medium as i16) as int);
    print(widen_u16(60000 as u16) as int);
    print(widen_i32(large as i32) as int);
    print(widen_u32(4000000000 as u32) as int);
    print(widen_i64(-5000000000));
    print(widen_u64(9000000000 as u64) as int);
    print(widen_usize(9000000000 as usize) as int);
    print(next_char('a'));
    print(flip(true));
    print(flip(false));
    print(color_index(Color.Green));
    const Color restored = color_of(1);
    print(color_index(restored));
    print(unsafe point_sum(origin_point()));
    print(unsafe sum_array(numbers_ptr(), 3));
    const int total = unsafe variadic_sum(3, 1 as i32, 2 as i32, 3 as i32);
    print(total);
    switch maybe_name(1) {
        case Some(_) { print("some"); }
        case None { print("none"); }
    };
    switch maybe_name(0) {
        case Some(_) { print("some"); }
        case None { print("none"); }
    };
    print(unsafe is_null(None));
    print(system_identity(42));
}
"#;

const C_TWIN: &str = r#"#include <stdio.h>
#include "conformance.c"

/* The same values, printed from C. Every line has a counterpart in `main.ya`. */
int main(void) {
    printf("%lld\n", (long long)widen_i8(-8));
    printf("%lld\n", (long long)widen_u8(200));
    printf("%lld\n", (long long)widen_i16(-300));
    printf("%lld\n", (long long)widen_u16(60000));
    printf("%lld\n", (long long)widen_i32(-70000));
    printf("%lld\n", (long long)widen_u32(4000000000u));
    printf("%lld\n", (long long)widen_i64(-5000000000LL));
    printf("%llu\n", (unsigned long long)widen_u64(9000000000ULL));
    printf("%llu\n", (unsigned long long)widen_usize(9000000000ULL));
    printf("%c\n", next_char('a'));
    printf("%s\n", flip(true) ? "true" : "false");
    printf("%s\n", flip(false) ? "true" : "false");
    printf("%d\n", color_index(GREEN));
    printf("%d\n", color_index(color_of(1)));
    printf("%d\n", point_sum(origin_point()));
    printf("%d\n", sum_array(numbers_ptr(), 3));
    printf("%d\n", variadic_sum(3, 1, 2, 3));
    printf("%s\n", maybe_name(1) != NULL ? "some" : "none");
    printf("%s\n", maybe_name(0) != NULL ? "some" : "none");
    printf("%d\n", is_null(NULL));
    printf("%d\n", system_identity(42));
    return 0;
}
"#;

/// The triple the compiler was built for, read from its own machine report.
fn host_target() -> String {
    let output = Command::new(yashyc())
        .args(["doctor", "--json"])
        .output()
        .expect("the compiler must run");
    let text = String::from_utf8_lossy(&output.stdout);
    text.split("\"target\": \"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .map(str::to_string)
        .unwrap_or_else(|| panic!("doctor --json names the target:\n{text}"))
}

/// `printf` writes `\r\n` on Windows because stdout is a text stream; the
/// comparison is about values, not line endings.
fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

fn run(path: &std::path::Path) -> Output {
    common::launch_retrying(path, |path| Command::new(path).output())
        .unwrap_or_else(|error| panic!("{} must run: {error}", path.display()))
}

#[test]
fn the_c_boundary_matches_a_c_caller_case_for_case() {
    let dir = common::work_dir("ffi-conformance");
    write(&dir, "conformance.c", C_FIXTURE);
    write(&dir, "main.ya", YASHY_PROGRAM);
    write(&dir, "twin.c", C_TWIN);

    let built = Command::new(yashyc())
        .args(["build", "main.ya", "-o", "conformance"])
        .current_dir(&dir)
        .output()
        .expect("the compiler must run");
    assert!(
        built.status.success(),
        "the conformance program must build:\n{}",
        String::from_utf8_lossy(&built.stderr)
    );

    let target = host_target();
    let compiled = Command::new("clang")
        .arg(format!("--target={target}"))
        .arg("twin.c")
        .arg("-o")
        .arg(common::exe(&dir, "twin"))
        .current_dir(&dir)
        .output()
        .expect("the C compiler must run");
    assert!(
        compiled.status.success(),
        "the C twin must build:\n{}",
        String::from_utf8_lossy(&compiled.stderr)
    );

    let yashy = stdout(&run(&common::exe(&dir, "conformance")));
    let c = stdout(&run(&common::exe(&dir, "twin")));
    assert_eq!(
        yashy, c,
        "the C boundary and a C caller must read the same bytes"
    );
    // Pin the values too: two programs agreeing on the wrong answer is the
    // failure this differential cannot see on its own.
    assert_eq!(
        yashy,
        "-8\n200\n-300\n60000\n-70000\n4000000000\n-5000000000\n9000000000\n\
         9000000000\nb\nfalse\ntrue\n1\n1\n7\n42\n6\nsome\nnone\n1\n42\n"
    );
}

/// A shape the emitter cannot promise is a coded diagnostic. Before `E0903`
/// the same program built and crashed, which is the one outcome a conformance
/// matrix must never accept.
#[test]
fn an_aggregate_by_value_is_a_diagnostic_not_a_crash() {
    let dir = common::work_dir("ffi-aggregate-diagnostic");
    let cases = [
        (
            "struct",
            "repr(C) struct Point { x: i32, y: i32 }\n\
             extern \"C\" { unsafe fn shift(Point p, int dx) -> int; }\n\
             fn main() {}\n",
        ),
        (
            "array",
            "extern \"C\" { unsafe fn sum([i32; 3] values) -> int; }\nfn main() {}\n",
        ),
        (
            "option",
            "extern \"C\" { unsafe fn f(Option[int] v) -> int; }\nfn main() {}\n",
        ),
        (
            "result",
            "extern \"C\" { unsafe fn f(Result[int, int] v) -> int; }\nfn main() {}\n",
        ),
        (
            "function",
            "extern \"C\" { unsafe fn f(fn(int) -> int cb) -> int; }\nfn main() {}\n",
        ),
    ];
    for (name, source) in cases {
        write(&dir, &format!("{name}.ya"), source);
        let checked = Command::new(yashyc())
            .args(["check", &format!("{name}.ya")])
            .current_dir(&dir)
            .output()
            .expect("the compiler must run");
        let stderr = String::from_utf8_lossy(&checked.stderr);
        assert!(
            stderr.contains("error[E0903]"),
            "the {name} case must be refused with E0903:\n{stderr}"
        );
        assert!(
            stderr.contains("docs: https://yashy.dev/errors/E0903"),
            "the {name} case must name its page:\n{stderr}"
        );
    }
}

/// An `extern` block names a convention the compiler emits, or it is an error.
#[test]
fn an_unsupported_abi_is_a_diagnostic_not_a_link_error() {
    let dir = common::work_dir("ffi-abi-diagnostic");
    for abi in ["stdcall", "fastcall", "vectorcall"] {
        let source = format!(
            "extern \"{abi}\" {{ unsafe fn beep(int frequency) -> int; }}\nfn main() {{}}\n"
        );
        write(&dir, &format!("{abi}.ya"), &source);
        let checked = Command::new(yashyc())
            .args(["check", &format!("{abi}.ya")])
            .current_dir(&dir)
            .output()
            .expect("the compiler must run");
        let stderr = String::from_utf8_lossy(&checked.stderr);
        assert!(
            stderr.contains("error[E0904]"),
            "`{abi}` must be refused with E0904:\n{stderr}"
        );
        assert!(
            stderr.contains(abi),
            "the diagnostic must name the ABI it refuses:\n{stderr}"
        );
    }
    // The two names the compiler does implement are accepted.
    write(
        &dir,
        "system.ya",
        "extern \"system\" { unsafe fn beep(int frequency) -> int; }\nfn main() {}\n",
    );
    let checked = Command::new(yashyc())
        .args(["check", "system.ya"])
        .current_dir(&dir)
        .output()
        .expect("the compiler must run");
    assert!(
        checked.status.success(),
        "`extern \"system\"` must be accepted:\n{}",
        String::from_utf8_lossy(&checked.stderr)
    );
}

/// `dlopen` is a capability, not a back door: the loader resolves a symbol by
/// name, refuses a missing one with the loader's reason, and under the sandbox
/// only loads inside the read allowlist. The plugin is one exported function;
/// the handle stays opaque because a data pointer cannot be cast to a function
/// pointer, so calling it is C's job, not this test's.
#[test]
fn dlopen_loads_resolves_and_refuses() {
    let dir = common::work_dir("ffi-dlopen");
    write(&dir, "plugin.c", "int dl_answer(void) { return 42; }\n");

    let target = host_target();
    let lib_name = if target.contains("windows") {
        "plugin.dll"
    } else if target.contains("darwin") {
        "plugin.dylib"
    } else {
        "plugin.so"
    };
    let lib_path = dir.join(lib_name);
    let mut plugin = Command::new("clang");
    plugin.arg(format!("--target={target}"));
    if target.contains("darwin") {
        plugin.arg("-dynamiclib");
    } else {
        plugin.arg("-shared");
        if !target.contains("windows") {
            plugin.arg("-fPIC");
        }
        if target.contains("msvc") {
            // The MSVC linker exports nothing unless asked; a plain
            // `clang -shared` DLL cannot be resolved with GetProcAddress.
            plugin.arg("-Wl,/EXPORT:dl_answer");
        }
    }
    plugin
        .arg("plugin.c")
        .arg("-o")
        .arg(&lib_path)
        .current_dir(&dir);
    let compiled = plugin.output().expect("the C compiler must run");
    assert!(
        compiled.status.success(),
        "the plugin must build:\n{}",
        String::from_utf8_lossy(&compiled.stderr)
    );

    // Forward slashes: the platform loaders accept them, and the sandbox
    // canonicalises the path before it compares roots.
    let shown = lib_path.to_string_lossy().replace('\\', "/");
    let program = format!(
        "import os;\n\
         \n\
         fn main() {{\n\
         \x20   const opened = os.open(\"{shown}\");\n\
         \x20   if let Ok(library) = opened {{\n\
         \x20       const found = library.symbol(\"dl_answer\");\n\
         \x20       if let Ok(address) = found {{\n\
         \x20           print(\"found ${{address != 0}}\");\n\
         \x20       }} else {{\n\
         \x20           print(\"found false\");\n\
         \x20       }}\n\
         \x20       const absent = library.symbol(\"no_such_symbol\");\n\
         \x20       if let Err(message) = absent {{\n\
         \x20           const named = message != \"\";\n\
         \x20           print(\"missing ${{named}}\");\n\
         \x20       }} else {{\n\
         \x20           print(\"missing false\");\n\
         \x20       }}\n\
         \x20       print(\"close ${{library.close()}}\");\n\
         \x20   }} else {{\n\
         \x20       print(\"open failed\");\n\
         \x20   }}\n\
         }}\n"
    );
    write(&dir, "loader.ya", &program);

    let built = Command::new(yashyc())
        .args(["build", "loader.ya", "-o", "loader"])
        .current_dir(&dir)
        .output()
        .expect("the compiler must run");
    assert!(
        built.status.success(),
        "the loader program must build:\n{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let exe = common::exe(&dir, "loader");

    let run_with = |read_roots: Option<&std::path::Path>| -> String {
        let mut command = Command::new(&exe);
        command
            .env_remove("YASHY_SANDBOX")
            .env_remove("YASHY_SANDBOX_READ");
        if let Some(root) = read_roots {
            let roots = root.to_string_lossy().into_owned();
            command
                .env("YASHY_SANDBOX", "1")
                .env("YASHY_SANDBOX_READ", roots);
        }
        let output = command.output().expect("the loader must run");
        assert!(
            output.status.success(),
            "the loader must exit cleanly:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        stdout(&output)
    };

    assert_eq!(
        run_with(None),
        "found true\nmissing true\nclose 0\n",
        "an unsandboxed load resolves the symbol, refuses the missing one, and closes"
    );
    assert_eq!(
        run_with(Some(&dir)),
        "found true\nmissing true\nclose 0\n",
        "a library inside the read allowlist loads under the sandbox"
    );
    assert_eq!(
        run_with(Some(&dir.join("elsewhere"))),
        "open failed\n",
        "a library outside the read allowlist is refused under the sandbox"
    );
}

/// Render the matrix as the page. `UPDATE_GOLDEN=1` rewrites `docs/ffi.md`.
fn render() -> String {
    let mut text = String::from(
        "# FFI conformance\n\
         \n\
         Every row is proved by one program: `crates/yashy-driver/tests/ffi_conformance.rs`\n\
         calls the C function from Yashy, and a C twin calls the same function and\n\
         prints the same value. The test runs both and compares the transcripts byte\n\
         for byte. A row the language refuses is a coded diagnostic with its own test,\n\
         not a build that fails in the linker.\n\
         \n\
         The page is rendered from the matrix in that file; `UPDATE_GOLDEN=1` rewrites\n\
         it. Add a case to the matrix and it appears here.\n\
         \n\
         | Case | C spelling | Yashy spelling | Status | Proof |\n\
         |---|---|---|---|---|\n",
    );
    for row in MATRIX {
        text.push_str(&format!(
            "| {} | {} | {} | {} | {} |\n",
            row.case, row.c, row.yashy, row.status, row.proof
        ));
    }
    text.push_str(
        "\n\
         ## What is not carried\n\
         \n\
         - **A struct by value.** Whether C passes a struct in registers or behind a\n\
           hidden pointer differs between x86-64 SysV, Windows x64 and AArch64, and the\n\
           emitter does not lower that choice. A struct crosses as `*const T` or\n\
           `*mut T`; anything else is [E0903](errors/E0903.md).\n\
         - **A function pointer.** A Yashy function value is a closure (a code pointer\n\
           and an environment), not a C function pointer, so a callback cannot be a\n\
           parameter yet. C calls an exported Yashy symbol instead: that is the\n\
           `--emit=cdylib` surface in [library.md](library.md), not a function pointer.\n\
         - **`stdcall`, `fastcall`, `vectorcall`.** Every target Yashy builds for is\n\
           64-bit, where the first two do not exist and the third is a different ABI.\n\
           Naming one is [E0904](errors/E0904.md), not a link error.\n\
         \n\
         ## Where it runs\n\
         \n\
         The matrix runs wherever the test suite runs. The recorded run is the\n\
         Windows x86-64 host; the same test is the gate on the other targets, so a\n\
         row that only works on one of them is a failing test there, not a claim here.\n",
    );
    text
}

#[test]
fn docs_ffi_is_generated_from_the_matrix() {
    let page = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("docs")
        .join("ffi.md");
    let text = render();
    if std::env::var("UPDATE_GOLDEN").is_ok() {
        std::fs::write(&page, &text)
            .unwrap_or_else(|error| panic!("writing {} failed: {error}", page.display()));
        return;
    }
    let pinned = std::fs::read_to_string(&page)
        .unwrap_or_else(|error| panic!("{} must be readable: {error}", page.display()));
    assert_eq!(
        text, pinned,
        "docs/ffi.md is stale; rerun with UPDATE_GOLDEN=1"
    );
}
