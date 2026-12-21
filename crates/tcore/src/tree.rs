// SPDX-License-Identifier: GPL-2.0-or-later
//! Recursive config file listing with the same skip rules as Portage's
//! `_recursive_file_list`: names beginning `.` or ending `~` are skipped,
//! VCS directories are skipped, symlinks are followed, entries sort by path.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

const VCS_DIRS: &[&str] = &["CVS", "RCS", "SCCS", ".bzr", ".git", ".hg", ".svn"];

fn keep_name(name: &str) -> bool {
    !name.starts_with('.') && !name.ends_with('~')
}

/// All regular files under `path` (or `path` itself if it is a file), in
/// Portage's order.
pub fn recursive_files(path: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    walk(path, &mut out, &mut seen);
    out
}

fn walk(path: &Path, out: &mut Vec<PathBuf>, seen: &mut HashSet<PathBuf>) {
    let Ok(meta) = fs::metadata(path) else { return }; // follows symlinks
    if meta.is_dir() {
        if let Ok(canon) = fs::canonicalize(path) {
            if !seen.insert(canon) {
                return; // symlink loop
            }
        }
        let Ok(rd) = fs::read_dir(path) else { return };
        let mut children: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
        children.sort();
        for c in children {
            let name = c.file_name().and_then(|s| s.to_str()).unwrap_or("").to_string();
            if !keep_name(&name) {
                continue;
            }
            let Ok(m) = fs::metadata(&c) else { continue };
            if m.is_dir() {
                if VCS_DIRS.contains(&name.as_str()) {
                    continue;
                }
                walk(&c, out, seen);
            } else if m.is_file() {
                out.push(c);
            }
        }
    } else if meta.is_file() {
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if keep_name(name) {
            out.push(path.to_path_buf());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tmp(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "tcore-tree-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn skips_dot_and_tilde_names_and_vcs_dirs() {
        let root = tmp("skip");
        let dir = root.join("package.use");
        fs::create_dir_all(dir.join("sci-ml/ggml")).unwrap();
        fs::write(dir.join("sci-ml/ggml/ggml-1.2.3"), "=sci-ml/ggml-1.2.3 foo\n").unwrap();
        fs::write(dir.join(".hidden"), "x\n").unwrap();
        fs::write(dir.join("old.bak~"), "x\n").unwrap();
        fs::create_dir_all(dir.join(".git")).unwrap();
        fs::write(dir.join(".git/config"), "x\n").unwrap();
        fs::write(dir.join("sci-ml/ggml/visible"), "y\n").unwrap();
        let files = recursive_files(&dir);
        let names: Vec<String> = files
            .iter()
            .map(|f| f.strip_prefix(&dir).unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["sci-ml/ggml/ggml-1.2.3", "sci-ml/ggml/visible"]);
        let _ = fs::remove_dir_all(&root);
    }
}
