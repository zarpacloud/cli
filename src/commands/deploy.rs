//! `zarpa deploy`: `--schema` applies a template's schema to its project,
//! additively, then runs the engine doctor, and applies room rules,
//! matchmaking queues, leaderboards and platforms; `--functions` deploys
//! the manifest's functions and room workers; `--site` publishes its site.
//! Room rules go after the room workers they name when both run. Any
//! combination runs in that order, and every check of the code parts
//! (deploy scope, runtimes, paths, keys, sizes) runs before the first write.
//!
//! Seed data is never loaded here: deploy may run against a project with
//! real data, and seeding is `zarpa init`'s job.
use super::hosting::{self, Wait};
use super::{
    Failure, finish, functions, project_target, read_manifest, runtime, runtime_chain, site, usage, vouch_explicit,
};
use crate::apply;
use crate::capabilities;
use crate::commands::doctor;
use crate::console::ConsoleApi;
use crate::exit;
use crate::http::Secret;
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
    /// stdin is a terminal: an unlinked folder runs `zarpa link` first.
    pub interactive: bool,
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
    // A folder never linked: link it first (interactive), or say how.
    if args.project.is_none() && !crate::envfile::ProjectFile::path(&args.dir).exists() {
        if !args.interactive {
            let fix = crate::fixhint::Fix::with(
                "project_not_linked",
                "detects the app, picks the project and writes zarpa.json",
                Some("zarpa link".into()),
            );
            return Err(usage(format!(
                "this folder is not linked to a Zarpa project (--project <id> names one for this run).\n{}",
                fix.line()
            )));
        }
        writeln!(out, "This folder is not linked to a project yet: running zarpa link first.").map_err(runtime)?;
        let link = super::link::LinkArgs {
            dir: args.dir.clone(),
            endpoint: args.endpoint.clone(),
            interactive: true,
            git: crate::git::Git::system(),
            ..Default::default()
        };
        let code = super::link::run(&link, env.duplicate(), out, err);
        if code != exit::OK {
            return Ok(code);
        }
        // A login the link just made is read back.
        if env.token.is_err() {
            return deploy(args, DeployEnv::from_process(), out, err);
        }
    }
    let m = read_manifest(&args.dir.join("zarpa.json"), Mode::Project)?;
    if args.functions && m.functions.is_empty() && !m.has_room_workers() {
        return Err(usage("zarpa.json declares no functions or room workers"));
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
    // Every declared variable is checked before anything is written.
    let resolution = resolve_vars(&api, &console, &m, &project, args, out)?;
    let mut known = DeployKnown {
        api: &api,
        console: &console,
        m: &m,
        project: &project,
        made: Default::default(),
        site_url: None,
    };
    if args.schema {
        deploy_schema(&api, &console, &m, &project, &args.dir, env_locale, out)?;
    }
    // The site's address, when a variable takes it (the site's own or a
    // function's `sameAs` of it): known before the first write, so no
    // member is written empty.
    let mut site_plan = site_plan;
    if resolution.to_set.iter().any(|s| s.value == crate::vars::VarValue::SiteUrl) {
        known.site_url = site_address(&api, &m, site_plan.as_mut())?;
    }
    // A new shared value reaches the members not being deployed now (they
    // exist) in this same run, so a group never ends up split.
    let deployed = |t: &crate::vars::Target| match t {
        crate::vars::Target::Site(_) => args.site,
        crate::vars::Target::Function(_) => args.functions,
    };
    let mut others: Vec<crate::vars::Target> = Vec::new();
    for s in resolution.to_set.iter().filter(|s| !deployed(&s.target)) {
        if !others.contains(&s.target) {
            others.push(s.target.clone());
        }
    }
    for t in &others {
        write_vars(&api, &resolution.to_set, t, &mut known, out)?;
    }
    if let Some(fns) = fns {
        functions::deploy(&api, &project, fns, &resolution.to_set, &mut known, args.wait, out)?;
    }
    // After the workers, so a rule never names a worker this run failed to deploy.
    if args.schema {
        apply_rooms_and_platforms(&api, &console, &m, &project, out).map_err(|e| runtime_chain(&e))?;
    }
    if let Some(p) = site_plan {
        site::deploy(&api, p, &resolution.to_set, &mut known, args.preview, args.wait, out)?;
    }
    // After the upload: the site is live at its default address before its
    // chosen label moves.
    if let Some(site) = m.site.as_ref().filter(|_| args.site) {
        super::subdomain_apply::apply_declared(&api, site, args.preview, out)?;
    }
    Ok(exit::OK)
}

