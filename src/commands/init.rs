//! `zarpa init --template <id>`: a working project from a template, in
//! this order: check, copy, create the project (and record it at once in
//! `.zarpa/project.json`), platform, schema, seed, server key, `.env.local`,
//! `npm install`, doctor, next steps.
//!
//! Nothing is created on the engine before the template is validated and
//! the engine offers everything it needs. Once the project exists, any
//! failure leaves `.zarpa/project.json` behind and says how to resume with
//! `zarpa deploy --schema`; there is never an orphan project with no trace.
use super::{CliEnv, Failure, finish, read_manifest, runtime, runtime_chain, trusted_endpoint, usage};
use crate::apply;
use crate::capabilities;
use crate::commands::doctor;
use crate::console::ConsoleApi;
use crate::endpoint::{Endpoint, TrustSource};
use crate::envfile::{Credentials, EnvEntry, ProjectFile, write_env_local};
use crate::exit;
use crate::http::Secret;
use crate::manifest::Manifest;
use crate::project::{KeySource, ProjectApi};
use crate::seed::{self, SeedReport};
use crate::source::{Source, copy_template, template_name_ok};
use crate::term;
use rand::Rng;
use std::io::Write;
use std::path::{Path, PathBuf};
use time::OffsetDateTime;

/// Lifetime of the app's server key (the engine's maximum for agent keys).
pub const SERVER_KEY_DAYS: u32 = 365;
/// Longest project id the engine accepts (custom-id rule).
const PROJECT_ID_MAX: usize = 36;
/// Random suffix length of a generated project id.
const SUFFIX_LEN: usize = 6;

/// Parsed `zarpa init` flags.
#[derive(Debug, Clone)]
pub struct InitArgs {
    pub template: String,
    pub endpoint: Option<String>,
    /// Default `./<template>`.
    pub dir: Option<PathBuf>,
    pub source: Option<String>,
    pub project_id: Option<String>,
    pub no_install: bool,
}

/// `<template>-<6 lowercase alnum>`, the template part shortened so the id
/// stays within the engine's 36 characters.
pub fn project_id_for(template: &str) -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::rng();
    let suffix: String = (0..SUFFIX_LEN).map(|_| char::from(ALPHABET[rng.random_range(0..ALPHABET.len())])).collect();
    let keep = PROJECT_ID_MAX - SUFFIX_LEN - 1;
    let base: String = template.chars().take(keep).collect();
    format!("{}-{suffix}", base.trim_end_matches('-'))
}

/// Runs the command. Exit codes: 0 ok, 1 runtime error (or blocking doctor
/// findings), 2 usage or invalid template, 3 missing capabilities.
pub fn run(args: &InitArgs, env: CliEnv, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let result = init(args, env, out, err);
    finish("init", result, err)
}

