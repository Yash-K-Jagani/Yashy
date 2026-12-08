//! The compilation pipeline: Yashy source in, native executable out.
//!
//! The stages run in one order and stop at the first failure:
//!
//! ```text
//! lex -> parse -> check -> emit IR -> clang (compile + link)
//! ```
//!
//! Nothing downstream of a failing stage runs, so a program with a syntax
//! error never reaches codegen and a program with a type error is never handed
//! to `clang`. This is what keeps a confusing linker message from ever being
//! the user's first feedback about a typo.
//!
//! # Where the runtime comes from
//!
//! The runtime is the *runtime C sources*, [`RUNTIME_C_SOURCE`] and
//! [`HASHMAP_C_SOURCE`], embedded in the compiler binary: there is no library
//! search path to configure and the runtime is always the one this compiler was
//! built and tested with.
//!
//! At link time the driver needs those sources as object files. Compiling them
//! costs a fraction of a build and their bytes never change between builds, so
//! each object is cached — see `cached_runtime_object`. The cache is keyed on
//! the exact bytes both were built from, so it cannot go stale: a changed
//! runtime is a different key and a different object. When the cache cannot be
//! used for any reason, the driver falls back to compiling the sources as part
//! of the link, which is what it did before there was a cache.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::toolchain::Linker;
use std::process::Command;
use std::time::Instant;

use yashy_codegen::{
    check_main_exists, emit_program, emit_program_with_debug, host_target_triple, promotion_counts,
    CodegenOptions,
};
use yashy_common::{Diagnostic, FileId, Severity, SourceMap, Span};
use yashy_expand::expand_tokens;
use yashy_lexer::Lexer;
use yashy_parser::Parser;
use yashy_runtime::{
    ALLOC_INTERFACE_C_SOURCE, ALLOC_INTERFACE_SOURCE_NAME, EXECUTOR_C_SOURCE, EXECUTOR_SOURCE_NAME,
    GRAPHEME_DATA_HEADER, GRAPHEME_DATA_HEADER_PATH, HASHMAP_C_SOURCE, HASHMAP_SOURCE_NAME,
    NET_C_SOURCE, NET_SOURCE_NAME, PLATFORM_C_SOURCE, PLATFORM_SOURCE_NAME, RUNTIME_C_SOURCE,
    RUNTIME_HEADER, RUNTIME_HEADER_NAME, RUNTIME_SOURCE_NAME, SCHED_C_SOURCE, SCHED_HEADER,
    SCHED_HEADER_NAME, SCHED_SOURCE_NAME, STARTUP_C_SOURCE, STARTUP_SOURCE_NAME,
    UNICODE_DATA_HEADER, UNICODE_DATA_HEADER_PATH, ZONE_DATA_HEADER, ZONE_DATA_HEADER_PATH,
};
use yashy_sema::{check_program_with, CheckOptions, HirItem, HirProgram};
use yashy_verify::{verify, VerifyOptions, VerifyReport};

/// The runtime's translation units, in link order. The write-to-disk step, the
/// object cache and the fallback link line all read this one list, so a source
/// cannot be compiled on one path and forgotten on another.
const RUNTIME_SOURCE_NAMES: [&str; 8] = [
    RUNTIME_SOURCE_NAME,
    HASHMAP_SOURCE_NAME,
    ALLOC_INTERFACE_SOURCE_NAME,
    EXECUTOR_SOURCE_NAME,
    NET_SOURCE_NAME,
    PLATFORM_SOURCE_NAME,
    SCHED_SOURCE_NAME,
    STARTUP_SOURCE_NAME,
];

/// The runtime archive for the compiler's own target.
///
/// `yashy-runtime` compiles the C sources once, during the compiler's build,
/// and publishes the archive through its `links` metadata. Embedding the bytes
/// here is what lets a user build link a file that already exists instead of
/// compiling eight C sources. A cross target has a different archive; the
/// sources remain its fallback until Phase 11C's toolchain package supplies it.
const BUNDLED_RUNTIME: &[u8] = include_bytes!(env!("YASHY_RUNTIME_ARCHIVE"));

/// The triple [`BUNDLED_RUNTIME`] was compiled for.
const BUNDLED_RUNTIME_TARGET: &str = env!("YASHY_RUNTIME_ARCHIVE_TARGET");

use crate::modules;
use crate::toolchain::{find_archiver, Archiver, Toolchain};

/// One row of a `--timings` report.
///
/// A phase row answers "where did the wall time go"; a query row answers "did
/// the memo pay for itself". They are one enum rather than two vectors because
/// both are printed by the same report and a caller that prints one should not
/// have to remember to print the other.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TimingRow {
    /// A pipeline phase, timed in whole milliseconds.
    Phase {
        /// The phase's name, such as `load` or `link`.
        phase: &'static str,
        /// How long it took, rounded down to whole milliseconds.
        ms: u64,
    },
    /// The query database's counters after the front end ran.
    Query(yashy_query::QueryStats),
    /// How many front-end threads were used for parallel parsing.
    FrontendThreads {
        /// Number of threads used (1 when `--jobs 1`, `available_parallelism()`
        /// when `--jobs 0`).
        threads: usize,
    },
    /// Allocation sites escape analysis promoted out of the heap.
    Promotion {
        /// Sites that became an `alloca` in the function's entry block.
        stack: usize,
        /// Sites that became block-arena allocations.
        arena: usize,
    },
    /// The link strategy: `thin` for a ThinLTO release link, `off` otherwise.
    Lto {
        /// `thin` or `off`.
        mode: &'static str,
    },
    /// A profile-guided build stage: `instrumented`, `trained` or `applied`.
    ///
    /// A `--pgo` build prints all three; a build without it prints none.
    Pgo {
        /// Which stage just finished.
        stage: &'static str,
    },
    /// Whether the emitted IR came from the content-addressed cache.
    IrCache {
        /// True when the IR was read instead of emitted.
        hit: bool,
    },
    /// One object per source file: how many were rebuilt and how many reused.
    ///
    /// Printed only by a multi-module build that went through the per-file
    /// object path. `rebuilt + cached` is the number of units, so a one-function
    /// edit reads as `1 rebuilt, 9 cached` when the edit touched one module.
    ModuleObjects {
        /// Objects this build had to produce.
        rebuilt: usize,
        /// Objects it found in the cache and linked unchanged.
        cached: usize,
    },
    /// How many modules the build loaded from the standard library.
    ///
    /// Zero for a program that imports none: the stdlib is not ambient, so
    /// `hello` never pays for it.
    StdlibModules {
        /// Modules whose path is under the stdlib root.
        count: usize,
    },
    /// How many generic instantiations the program holds.
    Instantiations {
        /// Distinct generic substitutions plus monomorphised types.
        count: usize,
    },
    /// How many tasks the program can spawn: its `async fn`s plus its
    /// `spawn` sites.
    Tasks {
        /// The static task count of the program.
        count: usize,
    },
}

/// The number of tasks a program can spawn: its `async fn`s plus its
/// `spawn` sites, counted over the whole HIR.
fn task_count(hir: &HirProgram) -> usize {
    fn exprs(expr: &yashy_sema::HirExpr, count: &mut usize) {
        use yashy_sema::HirExpr;
        match expr {
            HirExpr::Spawn { .. } => *count += 1,
            _ => {}
        }
        match expr {
            HirExpr::Binary { lhs, rhs, .. } => {
                exprs(lhs, count);
                exprs(rhs, count);
            }
            HirExpr::Unary { operand, .. } => exprs(operand, count),
            HirExpr::Move(inner, ..) => exprs(inner, count),
            HirExpr::Call { args, .. } => {
                for arg in args {
                    exprs(arg, count);
                }
            }
            HirExpr::StructLit { fields, .. } => {
                for (_, field, _) in fields {
                    exprs(field, count);
                }
            }
            HirExpr::SliceLit { elements, .. } | HirExpr::FixedArrayLit { elements, .. } => {
                for element in elements {
                    exprs(element, count);
                }
            }
            HirExpr::FieldAccess { base, .. } => exprs(base, count),
            HirExpr::Index { base, index, .. } => {
                exprs(base, count);
                exprs(index, count);
            }
            HirExpr::TupleLit { elements, .. } => {
                for element in elements {
                    exprs(element, count);
                }
            }
            HirExpr::Cast { expr, .. }
            | HirExpr::Try { expr, .. }
            | HirExpr::Await { expr, .. } => {
                exprs(expr, count);
            }
            HirExpr::Spawn { callee, args, .. } => {
                exprs(callee, count);
                for arg in args {
                    exprs(arg, count);
                }
            }
            HirExpr::SwitchExpr { subject, arms, .. } => {
                exprs(subject, count);
                for arm in arms {
                    exprs(&arm.body, count);
                    if let Some(guard) = &arm.guard {
                        exprs(guard, count);
                    }
                }
            }
            HirExpr::View {
                base, start, end, ..
            } => {
                exprs(base, count);
                exprs(start, count);
                exprs(end, count);
            }
            HirExpr::CallCapture { args, .. } => {
                for arg in args {
                    exprs(arg, count);
                }
            }
            HirExpr::HigherOrder {
                receiver,
                func,
                init,
                ..
            } => {
                exprs(receiver, count);
                exprs(func, count);
                if let Some(init) = init {
                    exprs(init, count);
                }
            }
            HirExpr::Lambda { f, .. } => block(&f.body, count),
            HirExpr::UnsafeBlock { body, .. } => block(body, count),
            HirExpr::Literal(..)
            | HirExpr::Ident(..)
            | HirExpr::Capture { .. }
            | HirExpr::AddrOf { .. } => {}
        }
    }
    fn block(block: &yashy_sema::HirBlock, count: &mut usize) {
        for statement in &block.stmts {
            stmt_count(statement, count);
        }
    }
    fn stmt_count(statement: &yashy_sema::HirStmt, count: &mut usize) {
        use yashy_sema::HirStmt;
        match statement {
            HirStmt::Expr(expr, ..) => exprs(expr, count),
            HirStmt::Const { init, .. } | HirStmt::Var { init, .. } => exprs(init, count),
            HirStmt::Assign { value, .. } => exprs(value, count),
            HirStmt::IndexAssign {
                base, index, value, ..
            } => {
                exprs(base, count);
                exprs(index, count);
                exprs(value, count);
            }
            HirStmt::FieldAssign { value, .. } => exprs(value, count),
            HirStmt::FieldPtrAssign {
                pointer,
                index,
                value,
                ..
            } => {
                exprs(pointer, count);
                exprs(index, count);
                exprs(value, count);
            }
            HirStmt::Destructure { init, .. } | HirStmt::LetElse { init, .. } => exprs(init, count),
            HirStmt::Return(value, _) => {
                if let Some(value) = value {
                    exprs(value, count);
                }
            }
            HirStmt::If {
                init,
                cond,
                then_block,
                else_block,
                ..
            } => {
                if let Some(init) = init {
                    stmt_count(init, count);
                }
                exprs(cond, count);
                block(then_block, count);
                if let Some(else_block) = else_block {
                    block(else_block, count);
                }
            }
            HirStmt::IfLet {
                subject,
                then_block,
                else_block,
                ..
            } => {
                exprs(subject, count);
                block(then_block, count);
                if let Some(else_block) = else_block {
                    block(else_block, count);
                }
            }
            HirStmt::ForRange {
                start, end, body, ..
            } => {
                exprs(start, count);
                exprs(end, count);
                block(body, count);
            }
            HirStmt::ForIn { iterable, body, .. } => {
                exprs(iterable, count);
                block(body, count);
            }
            HirStmt::ForC {
                init,
                cond,
                update,
                body,
                ..
            } => {
                if let Some(init) = init {
                    stmt_count(init, count);
                }
                if let Some(cond) = cond {
                    exprs(cond, count);
                }
                if let Some(update) = update {
                    exprs(update, count);
                }
                block(body, count);
            }
            HirStmt::Switch { subject, arms, .. } => {
                exprs(subject, count);
                for arm in arms {
                    exprs(&arm.body, count);
                    if let Some(guard) = &arm.guard {
                        exprs(guard, count);
                    }
                }
            }
            HirStmt::Break(_) | HirStmt::Continue(_) | HirStmt::LoopInvariant(_) => {}
            HirStmt::Defer { body, .. } | HirStmt::Scope { body, .. } => block(body, count),
        }
    }
    let mut count = 0usize;
    for item in &hir.items {
        if let HirItem::Fn(f) = item {
            if f.is_async {
                count += 1;
            }
            block(&f.body, &mut count);
        }
    }
    count
}

/// Run `work`, record how long it took under `phase`, and return its result.
///
/// A failing phase still gets a row: the time a stage took is exactly what a
/// user is looking for when a build is slow *and* broken.
pub fn timed<T>(timings: &mut Vec<TimingRow>, phase: &'static str, work: impl FnOnce() -> T) -> T {
    let started = Instant::now();
    let value = work();
    timings.push(TimingRow::Phase {
        phase,
        ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    });
    value
}

/// The `clang` optimization level applied to the generated IR.
///
/// The compiler emits unoptimized IR on purpose: the textual IR is a debugging
/// aid and staying close to the source is what makes it readable. All the
/// optimizing happens in LLVM, so "how fast is a Yashy binary" is decided here
/// rather than in `yashy-codegen`. The default is therefore `-O2`; a build that
/// never passes a level hands `clang` `-O0`, which is roughly an order of
/// magnitude of runtime performance left on the table for no benefit.
///
/// A closed set rather than a `u8`, so an out-of-range level is unrepresentable
/// once the CLI has parsed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OptLevel {
    /// `-O0`. Fastest to compile; the level to use when reading the IR next to
    /// its machine code.
    None,
    /// `-O1`.
    Less,
    /// `-O2`. The default.
    #[default]
    Full,
    /// `-O3`.
    Aggressive,
}

impl OptLevel {
    /// The four levels `clang` accepts, `-O0` through `-O3`.
    pub const ALL: [OptLevel; 4] = [
        OptLevel::None,
        OptLevel::Less,
        OptLevel::Full,
        OptLevel::Aggressive,
    ];

    /// Parse a `-O<n>` argument. `None` for anything else, so the caller reports
    /// a usage error rather than guessing.
    pub fn parse(argument: &str) -> Option<Self> {
        match argument {
            "-O0" => Some(OptLevel::None),
            "-O1" => Some(OptLevel::Less),
            "-O2" => Some(OptLevel::Full),
            "-O3" => Some(OptLevel::Aggressive),
            _ => None,
        }
    }

    /// The spelling handed to `clang`.
    pub fn flag(self) -> &'static str {
        match self {
            OptLevel::None => "-O0",
            OptLevel::Less => "-O1",
            OptLevel::Full => "-O2",
            OptLevel::Aggressive => "-O3",
        }
    }
}

/// The optimization level a build should use.
///
/// Which command is invoking the build pipeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandKind {
    Build,
    Run,
    Test,
}

/// Resolve the optimization level.
pub fn resolve_opt(command: CommandKind, release: bool, explicit: Option<OptLevel>) -> OptLevel {
    if let Some(level) = explicit {
        return level;
    }
    if release {
        return OptLevel::Aggressive;
    }
    match command {
        CommandKind::Build => OptLevel::Full,
        CommandKind::Run | CommandKind::Test => OptLevel::None,
    }
}

/// Which instruction set the generated program may use.
///
/// The baseline of a `--target` triple is deliberately conservative: an
/// `x86_64` binary may only use what every x86-64 CPU has, so it runs anywhere.
/// That costs real performance — a loop the backend would otherwise vectorise
/// four integers at a time is held to two — but the alternative, emitting
/// instructions for the *build* machine, produces a binary that dies with an
/// illegal instruction on an older CPU.
///
/// There are two different ways to spend portability for speed here, and they
/// are not the same trade:
///
/// * a **feature level** (`x86-64-v2`, `v3`, `v4`) is a generation of the
///   architecture, defined by Intel and AMD and implemented by `clang`. A `v3`
///   binary needs an AVX2-era CPU — anything from 2013 on — but it is *the same
///   binary* on every such machine, so a build is reproducible and a `v3`
///   artifact can be shipped to someone else.
/// * [`CpuTarget::Native`] is this exact CPU. It is the fastest and the least
///   portable: the binary may name instructions no other machine has, and two
///   builds of one source can differ. It is for a program that will be built
///   and run on one machine.
///
/// Every one of them is opt-in. [`CpuTarget::Portable`] is the default because
/// the default has to run on a machine this compiler has never seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CpuTarget {
    /// The triple's baseline: any CPU of that architecture can run the result.
    #[default]
    Portable,
    /// `-march=x86-64-v2`: SSE4.2 and friends, roughly 2009-era CPUs.
    X86_64V2,
    /// `-march=x86-64-v3`: AVX2, roughly 2013-era CPUs and later.
    X86_64V3,
    /// `-march=x86-64-v4`: AVX-512.
    X86_64V4,
    /// `-march=native` (`-mcpu=native` on aarch64): the CPU this compiler is
    /// running on.
    Native,
}

impl CpuTarget {
    /// Every target, in the order a usage message should list them.
    pub const ALL: [CpuTarget; 5] = [
        CpuTarget::Portable,
        CpuTarget::X86_64V2,
        CpuTarget::X86_64V3,
        CpuTarget::X86_64V4,
        CpuTarget::Native,
    ];

    /// The extra `clang` arguments that select this target, for a build whose
    /// triple is `target`.
    ///
    /// Empty for the baseline, so a portable build passes nothing and behaves
    /// exactly as it did before this choice existed.
    ///
    /// The flag takes its spelling from the target architecture, not from the
    /// host: `-march=native` is x86-only in `clang`. On Apple silicon (and any
    /// other aarch64 target) the same request is `-mcpu=native`, and passing
    /// `-march=native` there is a hard error — `the clang compiler does not
    /// support '-march=native'` — not a fallback to the baseline.
    pub fn flags_for(self, target: &str) -> &'static [&'static str] {
        match self {
            CpuTarget::Portable => &[],
            CpuTarget::X86_64V2 => &["-march=x86-64-v2"],
            CpuTarget::X86_64V3 => &["-march=x86-64-v3"],
            CpuTarget::X86_64V4 => &["-march=x86-64-v4"],
            CpuTarget::Native if target.starts_with("aarch64") => &["-mcpu=native"],
            CpuTarget::Native => &["-march=native"],
        }
    }

    /// The spelling a user types, and the one a usage message lists.
    pub fn name(self) -> &'static str {
        match self {
            CpuTarget::Portable => "portable",
            CpuTarget::X86_64V2 => "x86-64-v2",
            CpuTarget::X86_64V3 => "x86-64-v3",
            CpuTarget::X86_64V4 => "x86-64-v4",
            CpuTarget::Native => "native",
        }
    }

    /// Parse a `--cpu` value. `None` for anything else, so the caller reports a
    /// usage error rather than guessing which tier was meant.
    pub fn parse(value: &str) -> Option<Self> {
        CpuTarget::ALL
            .into_iter()
            .find(|target| target.name() == value)
    }

    /// Whether this target names an x86-64 feature level.
    ///
    /// `x86-64-v2`/`v3`/`v4` are defined for x86-64 alone, so handing
    /// `-march=x86-64-v3` to a compiler that targets another architecture is not
    /// a conservative choice — it is a flag `clang` rejects. The CLI refuses the
    /// combination before a build starts. `Portable` and `Native` mean whatever
    /// the host architecture's baseline and current CPU are, and are always
    /// allowed.
    pub fn requires_x86_64(self) -> bool {
        matches!(
            self,
            CpuTarget::X86_64V2 | CpuTarget::X86_64V3 | CpuTarget::X86_64V4
        )
    }
}

