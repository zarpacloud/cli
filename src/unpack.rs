//! The safe unpacker of every archive zarpa extracts (templates,
//! downloaded deployments): no entry may leave the destination (`..`,
//! absolute paths, drive prefixes), links are refused (they could point
//! anywhere), devices and other special entries are skipped, `.zarpa/` is
//! never written, and files are created by zarpa itself (new files, mode
//! 0644 or 0755), never with the archive's own metadata. Entry count and
//! expanded size are capped.
use anyhow::{Context, bail};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

/// Most bytes one archive may expand to.
pub const MAX_EXTRACTED_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Most entries one archive may hold.
pub const MAX_ENTRIES: usize = 100_000;

/// The entry's path relative to the root, or `None` when it would leave it
/// (`..`, an absolute path, a drive prefix).
pub fn safe_relative(p: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(out)
}

/// Whether any component is a folder a template never ships (`.zarpa`).
fn in_zarpa_dir(p: &Path) -> bool {
    p.components().any(|c| c.as_os_str() == ".zarpa")
}

/// Extracts a `.tar.gz` into `dest` (which must be empty). Entries whose
/// path leaves the root are refused (`unsafe path in <what>`),
/// as are links, which could point anywhere; devices and other special
/// entries are skipped, and so is everything under `.zarpa/`. Files are
/// written by this function (new files, mode 0644 or 0755), never by the
/// archive's own metadata.
pub fn unpack_tar_gz(reader: impl Read, dest: &Path, what: &str) -> anyhow::Result<()> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(reader));
    let mut total: u64 = 0;
    for (n, entry) in archive.entries().with_context(|| format!("reading the {what}"))?.enumerate() {
        if n >= MAX_ENTRIES {
            bail!("the {what} has more than {MAX_ENTRIES} entries");
        }
        let mut entry = entry.with_context(|| format!("reading the {what}"))?;
        let raw = entry.path().with_context(|| format!("reading the {what}"))?.into_owned();
        let shown = crate::term::line(&raw.to_string_lossy());
        let Some(rel) = safe_relative(&raw) else { bail!("unsafe path in {what}: {shown}") };
        let kind = entry.header().entry_type();
        if kind.is_symlink() || kind.is_hard_link() {
            bail!("unsafe path in {what}: {shown} (links are not allowed)");
        }
        if rel.as_os_str().is_empty() || in_zarpa_dir(&rel) {
            continue;
        }
        let target = dest.join(&rel);
        if kind.is_dir() {
            std::fs::create_dir_all(&target).with_context(|| format!("cannot create {}", target.display()))?;
            continue;
        }
        if !kind.is_file() {
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).with_context(|| format!("cannot create {}", parent.display()))?;
        }
        let executable = entry.header().mode().is_ok_and(|m| m & 0o111 != 0);
        let mut file = new_file(&target, executable).with_context(|| format!("cannot write {}", target.display()))?;
        // Count the bytes actually written, not a header field: a PAX `size`
        // can differ from the ustar one, so only real bytes are trusted.
        let left = MAX_EXTRACTED_BYTES - total;
        let written = std::io::copy(&mut (&mut entry).take(left + 1), &mut file)
            .with_context(|| format!("cannot write {}", target.display()))?;
        total += written;
        if total > MAX_EXTRACTED_BYTES {
            bail!("the {what} expands to more than {MAX_EXTRACTED_BYTES} bytes");
        }
    }
    Ok(())
}

/// A new file (never an existing one, never through a link).
pub(crate) fn new_file(path: &Path, executable: bool) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(if executable { 0o755 } else { 0o644 });
    }
    #[cfg(not(unix))]
    let _ = executable;
    opts.open(path)
}