fn init(args: &InitArgs, env: CliEnv, out: &mut dyn Write, err: &mut dyn Write) -> Result<i32, Failure> {
    let id = args.template.as_str();
    // 1. The template: a safe name, a valid manifest whose id is the name.
    if !template_name_ok(id) {
        return Err(usage(format!("\"{id}\" is not a template name (a-z, 0-9 and -, 3-40 characters)")));
    }
    let root = Source::resolve(args.source.as_deref()).open().map_err(|e| runtime_chain(&e))?;
    let template_dir = root.template_dir(id).map_err(|e| usage(format!("{e:#}")))?;
    let m = read_manifest(&template_dir.join("zarpa.json"))?;
    if m.id != id {
        return Err(usage(format!("templates/{id}/zarpa.json declares id \"{}\"; they must match", m.id)));
    }
    let trusted = trusted_endpoint(args.endpoint.as_deref(), &env)?;
    let locale = env.locale;
    let token = env.token.map_err(|e| usage(e.to_string()))?;
    let dest = args.dir.clone().unwrap_or_else(|| PathBuf::from(id));
    // Checked again by the copy; here so a busy folder fails before any request.
    if std::fs::read_dir(&dest).is_ok_and(|mut d| d.next().is_some()) {
        return Err(usage(format!("{} is not empty; pick another --dir", dest.display())));
    }

    // 2. Every feature the template needs, before anything is created.
    let caps = capabilities::fetch_with_warnings(&trusted.endpoint, err).map_err(runtime)?;
    let requires: Vec<String> = m.requires.iter().map(|c| c.as_str().to_string()).collect();
    let missing = caps.missing(&requires);
    if !missing.is_empty() {
        return Err(Failure(
            exit::MISSING_CAPABILITIES,
            format!(
                "This template needs features this Zarpa server does not offer yet: {} (coming). Nothing was created.",
                missing.join(", ")
            ),
        ));
    }

    // 3. The files.
    let dest_existed = dest.exists();
    let dest_fresh = !dest_existed || std::fs::read_dir(&dest).is_ok_and(|mut d| d.next().is_none());
    if let Err(e) = copy_template(&template_dir, &dest) {
        // Only a folder this run filled is cleaned; a non-empty one is never touched.
        if dest_fresh {
            remove_copy(&dest, dest_existed);
        }
        return Err(usage(format!("{e:#}")));
    }

    // 4. The project, recorded at once.
    let console = ConsoleApi::new(trusted.endpoint.clone(), token);
    let project_id = args.project_id.clone().unwrap_or_else(|| project_id_for(id));
    let created = console.me().and_then(|me| console.create_project(&me.org_id, &project_id, &m.name.en));
    let info = match created {
        Ok(info) => info,
        Err(e) => {
            // Nothing exists on the engine: leave no half-made folder either.
            remove_copy(&dest, dest_existed);
            return Err(runtime(format!("{e}. Nothing was created.")));
        }
    };
    let file =
        ProjectFile { endpoint: trusted.endpoint.base().to_string(), project_id: info.id.clone(), org_id: info.org_id };
    let recorded = file.write(&dest);

    let ctx = Ctx { m: &m, endpoint: &trusted.endpoint, console: &console, project: &info.id, dest: &dest, locale };
    let steps = match &recorded {
        Ok(()) => after_project(&ctx, args.no_install, out, err),
        Err(e) => Err(runtime_chain(e)),
    };
    steps.map_err(|Failure(_, cause)| {
        let mut resume = format!("cd {} && zarpa deploy --schema", dest.display());
        if trusted.source == TrustSource::Flag {
            resume.push_str(&format!(" --endpoint {}", trusted.endpoint));
        }
        if recorded.is_err() {
            resume.push_str(&format!(" --project {}", info.id));
        }
        Failure(exit::RUNTIME, format!("{cause}\nProject {} was created. Fix the cause and run: {resume}", info.id))
    })
}

/// Removes the files step 3 copied (the folder was absent or empty).
fn remove_copy(dest: &Path, existed: bool) {
    let _ = std::fs::remove_dir_all(dest);
    if existed {
        let _ = std::fs::create_dir(dest);
    }
}

struct Ctx<'a> {
    m: &'a Manifest,
    endpoint: &'a Endpoint,
    console: &'a ConsoleApi,
    project: &'a str,
    dest: &'a Path,
    locale: crate::locale::Locale,
}