/// Where compiled runtime objects are reused between builds.
///
/// `YASHY_CACHE_DIR` overrides the location, which is what a build system or a
/// test that wants a private cache sets. Otherwise it follows the platform's
/// convention: `%LOCALAPPDATA%` on Windows, `XDG_CACHE_HOME` or `~/.cache`
/// elsewhere. The temp directory is the last resort, because a cache that
/// cannot be written is only a lost optimization and not a failure — see
/// [`cached_runtime_object`].
pub(crate) fn runtime_cache_dir() -> Option<PathBuf> {
    if let Some(dir) = env::var_os("YASHY_CACHE_DIR") {
        if !dir.is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    if let Some(local) = env::var_os("LOCALAPPDATA") {
        return Some(PathBuf::from(local).join("yashy").join("cache"));
    }
    if let Some(xdg) = env::var_os("XDG_CACHE_HOME") {
        return Some(PathBuf::from(xdg).join("yashy"));
    }
    if let Some(home) = env::var_os("HOME") {
        return Some(PathBuf::from(home).join(".cache").join("yashy"));
    }
    Some(env::temp_dir().join("yashy-cache"))
}

/// Whether this compiler carries a runtime archive for `target`.
///
/// The archive is compiled for the target the compiler itself was built for.
/// A cross target is a different set of object files, so it falls back to the
/// C sources rather than link the host's runtime into a binary for another OS.
pub fn bundled_runtime_available(target: &str) -> bool {
    target == BUNDLED_RUNTIME_TARGET
}

/// The SHA-256 of the embedded runtime archive.
pub fn bundled_runtime_sha256() -> String {
    yashy_manifest::sha256_hex(BUNDLED_RUNTIME)
}

/// Write the embedded archive into the cache and return the file to link.
///
/// The bytes are content-addressed, so the same compiler never writes the same
/// file twice and a changed runtime gets its own name. A cache that cannot be
/// written is a lost optimization, not a build failure: the caller falls back to
/// compiling the sources, exactly as it did before the archive existed.
fn bundled_runtime_archive(target: &str) -> Option<PathBuf> {
    if !bundled_runtime_available(target) {
        return None;
    }
    let dir = runtime_cache_dir()?;
    fs::create_dir_all(&dir).ok()?;
    let digest = bundled_runtime_sha256();
    let extension = if target.contains("msvc") { "lib" } else { "a" };
    let path = dir.join(format!("runtime-bundled-{digest}.{extension}"));
    // A cold cache is filled by every concurrent build at once: the test
    // suite starts a compiler per program, and a suite that builds a corpus in
    // parallel would have all of them see "absent" and write the same path.
    // A direct write lets one linker read the file while another process is
    // still writing it, which on Windows is a sharing violation and an archive
    // with unresolved members. Stage under a per-process name that keeps the
    // archive extension (the linker decides how to read a file by its suffix)
    // and rename: a reader only ever sees a complete file, and a rename that
    // loses the race is just a cache hit.
    let expected = BUNDLED_RUNTIME.len() as u64;
    let complete = |path: &Path| {
        fs::metadata(path)
            .map(|meta| meta.len() == expected)
            .unwrap_or(false)
    };
    if !complete(&path) {
        let staged = dir.join(format!(
            "runtime-bundled-{digest}.{}.partial.{extension}",
            std::process::id()
        ));
        if fs::write(&staged, BUNDLED_RUNTIME).is_err() {
            let _ = fs::remove_file(&staged);
            return None;
        }
        // Publish with one rename. The destination is never removed first: a
        // reader that already resolved this path would then open a missing
        // file. `fs::rename` replaces a complete archive atomically, and a
        // rename that loses the race (or fails because a linker holds the
        // destination open) leaves a complete staged file that only this
        // process knows about, so the link still gets the right bytes.
        if fs::rename(&staged, &path).is_err() {
            if complete(&path) {
                let _ = fs::remove_file(&staged);
                return Some(path);
            }
            return Some(staged);
        }
    }
    Some(path)
}

/// FNV-1a's offset basis and prime, applied by [`fnv1a`].
const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Fold `bytes` into a running FNV-1a hash.
///
/// FNV-1a rather than [`std::collections::hash_map::DefaultHasher`] because the
/// cache key is written to the filesystem and read back by a *later* invocation
/// of the compiler: the hash has to mean the same thing across processes,
/// across Rust versions, and across machines sharing a cache directory.
/// `DefaultHasher`'s output is not promised to be stable, and a silent change
/// to it would orphan every cached object.
fn fnv1a(state: &mut u64, bytes: &[u8]) {
    for &byte in bytes {
        *state ^= u64::from(byte);
        *state = state.wrapping_mul(FNV_PRIME);
    }
}

/// The cache key for one runtime object: a hash of everything the object
/// depends on.
///
/// The runtime bytes are what actually make two objects differ, so they are the
/// core of the key and a changed runtime can never reuse an old object. The
/// triple and the optimization level change the code the toolchain would
/// produce. The tool's own path and modification time catch the one case the
/// source cannot: the same runtime compiled by a *different* `clang` is a
/// different object, and an in-place toolchain upgrade should not silently
/// reuse what the previous one emitted.
pub(crate) fn runtime_cache_key(tool: &Path, triple: &str, opt: OptLevel, pic: bool) -> u64 {
    let mut state = FNV_OFFSET_BASIS;
    fnv1a(&mut state, RUNTIME_C_SOURCE.as_bytes());
    fnv1a(&mut state, HASHMAP_C_SOURCE.as_bytes());
    fnv1a(&mut state, ALLOC_INTERFACE_C_SOURCE.as_bytes());
    fnv1a(&mut state, EXECUTOR_C_SOURCE.as_bytes());
    fnv1a(&mut state, NET_C_SOURCE.as_bytes());
    fnv1a(&mut state, PLATFORM_C_SOURCE.as_bytes());
    fnv1a(&mut state, SCHED_C_SOURCE.as_bytes());
    fnv1a(&mut state, STARTUP_C_SOURCE.as_bytes());
    fnv1a(&mut state, RUNTIME_HEADER.as_bytes());
    fnv1a(&mut state, SCHED_HEADER.as_bytes());
    // The Unicode tables are compiled into the runtime object too, so a table
    // change has to invalidate it rather than leave a stale object behind.
    fnv1a(&mut state, GRAPHEME_DATA_HEADER.as_bytes());
    fnv1a(&mut state, UNICODE_DATA_HEADER.as_bytes());
    fnv1a(&mut state, triple.as_bytes());
    fnv1a(&mut state, opt.flag().as_bytes());
    fnv1a(&mut state, if pic { b"pic" } else { b"exe" });
    fnv1a(&mut state, tool.to_string_lossy().as_bytes());
    if let Ok(modified) = fs::metadata(tool).and_then(|meta| meta.modified()) {
        if let Ok(since_epoch) = modified.duration_since(std::time::UNIX_EPOCH) {
            fnv1a(&mut state, &since_epoch.as_secs().to_le_bytes());
            fnv1a(&mut state, &since_epoch.subsec_nanos().to_le_bytes());
        }
    }
    state
}

/// The format of a cached IR entry.
///
/// Bump this whenever `yashy-codegen` starts emitting different bytes for the
/// same input, or when a cached entry's *shape* changes. The compiler version
/// alone is not enough during development: `0.1.0` does not change between
/// commits, so without this constant a developer's warm cache would serve IR
/// from the previous codegen. Format 2 stores one text per source file instead
/// of one text per program. Format 9 stores declared-enum null-niche values
/// as the bare pointer instead of a tagged aggregate. Format 10 mangles
/// generic instantiations with a double-underscore separator
/// (`identity__i64`), so they cannot collide with hand-written names.
const IR_CACHE_FORMAT: &str = "10";

/// The content-addressed store the emitted IR lives in.
///
/// It shares the compiler's cache directory with the runtime objects, so
/// `YASHY_CACHE_DIR` moves both. `None` when the directory cannot be created:
/// the build then emits as if the cache did not exist.
pub fn ir_cache_store() -> Option<yashy_cache::Store> {
    let root = runtime_cache_dir()?.join("ir");
    yashy_cache::Store::open_at(root).ok()
}

/// The key for one program's emitted IR.
///
/// Every file the build read is hashed by path and text, sorted so discovery
/// order cannot change the key. The version string carries the compiler, the IR
/// format, the stdlib and the compiler executable's timestamp; the triple names
/// the target, and the flags cover every codegen choice. The entry name is part
/// of the IR (`source_filename` and the module name), so it belongs in the key
/// too.
pub fn ir_cache_key(
    sources: &SourceMap,
    entry_name: &str,
    options: &BuildOptions,
) -> yashy_cache::CacheKey {
    ir_cache_key_with_inputs(sources, entry_name, options, &[])
}

/// The IR cache key, with the native inputs a `link` clause names.
///
/// A vendored C source or archive can change the binary without touching a
/// `.ya` file, so its bytes belong in the key. Hashing them here is what keeps
/// a changed fixture from being answered by yesterday's cached program.
pub fn ir_cache_key_with_inputs(
    sources: &SourceMap,
    entry_name: &str,
    options: &BuildOptions,
    link_inputs: &[String],
) -> yashy_cache::CacheKey {
    let mut files: Vec<(String, String)> = (0..sources.len())
        .map(|index| {
            // `SourceMap` caps its ids at `u32::MAX`, so a valid index always
            // fits.
            let id = FileId::from_index(index as u32);
            (sources.path(id).to_string(), sources.file(id).to_string())
        })
        .collect();
    for input in link_inputs {
        // A missing or unreadable input still contributes: its absence is part
        // of the build, and a `marker` keeps it distinct from an empty file.
        let fingerprint = match std::fs::read(input) {
            Ok(bytes) => {
                let mut state = FNV_OFFSET_BASIS;
                fnv1a(&mut state, &bytes);
                format!("{state:016x}")
            }
            Err(_) => "missing".to_string(),
        };
        files.push((input.clone(), fingerprint));
    }
    files.sort();
    let flags = [
        entry_name.to_string(),
        format!("{:?}", options.opt),
        format!("{:?}", options.cpu),
        options.fast_math.to_string(),
        options.escape.to_string(),
        options.facts.to_string(),
        options.intern.to_string(),
        options.release.to_string(),
        options.lto.to_string(),
        options.pgo.to_string(),
        options.async_.to_string(),
        options.reproducible.to_string(),
        options.target.to_string(),
        options.debug_info.to_string(),
        options
            .edition
            .clone()
            .unwrap_or_else(|| "2021".to_string()),
        // The linked artifact differs by emit kind: an executable, a shared
        // object and a static archive are not interchangeable, and the binary
        // cache stores whatever the link produced under this key.
        options.shared.to_string(),
        options.static_library.to_string(),
        (!options.shared
            && !options.static_library
            && !per_module_build(options, sources.len()))
        .to_string(),
        // llc-emitted objects are not the bytes clang emits, so a binary
        // linked from them must never answer a clang build's cache key.
        format!("{:?}", options.object_emitter),
        options
            .features
            .iter()
            .cloned()
            .collect::<Vec<_>>()
            .join(","),
    ]
    .join("|");

    let version = format!(
        "{}/{}/{}/{}/{}",
        env!("CARGO_PKG_VERSION"),
        IR_CACHE_FORMAT,
        modules::stdlib_version(),
        modules::stdlib_fingerprint(),
        compiler_stamp()
    );
    // The target is part of the key as well as of the flags: the IR header and
    // the data layout change with it, so one triple's entry can never answer
    // another's request even if every other input matches.
    let extras = cache_extras(options);
    let extras: Vec<(&str, &str)> = extras
        .iter()
        .map(|(name, value)| (*name, value.as_str()))
        .collect();
    yashy_cache::program_key_v2(&files, &flags, &version, options.target, &extras)
}

/// Inputs to the IR key that are neither source bytes nor build flags.
///
/// Every one of these can change the emitted IR without touching a source
/// file, so omitting any of them would let a stale entry answer a new build.
fn cache_extras(options: &BuildOptions) -> Vec<(&'static str, String)> {
    let mut runtime = 0u64;
    for source in [
        RUNTIME_C_SOURCE,
        HASHMAP_C_SOURCE,
        ALLOC_INTERFACE_C_SOURCE,
        EXECUTOR_C_SOURCE,
        NET_C_SOURCE,
        PLATFORM_C_SOURCE,
        SCHED_C_SOURCE,
        STARTUP_C_SOURCE,
        GRAPHEME_DATA_HEADER,
        UNICODE_DATA_HEADER,
        ZONE_DATA_HEADER,
    ] {
        fnv1a(&mut runtime, source.as_bytes());
    }
    let mut extras = vec![("runtime", format!("{runtime:016x}"))];

    // A resolved lockfile changes the module graph even when the source text
    // does not. Its bytes are the fact; a missing lockfile is still a fact.
    let lock = std::env::current_dir()
        .ok()
        .map(|dir| crate::workspace::Workspace::shared_file(&dir, "yashy.lock"))
        .and_then(|path| std::fs::read(path).ok())
        .map(|bytes| {
            let mut hash = 0u64;
            fnv1a(&mut hash, &bytes);
            format!("{hash:016x}")
        })
        .unwrap_or_else(|| "none".to_string());
    extras.push(("lock", lock));
    extras.push(("features", String::new()));
    let capabilities = options
        .capabilities
        .clone()
        .unwrap_or_else(|| "permissive".to_string());
    extras.push(("capabilities", capabilities));

    for name in ["YASHY_SANITIZE", "YASHY_DETERMINISTIC", "SOURCE_DATE_EPOCH"] {
        if let Ok(value) = std::env::var(name) {
            extras.push((name, value));
        }
    }
    extras
}

/// The running compiler's path and modification time.
///
/// The version string alone does not change between commits, so without this a
/// developer's warm cache would outlive a codegen change and a test suite could
/// pass on IR the current compiler would never have produced. The executable's
/// mtime changes on every rebuild, which makes the cache self-invalidating
/// exactly when the thing that produces the IR changed.
fn compiler_stamp() -> String {
    let Ok(exe) = env::current_exe() else {
        return "unknown".to_string();
    };
    let modified = fs::metadata(&exe)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok());
    match modified {
        Some(since) => format!(
            "{}:{}.{}",
            exe.display(),
            since.as_secs(),
            since.subsec_nanos()
        ),
        None => exe.display().to_string(),
    }
}

/// One runtime source, compiled to an object file that can be reused across
/// builds.
///
/// Returns the object's path, leaving it in `cache_dir` for the next build to
/// find, or `None` when the cache cannot be used — an unwritable directory, a
/// toolchain that refuses to compile the source on its own. `None` is not an
/// error: the caller compiles the source as part of the link, which is slower
/// and exactly as correct. A cache is only ever an optimization, so nothing
/// about it is allowed to fail a build.
///
/// The runtime is two sources (`runtime.c` and `hashmap.c`) and the caller asks
/// for one object each, under a different `stem`. They share `cache_key`, which
/// hashes both sources, so the pair can never be half-stale.
///
/// The object is written to a staged name and renamed into place, so a build
/// interrupted mid-compile cannot leave a truncated object that the next build
/// would link as if it were complete. Two compilers racing to fill the same
/// entry both produce the same bytes; whichever renames second finds the
/// destination already there and keeps it.
pub(crate) fn cached_runtime_object(
    cache_dir: &Path,
    source: &Path,
    stem: &str,
    include_dir: &Path,
    cache_key: u64,
    target: &str,
    opt: OptLevel,
    toolchain: &Toolchain,
    extra_flags: &[String],
    epoch: Option<&str>,
) -> Option<PathBuf> {
    let object = cache_dir.join(format!("yashy-{stem}-{cache_key:016x}.o"));
    if object.is_file() {
        return Some(object);
    }
    fs::create_dir_all(cache_dir).ok()?;

    let staged = cache_dir.join(format!(
        "yashy-{stem}-{cache_key:016x}.{}.tmp",
        std::process::id()
    ));
    let mut command = Command::new(&toolchain.llc);
    command.args([
        "-c".to_string(),
        display(source),
        "-o".to_string(),
        display(&staged),
        format!("-I{}", display(include_dir)),
        format!("--target={target}"),
        opt.flag().to_string(),
    ]);
    command.args(extra_flags.iter().cloned());
    if let Some(epoch) = epoch {
        command.env("SOURCE_DATE_EPOCH", epoch);
    }
    let status = command.output();
    match status {
        Ok(output) if output.status.success() => {}
        _ => {
            let _ = fs::remove_file(&staged);
            return None;
        }
    }

    if fs::rename(&staged, &object).is_err() {
        let _ = fs::remove_file(&staged);
        // Losing the rename means someone else filled the entry first, which
        // is just as good; only a genuinely absent object is a miss.
        if !object.is_file() {
            return None;
        }
    }
    Some(object)
}

/// Whether this build emits one LLVM module per source file.
///
/// The split is an optimization, so it is only taken where it cannot change a
/// program's meaning or the artifacts a user can inspect: not under ThinLTO
/// (which wants bitcode from every translation unit at once), not under
/// profile-guided builds (whose two link passes ask the compiler for different
/// instrumentation), and not for a debug build (whose metadata pass annotates
/// one text at a time). A single-file program has nothing to split.
///
/// `ir_cache` is deliberately not part of the test: `--stdlib-source` disables
/// the *content* cache, but a build that skips the cache must still be the same
/// build in every other respect, or the two would hand the linker different IR.
fn per_module_build(options: &BuildOptions, files: usize) -> bool {
    !options.lto && !options.pgo && !options.debug_info && files > 1
}

/// One unit per source file, in path order.
///
/// The order is sorted rather than discovery order because a unit's *index* is
/// what tags its synthesized symbols (`__fnvalue_f_u2`). Two builds of the same
/// program must therefore number the units the same way, whatever order the
/// module loader happened to reach the files in — otherwise the IR text would
/// differ between runs and every cache entry would miss.
fn emission_units(sources: &SourceMap) -> Vec<(FileId, String)> {
    let mut units: Vec<(FileId, String)> = (0..sources.len())
        .map(|index| {
            let id = FileId::from_index(index as u32);
            (id, sources.path(id).to_string())
        })
        .collect();
    // The sort is by path only; equal paths cannot happen (a `SourceMap` holds
    // one entry per file) but comparing the file number as well makes it total.
    units.sort_by(|left, right| {
        left.1
            .cmp(&right.1)
            .then(left.0.index().cmp(&right.0.index()))
    });
    units
}

/// The `.ll` paths a build writes, one per module text.
///
/// A whole-program build keeps the single `<output>.ll` it always wrote; a
/// split build writes `<output>.u0.ll`, `<output>.u1.ll`, …, because those are
/// the texts that reached the linker and merging them into one file would be a
/// document nothing compiled.
fn unit_ir_paths(out: &Path, count: usize) -> Vec<PathBuf> {
    if count <= 1 {
        return vec![with_extension(out, "ll")];
    }
    (0..count)
        .map(|index| out.with_extension(format!("u{index}.ll")))
        .collect()
}

/// The magic line that opens an IR cache record.
const UNITS_MAGIC: &str = "yashy-ir-units 1";

/// Encode a build's module texts as one cache record.
///
/// `unit <index> <bytes>` followed by exactly that many bytes, for each unit.
/// Length prefixes rather than a separator line: IR text is arbitrary bytes,
/// and a record that can be mis-split is a stale-build bug waiting to happen.
fn encode_units(texts: &[String]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(UNITS_MAGIC.as_bytes());
    out.push(b'\n');
    for (index, text) in texts.iter().enumerate() {
        out.extend_from_slice(format!("unit {index} {}\n", text.len()).as_bytes());
        out.extend_from_slice(text.as_bytes());
    }
    out
}

/// Read back what [`encode_units`] wrote, or `None` for anything unexpected.
///
/// A record from a different format is not an error: it is a cache miss, and
/// the build simply emits again.
fn decode_units(bytes: &[u8]) -> Option<Vec<String>> {
    let magic = UNITS_MAGIC.as_bytes();
    let mut at = 0;
    if !bytes.starts_with(magic) {
        return None;
    }
    at += magic.len();
    if bytes.get(at) != Some(&b'\n') {
        return None;
    }
    at += 1;
    let mut texts = Vec::new();
    while at < bytes.len() {
        let header_end = bytes[at..].iter().position(|byte| *byte == b'\n')? + at;
        let header = std::str::from_utf8(&bytes[at..header_end]).ok()?;
        let mut fields = header.split(' ');
        if fields.next()? != "unit" {
            return None;
        }
        let index: usize = fields.next()?.parse().ok()?;
        let length: usize = fields.next()?.parse().ok()?;
        if fields.next().is_some() || index != texts.len() {
            return None;
        }
        let start = header_end + 1;
        let end = start.checked_add(length)?;
        let text = std::str::from_utf8(bytes.get(start..end)?).ok()?;
        texts.push(text.to_string());
        at = end;
    }
    Some(texts)
}

/// How many threads a bounded loop may run at once.
///
/// `--jobs 0` means one per available core, which is what the front end already
/// reads. A machine that will not say gets one thread: a wrong guess upward
/// costs memory, a wrong guess downward costs only time.
fn worker_count(jobs: usize) -> usize {
    if jobs > 0 {
        return jobs;
    }
    std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1)
}

/// Run `work` for every index in `0..count`, at most `worker_count(jobs)` at a
/// time, and return the results in index order.
///
/// Index order is the point: the work is independent, but what the caller does
/// with it — writing unit files, linking — must not depend on which thread
/// finished first.
fn in_parallel<T, F>(count: usize, jobs: usize, work: F) -> Vec<T>
where
    T: Send,
    F: Fn(usize) -> T + Sync,
{
    if count == 0 {
        return Vec::new();
    }
    let workers = worker_count(jobs).min(count);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let collected: Vec<(usize, T)> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if index >= count {
                            break;
                        }
                        mine.push((index, work(index)));
                    }
                    mine
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| handle.join().unwrap_or_default())
            .collect()
    });
    let mut slots: Vec<Option<T>> = (0..count).map(|_| None).collect();
    for (index, value) in collected {
        slots[index] = Some(value);
    }
    slots
        .into_iter()
        .map(|slot| slot.expect("every index of a parallel loop runs exactly once"))
        .collect()
}

/// The tool's own identity: where it is and when it was last written.
///
/// Two objects built by the same `clang` are the same object; one built by a
/// different or upgraded `clang` is not, and the source bytes cannot say so.
fn fnv1a_tool(state: &mut u64, tool: &Path) {
    fnv1a(state, tool.to_string_lossy().as_bytes());
    if let Ok(modified) = fs::metadata(tool).and_then(|meta| meta.modified()) {
        if let Ok(since_epoch) = modified.duration_since(std::time::UNIX_EPOCH) {
            fnv1a(state, &since_epoch.as_secs().to_le_bytes());
            fnv1a(state, &since_epoch.subsec_nanos().to_le_bytes());
        }
    }
}

/// The cache key for one module object: everything that changes its bytes.
///
/// The unit's own IR text is the core, which is what makes a one-function edit
/// invalidate one object and no other. The target, the optimization level, the
/// compile flags (machine tier, sanitizer, coverage, reproducibility) and the
/// tool's identity are the rest: two objects that differ in any of those are
/// different objects.
fn module_object_key(ir: &str, target: &str, opt: OptLevel, tool: &Path, flags: &[String]) -> u64 {
    let mut state = FNV_OFFSET_BASIS;
    fnv1a(&mut state, ir.as_bytes());
    fnv1a(&mut state, target.as_bytes());
    fnv1a(&mut state, opt.flag().as_bytes());
    for flag in flags {
        fnv1a(&mut state, flag.as_bytes());
        fnv1a(&mut state, &[0]);
    }
    fnv1a_tool(&mut state, tool);
    state
}

/// The flags that change what compiling one unit produces, as opposed to what
/// linking the objects produces.
///
/// The machine tier, a sanitizer and source-based coverage all act on the
/// generated code, so they belong to every object; the link-time profile flags
/// do not, which is one reason a profile-guided build stays on the
/// whole-program path.
fn module_compile_flags(
    options: &BuildOptions,
    target: &str,
    toolchain: &Toolchain,
) -> Vec<String> {
    let sanitize = std::env::var("YASHY_SANITIZE").ok();
    let mut flags: Vec<String> = sanitizer_flags(sanitize.as_deref())
        .iter()
        .map(|flag| flag.to_string())
        .collect();
    if std::env::var("YASHY_COVERAGE").ok().as_deref() == Some("1") {
        flags.push("-fprofile-instr-generate".to_string());
        flags.push("-fcoverage-mapping".to_string());
    }
    flags.extend(
        options
            .cpu
            .flags_for(target)
            .iter()
            .map(|flag| flag.to_string()),
    );
    flags.extend(reproducibility_flags(options, target));
    // Position independence is an ELF/Mach-O property. Clang rejects `-fPIC`
    // outright for an MSVC target, and a Windows DLL needs no such flag, so
    // only a non-MSVC object asks for it.
    if (options.shared || options.static_library) && !target.contains("msvc") {
        flags.push("-fPIC".to_string());
    }
    flags.extend(
        opaque_pointers_args(toolchain)
            .iter()
            .map(|flag| flag.to_string()),
    );
    flags
}

