//! Commands. Each `run` returns a process exit code (see `crate::exit`)
//! and takes everything it reads from the environment as arguments, so
//! tests drive it without touching the real environment.
pub mod agents;
pub mod db;
pub mod deploy;
mod deploy_approvals;
mod deploy_writes;
pub mod doctor;
pub mod domains;
pub mod download;
pub mod env;
pub mod env_generate;
mod env_input;
mod env_pull;
mod env_targets;
pub(crate) mod functions;
pub mod github;
pub mod hosting;
pub mod import;
pub mod init;
pub mod keyed;
pub mod keys;
mod keys_git;
pub mod link;
pub mod login;
pub mod logout;
pub mod mcp;
pub mod messages;
pub mod privacy;
pub mod schema;
pub mod setup;
pub mod site;
pub mod subdomain;
pub mod subdomain_apply;
pub mod templates;
pub mod usage;
pub mod validate;
pub mod videos;
pub mod whoami;
pub mod workers;

use crate::console::ConsoleApi;
use crate::endpoint::{Endpoint, TrustedEndpoint};
use crate::envfile::{ENDPOINT_ENV, ProjectFile, UserConfig};
use crate::exit;
use crate::http::Secret;
use crate::locale::Locale;
use crate::manifest::{self, Manifest, Mode};
use crate::proof::Proofs;
use crate::term;
use std::io::Write;
use std::path::{Path, PathBuf};

/// What a command reads from outside the project: the agent token, the
/// endpoints the user trusts with it, where the user's own settings and
/// project proofs live, and the language.
#[derive(Debug)]
pub struct CliEnv {
    /// `ZARPA_TOKEN`, checked; else the saved login (`zarpa login`) of the
    /// trusted endpoint.
    pub token: anyhow::Result<Secret>,
    /// The engine base URL a saved login belongs to; `None` for
    /// `ZARPA_TOKEN`. A saved token is never sent anywhere else.
    pub token_endpoint: Option<String>,
    /// `ZARPA_ENDPOINT`.
    pub endpoint: Option<String>,
    /// User config folder (`~/.config/zarpa`), outside any project: the
    /// trusted endpoint, saved logins and the project proofs (`crate::proof`).
    pub config_dir: Option<PathBuf>,
    /// From `LANG`.
    pub locale: Locale,
}

/// Said when there is neither `ZARPA_TOKEN` nor a saved login.
pub const NOT_LOGGED_IN: &str =
    "not logged in: run zarpa login (CI and scripts set ZARPA_TOKEN to an agent token instead)";

impl CliEnv {
    /// From the process environment; an expiry warning goes to stderr.
    pub fn from_process() -> CliEnv {
        CliEnv::from_vars(&|k| std::env::var(k).ok(), &mut std::io::stderr())
    }

    /// From the variables `var` reads. The token is `ZARPA_TOKEN` when set,
    /// else the saved login for the endpoint the user trusts (env, user
    /// config, default): an expired one is an error, one close to expiry
    /// prints one warning on `err`.
    pub fn from_vars(var: &dyn Fn(&str) -> Option<String>, err: &mut dyn Write) -> CliEnv {
        let config_dir = UserConfig::dir_from(var);
        let endpoint = var(ENDPOINT_ENV);
        let mut env = CliEnv {
            token: Err(anyhow::anyhow!(NOT_LOGGED_IN)),
            token_endpoint: None,
            endpoint,
            config_dir,
            locale: Locale::from_env(),
        };
        if let Some(raw) = var(crate::http::TOKEN_ENV) {
            env.token = Secret::token(&raw);
            return env;
        }
        let Some(dir) = env.config_dir.clone() else { return env };
        let Ok(trusted) = trusted_endpoint(None, &env) else { return env };
        let base = trusted.endpoint.base().to_string();
        match crate::auth::store::get(&dir, &trusted.endpoint) {
            Ok(None) => {}
            Err(e) => env.token = Err(e.context(format!("cannot read your saved login for {base}"))),
            Ok(Some((token, meta))) => {
                let now = time::OffsetDateTime::now_utc();
                if meta.expiry(now) == crate::auth::Expiry::Expired {
                    env.token = Err(anyhow::anyhow!(
                        "your zarpa login for {base} expired on {}; run zarpa login",
                        term::line(&meta.expires_at)
                    ));
                } else {
                    if let Some(n) = meta.expiry_notice(&base, now) {
                        let _ = writeln!(err, "{n}");
                    }
                    env.token = Ok(token);
                }
                env.token_endpoint = Some(base);
            }
        }
        env
    }

    /// A copy (an error token keeps its message).
    pub fn duplicate(&self) -> CliEnv {
        CliEnv {
            token: self.token.as_ref().map(Clone::clone).map_err(|e| anyhow::anyhow!("{e:#}")),
            token_endpoint: self.token_endpoint.clone(),
            endpoint: self.endpoint.clone(),
            config_dir: self.config_dir.clone(),
            locale: self.locale,
        }
    }

    /// The token for a request to `endpoint`: `ZARPA_TOKEN` goes wherever
    /// the user points it; a saved login only to its own engine.
    pub fn token_for(&self, endpoint: &Endpoint) -> anyhow::Result<Secret> {
        let token = self.token.as_ref().map_err(|e| anyhow::anyhow!("{e:#}"))?;
        if let Some(bound) = &self.token_endpoint
            && Endpoint::parse(bound).ok().as_ref() != Some(endpoint)
        {
            anyhow::bail!(
                "your saved login is for {bound}, not {endpoint}; run zarpa login --endpoint {endpoint} \
                 (each engine gets its own login)"
            );
        }
        Ok(token.clone())
    }
}

