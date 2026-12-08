//! Which projects the user chose for which folders, kept outside every
//! project: `<config>/projects/<projectId>.json` (mode 0600, in a 0700
//! folder), where `<config>` is `$XDG_CONFIG_HOME/zarpa`, else
//! `~/.config/zarpa`.
//!
//! `.zarpa/project.json` sits in the project folder, so a cloned repo can
//! ship one naming anyone's project (project ids are public: the browser
//! sees them). A command that acts on the project a folder's file names
//! (`deploy`, `doctor`, `init --resume`) first needs this proof: `zarpa init`
//! records it before it creates the project, and passing the project id
//! explicitly (`--project` / `--project-id`) records it after the engine
//! confirms the project. A repo cannot write here, and a file here that
//! zarpa could not have written (a link, another user's, readable by others)
//! is refused.
//!
//! The proof names the project, its organization, the engine and the
//! folders vouched for: the same project in a folder nobody vouched for (a
//! clone that ships the user's own project id) is refused too. A folder is
//! its canonical path **and** its identity on disk (device and inode), so a
//! folder deleted and re-created at the same path (another clone with the
//! same name) is a new folder that nobody vouched for.
use crate::endpoint::Endpoint;
use crate::envfile;
use anyhow::{Context, bail};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// Sub-folder of the user config folder that holds the proofs.
pub const PROOFS_DIR: &str = "projects";

/// Project ids that are safe as a file name (no `/`, no leading `.`).
static PROJECT_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("^[A-Za-z0-9][A-Za-z0-9_.-]{0,99}$").expect("project id regex"));

/// What a proof file holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectProof {
    pub project_id: String,
    pub org_id: String,
    /// Engine base URL, as [`Endpoint::base`] writes it.
    pub endpoint: String,
    /// The folders vouched for.
    pub folders: Vec<Folder>,
}

/// One folder as a proof names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Folder {
    /// Absolute, canonical path.
    pub path: String,
    /// Device and inode of the folder (0 where the platform has none).
    pub dev: u64,
    pub ino: u64,
}

/// The proofs in one user config folder.
#[derive(Debug, Clone)]
pub struct Proofs {
    dir: PathBuf,
}

/// A folder as proofs store it: canonical path plus device and inode.
pub fn folder_id(folder: &Path) -> anyhow::Result<Folder> {
    let canon = std::fs::canonicalize(folder).with_context(|| format!("cannot resolve {}", folder.display()))?;
    let path =
        canon.to_str().map(str::to_string).with_context(|| format!("{} is not a UTF-8 path", canon.display()))?;
    let meta = std::fs::metadata(&canon).with_context(|| format!("cannot read {}", canon.display()))?;
    #[cfg(unix)]
    let (dev, ino) = {
        use std::os::unix::fs::MetadataExt;
        (meta.dev(), meta.ino())
    };
    #[cfg(not(unix))]
    let (dev, ino) = {
        let _ = meta;
        (0, 0)
    };
    Ok(Folder { path, dev, ino })
}

impl Proofs {
    /// Proofs under the user config folder `config_dir` (`~/.config/zarpa`).
    pub fn new(config_dir: &Path) -> Proofs {
        Proofs { dir: config_dir.join(PROOFS_DIR) }
    }

    /// The proof file of `project_id`; `None` for an id that is not a safe
    /// file name (such an id is never vouched for).
    pub fn path(&self, project_id: &str) -> Option<PathBuf> {
        PROJECT_ID_RE.is_match(project_id).then(|| self.dir.join(format!("{project_id}.json")))
    }