/// The `llc` command that emits one object from IR text, or `None` when
/// the flags carry something only a C driver can spell (sanitizers,
/// profile instrumentation, coverage mapping): the caller then falls
/// back to the clang path rather than silently dropping a flag.
fn llc_command(
    llc: &Path,
    source: &Path,
    out: &Path,
    target: &str,
    opt: OptLevel,
    flags: &[String],
) -> Option<Command> {
    if flags.iter().any(|flag| {
        flag.starts_with("-fsanitize") || flag.starts_with("-fprofile") || flag.contains("coverage")
    }) {
        return None;
    }
    let mut command = Command::new(llc);
    command.args([
        "-filetype=obj".to_string(),
        format!("-mtriple={target}"),
        opt.flag().to_string(),
        "-o".to_string(),
        display(out),
    ]);
    for flag in flags {
        if let Some(cpu) = flag.strip_prefix("-march=") {
            command.arg(format!("-mcpu={cpu}"));
        } else if flag == "-fPIC" {
            command.arg("-relocation-model=pic");
        }
        // Every other flag module_compile_flags can add is a clang-only
        // spelling (reproducibility remapping, the opaque-pointer switch
        // old clangs needed) with no llc meaning; dropping it is stated
        // here rather than guessed at spellings llc would reject.
    }
    command.arg(display(source));
    Some(command)
}

/// Compile one unit's IR to an object, or reuse the cached one.
///
/// Returns the object's path and whether it was a hit. The staged-then-renamed
/// write is the same discipline the runtime objects use: an interrupted build
/// must never leave a truncated object that the next build links as complete.
fn cached_module_object(
    cache_dir: &Path,
    source: &Path,
    cache_key: u64,
    target: &str,
    opt: OptLevel,
    toolchain: &Toolchain,
    flags: &[String],
    epoch: Option<&str>,
    emitter: ObjectEmitter,
) -> Option<(PathBuf, bool)> {
    let object = cache_dir.join(format!("yashy-mod-{cache_key:016x}.o"));
    if object.is_file() {
        return Some((object, true));
    }
    fs::create_dir_all(cache_dir).ok()?;
    let staged = cache_dir.join(format!(
        "yashy-mod-{cache_key:016x}.{}.tmp",
        std::process::id()
    ));
    let mut command = match emitter {
        ObjectEmitter::Llc => {
            let llc = toolchain.llc_tool.as_ref()?;
            llc_command(llc, source, &staged, target, opt, flags)?
        }
        ObjectEmitter::Clang => {
            let mut command = Command::new(&toolchain.llc);
            command.args([
                "-c".to_string(),
                display(source),
                "-o".to_string(),
                display(&staged),
                format!("--target={target}"),
                opt.flag().to_string(),
            ]);
            command.args(flags.iter().cloned());
            command
        }
    };
    if let Some(epoch) = epoch {
        command.env("SOURCE_DATE_EPOCH", epoch);
    }
    match command.output() {
        Ok(output) if output.status.success() => {}
        _ => {
            let _ = fs::remove_file(&staged);
            return None;
        }
    }
    if fs::rename(&staged, &object).is_err() {
        let _ = fs::remove_file(&staged);
        if !object.is_file() {
            return None;
        }
    }
    Some((object, false))
}

/// Turn every unit's IR into a cached object, in unit order.
///
/// `None` means the caller should link the `.ll` files instead: a cache
/// directory that cannot be used and a toolchain that will not compile one
/// unit are both lost optimizations, never build failures, and the link step
/// turns the second one into the diagnostic it deserves.
fn compile_units(
    ir_paths: &[PathBuf],
    ir_texts: &[String],
    options: &BuildOptions,
    target: &str,
    toolchain: &Toolchain,
    epoch: Option<&str>,
    timings: &mut Vec<TimingRow>,
) -> Option<Vec<PathBuf>> {
    let cache_dir = runtime_cache_dir()?;
    let flags = module_compile_flags(options, target, toolchain);
    let compiled = in_parallel(ir_paths.len(), options.jobs, |index| {
        let key_tool = match options.object_emitter {
            ObjectEmitter::Llc => toolchain.llc_tool.as_deref().unwrap_or(&toolchain.llc),
            ObjectEmitter::Clang => &toolchain.llc,
        };
        let key = module_object_key(&ir_texts[index], target, options.opt, key_tool, &flags);
        cached_module_object(
            &cache_dir,
            &ir_paths[index],
            key,
            target,
            options.opt,
            toolchain,
            &flags,
            epoch,
            options.object_emitter,
        )
    });
    let mut objects = Vec::with_capacity(compiled.len());
    let mut rebuilt = 0;
    let mut cached = 0;
    for entry in compiled {
        let (object, hit) = entry?;
        if hit {
            cached += 1;
        } else {
            rebuilt += 1;
        }
        objects.push(object);
    }
    timings.push(TimingRow::ModuleObjects { rebuilt, cached });
    Some(objects)
}

/// Which tool turns one unit's IR into an object.
///
/// `Clang` is the historical path (`clang -c -x ir`): one driver spells
/// targets, sanitizers and coverage uniformly. `Llc` is the Phase 11C
/// direction (`llc -filetype=obj` beside the selected clang): the link
/// still goes through the C driver, which compiles the runtime sources
/// and resolves platform libraries, but object emission no longer
/// needs a compiler front end. An `llc` build that cannot spell a flag
/// (sanitizers, coverage instrumentation) falls back to the whole-
/// program clang link rather than silently dropping the flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ObjectEmitter {
    #[default]
    Clang,
    Llc,
}

/// Which tool performs the final link: the `clang` driver (the default,
/// every target), or `ld.lld` invoked directly with the sysroot and
/// startup files the selected clang reports. The direct path exists for
/// toolchain-light machines: objects are still compiled with `clang -c`
/// (or `llc`), but no C driver is involved in the link itself. It is
/// deliberately narrow — Linux ELF executables only, no shared/static/
/// instrumented/PGO links — and refuses everything else by name rather
/// than linking it wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LinkerChoice {
    #[default]
    Clang,
    Lld,
}

/// Everything a caller chooses about a build, apart from the source and the
/// output path.
///
/// Grouped rather than passed as separate positional arguments because all three
/// are optional choices with sensible defaults, and a call site that names them
/// reads better than one passing `OptLevel::default()` and `CpuTarget::default()`
/// positionally. [`BuildOptions::default`] is a portable, `-O2`,
/// exact-semantics build.
#[derive(Debug, Clone)]
pub struct BuildOptions {
    /// Capability grants from `[capabilities]`, installed by generated code at
    /// entry. `None` leaves the runtime handle permissive so a program with no
    /// declaration keeps its old behaviour.
    pub capabilities: Option<String>,
    /// Emit a shared library instead of an executable.
    pub shared: bool,
    /// Emit a static archive (`lib<name>.a`, or `.lib` on MSVC) instead of an
    /// executable.
    ///
    /// The archive carries the generated objects and the runtime, so a C or
    /// C++ program links one file and gets the whole runtime. A library target
    /// needs no `main`, which is what lets a project publish its `pub fn`s
    /// without inventing an entry point.
    pub static_library: bool,
    /// Compile the runtime's C sources instead of linking the embedded archive.
    ///
    /// The development path: it is never selected implicitly, and it exists so
    /// the archive and the sources can be compared in one test run.
    pub runtime_source: bool,
    /// Selected cargo-style features; part of the IR cache key and exposed as
    /// `feature:<name>` cfg keys.
    pub features: std::collections::BTreeSet<String>,
    /// The manifest edition, exposed as an `edition:<year>` cfg key. `None`
    /// means the tool's base edition, used by callers with no manifest.
    pub edition: Option<String>,
    /// Emit LLVM debug metadata derived from HIR spans. Off by default so a
    /// normal build's IR stays byte-identical to the 1.0 golden files.
    pub debug_info: bool,
    /// The `clang` optimization level for the generated code. See [`OptLevel`].
    pub opt: OptLevel,
    /// The instruction set the generated code may use. See [`CpuTarget`].
    pub cpu: CpuTarget,
    /// Allow floating-point multiply-add contraction in the generated code; see
    /// [`CodegenOptions::fp_contract`]. It is only useful together with a
    /// target that has a fused multiply-add, which the portable baseline does
    /// not.
    pub fast_math: bool,
    /// Promote non-escaping allocations; see [`CodegenOptions::escape`].
    ///
    /// On by default for a build: it changes where bytes live and never what a
    /// program means. `--no-opt=escape` turns it off for bisecting.
    pub escape: bool,
    /// Rely on the verifier's facts when emitting; see
    /// [`CodegenOptions::facts`]. On by default for a build and disabled by
    /// `--no-opt=facts`.
    pub facts: bool,
    /// Delete proved bounds checks; see [`CodegenOptions::bounds`]. On by
    /// default for a build and disabled by `--no-opt=bounds`.
    pub bounds: bool,
    /// Let identical literals share one global; see [`CodegenOptions::intern`].
    /// On by default for a build and disabled by `--no-opt=intern`.
    pub intern: bool,
    /// A release build: `debug_assert` is not lowered. See
    /// [`yashy_sema::CheckOptions::release`].
    ///
    /// Independent of [`BuildOptions::opt`] on purpose. `-O2` is already the
    /// default, so a flag meaning "optimize harder" would be a no-op; this one
    /// answers a different question -- is this a build a user runs?
    pub release: bool,
    /// Link the program and the runtime as one ThinLTO unit.
    ///
    /// On by default for a release build and disabled by `--no-lto`. ThinLTO is
    /// what lets the backend inline a runtime helper into the program that
    /// calls it; a debug build keeps the separate object model so it stays
    /// cheap to compile.
    pub lto: bool,
    /// Build instrumented, run the program once, then rebuild with the profile.
    ///
    /// Off unless `--pgo` asks. The profile lives under `.yashy/pgo/` beside
    /// the output and is never written outside it.
    pub pgo: bool,
    /// Generate poll functions for `async fn`s; see
    /// [`CodegenOptions::async_`]. On by default and disabled by
    /// `--no-opt=async`.
    pub async_: bool,
    /// How many threads and toolchain processes codegen may run at once.
    ///
    /// Zero means one per available core. The front end has taken `--jobs` for
    /// its parser threads since phase 1; codegen reads the same number, so one
    /// flag bounds the whole build rather than half of it.
    pub jobs: usize,
    /// Reuse the emitted IR from the content-addressed cache.
    ///
    /// On by default. The cache is keyed on every source byte, the codegen
    /// options, the compiler version, the target triple and the stdlib
    /// version, so a hit can only hand back the IR those inputs produce. A
    /// miss, an unreadable cache or a failed write all fall back to emitting,
    /// because a cache is an optimization and never a requirement.
    pub ir_cache: bool,
    /// A read-through remote cache base URL (`http://host:port`); see
    /// [`yashy_cache::remote`]. `None` (the default) means no network in
    /// the build path at all. A remote hit is verified against its stored
    /// checksum before it is trusted, and every failure is a miss.
    pub cache_remote: Option<String>,
    /// The triple this build is for.
    ///
    /// The host unless `--target` says otherwise. It is the *only* input the
    /// emitter, the `cfg` filter and the linker agree on: reading
    /// `cfg!(target_os)` anywhere in the build would make a cross build claim
    /// the host's layout while linking the target's runtime.
    pub target: &'static str,
    /// Build for a byte-identical result.
    ///
    /// The timestamp is fixed (from `SOURCE_DATE_EPOCH`, the commit time, or
    /// zero), the source paths are normalised to a form that does not depend
    /// on the build directory, and the linker is asked for a reproducible
    /// image. Two builds of the same tree then produce the same bytes, which
    /// is what lets a stranger recompute the hash of a release.
    pub reproducible: bool,
    /// Which tool emits per-module objects: `clang` by default, `llc`
    /// when `--object-emitter llc` asks for the Phase 11C path.
    pub object_emitter: ObjectEmitter,
    /// Link executables with `ld.lld` directly instead of through the
    /// `clang` driver; see [`LinkerChoice`]. Off by default.
    pub linker: LinkerChoice,
    /// Also write the per-module objects to this directory, one stable
    /// `unit-NN.o` per source file, before linking (`--emit-object`).
    pub emit_objects_to: Option<PathBuf>,
}

impl Default for BuildOptions {
    fn default() -> Self {
        Self {
            shared: false,
            static_library: false,
            runtime_source: false,
            capabilities: None,
            features: std::collections::BTreeSet::new(),
            edition: None,
            debug_info: false,
            opt: OptLevel::default(),
            cpu: CpuTarget::default(),
            fast_math: false,
            escape: true,
            facts: true,
            bounds: true,
            intern: true,
            release: false,
            lto: false,
            pgo: false,
            async_: true,
            jobs: 0,
            ir_cache: true,
            cache_remote: None,
            target: host_target_triple(),
            reproducible: false,
            object_emitter: ObjectEmitter::Clang,
            linker: LinkerChoice::Clang,
            emit_objects_to: None,
        }
    }
}

/// The libraries this program asks for, as linker flags.
///
/// An `extern "C" link "m"` block is the source language's way of saying "this
/// binding lives in libm", and the driver is the only place that turns it into
/// a `-l` flag: the backend never sees a linker command line. Each library is
/// named once even when several blocks need it, in source order, so the command
/// a build failure quotes is the one a user wrote.
///
/// A clause that names an input file is not here: see [`link_inputs`].
pub fn link_directives(hir: &HirProgram) -> Vec<String> {
    let mut flags: Vec<String> = Vec::new();
    for item in &hir.items {
        if let HirItem::Extern(block) = item {
            if let Some(library) = &block.link {
                if is_link_input(library) {
                    continue;
                }
                let flag = format!("-l{library}");
                if !flags.contains(&flag) {
                    flags.push(flag);
                }
            }
        }
    }
    flags
}

/// Whether a `link` clause names a file rather than a library.
///
/// A `-sys` package vendors its C source, or ships an object or a static
/// library, beside the declaration: `extern "C" link "native/fixture.c"`.
/// That clause is an input to the link, not a name for the linker to search
/// for. The extension is the whole test, so a bare name such as `"m"` keeps
/// its `-l` spelling and a file with an extension does not acquire one.
pub fn is_link_input(name: &str) -> bool {
    let extension = Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase());
    matches!(
        extension.as_deref(),
        Some("c" | "cc" | "cpp" | "o" | "obj" | "a" | "lib" | "so" | "dylib")
    )
}

/// The file `link` clauses of every `extern` block, in source order.
///
/// A relative path is resolved beside the file that wrote the clause, the way
/// an import is, so a binding module and its vendored source can move together
/// and a test under `tests/` can name the project's fixture as `../fixture.c`.
/// Each file is named once even when several blocks share it. Clang compiles a
/// C source and links an object or archive, so the driver passes the path as
/// one more input rather than inventing a per-extension command.
///
/// The returned strings are display paths; the caller hands them to the
/// toolchain unchanged.
pub fn link_inputs(hir: &HirProgram, sources: &SourceMap) -> Vec<String> {
    let mut inputs: Vec<String> = Vec::new();
    for item in &hir.items {
        let HirItem::Extern(block) = item else {
            continue;
        };
        let Some(name) = &block.link else {
            continue;
        };
        if !is_link_input(name) {
            continue;
        }
        let path = Path::new(name);
        let resolved = if path.is_absolute() {
            path.to_path_buf()
        } else {
            let base = Path::new(sources.path(block.file))
                .parent()
                .unwrap_or_else(|| Path::new("."));
            base.join(path)
        };
        for candidate in expand_link_glob(&resolved) {
            let text = candidate.to_string_lossy().into_owned();
            if !inputs.contains(&text) {
                inputs.push(text);
            }
        }
    }
    inputs
}

/// Expand a link clause whose file name carries one `*` wildcard:
/// `link "native/mbedtls/library/*.c"` names every matching file beside the
/// declaration, in name order, so a vendored library of many translation
/// units is one clause instead of one block per file. Only the file name
/// may carry the wildcard and only once; anything else (or a directory with
/// no matches) stays literal, and clang reports the missing input the way it
/// reports any other absent file.
fn expand_link_glob(resolved: &Path) -> Vec<PathBuf> {
    let Some(file_name) = resolved.file_name().and_then(|name| name.to_str()) else {
        return vec![resolved.to_path_buf()];
    };
    if file_name.matches('*').count() != 1 {
        return vec![resolved.to_path_buf()];
    }
    let (prefix, suffix) = file_name.split_once('*').expect("one star was counted");
    let dir = resolved.parent().unwrap_or_else(|| Path::new("."));
    let Ok(entries) = fs::read_dir(dir) else {
        return vec![resolved.to_path_buf()];
    };
    let mut matched: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(prefix) && name.ends_with(suffix))
        })
        .collect();
    if matched.is_empty() {
        return vec![resolved.to_path_buf()];
    }
    matched.sort();
    matched
}

/// The compiler search paths `[native]` tables declare for the packages
/// whose sources take part in this build.
///
/// A source file's package is the nearest ancestor directory holding a
/// `yashy.toml` (the same walk that finds a package root), so a vendored
/// library's headers ride along at every address: a checkout, a registry
/// store, a test fixture. Entries resolve against that root and deduplicate
/// in first-seen order. A manifest that does not parse contributes nothing
/// here: the loader already reported it, and reporting it again at link
/// time would only bury the first error.
pub fn native_dirs(sources: &SourceMap) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut includes: Vec<PathBuf> = Vec::new();
    let mut lib_dirs: Vec<PathBuf> = Vec::new();
    for (root, native) in native_tables(sources) {
        for entry in &native.include {
            let resolved = root.join(entry);
            if !includes.contains(&resolved) {
                includes.push(resolved);
            }
        }
        for entry in &native.lib_dirs {
            let resolved = root.join(entry);
            if !lib_dirs.contains(&resolved) {
                lib_dirs.push(resolved);
            }
        }
    }
    (includes, lib_dirs)
}

/// Every package's `[native]` table that takes part in this build, beside the
/// package root its relative paths resolve against, in first-seen order.
fn native_tables(sources: &SourceMap) -> Vec<(PathBuf, yashy_manifest::NativeDeps)> {
    let mut tables: Vec<(PathBuf, yashy_manifest::NativeDeps)> = Vec::new();
    let mut roots: std::collections::BTreeMap<PathBuf, Option<yashy_manifest::NativeDeps>> =
        std::collections::BTreeMap::new();
    for index in 0..sources.len() {
        let id = yashy_common::FileId::from_index(index as u32);
        let file = Path::new(sources.path(id));
        let mut dir = file.parent();
        while let Some(current) = dir {
            let root = current.to_path_buf();
            let native = roots
                .entry(root.clone())
                .or_insert_with(
                    || match yashy_manifest::Manifest::load(&root.join("yashy.toml")) {
                        Ok(manifest) => manifest.native,
                        Err(_) => None,
                    },
                )
                .clone();
            if let Some(native) = native {
                if !tables.iter().any(|(seen, _)| *seen == root) {
                    tables.push((root.clone(), native));
                }
            }
            if root.join("yashy.toml").is_file() {
                break;
            }
            dir = current.parent();
        }
    }
    tables
}

/// The linker arguments for every library a package's `[native]` table names.
///
/// A stem (`pq`) is resolved to the first matching file in a declared
/// `lib-dirs` entry — the spellings a GNU linker and an MSVC linker each
/// accept — and falls back to the linker's own search (`-lpq`, or
/// `/DEFAULTLIB:pq.lib` on MSVC). An exact file name or path is passed as
/// written. Resolving against the declared directories is what lets the same
/// manifest name a system library on either platform.
pub fn native_libraries(sources: &SourceMap, target: &str, lib_dirs: &[PathBuf]) -> Vec<String> {
    let mut flags: Vec<String> = Vec::new();
    for (_root, native) in native_tables(sources) {
        for name in &native.libs {
            for flag in library_flags(name, lib_dirs, target) {
                if !flags.contains(&flag) {
                    flags.push(flag);
                }
            }
        }
    }
    flags
}

fn library_flags(name: &str, lib_dirs: &[PathBuf], target: &str) -> Vec<String> {
    let path = Path::new(name);
    if path.is_absolute() || name.contains('/') || name.contains('\\') {
        return vec![display(path)];
    }
    let msvc = target.contains("msvc");
    let candidates: Vec<PathBuf> = if msvc {
        vec![
            PathBuf::from(format!("{name}.lib")),
            PathBuf::from(format!("lib{name}.lib")),
        ]
    } else {
        // Import libraries win over a static archive of the same name: a
        // Windows install that ships both wants the DLL's import library, and
        // on Unix the shared object is the library the program was built
        // against. A static-only install still resolves through `.a`.
        vec![
            PathBuf::from(format!("lib{name}.dll.a")),
            PathBuf::from(format!("lib{name}.so")),
            PathBuf::from(format!("lib{name}.lib")),
            PathBuf::from(format!("{name}.lib")),
            PathBuf::from(format!("lib{name}.a")),
        ]
    };
    for dir in lib_dirs {
        for candidate in &candidates {
            let full = dir.join(candidate);
            if full.is_file() {
                return vec![display(&full)];
            }
        }
    }
    if msvc {
        vec![format!("-Wl,/DEFAULTLIB:{name}.lib")]
    } else {
        vec![format!("-l{name}")]
    }
}

/// The libraries a platform needs whether or not a program names them.
///
/// On Linux a link pulls in libm for a program that calls `sqrt` and the
/// thread runtime for one that does not use threads at all; naming them costs
/// nothing when unused. On Windows the CRT is linked by default, but the
/// runtime's socket unit needs Winsock, so `ws2_32` is named explicitly.
/// Every flag here is deduplicated against [`link_directives`], so `link "m"`
/// does not produce `-lm -lm`.
/// `cfg!(windows)` becomes a question about `target`: a Linux build cross
/// compiled from Windows still needs the ELF defaults, and asking the host
/// would link it against the wrong ones.
pub fn platform_library_flags(target: &str) -> Vec<&'static str> {
    if target.contains("windows") {
        // `net.c`'s Winsock calls live in `ws2_32`, and `platform.c`'s
        // `BCryptGenRandom` lives in `bcrypt`. It is always linked on
        // Windows because every Yashy program links the runtime; naming an
        // unused system library costs nothing and keeps the runtime's object
        // files interchangeable.
        vec!["-lws2_32", "-lbcrypt"]
    } else {
        vec!["-lpthread", "-ldl", "-lm"]
    }
}

/// The library named by a linker's "cannot find" message, if this output
/// contains one.
///
/// The three spellings are GNU `ld` (`cannot find -lfoo`), LLD/Clang
/// (`unable to find library -lfoo`) and Apple's `ld`
/// (`library not found for -lfoo`), which are the linkers a Yashy build can
/// reach on a supported host. Naming the library turns "linking failed" into a
/// message that says which `link` directive to fix or install.
fn missing_library(stderr: &str) -> Option<String> {
    const MARKERS: [&str; 3] = [
        "unable to find library -l",
        "cannot find -l",
        "library not found for -l",
    ];
    for line in stderr.lines() {
        for marker in MARKERS {
            let Some(index) = line.find(marker) else {
                continue;
            };
            let rest = line.get(index + marker.len()..).unwrap_or("");
            let name: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '+'))
                .collect();
            if !name.is_empty() {
                return Some(name);
            }
        }
    }
    None
}

