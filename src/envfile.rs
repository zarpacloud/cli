//! Files `zarpa` writes into a project folder. `.zarpa/project.json` names
//! the engine and project a folder belongs to. It holds no secret, but
//! `zarpa init` git-ignores the whole `.zarpa/` folder all the same, and a
//! project file is never trusted on its own: its endpoint must be the one
//! the user trusts with the agent token (see [`UserConfig`]), and its
//! project must be vouched for outside the project (see `crate::proof`).
//! `.zarpa/credentials.json` holds secrets bound to the project (seed
//! logins, the app's server key): mode 0600, git-ignored, and refused
//! unless zarpa could have written it.
//!
//! A project folder may come from a repo someone else wrote, so writes never
//! follow symlinks: `.zarpa` and every file in it must be real, and files are
//! replaced through a fresh temp file (`O_EXCL`) and a rename.
use crate::http::Secret;
use anyhow::{Context, bail};
use regex::Regex;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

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
    /// The create answer was lost (timeout, 5xx) and the engine could not be
    /// asked whether the project exists: `zarpa init --resume` checks first.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pending: bool,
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
        let zarpa = zarpa_dir(dir)?;
        let mut text = serde_json::to_string_pretty(self)?;
        text.push('\n');
        replace_file(&zarpa, PROJECT_FILE, text.as_bytes(), 0o644)
    }
}

/// Writes `<dir>/.zarpa/<name>` (creating `.zarpa/`), never through a
/// link, replaced through a fresh temp file.
pub fn write_zarpa_file(dir: &Path, name: &str, bytes: &[u8], mode: u32) -> anyhow::Result<()> {
    let zarpa = zarpa_dir(dir)?;
    replace_file(&zarpa, name, bytes, mode)
}

/// Creates `<dir>/.zarpa` if needed and returns it; refuses a `.zarpa` that
/// is a symlink or not a directory (a planted link would steer writes).
fn zarpa_dir(dir: &Path) -> anyhow::Result<PathBuf> {
    let zarpa = dir.join(ZARPA_DIR);
    match std::fs::symlink_metadata(&zarpa) {
        Ok(m) if m.file_type().is_symlink() => {
            bail!(
                "{} is a symbolic link; zarpa only writes into a real folder. Remove it and run again",
                zarpa.display()
            )
        }
        Ok(m) if !m.is_dir() => bail!("{} is not a folder; remove it and run again", zarpa.display()),
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir(&zarpa).with_context(|| format!("cannot create {}", zarpa.display()))?;
        }
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", zarpa.display())),
    }
    Ok(zarpa)
}

/// Replaces `<zarpa>/<name>` with `bytes` without following symlinks: the
/// existing entry must be a regular file (or absent); the new content goes
/// to a fresh temp file (`O_EXCL`, never follows a link) with `mode`, is
/// synced, and is renamed over the entry (rename replaces a link itself,
/// never its target).
pub(crate) fn replace_file(zarpa: &Path, name: &str, bytes: &[u8], mode: u32) -> anyhow::Result<()> {
    let path = zarpa.join(name);
    if let Ok(m) = std::fs::symlink_metadata(&path)
        && !m.file_type().is_file()
    {
        bail!("{} is not a regular file (a symbolic link?); remove it and run again", path.display());
    }
    let tmp = zarpa.join(format!("{name}.tmp"));
    if let Ok(m) = std::fs::symlink_metadata(&tmp)
        && !m.is_dir()
    {
        std::fs::remove_file(&tmp).with_context(|| format!("cannot remove {}", tmp.display()))?;
    }
    write_new(&tmp, bytes, mode).with_context(|| format!("cannot write {}", tmp.display()))?;
    std::fs::rename(&tmp, &path).with_context(|| format!("cannot write {}", path.display()))
}

