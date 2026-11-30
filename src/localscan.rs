//! Finds Zarpa keys and agent tokens where they must never be: in the
//! browser bundle (`.next/static`) and in any file git could commit.
//!
//! Skipped: `.git`, `node_modules`, `.env*.local` (where keys belong), the
//! rest of `.next` (server output and caches) and symbolic links. Findings
//! name the file and line, never the key.
use crate::source::is_env_local;
use regex::bytes::Regex;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// Project keys and agent tokens (engine formats: prefix + 48 `[a-z0-9]`).
static KEY_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new("(zk|zat)_[a-z0-9]{48}").expect("key regex"));
/// Files larger than this are not read (media, archives).
pub const MAX_SCANNED_BYTES: u64 = 32 * 1024 * 1024;

/// A key found in a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LocalFinding {
    /// Relative to the scanned folder.
    pub path: PathBuf,
    /// 1-based.
    pub line: usize,
}

/// Every key or token under `dir`, in path order.
pub fn scan_for_keys(dir: &Path) -> Vec<LocalFinding> {
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
    out
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<LocalFinding>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let rel = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
        if meta.is_dir() {
            if name == ".git" || name == "node_modules" {
                continue;
            }
            // Inside `.next`, only `static` reaches the browser.
            if rel.starts_with(".next") && rel != Path::new(".next") && !rel.starts_with(".next/static") {
                continue;
            }
            walk(root, &path, out);
        } else if meta.is_file() && !is_env_local(&name) && meta.len() <= MAX_SCANNED_BYTES {
            let Ok(bytes) = std::fs::read(&path) else { continue };
            for m in KEY_RE.find_iter(&bytes) {
                let line = bytes[..m.start()].iter().filter(|b| **b == b'\n').count() + 1;
                out.push(LocalFinding { path: rel.clone(), line });
            }
        }
    }
}