/// Compile `source` to a native executable at `out`.
///
/// `entry_name` is the path reported in diagnostics and in the IR's
/// `source_filename`; it is what the user typed, not a canonicalised path.
///
/// `options` carries the three choices a caller makes about the result — the
/// optimization level, the instruction set, and whether floating-point
/// contraction is allowed. See [`BuildOptions`] for what each one means and why
/// all three default to the conservative, portable, exact-semantics setting.
///
/// Every diagnostic refers to file id **zero** of a fresh [`SourceMap`], which
/// is `entry_name`'s text. A caller that wants to render them builds its own
/// map by adding the same source first. This function does **not** resolve
/// imports: it is the one-file convenience, and a program that imports another
/// file should go through [`load_and_check`] and [`compile_hir`], the way the
/// CLI does.
///
/// Returns `Err` with every diagnostic of the first failing stage; on success,
/// `Ok(())` and no output at all (the caller decides what to print).
pub fn compile_to_binary(
    source: &str,
    entry_name: &str,
    out: &Path,
    toolchain: &Toolchain,
    options: BuildOptions,
) -> Result<(), Vec<Diagnostic>> {
    let mut sources = SourceMap::new();
    let file = sources.add_file(entry_name, source.to_string());

    let tokens = Lexer::with_file(source, file).tokenize()?;
    let mut parser = Parser::new(tokens.clone(), &sources, file);
    let program = parser.parse_program()?;
    let (expanded, _map) = expand_tokens(&program.items, &sources, file, &tokens);
    let tokens = match expanded {
        Ok(tokens) => tokens,
        Err(diagnostic) => return Err(vec![diagnostic]),
    };
    let mut program = Parser::new(tokens, &sources, file).parse_program()?;
    // The one-file path filters `cfg` too, or a single-file build would be the
    // one place a platform branch is resolved on the wrong platform.
    let set = crate::cfg::CfgSet::for_target(options.target, options.release)
        .with_features(&options.features)
        .with_edition(options.edition.as_deref().unwrap_or("2021"));
    let cfg_diagnostics = crate::cfg::filter(&mut program, &set, file);
    if !cfg_diagnostics.is_empty() {
        return Err(cfg_diagnostics);
    }
    let hir = check_program_with(
        &program,
        &sources,
        file,
        CheckOptions {
            release: options.release,
        },
    )?;

    compile_hir(
        &sources,
        &hir,
        entry_name,
        out,
        toolchain,
        options,
        &yashy_common::ProofFacts::empty(),
    )
}

/// Load the entry point and its imports, then type-check the whole graph.
///
/// `sources` is filled with one file per module as the loader reads them. The
/// caller keeps it: every diagnostic names the module it belongs to, so
/// rendering needs the same map, not a new one built from the entry's text.
///
/// The entry point is file id zero. The returned [`HirProgram`] holds every
/// module's items in dependency order with the entry point last, which is the
/// order code generation emits them in.
pub fn load_and_check(
    sources: &mut SourceMap,
    entry_path: &Path,
    entry_source: String,
    release: bool,
    jobs: usize,
) -> Result<HirProgram, Vec<Diagnostic>> {
    let mut timings = Vec::new();
    load_and_check_timed(
        sources,
        entry_path,
        entry_source,
        release,
        host_target_triple(),
        jobs,
        &mut timings,
    )
}

/// [`load_and_check`], recording how long loading and checking took.
///
/// The two stages are timed apart because they answer different questions
/// about a slow build: loading is I/O and parsing, checking is the type system.
/// A row is pushed even when the stage fails, because "slow *and* broken" is
/// exactly when the number is wanted.
pub fn load_and_check_timed(
    sources: &mut SourceMap,
    entry_path: &Path,
    entry_source: String,
    release: bool,
    target: &'static str,
    jobs: usize,
    timings: &mut Vec<TimingRow>,
) -> Result<HirProgram, Vec<Diagnostic>> {
    load_and_check_exports_timed(
        sources,
        entry_path,
        entry_source,
        release,
        target,
        jobs,
        timings,
    )
    .map(|(hir, _exports)| hir)
}

/// [`load_and_check_timed`], also returning the name-to-exports table the
/// warning pass needs.
///
/// Only the warning pass reads it, and only `check` and `verify` run the
/// warning pass, so a caller that just wants to build asks for the HIR alone.
///
/// `jobs` controls how many threads parse modules in parallel: `0` means
/// `available_parallelism()`, `1` means serial parsing.
pub fn load_and_check_exports_timed(
    sources: &mut SourceMap,
    entry_path: &Path,
    entry_source: String,
    release: bool,
    target: &'static str,
    jobs: usize,
    timings: &mut Vec<TimingRow>,
) -> Result<(HirProgram, modules::Exports), Vec<Diagnostic>> {
    load_and_check_exports_timed_with_features(
        sources,
        entry_path,
        entry_source,
        release,
        target,
        jobs,
        &std::collections::BTreeSet::new(),
        "2021",
        timings,
    )
}

/// [`load_and_check_exports_timed`] with the selected package features.
///
/// A feature is a `feature:<name>` `cfg` key, so `--features tls` decides
/// whether an item guarded by `cfg(feature:tls)` exists at all. The selection
/// comes from the manifest (`features::select`), and every path that read one —
/// `build`, `run`, `check`, `verify` — passes it here. The plain entry point
/// keeps the empty set, which is right for a caller with no manifest (the
/// language server, `doc`, `index`).
#[allow(clippy::too_many_arguments)]
pub fn load_and_check_exports_timed_with_features(
    sources: &mut SourceMap,
    entry_path: &Path,
    entry_source: String,
    release: bool,
    target: &'static str,
    jobs: usize,
    features: &std::collections::BTreeSet<String>,
    edition: &str,
    timings: &mut Vec<TimingRow>,
) -> Result<(HirProgram, modules::Exports), Vec<Diagnostic>> {
    let module_sources = timed(timings, "load", || {
        modules::load_sources(sources, entry_path, entry_source)
    })?;

    // The stdlib is not ambient, so this is zero for a program that imports
    // none of it. Reporting the count makes the claim checkable without
    // inferring it from a thread count.
    timings.push(TimingRow::StdlibModules {
        count: modules::stdlib_module_count(&module_sources),
    });

    // How many threads to parse on. `--jobs 0` means "all available".
    let requested = if jobs == 0 {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
    } else {
        jobs
    }
    .max(1);

    // Spawning a worker per file would be one thread per module; a bounded
    // pool of `requested` threads pulling from a shared index keeps the thread
    // count at what the user asked for and still hands every file to some
    // worker. A single file is parsed on the calling thread.
    let threads = requested.min(module_sources.len()).max(1);
    timings.push(TimingRow::FrontendThreads { threads });

    // Parsing is read-only: each worker borrows its module's tokens and the
    // shared source map, and writes nothing. Per-index results come back to
    // this thread and are merged in module order, so the output is decided by
    // the merge rather than by which worker finished first.
    let texts: &SourceMap = sources;
    let parse_results: Vec<Result<modules::Module, Vec<Diagnostic>>> = if threads <= 1 {
        module_sources
            .iter()
            .map(|source| source.parse(texts))
            .collect()
    } else {
        let next = AtomicUsize::new(0);
        let mut indexed: Vec<(usize, Result<modules::Module, Vec<Diagnostic>>)> =
            std::thread::scope(|scope| {
                let mut handles = Vec::with_capacity(threads);
                for _ in 0..threads {
                    let next = &next;
                    let sources = &module_sources;
                    handles.push(scope.spawn(move || {
                        let mut mine = Vec::new();
                        loop {
                            let index = next.fetch_add(1, Ordering::Relaxed);
                            let Some(source) = sources.get(index) else {
                                break;
                            };
                            mine.push((index, source.parse(texts)));
                        }
                        mine
                    }));
                }
                let mut merged = Vec::with_capacity(module_sources.len());
                for handle in handles {
                    merged.extend(handle.join().unwrap());
                }
                merged
            });
        indexed.sort_by_key(|(index, _)| *index);
        indexed.into_iter().map(|(_, result)| result).collect()
    };

    // When several files fail to parse, report the first one discovery reached:
    // discovery is depth-first, so that is the file the serial loader stopped
    // at. Errors inside that file stay in the parser's order -- the order the
    // serial loader printed them in.
    let mut modules: Vec<modules::Module> = Vec::with_capacity(module_sources.len());
    let mut first_failure: Option<(u32, Vec<Diagnostic>)> = None;
    for (i, result) in parse_results.into_iter().enumerate() {
        match result {
            Ok(module) => modules.push(module),
            Err(errors) => {
                let order = module_sources[i].order;
                if first_failure
                    .as_ref()
                    .map_or(true, |(seen, _)| order < *seen)
                {
                    first_failure = Some((order, errors));
                }
            }
        }
    }
    if let Some((_, diagnostics)) = first_failure {
        return Err(diagnostics);
    }

    // Expansion is the pipeline stage before checking: every module's
    // declarations are read first, then its token stream is expanded and
    // re-parsed, so the checker and verifier only ever see ordinary syntax.
    let mut expansion_maps: Vec<(FileId, yashy_expand::ExpansionMap)> = Vec::new();
    for (index, module) in modules.iter_mut().enumerate() {
        let tokens = &module_sources[index].tokens;
        let (expanded, map) = expand_tokens(&module.program.items, sources, module.file, tokens);
        let tokens = match expanded {
            Ok(tokens) => tokens,
            Err(diagnostic) => return Err(vec![diagnostic]),
        };
        expansion_maps.push((module.file, map));
        let program = Parser::new(tokens, sources, module.file)
            .parse_program()
            .map_err(|mut diagnostics| {
                for (file, map) in &expansion_maps {
                    map.annotate(sources, *file, &mut diagnostics);
                }
                diagnostics
            })?;
        module.program = program;
    }

    // `cfg` is decided here, between parsing and resolution: a disabled item,
    // statement or field is removed from the AST, so the checker never sees the
    // names inside it. That is what makes `cfg(windows) { win32_call() }` legal
    // on Linux, and it is why this runs before `exports` and the database.
    let cfg = crate::cfg::CfgSet::for_target(target, release)
        .with_features(features)
        .with_edition(edition);
    let mut cfg_diagnostics = Vec::new();
    for module in modules.iter_mut() {
        cfg_diagnostics.extend(crate::cfg::filter(&mut module.program, &cfg, module.file));
    }
    if !cfg_diagnostics.is_empty() {
        return Err(cfg_diagnostics);
    }

    let exports = modules::exports(&modules);
    // Every stage after the loader goes through the query database: it owns the
    // checked world, and a second caller in the same process (a test suite, a
    // language server) gets a memo hit instead of a second whole-program check.
    // The parsed modules are adopted by the database rather than re-parsed.
    let (hir, stats) = match timed(timings, "check", || {
        // The loader's order is dependency-first with the entry point last;
        // registration is by file id so the database's source map lines up with
        // the caller's.
        let order: Vec<FileId> = modules.iter().map(|module| module.file).collect();
        let mut ordered: Vec<modules::Module> = modules.into_iter().collect();
        ordered.sort_by_key(|module| module.file.index());
        let entry = ordered
            .iter()
            .find(|module| module.name.is_none())
            .or_else(|| ordered.last())
            .map(|module| module.file);
        let mut db = yashy_query::Db::new();
        for module in ordered {
            let text = sources.file(module.file).to_string();
            db.add_parsed(
                module.file,
                module.path.to_string_lossy(),
                module.name,
                text,
                module.program,
            );
        }
        db.set_module_order(order);
        let Some(entry) = entry else {
            return Err(vec![Diagnostic::new(
                Severity::Error,
                FileId::from_index(0),
                Span::new(0, 0),
                "the program has no entry module",
            )]);
        };
        db.set_entry(entry);
        db.set_release(release);
        let checked = db.check(entry)?;
        let hir = (*checked.program).clone();
        Ok((hir, db.stats()))
    }) {
        Ok(outcome) => outcome,
        Err(mut diagnostics) => {
            for (file, map) in &expansion_maps {
                map.annotate(sources, *file, &mut diagnostics);
            }
            return Err(diagnostics);
        }
    };
    if stats.hits + stats.misses > 0 {
        timings.push(TimingRow::Query(stats));
    }
    if hir.instantiations > 0 {
        timings.push(TimingRow::Instantiations {
            count: hir.instantiations,
        });
    }
    let tasks = if hir.uses_async { task_count(&hir) } else { 0 };
    if tasks > 0 {
        timings.push(TimingRow::Tasks { count: tasks });
    }
    Ok((hir, exports))
}

/// Load, check, then verify: the pipeline every build goes through.
///
/// The two stages are separate because they answer different questions. The
/// checker asks whether the program is *well-typed*; the verifier asks whether
/// it is *sound* -- whether every linear value has an owner and, later, whether
/// every contract holds. A program that fails the first has no typed HIR for
/// the second to read, which is why `Err` carries check diagnostics alone.
///
/// On success the caller gets both the HIR and the report. The report is not an
/// error channel: a verifier diagnostic may be a warning, and the caller decides
/// whether to build. An `Err` is always fatal.
pub fn check_and_verify(
    sources: &mut SourceMap,
    entry_path: &Path,
    entry_source: String,
    release: bool,
    options: &VerifyOptions,
    jobs: usize,
) -> Result<(HirProgram, VerifyReport), Vec<Diagnostic>> {
    let mut timings = Vec::new();
    check_and_verify_timed(
        sources,
        entry_path,
        entry_source,
        release,
        host_target_triple(),
        options,
        jobs,
        &mut timings,
    )
}

/// [`check_and_verify`], recording the load, check and verify phases.
pub fn check_and_verify_timed(
    sources: &mut SourceMap,
    entry_path: &Path,
    entry_source: String,
    release: bool,
    target: &'static str,
    options: &VerifyOptions,
    jobs: usize,
    timings: &mut Vec<TimingRow>,
) -> Result<(HirProgram, VerifyReport), Vec<Diagnostic>> {
    check_and_verify_timed_with_features(
        sources,
        entry_path,
        entry_source,
        release,
        target,
        options,
        jobs,
        &std::collections::BTreeSet::new(),
        "2021",
        timings,
    )
}

/// [`check_and_verify_timed`] with the selected package features, so the build
/// that reaches the verifier is the one the `cfg` filter produced.
#[allow(clippy::too_many_arguments)]
pub fn check_and_verify_timed_with_features(
    sources: &mut SourceMap,
    entry_path: &Path,
    entry_source: String,
    release: bool,
    target: &'static str,
    options: &VerifyOptions,
    jobs: usize,
    features: &std::collections::BTreeSet<String>,
    edition: &str,
    timings: &mut Vec<TimingRow>,
) -> Result<(HirProgram, VerifyReport), Vec<Diagnostic>> {
    let (hir, exports) = load_and_check_exports_timed_with_features(
        sources,
        entry_path,
        entry_source,
        release,
        target,
        jobs,
        features,
        edition,
        timings,
    )?;
    // Warnings run after the checker and before the verifier. They are
    // collected into the same diagnostic bag as the verifier's output, so
    // `yashyc check` (which never reaches here) does not see them and
    // `yashyc verify` sees both. A warning is not a soundness failure: it
    // does not change the exit code unless `--deny warnings` is set, which
    // the driver applies after collection.
    let mut warnings = Vec::new();
    timed(timings, "warnings", || {
        yashy_verify::pass::warnings::check(&hir, &exports, &mut warnings);
    });
    let mut report = timed(timings, "verify", || verify(&hir, options));
    // One mistake, one diagnostic: a warning about a declaration an error
    // already rejected is the same fact said twice. `let buf = alloc(16);`
    // that is never freed is a leak, and saying `buf` is never read as well
    // describes the same line from the other side. The spans are the
    // declaration's, so they match exactly.
    warnings.retain(|warning| {
        !report.diagnostics.iter().any(|error| {
            error.is_error() && error.file == warning.file && error.span == warning.span
        })
    });
    // Join the warning diagnostics into the report's bag so they travel
    // with the verifier's output and are rendered by the same code path.
    report.diagnostics.splice(0..0, warnings);
    Ok((hir, report))
}

/// Emit and link an already-checked program.
///
/// This is the half of the pipeline that needs an LLVM toolchain. Everything
/// above it is pure Rust, which is what lets `yashyc check` and `--emit-ir` run
/// on a machine that cannot produce a binary.
pub fn compile_hir(
    sources: &SourceMap,
    hir: &HirProgram,
    entry_name: &str,
    out: &Path,
    toolchain: &Toolchain,
    options: BuildOptions,
    facts: &yashy_common::ProofFacts,
) -> Result<(), Vec<Diagnostic>> {
    let mut timings = Vec::new();
    compile_hir_timed(
        sources,
        hir,
        entry_name,
        out,
        toolchain,
        options,
        facts,
        &mut timings,
    )
}