/// A command failure: exit code and message.
#[derive(Debug)]
pub struct Failure(pub i32, pub String);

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

pub(crate) fn read_manifest(path: &Path, mode: Mode) -> Result<Manifest, Failure> {
    let shown = path.display();
    let text = std::fs::read_to_string(path).map_err(|e| usage(format!("cannot read {shown}: {e}")))?;
    let raw = serde_json::from_str(&text).map_err(|e| usage(format!("{shown} is not valid JSON: {e}")))?;
    manifest::validate(&raw, mode).map_err(|issues| {
        // Each issue escaped on its own: a newline inside a manifest string must
        // not forge a separate line once the issues are joined.
        let lines: Vec<String> = issues.iter().map(|i| crate::term::line(&i.to_string())).collect();
        usage(format!("{shown} is invalid (run zarpa validate):\n{}", lines.join("\n")))
    })
}

/// The endpoint the user trusts with the token: never one that only a file
/// inside the project names.
pub(crate) fn trusted_endpoint(flag: Option<&str>, env: &CliEnv) -> Result<TrustedEndpoint, Failure> {
    let user_config = match &env.config_dir {
        Some(dir) => UserConfig::read(dir).map_err(|e| usage(format!("{e:#}")))?,
        None => UserConfig::default(),
    };
    TrustedEndpoint::resolve(flag, env.endpoint.as_deref(), user_config.endpoint.as_deref()).map_err(usage)
}

/// The project proofs of the user config folder; a usage error when there
/// is no such folder (no `HOME` and no `XDG_CONFIG_HOME`).
pub(crate) fn proofs(env: &CliEnv) -> Result<Proofs, Failure> {
    env.config_dir.as_deref().map(Proofs::new).ok_or_else(|| {
        usage("cannot find your user config folder, where zarpa records the projects you chose; set HOME or XDG_CONFIG_HOME")
    })
}

/// The engine and project a folder's command acts on.
#[derive(Debug)]
pub(crate) struct Target {
    pub endpoint: Endpoint,
    pub project: String,
    /// Named with `--project`: `deploy` looks it up and records it
    /// ([`vouch_explicit`]); `doctor` only reads it.
    pub explicit: bool,
}

/// The trusted endpoint and the project from `--project` or
/// `.zarpa/project.json`. A project file is a file a cloned repo can ship,
/// so it is used only when its endpoint is the trusted one, it is not
/// pending, and the user's proof (outside the project) vouches for its
/// project, organization and engine in this very folder. Otherwise the
/// command stops here, before any request, and asks for `--project`.
pub(crate) fn project_target(
    dir: &Path,
    endpoint_flag: Option<&str>,
    project_flag: Option<&str>,
    env: &CliEnv,
) -> Result<Target, Failure> {
    let file = ProjectFile::read(dir).map_err(|e| usage(format!("{e:#}")))?;
    let trusted = trusted_endpoint(endpoint_flag, env)?;
    let (project, explicit) = match (project_flag, &file) {
        (Some(p), _) => (p.to_string(), true),
        (None, Some(f)) => {
            trusted.confirm_project_file(&f.endpoint).map_err(usage)?;
            let id = term::line(&f.project_id);
            if f.pending {
                return Err(usage(format!(
                    "project {id} may not exist yet (its creation never confirmed): run zarpa init --resume first"
                )));
            }
            let vouched = proofs(env)?
                .vouches(&f.project_id, &f.org_id, &trusted.endpoint, dir)
                .map_err(|e| usage(format!("{e:#}")))?;
            if !vouched {
                return Err(usage(format!(
                    "{} names project {id}, which you have not chosen for this folder, so zarpa will not touch it \
                     (a cloned repo can name anyone's project, yours included). --project {id} would apply THIS \
                     folder's zarpa.json to that project: pass it only if you created this folder yourself",
                    ProjectFile::path(dir).display()
                )));
            }
            (f.project_id.clone(), false)
        }
        (None, None) => {
            return Err(usage(format!(
                "no project: pass --project <id> or run inside a folder with {}",
                ProjectFile::path(Path::new(".")).display()
            )));
        }
    };
    Ok(Target { endpoint: trusted.endpoint, project, explicit })
}

/// For a project named with `--project` on a command that writes to it
/// (`deploy`): checks that it exists for this token, then records the
/// user's choice for `dir`, says so, so a later run can use
/// `.zarpa/project.json` without the flag. Read-only commands (`doctor`)
/// never call this: reading a project must not grant later writes. Failing
/// to record is a warning.
pub(crate) fn vouch_explicit(
    console: &ConsoleApi,
    target: &Target,
    dir: &Path,
    env_config: Option<&Path>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), Failure> {
    if !target.explicit {
        return Ok(());
    }
    let info = console.get_project(&target.project).map_err(runtime)?.ok_or_else(|| {
        runtime(format!("project {} does not exist (or this token cannot reach it)", term::line(&target.project)))
    })?;
    let Some(config) = env_config else { return Ok(()) };
    match Proofs::new(config).record(&info.id, &info.org_id, &target.endpoint, dir) {
        Ok(()) => writeln!(out, "{}", now_using(&info.id)),
        Err(e) => writeln!(err, "warning: could not record project {} for this folder: {e:#}", term::line(&info.id)),
    }
    .map_err(runtime)
}

/// Printed whenever a project is recorded as a folder's choice.
pub(crate) fn now_using(project: &str) -> String {
    format!("zarpa will now use project {} for this folder (deploy, doctor, init --resume)", term::line(project))
}
