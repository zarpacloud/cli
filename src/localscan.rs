//! Finds Zarpa keys and agent tokens where they must never be: in build
//! output that reaches the browser and in any file git could commit.
//!
//! Scanned: every file, all of `.next` included (prerendered HTML and RSC
//! payloads under `.next/server/app` are served as they are), except
//! `.git`, `node_modules`, `.next/cache` (ruling C21), symbolic links and
//! the private `.zarpa/credentials.json`.
//! In `.env*.local`, where keys belong, only `NEXT_PUBLIC_*` lines count:
//! Next.js sends those to every browser. Findings name the file and line,
//! never the key.
use crate::source::is_env_local;
use regex::bytes::Regex;
use serde::Serialize;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// Project keys and agent tokens (engine formats: prefix + 48 `[a-z0-9]`).
static KEY_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new("(zk|zat)_([a-z0-9]{48})").expect("key regex"));
/// Files larger than this are not read (media, archives).
pub const MAX_SCANNED_BYTES: u64 = 32 * 1024 * 1024;
/// Most files one scan reads (a scan started in a home folder stops here).
pub const MAX_SCANNED_FILES: usize = 100_000;
/// A real key body has many distinct characters; `zk_xxxx…` placeholders
/// in docs have few and are not keys.
const MIN_DISTINCT: usize = 8;

/// A key found in a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LocalFinding {
    /// Relative to the scanned folder.
    pub path: PathBuf,
    /// 1-based.
    pub line: usize,
    /// In a `NEXT_PUBLIC_*` line of a `.env*.local` file.
    pub public_env: bool,
}

/// Every key or token under `dir`, in path order.
pub fn scan_for_keys(dir: &Path) -> Vec<LocalFinding> {
    let mut out = Vec::new();
    let mut budget = MAX_SCANNED_FILES;
    walk(dir, dir, &mut out, &mut budget);
    out.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
    out
}

/// `.zarpa/credentials.json` (and its temp file) holds the seed logins and
/// the server key on purpose: mode 0600, git-ignored, checked on open.
fn private_zarpa_file(rel: &Path) -> bool {
    rel == Path::new(".zarpa/credentials.json") || rel == Path::new(".zarpa/credentials.json.tmp")
}

fn real_key(body: &[u8]) -> bool {
    body.iter().collect::<BTreeSet<_>>().len() >= MIN_DISTINCT
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<LocalFinding>, budget: &mut usize) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        if *budget == 0 {
            return;
        }
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let rel = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
        if meta.is_dir() {
            if name == ".git" || name == "node_modules" || rel == Path::new(".next/cache") {
                continue;
            }
            walk(root, &path, out, budget);
        } else if meta.is_file() && meta.len() <= MAX_SCANNED_BYTES && !private_zarpa_file(&rel) {
            *budget -= 1;
            let Ok(bytes) = std::fs::read(&path) else { continue };
            let env_local = is_env_local(&name);
            for caps in KEY_RE.captures_iter(&bytes) {
                let (Some(m), Some(body)) = (caps.get(0), caps.get(2)) else { continue };
                if !real_key(body.as_bytes()) {
                    continue;
                }
                let line_start = bytes[..m.start()].iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
                let public_env = env_local && bytes[line_start..].trim_ascii_start().starts_with(b"NEXT_PUBLIC_");
                if env_local && !public_env {
                    continue;
                }
                let line = bytes[..m.start()].iter().filter(|b| **b == b'\n').count() + 1;
                out.push(LocalFinding { path: rel.clone(), line, public_env });
            }
        }
    }
}