/// [`compile_hir`], recording the emit and link phases.
///
/// `link` covers the whole `clang` invocation -- compiling the runtime, the IR
/// and the link -- because that is one process and the user waits on it once.
pub fn compile_hir_timed(
    sources: &SourceMap,
    hir: &HirProgram,
    entry_name: &str,
    out: &Path,
    toolchain: &Toolchain,
    options: BuildOptions,
    facts: &yashy_common::ProofFacts,
    timings: &mut Vec<TimingRow>,
) -> Result<(), Vec<Diagnostic>> {
    // An executable needs an entry point. A library target does not: its
    // `pub fn`s are the surface, and forcing a `main` would make a C consumer
    // link one it never calls.
    if !(options.shared || options.static_library) {
        if let Err(diagnostic) = check_main_exists(&hir.items) {
            return Err(vec![diagnostic]);
        }
    }

    // The IR for a program is a pure function of its sources, the codegen
    // options, the compiler and the stdlib: if all of those are the same, the
    // bytes are the same. The cache is consulted before `emit` and never
    // before `check` -- a cached binary still passed the type checker and the
    // verifier on this run, which is what keeps a stale entry from ever
    // licensing an unsound build.
    let cache = if options.ir_cache {
        ir_cache_store()
    } else {
        None
    };
    let key = cache.as_ref().map(|_| {
        ir_cache_key_with_inputs(sources, entry_name, &options, &link_inputs(hir, sources))
    });

    // The build is split into one unit per source file only where every step
    // can keep the split: ThinLTO wants bitcode from the whole program, a
    // profile-guided build re-runs the compiler with a different
    // instrumentation per pass, and the debug pass annotates one text at a
    // time. A one-file program has nothing to split, so it keeps the
    // whole-program path and its IR stays byte-identical to `--emit-ir`'s.
    let units = if per_module_build(&options, sources.len()) {
        emission_units(sources)
    } else {
        Vec::new()
    };
    let codegen_options = CodegenOptions {
        capabilities: options.capabilities.clone(),
        fp_contract: options.fast_math,
        escape: options.escape,
        facts: options.facts,
        bounds: options.bounds,
        intern: options.intern,
        async_: options.async_,
        internal_functions: !(options.shared || options.static_library)
            && !options.debug_info
            && !per_module_build(&options, sources.len()),
        target: options.target,
    };

    let cached_units = match (&cache, &key) {
        (Some(store), Some(key)) => store
            .get(key)
            .and_then(|path| fs::read(path).ok())
            .and_then(|bytes| decode_units(&bytes)),
        _ => None,
    };
    // Read-through: a local miss asks the remote (when one was named),
    // the fetched bytes are verified inside `Remote::fetch` and seeded
    // into the local store, and anything that does not decode as this
    // program's units falls through to the ordinary local build below.
    let remote = options
        .cache_remote
        .as_deref()
        .and_then(yashy_cache::remote::Remote::new);
    let cached_units = match cached_units {
        Some(units) => Some(units),
        None => match (&cache, &key, &remote) {
            (Some(store), Some(key), Some(remote)) => remote.fetch(key).and_then(|bytes| {
                let _ = store.put(key, &bytes);
                decode_units(&bytes)
            }),
            _ => None,
        },
    };
    let expected = units.len().max(1);
    let (ir_texts, hit) = match cached_units {
        Some(texts) if texts.len() == expected => {
            // Keep the row shape a build without a cache has: `emit` is a
            // phase, and it took no time because nothing was emitted.
            timings.push(TimingRow::Phase {
                phase: "emit",
                ms: 0,
            });
            (texts, true)
        }
        _ => {
            let texts = timed(timings, "emit", || {
                if units.is_empty() {
                    let mut text = if options.debug_info {
                        emit_program_with_debug(hir, entry_name, codegen_options, facts)
                    } else {
                        emit_program(hir, entry_name, codegen_options, facts)
                    };
                    if options.debug_info {
                        text = crate::debug_info::annotate(&text, hir, sources);
                    }
                    vec![text]
                } else {
                    in_parallel(units.len(), options.jobs, |index| {
                        yashy_codegen::emit_unit(hir, &units, index, codegen_options.clone(), facts)
                    })
                }
            });
            if let (Some(store), Some(key)) = (&cache, &key) {
                // A cache that cannot be written is a lost optimization, not
                // a build failure. The same bytes go to the remote when one
                // was named, so the next machine's miss becomes a hit.
                let encoded = encode_units(&texts);
                let _ = store.put(key, &encoded);
                if let Some(remote) = &remote {
                    let _ = remote.store(key, &encoded);
                }
            }
            (texts, false)
        }
    };
    if cache.is_some() {
        timings.push(TimingRow::IrCache { hit });
    }
    if options.escape {
        let (stack, arena) = promotion_counts(hir, facts);
        timings.push(TimingRow::Promotion { stack, arena });
    }

    // The IR next to the output is a debugging aid, not a temporary: when a
    // program misbehaves, "what did we actually hand to LLVM?" is the first
    // question, and it should not require re-running with a flag. A split
    // build writes one file per unit, named after the unit's index, because
    // those are the texts the linker sees; a whole-program build keeps the
    // single `<output>.ll` it always wrote.
    let ir_paths = unit_ir_paths(out, ir_texts.len());
    for (path, text) in ir_paths.iter().zip(&ir_texts) {
        write_or_report(path, text.as_bytes(), entry_name)?;
    }

    // A no-change build needs neither LLVM nor a link: the key names every
    // input, so a stored binary is the exact output this run would produce.
    // This runs after the IR artifact is written so `--emit-ir` and the cache
    // tests still see the `.ll` file on a binary-cache hit. `--runtime-source`
    // is a different link and deliberately bypasses the binary cache, so the
    // development path really is the path it names. `--emit-object` bypasses
    // it too: the objects are the asked-for output, and a cache hit would
    // return the binary without writing them.
    if !options.runtime_source && options.emit_objects_to.is_none() {
        if let (Some(store), Some(key)) = (&cache, &key) {
            if let Some(cached_binary) = store.get_binary(key) {
                if let Some(parent) = out.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                if fs::copy(&cached_binary, out).is_ok() {
                    timings.push(TimingRow::Phase {
                        phase: "link",
                        ms: 0,
                    });
                    timings.push(TimingRow::IrCache { hit });
                    return Ok(());
                }
            }
        }
    }

    let work_dir = out.parent().unwrap_or_else(|| Path::new(".")).to_path_buf();
    let runtime_dir = work_dir.join(format!(
        "{}.yashy",
        out.file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "out".to_string())
    ));
    let runtime_source = runtime_dir.join(RUNTIME_SOURCE_NAME);
    let hashmap_source = runtime_dir.join(HASHMAP_SOURCE_NAME);
    let alloc_source = runtime_dir.join(ALLOC_INTERFACE_SOURCE_NAME);
    let executor_source = runtime_dir.join(EXECUTOR_SOURCE_NAME);
    let net_source = runtime_dir.join(NET_SOURCE_NAME);
    let platform_source = runtime_dir.join(PLATFORM_SOURCE_NAME);
    let sched_source = runtime_dir.join(SCHED_SOURCE_NAME);
    let startup_source = runtime_dir.join(STARTUP_SOURCE_NAME);
    ensure_dir(&runtime_dir, entry_name)?;
    write_or_report(&runtime_source, RUNTIME_C_SOURCE.as_bytes(), entry_name)?;
    write_or_report(&hashmap_source, HASHMAP_C_SOURCE.as_bytes(), entry_name)?;
    write_or_report(
        &alloc_source,
        ALLOC_INTERFACE_C_SOURCE.as_bytes(),
        entry_name,
    )?;
    write_or_report(&executor_source, EXECUTOR_C_SOURCE.as_bytes(), entry_name)?;
    write_or_report(&net_source, NET_C_SOURCE.as_bytes(), entry_name)?;
    write_or_report(&platform_source, PLATFORM_C_SOURCE.as_bytes(), entry_name)?;
    write_or_report(&sched_source, SCHED_C_SOURCE.as_bytes(), entry_name)?;
    write_or_report(&startup_source, STARTUP_C_SOURCE.as_bytes(), entry_name)?;
    write_or_report(
        &runtime_dir.join(RUNTIME_HEADER_NAME),
        RUNTIME_HEADER.as_bytes(),
        entry_name,
    )?;
    write_or_report(
        &runtime_dir.join(SCHED_HEADER_NAME),
        SCHED_HEADER.as_bytes(),
        entry_name,
    )?;
    // `runtime.c` includes the Unicode tables at `src/grapheme_data.h`, so the
    // directory the include names has to exist beside the sources. Skipping
    // this only shows up when the runtime cache misses, which is why it hid
    // behind a warm cache.
    let grapheme_path = runtime_dir.join(GRAPHEME_DATA_HEADER_PATH);
    if let Some(parent) = grapheme_path.parent() {
        ensure_dir(parent, entry_name)?;
    }
    write_or_report(&grapheme_path, GRAPHEME_DATA_HEADER.as_bytes(), entry_name)?;
    // The case-fold/width tables travel beside the runtime sources for the
    // same reason: `runtime.c` includes them at `src/unicode_data.h`.
    let unicode_path = runtime_dir.join(UNICODE_DATA_HEADER_PATH);
    if let Some(parent) = unicode_path.parent() {
        ensure_dir(parent, entry_name)?;
    }
    write_or_report(&unicode_path, UNICODE_DATA_HEADER.as_bytes(), entry_name)?;
    // `platform.c` includes the time-zone table at `src/zone_data.h`; it has to
    // travel with the runtime sources for the same reason as the Unicode data.
    let zone_path = runtime_dir.join(ZONE_DATA_HEADER_PATH);
    if let Some(parent) = zone_path.parent() {
        ensure_dir(parent, entry_name)?;
    }
    write_or_report(&zone_path, ZONE_DATA_HEADER.as_bytes(), entry_name)?;
    // `platform.c` is written at the runtime root and includes the header by
    // its short name, so it needs a copy there as well as under `src/`.
    write_or_report(
        &runtime_dir.join("zone_data.h"),
        ZONE_DATA_HEADER.as_bytes(),
        entry_name,
    )?;

    let target = options.target;

    // IR text + runtime -> executable, in **one** `clang` invocation.
    //
    // The obvious shape is two — `clang -c` the IR to an object, then link that
    // object with the runtime — and that is what this used to do. Two
    // invocations pay `clang`'s process start-up twice and write an intermediate
    // object that nothing reads, and the merged form is measurably faster for
    // byte-identical output: on the `fib` program, 15 interleaved runs put the
    // two-invocation shape at a 267 ms minimum and a 292 ms median, and the
    // merged one at 252 ms and 266 ms. See `docs/performance-improvements.md`.
    //
    // The optimization flag goes here, and again wherever the runtime C source
    // is compiled, so the program and its runtime are optimized alike. Without
    // it the runtime would stay at `-O0` while the program it is linked into
    // was optimized, which is the kind of asymmetry that shows up later as a
    // mystery in a profile.
    //
    // The machine flag is deliberately not applied to the runtime. The runtime
    // is a handful of `printf` wrappers called once at the end of a program, so
    // what `-march=native` or `-march=x86-64-v3` buys it is unmeasurable, while
    // keeping it on the baseline is worth something real: one cached runtime
    // object serves both portable and un-conserved builds, so choosing a target
    // does not throw the cache away, and a cache shared between machines never
    // hands one machine another machine's instructions. That is why the machine
    // flag reaches the compiler only when a cached object is available; on the
    // fallback path, where there is no cache to keep portable, the runtime is
    // compiled by this same invocation and takes the flag with it.
    // ThinLTO is the release link: one unit means the runtime's hot paths can
    // be inlined into the program that calls them. It also means the cached
    // native runtime objects cannot be reused -- ThinLTO wants bitcode from
    // every translation unit -- so the C sources travel with this invocation.
    let lto = options.lto;
    timings.push(TimingRow::Lto {
        mode: if lto { "thin" } else { "off" },
    });
    // The epoch is read once, so every invocation of the toolchain in this
    // build stamps the same instant, and the flags are the same for the
    // runtime objects and for the link.
    let epoch = if options.reproducible {
        Some(reproducible_epoch())
    } else {
        None
    };
    let extra_flags = reproducibility_flags(&options, target);
    // A shared library needs position-independent code; a static archive does
    // too, because the C consumer may put it inside one. PIC is a compile-time
    // property of the objects, so it has to be decided here, not at link time.
    let pic = options.shared || options.static_library;
    // The runtime comes from the archive the compiler was built with, unless
    // this build needs the C sources. The sources are still the honest fallback
    // for a cross target whose archive this compiler does not carry, a shared
    // library (the embedded objects are not position independent), a static
    // archive (an archiver needs objects, not a nested archive), ThinLTO (it
    // wants bitcode from every unit) and an instrumented differential corpus
    // (the embedded runtime was not instrumented).
    let instrumented = std::env::var("YASHY_SANITIZE").ok().is_some()
        || std::env::var("YASHY_COVERAGE").ok().as_deref() == Some("1");
    let must_compile_runtime = lto || options.shared || options.static_library || instrumented;
    let runtime_objects: Option<Vec<PathBuf>> = if must_compile_runtime {
        None
    } else {
        let archive = if options.runtime_source {
            None
        } else {
            bundled_runtime_archive(&target)
        };
        match archive {
            Some(archive) => Some(vec![archive]),
            None => runtime_cache_dir().and_then(|cache_dir| {
                let key = runtime_cache_key(&toolchain.llc, target, options.opt, pic);
                let mut flags = extra_flags.clone();
                if pic && !target.contains("msvc") {
                    flags.push("-fPIC".to_string());
                }
                let mut objects = Vec::with_capacity(RUNTIME_SOURCE_NAMES.len());
                for (source, stem) in [
                    (&runtime_source, "runtime"),
                    (&hashmap_source, "hashmap"),
                    (&alloc_source, "alloc"),
                    (&executor_source, "executor"),
                    (&net_source, "net"),
                    (&platform_source, "platform"),
                    (&sched_source, "sched"),
                    (&startup_source, "startup"),
                ] {
                    objects.push(cached_runtime_object(
                        &cache_dir,
                        source,
                        stem,
                        &runtime_dir,
                        key,
                        target,
                        options.opt,
                        toolchain,
                        &flags,
                        epoch.as_deref(),
                    )?);
                }
                Some(objects)
            }),
        }
    };

    // The objects the link consumes. A split build turns each unit into one
    // cached object keyed by the unit's own IR text, so a build that changed
    // one file reuses every other file's object. Any failure on that path —
    // no cache directory, a toolchain that will not compile one unit — falls
    // back to handing the `.ll` files to the link, which is the whole-program
    // behaviour and just as correct.
    let mut native_inputs = ir_paths.clone();
    if !units.is_empty() {
        if let Some(objects) = compile_units(
            &ir_paths,
            &ir_texts,
            &options,
            &target,
            toolchain,
            epoch.as_deref(),
            timings,
        ) {
            native_inputs = objects;
        }
    }
    if let Some(dir) = &options.emit_objects_to {
        emit_objects_to(
            toolchain,
            &native_inputs,
            dir,
            &target,
            &options,
            epoch.as_deref(),
            entry_name,
        )?;
    }

    // A static archive is the third emit kind: no linker, no entry point, just
    // the objects an embedding program links. It is built from the same objects
    // the executable would use, plus the runtime, so one file is the whole
    // dependency.
    if options.static_library {
        let runtime_sources = [
            runtime_source.as_path(),
            hashmap_source.as_path(),
            alloc_source.as_path(),
            executor_source.as_path(),
            net_source.as_path(),
            platform_source.as_path(),
            sched_source.as_path(),
            startup_source.as_path(),
        ];
        archive_static_library(
            toolchain,
            &native_inputs,
            runtime_objects.as_deref(),
            &runtime_sources,
            &runtime_dir,
            entry_name,
            &target,
            &options,
            out,
            epoch.as_deref(),
            timings,
        )?;
        return Ok(());
    }

    if options.linker == LinkerChoice::Lld {
        if options.pgo || options.shared || instrumented {
            return Err(vec![toolchain_diagnostic(
                entry_name,
                "`--linker=lld` does not support PGO, shared-library or instrumented \
                 (sanitizer/coverage) builds; use the default clang link"
                    .to_string(),
            )]);
        }
        direct_lld_link(
            toolchain,
            sources,
            hir,
            &options,
            target,
            &native_inputs,
            runtime_objects.as_deref(),
            &runtime_dir,
            out,
            entry_name,
            epoch.as_deref(),
            timings,
        )?;
        if !options.runtime_source {
            if let (Some(store), Some(key)) = (&cache, &key) {
                // A cached binary is only written after the link succeeded,
                // exactly as on the driver path below.
                let _ = store.put_binary(key, out);
            }
        }
        return Ok(());
    }

    let link = |extra: &[String],
                output: &Path,
                what: &str,
                timings: &mut Vec<TimingRow>|
     -> Result<(), Vec<Diagnostic>> {
        let args = link_arguments(
            sources,
            hir,
            options.clone(),
            &target,
            toolchain,
            &native_inputs,
            output,
            runtime_objects.as_deref(),
            &runtime_dir,
            extra,
        );
        if std::env::var("YASHY_DEBUG_LINK").is_ok() {
            eprintln!("LINK: {}", args.join(" "));
        }
        timed(timings, "link", || {
            run_tool(toolchain, &args, entry_name, what, epoch.as_deref())
        })
    };

    if !options.pgo {
        link(&[], out, "compiling the program", timings)?;
        if !options.runtime_source {
            if let (Some(store), Some(key)) = (&cache, &key) {
                // A cached binary is only written after the link succeeded, so a
                // failed build can never poison the cache.
                let _ = store.put_binary(key, out);
            }
        }
        return Ok(());
    }

    // Profile-guided builds are three steps in one function: an instrumented
    // binary, a training run, then the real build with the profile. The
    // instrumented binary is a build artifact, not the output the user asked
    // for, so it lives beside the output and is removed when the run is done.
    let profile_dir = pgo_dir(out);
    ensure_dir(&profile_dir, entry_name)?;
    clear_profiles(&profile_dir, entry_name)?;
    let instrumented = instrumented_output(out);
    let _ = fs::remove_file(&instrumented);
    let generate = vec![format!("-fprofile-generate={}", display(&profile_dir))];
    link(
        &generate,
        &instrumented,
        "compiling an instrumented program",
        timings,
    )?;
    timings.push(TimingRow::Pgo {
        stage: "instrumented",
    });

    run_training_program(&instrumented, entry_name)?;
    timings.push(TimingRow::Pgo { stage: "trained" });

    let profile = merge_profiles(&profile_dir, out, toolchain, entry_name)?;
    let used = vec![format!("-fprofile-use={}", display(&profile))];
    link(&used, out, "compiling with the profile", timings)?;
    timings.push(TimingRow::Pgo { stage: "applied" });
    let _ = fs::remove_file(&instrumented);
    Ok(())
}

/// The link flags `YASHY_SANITIZE=1` adds.
///
/// `-fsanitize=address,undefined` instruments the generated IR in the same
/// link that produces the program, and `-fno-omit-frame-pointer` is what makes
/// a report readable. The runtime objects are prebuilt without
/// instrumentation on purpose: the promotion bugs this corpus hunts live in
/// the generated code, and ASan's allocator interposition still covers the
/// runtime's heap.
fn sanitizer_flags(value: Option<&str>) -> &'static [&'static str] {
    const FLAGS: [&str; 2] = ["-fsanitize=address,undefined", "-fno-omit-frame-pointer"];
    match value {
        Some(value) if !value.is_empty() && value != "0" => &FLAGS,
        _ => &[],
    }
}

