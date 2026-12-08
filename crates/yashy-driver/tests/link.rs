//! Link directives: `extern "C" link "m"` must reach the linker, and a
//! program that needs a library the platform hides (libm on Linux) must link
//! without the user writing anything.
//!
//! The execution test at the bottom runs only on the host; the CI matrix runs
//! the same test on Windows and Linux and pins the same bytes, which is what
//! makes "identical output on both platforms" a checked claim rather than an
//! intention.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use yashy_common::SourceMap;
use yashy_lexer::Lexer;
use yashy_parser::Parser;
use yashy_sema::{check_program, HirProgram};

use yashy_driver::pipeline::{link_directives, link_inputs};

/// Parse and check `src`, treating every failure as a broken test fixture.
fn hir_of(src: &str) -> HirProgram {
    let mut sources = SourceMap::new();
    let file = sources.add_file("link.ya", src.to_string());
    let tokens = Lexer::new(src)
        .tokenize()
        .expect("the fixture's lexer must succeed");
    let mut parser = Parser::new(tokens, &sources, file);
    let program = parser
        .parse_program()
        .expect("the fixture must parse");
    check_program(&program, &sources, file).expect("the fixture must check")
}

fn directives(src: &str) -> Vec<String> {
    link_directives(&hir_of(src))
}

#[test]
fn a_link_directive_adds_the_library_flag() {
    let flags = directives(
        r#"extern "C" link "m" {
               unsafe fn sqrt(float x) -> float;
           }

           fn main() {}
           "#,
    );
    assert_eq!(flags, vec!["-lm".to_string()]);
}

#[test]
fn a_declaration_without_a_link_contributes_nothing() {
    let flags = directives(
        r#"extern "C" {
               unsafe fn abs(i32 x) -> i32;
           }

           fn main() {}
           "#,
    );
    assert!(flags.is_empty(), "no `link` directive, no flag: {flags:?}");
}

#[test]
fn one_library_named_by_two_blocks_is_linked_once() {
    // Two headers can both say they need libm; passing `-lm` twice is legal but
    // wrong in a build command a user reads, and the plan promises one flag per
    // library.
    let flags = directives(
        r#"extern "C" link "m" {
               unsafe fn sqrt(float x) -> float;
           }

           extern "C" link "m" {
               unsafe fn cos(float x) -> float;
           }

           fn main() {}
           "#,
    );
    assert_eq!(flags, vec!["-lm".to_string()]);
}

#[test]
fn two_different_libraries_keep_source_order() {
    let flags = directives(
        r#"extern "C" link "m" {
               unsafe fn sqrt(float x) -> float;
           }

           extern "C" link "pthread" {
               unsafe fn pthread_self() -> usize;
           }

           fn main() {}
           "#,
    );
    assert_eq!(flags, vec!["-lm".to_string(), "-lpthread".to_string()]);
}

/// A source map whose entry file is `project/main.ya`, matching [`hir_of`]'s
/// file id zero. Only the path matters to `link_inputs`.
fn project_sources(src: &str) -> SourceMap {
    let mut sources = SourceMap::new();
    sources.add_file("project/main.ya", src.to_string());
    sources
}

#[test]
fn a_link_clause_that_names_a_file_is_an_input_not_a_library() {
    // A `-sys` package vendors its C source. `-lnative/fixture.c` would ask the
    // linker for a library with a slash and a `.c` in its name, which can only
    // fail; the file itself is what the build needs.
    let src = r#"extern "C" link "native/fixture.c" {
                   unsafe fn add(int a, int b) -> int;
               }

               fn main() {}
               "#;
    assert!(
        directives(src).is_empty(),
        "a file input must not become a `-l` flag"
    );

    let inputs = link_inputs(&hir_of(src), &project_sources(src));
    // Compare as paths, not bytes: the clause's `native/fixture.c` and the
    // source map's `project/main.ya` can be spelled with either separator, and
    // Windows renders the joined result with backslashes.
    assert_eq!(inputs.len(), 1, "one file is one input: {inputs:?}");
    assert_eq!(
        Path::new(&inputs[0]),
        Path::new("project").join("native").join("fixture.c"),
        "the input is resolved beside the file that wrote the clause"
    );
}

