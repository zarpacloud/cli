//! Config fixes: the edits detection proposes (`crate::detect::FixProposal`),
//! turned into patches a person (or an agent) can read as a unified diff
//! before anything is written.
//!
//! [`plan`] reads the files and computes each patch with a small text
//! patcher for the shapes configs usually have (`const nextConfig = {`,
//! `export default {`, `module.exports = {`, `defineConfig({`,
//! `adapter: adapter()`). A shape it does not recognize gets the exact
//! manual edit instead of a patch: a guessed edit would be worse than none.
//!
//! [`apply`] writes patches only when nothing changed since the plan (the
//! SHA-256 of each file is checked), refuses files with uncommitted git
//! changes unless allowed (the person's work and ours stay apart), never
//! writes outside the folder, under `node_modules` or through a symbolic
//! link, and replaces each file through a fresh temp file and a rename.
pub mod astro;
pub mod diff;
pub mod next;
pub mod node_port;
pub mod pkgjson;
pub mod remix;
pub mod sveltekit;

use crate::detect::{Detection, FixProposal};
use anyhow::{Context, bail};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::path::{Component, Path, PathBuf};

/// One file's change for one fix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Patch {
    /// The detection fix it belongs to.
    pub fix: String,
    /// `true` for a choice instead of the recommended fix.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub alternative: bool,
    /// Relative to the folder given to [`plan`] and [`apply`].
    pub file: String,
    /// SHA-256 (hex) of the file when planned; `None` for a new file.
    pub before_sha256: Option<String>,
    /// Empty when `manual` is set.
    pub unified_diff: String,
    /// The edit to make by hand when the shape is not one the patcher knows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manual: Option<String>,
    /// The whole new content (`None` with `manual`).
    #[serde(skip)]
    pub after: Option<String>,
}

/// Whether [`apply`] may touch files with uncommitted git changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AllowDirty {
    #[default]
    No,
    Yes,
}

/// What a patcher returns for one file.
pub enum Edit {
    /// The new content.
    Content(String),
    /// Nothing to do: the file already has it.
    Noop,
    /// The edit to make by hand.
    Manual(String),
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// Reads `rel` below `dir` when no link is on the way: `Ok(None)` when it
/// does not exist.
pub fn read_inside(dir: &Path, rel: &str) -> anyhow::Result<Option<String>> {
    let path = checked_path(dir, rel)?;
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("cannot read {rel}")),
        Ok(m) if !m.is_file() => bail!("{rel} is not a regular file"),
        Ok(_) => Ok(Some(std::fs::read_to_string(&path).with_context(|| format!("cannot read {rel}"))?)),
    }
}

/// `dir/rel` for a plain relative path that stays inside `dir`, is not
/// under `node_modules`, and has no symbolic link on the way (the last
/// component may be missing).
pub fn checked_path(dir: &Path, rel: &str) -> anyhow::Result<PathBuf> {
    let p = Path::new(rel);
    if rel.is_empty() || p.components().any(|c| !matches!(c, Component::Normal(_))) {
        bail!("{} is not a path inside the folder", crate::term::line(rel));
    }
    if p.components().any(|c| c.as_os_str() == "node_modules") {
        bail!("{} is under node_modules, which zarpa never edits", crate::term::line(rel));
    }
    let mut at = dir.to_path_buf();
    for c in p.components() {
        at.push(c);
        match std::fs::symlink_metadata(&at) {
            Ok(m) if m.file_type().is_symlink() => {
                bail!("{} goes through a symbolic link; zarpa does not write through links", crate::term::line(rel))
            }
            _ => {}
        }
    }
    Ok(at)
}

/// The patches for every fix of `d`, computed against the files in `dir`
/// (the repository; a monorepo app's files are under its `root`). Fixes
/// that are already in place give no patch.
pub fn plan(d: &Detection, dir: &Path) -> Vec<Patch> {
    let root = d.plan.as_ref().map_or(".", |p| p.root.as_str());
    let app = if root == "." { dir.to_path_buf() } else { dir.join(root) };
    let prefix = |f: &str| if root == "." { f.to_string() } else { format!("{root}/{f}") };
    let mut out = Vec::new();
    for fix in &d.fixes {
        for (file, edit) in edits(fix, &app) {
            let rel = prefix(&file);
            let before = read_inside(dir, &rel).ok().flatten();
            let mut p = Patch {
                fix: fix.id.clone(),
                alternative: fix.alternative,
                file: rel.clone(),
                before_sha256: before.as_deref().map(|b| sha256_hex(b.as_bytes())),
                unified_diff: String::new(),
                manual: None,
                after: None,
            };
            match edit {
                Edit::Noop => continue,
                Edit::Manual(m) => p.manual = Some(m),
                Edit::Content(after) => {
                    p.unified_diff = diff::unified(&rel, before.as_deref().unwrap_or(""), &after);
                    p.after = Some(after);
                }
            }
            out.push(p);
        }
    }
    out
}

