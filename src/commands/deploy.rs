//! `zarpa deploy --schema`: applies a template's schema to its project,
//! additively, then runs the engine doctor.
//!
//! Seed data is never loaded here: deploy may run against a project with
//! real data, and seeding is `zarpa init`'s job.
use crate::apply;
use crate::capabilities;
use crate::commands::doctor;
use crate::console::ConsoleApi;
use crate::endpoint::TrustedEndpoint;
use crate::envfile::{ENDPOINT_ENV, ProjectFile, UserConfig};
use crate::exit;
use crate::http::Secret;
use crate::manifest::{self, Manifest};
use crate::project::{KeySource, ProjectApi};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Parsed `zarpa deploy` flags.
#[derive(Debug, Clone)]
pub struct DeployArgs {
    pub schema: bool,
    /// Project folder holding `zarpa.json` and `.zarpa/project.json`.
    pub dir: PathBuf,
    /// The engine to use; trusted with the token (ruling C16).
    pub endpoint: Option<String>,
    /// Overrides the project id in `.zarpa/project.json`.
    pub project: Option<String>,
}

/// What `zarpa deploy` reads from outside the project: the agent token, and
/// the endpoints the user trusts with it (ruling C16).
#[derive(Debug)]
pub struct DeployEnv {
    /// `ZARPA_TOKEN`, checked.
    pub token: anyhow::Result<Secret>,
    /// `ZARPA_ENDPOINT`.
    pub endpoint: Option<String>,
    /// User config folder (`~/.config/zarpa`), outside any project.
    pub config_dir: Option<PathBuf>,
}

impl DeployEnv {
    pub fn from_process() -> DeployEnv {
        DeployEnv {
            token: Secret::token_from_env(),
            endpoint: std::env::var(ENDPOINT_ENV).ok(),
            config_dir: UserConfig::dir_from_env(),
        }
    }
}

/// Runs the command. Exit codes: 0 ok, 1 runtime error or blocking doctor
/// findings, 2 usage or invalid manifest (or an untrusted endpoint), 3
/// missing capabilities, 4 schema conflicts.
pub fn run(args: &DeployArgs, env: DeployEnv, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    match deploy(args, env, out, err) {
        Ok(code) => code,
        Err(Failure(code, message)) => {
            // Nothing left to report to if stderr itself is closed.
            // Messages quote the manifest, the project file and the engine.
            let _ = writeln!(err, "zarpa deploy: {}", crate::term::text(&message));
            code
        }
    }
}

struct Failure(i32, String);

fn usage(m: impl Into<String>) -> Failure {
    Failure(exit::USAGE, m.into())
}

fn runtime(e: impl std::fmt::Display) -> Failure {
    Failure(exit::RUNTIME, e.to_string())
}

/// `{:#}` prints an anyhow error with its causes on one line.
fn runtime_chain(e: &anyhow::Error) -> Failure {
    Failure(exit::RUNTIME, format!("{e:#}"))
}

fn deploy(args: &DeployArgs, env: DeployEnv, out: &mut dyn Write, err: &mut dyn Write) -> Result<i32, Failure> {
    if !args.schema {
        return Err(usage("only --schema is supported for now: zarpa deploy --schema"));
    }
    let m = read_manifest(&args.dir.join("zarpa.json"))?;
    let file = ProjectFile::read(&args.dir).map_err(|e| usage(format!("{e:#}")))?;
    // The token's destination comes only from the user (flag, environment,
    // user config) or the default, never from a file inside the project:
    // a cloned repo must not redirect it (ruling C16).
    let user_config = match &env.config_dir {
        Some(dir) => UserConfig::read(dir).map_err(|e| usage(format!("{e:#}")))?,
        None => UserConfig::default(),
    };
    let trusted =
        TrustedEndpoint::resolve(args.endpoint.as_deref(), env.endpoint.as_deref(), user_config.endpoint.as_deref())
            .map_err(usage)?;
    let project = match (&args.project, &file) {
        (Some(p), _) => p.clone(),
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
    let endpoint = trusted.endpoint;
    let token = env.token.map_err(|e| usage(e.to_string()))?;

    let caps = capabilities::fetch_with_warnings(&endpoint, err).map_err(runtime)?;
    let requires: Vec<String> = m.requires.iter().map(|c| c.as_str().to_string()).collect();
    let missing = caps.missing(&requires);
    if !missing.is_empty() {
        return Err(Failure(
            exit::MISSING_CAPABILITIES,
            format!("the engine at {endpoint} lacks {} required by template {}", missing.join(", "), m.id),
        ));
    }

    let console = ConsoleApi::new(endpoint.clone(), token);
    let api = ProjectApi::new(endpoint, project.clone(), KeySource::Session(console.clone(), project.clone()));
    let remote = apply::snapshot(&api, &m).map_err(|e| runtime_chain(&e))?;
    let plan = apply::plan(&m, &remote);
    let io = |e: std::io::Error| runtime(e);
    writeln!(out, "schema plan for project {}:", crate::term::line(&project)).map_err(io)?;
    for line in apply::render(&plan, &m, &remote) {
        writeln!(out, "  {}", crate::term::line(&line)).map_err(io)?;
    }
    if !plan.conflicts.is_empty() {
        return Err(Failure(
            exit::SCHEMA_CONFLICT,
            format!(
                "{} conflict(s): zarpa never alters or deletes existing attributes or indexes; \
                 change zarpa.json to match the project, or migrate the data yourself",
                plan.conflicts.len()
            ),
        ));
    }
    if plan.ops.is_empty() {
        writeln!(out, "schema is up to date").map_err(io)?;
    } else {
        let applied = apply::execute(&plan, &m, &remote, &api).map_err(|e| runtime_chain(&e))?;
        writeln!(out, "applied {applied} change(s)").map_err(io)?;
    }

    let report = console.doctor(&project).map_err(runtime)?;
    let blocking = doctor::render(&report, out).map_err(io)?;
    if blocking > 0 {
        return Err(Failure(
            exit::RUNTIME,
            format!("{blocking} critical/high doctor finding(s); fix them and run again"),
        ));
    }
    Ok(exit::OK)
}

fn read_manifest(path: &Path) -> Result<Manifest, Failure> {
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
