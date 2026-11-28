//! A baseline read from a git revision, not from a file.
//!
//! `yashyc review --baseline <index.json|rev>` compares two snapshots the user
//! made, or a snapshot with a git revision. Requiring a checked-in snapshot is
//! a real cost: the file goes stale unless a hook refreshes it. A revision is
//! already a snapshot, so `--baseline HEAD~1` names the same facts without a
//! file.
//!
//! The revision is checked out into a detached worktree, indexed by the same
//! [`crate::index`] code the working tree uses, and removed afterwards. The
//! index stores absolute paths, so the exported model is rebased onto the
//! caller's root before it is serialized; without that, every symbol would
//! look both removed and added.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::index;

/// A detached worktree that removes itself.
///
/// Removal happens in `Drop`, so an early return or a failed index build
/// cannot leave a checkout behind. A hard kill still can; `git worktree
/// prune` is the documented remedy.
struct Checkout {
    root: PathBuf,
    dir: PathBuf,
    /// The repository top level, so a review of a subdirectory indexes the
    /// same subdirectory in the export rather than the whole tree.
    top: Option<PathBuf>,
}

impl Checkout {
    fn create(root: &Path, revision: &str) -> Result<Self, String> {
        let resolved = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["rev-parse", "--verify", "--quiet"])
            .arg(revision)
            .output()
            .map_err(|error| format!("cannot run git: {error}"))?;
        if !resolved.status.success() {
            return Err(format!(
                "`{revision}` is neither a readable index file nor a git revision"
            ));
        }

        static NEXT: AtomicU64 = AtomicU64::new(0);
        let stamp = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir()
            .join(format!("yashy-revision-{}-{stamp}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let added = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["worktree", "add", "--detach", "--quiet"])
            .arg(&dir)
            .arg(revision)
            .output()
            .map_err(|error| format!("cannot run git: {error}"))?;
        if !added.status.success() {
            let stderr = String::from_utf8_lossy(&added.stderr);
            let _ = std::fs::remove_dir_all(&dir);
            return Err(format!("cannot check out `{revision}`: {}", stderr.trim()));
        }
        let top = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["rev-parse", "--show-toplevel"])
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| {
                PathBuf::from(String::from_utf8_lossy(&output.stdout).trim().to_string())
            });

        Ok(Self {
            root: root.to_path_buf(),
            dir,
            top,
        })
    }

    /// The export path that corresponds to `root` in the working tree.
    fn index_path(&self, root: &Path) -> PathBuf {
        let absolute = |path: &Path| {
            std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
        };
        let Some(top) = &self.top else {
            return self.dir.clone();
        };
        match absolute(root).strip_prefix(absolute(top)) {
            Ok(relative) if !relative.as_os_str().is_empty() => self.dir.join(relative),
            _ => self.dir.clone(),
        }
    }
}

impl Drop for Checkout {
    fn drop(&mut self) {
        let _ = Command::new("git")
            .arg("-C")
            .arg(&self.root)
            .args(["worktree", "remove", "--force"])
            .arg(&self.dir)
            .output();
        let _ = std::fs::remove_dir_all(&self.dir);
        let _ = Command::new("git")
            .arg("-C")
            .arg(&self.root)
            .args(["worktree", "prune"])
            .output();
    }
}

/// `file` with the checkout prefix replaced by the caller's root.
fn rebase(file: &str, from: &Path, to: &Path) -> String {
    let from = from.to_string_lossy().replace('\\', "/");
    let to = to.to_string_lossy().replace('\\', "/");
    match file.strip_prefix(&from) {
        // A plain `starts_with` would turn `/tmp/x2/a.ya` into `2/a.ya`; the
        // remainder must be empty or begin at a separator.
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            format!("{}{rest}", to.trim_end_matches('/'))
        }
        _ => file.to_string(),
    }
}

/// Index the tree at `revision` and answer the same JSON `yashyc index
/// --json` writes for the working tree.
pub fn index_json_at(root: &Path, revision: &str) -> Result<String, String> {
    let checkout = Checkout::create(root, revision)?;
    let base = checkout.index_path(root);
    let mut model = index::build_index(&base)?;
    for symbol in &mut model.symbols {
        symbol.file = rebase(&symbol.file, &base, root);
    }
    for file in &mut model.files {
        *file = rebase(file, &base, root);
    }
    for test in &mut model.tests {
        test.file = rebase(&test.file, &base, root);
    }
    for import in &mut model.imports {
        import.from = rebase(&import.from, &base, root);
    }
    Ok(index::to_json(&model).render())
}

#[cfg(test)]
mod tests {
    use super::{rebase, Checkout};
    use std::path::Path;

    #[test]
    fn a_relative_root_keeps_the_working_tree_spelling() {
        assert_eq!(
            rebase("/tmp/x/main.ya", Path::new("/tmp/x"), Path::new(".")),
            "./main.ya"
        );
        assert_eq!(
            rebase("/tmp/x/a/b.ya", Path::new("/tmp/x"), Path::new("sub")),
            "sub/a/b.ya"
        );
    }

    #[test]
    fn a_file_outside_the_checkout_is_unchanged() {
        assert_eq!(
            rebase("/elsewhere/x.ya", Path::new("/tmp/x"), Path::new(".")),
            "/elsewhere/x.ya"
        );
    }

    #[test]
    fn a_subdirectory_root_maps_into_the_export() {
        let temp = std::env::temp_dir();
        let checkout = Checkout {
            root: temp.join("repo/sub"),
            dir: temp.join("export"),
            top: Some(temp.join("repo")),
        };
        assert_eq!(
            checkout.index_path(&temp.join("repo/sub")),
            temp.join("export/sub")
        );
        assert_eq!(checkout.index_path(&temp.join("repo")), temp.join("export"));
    }
}
