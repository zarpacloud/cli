//! Files `zarpa` writes into a project folder. `.zarpa/project.json` names
//! the engine and project a folder belongs to; it holds no secret, so it can
//! be committed. Its endpoint is never trusted on its own to receive the
//! agent token (ruling C16): see [`UserConfig`] and `commands::deploy`.
//! `.zarpa/credentials.json` holds generated seed logins: mode 0600 and
//! git-ignored.
use crate::http::Secret;
use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Folder (inside the project) for files `zarpa` owns.
pub const ZARPA_DIR: &str = ".zarpa";
/// File name of [`ProjectFile`] inside [`ZARPA_DIR`].
pub const PROJECT_FILE: &str = "project.json";

/// `.zarpa/project.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectFile {
    pub endpoint: String,
    pub project_id: String,
    pub org_id: String,
}

impl ProjectFile {
    pub fn path(dir: &Path) -> PathBuf {
        dir.join(ZARPA_DIR).join(PROJECT_FILE)
    }

    /// Reads the file in `dir`; `None` when there is none.
    pub fn read(dir: &Path) -> anyhow::Result<Option<ProjectFile>> {
        let path = Self::path(dir);
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
        };
        let file =
            serde_json::from_str(&text).with_context(|| format!("{} is not a valid project file", path.display()))?;
        Ok(Some(file))
    }

    /// Writes the file in `dir` (creating `.zarpa/`), pretty-printed.
    pub fn write(&self, dir: &Path) -> anyhow::Result<()> {
        let path = Self::path(dir);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).with_context(|| format!("cannot create {}", parent.display()))?;
        }
        let mut text = serde_json::to_string_pretty(self)?;
        text.push('\n');
        std::fs::write(&path, text).with_context(|| format!("cannot write {}", path.display()))
    }
}

/// File (inside [`ZARPA_DIR`]) with the seed logins `zarpa` generated.
pub const CREDENTIALS_FILE: &str = "credentials.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CredentialsDoc {
    users: Vec<StoredUser>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredUser {
    email: String,
    password: String,
    /// `true` once the engine answered that it created the user with this
    /// password; `false` while the create is pending or its answer was lost.
    confirmed: bool,
}

/// A seed login recorded in `.zarpa/credentials.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredLogin {
    pub password: Secret,
    pub confirmed: bool,
}

/// `.zarpa/credentials.json`: generated seed passwords, written (mode 0600,
/// git-ignored by `.zarpa/.gitignore`) **before** each user is created, so
/// a failure later in the seed never loses a login the engine accepted, and
/// a re-run reuses the same password instead of generating another.
#[derive(Debug)]
pub struct Credentials {
    dir: PathBuf,
    doc: CredentialsDoc,
}

impl Credentials {
    pub fn path(dir: &Path) -> PathBuf {
        dir.join(ZARPA_DIR).join(CREDENTIALS_FILE)
    }

    /// Opens the store of the project folder `dir` (empty when there is no file).
    pub fn open(dir: &Path) -> anyhow::Result<Credentials> {
        let path = Self::path(dir);
        let doc = match std::fs::read_to_string(&path) {
            Ok(t) => serde_json::from_str(&t)
                .with_context(|| format!("{} is not a valid credentials file", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => CredentialsDoc::default(),
            Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
        };
        Ok(Credentials { dir: dir.to_path_buf(), doc })
    }

    pub fn get(&self, email: &str) -> Option<StoredLogin> {
        self.doc
            .users
            .iter()
            .find(|u| u.email == email)
            .map(|u| StoredLogin { password: Secret::new(u.password.clone()), confirmed: u.confirmed })
    }

    /// Records a login and writes the file at once.
    pub fn set(&mut self, email: &str, password: &Secret, confirmed: bool) -> anyhow::Result<()> {
        let entry = StoredUser { email: email.to_string(), password: password.expose().to_string(), confirmed };
        match self.doc.users.iter_mut().find(|u| u.email == email) {
            Some(u) => *u = entry,
            None => self.doc.users.push(entry),
        }
        self.save()
    }

    fn save(&self) -> anyhow::Result<()> {
        let zarpa = self.dir.join(ZARPA_DIR);
        std::fs::create_dir_all(&zarpa).with_context(|| format!("cannot create {}", zarpa.display()))?;
        ensure_ignored(&zarpa)?;
        let path = Self::path(&self.dir);
        let tmp = zarpa.join(format!("{CREDENTIALS_FILE}.tmp"));
        let mut text = serde_json::to_string_pretty(&self.doc)?;
        text.push('\n');
        write_private(&tmp, text.as_bytes()).with_context(|| format!("cannot write {}", tmp.display()))?;
        // Rename over the old file: a crash leaves either version, never half.
        std::fs::rename(&tmp, &path).with_context(|| format!("cannot write {}", path.display()))
    }
}

/// Lines `.zarpa/.gitignore` must hold so logins never reach git.
const IGNORED: [&str; 2] = [CREDENTIALS_FILE, "credentials.json.tmp"];

fn ensure_ignored(zarpa: &Path) -> anyhow::Result<()> {
    let path = zarpa.join(".gitignore");
    let current = std::fs::read_to_string(&path).unwrap_or_default();
    let missing: Vec<&str> = IGNORED.iter().copied().filter(|l| !current.lines().any(|x| x.trim() == *l)).collect();
    if missing.is_empty() {
        return Ok(());
    }
    let mut text = current;
    if text.is_empty() {
        text.push_str("# Seed logins zarpa generated: never commit them.\n");
    } else if !text.ends_with('\n') {
        text.push('\n');
    }
    for l in missing {
        text.push_str(l);
        text.push('\n');
    }
    std::fs::write(&path, text).with_context(|| format!("cannot write {}", path.display()))
}

/// Writes `bytes` to a new file only the owner can read (0600 on Unix).
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let _ = std::fs::remove_file(path);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

/// Environment variable naming the engine the user trusts with the token.
pub const ENDPOINT_ENV: &str = "ZARPA_ENDPOINT";

/// User-level settings outside any project (`$XDG_CONFIG_HOME/zarpa/config.json`,
/// else `~/.config/zarpa/config.json`). A cloned repo cannot write here,
/// so its endpoint can be trusted with the agent token (ruling C16).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UserConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
}

impl UserConfig {
    /// The user config folder from the environment, if one can be found.
    pub fn dir_from_env() -> Option<PathBuf> {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()).map(|h| PathBuf::from(h).join(".config")))?;
        Some(base.join("zarpa"))
    }

    /// Reads `<dir>/config.json`; default when it does not exist.
    pub fn read(dir: &Path) -> anyhow::Result<UserConfig> {
        let path = dir.join("config.json");
        match std::fs::read_to_string(&path) {
            Ok(t) => {
                serde_json::from_str(&t).with_context(|| format!("{} is not a valid zarpa config", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(UserConfig::default()),
            Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
        }
    }
}