/// Link an executable with `ld.lld` directly, no C driver at the link step.
///
/// Objects are produced exactly as the archive path produces them
/// (`compile_object` per `.ll` or C input), then `ld.lld` runs with the
/// sysroot, startup files and library search paths the selected clang
/// reports for this target — the driver answers those queries, so the
/// direct link cannot drift from the toolchain the objects were built
/// for. PIE when the PIC startup variants exist, non-PIE otherwise (the
/// plain `crtbegin.o` relocations refuse a PIE link). MinGW COFF links
/// mirror the line the clang driver itself composes (`-m i386pep`,
/// `crt2.o`/`crtbegin.o`, the mingw library groups, `crtend.o` last).
/// MSVC COFF and Mach-O have no equivalently queryable
/// startup/libpath surface — the Visual Studio and Windows Kit
/// directories, and the macOS SDK selection, are the clang driver's
/// own discovery — so those direct links capture the driver's
/// composed linker line (`clang -###`, which prints without
/// executing) and run it with the found `lld-link` / `ld64.lld`:
/// clang remains the configuration oracle, the C driver still does
/// not link. Anything outside Linux ELF, MinGW COFF, MSVC COFF and
/// Mach-O executables is refused by name before any tool runs.
#[allow(clippy::too_many_arguments)]
fn direct_lld_link(
    toolchain: &Toolchain,
    sources: &SourceMap,
    hir: &HirProgram,
    options: &BuildOptions,
    target: &str,
    native_inputs: &[PathBuf],
    runtime_objects: Option<&[PathBuf]>,
    runtime_dir: &Path,
    out: &Path,
    entry_name: &str,
    epoch: Option<&str>,
    timings: &mut Vec<TimingRow>,
) -> Result<(), Vec<Diagnostic>> {
    enum Family {
        Elf { machine: &'static str, interpreter: &'static str },
        Coff { machine: &'static str },
        Msvc,
        Macho,
    }
    let family = if target.starts_with("x86_64") && target.contains("linux") {
        Family::Elf {
            machine: "elf_x86_64",
            interpreter: "/lib64/ld-linux-x86-64.so.2",
        }
    } else if target.starts_with("aarch64") && target.contains("linux") {
        Family::Elf {
            machine: "elf_aarch64",
            interpreter: "/lib/ld-linux-aarch64.so.1",
        }
    } else if target.starts_with("x86_64") && target.contains("windows-gnu") {
        Family::Coff { machine: "i386pep" }
    } else if target.starts_with("aarch64") && target.contains("windows-gnu") {
        Family::Coff { machine: "arm64pep" }
    } else if target.starts_with("x86_64") && target.contains("windows-msvc") {
        Family::Msvc
    } else if target.starts_with("aarch64") && target.contains("windows-msvc") {
        Family::Msvc
    } else if target.contains("apple-darwin") {
        Family::Macho
    } else {
        return Err(vec![toolchain_diagnostic(
            entry_name,
            format!(
                "`--linker=lld` supports Linux ELF, MinGW COFF, MSVC COFF and Mach-O \
                 executables only; target `{target}` must use the default clang link"
            ),
        )]);
    };
    // The tool differs by family: `ld.lld` (GNU flavor) for ELF and
    // MinGW COFF, `lld-link` (LINK flavor) for MSVC, `ld64.lld`
    // (Darwin flavor) for Mach-O. An `ld.lld` found for a COFF/Mach-O
    // family still works with the `-flavor` prefix in front, which
    // the search reports alongside the path.
    let flavored_tool_error = |tool: &str| {
        vec![toolchain_diagnostic(
            entry_name,
            format!(
                "cannot find `{tool}` for `--linker=lld`: looked beside the selected \
                 clang, on `PATH`, and at $YASHY_LLD; install lld or use the default \
                 clang link"
            ),
        )]
    };
    let (lld, lld_prefix): (PathBuf, Vec<String>) = match &family {
        Family::Msvc => match find_lld_link(toolchain) {
            Some((path, needs_link)) => (
                path,
                if needs_link {
                    vec!["-flavor".to_string(), "link".to_string()]
                } else {
                    Vec::new()
                },
            ),
            None => return Err(flavored_tool_error("lld-link")),
        },
        Family::Macho => match find_ld64_lld(toolchain) {
            Some((path, needs_darwin)) => (
                path,
                if needs_darwin {
                    vec!["-flavor".to_string(), "darwin".to_string()]
                } else {
                    Vec::new()
                },
            ),
            None => return Err(flavored_tool_error("ld64.lld")),
        },
        _ => match find_lld(toolchain) {
            Some(found) => (found, Vec::new()),
            None => return Err(flavored_tool_error("ld.lld")),
        },
    };

    // Objects first: every `.ll` and C input becomes an object with the
    // ordinary compile step; `.o`/`.a` inputs pass through. C inputs are
    // always compiled by clang here (llc cannot spell them).
    let scratch = out
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(".yashy")
        .join(format!("lld-{}", std::process::id()));
    ensure_dir(&scratch, entry_name)?;
    let clang_options = BuildOptions {
        object_emitter: ObjectEmitter::Clang,
        ..options.clone()
    };
    let compile_to = |source: &Path, object: &Path, extra: &[String]| -> Result<(), Vec<Diagnostic>> {
        compile_object(toolchain, source, object, target, &clang_options, epoch, entry_name, extra)
    };
    let mut objects: Vec<PathBuf> = Vec::new();
    for (index, input) in native_inputs.iter().enumerate() {
        if input.extension().and_then(|e| e.to_str()) == Some("ll") {
            let object = scratch.join(format!("unit-{index}.o"));
            compile_to(input, &object, &[])?;
            objects.push(object);
        } else {
            objects.push(input.clone());
        }
    }
    match runtime_objects {
        Some(runtime) => objects.extend(runtime.iter().cloned()),
        None => {
            let include = format!("-I{}", display(runtime_dir));
            for (index, name) in RUNTIME_SOURCE_NAMES.iter().enumerate() {
                let object = scratch.join(format!("runtime-{index}.o"));
                compile_to(&runtime_dir.join(name), &object, &[include.clone()])?;
                objects.push(object);
            }
        }
    }
    let (native_includes, native_lib_dirs) = native_dirs(sources);
    let mut libraries: Vec<String> = Vec::new();
    for input in link_inputs(hir, sources) {
        let path = PathBuf::from(&input);
        match path.extension().and_then(|e| e.to_str()) {
            Some("c" | "cc" | "cpp") => {
                let index = objects.len();
                let object = scratch.join(format!("native-{index}.o"));
                let includes: Vec<String> = native_includes
                    .iter()
                    .map(|dir| format!("-I{}", display(dir)))
                    .collect();
                compile_to(&path, &object, &includes)?;
                objects.push(object);
            }
            _ => objects.push(path),
        }
    }
    libraries.extend(link_directives(hir));
    libraries.extend(native_libraries(sources, target, &native_lib_dirs));
    for flag in platform_library_flags(target) {
        let flag = flag.to_string();
        if !libraries.contains(&flag) {
            libraries.push(flag);
        }
    }
    // Sysroot and startup files, as the selected clang reports them.
    let sysroot = clang_sysroot(toolchain, target);
    let search_dirs = clang_search_dirs(toolchain, target, &sysroot);
    let mut crt = |name: &str| -> Result<PathBuf, Vec<Diagnostic>> {
        // `-print-file-name` answers with a bare name when the file is
        // not where clang looks first (the MinGW startup objects on
        // some clang builds); the reported search directories are the
        // fallback, exactly where the driver would find them.
        clang_print_file(toolchain, target, name)
            .or_else(|| {
                search_dirs
                    .iter()
                    .map(|dir| dir.join(name))
                    .find(|candidate| candidate.is_file())
            })
            .ok_or_else(|| {
                vec![toolchain_diagnostic(
                    entry_name,
                    format!(
                        "the selected clang cannot locate `{name}` for `--linker=lld` \
                     (queried with `--target={target} -print-file-name={name}`)"
                    ),
                )]
            })
    };

    let mut args: Vec<String> = Vec::new();
    match &family {
        Family::Elf {
            machine,
            interpreter,
        } => {
            // The C library is implicit under the clang driver and
            // explicit here: `crt1.o`'s entry calls `__libc_start_main`
            // from nowhere else.
            if !libraries.iter().any(|flag| flag == "-lc") {
                libraries.push("-lc".to_string());
            }
            let pie = clang_print_file(toolchain, target, "crtbeginS.o").is_some()
                && clang_print_file(toolchain, target, "crtendS.o").is_some();
            let begin_name = if pie { "crtbeginS.o" } else { "crtbegin.o" };
            let end_name = if pie { "crtendS.o" } else { "crtend.o" };
            let crt1 = crt("crt1.o")?;
            let crti = crt("crti.o")?;
            let crtbegin = crt(begin_name)?;
            let crtend = crt(end_name)?;
            let crtn = crt("crtn.o")?;
            args.push("-m".to_string());
            args.push(machine.to_string());
            if sysroot != "/" {
                args.push(format!("--sysroot={sysroot}"));
            }
            args.push(format!("-dynamic-linker={interpreter}"));
            args.push("--hash-style=gnu".to_string());
            args.push(if pie { "-pie".to_string() } else { "-no-pie".to_string() });
            args.push(display(&crt1));
            args.push(display(&crti));
            args.push(display(&crtbegin));
            for object in &objects {
                args.push(display(object));
            }
            args.push(display(&crtend));
            args.push(display(&crtn));
            for dir in &search_dirs {
                args.push(format!("-L{}", display(dir)));
            }
            for dir in &native_lib_dirs {
                args.push(format!("-L{}", display(dir)));
            }
            args.extend(libraries.iter().cloned());
        }
        Family::Coff { machine } => {
            // The line the clang driver composes for a MinGW target:
            // crt2/crtbegin first, the mingw library groups after the
            // objects, crtend last. `-Bdynamic` mirrors the driver's
            // own spelling.
            let crt2 = crt("crt2.o")?;
            let crtbegin = crt("crtbegin.o")?;
            let crtend = crt("crtend.o")?;
            args.push("-m".to_string());
            args.push(machine.to_string());
            args.push("-Bdynamic".to_string());
            args.push(display(&crt2));
            args.push(display(&crtbegin));
            for dir in &search_dirs {
                args.push(format!("-L{}", display(dir)));
            }
            for dir in &native_lib_dirs {
                args.push(format!("-L{}", display(dir)));
            }
            for object in &objects {
                args.push(display(object));
            }
            args.extend(libraries.iter().cloned());
            for flag in [
                "-lmingw32",
                "-lgcc",
                "-lgcc_eh",
                "-lmoldname",
                "-lmingwex",
                "-lmsvcrt",
                "-ladvapi32",
                "-lshell32",
                "-luser32",
                "-lkernel32",
                "-lmingw32",
                "-lgcc",
                "-lgcc_eh",
                "-lmoldname",
                "-lmingwex",
                "-lmsvcrt",
                "-lkernel32",
            ] {
                args.push(flag.to_string());
            }
            args.push(display(&crtend));
        }
        Family::Msvc => {
            // The driver's own composed `lld-link` line for these
            // exact objects and this exact output: `-defaultlib` CRT
            // selection, the Visual Studio / Windows Kit libpaths and
            // `-out:` all come from clang's MSVC discovery, which no
            // `-print-*` query exposes. Our libraries join after the
            // objects in LINK-flavor spelling (`-lfoo` -> `foo.lib`,
            // `-Ldir` -> `-libpath:dir`).
            // The driver's line may name `lld-link` itself or, on a
            // host whose clang has no lld beside it, the MSVC
            // `link.exe` — the LINK-flavor arguments are the same
            // either way, and the found `lld-link` runs them.
            let Some(mut driver_args) = clang_driver_link_args(
                toolchain,
                target,
                &objects,
                out,
                &["lld-link", "link"],
            )
            else {
                return Err(vec![toolchain_diagnostic(
                    entry_name,
                    format!(
                        "the selected clang would not name its `lld-link` line for \
                         `--linker=lld` (queried with `--target={target} -###`); use the \
                         default clang link"
                    ),
                )]);
            };
            for dir in &native_lib_dirs {
                driver_args.push(format!("-libpath:{}", display(dir)));
            }
            for flag in &libraries {
                if let Some(lib) = flag.strip_prefix("-Wl,") {
                    // The driver's spelling (`-Wl,/DEFAULTLIB:pq.lib`
                    // from `native_libraries`) in LINK-flavor spelling.
                    driver_args.push(match lib.strip_prefix('/') {
                        Some(rest) => format!("-{rest}"),
                        None => lib.to_string(),
                    });
                } else if let Some(lib) = flag.strip_prefix("-l") {
                    driver_args.push(format!("{lib}.lib"));
                } else if let Some(dir) = flag.strip_prefix("-L") {
                    driver_args.push(format!("-libpath:{dir}"));
                } else {
                    driver_args.push(flag.clone());
                }
            }
            args = driver_args;
        }
        Family::Macho => {
            // The captured Darwin line: `-syslibroot` SDK selection,
            // `-platform_version`, `-arch` and `-lSystem` are the
            // driver's; `ld64.lld` accepts the same flags. The
            // platform flags for other targets name libraries macOS
            // folds into libSystem (`-ldl`, `-lpthread` have no SDK
            // libraries of their own), so they are dropped here and
            // only here; a user's own `-lfoo` directives pass through.
            let Some(mut driver_args) = clang_driver_link_args(
                toolchain,
                target,
                &objects,
                out,
                &["ld64.lld", "ld.lld", "ld"],
            ) else {
                return Err(vec![toolchain_diagnostic(
                    entry_name,
                    format!(
                        "the selected clang would not name its `ld64.lld` line for \
                         `--linker=lld` (queried with `--target={target} -###`); use the \
                         default clang link"
                    ),
                )]);
            };
            for dir in &native_lib_dirs {
                driver_args.push(format!("-L{}", display(dir)));
            }
            for flag in &libraries {
                if flag == "-ldl" || flag == "-lpthread" {
                    continue;
                }
                driver_args.push(flag.clone());
            }
            args = driver_args;
        }
    }
    // The MSVC and Darwin flavors name their output inside the
    // captured line (`-out:` / `-o`); the GNU flavor takes `-o` here.
    if !matches!(family, Family::Msvc | Family::Macho) {
        args.push("-o".to_string());
        args.push(display(out));
    }

    if std::env::var("YASHY_DEBUG_LINK").is_ok() {
        eprintln!("LINK (lld): {}", args.join(" "));
    }
    let mut command = Command::new(&lld);
    command.args(&lld_prefix);
    command.args(&args);
    if let Some(epoch) = epoch {
        command.env("SOURCE_DATE_EPOCH", epoch);
    }
    let result = timed(timings, "link", || command.output());
    let remove_scratch = |ok: bool| {
        if ok {
            let _ = fs::remove_dir_all(&scratch);
        }
    };
    match result {
        Ok(output) if output.status.success() => {
            remove_scratch(true);
            Ok(())
        }
        Ok(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            let summary = linker_summary(&stdout, &stderr).unwrap_or("no output from the tool");
            Err(vec![toolchain_diagnostic(
                entry_name,
                format!("`{}` failed while linking: {summary}", lld.display()),
            )])
        }
        Err(error) => Err(vec![toolchain_diagnostic(
            entry_name,
            format!("could not run `{}` while linking: {error}", lld.display()),
        )]),
    }
}

/// Find `ld.lld`: `$YASHY_LLD`, beside the selected clang, then `PATH`.
fn find_lld(toolchain: &Toolchain) -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("YASHY_LLD") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Some(path);
        }
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(parent) = toolchain.llc.parent() {
        candidates.push(parent.to_path_buf());
    }
    if let Some(path) = std::env::var_os("PATH") {
        candidates.extend(std::env::split_paths(&path));
    }
    for dir in candidates {
        for name in ["ld.lld.exe", "ld.lld"] {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Find `lld-link` for the MSVC flavor: `$YASHY_LLD` (an `ld.lld`
/// there is accepted and flagged for `-flavor link`), beside the
/// selected clang, then `PATH`. The boolean is whether the found
/// tool needs the flavor prefix.
fn find_lld_link(toolchain: &Toolchain) -> Option<(PathBuf, bool)> {
    fn flavor_of(path: &Path) -> Option<bool> {
        let name = path.file_name()?.to_str()?;
        if name.starts_with("lld-link") {
            Some(false)
        } else if name.starts_with("ld.lld") {
            Some(true)
        } else {
            None
        }
    }
    if let Ok(explicit) = std::env::var("YASHY_LLD") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            if let Some(flavor) = flavor_of(&path) {
                return Some((path, flavor));
            }
        }
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(parent) = toolchain.llc.parent() {
        candidates.push(parent.to_path_buf());
    }
    if let Some(path) = std::env::var_os("PATH") {
        candidates.extend(std::env::split_paths(&path));
    }
    for dir in candidates {
        for name in ["lld-link.exe", "lld-link", "ld.lld.exe", "ld.lld"] {
            let candidate = dir.join(name);
            if candidate.is_file() {
                let flavor = flavor_of(&candidate)?;
                return Some((candidate, flavor));
            }
        }
    }
    None
}

/// Find `ld64.lld` for the Darwin flavor: `$YASHY_LLD` (an `ld.lld`
/// there is accepted and flagged for `-flavor darwin`), beside the
/// selected clang, then `PATH`. The boolean is whether the found
/// tool needs the flavor prefix.
fn find_ld64_lld(toolchain: &Toolchain) -> Option<(PathBuf, bool)> {
    fn needs_flavor(path: &Path) -> Option<bool> {
        let name = path.file_name()?.to_str()?;
        if name.starts_with("ld64.lld") {
            Some(false)
        } else if name.starts_with("ld.lld") {
            Some(true)
        } else {
            None
        }
    }
    if let Ok(explicit) = std::env::var("YASHY_LLD") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            if let Some(flavor) = needs_flavor(&path) {
                return Some((path, flavor));
            }
        }
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(parent) = toolchain.llc.parent() {
        candidates.push(parent.to_path_buf());
    }
    if let Some(path) = std::env::var_os("PATH") {
        candidates.extend(std::env::split_paths(&path));
    }
    for dir in candidates {
        for name in ["ld64.lld.exe", "ld64.lld", "ld.lld.exe", "ld.lld"] {
            let candidate = dir.join(name);
            if candidate.is_file() {
                let flavor = needs_flavor(&candidate)?;
                return Some((candidate, flavor));
            }
        }
    }
    None
}

/// The selected clang's own composed linker argument list for a link
/// of `objects` to `out`, captured by asking the driver to print its
/// subcommands (`-###` prints without executing). The leading tool
/// token is dropped; everything else — `-defaultlib:` choices,
/// Visual Studio and Windows Kit `-libpath:`s, `-out:`, the Darwin
/// `-syslibroot`/`-platform_version` selection — is the driver's,
/// because that discovery is not reachable through the `-print-*`
/// queries the ELF/MinGW families use. `tool_prefixes` names the
/// acceptable tool basenames (`lld-link` for MSVC; the Darwin `ld`
/// spellings for Mach-O).
fn clang_driver_link_args(
    toolchain: &Toolchain,
    target: &str,
    objects: &[PathBuf],
    out: &Path,
    tool_prefixes: &[&str],
) -> Option<Vec<String>> {
    let mut command = Command::new(&toolchain.llc);
    command.arg(format!("--target={target}"));
    command.arg("-###");
    for object in objects {
        command.arg(object);
    }
    command.arg("-o");
    command.arg(out);
    let output = command.output().ok()?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    for line in stderr.lines() {
        let tokens = split_quoted(line);
        let Some(tool) = tokens.first() else {
            continue;
        };
        let tool_name = Path::new(tool)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        if tool_prefixes.iter().any(|p| tool_name.starts_with(p)) {
            // A driver that puts a long argument list in a response
            // file (`link.exe @tmp.rsp`) names only the file; splice
            // its tokens when clang wrote it, so the found linker
            // sees the same list either way.
            let mut expanded: Vec<String> = Vec::new();
            for token in tokens.into_iter().skip(1) {
                let rsp = token.strip_prefix('@').map(Path::new);
                match rsp {
                    Some(path) if path.is_file() => {
                        if let Ok(text) = std::fs::read_to_string(path) {
                            expanded.extend(split_quoted(&text));
                            continue;
                        }
                        expanded.push(token);
                    }
                    _ => expanded.push(token),
                }
            }
            return Some(expanded);
        }
    }
    None
}

/// Split one printed driver command line into its quoted tokens.
/// Tokens are double-quoted (the driver quotes any path that needs
/// it); a bare token splits on whitespace. Backslashes are ordinary
/// characters — Windows paths keep theirs.
fn split_quoted(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut started = false;
    for ch in line.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                started = true;
            }
            ch if ch.is_whitespace() && !in_quotes => {
                if started || !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            _ => {
                current.push(ch);
                started = true;
            }
        }
    }
    if started || !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

/// Run the selected clang for one `-print-*` query and return its
/// trimmed stdout, when it answers successfully.
fn clang_query(toolchain: &Toolchain, target: &str, flag: &str) -> Option<String> {
    let output = Command::new(&toolchain.llc)
        .args([format!("--target={target}"), flag.to_string()])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// The sysroot the selected clang reports for `target`, or `/`.
fn clang_sysroot(toolchain: &Toolchain, target: &str) -> String {
    match clang_query(toolchain, target, "-print-sysroot") {
        Some(root) if !root.is_empty() => root,
        _ => "/".to_string(),
    }
}

/// One startup file as the selected clang locates it, when it exists.
fn clang_print_file(toolchain: &Toolchain, target: &str, name: &str) -> Option<PathBuf> {
    let flag = format!("-print-file-name={name}");
    let printed = clang_query(toolchain, target, &flag)?;
    let path = PathBuf::from(printed);
    path.is_file().then_some(path)
}

/// The library search directories the selected clang reports, with the
/// `=` sysroot placeholder resolved against `sysroot`.
fn clang_search_dirs(toolchain: &Toolchain, target: &str, sysroot: &str) -> Vec<PathBuf> {
    let Some(output) = clang_query(toolchain, target, "-print-search-dirs") else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    for line in output.lines() {
        let Some(rest) = line.strip_prefix("libraries:") else {
            continue;
        };
        let list = rest.trim().strip_prefix('=').unwrap_or(rest.trim());
        // The separator is the platform path separator: `:` on Unix,
        // `;` on Windows (where every entry also carries a drive colon).
        let separator = if target.contains("windows") { ';' } else { ':' };
        for entry in list.split(separator) {
            if entry.is_empty() {
                continue;
            }
            let path = if sysroot == "/" {
                PathBuf::from(entry)
            } else {
                Path::new(sysroot).join(entry.trim_start_matches('/'))
            };
            if path.is_dir() {
                dirs.push(path);
            }
        }
    }
    dirs
}

/// The `clang` command line for one link, without the timing wrapper.
///
/// The caller supplies `extra` for a profile flag, which is the only part that
/// differs between the instrumented and the profiled pass. Keeping the
/// arguments in one function is what makes those two passes agree about the
/// target, the runtime sources and the libraries.
#[allow(clippy::too_many_arguments)]
fn link_arguments(
    sources: &SourceMap,
    hir: &HirProgram,
    options: BuildOptions,
    target: &str,
    toolchain: &Toolchain,
    inputs: &[PathBuf],
    out: &Path,
    runtime_objects: Option<&[PathBuf]>,
    runtime_dir: &Path,
    extra: &[String],
) -> Vec<String> {
    let mut args: Vec<String> = vec![options.opt.flag().to_string(), format!("--target={target}")];
    // The generated IR carries the debug metadata, and an ELF link keeps it.
    // A COFF link instead gathers CodeView into a PDB, and only produces one
    // when the link is told to: without `-g` an MSVC build drops every frame
    // and source line, so `trace --events` and `profile --sample` can name
    // nothing. The flag adds no metadata of its own; the IR already has it.
    if options.debug_info && target.contains("msvc") {
        args.push("-g".to_string());
    }
    if options.shared {
        args.push("-shared".to_string());
    }
    // A MinGW link exports every global symbol from a DLL by default, so a
    // C or Python consumer resolves `yashy_fn_<name>` with no help from the
    // source. The MSVC linker exports nothing unless asked, and a `cdylib`
    // whose functions cannot be found is not a library. Name each program
    // function that reaches the HIR - which is every non-generic function
    // plus each instantiated monomorph - so the two targets offer the same
    // surface. The bridge staging helpers are exported alongside (below);
    // the rest of the runtime stays private: a consumer embeds it through
    // the archive, not by reaching into a Yashy DLL.
    if options.shared && target.contains("msvc") {
        let mut exported: Vec<String> = Vec::new();
        for item in &hir.items {
            if let HirItem::Fn(function) = item {
                let symbol = yashy_codegen::ir::fn_symbol(&function.name);
                if !exported.contains(&symbol) {
                    exported.push(symbol);
                }
            }
        }
        // The bridge glue consumers dlopen this library and stage strings
        // through the runtime's conversion helpers, so those five symbols
        // are part of the cdylib surface too. The rest of the runtime stays
        // private: a consumer embeds it through the archive, not by reaching
        // into a Yashy DLL.
        for symbol in [
            "yashy_str_from_bytes",
            "yashy_str_len",
            "yashy_str_byte_at",
            "yashy_str_take",
            "yashy_str_release_value",
        ] {
            exported.push(symbol.to_string());
        }
        for symbol in exported {
            args.push(format!("-Wl,/EXPORT:{symbol}"));
        }
    }
    // The runtime may reach the linker as C sources rather than objects (a
    // shared library, a static archive, ThinLTO, an instrumented build). Clang
    // compiles those sources as part of the link, so position independence has
    // to be requested here too; without it a thread-local runtime global keeps
    // its executable-model relocation and `-shared` refuses it. An MSVC target
    // has no such flag and no such relocation model, so it is skipped there.
    if (options.shared || options.static_library) && !target.contains("msvc") {
        args.push("-fPIC".to_string());
    }
    // The differential sanitizer corpus is the one caller that wants
    // instrumentation, and it says so in the environment rather than in the
    // language's CLI: `YASHY_SANITIZE=1` links the generated program with ASan
    // and UBSan so `cargo test --test e2e` can be run twice and compared. A
    // user-facing flag would be a promise the release does not keep.
    let sanitize = std::env::var("YASHY_SANITIZE").ok();
    args.extend(
        sanitizer_flags(sanitize.as_deref())
            .iter()
            .map(|flag| flag.to_string()),
    );
    // Source-based coverage is the one other caller that wants instrumentation
    // at the link stage. It is opt-in through the environment because the
    // `coverage` verb builds in-process and cannot otherwise pass a flag to
    // this helper. The IR itself is unchanged; the coverage mapping is added
    // by clang when it assembles the instrumented binary.
    if std::env::var("YASHY_COVERAGE").ok().as_deref() == Some("1") {
        args.push("-fprofile-instr-generate".to_string());
        args.push("-fcoverage-mapping".to_string());
    }
    args.extend(
        options
            .cpu
            .flags_for(target)
            .iter()
            .map(|flag| flag.to_string()),
    );
    args.extend(reproducibility_flags(&options, target));
    args.extend(reproducible_linker_flags(&options, target));
    args.extend(fast_linker_flags(toolchain, options.reproducible));
    // The generated IR uses the opaque-pointer spelling (`ptr`). The helper
    // asks the toolchain its version and supplies the one flag clang 14 and 15
    // need; clang 16 made the mode the default and clang 17 removed the switch.
    // `llc` is not a C driver and never sees this.
    args.extend(
        opaque_pointers_args(toolchain)
            .iter()
            .map(|flag| flag.to_string()),
    );
    args.extend(extra.iter().cloned());
    // The generated objects, in source order. One `.ll` for a whole-program
    // emission, or one `.o` per source file when the build ran the per-module
    // path; the order is the units' order either way, so the command line (and
    // therefore the linked image) is deterministic.
    for input in inputs {
        args.push(display(input));
    }
    match runtime_objects {
        Some(objects) => {
            for object in objects {
                args.push(display(object));
            }
        }
        None => {
            for name in RUNTIME_SOURCE_NAMES {
                args.push(display(&runtime_dir.join(name)));
            }
            args.push(format!("-I{}", display(runtime_dir)));
        }
    }
    args.push("-o".to_string());
    args.push(display(out));
    // A `link` clause that names a file is that file: clang compiles a C source
    // and links an object or archive. It goes after the generated objects so an
    // archive can resolve the symbols they reference.
    args.extend(link_inputs(hir, sources));
    // The search paths vendored C sources declared in their packages'
    // `[native]` tables: `-I` for the headers those sources include, `-L`
    // for the libraries their shims link against. Flag order does not matter
    // to clang, so they ride at the end with the other link inputs.
    let (native_includes, native_lib_dirs) = native_dirs(sources);
    for dir in &native_includes {
        args.push(format!("-I{}", display(dir)));
    }
    for dir in &native_lib_dirs {
        args.push(format!("-L{}", display(dir)));
    }
    // Libraries last, after every object on the command line: GNU `ld` resolves
    // a symbol from the archives to its right, so `-lm` before the object that
    // calls `sqrt` would not find it. The `link` directives come first so a
    // failure quotes the user's intent before the platform defaults.
    let mut libraries = link_directives(hir);
    // A system library a package names (`[native] libs`) links like a
    // `link` directive: after the objects that reference it, before the
    // platform defaults.
    libraries.extend(native_libraries(sources, target, &native_lib_dirs));
    // On Windows the math functions live in the CRT: there is no separate `m`
    // library to name, and MSVC has no `m.lib` for `-lm` to resolve against.
    // Dropping the flag here is what lets one source file say `link "m"` for
    // Linux's sake and still link against the Windows CRT. GNU's `-lm` resolves
    // to a stub for the same CRT functions, so only the MSVC target needs this.
    // The directive is kept in [`link_directives`] unchanged, so diagnostics
    // still quote it.
    if target.contains("windows") {
        libraries.retain(|flag| flag != "-lm");
    }
    for flag in platform_library_flags(target) {
        let flag = flag.to_string();
        if !libraries.contains(&flag) {
            libraries.push(flag);
        }
    }
    args.extend(libraries);
    args
}

/// Build the static archive for `--emit=staticlib`.
///
/// The archive is the generated objects plus the runtime, so a C consumer
/// links one file and resolves every symbol it needs. An IR input is compiled
/// to an object here; the per-module path usually hands over objects already,
/// but the whole-program fallback passes `.ll` files, and an archive cannot
/// hold those.
#[allow(clippy::too_many_arguments)]
fn archive_static_library(
    toolchain: &Toolchain,
    native_inputs: &[PathBuf],
    runtime_objects: Option<&[PathBuf]>,
    runtime_sources: &[&Path],
    runtime_dir: &Path,
    entry_name: &str,
    target: &str,
    options: &BuildOptions,
    out: &Path,
    epoch: Option<&str>,
    timings: &mut Vec<TimingRow>,
) -> Result<(), Vec<Diagnostic>> {
    // The scratch directory lives beside the output so it shares its
    // filesystem, and is removed after the archive is written. A failed build
    // leaves it behind for inspection, which is the same discipline the
    // profile directory follows.
    let scratch = out
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(".yashy")
        .join(format!("staticlib-{}", std::process::id()));
    ensure_dir(&scratch, entry_name)?;
    let mut objects: Vec<PathBuf> = Vec::with_capacity(native_inputs.len() + 5);
    for (index, input) in native_inputs.iter().enumerate() {
        if input.extension().and_then(|extension| extension.to_str()) == Some("o") {
            objects.push(input.clone());
            continue;
        }
        let object = scratch.join(format!("unit-{index}.o"));
        compile_object(
            toolchain,
            input,
            &object,
            target,
            options,
            epoch,
            entry_name,
            &[],
        )?;
        objects.push(object);
    }
    match runtime_objects {
        Some(runtime) => objects.extend(runtime.iter().cloned()),
        None => {
            let include = format!("-I{}", display(runtime_dir));
            for (index, source) in runtime_sources.iter().enumerate() {
                let object = scratch.join(format!("runtime-{index}.o"));
                compile_object(
                    toolchain,
                    source,
                    &object,
                    target,
                    options,
                    epoch,
                    entry_name,
                    &[include.clone()],
                )?;
                objects.push(object);
            }
        }
    }

    let archiver = find_archiver().ok_or_else(|| {
        vec![toolchain_diagnostic(
            entry_name,
            "cannot find an archiver for `--emit=staticlib`: looked for `llvm-ar`, \
             `ar` and `lib` on `PATH`; set `YASHY_AR` to one"
                .to_string(),
        )]
    })?;
    // An existing archive would keep members the new build no longer has:
    // `ar r` replaces by name and leaves everything else. Removing it first is
    // what makes the output a function of this build alone.
    let _ = fs::remove_file(out);
    let mut command = match &archiver {
        Archiver::Ar(path) | Archiver::Lib(path) => Command::new(path),
    };
    match &archiver {
        Archiver::Ar(_) => {
            command.arg("rcs").arg(display(out));
            for object in &objects {
                command.arg(display(object));
            }
        }
        Archiver::Lib(_) => {
            command.arg(format!("/OUT:{}", display(out)));
            for object in &objects {
                command.arg(display(object));
            }
        }
    }
    let result = timed(timings, "link", || command.output());
    match result {
        Ok(output) if output.status.success() => {}
        Ok(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let summary = first_meaningful_line(&stderr).unwrap_or("no output from the tool");
            return Err(vec![toolchain_diagnostic(
                entry_name,
                format!("the archiver could not write {}: {summary}", display(out)),
            )]);
        }
        Err(error) => {
            return Err(vec![toolchain_diagnostic(
                entry_name,
                format!(
                    "could not run the archiver while writing {}: {error}",
                    display(out)
                ),
            )])
        }
    }
    let _ = fs::remove_dir_all(&scratch);
    Ok(())
}

/// Compile one IR or C source to an object for a static archive.
#[allow(clippy::too_many_arguments)]
/// Write the link's objects to a directory as `unit-NN.o`, one stable
/// name per source file, for `--emit-object` consumers (a downstream
/// linker, an inspector, a cache seeder). An input that is already an
/// object is copied; an IR file is compiled with the build's emitter.
#[allow(clippy::too_many_arguments)]
fn emit_objects_to(
    toolchain: &Toolchain,
    inputs: &[PathBuf],
    dir: &Path,
    target: &str,
    options: &BuildOptions,
    epoch: Option<&str>,
    entry_name: &str,
) -> Result<(), Vec<Diagnostic>> {
    fs::create_dir_all(dir).map_err(|error| {
        vec![toolchain_diagnostic(
            entry_name,
            format!("cannot create {}: {error}", dir.display()),
        )]
    })?;
    for (index, input) in inputs.iter().enumerate() {
        let dest = dir.join(format!("unit-{index:02}.o"));
        if input.extension().and_then(|ext| ext.to_str()) == Some("o") {
            fs::copy(input, &dest).map_err(|error| {
                vec![toolchain_diagnostic(
                    entry_name,
                    format!("cannot write {}: {error}", dest.display()),
                )]
            })?;
        } else {
            compile_object(
                toolchain,
                input,
                &dest,
                target,
                options,
                epoch,
                entry_name,
                &[],
            )?;
        }
    }
    Ok(())
}

fn compile_object(
    toolchain: &Toolchain,
    source: &Path,
    object: &Path,
    target: &str,
    options: &BuildOptions,
    epoch: Option<&str>,
    entry_name: &str,
    extra: &[String],
) -> Result<(), Vec<Diagnostic>> {
    let flags = module_compile_flags(options, target, toolchain);
    let (mut command, tool_name) = match options.object_emitter {
        ObjectEmitter::Llc => {
            let Some(llc) = &toolchain.llc_tool else {
                return Err(vec![toolchain_diagnostic(
                    entry_name,
                    "--object-emitter llc needs an `llc` beside the toolchain, on PATH, \
                     or named by $YASHY_LLC"
                        .to_string(),
                )]);
            };
            let Some(command) = llc_command(llc, source, object, target, options.opt, &flags)
            else {
                return Err(vec![toolchain_diagnostic(
                    entry_name,
                    "llc cannot spell the sanitizer or coverage flags this build carries; \
                     rebuild with --object-emitter clang"
                        .to_string(),
                )]);
            };
            (command, llc.clone())
        }
        ObjectEmitter::Clang => {
            let mut command = Command::new(&toolchain.llc);
            command.args([
                "-c".to_string(),
                display(source),
                "-o".to_string(),
                display(object),
                format!("--target={target}"),
                options.opt.flag().to_string(),
            ]);
            command.args(flags.iter().cloned());
            (command, toolchain.llc.clone())
        }
    };
    command.args(extra.iter().cloned());
    if let Some(epoch) = epoch {
        command.env("SOURCE_DATE_EPOCH", epoch);
    }
    let output = command.output().map_err(|error| {
        vec![toolchain_diagnostic(
            entry_name,
            format!(
                "could not run `{}` while compiling a static library: {error}",
                tool_name.display()
            ),
        )]
    })?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let summary = first_meaningful_line(&stderr).unwrap_or("no output from the tool");
    Err(vec![toolchain_diagnostic(
        entry_name,
        format!(
            "`{}` could not compile {} for a static library: {summary}",
            tool_name.display(),
            display(source)
        ),
    )])
}

/// Where a `--pgo` build keeps the raw counters and the merged profile.
///
/// `.yashy/pgo/` beside the output, which is the same place the runtime sources
/// already go. Confining it there is what keeps a build reproducible from a
/// clean checkout and keeps profile data out of a user's source tree.
fn pgo_dir(out: &Path) -> PathBuf {
    out.parent()
        .unwrap_or_else(|| Path::new("."))
        .join(".yashy")
        .join("pgo")
}

/// The instrumented binary's path: the requested output with a distinct name.
fn instrumented_output(out: &Path) -> PathBuf {
    let stem = out
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "out".to_string());
    out.with_file_name(format!(
        "{stem}.pgo-instrumented{}",
        std::env::consts::EXE_SUFFIX
    ))
}

