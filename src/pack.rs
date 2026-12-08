//! What leaves this machine when code is deployed: one walk that reads the
//! files of a folder into memory, the secret scan over exactly those bytes,
//! and the `.tar.gz` built from those same bytes. The scan and the upload
//! can therefore never disagree on what is sent.
//!
//! Never taken, at any depth (names compared without case, as macOS and
//! Windows file systems and dotenv do): `.git` and `node_modules`, and the
//! secret files of [`secret_file`]: `.zarpa/` (credentials and project
//! state), `.env*`, package-manager and git credentials, private keys and
//! certificates, `.aws/`, `.ssh/` and `.docker/config.json`. A symbolic
//! link, or anything that is not a plain file or folder, stops the walk:
//! nothing outside the folder can be pulled in through a link.
use crate::localscan;
use std::io::Write;
use std::path::Path;

/// Bound on what one walk reads.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_files: usize,
    pub max_bytes: u64,
    /// The limits in words, for the error ("50 files or 256 KiB").
    pub describe: &'static str,
}

/// Code deployments: the engine refuses archives over 20000 entries or
/// 256 MiB unpacked.
pub const CODE_LIMITS: Limits =
    Limits { max_files: 20_000, max_bytes: 256 * 1024 * 1024, describe: "20000 files or 256 MiB" };

/// Largest compressed archive the engine accepts (functions and sites).
pub const MAX_ARCHIVE_BYTES: usize = 30_000_000;

/// One file to upload: its path inside the archive (`/`-separated) and
/// its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackFile {
    pub path: String,
    pub bytes: Vec<u8>,
}

/// What one walk read, and the secret files it left out.
#[derive(Debug, Clone, Default)]
pub struct Collected {
    pub files: Vec<PackFile>,
    /// Paths of the secret files and folders skipped (`dir/` for a folder).
    pub skipped: Vec<String>,
}

/// Folders never uploaded and not worth a notice.
fn quiet_dir(lower: &str) -> bool {
    lower == ".git" || lower == "node_modules"
}

/// A secret file or folder, never uploaded: `rel` is its path below the
/// walked folder, `/`-separated. Compared without case.
pub fn secret_file(rel: &str, is_dir: bool) -> bool {
    let lower = rel.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    if is_dir {
        return matches!(name, ".zarpa" | ".aws" | ".ssh");
    }
    const NAMES: [&str; 4] = [".npmrc", ".pypirc", ".netrc", ".git-credentials"];
    const EXTENSIONS: [&str; 4] = [".pem", ".key", ".p12", ".pfx"];
    name.starts_with(".env")
        || NAMES.contains(&name)
        || EXTENSIONS.iter().any(|e| name.ends_with(e))
        || name.starts_with("id_rsa")
        || name.starts_with("id_ed25519")
        || lower == ".docker/config.json"
        || lower.ends_with("/.docker/config.json")
}

/// Names never uploaded, wherever they are in the tree (a folder named
/// `name`, or a file named `name` at the root): `.git`, `node_modules` and
/// the [`secret_file`]s.
pub fn excluded(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    quiet_dir(&lower) || secret_file(name, true) || secret_file(name, false)
}

/// Reads every file under `dir` (sorted by path), skipping [`excluded`]
/// names. Errors name the offending entry relative to `dir`.
pub fn collect(dir: &Path, limits: Limits) -> Result<Vec<PackFile>, String> {
    collect_report(dir, limits).map(|c| c.files)
}

/// [`collect`], and the secret files it left out.
pub fn collect_report(dir: &Path, limits: Limits) -> Result<Collected, String> {
    let mut out = Collected::default();
    let mut total = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let mut entries: Vec<_> =
            std::fs::read_dir(&d).map_err(|e| format!("cannot read {}: {e}", d.display()))?.flatten().collect();
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for e in entries {
            let name = e.file_name();
            let Some(name) = name.to_str() else {
                return Err(format!(
                    "{} has a name that is not UTF-8",
                    crate::term::line(&e.path().display().to_string())
                ));
            };
            let path = e.path();
            let rel = path.strip_prefix(dir).map_err(|e| e.to_string())?.to_string_lossy().replace('\\', "/");
            let meta = std::fs::symlink_metadata(&path).map_err(|e| format!("{rel}: {e}"))?;
            let is_dir = meta.is_dir();
            if is_dir && quiet_dir(&name.to_ascii_lowercase()) {
                continue;
            }
            // Checked before the link rule: a linked secret is skipped, not followed.
            if secret_file(&rel, is_dir) || (!is_dir && secret_file(&rel, true)) {
                out.skipped.push(if is_dir { format!("{rel}/") } else { rel });
                continue;
            }
            if meta.file_type().is_symlink() {
                return Err(format!("{rel} is a symbolic link: zarpa uploads plain files only"));
            }
            if is_dir {
                stack.push(path);
                continue;
            }
            if !meta.is_file() {
                return Err(format!("{rel} is not a plain file"));
            }
            total += meta.len();
            if out.files.len() >= limits.max_files || total > limits.max_bytes {
                return Err(format!("The folder holds more than {}.", limits.describe));
            }
            let bytes = std::fs::read(&path).map_err(|e| format!("cannot read {rel}: {e}"))?;
            out.files.push(PackFile { path: rel, bytes });
        }
    }
    out.files.sort_by(|a, b| a.path.cmp(&b.path));
    out.skipped.sort();
    Ok(out)
}

