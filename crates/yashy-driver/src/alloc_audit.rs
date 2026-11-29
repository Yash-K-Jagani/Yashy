//! An inventory of allocation calls in the C runtime.
//!
//! The runtime's public objects — strings, arrays, maps, tasks — are meant to
//! come from `yashy_alloc`/`yashy_free`, which the verifier and `--alloc-report`
//! can see. The C shim also has OS-local buffers (path spellings, errno text,
//! temporary C strings) that use libc directly. This module does not pretend
//! those are the same thing: it reports every direct site and names the ones
//! that already go through the allocator interface, so a routing change can be
//! checked against the exact set of sites it is meant to move.

use std::path::{Path, PathBuf};

use yashy_common::Json;

/// One direct allocation call found in a runtime source file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Site {
    pub file: String,
    pub line: usize,
    pub call: &'static str,
    /// True when the line also names an allocator-interface entry point.
    pub through_interface: bool,
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("c") {
            out.push(path);
        }
    }
}

/// Scan every `.c` file under the runtime root, sorted by path and line.
pub fn scan(root: &Path) -> Vec<Site> {
    let mut files = Vec::new();
    collect(root, &mut files);
    files.sort();
    let mut sites = Vec::new();
    for path in files {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let file = path.to_string_lossy().replace('\\', "/");
        for (number, line) in text.lines().enumerate() {
            for call in ["malloc", "calloc", "realloc", "free"] {
                let needle = format!("{call}(");
                if !line.contains(&needle) {
                    continue;
                }
                let through_interface = line.contains("yashy_alloc")
                    || line.contains("yashy_free")
                    || line.contains("yashy_realloc");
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