/// The edits of one fix, per file (relative to the app folder).
fn edits(fix: &FixProposal, app: &Path) -> Vec<(String, Edit)> {
    let read = |f: &str| read_inside(app, f).ok().flatten();
    match fix.id.as_str() {
        "next_standalone" => {
            vec![(fix.file.clone(), next::set_output(read(&fix.file).as_deref(), &fix.file, "standalone"))]
        }
        "next_export" => vec![(fix.file.clone(), next::set_output(read(&fix.file).as_deref(), &fix.file, "export"))],
        "next_images_unoptimized" => {
            vec![(fix.file.clone(), next::images_unoptimized(read(&fix.file).as_deref(), &fix.file))]
        }
        "sveltekit_adapter_node" => {
            sveltekit::adapter_node(&fix.file, read(&fix.file).as_deref(), read("package.json").as_deref())
        }
        "astro_adapter_node" => {
            astro::adapter_node(&fix.file, read(&fix.file).as_deref(), read("package.json").as_deref())
        }
        "env_port" => vec![(fix.file.clone(), node_port::env_port(read(&fix.file).as_deref(), &fix.file))],
        "add_serve_package" => vec![("package.json".into(), remix::add_serve(read("package.json").as_deref()))],
        other => vec![(fix.file.clone(), Edit::Manual(format!("{}: {}", other, fix.summary)))],
    }
}

/// Writes `patches` (the ones with content) into `dir`, all or none: every
/// check runs before the first write. Returns the files written.
pub fn apply(dir: &Path, patches: &[Patch], dirty: AllowDirty) -> anyhow::Result<Vec<PathBuf>> {
    let todo: Vec<&Patch> = patches.iter().filter(|p| p.after.is_some()).collect();
    let mut checked = Vec::with_capacity(todo.len());
    for p in &todo {
        let path = checked_path(dir, &p.file)?;
        let now = read_inside(dir, &p.file)?;
        let now_sha = now.as_deref().map(|b| sha256_hex(b.as_bytes()));
        if now_sha != p.before_sha256 {
            bail!("{} changed since the fix was planned; run again to see a fresh diff", crate::term::line(&p.file));
        }
        if dirty == AllowDirty::No && now.is_some() && crate::git::is_dirty(dir, &p.file) {
            bail!(
                "{} has uncommitted changes; commit or stash them first, or pass --allow-dirty to edit it anyway",
                crate::term::line(&p.file)
            );
        }
        checked.push(path);
    }
    // Two fixes on one file: the later patch was planned against the same
    // original, so it would silently drop the first. Refuse instead.
    let mut seen = std::collections::HashSet::new();
    for p in &todo {
        if !seen.insert(p.file.as_str()) {
            bail!("two fixes edit {}; apply one, then run again", crate::term::line(&p.file));
        }
    }
    for (p, path) in todo.iter().zip(&checked) {
        write_replace(path, p.after.as_deref().unwrap_or_default())?;
    }
    Ok(checked)
}

/// Replaces `path` through a fresh sibling temp file (`O_EXCL |
/// O_NOFOLLOW`, the old mode kept) and a rename.
fn write_replace(path: &Path, text: &str) -> anyhow::Result<()> {
    write_replace_bytes(path, text.as_bytes(), 0o644)
}

