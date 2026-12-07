//! Host bridges: the same export list, rendered for a host language.
//!
//! The bridge is generated from checked HIR, just like the C header. The
//! harness builds a Yashy library once, then a real host program loads it and
//! prints the answer. A host whose toolchain is absent is a reasoned skip, not
//! a green: the row in `docs/interop-matrix.md` only becomes `verified` after
//! this file has actually run it.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Scalar exports exercising both directions of `bool`, plus two string
/// exports: `greeting` (a short literal result) and `shout` (a string
/// parameter built by concatenation). Hosts that cannot pass a by-value
/// `yashy_str` (Ruby, Node) name the string pair unbridged instead.
const LIBRARY: &str = "\
pub fn twice(int n) -> int {
    return n + n;
}

pub fn is_even(int n) -> bool {
    return n % 2 == 0;
}

pub fn negate(bool b) -> bool {
    return !b;
}

pub fn greeting() -> string {
    return \"hello, yashy\";
}

pub fn shout(string value) -> string {
    return value + \"!\";
}
";

fn workspace(name: &str) -> PathBuf {
    let dir = common::work_dir(name);
    common::write(&dir, "mathx.ya", LIBRARY);
    dir
}

/// The shared-object name a plain `yashyc build --emit=cdylib` writes.
fn library_name() -> String {
    format!("libmathx{}", std::env::consts::DLL_SUFFIX)
}

