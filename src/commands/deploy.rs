//! `zarpa deploy --schema`: applies a template's schema to its project,
//! additively, then runs the engine doctor.
//!
//! Seed data is never loaded here: deploy may run against a project with
//! real data, and seeding is `zarpa init`'s job.
use super::{Failure, finish, project_target, read_manifest, runtime, runtime_chain, usage, vouch_explicit};
use crate::apply;
use crate::capabilities;
use crate::commands::doctor;
use crate::console::ConsoleApi;
use crate::exit;
use crate::project::{KeySource, ProjectApi};
use std::io::Write;
use std::path::PathBuf;

/// Parsed `zarpa deploy` flags.
#[derive(Debug, Clone)]
pub struct DeployArgs {
    pub schema: bool,
    /// Project folder holding `zarpa.json` and `.zarpa/project.json`.
    pub dir: PathBuf,
    /// The engine to use, trusted with the token.
    pub endpoint: Option<String>,
    /// Overrides the project id in `.zarpa/project.json`; also how the user
    /// chooses a project zarpa init did not create in this folder.
    pub project: Option<String>,
}

/// What `zarpa deploy` reads from the environment.
pub use super::CliEnv as DeployEnv;

/// Runs the command. Exit codes: 0 ok, 1 runtime error or blocking doctor
/// findings, 2 usage or invalid manifest (or an untrusted endpoint or
/// project file), 3
/// missing capabilities, 4 schema conflicts.
pub fn run(args: &DeployArgs, env: DeployEnv, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let result = deploy(args, env, out, err);
    finish("deploy", result, err)
}

fn deploy(args: &DeployArgs, env: DeployEnv, out: &mut dyn Write, err: &mut dyn Write) -> Result<i32, Failure> {
    if !args.schema {
        return Err(usage("only --schema is supported for now: zarpa deploy --schema"));
    }
    let m = read_manifest(&args.dir.join("zarpa.json"))?;
    // The token's destination comes only from the user (flag, environment,
    // user config) or the default, never from a file inside the project, and
    // the project from --project or from a project file the user's own proof
    // vouches for: a cloned repo can neither redirect the token nor aim it
    // at someone else's project.
    let target = project_target(&args.dir, args.endpoint.as_deref(), args.project.as_deref(), &env)?;
    let (endpoint, project) = (target.endpoint.clone(), target.project.clone());
    let env_locale = env.locale;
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
    vouch_explicit(&console, &target, &args.dir, env.config_dir.as_deref(), out, err)?;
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
        writeln!(out, "nothing to apply: schema is up to date").map_err(io)?;
    } else {
        let applied = apply::execute(&plan, &m, &remote, &api).map_err(|e| runtime_chain(&e))?;
        writeln!(out, "applied {applied} change(s)").map_err(io)?;
    }

    // Engine findings plus the local key scan, as `zarpa doctor` reports them.
    let report = doctor::collect(&console, &project, &args.dir)?;
    let blocking = doctor::render(&report, env_locale, out).map_err(io)?;
    if blocking > 0 {
        return Err(Failure(
            exit::RUNTIME,
            format!("{blocking} critical/high doctor finding(s); fix them and run again"),
        ));
    }
    Ok(exit::OK)
}