/// Writes `bytes` to `path` without ever following a link: a stale temp
/// path (or a link planted there) is removed, the temp is created with
/// `O_EXCL | O_NOFOLLOW`, synced, and renamed over `path` (a rename replaces
/// the name, it never follows it). An existing file keeps its mode; a new
/// one gets `new_mode` (Unix).
pub(crate) fn write_replace_bytes(path: &Path, bytes: &[u8], new_mode: u32) -> anyhow::Result<()> {
    use std::io::Write;
    let parent = path.parent().context("a file has a folder")?;
    if !parent.exists() {
        std::fs::create_dir_all(parent).with_context(|| format!("cannot create {}", parent.display()))?;
    }
    let name = path.file_name().and_then(|n| n.to_str()).context("a file name")?;
    let tmp = parent.join(format!(".{name}.zarpa-tmp"));
    // remove_file removes a link itself, never its target.
    let _ = std::fs::remove_file(&tmp);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        let mode = std::fs::symlink_metadata(path).map_or(new_mode, |m| m.mode() & 0o777);
        opts.mode(mode).custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(not(unix))]
    let _ = new_mode;
    let mut f = opts.open(&tmp).with_context(|| format!("cannot write {}", tmp.display()))?;
    let written = f.write_all(bytes).and_then(|()| f.sync_all());
    drop(f);
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("cannot write {}", tmp.display()));
    }
    #[cfg(unix)]
    {
        // The umask may have narrowed the create mode: set it exactly.
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let mode = std::fs::symlink_metadata(path).map_or(new_mode, |m| m.mode() & 0o777);
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode));
    }
    std::fs::rename(&tmp, path).with_context(|| format!("cannot write {}", path.display()))
}

/// A light syntax check of JS/TS/JSON text: brackets balance and every
/// string, template literal and comment is closed. Patched files must pass
/// it (and must have passed before).
pub fn balanced(src: &str) -> bool {
    let b = src.as_bytes();
    let mut stack: Vec<u8> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            q @ (b'"' | b'\'' | b'`') => {
                i += 1;
                while i < b.len() && b[i] != q {
                    if b[i] == b'\\' {
                        i += 1;
                    } else if q != b'`' && b[i] == b'\n' {
                        return false;
                    }
                    i += 1;
                }
                if i >= b.len() {
                    return false;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                if i + 1 >= b.len() {
                    return false;
                }
                i += 1;
            }
            o @ (b'(' | b'[' | b'{') => stack.push(o),
            c @ (b')' | b']' | b'}') => {
                let want = match c {
                    b')' => b'(',
                    b']' => b'[',
                    _ => b'{',
                };
                if stack.pop() != Some(want) {
                    return false;
                }
            }
            _ => {}
        }
        i += 1;
    }
    stack.is_empty()
}

/// The indentation of the first non-blank line after byte `at`, else two
/// spaces.
pub(crate) fn indent_after(src: &str, at: usize) -> String {
    src[at..]
        .lines()
        .skip(1)
        .find(|l| !l.trim().is_empty() && !l.trim_start().starts_with('}'))
        .map(|l| l.chars().take_while(|c| *c == ' ' || *c == '\t').collect())
        .unwrap_or_else(|| "  ".into())
}

/// Inserts `prop` (without trailing comma) as the first property of the
/// object literal whose `{` is at byte `brace`.
pub(crate) fn insert_first_prop(src: &str, brace: usize, prop: &str) -> String {
    let after = &src[brace + 1..];
    let rest = after.trim_start_matches([' ', '\t']);
    if rest.starts_with('}') {
        // `{}` → `{ prop }`
        let close = brace + 1 + (after.len() - rest.len());
        return format!("{} {prop} {}", &src[..=brace], &src[close..]);
    }
    if rest.starts_with('\n') || rest.starts_with("\r\n") {
        let indent = indent_after(src, brace);
        return format!("{}\n{indent}{prop},{}", &src[..=brace], &src[brace + 1..]);
    }
    // `{ a: 1 }` on one line.
    format!("{} {prop},{}", &src[..=brace], &src[brace + 1..])
}

/// `src` with every comment replaced by spaces (newlines kept), so byte
/// offsets found in the result are offsets in `src`. Strings and template
/// literals are kept.
pub fn blank_comments(src: &str) -> String {
    let b = src.as_bytes();
    let mut out = b.to_vec();
    let mut i = 0;
    let mut quote: Option<u8> = None;
    let blank = |out: &mut Vec<u8>, from: usize, to: usize| {
        for c in &mut out[from..to] {
            if *c != b'\n' {
                *c = b' ';
            }
        }
    };
    while i < b.len() {
        let c = b[i];
        if let Some(q) = quote {
            if c == b'\\' {
                i += 2;
                continue;
            }
            if c == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match c {
            b'"' | b'\'' | b'`' => quote = Some(c),
            b'/' if b.get(i + 1) == Some(&b'/') => {
                let start = i;
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                blank(&mut out, start, i);
                continue;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                let start = i;
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(b.len());
                blank(&mut out, start, i);
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    // Only ASCII bytes inside comments were replaced by ASCII spaces; a
    // multi-byte character in a comment is blanked whole, so this holds.
    String::from_utf8(out).unwrap_or_else(|_| src.to_string())
}
