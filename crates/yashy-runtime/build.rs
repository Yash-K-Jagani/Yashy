//! Compiles `runtime.c` on demand and links it into every dependent crate, so
//! generated IR can call `yashy_print_str` / `yashy_print_i64` /
//! `yashy_print_f64` without a separate library on the link line.

fn main() {
    println!("cargo:rerun-if-changed=runtime.c");
    println!("cargo:rerun-if-changed=hashmap.c");
    println!("cargo:rerun-if-changed=src/executor.c");
    println!("cargo:rerun-if-changed=src/net.c");
    println!("cargo:rerun-if-changed=src/platform.c");
    println!("cargo:rerun-if-changed=src/sched.c");
    println!("cargo:rerun-if-changed=src/startup.c");
    println!("cargo:rerun-if-changed=include/yashy_runtime.h");
    println!("cargo:rerun-if-changed=src/alloc_interface.c");
    println!("cargo:rerun-if-changed=src/grapheme_data.h");
    println!("cargo:rerun-if-changed=src/unicode_data.h");
    println!("cargo:rerun-if-changed=src/zone_data.h");

    // `tests/threads.rs` compiles `tests/threads.c` at test time with `cc`,
    // which expects the environment a build script gets. Cargo sets `TARGET`
    // and `HOST` for this script but not for the test binary, and the triple is
    // the one piece a `cfg!` cannot reconstruct, so pass it through.
    println!(
        "cargo:rustc-env=YASHY_TARGET={}",
        std::env::var("TARGET").expect("Cargo sets TARGET for build scripts")
    );
    println!(
        "cargo:rustc-env=YASHY_HOST={}",
        std::env::var("HOST").expect("Cargo sets HOST for build scripts")
    );

    // The Windows libraries the runtime's platform layer needs: `bcrypt` for
    // `BCryptGenRandom`, which is where the entropy comes from, and `ws2_32`
    // for the socket layer. The check is on the *target*, not on the host, so a
    // cross build links the libraries of the system it targets.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rustc-link-lib=dylib=ws2_32");
        println!("cargo:rustc-link-lib=dylib=bcrypt");
    }

    let mut build = cc::Build::new();
    build
        .file("runtime.c")
        .file("src/alloc_interface.c")
        .file("hashmap.c")
        .file("src/executor.c")
        .file("src/net.c")
        .file("src/platform.c")
        .file("src/sched.c")
        .file("src/startup.c")
        .include("include")
        // The archive is linked into both executables and the shared libraries
        // `yashyc build --shared` produces. A thread-local with the default
        // initial-exec model cannot be linked into a shared object, so the
        // runtime's thread-locals use the dynamic model; the loader resolves it
        // in an executable too. MSVC has no such flag and ignores it.
        .flag_if_supported("-ftls-model=global-dynamic")
        // The archive is compiled once and embedded; a debug build of the
        // compiler must not hand every program a `-O0` runtime. Feature rows
        // measure the runtime's loops, and CI builds the compiler in debug.
        .opt_level(2)
        // The archive is embedded in the compiler and linked into every program
        // it builds, so its size is every user program's size. Runtime C debug
        // info is never read: a Yashy program's `!dbg` comes from its own IR,
        // and the coverage verb compiles the sources it maps itself. A debug
        // compiler would otherwise carry a multi-megabyte archive into every
        // `yashyc build` output.
        .debug(false)
        .warnings(true)
        .compile("yashy_runtime");

    // The archive `cc` just wrote is the one this crate's own link line names.
    // The compiler also embeds a copy to give user builds without compiling C;
    // it must be a file the compiler already carries.
    let out = std::path::PathBuf::from(
        std::env::var("OUT_DIR").expect("Cargo sets OUT_DIR for build scripts"),
    );
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let archive = if msvc {
        // The compiler embeds a second copy built against the static CRT. An
        // `/MD` object imports `__imp_strtod` and `__imp_getenv`, which only
        // resolve when the linking driver names `ucrt.lib` -- GitHub's clang 20
        // picks the static CRT and names nothing, leaving both unresolved.
        // Naming `ucrt` instead breaks the link where the static CRT is already
        // present (`LNK1169`, duplicate `_invalid_parameter_noinfo`). An `/MT`
        // object references the plain `strtod` and `getenv`, which resolve
        // against whichever CRT the driver does link. This crate's own link
        // line keeps the `/MD` archive above because Rust links the dynamic
        // CRT.
        let bundled = out.join("bundled");
        build
            .static_crt(true)
            .cargo_metadata(false)
            .out_dir(&bundled)
            .compile("yashy_runtime_bundled");
        bundled.join("yashy_runtime_bundled.lib")
    } else {
        // A GNU or Apple archive has no import-library split: its objects name
        // `strtod` and `getenv` no matter which CRT the driver selects, so the
        // archive this crate already links is the one to embed.
        let names = ["libyashy_runtime.a", "yashy_runtime.lib"];
        names
            .iter()
            .map(|name| out.join(name))
            .find(|path| path.is_file())
            .expect("cc writes the runtime archive into OUT_DIR")
    };
    println!("cargo:archive={}", archive.display());
    println!(
        "cargo:archive_target={}",
        std::env::var("TARGET").expect("Cargo sets TARGET for build scripts")
    );
}
