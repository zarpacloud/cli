//! Finds Zarpa keys and agent tokens where they must never be: in build
//! output that reaches the browser and in any file git could commit.
//!
//! Scanned: every file, all of `.next` included (prerendered HTML and RSC
//! payloads under `.next/server/app` are served as they are), except
//! `.git`, `node_modules`, `.next/cache`, symbolic links and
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
    scan(dir, MAX_SCANNED_FILES).findings
}

/// A scan's result: the findings, and whether it stopped at the file limit
/// (then a clean result proves nothing and doctor says so).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scan {
    pub findings: Vec<LocalFinding>,
    pub truncated: bool,
}

/// Scans at most `max_files` files under `dir`.
pub fn scan(dir: &Path, max_files: usize) -> Scan {
    let mut findings = Vec::new();
    let mut budget = max_files;
    let truncated = walk(dir, dir, &mut findings, &mut budget);
    findings.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
    Scan { findings, truncated }
}

/// `.zarpa/credentials.json` (and its temp file) holds the seed logins and
/// the server key on purpose, private (0600, owned by the user) and
/// git-ignored. A copy that is not private (force-committed, then checked
/// out 0644) is scanned like any file.
fn private_zarpa_file(rel: &Path, path: &Path) -> bool {
    let named = rel == Path::new(".zarpa/credentials.json") || rel == Path::new(".zarpa/credentials.json.tmp");
    named && crate::envfile::Credentials::is_private_file(path)
}

/// The 1-based lines of `bytes` that hold a real key or token, wherever
/// they are (no `.env*.local` exception): what `zarpa mcp`'s `deploy_dir`
/// checks in every file it is about to upload.
pub fn key_lines(bytes: &[u8]) -> Vec<usize> {
    KEY_RE
        .captures_iter(bytes)
        .filter_map(|caps| {
            let (m, body) = (caps.get(0)?, caps.get(2)?);
            real_key(body.as_bytes()).then(|| bytes[..m.start()].iter().filter(|b| **b == b'\n').count() + 1)
        })
        .collect()
}

/// Tokens and private keys of other services that must never ship in an
/// upload, each with the kind named in a finding.
static SECRET_RES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    [
        (r"npm_[A-Za-z0-9]{36}", "npm token"),
        (r"gh[pousr]_[A-Za-z0-9]{36}", "GitHub token"),
        (r"github_pat_[A-Za-z0-9_]{22,}", "GitHub token"),
        (r"(AKIA|ASIA)[0-9A-Z]{16}", "AWS access key"),
        (r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY( BLOCK)?-----", "private key"),
    ]
    .into_iter()
    .map(|(re, kind)| (Regex::new(&format!(r"(^|[^A-Za-z0-9_]){re}")).expect("secret regex"), kind))
    .collect()
});

/// The 1-based lines of `bytes` holding a token or private key of another
/// service (npm, GitHub, AWS, PEM private keys), with its kind. Code
/// uploads (`crate::pack`) block on them like on Zarpa keys.
pub fn secret_lines(bytes: &[u8]) -> Vec<(usize, &'static str)> {
    let mut out: Vec<(usize, &'static str)> = SECRET_RES
        .iter()
        .flat_map(|(re, kind)| {
            re.find_iter(bytes).map(move |m| (bytes[..m.end()].iter().filter(|b| **b == b'\n').count() + 1, *kind))
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

fn real_key(body: &[u8]) -> bool {
    body.iter().collect::<BTreeSet<_>>().len() >= MIN_DISTINCT
}

/// Returns `true` when the file budget ran out before the walk finished.
fn walk(root: &Path, dir: &Path, out: &mut Vec<LocalFinding>, budget: &mut usize) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else { return false };
    for entry in entries.flatten() {
        if *budget == 0 {
            return true;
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
            if walk(root, &path, out, budget) {
                return true;
            }
        } else if meta.is_file() && meta.len() <= MAX_SCANNED_BYTES && !private_zarpa_file(&rel, &path) {
            *budget -= 1;
            let Ok(bytes) = std::fs::read(&path) else { continue };
            let env_local = is_env_local(&name);
            for caps in KEY_RE.captures_iter(&bytes) {
                let (Some(m), Some(body)) = (caps.get(0), caps.get(2)) else { continue };
                if !real_key(body.as_bytes()) {
                    continue;
                }
                let line_start = bytes[..m.start()].iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
                // dotenv (and Next.js) accept an optional `export ` before the name.
                let line = bytes[line_start..].trim_ascii_start();
                let line = line
                    .strip_prefix(b"export")
                    .filter(|r| r.first().is_some_and(u8::is_ascii_whitespace))
                    .map_or(line, <[u8]>::trim_ascii_start);
                let public_env = env_local && line.starts_with(b"NEXT_PUBLIC_");
                if env_local && !public_env {
                    continue;
                }
                let line = bytes[..m.start()].iter().filter(|b| **b == b'\n').count() + 1;
                out.push(LocalFinding { path: rel.clone(), line, public_env });
            }
        }
    }
    false
}
