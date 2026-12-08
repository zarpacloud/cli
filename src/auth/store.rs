//! Where a saved agent token lives: the OS credential store (macOS
//! Keychain, Windows Credential Manager, Linux Secret Service; entry
//! `service=zarpa`, `user=<engine base URL>`), or, when none answers
//! (headless Linux, WSL, containers), `credentials.json` in the user config
//! folder: mode 0600 inside a 0700 folder, written through a fresh
//! `O_EXCL | O_NOFOLLOW` file and a rename, and refused when it is a link,
//! another user's file or readable by others. `ZARPA_CREDENTIALS_STORE`
//! (`keychain` or `file`) forces one.
//!
//! The token never goes into a project folder. The login's details
//! ([`Meta`], not secret) go to the user config (`config.json`), which also
//! says which store holds the token, so reading it never probes the OS
//! store.
use super::{Meta, StoreKind};
use crate::endpoint::Endpoint;
use crate::envfile::{self, UserConfig};
use crate::http::Secret;
use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Service name of the OS store entries.
pub const SERVICE: &str = "zarpa";
/// The fallback file in the user config folder.
pub const FILE: &str = "credentials.json";

/// The store a new login goes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Backend {
    Keychain,
    /// `credentials.json` at this path.
    File(PathBuf),
}

/// A credential store bound to one user config folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Store {
    pub backend: Backend,
    config_dir: PathBuf,
}

/// What `credentials.json` holds: tokens by engine base URL.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileDoc {
    tokens: BTreeMap<String, String>,
}

impl Store {
    /// The store for a new login: the one `forced` names (`keychain` or
    /// `file`, from `ZARPA_CREDENTIALS_STORE`), else the OS store when it
    /// answers, else the file.
    pub fn detect(config_dir: &Path, forced: Option<&str>) -> anyhow::Result<Store> {
        let backend = match forced.map(str::trim).filter(|s| !s.is_empty()) {
            Some("file") => Backend::File(config_dir.join(FILE)),
            Some("keychain") => {
                if let Err(e) = keychain_probe() {
                    bail!("{} is keychain, but the OS credential store does not answer: {e}", super::STORE_ENV);
                }
                Backend::Keychain
            }
            Some(other) => {
                bail!("{} must be keychain or file, not {}", super::STORE_ENV, crate::term::line(other))
            }
            None if keychain_probe().is_ok() => Backend::Keychain,
            None => Backend::File(config_dir.join(FILE)),
        };
        Ok(Store { backend, config_dir: config_dir.to_path_buf() })
    }

    pub fn kind(&self) -> StoreKind {
        match self.backend {
            Backend::Keychain => StoreKind::Keychain,
            Backend::File(_) => StoreKind::File,
        }
    }

    /// For the one line that says where the token went.
    pub fn describe(&self) -> String {
        match &self.backend {
            Backend::Keychain => "the OS credential store".into(),
            Backend::File(p) => format!("{} (mode 0600; no OS credential store answered)", p.display()),
        }
    }

    /// Saves `token` for `endpoint` and its details (`meta.store` is set to
    /// this store), replacing any earlier login for that engine. The
    /// details are written after the token, so they never name a token
    /// that is not there.
    pub fn put(&self, endpoint: &Endpoint, token: &Secret, mut meta: Meta) -> anyhow::Result<()> {
        let key = endpoint.base();
        meta.store = self.kind();
        // An earlier login in the other store must not linger there.
        let mut config = UserConfig::read(&self.config_dir)?;
        if let Some(old) = config.logins.get(key)
            && old.store != meta.store
        {
            drop_token(&self.config_dir, key, old.store)?;
        }
        match &self.backend {
            Backend::Keychain => {
                keyring::Entry::new(SERVICE, key)
                    .and_then(|e| e.set_password(token.expose()))
                    .context("cannot save the token in the OS credential store")?;
            }
            Backend::File(_) => {
                let mut doc = read_file(&self.config_dir)?;
                doc.tokens.insert(key.to_string(), token.expose().to_string());
                write_file(&self.config_dir, &doc)?;
            }
        }
        config.logins.insert(key.to_string(), meta);
        config.write(&self.config_dir)
    }
}

/// The saved login for `endpoint`, if any. A token the store cannot give
/// back, or one zarpa would not have written, is an error.
pub fn get(config_dir: &Path, endpoint: &Endpoint) -> anyhow::Result<Option<(Secret, Meta)>> {
    let key = endpoint.base();
    let Some(meta) = UserConfig::read(config_dir)?.logins.remove(key) else { return Ok(None) };
    let raw = match meta.store {
        StoreKind::Keychain => match keyring::Entry::new(SERVICE, key).and_then(|e| e.get_password()) {
            Ok(t) => Some(t),
            Err(keyring::Error::NoEntry) => None,
            Err(e) => return Err(anyhow::anyhow!(e)).context("cannot read the token from the OS credential store"),
        },
        StoreKind::File => read_file(config_dir)?.tokens.remove(key),
    };
    let Some(raw) = raw else { return Ok(None) };
    let token = Secret::token(&raw).map_err(|_| {
        anyhow::anyhow!("the saved token for {key} is not an agent token; run zarpa logout and zarpa login")
    })?;
    Ok(Some((token, meta)))
}