/// [`collect_report`] for files published as they are (a static folder
/// with nothing to build): every path with a component starting with `.`
/// (`.env*`, `.git`, `.zarpa`, editor folders) and `zarpa.json` at the
/// root are left out too, and reported.
pub fn collect_public(dir: &Path, limits: Limits) -> Result<Collected, String> {
    let all = collect_report(dir, limits)?;
    let mut out = Collected { files: Vec::new(), skipped: all.skipped };
    for f in all.files {
        let hidden = f.path.split('/').any(|c| c.starts_with('.'));
        if hidden || f.path == "zarpa.json" {
            out.skipped.push(f.path);
        } else {
            out.files.push(f);
        }
    }
    out.skipped.sort();
    out.skipped.dedup();
    Ok(out)
}

/// Every secret in one file to upload, as `path:line` or `path:line
/// (kind)`, never the secret itself: Zarpa keys and agent tokens, and the
/// tokens and private keys of [`localscan::secret_lines`]. Secret files are
/// never collected, so there is no "keys belong here" exception.
pub fn hits_in(path: &str, bytes: &[u8]) -> Vec<String> {
    let mut hits: Vec<(usize, String)> =
        localscan::key_lines(bytes).into_iter().map(|l| (l, format!("{path}:{l}"))).collect();
    hits.extend(localscan::secret_lines(bytes).into_iter().map(|(l, kind)| (l, format!("{path}:{l} ({kind})"))));
    hits.sort();
    hits.into_iter().map(|(_, h)| h).collect()
}

/// [`hits_in`] over every file.
pub fn key_hits(files: &[PackFile]) -> Vec<String> {
    files.iter().flat_map(|f| hits_in(&f.path, &f.bytes)).collect()
}

/// A gzip-compressed tar of `files`: plain file entries only (no links, no
/// owners), mode 0644, time 0, so the same files give the same archive.
pub fn tar_gz(files: &[PackFile]) -> Result<Vec<u8>, String> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut tar = tar::Builder::new(gz);
    for f in files {
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Regular);
        h.set_size(f.bytes.len() as u64);
        h.set_mode(0o644);
        h.set_mtime(0);
        tar.append_data(&mut h, &f.path, f.bytes.as_slice()).map_err(|e| format!("cannot pack {}: {e}", f.path))?;
    }
    let gz = tar.into_inner().map_err(|e| format!("cannot pack: {e}"))?;
    let mut bytes = gz.finish().map_err(|e| format!("cannot pack: {e}"))?;
    bytes.flush().map_err(|e| format!("cannot pack: {e}"))?;
    Ok(bytes)
}

/// `rel` (from a project file or a flag) inside `root`: relative, no `..`,
/// and its real path (links resolved) still below `root`'s real path.
/// Returns the real path.
pub fn inside(root: &Path, rel: &str) -> Result<std::path::PathBuf, String> {
    use std::path::Component;
    let shown = crate::term::line(rel);
    let p = Path::new(rel);
    if rel.is_empty()
        || p.is_absolute()
        || p.components().any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
    {
        return Err(format!("{shown:?} must be a relative folder inside the project, without .."));
    }
    let root = root.canonicalize().map_err(|e| format!("cannot open the project folder: {e}"))?;
    let real = root.join(p).canonicalize().map_err(|_| format!("{shown:?} does not exist"))?;
    if !real.starts_with(&root) || !real.is_dir() {
        return Err(format!("{shown:?} is not a folder inside the project (a link may lead out of it)"));
    }
    Ok(real)
}

/// A folder named on the command line (relative to the current directory,
/// or absolute) that must be `root` or below it once links are resolved.
pub fn under(root: &Path, given: &Path) -> Result<std::path::PathBuf, String> {
    let shown = crate::term::line(&given.display().to_string());
    let root = root.canonicalize().map_err(|e| format!("cannot open the project folder: {e}"))?;
    let real = given.canonicalize().map_err(|_| format!("{shown:?} does not exist"))?;
    if !real.starts_with(&root) || !real.is_dir() {
        return Err(format!("{shown:?} is not a folder inside the project folder {}", root.display()));
    }
    Ok(real)
}

/// A relative folder that names the root itself (``, `.`, `./`, `./.`).
pub fn is_root(rel: &str) -> bool {
    rel.split('/').all(|c| c.is_empty() || c == ".")
}
