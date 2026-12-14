//! `NAME=value` lines in an env file zarpa shares with the person: one
//! line replaced or appended, every other line and comment kept, mode
//! 0600, never written through a link.
use super::{ENV_LOCAL, PROJECT_IGNORED, ensure_gitignore, replace_file};
use anyhow::{Context, bail};
use std::path::Path;

/// Whether `name` is a plain variable name (`[A-Za-z_][A-Za-z0-9_]*`, at
/// most 255 characters): nothing in it can start another line or end the
/// name early.
pub fn is_env_name(name: &str) -> bool {
    name.len() <= 255
        && name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A `NAME=value` line that dotenv (and Next.js, Vite) read back as
/// exactly `value`, which never spills into another line:
/// - bare when it only holds `[A-Za-z0-9_-./:@+,]`;
/// - single-quoted (read literally: no `$` expansion, `#`, `"` and `\`
///   kept) when it has no single quote and no line break;
/// - double-quoted with `\n`/`\r` escapes when it has line breaks (a PEM
///   public key), and no `"`, `\`, `$` or `'` that dotenv would not give
///   back unchanged.
///
/// Anything else, and a name that is not [`is_env_name`], is refused;
/// errors never show the value.
pub(super) fn env_line(name: &str, value: &str) -> anyhow::Result<String> {
    let shown = crate::term::line(name);
    if !is_env_name(name) {
        bail!("{shown} is not a variable name (letters, digits and _): nothing was written");
    }
    if value.chars().all(|c| c.is_ascii_alphanumeric() || "_-./:@+,".contains(c)) {
        return Ok(format!("{name}={value}"));
    }
    let line_break = |c: char| matches!(c, '\n' | '\r');
    let other_control = |c: char| (c.is_control() && !line_break(c)) || matches!(c, '\u{85}' | '\u{2028}' | '\u{2029}');
    if value.chars().any(other_control) {
        bail!("the value of {shown} has a control character, which an env file cannot hold safely");
    }
    if !value.chars().any(line_break) && !value.contains('\'') {
        return Ok(format!("{name}='{value}'"));
    }
    if value.contains(['"', '\\', '$', '\'']) {
        bail!("the value of {shown} mixes quotes or line breaks in a way an env file cannot hold safely");
    }
    Ok(format!("{name}=\"{}\"", value.replace('\n', "\\n").replace('\r', "\\r")))
}

/// A value as [`env_line`] wrote it, read back: bare, `'literal'`, or
/// `"with \n and \r escapes"`.
pub fn read_value(raw: &str) -> String {
    if let Some(v) = raw.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')) {
        return v.to_string();
    }
    match raw.strip_prefix('"').and_then(|x| x.strip_suffix('"')) {
        Some(v) => v.replace("\\n", "\n").replace("\\r", "\r"),
        None => raw.to_string(),
    }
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
    for (i, (name, _)) in pairs.iter().enumerate() {
        if pairs[..i].iter().any(|(n, _)| n == name) {
            bail!("{} is given twice: nothing was written", crate::term::line(name));
        }
    }
    for (name, value) in pairs {
        let line = env_line(name, value)?;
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
