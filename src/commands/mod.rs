//! Commands. Each `run` returns a process exit code (see `crate::exit`)
//! and takes everything it reads from the environment as arguments, so
//! tests drive it without touching the real environment.
pub mod deploy;
pub mod doctor;
pub mod init;
pub mod templates;
pub mod validate;

use crate::endpoint::{Endpoint, TrustedEndpoint};
use crate::envfile::{ENDPOINT_ENV, ProjectFile, UserConfig};
use crate::exit;
use crate::http::Secret;
use crate::locale::Locale;
use crate::manifest::{self, Manifest};
use std::io::Write;
use std::path::{Path, PathBuf};

/// What a command reads from outside the project: the agent token, the
/// endpoints the user trusts with it (ruling C16) and the language.
#[derive(Debug)]
pub struct CliEnv {
    /// `ZARPA_TOKEN`, checked.
    pub token: anyhow::Result<Secret>,
    /// `ZARPA_ENDPOINT`.
    pub endpoint: Option<String>,
    /// User config folder (`~/.config/zarpa`), outside any project.
    pub config_dir: Option<PathBuf>,
    /// From `LANG`.
    pub locale: Locale,
}

impl CliEnv {
    pub fn from_process() -> CliEnv {
        CliEnv {
            token: Secret::token_from_env(),
            endpoint: std::env::var(ENDPOINT_ENV).ok(),
            config_dir: UserConfig::dir_from_env(),
            locale: Locale::from_env(),
        }
    }
}

/// A command failure: exit code and message.
pub(crate) struct Failure(pub i32, pub String);

pub(crate) fn usage(m: impl Into<String>) -> Failure {
    Failure(exit::USAGE, m.into())
}

pub(crate) fn runtime(e: impl std::fmt::Display) -> Failure {
    Failure(exit::RUNTIME, e.to_string())
}

/// `{:#}` prints an anyhow error with its causes on one line.
pub(crate) fn runtime_chain(e: &anyhow::Error) -> Failure {
    Failure(exit::RUNTIME, format!("{e:#}"))
}

/// Prints `zarpa <command>: <message>` (escaped: messages quote manifests,
/// project files and engine answers) and returns the exit code.
pub(crate) fn finish(command: &str, result: Result<i32, Failure>, err: &mut dyn Write) -> i32 {
    match result {
        Ok(code) => code,
        Err(Failure(code, message)) => {
            // Nothing left to report to if stderr itself is closed.
            let _ = writeln!(err, "zarpa {command}: {}", crate::term::text(&message));
            code
        }
    }
}

pub(crate) fn read_manifest(path: &Path) -> Result<Manifest, Failure> {
    let shown = path.display();
    let text = std::fs::read_to_string(path).map_err(|e| usage(format!("cannot read {shown}: {e}")))?;
    let raw = serde_json::from_str(&text).map_err(|e| usage(format!("{shown} is not valid JSON: {e}")))?;
    manifest::validate(&raw).map_err(|issues| {
        // Each issue escaped on its own: a newline inside a manifest string must
        // not forge a separate line once the issues are joined.
        let lines: Vec<String> = issues.iter().map(|i| crate::term::line(&i.to_string())).collect();
        usage(format!("{shown} is invalid (run zarpa validate):\n{}", lines.join("\n")))
    })
}

/// The endpoint the user trusts with the token (ruling C16).
pub(crate) fn trusted_endpoint(flag: Option<&str>, env: &CliEnv) -> Result<TrustedEndpoint, Failure> {
    let user_config = match &env.config_dir {
        Some(dir) => UserConfig::read(dir).map_err(|e| usage(format!("{e:#}")))?,
        None => UserConfig::default(),
    };
    TrustedEndpoint::resolve(flag, env.endpoint.as_deref(), user_config.endpoint.as_deref()).map_err(usage)
}

/// The engine and project a folder's command acts on: the trusted endpoint,
/// and the project from `--project` or `.zarpa/project.json` (whose endpoint
/// must be the trusted one; a cloned repo cannot redirect the token).
pub(crate) fn project_target(
    dir: &Path,
    endpoint_flag: Option<&str>,
    project_flag: Option<&str>,
    env: &CliEnv,
) -> Result<(Endpoint, String), Failure> {
    let file = ProjectFile::read(dir).map_err(|e| usage(format!("{e:#}")))?;
    let trusted = trusted_endpoint(endpoint_flag, env)?;
    let project = match (project_flag, &file) {
        (Some(p), _) => p.to_string(),
        (None, Some(f)) => {
            trusted.confirm_project_file(&f.endpoint).map_err(usage)?;
            f.project_id.clone()
        }
        (None, None) => {
            return Err(usage(format!(
                "no project: pass --project <id> or run inside a folder with {}",
                ProjectFile::path(Path::new(".")).display()
            )));
        }
    };
    Ok((trusted.endpoint, project))
}