/// The site's address with the engine's port, for `from: siteUrl`. A site
/// this run deploys that does not exist yet is created now (its settings;
/// the upload still comes after the functions), so a function deployed
/// before it gets the real address. `None`: no site, or one that does not
/// exist and is not deployed now.
fn site_address(api: &ProjectApi, m: &Manifest, plan: Option<&mut site::Prepared>) -> Result<Option<String>, Failure> {
    let Some(site) = &m.site else { return Ok(None) };
    let what = format!("site {}", site.id);
    let path = format!("/sites/{}", crate::console::seg(&site.id).map_err(runtime)?);
    let mut cur = api.get_opt(&path).map_err(|e| hosting::engine(&what, &e))?;
    if cur.is_none()
        && let Some(p) = plan
    {
        p.upsert_now(api)?;
        cur = api.get_opt(&path).map_err(|e| hosting::engine(&what, &e))?;
    }
    Ok(cur.map(|c| hosting::with_engine_port(hosting::s(&c, "url"), api.endpoint())).filter(|u| !u.is_empty()))
}

/// Values Zarpa knows, for `from`: computed or minted only when needed.
struct DeployKnown<'a> {
    api: &'a ProjectApi,
    console: &'a ConsoleApi,
    m: &'a Manifest,
    project: &'a str,
    /// Values made in this run (one minted key for a whole group).
    made: std::collections::HashMap<crate::manifest::Builtin, Secret>,
    /// The site's address (see [`site_address`]).
    site_url: Option<String>,
}

impl crate::vars::Known for DeployKnown<'_> {
    fn site_url(&self) -> Option<&str> {
        self.site_url.as_deref()
    }

    fn value(&mut self, b: crate::manifest::Builtin) -> anyhow::Result<crate::vars::VarValue> {
        use crate::manifest::Builtin;
        use crate::vars::VarValue;
        if let Some(v) = self.made.get(&b) {
            return Ok(VarValue::Now(v.clone()));
        }
        let made = match b {
            Builtin::Endpoint => VarValue::Now(Secret::new(self.api.endpoint().v1())),
            Builtin::ProjectId => VarValue::Now(Secret::new(self.project)),
            Builtin::SiteUrl => VarValue::SiteUrl,
            Builtin::ClientKey => {
                let keys = self.console.client_keys(self.project)?.unwrap_or_default();
                let key = match keys.into_iter().find(|k| k.enabled && !k.replaced) {
                    Some(k) => k.key,
                    None => self.console.create_client_key(self.project, "web")?.key,
                };
                VarValue::Now(Secret::new(key))
            }
            Builtin::ServerKey => {
                let scopes: Vec<String> = match &self.m.server_key {
                    Some(k) => k.scopes.clone(),
                    None => anyhow::bail!(
                        "a variable takes the server key (from: serverKey), but zarpa.json declares no serverKey.scopes"
                    ),
                };
                let key = self.console.create_runtime_key(
                    self.project,
                    &format!("{}-server", self.project),
                    &scopes,
                    crate::console::RUNTIME_KEY_DEFAULT_DAYS,
                )?;
                VarValue::Now(key)
            }
        };
        if let (VarValue::Now(v), Builtin::ServerKey | Builtin::ClientKey) = (&made, b) {
            self.made.insert(b, v.clone());
        }
        Ok(made)
    }
}