/// Creates a new file (`O_EXCL | O_NOFOLLOW`) with `mode` on Unix.
fn write_new(path: &Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(mode).custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(not(unix))]
    let _ = mode;
    let mut f = opts.open(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

/// File (inside [`ZARPA_DIR`]) with the seed logins `zarpa` generated.
pub const CREDENTIALS_FILE: &str = "credentials.json";

/// The only passwords zarpa writes: 20 characters of `[A-Za-z0-9]`.
static PASSWORD_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[A-Za-z0-9]{20}$").expect("password regex"));

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CredentialsDoc {
    #[serde(default)]
    users: Vec<StoredUser>,
    /// Where older versions kept the project proof (now `crate::proof`,
    /// outside the project). Read and ignored, never trusted, never written.
    #[serde(default, rename = "project", skip_serializing)]
    _legacy_project: Option<serde::de::IgnoredAny>,
    /// The app's server key, recorded the moment it is minted (bound to its
    /// project) so a failure before `.env.local` is written never loses it
    /// and `--resume` never mints a second one against the 20-key cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    server_key: Option<StoredKey>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredKey {
    project_id: String,
    #[serde(serialize_with = "ser_secret", deserialize_with = "de_secret")]
    key: Secret,
}

/// A project key as the engine mints it.
static SERVER_KEY_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new("^zk_[a-z0-9]{48}$").expect("key regex"));

/// One stored login. The password is a [`Secret`], so `Debug` prints `****`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredUser {
    email: String,
    #[serde(serialize_with = "ser_secret", deserialize_with = "de_secret")]
    password: Secret,
    /// `true` once the engine answered that it created the user with this
    /// password; `false` while the create is pending or its answer was lost.
    confirmed: bool,
    /// The seed labels zarpa last set on this user. A resume sets labels
    /// again only when the seed's differ from these, so labels the owner
    /// removed in the console are not put back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    labels: Option<Vec<String>>,
}

fn ser_secret<S: Serializer>(s: &Secret, ser: S) -> Result<S::Ok, S::Error> {
    ser.serialize_str(s.expose())
}

fn de_secret<'de, D: Deserializer<'de>>(de: D) -> Result<Secret, D::Error> {
    String::deserialize(de).map(Secret::new)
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
pub struct Credentials {
    dir: PathBuf,
    doc: CredentialsDoc,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Emails only: the passwords never print, not even redacted ones.
        let emails: Vec<&str> = self.doc.users.iter().map(|u| u.email.as_str()).collect();
        f.debug_struct("Credentials").field("dir", &self.dir).field("users", &emails).finish()
    }
}

impl Credentials {
    pub fn path(dir: &Path) -> PathBuf {
        dir.join(ZARPA_DIR).join(CREDENTIALS_FILE)
    }

    /// Whether the file is one zarpa could have written: regular (not a
    /// link), owned by the current user, no group or other bits (Unix).
    pub fn is_private_file(path: &Path) -> bool {
        let Ok(meta) = std::fs::symlink_metadata(path) else { return false };
        if !meta.file_type().is_file() {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            // SAFETY: getuid has no preconditions and cannot fail.
            let uid = unsafe { libc::getuid() };
            meta.uid() == uid && meta.mode() & 0o077 == 0
        }
        #[cfg(not(unix))]
        true
    }