#[test]
fn an_absolute_link_input_stays_absolute() {
    // A manifest that resolves a vendored source once names an absolute path;
    // joining it onto the source directory would invent a path under it.
    let absolute = std::env::temp_dir().join("yashy-vendored.o");
    // The clause is source text, so a Windows path's backslashes need escaping
    // before they reach the lexer (`\U` is not a valid escape).
    let spelling = absolute
        .to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    let src = format!(
        "extern \"C\" link \"{spelling}\" {{\n    unsafe fn f(int x) -> int;\n}}\n\nfn main() {{}}\n"
    );
    let inputs = link_inputs(&hir_of(&src), &project_sources(&src));
    assert_eq!(inputs.len(), 1, "one file is one input: {inputs:?}");
    assert_eq!(Path::new(&inputs[0]), absolute.as_path());
}

#[test]
fn a_file_named_twice_is_linked_once() {
    // Two binding modules can both name the same fixture. Passing it twice is
    // legal but wrong in a command a user reads, and the plan promises one
    // input per file.
    let src = r#"extern "C" link "fixture.c" {
                   unsafe fn add(int a, int b) -> int;
               }

               extern "C" link "fixture.c" {
                   unsafe fn sub(int a, int b) -> int;
               }

               fn main() {}
               "#;
    let inputs = link_inputs(&hir_of(src), &project_sources(src));
    assert_eq!(inputs.len(), 1, "one file is one input: {inputs:?}");
}

fn work_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("yashy-link-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("the test work directory must be creatable");
    dir
}

/// Run the executable, or `None` when the operating system refused to start it.
///
/// An Application Control / Device Guard policy blocks a content-defined subset
/// of newly linked executables (`os error 4551`). That verdict is about the
/// machine, not the compiler, and it is retried deterministically for the same
/// bytes, so the execution assertion is skipped rather than reported as a code
/// failure; CI, which has no such policy, runs it for real. The build step
/// above is never skipped, so a link failure still fails this test on every
/// host.
fn run_or_skip(exe: &Path) -> Option<std::process::Output> {
    match common::launch_output(exe) {
        Ok(output) => Some(output),
        Err(error) if is_policy_block(&error) => {
            eprintln!(
                "skipping the execution assertion: an Application Control policy \
                 blocked {} ({error}); the build itself succeeded",
                exe.display()
            );
            None
        }
        Err(error) => panic!(
            "the compiled executable at {} must be runnable: {error}",
            exe.display()
        ),
    }
}

fn is_policy_block(error: &std::io::Error) -> bool {
    error.raw_os_error() == Some(4551)
        || error.to_string().contains("blocked")
        || error.to_string().contains("Application Control")
}

#[test]
fn the_same_program_produces_identical_output_on_both_platforms() {
    // `sqrt` is in libm on Linux and in the CRT on Windows. The program names
    // no library, so this passes only if the driver supplies the platform
    // default. `%.17g` is exact for a double on both, so the pinned bytes are
    // meaningful in either CI job.
    let dir = work_dir();
    let source = dir.join("math.ya");
    fs::write(
        &source,
        r#"extern "C" {
    unsafe fn sqrt(float x) -> float;
}

fn main() {
    print(sqrt(2.0));
}
"#,
    )
    .expect("the fixture must be writable");

    let exe = dir.join(format!("math{}", std::env::consts::EXE_SUFFIX));
    let built = Command::new(common::yashyc())
        .arg("build")
        .arg(&source)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("the yashyc CLI must be runnable");
    assert!(
        built.status.success(),
        "the math program must build:\n{}",
        String::from_utf8_lossy(&built.stderr)
    );

    let output = match run_or_skip(&exe) {
        Some(output) => output,
        None => return,
    };
    assert!(output.status.success(), "the math program must exit 0");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "1.4142135623730951\n",
        "the same program must print the same bytes on every platform"
    );
}