/// Steps 5-12. Any `Err` here is reported with the resume command.
fn after_project(c: &Ctx<'_>, no_install: bool, out: &mut dyn Write, err: &mut dyn Write) -> Result<i32, Failure> {
    let io = |e: std::io::Error| runtime(e);
    let m = c.m;
    writeln!(out, "created project {} in {}", term::line(c.project), term::line(&c.dest.display().to_string()))
        .map_err(io)?;

    // 5. The local dev server may call the project from the browser.
    c.console.add_web_platform(c.project, "localhost", "localhost").map_err(runtime)?;

    // 6. Schema, with a session key.
    let api = ProjectApi::new(
        c.endpoint.clone(),
        c.project.to_string(),
        KeySource::Session(c.console.clone(), c.project.to_string()),
    );
    let remote = apply::snapshot(&api, m).map_err(|e| runtime_chain(&e))?;
    let plan = apply::plan(m, &remote);
    if !plan.conflicts.is_empty() {
        let lines: Vec<String> = apply::render(&plan, m, &remote).iter().map(|l| term::line(l)).collect();
        return Err(runtime(format!("the new project already has a conflicting schema:\n{}", lines.join("\n"))));
    }
    let applied = apply::execute(&plan, m, &remote, &api).map_err(|e| runtime_chain(&e))?;
    writeln!(out, "schema: {applied} change(s) applied").map_err(io)?;

    // 7. Demo data. Logins are on disk (.zarpa/credentials.json) before each user exists.
    let seed_set = seed::load_seed(c.dest, m, OffsetDateTime::now_utc()).map_err(|e| runtime_chain(&e))?;
    let mut creds = Credentials::open(c.dest).map_err(|e| runtime_chain(&e))?;
    let report = seed::apply_seed(&seed_set, &m.database.id, &api, &mut creds).map_err(|e| runtime_chain(&e))?;
    writeln!(
        out,
        "seed: {} user(s), {} document(s) created, {} already there",
        report.users_created.len(),
        report.docs_new,
        report.docs_existed + report.users_known.len() + report.users_existed.len() + report.users_unconfirmed.len()
    )
    .map_err(io)?;

    // 8. The app's server key (data scopes only, bound to this agent token).
    let server_key = match &m.server_key {
        Some(k) => Some(
            c.console
                .create_runtime_key(c.project, &format!("{}-server", m.id), &k.scopes, SERVER_KEY_DAYS)
                .map_err(runtime)?,
        ),
        None => None,
    };

    // 9. .env.local (0600, git-ignored).
    let vars = env_entries(c, server_key.as_ref(), &report, err).map_err(io)?;
    write_env_local(c.dest, &vars).map_err(|e| runtime_chain(&e))?;
    writeln!(out, "wrote .env.local (keys and the demo login stay there; never commit it)").map_err(io)?;

    // 10. Dependencies.
    if !no_install {
        npm_install(c.dest, err).map_err(io)?;
    }

    // 11. Doctor (engine findings and the local key scan).
    let doctor_report = doctor::collect(c.console, c.project, c.dest)?;
    let blocking = doctor::render(&doctor_report, c.locale, out).map_err(io)?;

    // 12. Next steps.
    let dir = term::line(&c.dest.display().to_string());
    writeln!(out, "\nnext: cd {dir} && npm run dev").map_err(io)?;
    if blocking > 0 {
        writeln!(err, "zarpa init: fix the doctor findings above, then run: cd {dir} && zarpa doctor").map_err(io)?;
        return Ok(exit::RUNTIME);
    }
    Ok(exit::OK)
}

/// The `.env.local` lines, in the documented order.
fn env_entries(
    c: &Ctx<'_>,
    server_key: Option<&Secret>,
    report: &SeedReport,
    err: &mut dyn Write,
) -> std::io::Result<Vec<EnvEntry>> {
    let m = c.m;
    let plain = |name: &str, value: String| EnvEntry { name: name.into(), value, secret: false };
    let secret = |name: &str, value: String| EnvEntry { name: name.into(), value, secret: true };
    let mut vars = vec![
        plain("NEXT_PUBLIC_ZARPA_ENDPOINT", c.endpoint.v1()),
        plain("NEXT_PUBLIC_ZARPA_PROJECT", c.project.to_string()),
        plain("NEXT_PUBLIC_ZARPA_DATABASE", m.database.id.clone()),
    ];
    if let Some(k) = server_key {
        vars.push(secret("ZARPA_API_KEY", k.expose().to_string()));
    }
    if let Some(user) = m.seed.as_ref().and_then(|s| s.users.first()) {
        let known = report
            .users_created
            .iter()
            .chain(&report.users_known)
            .find(|(email, _)| *email == user.email)
            .map(|(_, p)| p.expose().to_string());
        if known.is_none() {
            writeln!(
                err,
                "warning: the demo user {} already existed with a password zarpa does not know; \
                 ZARPA_DEMO_PASSWORD is left empty",
                term::line(&user.email)
            )?;
        }
        vars.push(plain("ZARPA_DEMO_EMAIL", user.email.clone()));
        vars.push(secret("ZARPA_DEMO_PASSWORD", known.unwrap_or_default()));
    }
    for e in &m.env {
        vars.push(EnvEntry { name: e.name.clone(), value: e.default.clone().unwrap_or_default(), secret: e.secret });
    }
    Ok(vars)
}

/// `npm install` in the project; a missing or failing npm is a warning.
fn npm_install(dir: &Path, err: &mut dyn Write) -> std::io::Result<()> {
    match std::process::Command::new("npm").arg("install").current_dir(dir).status() {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => writeln!(err, "warning: npm install failed ({s}); run it yourself in the project folder"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            writeln!(err, "warning: npm was not found; install Node.js, then run npm install in the project folder")
        }
        Err(e) => writeln!(err, "warning: could not run npm install ({e}); run it yourself"),
    }
}
