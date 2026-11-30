//! Where templates come from: a local folder or a `.tar.gz` (by default the
//! public `zarpa-templates` repository), laid out as `index.json` plus
//! `templates/<id>/`.
//!
//! A template is someone else's code, so nothing in it may reach outside
//! its folder: archive entries that leave the root, links, devices and
//! `.zarpa/` (a planted project file or credentials) are refused or skipped,
//! and a copy never follows a symbolic link.
use crate::endpoint::Endpoint;
use crate::http::USER_AGENT;
use crate::manifest::Localized;
use anyhow::{Context, bail};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

/// The public template collection.
pub const DEFAULT_SOURCE: &str = "https://codeload.github.com/OmeniusCorp/zarpa-templates/tar.gz/refs/heads/main";
/// Environment variable overriding [`DEFAULT_SOURCE`].
pub const SOURCE_ENV: &str = "ZARPA_TEMPLATES_SOURCE";
/// Largest archive download.
pub const MAX_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;
/// Largest total size once extracted (a gzip bomb stops here).
pub const MAX_EXTRACTED_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Most entries an archive may hold.
pub const MAX_ENTRIES: usize = 100_000;

/// Names a template copy never takes along: dependencies, build output,
/// local runs, and anything `zarpa` writes itself (`.zarpa`).
const SKIPPED_DIRS: [&str; 5] = ["node_modules", ".next", ".zarpa", ".work", ".git"];

static NAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("^[a-z0-9][a-z0-9-]{1,38}[a-z0-9]$").expect("template name regex"));

/// A template id that is safe as a folder name and a path segment.
pub fn template_name_ok(name: &str) -> bool {
    NAME_RE.is_match(name)
}

/// Where the templates are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Dir(PathBuf),
    Tarball(String),
}

impl Source {
    /// `--source`, then `ZARPA_TEMPLATES_SOURCE`, then [`DEFAULT_SOURCE`].
    pub fn resolve(flag: Option<&str>) -> Source {
        Source::resolve_with(flag, std::env::var(SOURCE_ENV).ok().as_deref())
    }

    pub fn resolve_with(flag: Option<&str>, env: Option<&str>) -> Source {
        let raw = flag.or(env).filter(|s| !s.trim().is_empty()).unwrap_or(DEFAULT_SOURCE).trim();
        if raw.starts_with("https://") || raw.starts_with("http://") {
            Source::Tarball(raw.to_string())
        } else {
            Source::Dir(PathBuf::from(raw))
        }
    }

    /// Makes the source readable on disk: a folder as is, an archive
    /// downloaded and extracted into a temp folder kept by the result.
    pub fn open(&self) -> anyhow::Result<SourceRoot> {
        match self {
            Source::Dir(p) => {
                if !p.is_dir() {
                    bail!("template source {} is not a folder", p.display());
                }
                Ok(SourceRoot { root: p.clone(), _tmp: None })
            }
            Source::Tarball(url) => {
                let tmp = tempfile::tempdir().context("cannot create a temp folder for the templates")?;
                let data = download(url)?;
                extract_tar_gz(&data[..], tmp.path())?;
                let root = archive_root(tmp.path())?;
                Ok(SourceRoot { root, _tmp: Some(tmp) })
            }
        }
    }
}

/// An opened source; an extracted archive lives as long as this value.
#[derive(Debug)]
pub struct SourceRoot {
    root: PathBuf,
    _tmp: Option<tempfile::TempDir>,
}

impl SourceRoot {
    pub fn path(&self) -> &Path {
        &self.root
    }

    /// `templates/<id>`, after checking the id.
    pub fn template_dir(&self, id: &str) -> anyhow::Result<PathBuf> {
        if !template_name_ok(id) {
            bail!("\"{}\" is not a template name (a-z, 0-9 and -, 3-40 characters)", crate::term::line(id));
        }
        let dir = self.root.join("templates").join(id);
        match std::fs::symlink_metadata(&dir) {
            Ok(m) if m.is_dir() => Ok(dir),
            Ok(_) => bail!("template {id} is not a folder in the source"),
            Err(_) => bail!("there is no template {id} in the source; run zarpa templates to list them"),
        }
    }

    /// The source's `index.json` (a JSON array).
    pub fn index(&self) -> anyhow::Result<Vec<IndexEntry>> {
        let path = self.root.join("index.json");
        let text = std::fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))?;
        serde_json::from_str(&text).with_context(|| format!("{} is not a template index", path.display()))
    }
}

/// One template in `index.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexEntry {
    pub id: String,
    pub name: Localized,
    pub description: Localized,
    pub requires: Vec<String>,
    pub category: String,
}

/// Downloads an archive. Only https (or http to this machine) and no
/// credentials: the source may be anyone's server.
fn download(url: &str) -> anyhow::Result<Vec<u8>> {
    Endpoint::parse(url).map_err(|e| anyhow::anyhow!("template source: {e}"))?;
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(300))
        .user_agent(USER_AGENT)
        // No secret travels with this request, so following redirects
        // (github.com → codeload) is safe; https is still required below.
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() > 5 || attempt.url().scheme() != "https" {
                attempt.stop()
            } else {
                attempt.follow()
            }
        }))
        .build()
        .context("cannot start the HTTP client")?;
    let resp = client.get(url).send().with_context(|| format!("cannot download the templates from {url}"))?;
    if !resp.status().is_success() {
        bail!("downloading the templates from {url} answered {}", resp.status());
    }
    let mut data = Vec::new();
    resp.take(MAX_ARCHIVE_BYTES + 1).read_to_end(&mut data).context("downloading the templates")?;
    if data.len() as u64 > MAX_ARCHIVE_BYTES {
        bail!("the template archive is larger than {MAX_ARCHIVE_BYTES} bytes");
    }
    Ok(data)
}

