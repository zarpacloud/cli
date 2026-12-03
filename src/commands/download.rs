//! `zarpa site download` and `zarpa fn download <id>`: the code of a
//! deployment (the active one by default) into a **new** folder, unpacked
//! with the safe unpacker (`crate::unpack`: no absolute paths, no `..`, no
//! links). `--archive` also keeps the `.tar.gz` next to it. What comes back
//! is what was uploaded, which never held `.env*`, `.zarpa/`, keys, `.git`
//! or `node_modules`.
use super::{CliEnv, Failure, finish, project_target, read_manifest, runtime, usage, vouch_explicit};
use crate::console::{ConsoleApi, seg};
use crate::exit;
use crate::manifest::Mode;
use crate::project::{KeySource, ProjectApi};
use crate::term;
use std::io::Write;
use std::path::{Path, PathBuf};

/// The largest download accepted.
pub const MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;

/// Whose code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// The site (default: the one zarpa.json declares).
    Site(Option<String>),
    Function(String),
}

/// Parsed flags.
#[derive(Debug, Clone)]
pub struct DownloadArgs {
    pub kind: Kind,
    /// Default: the active deployment.
    pub deployment: Option<String>,
    /// Default: `./<site or function>-<deployment id>` (must not exist).
    pub out: Option<PathBuf>,
    /// Also keep `<out>.tar.gz`.
    pub archive: bool,
    pub dir: PathBuf,
    pub project: Option<String>,
    pub endpoint: Option<String>,
}

pub fn run(args: &DownloadArgs, env: CliEnv, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let result = download(args, env, out, err);
    finish("download", result, err)
}

/// A folder name part from an id: letters, digits, `-`, `_` and `.`.
fn safe(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect()
}

fn download(args: &DownloadArgs, env: CliEnv, out: &mut dyn Write, err: &mut dyn Write) -> Result<i32, Failure> {
    let (what, base) = match &args.kind {
        Kind::Function(id) => (format!("function {id}"), format!("/functions/{}", seg(id).map_err(runtime)?)),
        Kind::Site(id) => {
            let id = match id {
                Some(id) => id.clone(),
                None => read_manifest(&args.dir.join("zarpa.json"), Mode::Project)?
                    .site
                    .map(|s| s.id)
                    .ok_or_else(|| usage("zarpa.json declares no site: pass --site <id>"))?,
            };
            (format!("site {id}"), format!("/sites/{}", seg(&id).map_err(runtime)?))
        }
    };
    let name = match &args.kind {
        Kind::Function(id) => id.clone(),
        Kind::Site(_) => what.trim_start_matches("site ").to_string(),
    };
    // Checked before any request: an existing folder is never written into.
    let target = project_target(&args.dir, args.endpoint.as_deref(), args.project.as_deref(), &env)?;
    let token = env.token_for(&target.endpoint).map_err(|e| usage(format!("{e:#}")))?;
    let console = ConsoleApi::new(target.endpoint.clone(), token);
    vouch_explicit(&console, &target, &args.dir, env.config_dir.as_deref(), out, err)?;
    let api = ProjectApi::new(
        target.endpoint.clone(),
        target.project.clone(),
        KeySource::Session(console, target.project.clone()),
    );
    let deployment = match &args.deployment {
        Some(d) => d.clone(),
        None => {
            let cur = api.get_opt(&base).map_err(|e| super::hosting::engine(&what, &e))?.ok_or_else(|| {
                Failure(exit::RUNTIME, format!("{what} does not exist in project {}", term::line(&target.project)))
            })?;
            let active = cur["deploymentId"].as_str().unwrap_or("").to_string();
            if active.is_empty() {
                return Err(Failure(exit::RUNTIME, format!("{what} has no active deployment: pass --deployment <id>")));
            }
            active
        }
    };
    let dest = args.out.clone().unwrap_or_else(|| PathBuf::from(format!("{}-{}", safe(&name), safe(&deployment))));
    if std::fs::symlink_metadata(&dest).is_ok() {
        return Err(usage(format!(
            "{} already exists; zarpa downloads into a new folder only (pass --out <new folder>)",
            term::line(&dest.display().to_string())
        )));
    }
    let archive_path = PathBuf::from(format!("{}.tar.gz", dest.display()));
    if args.archive && std::fs::symlink_metadata(&archive_path).is_ok() {
        return Err(usage(format!("{} already exists", term::line(&archive_path.display().to_string()))));
    }
    let path = format!("{base}/deployments/{}/download", seg(&deployment).map_err(runtime)?);
    let bytes = api
        .get_bytes(&path, &[("type", "source".to_string())], MAX_DOWNLOAD_BYTES)
        .map_err(|e| super::hosting::engine(&format!("{what}: deployment {deployment}"), &e))?;
    std::fs::create_dir(&dest).map_err(|e| usage(format!("cannot create {}: {e}", dest.display())))?;
    if let Err(e) = crate::unpack::unpack_tar_gz(&bytes[..], &dest, "downloaded archive") {
        // Only the folder this run created is removed.
        let _ = std::fs::remove_dir_all(&dest);
        return Err(Failure(exit::RUNTIME, format!("{e:#}; nothing was kept")));
    }
    if args.archive {
        write_new(&archive_path, &bytes)
            .map_err(|e| runtime(format!("cannot write {}: {e}", archive_path.display())))?;
    }
    let files = count_files(&dest);
    writeln!(
        out,
        "{what}: deployment {} ({files} files) downloaded into {}",
        term::line(&deployment),
        term::line(&dest.display().to_string())
    )
    .map_err(runtime)?;
    if args.archive {
        writeln!(out, "archive kept: {}", term::line(&archive_path.display().to_string())).map_err(runtime)?;
    }
    Ok(exit::OK)
}

fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;
    f.write_all(bytes)
}

fn count_files(dir: &Path) -> usize {
    let mut n = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() => stack.push(e.path()),
                Ok(t) if t.is_file() => n += 1,
                _ => {}
            }
        }
    }
    n
}