    /// The proof of `project_id`, if there is one. A file zarpa could not
    /// have written is an error, never a proof.
    pub fn read(&self, project_id: &str) -> anyhow::Result<Option<ProjectProof>> {
        let Some(path) = self.path(project_id) else { return Ok(None) };
        match std::fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
            Ok(_) => {}
        }
        if !envfile::Credentials::is_private_file(&path) {
            bail!(
                "{} is a link, another user's file or readable by others, so zarpa did not write it; delete it",
                path.display()
            );
        }
        let text = std::fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))?;
        let proof: ProjectProof =
            serde_json::from_str(&text).with_context(|| format!("{} is not a proof zarpa wrote", path.display()))?;
        if proof.project_id != project_id {
            bail!("{} names project {}; delete it", path.display(), crate::term::line(&proof.project_id));
        }
        Ok(Some(proof))
    }

    /// Whether the user vouched for `project_id` of `org_id` on `endpoint`
    /// in `folder`.
    pub fn vouches(&self, project_id: &str, org_id: &str, endpoint: &Endpoint, folder: &Path) -> anyhow::Result<bool> {
        let Some(proof) = self.read(project_id)? else { return Ok(false) };
        let Ok(folder) = folder_id(folder) else { return Ok(false) };
        Ok(proof.org_id == org_id
            && Endpoint::parse(&proof.endpoint).is_ok_and(|e| e == *endpoint)
            && proof.folders.contains(&folder))
    }

    /// Vouches for `project_id` in `folder` (which must exist). A proof
    /// that names another organization or engine is replaced.
    pub fn record(&self, project_id: &str, org_id: &str, endpoint: &Endpoint, folder: &Path) -> anyhow::Result<()> {
        if self.path(project_id).is_none() {
            bail!("project id {} cannot be recorded", crate::term::line(project_id));
        }
        let folder = folder_id(folder)?;
        let same = |p: &ProjectProof| p.org_id == org_id && Endpoint::parse(&p.endpoint).is_ok_and(|e| e == *endpoint);
        let mut proof = match self.read(project_id)? {
            Some(p) if same(&p) => p,
            _ => ProjectProof {
                project_id: project_id.into(),
                org_id: org_id.into(),
                endpoint: endpoint.base().into(),
                folders: Vec::new(),
            },
        };
        if proof.folders.contains(&folder) {
            return Ok(());
        }
        // A folder re-created at the same path replaces the old entry.
        proof.folders.retain(|f| f.path != folder.path);
        proof.folders.push(folder);
        self.write(&proof)
    }

    /// Withdraws `folder` from the proof of `project_id` (the whole file
    /// when no folder is left). Missing proofs or folders are fine.
    pub fn forget(&self, project_id: &str, folder: &Path) -> anyhow::Result<()> {
        let Some(mut proof) = self.read(project_id)? else { return Ok(()) };
        let Ok(folder) = folder_id(folder) else { return Ok(()) };
        let before = proof.folders.len();
        proof.folders.retain(|f| f.path != folder.path);
        if proof.folders.len() == before {
            return Ok(());
        }
        if proof.folders.is_empty() {
            let path = self.path(project_id).expect("read checked the id");
            return std::fs::remove_file(&path).with_context(|| format!("cannot remove {}", path.display()));
        }
        self.write(&proof)
    }

    fn write(&self, proof: &ProjectProof) -> anyhow::Result<()> {
        let path = self.path(&proof.project_id).expect("callers checked the id");
        private_dir(&self.dir)?;
        let mut text = serde_json::to_string_pretty(proof)?;
        text.push('\n');
        let name = path.file_name().and_then(|n| n.to_str()).expect("a file name");
        envfile::replace_file(&self.dir, name, text.as_bytes(), 0o600)
    }
}

/// Creates `dir` (and its missing parents) as 0700 folders; refuses a
/// `dir` that is a link or not a folder.
fn private_dir(dir: &Path) -> anyhow::Result<()> {
    match std::fs::symlink_metadata(dir) {
        Ok(m) if m.file_type().is_symlink() || !m.is_dir() => {
            bail!("{} is not a real folder; remove it and run again", dir.display())
        }
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut b = std::fs::DirBuilder::new();
            b.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                b.mode(0o700);
            }
            b.create(dir).with_context(|| format!("cannot create {}", dir.display()))
        }
        Err(e) => Err(e).with_context(|| format!("cannot read {}", dir.display())),
    }
}
