//! The bounded, read-only walk the compatibility scan reads: source files
//! (`.js .ts .jsx .tsx .mjs .cjs .svelte .vue .astro`) and the few config
//! files the rules look at, never following a link, skipping dependencies
//! and build outputs, at most [`MAX_TOTAL_BYTES`] in all.
use std::path::Path;

/// Bytes the scan reads in all.
pub const MAX_TOTAL_BYTES: u64 = 5 * 1024 * 1024;
/// Largest single file read.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;

const EXTS: [&str; 10] = ["js", "jsx", "ts", "tsx", "mjs", "cjs", "svelte", "vue", "astro", "sql"];
/// Extra file names the rules read.
const NAMES: [&str; 1] = ["firestore.rules"];

/// What the walk read, and whether it stopped early.
#[derive(Debug, Default)]
pub struct Files {
    /// `(relative path, text)`, sorted by path.
    pub files: Vec<(String, String)>,
    pub truncated: bool,
}

pub fn walk(dir: &Path) -> Files {
    let mut out = Files::default();
    let mut total = 0u64;
    let mut stack = vec![(dir.to_path_buf(), String::new())];
    while let Some((d, rel)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else { continue };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for e in entries {
            let Ok(ft) = e.file_type() else { continue };
            let Some(name) = e.file_name().to_str().map(str::to_string) else { continue };
            let path = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                if !crate::detect::SKIP_DIRS.contains(&name.as_str()) {
                    stack.push((e.path(), path));
                }
                continue;
            }
            let ext = name.rsplit_once('.').map_or("", |(_, x)| x);
            if !ft.is_file() || !(EXTS.contains(&ext) || NAMES.contains(&name.as_str())) {
                continue;
            }
            let len = e.metadata().map_or(u64::MAX, |m| m.len());
            if len > MAX_FILE_BYTES {
                continue;
            }
            if total + len > MAX_TOTAL_BYTES {
                out.truncated = true;
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(e.path()) {
                total += len;
                out.files.push((path, text));
            }
        }
    }
    out.files.sort_by(|a, b| a.0.cmp(&b.0));
    out
}
