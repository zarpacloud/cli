//! `NAME=value` lines in an env file zarpa shares with the person: one
//! line replaced or appended, every other line and comment kept, mode
//! 0600, never written through a link.
use super::{ENV_LOCAL, PROJECT_IGNORED, ensure_gitignore, replace_file};
use anyhow::{Context, bail};
use std::path::Path;

/// A value as dotenv reads it back literally: bare when it only holds safe
/// characters, else single-quoted (no `$` expansion). Values with a quote or
/// a line break cannot be written safely and are refused.
pub(super) fn env_value(name: &str, value: &str) -> anyhow::Result<String> {
    let bare = value.chars().all(|c| c.is_ascii_alphanumeric() || "_-./:@+,".contains(c));
    if bare {
        return Ok(value.to_string());
    }
    if value.contains(['\'', '\n', '\r']) || value.chars().any(char::is_control) {
        bail!("the value of {name} has a quote or a line break, which .env.local cannot hold safely");
    }
    Ok(format!("'{value}'"))
}

/// Writes `pairs` into `<dir>/<file>`: a line of the same name is
/// replaced (a leading `export ` kept out), a new name is appended, and
/// every other line stays as it was. Mode 0600 (a looser file is
/// tightened), never through a link, replaced through a temp file.
pub fn merge_env_file(dir: &Path, file: &str, pairs: &[(String, String)]) -> anyhow::Result<()> {
    let path = dir.join(file);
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
    replace_file(dir, file, text.as_bytes(), 0o600)
}

/// Writes `pairs` (non-secret values pulled from the engine) into
/// `<dir>/.env.local` (see [`merge_env_file`]), and `.gitignore` lists the
/// file.
pub fn merge_env_local(dir: &Path, pairs: &[(String, String)]) -> anyhow::Result<()> {
    ensure_gitignore(dir, &PROJECT_IGNORED, "# Local settings and zarpa state: never commit them.")?;
    merge_env_file(dir, ENV_LOCAL, pairs)
}
