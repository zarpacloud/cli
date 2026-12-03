//! `zarpa deploy`: `--schema` applies a template's schema to its project,
//! additively, then runs the engine doctor; `--functions` deploys the
//! manifest's functions; `--site` publishes its static site. Any
//! combination runs in that order, and every check of the code parts
//! (deploy scope, runtimes, paths, keys, sizes) runs before the first write.
//!
//! Seed data is never loaded here: deploy may run against a project with
//! real data, and seeding is `zarpa init`'s job.
use super::hosting::Wait;
use super::{
    Failure, finish, functions, project_target, read_manifest, runtime, runtime_chain, site, usage, vouch_explicit,
};
use crate::apply;
use crate::capabilities;
use crate::commands::doctor;
use crate::console::ConsoleApi;
use crate::exit;
use crate::locale::Locale;
use crate::manifest::{Manifest, Mode};
use crate::project::{KeySource, ProjectApi};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Parsed `zarpa deploy` flags.
#[derive(Debug, Clone, Default)]
pub struct DeployArgs {
    pub schema: bool,
    /// Deploy the functions of zarpa.json.
    pub functions: bool,
    /// Publish the site of zarpa.json.
    pub site: bool,
    /// With `site`: a finished build to upload as it is.
    pub prebuilt: Option<PathBuf>,
    /// With `site`: upload and build, but do not activate.
    pub preview: bool,
    /// Project folder holding `zarpa.json` and `.zarpa/project.json`.
    pub dir: PathBuf,
    /// The engine to use, trusted with the token.
    pub endpoint: Option<String>,
    /// Overrides the project id in `.zarpa/project.json`; also how the user
    /// chooses a project zarpa init did not create in this folder.
    pub project: Option<String>,
    /// How builds are awaited.
    pub wait: Wait,
}

/// What `zarpa deploy` reads from the environment.
pub use super::CliEnv as DeployEnv;

/// Runs the command. Exit codes: 0 ok, 1 runtime error, a failed build, a
/// key in the files to upload or blocking doctor findings, 2 usage or
/// invalid manifest (an untrusted endpoint or project file, a runtime the
/// engine does not run, a token without the deploy scope), 3 missing
/// capabilities, 4 schema conflicts.
pub fn run(args: &DeployArgs, env: DeployEnv, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let result = deploy(args, env, out, err);
    finish("deploy", result, err)
}

fn deploy(args: &DeployArgs, env: DeployEnv, out: &mut dyn Write, err: &mut dyn Write) -> Result<i32, Failure> {
    if !(args.schema || args.functions || args.site) {
        return Err(usage("choose what to deploy: --schema, --functions and/or --site"));
    }
    if !args.site && (args.prebuilt.is_some() || args.preview) {
        return Err(usage("--prebuilt and --preview go with --site"));
    }
    let m = read_manifest(&args.dir.join("zarpa.json"), Mode::Project)?;
    if args.functions && m.functions.is_empty() {
        return Err(usage("zarpa.json declares no functions"));
    }
    if args.site && m.site.is_none() {
        return Err(usage("zarpa.json declares no site: add \"site\": {\"id\", \"name\", \"framework\"}"));
    }
    // The token's destination comes only from the user (flag, environment,
    // user config) or the default, never from a file inside the project, and
    // the project from --project or from a project file the user's own proof
    // vouches for: a cloned repo can neither redirect the token nor aim it
    // at someone else's project.
    let target = project_target(&args.dir, args.endpoint.as_deref(), args.project.as_deref(), &env)?;
    let (endpoint, project) = (target.endpoint.clone(), target.project.clone());
    let env_locale = env.locale;
    let token = env.token_for(&endpoint).map_err(|e| usage(format!("{e:#}")))?;

    let caps = capabilities::fetch_with_warnings(&endpoint, err).map_err(runtime)?;
    let mut needs: Vec<String> = Vec::new();
    if args.schema {
        needs.extend(m.requirements().iter().map(|c| c.as_str().to_string()));
    }
    // An app with a server (adapter ssr) needs an engine that runs them.
    let ssr = args.site && m.site.as_ref().is_some_and(crate::manifest::Site::is_ssr);
    for (on, cap) in [(args.functions, "functions"), (args.site, "sites"), (ssr, "site-apps")] {
        if on && !needs.iter().any(|n| n == cap) {
            needs.push(cap.into());
        }
    }
    let missing = caps.missing(&needs);
    if !missing.is_empty() {
        return Err(Failure(
            exit::MISSING_CAPABILITIES,
            format!("the engine at {endpoint} lacks {} required by {}", missing.join(", "), required_by(&m)),
        ));
    }

    let console = ConsoleApi::new(endpoint.clone(), token);
    vouch_explicit(&console, &target, &args.dir, env.config_dir.as_deref(), out, err)?;
    let api = ProjectApi::new(endpoint.clone(), project.clone(), KeySource::Session(console.clone(), project.clone()));
    let fns = if args.functions { Some(functions::prepare(&api, &m, &args.dir)?) } else { None };
    let site_plan = if args.site { Some(site::prepare(&api, &m, &args.dir, args.prebuilt.as_deref())?) } else { None };
    if args.schema {
        deploy_schema(&api, &console, &m, &project, &args.dir, env_locale, out)?;
    }
    if let Some(fns) = fns {
        functions::deploy(&api, &endpoint, &project, fns, args.wait, out)?;
    }
    if let Some(p) = site_plan {
        site::deploy(&api, p, args.preview, args.wait, out)?;
    }
    Ok(exit::OK)
}

/// Applies the schema plan, then runs the doctor.
fn deploy_schema(
    api: &ProjectApi,
    console: &ConsoleApi,
    m: &Manifest,
    project: &str,
    dir: &Path,
    env_locale: Locale,
    out: &mut dyn Write,
) -> Result<(), Failure> {
    let remote = apply::snapshot(api, m).map_err(|e| runtime_chain(&e))?;
    let plan = apply::plan(m, &remote);
    let io = |e: std::io::Error| runtime(e);
    writeln!(out, "schema plan for project {}:", crate::term::line(project)).map_err(io)?;
    for line in apply::render(&plan, m, &remote) {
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
        let applied = apply::execute(&plan, m, &remote, api).map_err(|e| runtime_chain(&e))?;
        writeln!(out, "applied {applied} change(s)").map_err(io)?;
    }

    // Engine findings plus the local key scan, as `zarpa doctor` reports them.
    let report = doctor::collect(console, project, dir)?;
    let blocking = doctor::render(&report, env_locale, out).map_err(io)?;
    if blocking > 0 {
        return Err(Failure(
            exit::RUNTIME,
            format!("{blocking} critical/high doctor finding(s); fix them and run again"),
        ));
    }
    Ok(())
}

/// How a failure names the manifest: its template, or the file.
fn required_by(m: &Manifest) -> String {
    match m.id.as_deref() {
        Some(id) => format!("template {id}"),
        None => "zarpa.json".into(),
    }
}
