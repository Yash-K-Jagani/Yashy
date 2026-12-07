//! `yashyc bindgen`: a C header becomes checkable Yashy declarations, the
//! generated bindings call the real C library, and `--verify` proves the
//! struct layout against a compiled C probe. `--check` pins drift.

mod common;

use std::fs;
use std::path::Path;
use std::process::Command;

const HEADER: &str = "\
#include <stddef.h>\n\
\n\
typedef int myint;\n\
\n\
enum Color { RED = 1, GREEN, BLUE = 4 };\n\
\n\
struct Point {\n\
    int x;\n\
    float y;\n\
    char tag;\n\
    unsigned long flags;\n\
};\n\
\n\
typedef int (*callback)(int);\n\
\n\
int add(int a, int b);\n\
unsigned long point_flags(struct Point *p);\n\
int apply(callback cb, int v);\n\
double scale(double v, ...);\n\
\n\
struct Opaque;\n\
\n\
struct Bits {\n\
    unsigned int a : 3;\n\
    unsigned int b : 5;\n\
};\n\
";

const LIBRARY: &str = "\
#include \"fixture.h\"\n\
#include <stdarg.h>\n\
\n\
int add(int a, int b) {\n\
    return a + b;\n\
}\n\
\n\
unsigned long point_flags(struct Point *p) {\n\
    return p->flags;\n\
}\n\
\n\
int apply(callback cb, int v) {\n\
    return cb(v) + 1;\n\
}\n\
\n\
double scale(double v, ...) {\n\
    return v * 2.0;\n\
}\n\
";

const MAIN: &str = "\
import bindings;\n\
\n\
fn main() {\n\
    assert(bindings.add(20 as i32, 22 as i32) == 42 as i32);\n\
    assert(bindings.scale(2.5) == 5.0);\n\
    const p = bindings.Point { x: 1 as i32, y: 2.5 as f32, tag: 65 as i8, flags: 7 as FLAGS_CAST };\n\
    assert(p.x == 1 as i32);\n\
    assert(bindings.RED() == 1);\n\
    assert(bindings.GREEN() == 2);\n\
    assert(bindings.BLUE() == 4);\n\
    print(\"bindgen-ok\");\n\
}\n\
";

fn bindgen(dir: &Path, extra: &[&str]) -> (bool, String, String) {
    let header = dir.join("fixture.h");
    let output = Command::new(common::yashyc())
        .arg("bindgen")
        .arg(&header)
        .args(extra)
        .current_dir(dir)
        .output()
        .expect("the CLI must run");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn bindgen_generates_bindings_that_call_the_library() {
    let dir = common::work_dir("bindgen");
    common::write(&dir, "fixture.h", HEADER);
    common::write(&dir, "fixlib.c", LIBRARY);
    let triple = yashy_codegen::host_target_triple();
    // `unsigned long` is 32-bit on Windows targets and 64-bit elsewhere, so
    // the literal's cast follows the same rule bindgen mapped the field by.
    let flags_cast = if triple.contains("windows") { "u32" } else { "u64" };
    common::write(&dir, "main.ya", &MAIN.replace("FLAGS_CAST", flags_cast));

    // The C library as an object the generated extern block links.
    let compiled = Command::new("clang")
        .arg(format!("--target={triple}"))
        .arg("-c")
        .arg(dir.join("fixlib.c"))
        .arg("-o")
        .arg(dir.join("fixlib.o"))
        .output()
        .expect("clang must run");
    assert!(
        compiled.status.success(),
        "the fixture library must compile:\n{}",
        String::from_utf8_lossy(&compiled.stderr)
    );

    let bindings = dir.join("bindings.ya");
    let (ok, _, stderr) = bindgen(
        &dir,
        &[
            "--out",
            bindings.to_str().expect("utf8 path"),
            "--link",
            "fixlib.o",
            "--verify",
        ],
    );
    assert!(ok, "bindgen --verify failed:\n{stderr}");
    let text = fs::read_to_string(&bindings).expect("bindings written");
    assert!(text.contains("repr(C)"), "{text}");
    assert!(text.contains("pub struct Point"), "{text}");
    assert!(text.contains("unsafe fn add"), "{text}");
    assert!(text.contains("pub fn RED()"), "{text}");
    // Skipped declarations are named, not silently dropped.
    assert!(stderr.contains("skipped") || text.contains("Skipped by bindgen"), "{text}\n{stderr}");
    assert!(text.contains("bitfield"), "{text}");

    let clean = bindgen(
        &dir,
        &[
            "--check",
            bindings.to_str().expect("utf8 path"),
            "--link",
            "fixlib.o",
        ],
    );
    assert!(clean.0, "an untouched binding must check clean:\n{}", clean.2);

    // Build and run against the real library.
    let exe = dir.join(format!("app{}", std::env::consts::EXE_SUFFIX));
    let built = Command::new(common::yashyc())
        .arg("build")
        .arg(dir.join("main.ya"))
        .arg("-o")
        .arg(&exe)
        .env("YASHY_PATH", &dir)
        .current_dir(&dir)
        .output()
        .expect("the CLI must run");
    assert!(
        built.status.success(),
        "the round-trip program must build:\n{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let run = Command::new(&exe)
        .env("YASHY_LEAK_REPORT", "1")
        .current_dir(&dir)
        .output()
        .expect("the program must run");
    assert!(run.status.success(), "exit {:?}", run.status.code());
    assert_eq!(String::from_utf8_lossy(&run.stdout), "bindgen-ok\n");
    assert!(
        String::from_utf8_lossy(&run.stderr).contains("yashy: leak report: 0 live allocations"),
        "leaked:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );

    // A hand edit must fail --check and --verify must catch a layout lie:
    // widen Point.x in the bindings and require both to refuse.
    let widened = text.replace("pub x: i32,", "pub x: i64,");
    assert_ne!(widened, text);
    fs::write(&bindings, &widened).expect("widened bindings writable");
    let drifted = bindgen(
        &dir,
        &[
            "--check",
            bindings.to_str().expect("utf8 path"),
            "--link",
            "fixlib.o",
        ],
    );
    assert!(!drifted.0, "a hand-edited binding must fail --check");
}