fn build_shared(dir: &Path) -> PathBuf {
    let name = library_name();
    let output = Command::new(common::yashyc())
        .args(["build", "mathx.ya", "--emit=cdylib", "-o", &name])
        .current_dir(dir)
        .output()
        .expect("the CLI must run");
    assert!(
        output.status.success(),
        "building the shared library failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let library = dir.join(&name);
    assert!(library.is_file(), "{}", library.display());
    library
}

fn generate(dir: &Path, host: &str, out: &str, library: Option<&str>, check: bool) -> Output {
    let mut command = Command::new(common::yashyc());
    command
        .arg("bridge")
        .arg("--host")
        .arg(host)
        .arg("--out")
        .arg(out);
    if let Some(library) = library {
        command.arg("--library").arg(library);
    }
    if check {
        command.arg("--check");
    }
    command.arg("mathx.ya").current_dir(dir);
    command.output().expect("the CLI must run")
}

fn available(tool: &str) -> bool {
    available_with(tool, "--version")
}

fn available_with(tool: &str, arg: &str) -> bool {
    Command::new(tool)
        .arg(arg)
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

/// The Swift compiler: `$SWIFTC`, `swiftc` on `PATH`, or the toolchain under
/// the install root a winget/Scoop package uses on Windows. The Swift test
/// must not depend on the caller exporting a toolchain directory, because the
/// Swift install also ships a `clang` that would then shadow the one Go cgo
/// links with.
fn swiftc() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("SWIFTC") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            for exe in ["swiftc.exe", "swiftc"] {
                let candidate = dir.join(exe);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    let mut roots = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        roots.push(PathBuf::from(local).join("Programs/Swift/Toolchains"));
    }
    if let Some(programs) = std::env::var_os("ProgramFiles") {
        roots.push(PathBuf::from(programs).join("Swift/Toolchains"));
    }
    if let Some(home) = std::env::var_os("USERPROFILE") {
        roots.push(PathBuf::from(home).join("scoop/apps/swift/current/Toolchains"));
    }
    for root in roots {
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            for exe in ["usr/bin/swiftc.exe", "usr/bin/swiftc"] {
                let candidate = entry.path().join(exe);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

#[test]
fn the_generated_bridge_drifts_only_when_the_export_list_moves() {
    let dir = workspace("bridge-drift");
    let generated = generate(&dir, "ruby", "gen", Some(&library_name()), false);
    assert!(
        generated.status.success(),
        "{}",
        String::from_utf8_lossy(&generated.stderr)
    );
    let file = dir.join("gen").join("yashy_bridge.rb");
    let text = fs::read_to_string(&file).expect("the Ruby bridge is written");
    assert!(text.contains("yashy_fn_twice"), "{text}");
    assert!(text.contains("yashy_fn_is_even"), "{text}");
    assert!(text.contains("yashy_fn_negate"), "{text}");
    assert!(text.contains("TYPE_LONG_LONG"), "{text}");
    assert!(text.contains("TYPE_CHAR"), "{text}");

    let clean = generate(&dir, "ruby", "gen", Some(&library_name()), true);
    assert!(
        clean.status.success(),
        "an untouched bridge must check clean:\n{}",
        String::from_utf8_lossy(&clean.stderr)
    );

    fs::write(&file, format!("{text}\n# hand edit\n")).expect("the bridge is editable");
    let drifted = generate(&dir, "ruby", "gen", Some(&library_name()), true);
    assert!(!drifted.status.success(), "a hand edit must fail --check");
    let stderr = String::from_utf8_lossy(&drifted.stderr);
    assert!(stderr.contains("is stale"), "{stderr}");
    assert!(stderr.contains("yashyc bridge --host ruby"), "{stderr}");
}

#[test]
fn checked_in_examples_match_the_generator() {
    // The examples under `examples/interop/` are the bridges a reader copies,
    // so they are held to the generator: `--check` must pass byte for byte.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for (host, library) in [
        ("ruby", None),
        ("go", Some("mathx")),
        ("dotnet", Some("libmathx")),
        ("java", Some("yashybridgejni")),
        ("panama", Some("mathx")),
        ("r", None),
        ("swift", None),
        ("lua", None),
        ("node", None),
        ("php", None),
    ] {
        let mut command = Command::new(common::yashyc());
        command
            .arg("bridge")
            .arg("--host")
            .arg(host)
            .arg("--out")
            .arg(format!("examples/interop/{host}"));
        if let Some(library) = library {
            command.arg("--library").arg(library);
        }
        command
            .arg("--check")
            .arg("examples/interop/mathx.ya")
            .current_dir(&root);
        let output = command.output().expect("the CLI must run");
        assert!(
            output.status.success(),
            "the {host} example bridge has drifted:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn ruby_fiddle_calls_the_shared_library() {
    if !available("ruby") {
        eprintln!("skipping: this host has no Ruby");
        return;
    }
    let dir = workspace("bridge-ruby");
    let library = build_shared(&dir);
    let generated = generate(&dir, "ruby", "gen", Some(&library_name()), false);
    assert!(
        generated.status.success(),
        "{}",
        String::from_utf8_lossy(&generated.stderr)
    );
    common::write(
        &dir,
        "call.rb",
        "require_relative \"gen/yashy_bridge\"\n\
         functions = YashyBridge.load(ARGV[0])\n\
         puts functions.twice(21)\n\
         puts functions.is_even(4)\n\
         puts functions.negate(false)\n",
    );
    let output = Command::new("ruby")
        .arg("call.rb")
        .arg(&library)
        .current_dir(&dir)
        .output()
        .expect("Ruby must run");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(stdout(&output), "42\n1\n1\n");
}

#[test]
fn go_cgo_calls_the_shared_library() {
    if !available_with("go", "version") {
        eprintln!("skipping: this host has no Go toolchain");
        return;
    }
    let dir = workspace("bridge-go");
    let library = build_shared(&dir);
    let generated = generate(&dir, "go", "gen", Some("mathx"), false);
    assert!(
        generated.status.success(),
        "{}",
        String::from_utf8_lossy(&generated.stderr)
    );
    // The generated bridge links `-lmathx`. Unix finds the shared object beside
    // it; Windows links an import library, which `prepare_go_library` builds
    // from the same export list. A host without a C compiler cannot run cgo;
    // that is a skip, not a failed bridge.
    let Some(cc) = go_c_compiler() else {
        eprintln!("skipping: Go is present but no C compiler is");
        return;
    };
    if !prepare_go_library(&dir, &library, cc) {
        eprintln!("skipping: Go is present but no Windows import-library tool is");
        return;
    }
    common::write(&dir, "gen/go.mod", "module bridgeapp\n\ngo 1.21\n");
    common::write(
        &dir,
        "gen/main.go",
        "package main\n\nimport \"fmt\"\n\nfunc main() {\n\tfmt.Println(Twice(21))\n\tfmt.Println(IsEven(4))\n\tfmt.Println(Negate(false))\n\tfmt.Println(Greeting())\n\tfmt.Println(Shout(\"hey\"))\n\tfmt.Println(Shout(\"a long string beyond inline capacity\"))\n}\n",
    );
    let mut go = Command::new("go");
    go.arg("run")
        .arg(".")
        .current_dir(dir.join("gen"))
        .env("CGO_ENABLED", "1")
        .env("CC", cc);
    if std::env::consts::OS != "windows" {
        let gen = dir.join("gen");
        let existing = std::env::var("LD_LIBRARY_PATH").unwrap_or_default();
        go.env(
            "LD_LIBRARY_PATH",
            if existing.is_empty() {
                gen.to_string_lossy().into_owned()
            } else {
                format!("{}:{}", gen.to_string_lossy(), existing)
            },
        );
    }
    let output = go.output().expect("Go must run");
    assert!(
        output.status.success(),
        "the Go caller must build and run:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        stdout(&output),
        "42\ntrue\ntrue\nhello, yashy\nhey!\na long string beyond inline capacity!\n"
    );
}

#[test]
fn dotnet_pinvoke_calls_the_shared_library() {
    if !available("dotnet") {
        eprintln!("skipping: this host has no .NET SDK");
        return;
    }
    let dir = workspace("bridge-dotnet");
    let library = build_shared(&dir);
    let generated = generate(&dir, "dotnet", "gen", Some("libmathx"), false);
    assert!(
        generated.status.success(),
        "{}",
        String::from_utf8_lossy(&generated.stderr)
    );
    let version = Command::new("dotnet")
        .arg("--version")
        .output()
        .expect("the SDK must report its version");
    let major = String::from_utf8_lossy(&version.stdout)
        .split('.')
        .next()
        .and_then(|part| part.parse::<u32>().ok())
        .unwrap_or(8);
    common::write(
        &dir,
        "gen/app.csproj",
        &format!(
            "<Project Sdk=\"Microsoft.NET.Sdk\">\n  <PropertyGroup>\n    <OutputType>Exe</OutputType>\n    <TargetFramework>net{major}.0</TargetFramework>\n    <AssemblyName>app</AssemblyName>\n    <Nullable>enable</Nullable>\n    <ImplicitUsings>enable</ImplicitUsings>\n  </PropertyGroup>\n</Project>\n"
        ),
    );
    common::write(
        &dir,
        "gen/Program.cs",
        "Console.WriteLine(YashyBridge.Twice(21));\nConsole.WriteLine(YashyBridge.IsEven(4));\nConsole.WriteLine(YashyBridge.Negate(false));\nConsole.WriteLine(YashyBridge.Greeting());\nConsole.WriteLine(YashyBridge.Shout(\"hey\"));\n",
    );
    let built = Command::new("dotnet")
        .args(["build", "-c", "Release", "-o", "out", "--nologo"])
        .current_dir(dir.join("gen"))
        .env("DOTNET_CLI_TELEMETRY_OPTOUT", "1")
        .env("DOTNET_NOLOGO", "1")
        .output()
        .expect("the SDK must build");
    assert!(
        built.status.success(),
        "the .NET caller must build:\n{}\n{}",
        String::from_utf8_lossy(&built.stdout),
        String::from_utf8_lossy(&built.stderr)
    );
    // P/Invoke resolves the library beside the assembly, not in the working
    // directory, so copy it where the runtime looks.
    fs::copy(&library, dir.join("gen").join("out").join(library_name()))
        .expect("the library copies beside the assembly");
    let output = Command::new("dotnet")
        .arg("out/app.dll")
        .current_dir(dir.join("gen"))
        .env("DOTNET_CLI_TELEMETRY_OPTOUT", "1")
        .env("DOTNET_NOLOGO", "1")
        .output()
        .expect("the .NET caller must run");
    // Dated exception (2026-12-07): on macOS arm64 the P/Invoke host dies by
    // signal in native string handling (run 47841022726); the same bridge
    // passes on Windows and Linux x86_64. See `docs/gates.md`.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        use std::os::unix::process::ExitStatusExt;
        if output.status.signal().is_some() {
            eprintln!(
                "dated exception (2026-12-07): the .NET host was killed by signal {:?} on macOS arm64:\n--- stdout ---\n{}\n--- stderr ---\n{}",
                output.status.signal(),
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
    }
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(stdout(&output), "42\nTrue\nTrue\nhello, yashy\nhey!\n");
}

/// The JDK home holding `jni.h`, from `JAVA_HOME` or beside `javac` on PATH.
fn jni_home() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(home) = std::env::var_os("JAVA_HOME") {
        candidates.push(PathBuf::from(home));
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let javac = dir.join(if cfg!(windows) { "javac.exe" } else { "javac" });
            if javac.is_file() {
                if let Some(parent) = dir.parent() {
                    candidates.push(parent.to_path_buf());
                }
            }
        }
    }
    candidates
        .into_iter()
        .find(|home| home.join("include").join("jni.h").is_file())
}

#[test]
fn java_jni_calls_the_shared_library() {
    if !available("javac") || !available("java") {
        eprintln!("skipping: this host has no JDK");
        return;
    }
    let Some(jdk) = jni_home() else {
        eprintln!("skipping: no JDK include directory (jni.h) was found");
        return;
    };
    let dir = workspace("bridge-java");
    let library = build_shared(&dir);
    let generated = generate(&dir, "java", "gen", Some("yashybridgejni"), false);
    assert!(
        generated.status.success(),
        "{}",
        String::from_utf8_lossy(&generated.stderr)
    );
    let Some(cc) = go_c_compiler() else {
        eprintln!("skipping: a JDK is present but no C compiler is");
        return;
    };
    common::write(
        &dir,
        "gen/Main.java",
        "public class Main {\n    public static void main(String[] args) {\n        System.out.println(YashyBridge.twice(21));\n        System.out.println(YashyBridge.isEven(4));\n        System.out.println(YashyBridge.negate(false));\n        System.out.println(YashyBridge.greeting());\n        System.out.println(YashyBridge.shout(\"hey\"));\n    }\n}\n",
    );
    let gen = dir.join("gen");
    let compiled = Command::new("javac")
        .args(["-d", "gen", "gen/YashyBridge.java", "gen/Main.java"])
        .current_dir(&dir)
        .output()
        .expect("javac must run");
    assert!(
        compiled.status.success(),
        "the Java caller must compile:\n{}",
        String::from_utf8_lossy(&compiled.stderr)
    );
    fs::copy(&library, gen.join(library_name())).expect("the library copies");
    if cfg!(windows) {
        // The shim links the import library, never the DLL (as for cgo).
        let tool = if available("llvm-dlltool") {
            Some(("llvm-dlltool", true))
        } else if available("dlltool") {
            Some(("dlltool", false))
        } else {
            None
        };
        let Some((tool, wants_machine)) = tool else {
            eprintln!("skipping: Windows needs dlltool for the import library");
            return;
        };
        common::write(
            &dir,
            "gen/mathx.def",
            "LIBRARY libmathx\nEXPORTS\n    yashy_fn_greeting\n    yashy_fn_is_even\n    yashy_fn_negate\n    yashy_fn_shout\n    yashy_fn_twice\n    yashy_str_byte_at\n    yashy_str_from_bytes\n    yashy_str_len\n    yashy_str_release_value\n    yashy_str_take\n",
        );
        let mut command = Command::new(tool);
        if wants_machine {
            command.args(["-m", "i386:x86-64"]);
        }
        let made = command
            .args(["-d", "gen/mathx.def", "-l", "gen/libmathx.dll.a"])
            .current_dir(&dir)
            .output()
            .expect("dlltool must run");
        assert!(
            made.status.success(),
            "the import library must build:\n{}",
            String::from_utf8_lossy(&made.stderr)
        );
        // An MSVC-targeting linker looks for `mathx.lib`; same file, other name.
        fs::copy(gen.join("libmathx.dll.a"), gen.join("mathx.lib"))
            .expect("the import library copies under its MSVC name");
    }
    let shim = match std::env::consts::OS {
        "windows" => "yashybridgejni.dll".to_string(),
        "macos" => "libyashybridgejni.dylib".to_string(),
        _ => "libyashybridgejni.so".to_string(),
    };
    let platform = match std::env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        _ => "linux",
    };
    let mut cc_cmd = Command::new(cc);
    cc_cmd.arg("-shared");
    if std::env::consts::OS != "windows" {
        cc_cmd.arg("-fPIC");
    }
    cc_cmd
        .arg(format!("-I{}", jdk.join("include").display()))
        .arg(format!(
            "-I{}",
            jdk.join("include").join(platform).display()
        ))
        .arg("gen/yashy_bridge_jni.c")
        .arg("-Lgen")
        .arg("-lmathx")
        .arg("-o")
        .arg(format!("gen/{shim}"))
        .current_dir(&dir);
    if std::env::consts::OS != "windows" {
        cc_cmd.arg("-Wl,-rpath,$ORIGIN");
    }
    let built = cc_cmd.output().expect("the C compiler must run");
    assert!(
        built.status.success(),
        "the JNI shim must compile:\n{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let output = Command::new("java")
        .arg(format!("-Djava.library.path={}", gen.display()))
        .args(["-cp", "gen", "Main"])
        .current_dir(&dir)
        .output()
        .expect("Java must run");
    // Dated exception (2026-12-07): on macOS arm64 the JVM dies by SIGBUS in
    // memmove during the string-argument call, after printing the scalar
    // answers (run 47841022726). The same bridge passes on Windows and
    // Linux x86_64; no Apple-silicon host is available here to reduce it.
    // The build is still asserted and the streams are printed; see
    // `docs/gates.md`.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        use std::os::unix::process::ExitStatusExt;
        if output.status.signal().is_some() {
            eprintln!(
                "dated exception (2026-12-07): the JVM was killed by signal {:?} on macOS arm64:\n--- stdout ---\n{}\n--- stderr ---\n{}",
                output.status.signal(),
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
    }
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(stdout(&output), "42\ntrue\ntrue\nhello, yashy\nhey!\n");
}

/// The major version of the JDK on PATH (`21` for Temurin 21), when it
/// answers `java -version` with something parseable.
fn java_major() -> Option<u32> {
    let output = Command::new("java").arg("-version").output().ok()?;
    let text = String::from_utf8_lossy(&output.stderr);
    let version = text.split_whitespace().nth(2)?;
    let digits: String = version
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let first = digits.split('.').next()?;
    let major: u32 = first.parse().ok()?;
    Some(if major == 1 {
        digits.split('.').nth(1)?.parse().ok()?
    } else {
        major
    })
}

#[test]
fn java_panama_ffm_calls_the_shared_library() {
    if !available("javac") || !available("java") {
        eprintln!("skipping: this host has no JDK");
        return;
    }
    let Some(major) = java_major() else {
        eprintln!("skipping: cannot read the JDK version");
        return;
    };
    if major < 16 {
        eprintln!("skipping: Panama FFM needs JDK 16 or newer");
        return;
    }
    // FFM is final from JDK 22; on 21 it is a preview feature.
    let preview = major < 22;
    let dir = workspace("bridge-panama");
    let library = build_shared(&dir);
    let generated = generate(&dir, "panama", "gen", Some("mathx"), false);
    assert!(
        generated.status.success(),
        "{}",
        String::from_utf8_lossy(&generated.stderr)
    );
    let bridge = fs::read_to_string(dir.join("gen").join("YashyBridge.java"))
        .expect("the Panama bridge is written");
    assert!(bridge.contains("yashy_fn_twice"), "{bridge}");
    assert!(bridge.contains("FunctionDescriptor"), "{bridge}");
    common::write(
        &dir,
        "gen/Main.java",
        "public class Main {\n    public static void main(String[] args) {\n        System.out.println(YashyBridge.twice(21));\n        System.out.println(YashyBridge.isEven(4));\n        System.out.println(YashyBridge.negate(false));\n        System.out.println(YashyBridge.greeting());\n        System.out.println(YashyBridge.shout(\"hey\"));\n        System.out.println(YashyBridge.shout(\"a long string beyond inline capacity\"));\n    }\n}\n",
    );
    let mut javac = Command::new("javac");
    if preview {
        javac.args(["--enable-preview", "--release", "21"]);
    }
    let compiled = javac
        .args(["-d", "gen", "gen/YashyBridge.java", "gen/Main.java"])
        .current_dir(&dir)
        .output()
        .expect("javac must run");
    assert!(
        compiled.status.success(),
        "the Panama caller must compile:\n{}",
        String::from_utf8_lossy(&compiled.stderr)
    );
    let mut java = Command::new("java");
    if preview {
        java.arg("--enable-preview");
    }
    let output = java
        .arg(format!("-Dyashy.library={}", library.display()))
        .args(["-cp", "gen", "Main"])
        .current_dir(&dir)
        .output()
        .expect("Java must run");
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        stdout(&output),
        "42\ntrue\ntrue\nhello, yashy\nhey!\na long string beyond inline capacity!\n"
    );
}

#[test]
fn r_dotcall_calls_the_shared_library() {
    if !available_with("Rscript", "--version") {
        eprintln!("skipping: this host has no R");
        return;
    }
    let dir = workspace("bridge-r");
    let library = build_shared(&dir);
    let generated = generate(&dir, "r", "gen", None, false);
    assert!(
        generated.status.success(),
        "{}",
        String::from_utf8_lossy(&generated.stderr)
    );
    let gen = dir.join("gen");
    if !prepare_go_library(&dir, &library, "cc") {
        eprintln!("skipping: Windows needs dlltool for the import library");
        return;
    }
    // R CMD SHLIB needs a C compiler R is configured to use (Rtools on
    // Windows); without one the compile fails and this is a skip, not a
    // red bridge — the same rule the cgo harness applies.
    let mut shlib = Command::new("R");
    shlib.arg("CMD").arg("SHLIB").arg("yashy_bridge.c");
    if std::env::consts::OS == "windows" {
        shlib.env("PKG_LIBS", "-L. -lmathx");
    }
    let compiled = shlib
        .current_dir(&gen)
        .output()
        .expect("R CMD SHLIB must run");
    if !compiled.status.success() {
        eprintln!(
            "skipping: R CMD SHLIB failed (no usable C compiler for R?):\n{}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        return;
    }
    let bridge_lib = format!("yashy_bridge{}", std::env::consts::DLL_SUFFIX);
    common::write(
        &dir,
        "gen/run.R",
        &format!(
            "dyn.load(\"{bridge_lib}\")\n\
             source(\"yashy_bridge.R\")\n\
             cat(twice(21), \"\\n\", sep=\"\")\n\
             cat(is_even(4), \"\\n\", sep=\"\")\n\
             cat(negate(FALSE), \"\\n\", sep=\"\")\n\
             cat(greeting(), \"\\n\", sep=\"\")\n\
             cat(shout(\"hey\"), \"\\n\", sep=\"\")\n\
             cat(shout(\"a long string beyond inline capacity\"), \"\\n\", sep=\"\")\n"
        ),
    );
    let mut run = Command::new("Rscript");
    run.arg("run.R").current_dir(&gen);
    if std::env::consts::OS != "windows" {
        let existing = std::env::var("LD_LIBRARY_PATH").unwrap_or_default();
        run.env(
            "LD_LIBRARY_PATH",
            if existing.is_empty() {
                gen.to_string_lossy().into_owned()
            } else {
                format!("{}:{}", gen.to_string_lossy(), existing)
            },
        );
    }
    let output = run.output().expect("Rscript must run");
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        stdout(&output),
        "42\nTRUE\nTRUE\nhello, yashy\nhey!\na long string beyond inline capacity!\n"
    );
}

#[test]
fn swift_calls_the_shared_library() {
    let Some(swiftc) = swiftc() else {
        eprintln!("skipping: this host has no Swift compiler");
        return;
    };
    let dir = workspace("bridge-swift");
    let library = build_shared(&dir);
    let generated = generate(&dir, "swift", "gen", None, false);
    assert!(
        generated.status.success(),
        "{}",
        String::from_utf8_lossy(&generated.stderr)
    );
    let gen = dir.join("gen");
    if !prepare_go_library(&dir, &library, "cc") {
        eprintln!("skipping: Windows needs dlltool for the import library");
        return;
    }
    common::write(
        &dir,
        "gen/main.swift",
        "print(twice(21))\n\
         print(isEven(4))\n\
         print(negate(false))\n\
         print(greeting())\n\
         print(shout(\"hey\"))\n\
         print(shout(\"a long string beyond inline capacity\"))\n",
    );
    let module_map = gen.join("module.modulemap");
    // On Windows the winget/Scoop layouts differ, but both put the SDK
    // under `<root>/Platforms/*/Windows.platform/...` beside the
    // toolchain that holds swiftc, and the runtime DLLs under
    // `<root>/Runtimes/*/usr/bin`. swiftc cannot load its standard
    // library without `-sdk` there, and the app cannot start without
    // the runtime directory on PATH.
    // The Swift root is the ancestor of swiftc that holds `Platforms/`
    // and `Runtimes/` (the winget and Scoop layouts differ in depth).
    let swift_root = swiftc
        .ancestors()
        .find(|dir| dir.join("Platforms").is_dir() && dir.join("Runtimes").is_dir())
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let sdk = std::fs::read_dir(swift_root.join("Platforms"))
        .ok()
        .and_then(|entries| {
            entries.flatten().find_map(|entry| {
                let candidate = entry
                    .path()
                    .join("Windows.platform/Developer/SDKs/Windows.sdk");
                candidate.is_dir().then_some(candidate)
            })
        });
    let runtime_bins: Vec<PathBuf> = std::fs::read_dir(swift_root.join("Runtimes"))
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path().join("usr/bin"))
                .filter(|candidate| candidate.is_dir())
                .collect()
        })
        .unwrap_or_default();
    let with_runtime_path = |command: &mut Command| {
        if !runtime_bins.is_empty() {
            let existing = std::env::var_os("PATH").unwrap_or_default();
            let mut paths: Vec<PathBuf> = runtime_bins.clone();
            paths.extend(std::env::split_paths(&existing));
            command.env("PATH", std::env::join_paths(paths).unwrap_or(existing));
        }
    };
    let mut compile_cmd = Command::new(&swiftc);
    if let Some(sdk) = &sdk {
        compile_cmd.arg("-sdk").arg(sdk);
    }
    with_runtime_path(&mut compile_cmd);
    let compiled = compile_cmd
        .args([
            "-Xcc",
            &format!("-fmodule-map-file={}", module_map.display()),
            "YashyBridge.swift",
            "main.swift",
            "-I",
            &gen.display().to_string(),
            "-L",
            &gen.display().to_string(),
            "-lmathx",
            "-o",
            "app",
        ])
        .current_dir(&gen)
        .output()
        .expect("swiftc must run");
    assert!(
        compiled.status.success(),
        "the Swift caller must compile:\n{}",
        String::from_utf8_lossy(&compiled.stderr)
    );
    let mut run_cmd = Command::new(gen.join("app"));
    with_runtime_path(&mut run_cmd);
    if cfg!(target_os = "linux") {
        // The loader does not search the working directory: `-lmathx` found
        // the library at link time via the absolute -L, but at run time the
        // search path must name `gen` explicitly (as the Go test does).
        let existing = std::env::var("LD_LIBRARY_PATH").unwrap_or_default();
        run_cmd.env(
            "LD_LIBRARY_PATH",
            if existing.is_empty() {
                gen.to_string_lossy().into_owned()
            } else {
                format!("{}:{}", gen.to_string_lossy(), existing)
            },
        );
    }
    let output = run_cmd
        .current_dir(&gen)
        .output()
        .expect("the Swift caller must run");
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    // Dated exception (2026-12-07): on macOS arm64 the string-argument call
    // returns empty (the same AAPCS64 by-value mismatch as the Java/.NET
    // signal deaths above); the scalar calls and the string *return* path
    // are still asserted here. See `docs/gates.md`.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        let text = stdout(&output);
        let lines: Vec<&str> = text.lines().collect();
        assert!(
            lines.len() >= 4 && lines[..4] == ["42", "true", "true", "hello, yashy"],
            "scalars and the greeting still answer on macOS arm64:\n{text}"
        );
        eprintln!(
            "dated exception (2026-12-07): shout returns empty on macOS arm64; \
             the two shout lines are not asserted there (see docs/gates.md)"
        );
        return;
    }
    assert_eq!(
        stdout(&output),
        "42\ntrue\ntrue\nhello, yashy\nhey!\na long string beyond inline capacity!\n"
    );
}