#[test]
fn a_cold_runtime_cache_still_builds() {
    // The driver writes the runtime C sources into `.yashy/` and compiles them
    // beside the output whenever the object cache misses. `runtime.c` includes
    // the generated Unicode tables, so that directory has to carry the header
    // too. A warm cache hides a missing header: this build points the cache at
    // an empty directory so the fallback path is the one under test.
    let dir = common::work_dir("cold-runtime-cache");
    let cache = dir.join("cold-cache");
    let source = dir.join("hello.ya");
    fs::write(&source, "fn main() {\n    print(\"cold cache\");\n}\n")
        .expect("the fixture must be writable");

    let exe = dir.join(format!("hello{}", std::env::consts::EXE_SUFFIX));
    let built = Command::new(common::yashyc())
        .env("YASHY_CACHE_DIR", &cache)
        .arg("build")
        .arg(&source)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("the yashyc CLI must be runnable");
    assert!(
        built.status.success(),
        "a build with no cached runtime object must still succeed:\n{}",
        String::from_utf8_lossy(&built.stderr)
    );
    // The runtime was written beside the output for this build; the Unicode
    // header `runtime.c` includes must have travelled with it.
    let runtime_dir = dir.join("hello.yashy");
    assert!(
        runtime_dir.join("src").join("grapheme_data.h").is_file(),
        "the fallback build writes the Unicode header beside runtime.c"
    );
}

/// Find the direct-link tool the way the direct-link path does:
/// `$YASHY_LLD`, beside a `clang` on PATH, or on PATH itself. The
/// MSVC family wants `lld-link`; every other family wants `ld.lld`
/// (either tool name is accepted by the driver's own search, and
/// this helper mirrors that).
fn find_ld_lld() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("YASHY_LLD") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Some(path);
        }
    }
    let path_var = std::env::var_os("PATH")?;
    let dirs: Vec<PathBuf> = std::env::split_paths(&path_var).collect();
    for dir in &dirs {
        if dir.join("clang.exe").is_file() || dir.join("clang").is_file() {
            for name in ["ld.lld.exe", "ld.lld", "lld-link.exe", "lld-link", "ld64.lld.exe", "ld64.lld"] {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    for dir in &dirs {
        for name in ["ld.lld.exe", "ld.lld", "lld-link.exe", "lld-link", "ld64.lld.exe", "ld64.lld"] {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// The direct link supports exactly the hosts whose default target it
/// can link: Linux ELF, MinGW COFF, MSVC COFF and Mach-O. Everywhere
/// else the refusal is the behaviour under test.
#[cfg(not(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, any(target_env = "gnu", target_env = "msvc"))
)))]
#[test]
fn the_direct_lld_link_refuses_an_unsupported_target_by_name() {
    let dir = common::work_dir("lld-refusal");
    let source = dir.join("main.ya");
    fs::write(&source, "fn main() {\n    print(41);\n}\n").expect("the fixture must be writable");
    let built = Command::new(common::yashyc())
        .args(["build", "--linker=lld"])
        .arg(&source)
        .arg("-o")
        .arg(dir.join("hello"))
        .output()
        .expect("the yashyc CLI must be runnable");
    assert!(!built.status.success(), "a non-ELF target must be refused");
    let stderr = String::from_utf8_lossy(&built.stderr);
    assert!(
        stderr.contains("Linux ELF"),
        "the refusal must name the supported shape:\n{stderr}"
    );
}

#[cfg(any(
    all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")),
    all(target_os = "macos", any(target_arch = "x86_64", target_arch = "aarch64")),
    all(
        windows,
        any(target_env = "gnu", target_env = "msvc"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
#[test]
fn the_direct_lld_link_builds_an_executable() {
    let Some(lld) = find_ld_lld() else {
        eprintln!("skipping: no ld.lld found (set YASHY_LLD to run this test)");
        return;
    };
    let dir = common::work_dir("lld-link");
    let source = dir.join("main.ya");
    fs::write(
        &source,
        "fn main() {\n    let xs = []int { 10, 20, 30 };\n    let total = 0;\n    for i in 0..xs.len() {\n        if let Some(v) = xs[i] {\n            total = total + v;\n        }\n    }\n    xs.free();\n    print(total);\n}\n",
    )
    .expect("the fixture must be writable");
    let exe = dir.join("hello-lld");
    let built = Command::new(common::yashyc())
        .env("YASHY_LLD", &lld)
        .args(["build", "--linker=lld"])
        .arg(&source)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("the yashyc CLI must be runnable");
    assert!(
        built.status.success(),
        "the direct lld link must succeed:\n{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let output = run_or_skip(&exe).expect("the directly linked executable must run");
    assert!(output.status.success(), "the directly linked executable must exit 0");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "60\n");
}