/// Lists the engine's variables of the targets being deployed (and of the
/// other declared ones that exist) and resolves the declared ones. Missing
/// required variables stop the deploy here, before any write.
fn resolve_vars(
    api: &ProjectApi,
    console: &ConsoleApi,
    m: &Manifest,
    project: &str,
    args: &DeployArgs,
    out: &mut dyn Write,
) -> Result<crate::vars::Resolution, Failure> {
    use crate::vars::{self, Target};
    if vars::declared(m).is_empty() || !(args.site || args.functions) {
        return Ok(vars::Resolution::default());
    }
    let mut engine = vars::EngineVars::new();
    let mut targets: Vec<(Target, bool)> = Vec::new();
    if let Some(s) = &m.site {
        targets.push((Target::Site(s.id.clone()), args.site));
    }
    for f in &m.functions {
        targets.push((Target::Function(f.id.clone()), args.functions));
    }
    for (t, deploying) in targets {
        match vars::list(api, &t).map_err(|e| hosting::engine(&t.label(), &e))? {
            Some(list) => {
                engine.insert(t, list);
            }
            // Created by this deploy: it has no variables yet.
            None if deploying => {
                engine.insert(t, Vec::new());
            }
            None => {}
        }
    }
    let mut known = DeployKnown { api, console, m, project, made: Default::default(), site_url: None };
    let mut r = vars::resolve(m, &engine, &mut known).map_err(|e| runtime_chain(&e))?;
    // Only what blocks the targets being deployed stops this run.
    let deployed = |t: &Target| match t {
        Target::Site(_) => args.site,
        Target::Function(_) => args.functions,
    };
    r.missing.retain(|(t, _)| deployed(t));
    if !r.missing.is_empty() {
        let mut msg = vars::missing_message(&r.missing);
        for n in &r.notes {
            msg.push_str(&format!("\nnote: {n}"));
        }
        return Err(Failure(exit::USAGE, msg));
    }
    for n in &r.notes {
        writeln!(out, "note: {}", crate::term::line(n)).map_err(runtime)?;
    }
    Ok(r)
}

/// Writes the resolved variables of `target`; names only are printed.
pub(crate) fn write_vars(
    api: &ProjectApi,
    vars: &[crate::vars::ToSet],
    target: &crate::vars::Target,
    known: &mut dyn crate::vars::Known,
    out: &mut dyn Write,
) -> Result<(), Failure> {
    for v in vars.iter().filter(|v| &v.target == target) {
        let what = format!("{} variable {}", target.label(), v.name);
        match crate::vars::write(api, v, Some(&mut *known)).map_err(|e| hosting::engine(&what, &e))? {
            crate::vars::Written::Set => writeln!(out, "{what}: set").map_err(runtime)?,
            crate::vars::Written::Unchanged => {}
            crate::vars::Written::NoSiteYet => {
                writeln!(out, "{what}: not set yet: the site does not exist; zarpa deploy --site sets it")
                    .map_err(runtime)?
            }
            crate::vars::Written::KeptOwn => {
                writeln!(out, "{what}: kept: it holds another address, set by hand").map_err(runtime)?
            }
            crate::vars::Written::Approval(id) => {
                writeln!(out, "{what}: waits for approval {}", crate::term::line(&id)).map_err(runtime)?
            }
        }
    }
    Ok(())
}

/// Room rules, leaderboards and matchmaking queues (additive: created or
/// brought in line, never deleted) and the declared platforms (an agent's
/// addition waits for approval); one line each on `out`.
pub fn apply_rooms_and_platforms(
    api: &ProjectApi,
    console: &ConsoleApi,
    m: &Manifest,
    project: &str,
    out: &mut dyn Write,
) -> anyhow::Result<()> {
    for line in apply::apply_multiplayer(api, m)? {
        writeln!(out, "{}", crate::term::line(&line))?;
    }
    for p in &m.platforms {
        let ident = p.hostname.clone().or(p.key.clone()).unwrap_or_default();
        let label = p.name.clone().unwrap_or_else(|| ident.clone());
        let r = console.add_platform(project, p.kind.as_str(), &label, p.hostname.as_deref(), p.key.as_deref())?;
        let line = match r {
            crate::console::PlatformOutcome::Added => format!("platform {ident}: added"),
            crate::console::PlatformOutcome::Exists => format!("platform {ident}: exists"),
            crate::console::PlatformOutcome::Approval(id) => {
                format!("platform {ident}: waits for an owner or admin to approve it (approval {id})")
            }
        };
        writeln!(out, "{}", crate::term::line(&line))?;
    }
    Ok(())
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