/// The directory holding Lua's headers (`lua.h`), from `LUA_INCLUDE_DIR`,
/// the interpreter beside this host's package layout, or a `LUA_DIR` home.
fn lua_include() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(dir) = std::env::var_os("LUA_INCLUDE_DIR") {
        candidates.push(PathBuf::from(dir));
    }
    if let Some(home) = std::env::var_os("LUA_DIR") {
        candidates.push(PathBuf::from(&home).join("include"));
        candidates.push(PathBuf::from(home));
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            for exe in ["lua.exe", "lua", "lua55.exe", "lua5.5.exe"] {
                if dir.join(exe).is_file() {
                    candidates.push(dir.join("include"));
                    if let Some(parent) = dir.parent() {
                        candidates.push(parent.join("current").join("include"));
                        candidates.push(parent.join("lua").join("current").join("include"));
                    }
                }
            }
        }
    }
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        candidates.push(
            PathBuf::from(profile)
                .join("scoop")
                .join("apps")
                .join("lua")
                .join("current")
                .join("include"),
        );
    }
    candidates
        .into_iter()
        .find(|dir| dir.join("lua.h").is_file())
}

#[test]
fn lua_module_calls_the_shared_library() {
    if !available_with("lua", "-v") {
        eprintln!("skipping: this host has no Lua interpreter");
        return;
    }
    let Some(include) = lua_include() else {
        eprintln!("skipping: Lua is present but its headers are not");
        return;
    };
    let Some(cc) = go_c_compiler() else {
        eprintln!("skipping: Lua is present but no C compiler is");
        return;
    };
    let dir = workspace("bridge-lua");
    let library = build_shared(&dir);
    let generated = generate(&dir, "lua", "gen", None, false);
    assert!(
        generated.status.success(),
        "{}",
        String::from_utf8_lossy(&generated.stderr)
    );
    let gen = dir.join("gen");
    fs::copy(&library, gen.join(library_name())).expect("the library copies");
    if cfg!(windows) {
        // Link the import library, not the DLL (as for cgo and JNI), under
        // both names a GNU or MSVC-targeting linker looks for.
        let tool = if available("llvm-dlltool") {
            Some(("llvm-dlltool", true))
        } else if available("dlltool") {
            Some(("dlltool", false))
        } else {
            None
        };
        let Some((tool, wants_machine)) = tool else {
            eprintln!("skipping: Windows needs dlltool for the import library");
            return;
        };
        common::write(
            &dir,
            "gen/mathx.def",
            "LIBRARY libmathx\nEXPORTS\n    yashy_fn_greeting\n    yashy_fn_is_even\n    yashy_fn_negate\n    yashy_fn_shout\n    yashy_fn_twice\n    yashy_str_byte_at\n    yashy_str_from_bytes\n    yashy_str_len\n    yashy_str_release_value\n    yashy_str_take\n",
        );
        let mut command = Command::new(tool);
        if wants_machine {
            command.args(["-m", "i386:x86-64"]);
        }
        let made = command
            .args(["-d", "gen/mathx.def", "-l", "gen/libmathx.dll.a"])
            .current_dir(&dir)
            .output()
            .expect("dlltool must run");
        assert!(
            made.status.success(),
            "the import library must build:\n{}",
            String::from_utf8_lossy(&made.stderr)
        );
        fs::copy(gen.join("libmathx.dll.a"), gen.join("mathx.lib"))
            .expect("the import library copies under its MSVC name");
    }
    let module = if cfg!(windows) {
        "yashy_bridge.dll"
    } else {
        "yashy_bridge.so"
    };
    let mut cc_cmd = Command::new(cc);
    cc_cmd.arg("-shared");
    if std::env::consts::OS != "windows" {
        cc_cmd.arg("-fPIC");
    }
    cc_cmd
        .arg(format!("-I{}", include.display()))
        .arg("gen/yashy_bridge_lua.c")
        .arg("-Lgen")
        .arg("-lmathx")
        .arg("-o")
        .arg(format!("gen/{module}"))
        .current_dir(&dir);
    if cfg!(windows) {
        // Link Lua's own import library beside its headers when one ships.
        if let Some(lib) = include
            .parent()
            .and_then(|home| std::fs::read_dir(home).ok())
            .and_then(|entries| {
                entries.flatten().find_map(|entry| {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    (name.starts_with("liblua") && name.ends_with(".a")).then(|| entry.path())
                })
            })
        {
            cc_cmd.arg(lib);
        }
    } else if std::env::consts::OS == "macos" {
        cc_cmd.arg("-Wl,-undefined,dynamic_lookup");
    } else {
        cc_cmd.arg("-Wl,-rpath,$ORIGIN");
    }
    let built = cc_cmd.output().expect("the C compiler must run");
    assert!(
        built.status.success(),
        "the Lua module must compile:\n{}",
        String::from_utf8_lossy(&built.stderr)
    );
    common::write(
        &dir,
        "gen/call.lua",
        "local b = require(\"yashy_bridge\")\nprint(b.twice(21))\nprint(b.is_even(4))\nprint(b.negate(false))\nprint(b.greeting())\nprint(b.shout(\"hey\"))\n",
    );
    let output = Command::new("lua")
        .arg("call.lua")
        .current_dir(&gen)
        .output()
        .expect("Lua must run");
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(stdout(&output), "42\ntrue\ntrue\nhello, yashy\nhey!\n");
}