    /// Opens the store of the project folder `dir` (empty when there is no
    /// file). A file zarpa could not have written is refused, never used:
    /// one committed to a repo (mode 0644 after checkout), a symlink, a file
    /// of another user, or one with a password zarpa would not generate.
    /// Otherwise a repo could choose the seed users' passwords.
    pub fn open(dir: &Path) -> anyhow::Result<Credentials> {
        let path = Self::path(dir);
        let refuse = |why: &str| {
            anyhow::anyhow!(
                "{} {why}, so zarpa did not write it and will not use its passwords. Delete it and run again; \
                 zarpa writes a private one itself",
                path.display()
            )
        };
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Credentials { dir: dir.to_path_buf(), doc: CredentialsDoc::default() });
            }
            Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
        };
        if meta.file_type().is_symlink() {
            return Err(refuse("is a symbolic link"));
        }
        if !meta.is_file() {
            return Err(refuse("is not a regular file"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            // SAFETY: getuid has no preconditions and cannot fail.
            let uid = unsafe { libc::getuid() };
            if meta.uid() != uid {
                return Err(refuse("belongs to another user"));
            }
            if meta.mode() & 0o077 != 0 {
                return Err(refuse(&format!(
                    "is readable or writable by others (mode {:o}, as a file committed to a repo is)",
                    meta.mode() & 0o777
                )));
            }
        }
        let text = std::fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))?;
        let doc: CredentialsDoc =
            serde_json::from_str(&text).map_err(|_| refuse("is not a credentials file zarpa wrote"))?;
        if doc.users.iter().any(|u| !PASSWORD_RE.is_match(u.password.expose())) {
            return Err(refuse("holds a password zarpa would not generate"));
        }
        if doc.server_key.as_ref().is_some_and(|k| !SERVER_KEY_RE.is_match(k.key.expose())) {
            return Err(refuse("holds a server key the engine would not mint"));
        }
        Ok(Credentials { dir: dir.to_path_buf(), doc })
    }

    pub fn get(&self, email: &str) -> Option<StoredLogin> {
        self.doc
            .users
            .iter()
            .find(|u| u.email == email)
            .map(|u| StoredLogin { password: u.password.clone(), confirmed: u.confirmed })
    }

    /// The server key an earlier run minted for `project`, if any. A key
    /// recorded for another project is never returned.
    pub fn server_key_for(&self, project: &str) -> Option<Secret> {
        self.doc.server_key.as_ref().filter(|k| k.project_id == project).map(|k| k.key.clone())
    }

    /// Records the server key of `project` and writes the file at once.
    pub fn set_server_key(&mut self, project: &str, key: &Secret) -> anyhow::Result<()> {
        self.doc.server_key = Some(StoredKey { project_id: project.to_string(), key: key.clone() });
        self.save()
    }

    /// Records a login and writes the file at once (recorded labels stay).
    pub fn set(&mut self, email: &str, password: &Secret, confirmed: bool) -> anyhow::Result<()> {
        match self.doc.users.iter_mut().find(|u| u.email == email) {
            Some(u) => {
                u.password = password.clone();
                u.confirmed = confirmed;
            }
            None => self.doc.users.push(StoredUser {
                email: email.to_string(),
                password: password.clone(),
                confirmed,
                labels: None,
            }),
        }
        self.save()
    }

    /// The labels zarpa last set on the seed user `email`, if any.
    pub fn applied_labels(&self, email: &str) -> Option<Vec<String>> {
        self.doc.users.iter().find(|u| u.email == email).and_then(|u| u.labels.clone())
    }

    /// Records that `labels` were set on the seed user `email` (already
    /// recorded as a login) and writes the file at once.
    pub fn set_applied_labels(&mut self, email: &str, labels: &[String]) -> anyhow::Result<()> {
        let u = self
            .doc
            .users
            .iter_mut()
            .find(|u| u.email == email)
            .ok_or_else(|| anyhow::anyhow!("no recorded login for {email}"))?;
        u.labels = Some(labels.to_vec());
        self.save()
    }

    fn save(&self) -> anyhow::Result<()> {
        let zarpa = zarpa_dir(&self.dir)?;
        ensure_ignored(&zarpa)?;
        let mut text = serde_json::to_string_pretty(&self.doc)?;
        text.push('\n');
        // Rename over the old file: a crash leaves either version, never half.
        replace_file(&zarpa, CREDENTIALS_FILE, text.as_bytes(), 0o600)
    }
}

/// Lines `.zarpa/.gitignore` must hold so logins never reach git.
const IGNORED: [&str; 2] = [CREDENTIALS_FILE, "credentials.json.tmp"];

fn ensure_ignored(zarpa: &Path) -> anyhow::Result<()> {
    ensure_gitignore(zarpa, &IGNORED, "# Seed logins zarpa generated: never commit them.")
}

/// Makes `<dir>/.gitignore` list every line of `lines` (appending what is
/// missing, with `header` above them in a new file), never through a link.
pub fn ensure_gitignore(dir: &Path, lines: &[&str], header: &str) -> anyhow::Result<()> {
    let path = dir.join(".gitignore");
    let current = match std::fs::symlink_metadata(&path) {
        Ok(m) if !m.file_type().is_file() => {
            bail!("{} is not a regular file (a symbolic link?); remove it and run again", path.display())
        }
        Ok(_) => std::fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    };
    let mut missing: Vec<&str> = lines.iter().copied().filter(|l| !current.lines().any(|x| x.trim() == *l)).collect();
    if missing.is_empty() {
        return Ok(());
    }
    // A negation only works after the pattern it undoes: when a pattern is
    // appended, its negations are appended again after it.
    if missing.iter().any(|l| !l.starts_with('!')) {
        for neg in lines.iter().copied().filter(|l| l.starts_with('!')) {
            missing.retain(|l| *l != neg);
            missing.push(neg);
        }
    }
    let mut text = current;
    if text.is_empty() {
        text.push_str(header);
        text.push('\n');
    } else if !text.ends_with('\n') {
        text.push('\n');
    }
    for l in missing {
        text.push_str(l);
        text.push('\n');
    }
    replace_file(dir, ".gitignore", text.as_bytes(), 0o644)
}