/// Remove counters from an earlier training run.
///
/// A stale `.profraw` would be merged into this build's profile, so the run
/// would depend on which programs happened to run before it. The merged
/// `.profdata` is left alone: it is this build's answer, replaced below.
fn clear_profiles(dir: &Path, entry_name: &str) -> Result<(), Vec<Diagnostic>> {
    let entries = fs::read_dir(dir).map_err(|error| {
        vec![toolchain_diagnostic(
            entry_name,
            format!(
                "cannot read the profile directory {}: {error}",
                dir.display()
            ),
        )]
    })?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "profraw")
        {
            let _ = fs::remove_file(path);
        }
    }
    Ok(())
}

/// Run the instrumented binary once, which is what fills the counters.
///
/// The output is discarded: this is a build step, not the run the user asked
/// for. A non-zero exit still writes counters, but a profile from a failing
/// run would optimize paths the program cannot complete, so it is refused.
fn run_training_program(exe: &Path, entry_name: &str) -> Result<(), Vec<Diagnostic>> {
    // A build names its output relative to the source, so `main.ya` yields
    // `main.pgo-instrumented.exe`. Spawning a bare file name searches `PATH`,
    // not the working directory, so the binary this build just wrote would be
    // reported as missing. Naming it absolutely keeps the child's working
    // directory unchanged while making the file visible.
    let exe = std::path::absolute(exe).unwrap_or_else(|_| exe.to_path_buf());
    let output = Command::new(&exe).output().map_err(|error| {
        vec![toolchain_diagnostic(
            entry_name,
            format!(
                "cannot run the instrumented program {}: {error}",
                exe.display()
            ),
        )]
    })?;
    if output.status.success() {
        return Ok(());
    }
    Err(vec![toolchain_diagnostic(
        entry_name,
        format!(
            "the instrumented program {} exited with {}; a --pgo build needs a successful training run",
            exe.display(),
            output
                .status
                .code()
                .map(|code| code.to_string())
                .unwrap_or_else(|| "no exit code".to_string())
        ),
    )])
}

/// Merge this run's raw counters into one `.profdata` for the second pass.
fn merge_profiles(
    dir: &Path,
    out: &Path,
    toolchain: &Toolchain,
    entry_name: &str,
) -> Result<PathBuf, Vec<Diagnostic>> {
    let entries = fs::read_dir(dir).map_err(|error| {
        vec![toolchain_diagnostic(
            entry_name,
            format!(
                "cannot read the profile directory {}: {error}",
                dir.display()
            ),
        )]
    })?;
    let mut raw: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "profraw")
        })
        .collect();
    raw.sort();
    if raw.is_empty() {
        return Err(vec![toolchain_diagnostic(
            entry_name,
            format!(
                "the instrumented program wrote no `.profraw` under {}; \
                 the profile runtime may be missing from this clang installation",
                dir.display()
            ),
        )]);
    }

    let stem = out
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "out".to_string());
    let merged = dir.join(format!("{stem}.profdata"));
    let tool = profdata_tool(toolchain);
    let mut args = vec!["merge".to_string(), "-o".to_string(), display(&merged)];
    args.extend(raw.iter().map(|path| display(path)));
    let output = Command::new(&tool).args(&args).output().map_err(|error| {
        vec![toolchain_diagnostic(
            entry_name,
            format!("cannot run `{}`: {error}", tool.display()),
        )]
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let summary = first_meaningful_line(&stderr).unwrap_or("no output from the tool");
        return Err(vec![toolchain_diagnostic(
            entry_name,
            format!(
                "`{}` failed while merging profiles: {summary}",
                tool.display()
            ),
        )]);
    }
    Ok(merged)
}

/// `llvm-profdata` from the same installation as the C compiler, else `PATH`,
/// else whatever `xcrun` reports.
fn profdata_tool(toolchain: &Toolchain) -> PathBuf {
    let name = format!("llvm-profdata{}", std::env::consts::EXE_SUFFIX);
    if let Some(dir) = toolchain.llc.parent() {
        let candidate = dir.join(&name);
        if candidate.is_file() {
            return candidate;
        }
    }
    if let Some(candidate) = on_path(&name) {
        return candidate;
    }
    // Xcode keeps its LLVM tools inside the selected toolchain rather than on
    // `PATH`: a macOS host finds `clang` at `/usr/bin/clang` and
    // `llvm-profdata` nowhere. `xcrun` is the supported way to ask for it.
    // On a host without `xcrun` the spawn simply fails and the fallback below
    // names the command for the diagnostic.
    if let Some(candidate) = xcrun_find("llvm-profdata") {
        return candidate;
    }
    PathBuf::from("llvm-profdata")
}

/// The first `name` on `PATH`, the file `Command::new` would find.
fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|directory| directory.join(name))
        .find(|candidate| candidate.is_file())
}

/// The path `xcrun --find <tool>` prints, or `None` when `xcrun` is absent or
/// does not know the tool.
fn xcrun_find(tool: &str) -> Option<PathBuf> {
    let output = Command::new("xcrun").args(["--find", tool]).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let answer = String::from_utf8_lossy(&output.stdout);
    let path = answer.trim();
    if path.is_empty() {
        None
    } else {
        Some(PathBuf::from(path))
    }
}

/// The clang arguments that enable opaque pointers, or an empty list when the
/// toolchain already uses them by default.
///
/// The generated IR uses the opaque-pointer spelling (`ptr`). LLVM 14 -- the
/// clang in Ubuntu 22.04, the Linux release target -- still defaults to typed
/// pointers, and its switch is an LLVM option rather than a clang driver flag,
/// so it has to travel through `-mllvm`. LLVM 15 is the same: it can parse
/// `ptr`, but only when the mode is on, and the default is off (`clang 15` on
/// the Bench runner otherwise says `expected type`). LLVM 16 made the mode the
/// default, and LLVM 17 removed the switch entirely: passing it there is an
/// error, not a no-op. The version therefore decides the argument list.
///
/// Kept as a named function so the rule has one testable home: the IR spelling
/// and the flag have to travel together, and a future backend change should
/// have to delete a named decision rather than an argument buried in a vector.
pub(crate) fn opaque_pointers_args(toolchain: &Toolchain) -> Vec<&'static str> {
    opaque_pointers_args_for(toolchain.found, clang_major(&toolchain.llc))
}

fn opaque_pointers_args_for(found: &str, major: Option<u32>) -> Vec<&'static str> {
    if found != "clang" {
        return Vec::new();
    }
    match major {
        Some(version) if version < 16 => vec!["-mllvm", "-opaque-pointers"],
        _ => Vec::new(),
    }
}

/// The major version of a clang executable, or `None` when it cannot be read.
///
/// The version line is stable across the distributions and forks that matter:
/// `Ubuntu clang version 14.0.0-1ubuntu1.1`, `clang version 18.1.8`, and
/// `Apple clang version 15.0.0 (clang-1500.3.9.4)` all put the number after
/// `version `. A toolchain whose version cannot be read gets no flag; a clang
/// old enough to need one always prints it.
fn clang_major(tool: &Path) -> Option<u32> {
    let output = Command::new(tool).arg("--version").output().ok()?;
    if !output.status.success() {
        return None;
    }
    parse_clang_major(&String::from_utf8_lossy(&output.stdout))
}

fn parse_clang_major(version: &str) -> Option<u32> {
    let rest = version.split("version ").nth(1)?;
    let digits: String = rest
        .chars()
        .take_while(|character| character.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

/// Run the toolchain executable with `args`, turning a non-zero exit or a
/// spawn failure into a diagnostic rather than raw child output.
///
/// `what` names the step for the message, so a link failure says which of the
/// two invocations failed.
/// The flags that make one build's bytes independent of where it ran.
///
/// Three things reach a binary that a stranger cannot recompute: the clock,
/// the build directory's path, and the linker's own idea of an identity.
/// A reproducible build answers all three.
///
/// The path is mapped rather than removed: `-ffile-prefix-map` tells the
/// compiler that the directory it is running in is really `.`, which covers
/// the debug info, the `__FILE__` macros and the compilation directory in one
/// flag. The timestamp is the linker's: a PE image carries one in its header,
/// and `/Brepro` makes the linker derive it from the content instead of the
/// clock. An ELF image's build id is already a hash of the output.
///
/// A Mach-O image is the exception: its `LC_UUID` load command is derived
/// from the linker's own inputs, not from the final bytes, so two links whose
/// images are otherwise identical can still differ there. That one is a
/// link-only flag, [`reproducible_linker_flags`], because `clang -c` has no
/// linker to give it to.
fn reproducibility_flags(options: &BuildOptions, target: &str) -> Vec<String> {
    if !options.reproducible {
        return Vec::new();
    }
    let mut flags = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        flags.push(format!(
            "-ffile-prefix-map={}=.",
            cwd.to_string_lossy().replace('\\', "/")
        ));
    }
    if target.contains("windows") {
        flags.push("-Wl,/Brepro".to_string());
    }
    flags
}

/// The fast linker a detected toolchain offers, when the build is not
/// reproducible. A reproducible build must not depend on which linker happens
/// to be installed; the probe in `toolchain::detect_linker` already proved the
/// flag works with this clang.
fn fast_linker_flags(toolchain: &Toolchain, reproducible: bool) -> Vec<String> {
    if reproducible {
        return Vec::new();
    }
    match toolchain.linker {
        Linker::Mold => vec!["-fuse-ld=mold".to_string()],
        Linker::Lld => vec!["-fuse-ld=lld".to_string()],
        Linker::System => Vec::new(),
    }
}

/// The reproducible-build flags that only a link can take.
///
/// Apple's `ld` derives the 16-byte `LC_UUID` load command from its own
/// inputs (the output path among them), so two links whose images are
/// otherwise byte-identical still differ at that command. That makes the
/// image depend on where it was written, which is exactly what the flag
/// promises not to. `-no_uuid` leaves the command out; the image's symbols,
/// code and data are unaffected, and an ordinary build keeps its UUID for
/// crash symbolication.
fn reproducible_linker_flags(options: &BuildOptions, target: &str) -> Vec<String> {
    if !options.reproducible || !target.contains("apple") {
        return Vec::new();
    }
    vec!["-Wl,-no_uuid".to_string()]
}

/// The epoch a reproducible build stamps its output with.
///
/// `SOURCE_DATE_EPOCH` wins, because it is how every other tool in the
/// ecosystem says the same thing. Failing that the commit time of the tree
/// being built, because two people building the same commit must agree. Zero
/// is the last resort: it is still a fixed instant.
fn reproducible_epoch() -> String {
    if let Ok(value) = std::env::var("SOURCE_DATE_EPOCH") {
        let trimmed = value.trim();
        if trimmed.parse::<u64>().is_ok() {
            return trimmed.to_string();
        }
    }
    if let Ok(output) = std::process::Command::new("git")
        .args(["log", "-1", "--format=%ct"])
        .output()
    {
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if text.parse::<u64>().is_ok() {
                return text;
            }
        }
    }
    "0".to_string()
}

pub(crate) fn run_tool(
    toolchain: &Toolchain,
    args: &[String],
    entry_name: &str,
    what: &str,
    epoch: Option<&str>,
) -> Result<(), Vec<Diagnostic>> {
    let mut command = Command::new(&toolchain.llc);
    command.args(args);
    if let Some(epoch) = epoch {
        // The compiler expands `__DATE__` and `__TIME__` from this, and so
        // does anything it links; a fixed epoch is what makes them fixed.
        command.env("SOURCE_DATE_EPOCH", epoch);
    }
    let output = match command.output() {
        Ok(output) => output,
        Err(error) => {
            return Err(vec![toolchain_diagnostic(
                entry_name,
                format!(
                    "could not run `{}` while {what}: {error}",
                    toolchain.llc.display()
                ),
            )])
        }
    };

    if output.status.success() {
        return Ok(());
    }

    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    // `link.exe` writes its diagnostics (including `LNK2019: unresolved
    // external symbol`) to stdout, while clang's own summary goes to stderr.
    // Reading only stderr showed "linker command failed with exit code 1120"
    // and hid the symbol; read both and prefer the line that names it.
    let summary = linker_summary(&stdout, &stderr).unwrap_or("no output from the tool");
    if let Some(library) = missing_library(&stderr) {
        return Err(vec![toolchain_diagnostic(
            entry_name,
            format!(
                "`{}` failed while {what}: the linker cannot find the library `{library}`. \
                 A `link \"{library}\"` directive (or a platform default) asked for it; \
                 install it or link a library that exists.",
                toolchain.llc.display()
            ),
        )]);
    }
    Err(vec![toolchain_diagnostic(
        entry_name,
        format!(
            "`{}` failed while {what}: {summary}",
            toolchain.llc.display()
        ),
    )])
}

/// The runtime/IR diagnostic: about the compiler's own output, so it uses the
/// synthetic span and renders at the start of the file rather than underlining
/// a line of the user's source that has nothing to do with the failure.
fn toolchain_diagnostic(entry_name: &str, message: String) -> Diagnostic {
    Diagnostic {
        severity: Severity::Error,
        message,
        file: FileId::from_index(0),
        span: Span::SYNTHETIC,
        label: Some(format!(
            "while compiling `{entry_name}`; rerun with --emit-ir to see the generated IR"
        )),
        notes: Vec::new(),
        code: None,
        proof: None,
        suggestions: Vec::new(),
    }
}

/// The line of tool output that names the failure.
///
/// A linker writes its unresolved-symbol line to stdout on Windows and clang's
/// generic summary to stderr, so both streams are searched and the specific
/// line wins. When neither stream names a symbol, the stderr summary is the
/// answer, exactly as before.
fn linker_summary<'a>(stdout: &'a str, stderr: &'a str) -> Option<&'a str> {
    for line in stdout.lines().chain(stderr.lines()) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lowered = trimmed.to_ascii_lowercase();
        if lowered.contains("lnk2019")
            || lowered.contains("lnk2001")
            || lowered.contains("unresolved external")
            || lowered.contains("undefined symbol")
            || lowered.contains("undefined reference")
        {
            return Some(trimmed);
        }
    }
    first_meaningful_line(stderr)
}

/// The line of tool output worth quoting.
///
/// `clang` prints its warnings and then its error, and the error is the line
/// worth showing. A *failing compile* often opens with an include chain —
/// `In file included from runtime.c:1:` — which names neither the failure nor
/// its cause, so a line that contains `error:` wins over it (`fatal error:`
/// and `/path:12:3: error:` both do). A linker message (`ld: library not
/// found for -ldl`) contains no `error:`, so the last non-empty line is the
/// fallback: a tool ends its output with the failure.
fn first_meaningful_line(stderr: &str) -> Option<&str> {
    let mut first = None;
    let mut last = None;
    for line in stderr.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if first.is_none() {
            first = Some(trimmed);
        }
        if trimmed.contains("error:") {
            return Some(trimmed);
        }
        last = Some(trimmed);
    }
    last.or(first)
}

/// `out` with `extension` replaced, e.g. `hello.exe` -> `hello.ll`.
fn with_extension(out: &Path, extension: &str) -> PathBuf {
    out.with_extension(extension)
}