/// Forgets the login for `endpoint`: its token in whichever store holds it
/// and its details. Nothing saved is fine.
pub fn delete(config_dir: &Path, endpoint: &Endpoint) -> anyhow::Result<()> {
    let key = endpoint.base();
    let mut config = UserConfig::read(config_dir)?;
    let Some(meta) = config.logins.remove(key) else { return Ok(()) };
    drop_token(config_dir, key, meta.store)?;
    config.write(config_dir)
}

fn drop_token(config_dir: &Path, key: &str, kind: StoreKind) -> anyhow::Result<()> {
    match kind {
        StoreKind::Keychain => match keyring::Entry::new(SERVICE, key).and_then(|e| e.delete_credential()) {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(anyhow::anyhow!(e)).context("cannot remove the token from the OS credential store"),
        },
        StoreKind::File => {
            let mut doc = read_file(config_dir)?;
            if doc.tokens.remove(key).is_none() {
                return Ok(());
            }
            if doc.tokens.is_empty() {
                let path = config_dir.join(FILE);
                return std::fs::remove_file(&path).with_context(|| format!("cannot remove {}", path.display()));
            }
            write_file(config_dir, &doc)
        }
    }
}

/// Whether the OS store answers: reading an entry that does not exist
/// must say "no entry", not fail.
fn keychain_probe() -> Result<(), keyring::Error> {
    match keyring::Entry::new(SERVICE, "zarpa-cli-probe")?.get_password() {
        Ok(_) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(e),
    }
}

/// The current user's id (Unix).
#[cfg(unix)]
pub fn current_uid() -> u32 {
    // SAFETY: getuid has no preconditions and cannot fail.
    unsafe { libc::getuid() }
}

/// Checks that `path` is a file zarpa could have written for user `uid`:
/// a regular file (not a link), owned by `uid`, without group or other
/// permission bits. Anything else holds a token someone else chose, or one
/// others can read.
pub fn check_private_file(path: &Path, #[cfg_attr(not(unix), allow(unused))] uid: u32) -> anyhow::Result<()> {
    let refuse = |why: String| {
        anyhow::anyhow!("{} {why}, so zarpa will not use it. Delete it and run zarpa login again", path.display())
    };
    let meta = std::fs::symlink_metadata(path).with_context(|| format!("cannot read {}", path.display()))?;
    if meta.file_type().is_symlink() {
        return Err(refuse("is a symbolic link".into()));
    }
    if !meta.is_file() {
        return Err(refuse("is not a regular file".into()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != uid {
            return Err(refuse("belongs to another user".into()));
        }
        if meta.mode() & 0o077 != 0 {
            return Err(refuse(format!("is readable or writable by others (mode {:o})", meta.mode() & 0o777)));
        }
    }
    Ok(())
}

fn read_file(config_dir: &Path) -> anyhow::Result<FileDoc> {
    let path = config_dir.join(FILE);
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(FileDoc::default()),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
        Ok(_) => {}
    }
    #[cfg(unix)]
    check_private_file(&path, current_uid())?;
    #[cfg(not(unix))]
    check_private_file(&path, 0)?;
    let text = std::fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))?;
    // The parse error could quote the file: say only that it is not ours.
    serde_json::from_str(&text).map_err(|_| anyhow::anyhow!("{} is not a credentials file zarpa wrote", path.display()))
}

fn write_file(config_dir: &Path, doc: &FileDoc) -> anyhow::Result<()> {
    private_dir(config_dir)?;
    let mut text = serde_json::to_string_pretty(doc)?;
    text.push('\n');
    envfile::replace_file(config_dir, FILE, text.as_bytes(), 0o600)
}

/// Makes `dir` (the user config folder) a private folder: created 0700
/// with its parents when missing; an existing one must be a real folder of
/// this user, and loses group and other permissions. A link or another
/// user's folder is refused.
pub fn private_dir(dir: &Path) -> anyhow::Result<()> {
    match std::fs::symlink_metadata(dir) {
        Ok(m) if m.file_type().is_symlink() || !m.is_dir() => {
            bail!("{} is not a real folder; remove it and run again", dir.display())
        }
        Ok(m) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::{MetadataExt, PermissionsExt};
                if m.uid() != current_uid() {
                    bail!("{} belongs to another user; zarpa keeps nothing there", dir.display());
                }
                if m.mode() & 0o077 != 0 {
                    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
                        .with_context(|| format!("cannot make {} private", dir.display()))?;
                }
            }
            #[cfg(not(unix))]
            let _ = m;
            Ok(())
        }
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