/// File name of the app's local settings (Next.js reads it, git ignores it).
pub const ENV_LOCAL: &str = ".env.local";
/// Lines the project `.gitignore` must hold (the temp file of an
/// interrupted `.env.local` write included).
/// `.env` and `.env.*` hold secrets too; `.env.example` stays committed
/// (negations are kept after the patterns they undo).
pub const PROJECT_IGNORED: [&str; 6] = [".env*.local", ".env.local.tmp", ".zarpa/", ".env", ".env.*", "!.env.example"];

/// One `.env.local` line.
#[derive(Clone, PartialEq, Eq)]
pub struct EnvEntry {
    pub name: String,
    pub value: String,
    /// Marked `# secret` in the file; redacted in `Debug`.
    pub secret: bool,
}

impl fmt::Debug for EnvEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let value = if self.secret { "****" } else { self.value.as_str() };
        f.debug_struct("EnvEntry")
            .field("name", &self.name)
            .field("value", &value)
            .field("secret", &self.secret)
            .finish()
    }
}

/// A value as dotenv reads it back literally: bare when it only holds safe
/// characters, else single-quoted (no `$` expansion). Values with a quote or
/// a line break cannot be written safely and are refused.
fn env_value(name: &str, value: &str) -> anyhow::Result<String> {
    let bare = value.chars().all(|c| c.is_ascii_alphanumeric() || "_-./:@+,".contains(c));
    if bare {
        return Ok(value.to_string());
    }
    if value.contains(['\'', '\n', '\r']) || value.chars().any(char::is_control) {
        bail!("the value of {name} has a quote or a line break, which .env.local cannot hold safely");
    }
    Ok(format!("'{value}'"))
}

/// Writes `<dir>/.env.local` (mode 0600, replaced atomically, never through
/// a link) with a `# secret` line above each secret, and makes sure
/// `<dir>/.gitignore` lists `.env*.local` and `.zarpa/`.
pub fn write_env_local(dir: &Path, vars: &[EnvEntry]) -> anyhow::Result<()> {
    let mut text = String::from("# Written by zarpa init. Never commit this file.\n");
    for v in vars {
        if v.secret {
            text.push_str("# secret\n");
        }
        text.push_str(&format!("{}={}\n", v.name, env_value(&v.name, &v.value)?));
    }
    ensure_gitignore(dir, &PROJECT_IGNORED, "# Local settings and zarpa state: never commit them.")?;
    replace_file(dir, ENV_LOCAL, text.as_bytes(), 0o600)
}

/// Name prefixes that frameworks ship to every browser (Next.js, Vite,
/// SvelteKit/Astro, Expo).
pub const PUBLIC_PREFIXES: [&str; 4] = ["NEXT_PUBLIC_", "VITE_", "PUBLIC_", "EXPO_PUBLIC_"];

/// Whether a `.env.local` line `name=value` puts a secret key (`zk_`) or an
/// agent token (`zat_`) into a variable that reaches the browser. Reads the
/// line the way dotenv tools do: a leading `export `, surrounding single or
/// double quotes and spaces do not hide it, and the key may sit anywhere in
/// the value (a publishable `zpk_` key never matches).
pub fn public_secret(name: &str, value: &str) -> bool {
    let name = name.trim();
    let name = name.strip_prefix("export").filter(|r| r.starts_with([' ', '\t'])).map(str::trim_start).unwrap_or(name);
    if !PUBLIC_PREFIXES.iter().any(|p| name.starts_with(p)) {
        return false;
    }
    let v = value.trim();
    let v = ['"', '\''].iter().find_map(|q| v.strip_prefix(*q).and_then(|x| x.strip_suffix(*q))).unwrap_or(v);
    v.contains("zk_") || v.contains("zat_")
}