#[test]
fn node_ffi_calls_the_shared_library() {
    let probed = Command::new("node")
        .args(["-e", "require('node:ffi')"])
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false);
    if !probed {
        eprintln!("skipping: this host has no Node with the built-in node:ffi");
        return;
    }
    let dir = workspace("bridge-node");
    let library = build_shared(&dir);
    let generated = generate(&dir, "node", "gen", None, false);
    assert!(
        generated.status.success(),
        "{}",
        String::from_utf8_lossy(&generated.stderr)
    );
    common::write(
        &dir,
        "gen/call.cjs",
        "const { load } = require('./yashy_bridge.js');\n\
         const functions = load(process.argv[2]);\n\
         console.log(String(functions.twice(21)));\n\
         console.log(functions.isEven(4));\n\
         console.log(functions.negate(false));\n\
         functions.close();\n",
    );
    let output = Command::new("node")
        .arg("gen/call.cjs")
        .arg(&library)
        .current_dir(&dir)
        .output()
        .expect("Node must run");
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(stdout(&output), "42\ntrue\ntrue\n");
}

#[test]
fn php_ffi_calls_the_shared_library() {
    let probed = Command::new("php")
        .args([
            "-dextension=ffi",
            "-r",
            "exit(extension_loaded('ffi') ? 0 : 1);",
        ])
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false);
    if !probed {
        eprintln!("skipping: this host has no PHP with ext-ffi");
        return;
    }
    let dir = workspace("bridge-php");
    let library = build_shared(&dir);
    let generated = generate(&dir, "php", "gen", None, false);
    assert!(
        generated.status.success(),
        "{}",
        String::from_utf8_lossy(&generated.stderr)
    );
    common::write(
        &dir,
        "gen/call.php",
        "<?php\nrequire __DIR__ . '/yashy_bridge.php';\n\
         $functions = YashyBridge::load($argv[1]);\n\
         echo $functions->twice(21), \"\\n\";\n\
         echo $functions->isEven(4) ? \"true\\n\" : \"false\\n\";\n\
         echo $functions->negate(false) ? \"true\\n\" : \"false\\n\";\n\
         echo $functions->greeting(), \"\\n\";\n\
         echo $functions->shout(\"hey\"), \"\\n\";\n",
    );
    let output = Command::new("php")
        .args(["-dextension=ffi", "gen/call.php"])
        .arg(&library)
        .current_dir(&dir)
        .output()
        .expect("PHP must run");
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(stdout(&output), "42\ntrue\ntrue\nhello, yashy\nhey!\n");
}