fn display(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn ensure_dir(dir: &Path, entry_name: &str) -> Result<(), Vec<Diagnostic>> {
    fs::create_dir_all(dir).map_err(|error| {
        vec![toolchain_diagnostic(
            entry_name,
            format!("could not create {}: {error}", dir.display()),
        )]
    })
}

fn write_or_report(path: &Path, bytes: &[u8], entry_name: &str) -> Result<(), Vec<Diagnostic>> {
    fs::write(path, bytes).map_err(|error| {
        vec![toolchain_diagnostic(
            entry_name,
            format!("could not write {}: {error}", path.display()),
        )]
    })
}

#[cfg(test)]
mod tests {
    use super::{
        cached_runtime_object, clear_profiles, display, expand_link_glob, fast_linker_flags,
        first_meaningful_line, fnv1a, instrumented_output, merge_profiles, missing_library,
        native_dirs, native_libraries, opaque_pointers_args_for, parse_clang_major, pgo_dir,
        platform_library_flags, reproducible_linker_flags, runtime_cache_dir,
        runtime_cache_key, sanitizer_flags, split_quoted, BuildOptions, CpuTarget, OptLevel,
        FNV_OFFSET_BASIS,
    };
    use crate::toolchain::Toolchain;
    use std::fs;
    use std::path::{Path, PathBuf};

    use crate::toolchain::Linker;

    fn fake_toolchain(tool: &Path) -> Toolchain {
        Toolchain {
            llc: tool.to_path_buf(),
            found: "test",
            linker: Linker::System,
            llc_tool: None,
        }
    }

    #[test]
    fn every_clang_before_16_gets_the_mllvm_opaque_pointer_flag_and_16_does_not() {
        assert_eq!(
            opaque_pointers_args_for("clang", Some(14)),
            vec!["-mllvm", "-opaque-pointers"],
            "LLVM 14 needs the switch, and it is an LLVM option"
        );
        assert_eq!(
            opaque_pointers_args_for("clang", Some(15)),
            vec!["-mllvm", "-opaque-pointers"],
            "LLVM 15 parses `ptr` only in opaque mode, and the mode is off by \
             default: without the switch clang 15 says `expected type`"
        );
        assert!(
            opaque_pointers_args_for("clang", Some(16)).is_empty(),
            "LLVM 16 made opaque pointers the default"
        );
        assert!(
            opaque_pointers_args_for("clang", Some(18)).is_empty(),
            "LLVM 17 removed the switch, so passing it would be an error"
        );
        assert!(
            opaque_pointers_args_for("llc", Some(14)).is_empty(),
            "llc does not understand clang driver flags"
        );
        assert!(
            opaque_pointers_args_for("clang", None).is_empty(),
            "an unreadable version gets no flag"
        );
    }

    #[test]
    fn a_detected_fast_linker_is_used_only_for_ordinary_builds() {
        let mut tool = fake_toolchain(Path::new("clang"));
        assert!(fast_linker_flags(&tool, false).is_empty(), "system linker");
        tool.linker = Linker::Lld;
        assert_eq!(fast_linker_flags(&tool, false), ["-fuse-ld=lld"]);
        assert!(
            fast_linker_flags(&tool, true).is_empty(),
            "a reproducible build must not depend on the installed linker"
        );
        tool.linker = Linker::Mold;
        assert_eq!(fast_linker_flags(&tool, false), ["-fuse-ld=mold"]);
    }

    #[test]
    fn the_sanitizer_is_environment_only_and_off_by_default() {
        assert!(
            sanitizer_flags(None).is_empty(),
            "a build without the variable is not instrumented"
        );
        assert!(
            sanitizer_flags(Some("")).is_empty(),
            "an empty value means off, not on"
        );
        assert!(
            sanitizer_flags(Some("0")).is_empty(),
            "`0` is the documented off switch"
        );
        assert_eq!(
            sanitizer_flags(Some("1")),
            ["-fsanitize=address,undefined", "-fno-omit-frame-pointer"],
            "the differential corpus asks for ASan and UBSan together"
        );
    }

    #[test]
    fn clang_versions_parse_from_the_usual_spellings() {
        assert_eq!(
            parse_clang_major("Ubuntu clang version 14.0.0-1ubuntu1.1"),
            Some(14)
        );
        assert_eq!(parse_clang_major("clang version 18.1.8"), Some(18));
        assert_eq!(
            parse_clang_major("Apple clang version 15.0.0 (clang-1500.3.9.4)"),
            Some(15)
        );
        assert_eq!(parse_clang_major("no version here"), None);
    }

    #[test]
    fn the_default_level_optimizes() {
        // The default is a deliberate choice, not an accident of the derive:
        // passing no optimization level to `clang` means `-O0`.
        assert_eq!(OptLevel::default(), OptLevel::Full);
        assert_eq!(OptLevel::default().flag(), "-O2");
    }

    #[test]
    fn every_level_round_trips_through_its_flag() {
        for level in OptLevel::ALL {
            assert_eq!(OptLevel::parse(level.flag()), Some(level));
        }
    }

    #[test]
    fn the_default_target_is_portable() {
        // The default must not quietly emit this machine's instructions: the
        // value of the baseline is that the binary runs on a machine the
        // compiler has never seen.
        assert_eq!(CpuTarget::default(), CpuTarget::Portable);
        for triple in [
            "x86_64-unknown-linux-gnu",
            "aarch64-unknown-linux-gnu",
            "aarch64-apple-darwin",
            "x86_64-pc-windows-msvc",
        ] {
            assert!(
                CpuTarget::default().flags_for(triple).is_empty(),
                "a portable build must pass no machine flag at all on {triple}"
            );
        }
    }

    #[test]
    fn a_reproducible_macho_link_leaves_out_the_random_uuid() {
        // Two links of one object differ in exactly one place on macOS: the
        // `LC_UUID` command Apple's `ld` derives from its own inputs, the
        // output path among them. The flag belongs to the link only, because
        // `clang -c` has no linker to hand it to and would warn about an
        // unused argument.
        let repro = BuildOptions {
            reproducible: true,
            ..BuildOptions::default()
        };
        assert_eq!(
            reproducible_linker_flags(&repro, "aarch64-apple-darwin"),
            vec!["-Wl,-no_uuid".to_string()]
        );
        assert_eq!(
            reproducible_linker_flags(&repro, "x86_64-apple-darwin"),
            vec!["-Wl,-no_uuid".to_string()]
        );
        // An ELF build id and a PE image are answered elsewhere: the first is
        // a hash of the output, the second `/Brepro`.
        assert!(
            reproducible_linker_flags(&repro, "x86_64-unknown-linux-gnu").is_empty(),
            "an ELF image needs no UUID flag"
        );
        assert!(
            reproducible_linker_flags(&repro, "x86_64-pc-windows-msvc").is_empty(),
            "a PE image needs no UUID flag"
        );
        // Without `--reproducible` the linker is left alone.
        assert!(
            reproducible_linker_flags(&BuildOptions::default(), "aarch64-apple-darwin").is_empty(),
            "an ordinary build must not lose its UUID"
        );
    }

    #[test]
    fn every_target_round_trips_through_its_name() {
        for target in CpuTarget::ALL {
            assert_eq!(CpuTarget::parse(target.name()), Some(target));
        }
    }

    #[test]
    fn every_non_portable_target_names_exactly_one_flag() {
        // The name a user types and the flag `clang` receives are the same
        // string, so a tier cannot be added to `ALL` and forgotten in
        // `flags_for`. `native` is the one tier whose spelling depends on the
        // target architecture.
        let x86 = "x86_64-unknown-linux-gnu";
        for target in CpuTarget::ALL {
            let flags = target.flags_for(x86);
            if target == CpuTarget::Portable {
                assert!(flags.is_empty(), "the baseline passes no flag");
                continue;
            }
            assert_eq!(flags.len(), 1, "{target:?} should pass one flag");
            let expected = format!("-march={}", target.name());
            assert_eq!(flags[0], expected, "{target:?} must pass `{expected}`");
        }
    }

    #[test]
    fn native_takes_its_flag_from_the_target_architecture() {
        // `-march=native` is x86-only in `clang`, and Apple silicon is the host
        // the macOS CI job runs on: there `-march=native` is refused outright,
        // so `--native` has to become `-mcpu=native`.
        assert_eq!(
            CpuTarget::Native.flags_for("x86_64-apple-darwin"),
            &["-march=native"]
        );
        assert_eq!(
            CpuTarget::Native.flags_for("aarch64-apple-darwin"),
            &["-mcpu=native"]
        );
        assert_eq!(
            CpuTarget::Native.flags_for("aarch64-unknown-linux-gnu"),
            &["-mcpu=native"]
        );
        // The feature levels are refused on a non-x86 target before a build
        // starts, so their spelling never has to change.
        assert_eq!(
            CpuTarget::X86_64V3.flags_for("aarch64-apple-darwin"),
            &["-march=x86-64-v3"]
        );
    }

    #[test]
    fn an_unrecognised_cpu_target_is_rejected_rather_than_guessed() {
        // `--native` is a CLI alias, not a tier name, so the enum's parser must
        // not accept it: the mapping belongs with the other argument parsing.
        for bad in [
            "",
            "v3",
            "x86-64",
            "x86-64-v5",
            "arm64",
            "NATIVE",
            "--native",
        ] {
            assert_eq!(CpuTarget::parse(bad), None, "`{bad}` should not parse");
        }
    }

    #[test]
    fn only_the_feature_levels_are_marked_x86_only() {
        // `-march=x86-64-v3` is not a conservative flag on a non-x86 target, it
        // is one `clang` rejects, so the CLI has to know which targets it may
        // only offer on an x86-64 host.
        for target in CpuTarget::ALL {
            let expected = matches!(
                target,
                CpuTarget::X86_64V2 | CpuTarget::X86_64V3 | CpuTarget::X86_64V4
            );
            assert_eq!(target.requires_x86_64(), expected, "{target:?}");
        }
    }

    #[test]
    fn an_unrecognised_level_is_rejected_rather_than_clamped() {
        // `-O9`, `-O`, `--optimize` and a bare `-` are all usage errors; the
        // CLI turns `None` into a message rather than picking a level for the
        // user.
        for bad in ["-O9", "-O", "--optimize", "-", "-o2", "O2"] {
            assert_eq!(OptLevel::parse(bad), None, "`{bad}` should not parse");
        }
    }

    #[test]
    fn the_hash_notices_a_changed_byte_or_a_changed_order() {
        // The whole value of the content-addressed cache rests on this: a
        // runtime edited by one byte must not address the object built from its
        // predecessor, or the compiler would link a runtime it no longer has.
        let mut a = FNV_OFFSET_BASIS;
        fnv1a(&mut a, b"runtime");
        let mut same = FNV_OFFSET_BASIS;
        fnv1a(&mut same, b"runtime");
        let mut edited = FNV_OFFSET_BASIS;
        fnv1a(&mut edited, b"runtimf");
        let mut reordered = FNV_OFFSET_BASIS;
        fnv1a(&mut reordered, b"emittur");
        assert_eq!(a, same);
        assert_ne!(a, edited);
        assert_ne!(a, reordered);
    }

    #[test]
    fn the_cache_key_covers_everything_the_object_depends_on() {
        let tool = PathBuf::from("/toolchain/clang");
        let key = runtime_cache_key(&tool, "x86_64-pc-windows-gnu", OptLevel::Full, false);

        assert_eq!(
            key,
            runtime_cache_key(&tool, "x86_64-pc-windows-gnu", OptLevel::Full, false),
            "the same inputs must address the same object"
        );
        assert_ne!(
            key,
            runtime_cache_key(&tool, "x86_64-pc-windows-gnu", OptLevel::None, false),
            "a different optimization level is a different object"
        );
        assert_ne!(
            key,
            runtime_cache_key(&tool, "x86_64-unknown-linux-gnu", OptLevel::Full, false),
            "a different target is a different object"
        );
        assert_ne!(
            key,
            runtime_cache_key(
                &PathBuf::from("/other/clang"),
                "x86_64-pc-windows-gnu",
                OptLevel::Full,
                false
            ),
            "a different toolchain is a different object"
        );
    }

    #[test]
    fn there_is_always_somewhere_to_cache() {
        // Every branch of the lookup ends in a path, including the temp-dir
        // last resort, so "no cache directory" is never a reason a build skips
        // the cache.
        let dir = runtime_cache_dir().expect("a cache directory is always available");
        assert!(!dir.as_os_str().is_empty());
    }

    #[test]
    fn an_unusable_cache_directory_falls_back_instead_of_failing() {
        // A cache is an optimization: a directory that cannot be written must
        // produce `None` (compile the runtime at link time) and never an error.
        // A path that is an existing *file* cannot become a directory.
        let in_the_way = std::env::temp_dir().join("yashy-cache-not-a-directory");
        let _ = fs::remove_dir_all(&in_the_way);
        fs::write(&in_the_way, b"in the way").expect("the test must be able to write a temp file");

        let object = cached_runtime_object(
            &in_the_way,
            &in_the_way.join("runtime.c"),
            "runtime",
            &in_the_way,
            0,
            "x86_64-pc-windows-gnu",
            OptLevel::Full,
            &fake_toolchain(&in_the_way.join("clang")),
            &[],
            None,
        );
        assert_eq!(object, None);

        let _ = fs::remove_file(&in_the_way);
    }

    #[test]
    fn a_missing_library_is_named_from_the_linker_message() {
        // The two linkers a Yashy build reaches spell it differently; both
        // messages have to turn into the library's name, not the whole line.
        assert_eq!(
            missing_library("ld.lld: error: unable to find library -lm"),
            Some("m".to_string())
        );
        assert_eq!(
            missing_library("/usr/bin/ld: cannot find -lfoo: No such file or directory"),
            Some("foo".to_string())
        );
        assert_eq!(
            missing_library("error: undefined reference to `sqrt'"),
            None,
            "an undefined symbol is not a missing library"
        );
        assert_eq!(
            missing_library("ld: cannot find -l\n"),
            None,
            "a truncated message must not claim an empty library"
        );
        // Apple's `ld` spells the same failure differently, and a macOS build
        // reaches it for real.
        assert_eq!(
            missing_library("ld: library not found for -ldl"),
            Some("dl".to_string())
        );
    }

    #[test]
    fn the_error_line_wins_over_the_include_chain() {
        // The macOS runtime build failed with only this chain line quoted: the
        // include context comes first and the error follows it, and the old
        // helper returned the first non-empty line.
        let stderr = "In file included from runtime.c:1:\n\
                      runtime.c:26:10: fatal error: 'stddef.h' file not found\n\
                      #include <stddef.h>\n\
                               ^~~~~~~~~~\n\
                      1 error generated.";
        assert_eq!(
            first_meaningful_line(stderr),
            Some("runtime.c:26:10: fatal error: 'stddef.h' file not found")
        );
        // A linker's own failure has no `error:` at all; the last line is the
        // one that names it.
        assert_eq!(
            first_meaningful_line(
                "clang: warning: argument unused\nld: library not found for -ldl"
            ),
            Some("ld: library not found for -ldl")
        );
    }

    #[test]
    fn the_platform_defaults_cover_libm_and_are_empty_on_windows() {
        // sqrt needs libm on Linux and is in the CRT on Windows; `link \"m\"`
        // is deduplicated against these, so `-lm` must be here on the platform
        // that needs it and absent on the one that does not.
        let flags = platform_library_flags(yashy_codegen::host_target_triple());
        if cfg!(windows) {
            assert!(
                flags.contains(&"-lws2_32"),
                "Winsock backs the runtime's net.c: {flags:?}"
            );
        } else {
            assert!(flags.contains(&"-lm"));
            assert!(flags.contains(&"-lpthread"));
            assert!(flags.contains(&"-ldl"));
        }
    }

    #[test]
    fn a_profile_lives_beside_the_output_under_a_hidden_directory() {
        // The plan's promise is that profile data never leaves `.yashy/pgo/`,
        // and never appears somewhere the user did not name. A sibling of the
        // output is the only directory the build was told about.
        let out = Path::new("build").join("wordcount.exe");
        assert_eq!(pgo_dir(&out), Path::new("build").join(".yashy").join("pgo"));
        // An output with no directory (the current directory) still resolves to
        // a path beside it rather than panicking on the empty parent.
        assert_eq!(
            pgo_dir(Path::new("wordcount.exe")),
            Path::new(".yashy").join("pgo")
        );
    }

    #[test]
    fn the_instrumented_binary_is_a_differently_named_sibling() {
        // The training pass must not overwrite the output the user asked for:
        // a failed run would then leave an instrumented binary at the real
        // path. The name is derived from the requested output, so the two
        // cannot drift apart.
        let out = Path::new("build").join("wordcount.exe");
        assert_eq!(
            instrumented_output(&out),
            Path::new("build").join(format!(
                "wordcount.pgo-instrumented{}",
                std::env::consts::EXE_SUFFIX
            ))
        );
    }

    #[test]
    fn clearing_profiles_drops_raw_counters_and_keeps_the_merged_profile() {
        // A stale `.profraw` would be merged into this build's profile, so a
        // result would depend on which programs ran before it. The `.profdata`
        // is this build's own answer and is replaced rather than deleted.
        let dir = std::env::temp_dir().join("yashy-pgo-clear-profiles");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("the test must be able to make a temp directory");
        let raw = dir.join("default.profraw");
        let merged = dir.join("main.profdata");
        fs::write(&raw, b"counters").expect("the raw profile must be writable");
        fs::write(&merged, b"profile").expect("the merged profile must be writable");

        clear_profiles(&dir, "main.ya").expect("clearing a writable directory succeeds");

        assert!(!raw.exists(), "a stale raw counter must not survive");
        assert!(
            merged.exists(),
            "the merged profile is replaced later, not now"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn merging_without_raw_counters_is_an_error_not_an_empty_profile() {
        // `llvm-profdata merge` with no inputs would be a usage error far from
        // the cause. A training run that wrote nothing means the profile
        // runtime is missing, and that is what the message must say.
        let dir = std::env::temp_dir().join("yashy-pgo-empty");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("the test must be able to make a temp directory");
        let toolchain = fake_toolchain(&dir.join("clang"));

        let error = merge_profiles(&dir, &dir.join("main.exe"), &toolchain, "main.ya")
            .expect_err("no raw counters means no profile");

        let message = format!("{error:?}");
        assert!(
            message.contains(".profraw") && message.contains("profile runtime"),
            "the error must name the missing counters and their likely cause: {message}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_link_glob_expands_to_the_matching_files_in_name_order() {
        // A vendored library is one clause (`link "native/lib/*.c"`), not one
        // extern block per translation unit. The expansion is the driver's,
        // sorted, so the link line (and its cache key) is deterministic.
        let dir = std::env::temp_dir().join(format!("yashy-link-glob-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("lib")).expect("the test must make its fixture");
        for name in ["b.c", "a.c", "notes.txt"] {
            fs::write(dir.join("lib").join(name), "").expect("fixture files must write");
        }

        let expanded = expand_link_glob(&dir.join("lib").join("*.c"));
        let names: Vec<String> = expanded
            .iter()
            .map(|path| {
                path.file_name()
                    .expect("a name")
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, ["a.c", "b.c"]);

        // No wildcard, or no matches: the literal path stands, and clang
        // reports the missing input the way it reports any other.
        let literal = dir.join("lib").join("gone.c");
        assert_eq!(expand_link_glob(&literal), vec![literal.clone()]);
        let nomatch = dir.join("lib").join("*.rs");
        assert_eq!(expand_link_glob(&nomatch), vec![nomatch]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_package_native_table_supplies_the_search_paths() {
        // `[native]` in a package's manifest is how its vendored C sources
        // name their headers: relative to the package root, found by walking
        // up from any source file the package contributes to the build.
        let dir = std::env::temp_dir().join(format!("yashy-native-dirs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).expect("the test must make its fixture");
        fs::write(
            dir.join("yashy.toml"),
            "[package]\nname = \"fixture\"\nversion = \"1.0.0\"\n\n\
             [native]\ninclude = [\"native/mbedtls/include\"]\nlib-dirs = [\"native/lib\"]\n",
        )
        .expect("the fixture manifest must write");

        let mut sources = yashy_common::SourceMap::new();
        sources.add_file(
            dir.join("src")
                .join("fixture.ya")
                .to_string_lossy()
                .into_owned(),
            "fn main() {}\n".to_string(),
        );
        let (includes, lib_dirs) = native_dirs(&sources);
        assert_eq!(includes, vec![dir.join("native/mbedtls/include")]);
        assert_eq!(lib_dirs, vec![dir.join("native/lib")]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_package_native_table_names_system_libraries() {
        // A system dependency is linked by stem (`pq`), and the declared
        // library directory decides which file that is: the exact `.lib` an
        // MSVC linker wants, or the GNU spelling. Without a match the
        // linker's own search names the stem.
        let dir = std::env::temp_dir().join(format!("yashy-native-libs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).expect("the test must make its fixture");
        fs::create_dir_all(dir.join("native/lib")).expect("the test must make its fixture");
        fs::write(dir.join("native/lib/libpq.lib"), "").expect("the fixture library must write");
        fs::write(
            dir.join("yashy.toml"),
            "[package]\nname = \"pg\"\nversion = \"1.0.0\"\n\n\
             [native]\nlib-dirs = [\"native/lib\"]\nlibs = [\"pq\"]\n",
        )
        .expect("the fixture manifest must write");
        let mut sources = yashy_common::SourceMap::new();
        sources.add_file(
            dir.join("src").join("pg.ya").to_string_lossy().into_owned(),
            "fn main() {}\n".to_string(),
        );

        let (_, lib_dirs) = native_dirs(&sources);
        let resolved = display(&dir.join("native/lib").join("libpq.lib"));
        assert_eq!(
            native_libraries(&sources, "x86_64-pc-windows-msvc", &lib_dirs),
            vec![resolved.clone()]
        );
        assert_eq!(
            native_libraries(&sources, "x86_64-unknown-linux-gnu", &lib_dirs),
            vec![resolved]
        );
        // No declared directory holds it: fall back to the linker's search.
        assert_eq!(
            native_libraries(&sources, "x86_64-unknown-linux-gnu", &[]),
            vec!["-lpq".to_string()]
        );
        assert_eq!(
            native_libraries(&sources, "x86_64-pc-windows-msvc", &[]),
            vec!["-Wl,/DEFAULTLIB:pq.lib".to_string()]
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_printed_driver_line_splits_into_quoted_tokens() {
        // The shape `clang -###` prints for an MSVC link: every token
        // quoted, paths with spaces (Program Files (x86)) intact.
        let line = r#" "C:\tools\lld-link" "-out:out.exe" "-defaultlib:libcmt" "-libpath:C:\Program Files (x86)\VS\lib\x64" "unit.o""#;
        assert_eq!(
            split_quoted(line),
            vec![
                r"C:\tools\lld-link".to_string(),
                "-out:out.exe".to_string(),
                "-defaultlib:libcmt".to_string(),
                r"-libpath:C:\Program Files (x86)\VS\lib\x64".to_string(),
                "unit.o".to_string(),
            ]
        );
        assert!(split_quoted("   ").is_empty());
        assert_eq!(
            split_quoted("clang version 23"),
            vec!["clang".to_string(), "version".to_string(), "23".to_string()]
        );
    }
}