/// Reads `NAME=value` pairs back from a `.env.local` zarpa wrote.
pub fn read_env_local(dir: &Path) -> anyhow::Result<Vec<(String, String)>> {
    let path = dir.join(ENV_LOCAL);
    let text = std::fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))?;
    Ok(text
        .lines()
        .filter(|l| !l.trim_start().starts_with('#') && !l.trim().is_empty())
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| {
            let v = v.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')).unwrap_or(v);
            (k.to_string(), v.to_string())
        })
        .collect())
}

/// Environment variable naming the engine the user trusts with the token.
pub const ENDPOINT_ENV: &str = "ZARPA_ENDPOINT";

/// User-level settings outside any project (`$XDG_CONFIG_HOME/zarpa/config.json`,
/// else `~/.config/zarpa/config.json`). A cloned repo cannot write here,
/// so its endpoint can be trusted with the agent token. `zarpa login`
/// writes the endpoint it logged in to (an explicit act of trust) and the
/// login's details, which are not secret: the token itself lives in the
/// OS credential store or in `credentials.json` (`crate::auth::store`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UserConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    /// Saved logins by engine base URL ([`crate::endpoint::Endpoint::base`]).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub logins: std::collections::BTreeMap<String, crate::auth::Meta>,
}

/// File name of [`UserConfig`] in the user config folder.
pub const CONFIG_FILE: &str = "config.json";

impl UserConfig {
    /// The user config folder from the environment, if one can be found.
    pub fn dir_from_env() -> Option<PathBuf> {
        Self::dir_from(&|k| std::env::var(k).ok())
    }

    /// The user config folder from `XDG_CONFIG_HOME`, else `HOME/.config`,
    /// as `var` reads them.
    pub fn dir_from(var: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
        let base = var("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| var("HOME").filter(|v| !v.is_empty()).map(|h| PathBuf::from(h).join(".config")))?;
        Some(base.join("zarpa"))
    }

    /// Writes `<dir>/config.json` (mode 0600 in a private folder), never
    /// through a symbolic link.
    pub fn write(&self, dir: &Path) -> anyhow::Result<()> {
        crate::auth::store::private_dir(dir)?;
        let mut text = serde_json::to_string_pretty(self)?;
        text.push('\n');
        replace_file(dir, CONFIG_FILE, text.as_bytes(), 0o600)
    }

    /// Reads `<dir>/config.json`; default when it does not exist.
    pub fn read(dir: &Path) -> anyhow::Result<UserConfig> {
        let path = dir.join(CONFIG_FILE);
        match std::fs::read_to_string(&path) {
            Ok(t) => {
                serde_json::from_str(&t).with_context(|| format!("{} is not a valid zarpa config", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(UserConfig::default()),
            Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
        }
    }
}

/// Writes `pairs` (non-secret values pulled from the engine) into
/// `<dir>/.env.local`: a line of the same name is replaced, a new name is
/// appended, and every other line stays as it was. Mode 0600, never
/// through a link, and `.gitignore` lists the file.
pub fn merge_env_local(dir: &Path, pairs: &[(String, String)]) -> anyhow::Result<()> {
    let path = dir.join(ENV_LOCAL);
    let current = match std::fs::symlink_metadata(&path) {
        Ok(m) if !m.file_type().is_file() => bail!("{} is not a regular file (a symbolic link?)", path.display()),
        Ok(_) => std::fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "# Written by zarpa. Never commit this file.\n".into(),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    };
    let mut lines: Vec<String> = current.lines().map(str::to_string).collect();
    for (name, value) in pairs {
        let line = format!("{name}={}", env_value(name, value)?);
        let at = lines.iter().position(|l| {
            let l = l.trim_start();
            let l = l.strip_prefix("export ").unwrap_or(l);
            l.split_once('=').is_some_and(|(k, _)| k.trim() == name)
        });
        match at {
            Some(i) => lines[i] = line,
            None => lines.push(line),
        }
    }
    let mut text = lines.join("\n");
    text.push('\n');
    ensure_gitignore(dir, &PROJECT_IGNORED, "# Local settings and zarpa state: never commit them.")?;
    replace_file(dir, ENV_LOCAL, text.as_bytes(), 0o600)
}