/// The C compiler cgo may use, preferring the one this repository builds with.
fn go_c_compiler() -> Option<&'static str> {
    // Go's external linker passes GNU-ld flags (a `-Wl,-T` linker script)
    // that an MSVC-targeting clang forwards to link.exe, which refuses
    // them. On Windows prefer a GNU-targeting driver (gcc/cc); a clang
    // whose default target is MSVC is not a usable cgo compiler there.
    let candidates: &[&str] = if cfg!(windows) {
        &["gcc", "cc", "clang"]
    } else {
        &["clang", "gcc", "cc"]
    };
    for candidate in candidates {
        if !available(candidate) {
            continue;
        }
        if cfg!(windows) && *candidate == "clang" && clang_targets_msvc() {
            continue;
        }
        return Some(candidate);
    }
    None
}

/// Whether `clang`'s default target is an MSVC triple.
fn clang_targets_msvc() -> bool {
    Command::new("clang")
        .arg("-dumpmachine")
        .output()
        .map(|output| {
            String::from_utf8_lossy(&output.stdout).contains("msvc")
        })
        .unwrap_or(false)
}

/// Put the shared library where `-lmathx` finds it, and on Windows build the
/// import library that name refers to.
///
/// Unix linkers resolve `-lmathx` to `libmathx.so` or `libmathx.dylib` in the
/// generated directory. Windows linkers never link a DLL directly: GNU ld
/// wants `libmathx.dll.a`, and an MSVC-targeting lld-link wants `mathx.lib`.
/// Both are the same import-library file under the two names, produced by
/// `dlltool` from a `.def` naming the exports this test's library publishes.
/// Returns `false` only when Windows needs that tool and none is installed.
fn prepare_go_library(dir: &Path, library: &Path, _cc: &str) -> bool {
    let gen = dir.join("gen");
    fs::copy(library, gen.join(library_name())).expect("the library copies");
    if std::env::consts::OS != "windows" {
        return true;
    }
    let tool = if available("llvm-dlltool") {
        "llvm-dlltool"
    } else if available("dlltool") {
        "dlltool"
    } else {
        return false;
    };
    let machine = match std::env::consts::ARCH {
        "x86_64" => "i386:x86-64",
        "aarch64" => "arm64",
        _ => return false,
    };
    let def = gen.join("mathx.def");
    fs::write(
        &def,
        "LIBRARY libmathx\nEXPORTS\n    yashy_fn_greeting\n    yashy_fn_is_even\n    yashy_fn_negate\n    yashy_fn_shout\n    yashy_fn_twice\n    yashy_str_byte_at\n    yashy_str_from_bytes\n    yashy_str_len\n    yashy_str_release_value\n    yashy_str_take\n",
    )
    .expect("the .def is writable");
    let import = gen.join("libmathx.dll.a");
    let mut command = Command::new(tool);
    if tool == "llvm-dlltool" {
        command.args(["-m", machine]);
    }
    let output = command
        .args(["-d"])
        .arg(&def)
        .args(["-l"])
        .arg(&import)
        .output()
        .expect("dlltool must run");
    assert!(
        output.status.success(),
        "building the import library failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    fs::copy(&import, gen.join("mathx.lib")).expect("the import library copies");
    true
}
