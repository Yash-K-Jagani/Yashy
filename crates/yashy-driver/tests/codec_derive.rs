//! `Encode`/`Decode` derives at run time: a struct round-trips through a
//! deterministic wire form, and a malformed wire is an error value rather
//! than a fault.

mod common;

use std::process::Command;

fn run(name: &str, body: &str) -> (String, String, bool) {
    let source = format!(
        "struct Pair derive(Encode, Decode) {{ a: int, b: int }}\nfn main() {{\n{body}\n}}\n"
    );
    run_source(name, &source)
}

fn run_source(name: &str, source: &str) -> (String, String, bool) {
    let dir = common::work_dir(name);
    common::write(&dir, "main.ya", source);
    let exe = dir.join(format!("main{}", std::env::consts::EXE_SUFFIX));
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let paths = common::search_path(&[
        root.join("crates/yashy-stdlib/yashy"),
        root.join("packages/db/src"),
    ]);
    let build = Command::new(common::yashyc())
        .arg("build")
        .arg(dir.join("main.ya"))
        .arg("-o")
        .arg(&exe)
        .env("YASHY_PATH", &paths)
        .current_dir(&dir)
        .output()
        .expect("the compiler must run");
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let output = Command::new(&exe).output().expect("the program must run");
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        output.status.success(),
    )
}

#[test]
fn a_derived_codec_round_trips() {
    let body = "let p = Pair { a: 42, b: -7 }; \
                let wire = p.encode(); \
                print(wire); \
                switch Pair::decode(wire) { \
                    case Ok(q) { print(str_from_i64(q.a) + \":\" + str_from_i64(q.b)); } \
                    case Err(_) { print(\"bad\"); } \
                };";
    let (stdout, stderr, ok) = run("codec-derive-roundtrip", body);
    assert!(ok, "{stderr}");
    // The codec wire form: a version byte then `<len>:<digits>` per field.
    assert_eq!(stdout, "\u{1}2:42\u{1}2:-7\n42:-7\n");
}

#[test]
fn a_malformed_wire_is_an_error_value() {
    let body = "switch Pair::decode(\"not:an:int\") { \
                    case Ok(_) { print(\"unexpected\"); } \
                    case Err(_) { print(\"rejected\"); } \
                };";
    let (stdout, stderr, ok) = run("codec-derive-malformed", body);
    assert!(ok, "{stderr}");
    assert_eq!(stdout, "rejected\n");
}

#[test]
fn a_malformed_wire_names_the_typed_codec_error() {
    let body = "switch Pair::decode(\"1\") { \
                    case Ok(_) { print(\"unexpected\"); } \
                    case Err(error) { \
                        switch error { \
                            case codec.CodecError.BadFieldCount { print(\"count\"); } \
                            case BadField(index) { print(\"field ${index}\"); } \
                        } \
                    } \
                };";
    let (stdout, stderr, ok) = run("codec-derive-typed-error", body);
    assert!(ok, "{stderr}");
    assert_eq!(stdout, "field 0\n");
}

#[test]
fn a_bad_second_field_names_its_index() {
    let body = "let p = Pair { a: 42, b: -7 }; \
                let encoded = p.encode(); \
                let wire = encoded.slice(0, 5) + string.from_byte(1) + \"3:xyz\"; \
                switch Pair::decode(wire) { \
                    case Ok(_) { print(\"unexpected\"); } \
                    case Err(error) { \
                        switch error { \
                            case codec.CodecError.BadFieldCount { print(\"count\"); } \
                            case BadField(index) { print(\"field ${index}\"); } \
                        } \
                    } \
                };";
    let source = format!(
        "import string;\nstruct Pair derive(Encode, Decode) {{ a: int, b: int }}\nfn main() {{\n{body}\n}}\n"
    );
    let (stdout, stderr, ok) = run_source("codec-derive-bad-second", &source);
    assert!(ok, "{stderr}");
    assert_eq!(stdout, "field 1\n");
}

#[test]
fn a_codec_imported_derive_calls_into_the_codec() {
    let source = "import codec;\n\
        struct Pair derive(Encode, Decode) { a: int, b: int }\n\
        fn main() {\n\
            let p = Pair { a: 42, b: -7 };\n\
            let wire = p.encode();\n\
            print(wire);\n\
            switch Pair::decode(wire) {\n\
                case Ok(q) { print(str_from_i64(q.a) + \":\" + str_from_i64(q.b)); }\n\
                case Err(_) { print(\"bad\"); }\n\
            };\n\
        }\n";
    let (stdout, stderr, ok) = run_source("codec-derive-imported", source);
    assert!(ok, "{stderr}");
    // Identical bytes to the self-contained spelling: same wire form.
    assert_eq!(stdout, "\u{1}2:42\u{1}2:-7\n42:-7\n");
}

#[test]
fn a_wrong_field_count_is_rejected() {
    let body = "switch Pair::decode(\"1\") { \
                    case Ok(_) { print(\"unexpected\"); } \
                    case Err(_) { print(\"rejected\"); } \
                };";
    let (stdout, stderr, ok) = run("codec-derive-count", body);
    assert!(ok, "{stderr}");
    assert_eq!(stdout, "rejected\n");
}
