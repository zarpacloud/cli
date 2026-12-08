//! Plumbing shared by `zarpa messages` and `zarpa privacy`: the project
//! routes they call, with the login's session key or a project key read
//! from an environment variable (`--key-env`), and output that never shows
//! a whole address or number unless `--json` asks for the engine's answer.
use super::{CliEnv, Failure, project_target, usage};
use crate::console::ConsoleApi;
use crate::exit;
use crate::http::{ApiError, Secret};
use crate::project::{KeySource, ProjectApi};
use crate::term;
use std::io::{BufRead, Write};
use std::path::PathBuf;

/// Where the project and its key come from.
#[derive(Debug, Clone, Default)]
pub struct KeyedTarget {
    pub dir: PathBuf,
    pub project: Option<String>,
    pub endpoint: Option<String>,
    /// The name of an environment variable holding a project key (`zk_…`).
    /// Without it the login's 15-minute session key is used, which never
    /// reads users' data when the login is an agent token.
    pub key_env: Option<String>,
}

/// The project API for `t`, and the console API of the login.
pub(crate) fn project_api(
    t: &KeyedTarget,
    env: &CliEnv,
    var: &dyn Fn(&str) -> Option<String>,
) -> Result<(ProjectApi, ConsoleApi), Failure> {
    let target = project_target(&t.dir, t.endpoint.as_deref(), t.project.as_deref(), env)?;
    let token = env.token_for(&target.endpoint).map_err(|e| usage(format!("{e:#}")))?;
    let console = ConsoleApi::new(target.endpoint.clone(), token);
    let source = match t.key_env.as_deref() {
        None => KeySource::Session(console.clone(), target.project.clone()),
        Some(name) => {
            let raw = var(name)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .ok_or_else(|| usage(format!("--key-env {}: that variable is not set", term::line(name))))?;
            if !raw.starts_with("zk_") {
                // The value is never repeated.
                return Err(usage(format!(
                    "--key-env {}: that variable does not hold a project secret key (zk_…)",
                    term::line(name)
                )));
            }
            KeySource::Fixed(Secret::new(raw))
        }
    };
    Ok((ProjectApi::new(target.endpoint.clone(), target.project.clone(), source), console))
}

/// An engine error with its `Fix:` line, and the way out when a login's
/// session key lacks a scope only a project key holds.
pub(crate) fn engine(what: &str, e: &ApiError, needs: Option<&str>) -> Failure {
    let mut m = format!("{what}: {e}");
    if let Some(fix) = e.fix_line() {
        m.push('\n');
        m.push_str(&fix);
    }
    if let Some(scope) = needs
        && (e.status == 401 || e.status == 403)
    {
        m.push_str(&format!(
            "\nthis needs a key with {scope}. A login's session key never reads users' data: create a project key with \
             {scope} in the console and pass --key-env <VARIABLE> naming the variable that holds it"
        ));
    }
    Failure(exit::RUNTIME, m)
}

/// `ana@example.com` → `a***@example.com`; `+593991234567` → `+593*****4567`.
/// Enough to recognize an address you know, not enough to collect one.
pub fn mask(addr: &str) -> String {
    let a = addr.trim();
    if let Some((user, domain)) = a.split_once('@') {
        let first: String = user.chars().take(1).collect();
        return term::line(&format!("{first}***@{domain}"));
    }
    let chars: Vec<char> = a.chars().collect();
    if chars.len() <= 9 {
        return "***".to_string();
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    term::line(&format!("{head}{}{tail}", "*".repeat(chars.len() - 8)))
}

/// Asks on the terminal, or refuses without `--yes` when nobody can answer.
/// `Ok(false)` when the person says no.
pub(crate) fn confirmed(
    yes: bool,
    interactive: bool,
    question: &str,
    refusal: &str,
    input: &mut dyn BufRead,
    err: &mut dyn Write,
) -> Result<bool, Failure> {
    if yes {
        return Ok(true);
    }
    if !interactive {
        return Err(usage(refusal.to_string()));
    }
    let _ = write!(err, "{question} [y/N] ");
    let _ = err.flush();
    let mut line = String::new();
    Ok(input.read_line(&mut line).is_ok() && matches!(line.trim(), "y" | "Y" | "yes"))
}

/// An Appwrite id: at most 36 of `a-z A-Z 0-9 . - _`, not starting with a
/// special character.
pub(crate) fn check_id(what: &str, id: &str) -> Result<(), Failure> {
    let ok = !id.is_empty()
        && id.len() <= 36
        && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        && id.chars().next().is_some_and(|c| c.is_ascii_alphanumeric());
    if ok {
        Ok(())
    } else {
        Err(usage(format!(
            "{what} {:?} is not an id: at most 36 letters, digits, '.', '-' or '_', starting with a letter or digit",
            term::line(id)
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::mask;

    #[test]
    fn mask_keeps_enough_to_recognize() {
        assert_eq!(mask("ana@example.com"), "a***@example.com");
        assert_eq!(mask("+593991234567"), "+593*****4567");
        assert_eq!(mask("+1234"), "***");
    }
}