/// The archive's single top folder (`zarpa-templates-main/`), or `dir`.
fn archive_root(dir: &Path) -> anyhow::Result<PathBuf> {
    if dir.join("index.json").exists() || dir.join("templates").is_dir() {
        return Ok(dir.to_path_buf());
    }
    let entries: Vec<PathBuf> = std::fs::read_dir(dir)?.filter_map(Result::ok).map(|e| e.path()).collect();
    match entries.as_slice() {
        [only] if only.is_dir() => Ok(only.clone()),
        _ => bail!("the template archive has no index.json"),
    }
}

/// The entry's path relative to the root, or `None` when it would leave it
/// (`..`, an absolute path, a drive prefix).
fn safe_relative(p: &Path) -> Option<PathBuf> {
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
/// path leaves the root are refused (`unsafe path in template archive`),
/// as are links, which could point anywhere; devices and other special
/// entries are skipped, and so is everything under `.zarpa/`. Files are
/// written by this function (new files, mode 0644 or 0755), never by the
/// archive's own metadata.
pub fn extract_tar_gz(reader: impl Read, dest: &Path) -> anyhow::Result<()> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(reader));
    let mut total: u64 = 0;
    for (n, entry) in archive.entries().context("reading the template archive")?.enumerate() {
        if n >= MAX_ENTRIES {
            bail!("the template archive has more than {MAX_ENTRIES} entries");
        }
        let mut entry = entry.context("reading the template archive")?;
        let raw = entry.path().context("reading the template archive")?.into_owned();
        let shown = crate::term::line(&raw.to_string_lossy());
        let Some(rel) = safe_relative(&raw) else { bail!("unsafe path in template archive: {shown}") };
        let kind = entry.header().entry_type();
        if kind.is_symlink() || kind.is_hard_link() {
            bail!("unsafe path in template archive: {shown} (links are not allowed)");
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
            bail!("the template archive expands to more than {MAX_EXTRACTED_BYTES} bytes");
        }
    }
    Ok(())
}

/// A new file (never an existing one, never through a link).
fn new_file(path: &Path, executable: bool) -> std::io::Result<std::fs::File> {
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

/// Opens a file for reading without following a link swapped in after the check.
fn open_no_follow(path: &Path) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    opts.open(path)
}

/// `.env.local`, `.env.development.local`, ...: local secrets, never copied.
pub fn is_env_local(name: &str) -> bool {
    name.starts_with(".env") && name.ends_with(".local")
}

/// Copies a template into `dest`, which must not exist or be empty. Skips
/// `node_modules`, `.next`, `.zarpa`, `.work`, `.git` and `.env*.local`.
/// A symbolic link in the template is an error: following it could copy
/// files from outside the template.
pub fn copy_template(src: &Path, dest: &Path) -> anyhow::Result<()> {
    match std::fs::read_dir(dest) {
        Ok(mut entries) => {
            if entries.next().is_some() {
                bail!("{} is not empty; pick another --dir", dest.display());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir_all(dest).with_context(|| format!("cannot create {}", dest.display()))?;
        }
        Err(e) => return Err(e).with_context(|| format!("cannot use {} as the project folder", dest.display())),
    }
    copy_dir(src, dest, src)
}

fn copy_dir(src: &Path, dest: &Path, root: &Path) -> anyhow::Result<()> {
    let mut entries: Vec<_> =
        std::fs::read_dir(src).with_context(|| format!("cannot read {}", src.display()))?.collect::<Result<_, _>>()?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let path = entry.path();
        // `.zarpa` is zarpa's own state, whatever its type: never taken along.
        if name_str == ".zarpa" {
            continue;
        }
        let meta = std::fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            let rel = path.strip_prefix(root).unwrap_or(&path);
            bail!(
                "the template has a symbolic link ({}); templates cannot contain links",
                crate::term::line(&rel.display().to_string())
            );
        }
        if meta.is_dir() {
            if SKIPPED_DIRS.contains(&name_str.as_ref()) {
                continue;
            }
            let to = dest.join(&name);
            std::fs::create_dir(&to).with_context(|| format!("cannot create {}", to.display()))?;
            copy_dir(&path, &to, root)?;
        } else if meta.is_file() {
            if is_env_local(&name_str) {
                continue;
            }
            let to = dest.join(&name);
            #[cfg(unix)]
            let executable = {
                use std::os::unix::fs::PermissionsExt;
                meta.permissions().mode() & 0o111 != 0
            };
            #[cfg(not(unix))]
            let executable = false;
            let mut out = new_file(&to, executable).with_context(|| format!("cannot write {}", to.display()))?;
            let mut input = open_no_follow(&path).with_context(|| format!("cannot read {}", path.display()))?;
            std::io::copy(&mut input, &mut out).with_context(|| format!("cannot write {}", to.display()))?;
        }
    }
    Ok(())
}
