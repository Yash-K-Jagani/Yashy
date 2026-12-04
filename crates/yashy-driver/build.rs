//! Embeds the runtime archive for the compiler's own target.
//!
//! `yashy-runtime` compiles the eight C sources once and publishes the archive
//! through its `links` metadata. This script copies that path into the driver's
//! compile environment so `pipeline.rs` can `include_bytes!` the archive: a
//! user build then links a file the compiler already carries instead of
//! compiling C per program. A cross target has a different archive and falls
//! back to the sources (the toolchain package in Phase 11C supplies the rest).

fn main() {
    let archive = std::env::var("DEP_YASHY_RUNTIME_ARCHIVE").expect(
        "yashy-runtime must publish its archive; check the `links` key and its build script",
    );
    let target = std::env::var("DEP_YASHY_RUNTIME_ARCHIVE_TARGET").unwrap_or_default();
    println!("cargo:rustc-env=YASHY_RUNTIME_ARCHIVE={archive}");
    println!("cargo:rustc-env=YASHY_RUNTIME_ARCHIVE_TARGET={target}");
    println!("cargo:rerun-if-changed={archive}");
}
