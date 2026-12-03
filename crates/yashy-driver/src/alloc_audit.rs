//! An inventory of allocation calls in the C runtime.
//!
//! The runtime's public objects — strings, arrays, maps, tasks — come from
//! `yashy_alloc`/`yashy_free`, which the verifier and `--alloc-report` can see.
//! The C shim's OS-local buffers (path spellings, errno text, temporary C
//! strings) use the untracked `yashy_os_*` half of the same interface. This
//! module checks that invariant: the only libc allocator calls left are inside
//! `src/alloc_interface.c`, and everything else names an interface entry point.

use std::path::{Path, PathBuf};

use yashy_common::Json;

/// One allocation call found in a runtime source file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Site {
    pub file: String,
    pub line: usize,
    pub call: &'static str,
    /// True when the call is the interface itself or goes through it.
    pub through_interface: bool,
}

/// The C files the runtime's build script actually compiles. Test fixtures are
/// not the runtime and are deliberately out of scope for this audit.
pub const RUNTIME_SOURCES: &[&str] = &[
    "runtime.c",
    "hashmap.c",
    "src/alloc_interface.c",
    "src/executor.c",
    "src/net.c",
    "src/platform.c",
    "src/sched.c",
    "src/startup.c",
];

/// Scan the runtime's compiled C sources, sorted by path and line.
pub fn scan(root: &Path) -> Vec<Site> {
    let mut files: Vec<PathBuf> = RUNTIME_SOURCES.iter().map(|name| root.join(name)).collect();
    files.sort();
    let mut sites = Vec::new();
    for path in files {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let file = path.to_string_lossy().replace('\\', "/");
        for (number, line) in text.lines().enumerate() {
            for call in ["malloc", "calloc", "realloc", "free"] {
                if !calls(line, call) {
                    continue;
                }
                let through_interface = line.contains("yashy_os_malloc")
                    || line.contains("yashy_os_calloc")
                    || line.contains("yashy_os_realloc")
                    || line.contains("yashy_os_free")
                    || file.ends_with("src/alloc_interface.c");
                sites.push(Site {
                    file: file.clone(),
                    line: number + 1,
                    call,
                    through_interface,
                });
            }
        }
    }
    sites
}

/// Whether `line` calls `name`: the name must begin an identifier and be
/// followed by `(`. `yashy_map_free(` is a different function, not libc's
/// `free`, and must not be counted as a direct site.
fn calls(line: &str, name: &str) -> bool {
    let bytes = line.as_bytes();
    let mut from = 0;
    while let Some(offset) = line[from..].find(name) {
        let start = from + offset;
        let end = start + name.len();
        let starts_word = start == 0 || !(bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_');
        if starts_word && end < bytes.len() && bytes[end] == b'(' {
            return true;
        }
        from = end;
    }
    false
}

/// The schema-v1 object `yashyc audit --alloc --json` prints.
pub fn to_json(sites: &[Site]) -> Json {
    let mut root = Json::object();
    root.set("schema_version", Json::number(1));
    root.set("tool", Json::string("yashyc audit --alloc"));
    root.set(
        "sites",
        Json::array(
            sites
                .iter()
                .map(|site| {
                    let mut entry = Json::object();
                    entry.set("file", Json::string(&site.file));
                    entry.set("line", Json::number(site.line as i64));
                    entry.set("call", Json::string(site.call));
                    entry.set("through_interface", Json::bool(site.through_interface));
                    entry
                })
                .collect(),
        ),
    );
    let outside = sites.iter().filter(|site| !site.through_interface).count();
    let mut summary = Json::object();
    summary.set("total", Json::number(sites.len() as i64));
    summary.set("through_interface", Json::number((sites.len() - outside) as i64));
    summary.set("direct_libc", Json::number(outside as i64));
    root.set("summary", summary);
    root
}

/// The runtime source root this compiler was built from.
pub fn runtime_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("yashy-driver lives in crates/")
        .join("yashy-runtime")
}
