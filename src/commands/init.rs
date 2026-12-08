//! `zarpa init --template <id>`: a working project from a template, in
//! this order: check, copy, create the project (and record it at once in
//! `.zarpa/project.json`), platform, schema (with room rules and platforms),
//! seed, server key, `.env.local`, `npm install`, doctor, next steps.
//!
//! Nothing is created on the engine before the template is validated and
//! the engine offers everything it needs. Once the project exists (or may
//! exist), any failure leaves `.zarpa/project.json` behind and prints
//! `zarpa init --resume`, which finishes every later step idempotently;
//! there is never an orphan project with no trace.
//!
//! The user's choice of project for the folder is recorded outside it
//! (`crate::proof`): before the create request for a generated id, after a
//! confirmed create for an id given with `--project-id`. `deploy`, `doctor`
//! and `--resume` act on a folder's project only with that record.
use super::{CliEnv, Failure, finish, proofs, read_manifest, runtime, runtime_chain, trusted_endpoint, usage};
use crate::apply;
use crate::capabilities;
use crate::commands::doctor;
use crate::console::{ConsoleApi, ProjectInfo};
use crate::endpoint::{Endpoint, TrustSource, TrustedEndpoint};
use crate::envfile::{Credentials, EnvEntry, ProjectFile, read_env_local, write_env_local};
use crate::exit;
use crate::http::{ApiError, Secret};
use crate::manifest::{Manifest, Mode};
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
/// Printed whenever init leaves the app a server key: the engine deletes
/// keys an agent token minted when that token is revoked or its member
/// loses access, and a deployed app would break without warning.
pub const SERVER_KEY_NOTE: &str = "note: SERVER_API_KEY is bound to the agent token that created it: revoking that \
                                   token (or removing its member, or demoting it below developer) deletes the key. For production, \
                                   create a key in the console.";

/// The `.env.local` name of the app's server key.
pub const SERVER_KEY_ENV: &str = "SERVER_API_KEY";
/// Its earlier name. Deprecated: the engine reserves the `ZARPA_` prefix,
/// so a deployed site cannot hold it; still read (and replaced) here.
pub const LEGACY_SERVER_KEY_ENV: &str = "ZARPA_API_KEY";

/// Longest project id the engine accepts (custom-id rule).
const PROJECT_ID_MAX: usize = 36;
/// Random suffix length of a generated project id.
const SUFFIX_LEN: usize = 6;

/// Parsed `zarpa init` flags.
#[derive(Debug, Clone)]
pub struct InitArgs {
    /// Required unless `resume`; with `resume`, checked against `zarpa.json`.
    pub template: Option<String>,
    pub endpoint: Option<String>,
    /// Default `./<template>` (`.` with `resume`).
    pub dir: Option<PathBuf>,
    pub source: Option<String>,
    pub project_id: Option<String>,
    pub no_install: bool,
    /// Finish an init that stopped after the project was created.
    pub resume: bool,
    /// The first repository and commit of the new folder (as the person).
    pub git: crate::git::Git,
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
    let result = if args.resume { resume(args, env, out, err) } else { init(args, env, out, err) };
    finish("init", result, err)
}

/// The command that finishes an interrupted init.
fn resume_command(dest: &Path, trusted: &TrustedEndpoint, project_without_file: Option<&str>) -> String {
    let mut cmd = format!("cd {} && zarpa init --resume", term::shell_quote(&dest.display().to_string()));
    if trusted.source == TrustSource::Flag {
        cmd.push_str(&format!(" --endpoint {}", term::shell_quote(trusted.endpoint.base())));
    }
    if let Some(id) = project_without_file {
        cmd.push_str(&format!(" --project-id {}", term::shell_quote(id)));
    }
    cmd
}

/// A create that failed with a 4xx was refused before anything was stored;
/// a network error, timeout or 5xx may have created the project.
fn definitely_not_created(e: &ApiError) -> bool {
    (400..500).contains(&e.status)
}

/// Capabilities the engine lacks, as the exit-3 failure.
fn check_capabilities(m: &Manifest, endpoint: &Endpoint, tail: &str, err: &mut dyn Write) -> Result<(), Failure> {
    let caps = capabilities::fetch_with_warnings(endpoint, err).map_err(runtime)?;
    let requires: Vec<String> = m.requirements().iter().map(|c| c.as_str().to_string()).collect();
    let missing = caps.missing(&requires);
    if missing.is_empty() {
        return Ok(());
    }
    Err(Failure(
        exit::MISSING_CAPABILITIES,
        format!(
            "This template needs features this Zarpa server does not offer yet: {} (coming). {tail}",
            missing.join(", ")
        ),
    ))
}

fn init(args: &InitArgs, env: CliEnv, out: &mut dyn Write, err: &mut dyn Write) -> Result<i32, Failure> {
    let id = args.template.as_deref().ok_or_else(|| usage("pass --template <id>, or --resume inside a project"))?;
    // 1. The template: a safe name, a valid manifest whose id is the name.
    if !template_name_ok(id) {
        return Err(usage(format!("\"{id}\" is not a template name (a-z, 0-9 and -, 3-40 characters)")));
    }
    let root = Source::resolve(args.source.as_deref()).open().map_err(|e| runtime_chain(&e))?;
    let template_dir = root.template_dir(id).map_err(|e| usage(format!("{e:#}")))?;
    let m = read_manifest(&template_dir.join("zarpa.json"), Mode::Template)?;
    if m.template_id() != id {
        return Err(usage(format!("templates/{id}/zarpa.json declares id \"{}\"; they must match", m.template_id())));
    }
    let trusted = trusted_endpoint(args.endpoint.as_deref(), &env)?;
    let proofs = proofs(&env)?;
    let locale = env.locale;
    let token = env.token_for(&trusted.endpoint).map_err(|e| usage(format!("{e:#}")))?;
    let dest = args.dir.clone().unwrap_or_else(|| PathBuf::from(id));
    // Checked again by the copy; here so a busy folder fails before any request.
    if std::fs::read_dir(&dest).is_ok_and(|mut d| d.next().is_some()) {
        return Err(usage(format!("{} is not empty; pick another --dir", dest.display())));
    }

    // 2. Every feature the template needs, before anything is created.
    check_capabilities(&m, &trusted.endpoint, "Nothing was created.", err)?;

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
    // A new folder gets its own repository, committed as the person, with
    // secrets and zarpa's state ignored before anything is added.
    if !args.git.off {
        let ignored = crate::envfile::PROJECT_IGNORED.iter().copied().chain(["node_modules/"]).collect::<Vec<_>>();
        crate::envfile::ensure_gitignore(
            &dest,
            &ignored,
            "# Local settings, secrets and zarpa state: never commit them.",
        )
        .map_err(|e| {
            remove_copy(&dest, dest_existed);
            usage(format!("{e:#}"))
        })?;
        let outcome = args.git.init_and_commit(&dest, crate::git::FIRST_COMMIT_MESSAGE);
        if let Some(line) = crate::git::describe(&outcome) {
            writeln!(out, "{line}").map_err(runtime)?;
        }
    }

    // 4. The project, recorded at once.
    let console = ConsoleApi::new(trusted.endpoint.clone(), token);
    // A generated id is new by construction; an explicit one may name a
    // project that already existed, so only a confirmed create proves it ours.
    let generated = args.project_id.is_none();
    let project_id = args.project_id.clone().unwrap_or_else(|| project_id_for(id));
    let me = match console.me() {
        Ok(me) => me,
        Err(e) => {
            remove_copy(&dest, dest_existed);
            return Err(runtime(format!("{e}. Nothing was created.")));
        }
    };
    // A generated id is recorded as this folder's choice before the create
    // request, so a create whose answer is lost can still be resumed.
    if generated && let Err(e) = proofs.record(&project_id, &me.org_id, &trusted.endpoint, &dest) {
        remove_copy(&dest, dest_existed);
        return Err(runtime(format!("{e:#}. Nothing was created.")));
    }
    let forget = || {
        let _ = proofs.forget(&project_id, &dest);
    };
    let record = |id: &str, org: &str, pending: bool| {
        ProjectFile {
            endpoint: trusted.endpoint.base().to_string(),
            project_id: id.into(),
            org_id: org.into(),
            pending,
        }
        .write(&dest)
    };
    let info = match console.create_project(&me.org_id, &project_id, m.name.as_ref().map_or(id, |n| n.en.as_str())) {
        Ok(info) => info,
        Err(e) if definitely_not_created(&e) => {
            // Refused before anything was stored: leave no half-made folder
            // (and no record vouching for one) either.
            forget();
            remove_copy(&dest, dest_existed);
            return Err(runtime(format!("{e}. Nothing was created.")));
        }
        // Ambiguous (timeout, dropped connection, 5xx) with an id the user
        // chose: a project with that id may have existed before, so finding
        // it proves nothing. Recorded as pending; the user resumes it by name.
        Err(e) if !generated => {
            // The command names the project, so it works without the file too.
            let _ = record(&project_id, &me.org_id, true);
            let cmd = resume_command(&dest, &trusted, Some(project_id.as_str()));
            return Err(runtime(format!(
                "{e}\nProject {project_id} may have been created, and zarpa cannot tell whether this run made it \
                 (the id was given with --project-id). Check the console; if it is yours, run: {cmd}"
            )));
        }
        // Ambiguous with a generated id: the id is ours, so ask. Only "found"
        // settles it: a create still running behind a proxy can make an early
        // "not found" wrong, so absent or unknown is recorded as pending and
        // the folder is kept.
        Err(e) => match console.get_project(&project_id) {
            Ok(Some(info)) => info,
            check => {
                let recorded = record(&project_id, &me.org_id, true);
                let cmd = resume_command(&dest, &trusted, recorded.is_err().then_some(project_id.as_str()));
                let why = match check {
                    Ok(_) => "the engine does not show it yet".to_string(),
                    Err(c) => format!("checking failed: {c}"),
                };
                return Err(runtime(format!(
                    "{e}\nProject {project_id} may have been created ({why}). \
                     Check the console, or fix the cause and run: {cmd}"
                )));
            }
        },
    };
    // Recorded (again) as the engine answered: an explicit id is ours once
    // the engine confirmed creating it; for a generated one this is a no-op.
    let vouched = proofs.record(&info.id, &info.org_id, &trusted.endpoint, &dest).is_ok();
    let recorded = record(&info.id, &info.org_id, false);
    let cmd = resume_command(&dest, &trusted, (recorded.is_err() || !vouched).then_some(info.id.as_str()));
    let ctx = Ctx { m: &m, endpoint: &trusted.endpoint, console: &console, project: &info.id, dest: &dest, locale };
    let steps = match &recorded {
        Ok(()) => {
            writeln!(out, "created project {} in {}", term::line(&info.id), term::line(&dest.display().to_string()))
                .map_err(runtime)?;
            after_project(&ctx, args.no_install, out, err)
        }
        Err(e) => Err(runtime_chain(e)),
    };
    steps.map_err(|Failure(_, cause)| {
        Failure(exit::RUNTIME, format!("{cause}\nProject {} was created. Fix the cause and run: {cmd}", info.id))
    })
}

/// `zarpa init --resume`: inside a folder `init` left behind, finishes every
/// step after the project's creation. Each step is idempotent: a platform
/// that exists counts as done, the schema plan is additive, seed users reuse
/// `.zarpa/credentials.json`, the server key recorded there is kept, and
/// values the user put in `.env.local` stay.
///
/// It only acts on a project this folder's init made: the user's proof
/// outside the project (`crate::proof`), which a repo cannot plant, must
/// vouch for the project `.zarpa/project.json` names, in this folder;
/// otherwise the user names it with `--project-id`. Either way the project
/// is looked up first, and a resume never creates one. Every refusal
/// happens before any request.
fn resume(args: &InitArgs, env: CliEnv, out: &mut dyn Write, err: &mut dyn Write) -> Result<i32, Failure> {
    let dest = args.dir.clone().unwrap_or_else(|| PathBuf::from("."));
    let m = read_manifest(&dest.join("zarpa.json"), Mode::Template)?;
    if let Some(t) = args.template.as_deref().filter(|t| *t != m.template_id()) {
        return Err(usage(format!("this folder holds template {}, not {}", m.template_id(), term::line(t))));
    }
    let trusted = trusted_endpoint(args.endpoint.as_deref(), &env)?;
    let file = ProjectFile::read(&dest).map_err(|e| usage(format!("{e:#}")))?;
    if let Some(f) = &file {
        trusted.confirm_project_file(&f.endpoint).map_err(usage)?;
    }
    let proofs = proofs(&env)?;
    // Refused when planted (committed, a link, another user's): exit 2.
    Credentials::open(&dest).map_err(|e| usage(format!("{e:#}")))?;
    let not_ours = |id: &str| {
        usage(format!(
            "this folder's project ({id}) was not created by zarpa init here, so zarpa will not touch it \
             (a cloned repo can name anyone's project, yours included). --project-id {id} would apply THIS \
             folder's zarpa.json and seed to that project: pass it only if you created this folder yourself",
            id = term::line(id)
        ))
    };
    let explicit = args.project_id.is_some();
    let wanted = match (&args.project_id, &file) {
        (Some(p), Some(f)) if *p != f.project_id => {
            return Err(usage(format!(
                ".zarpa/project.json names project {}, not {}; fix the file or the flag",
                term::line(&f.project_id),
                term::line(p)
            )));
        }
        (Some(p), _) => p.clone(),
        (None, Some(f)) => {
            let ours = proofs
                .vouches(&f.project_id, &f.org_id, &trusted.endpoint, &dest)
                .map_err(|e| usage(format!("{e:#}")))?;
            if !ours {
                return Err(not_ours(&f.project_id));
            }
            f.project_id.clone()
        }
        (None, None) => {
            return Err(usage(format!(
                "{} has no .zarpa/project.json; run zarpa init --resume inside the project folder, \
                 or pass --project-id <id>",
                dest.display()
            )));
        }
    };
    let locale = env.locale;
    let token = env.token_for(&trusted.endpoint).map_err(|e| usage(format!("{e:#}")))?;
    check_capabilities(&m, &trusted.endpoint, "Nothing was changed.", err)?;
    let console = ConsoleApi::new(trusted.endpoint.clone(), token);

    let cmd = resume_command(&dest, &trusted, explicit.then_some(wanted.as_str()));
    let again =
        |cause: String| Failure(exit::RUNTIME, format!("{cause}\nProject {wanted}: fix the cause and run: {cmd}"));
    // Looked up first, never created: a project that does not exist means
    // init's create never happened, and only a new init may make one.
    let info: ProjectInfo = match console.get_project(&wanted).map_err(|e| again(e.to_string()))? {
        Some(info) => info,
        None => {
            return Err(Failure(
                exit::RUNTIME,
                format!(
                    "project {} does not exist (or this token cannot reach it): its create never finished. \
                     zarpa init --resume never creates projects; remove this folder and run zarpa init --template {} again",
                    term::line(&wanted),
                    m.template_id()
                ),
            ));
        }
    };
    if explicit {
        // The user vouched for it: later commands in this folder need no flag.
        proofs.record(&info.id, &info.org_id, &trusted.endpoint, &dest).map_err(|e| again(format!("{e:#}")))?;
        writeln!(out, "{}", super::now_using(&info.id)).map_err(runtime)?;
    }
    ProjectFile {
        endpoint: trusted.endpoint.base().to_string(),
        project_id: info.id.clone(),
        org_id: info.org_id,
        pending: false,
    }
    .write(&dest)
    .map_err(|e| again(format!("{e:#}")))?;
    writeln!(out, "resuming project {} in {}", term::line(&info.id), term::line(&dest.display().to_string()))
        .map_err(runtime)?;
    let ctx = Ctx { m: &m, endpoint: &trusted.endpoint, console: &console, project: &info.id, dest: &dest, locale };
    after_project(&ctx, args.no_install, out, err).map_err(|Failure(_, cause)| again(cause))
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

    // 5. The local dev server may call the project from the browser.
    if let crate::console::PlatformOutcome::Approval(id) =
        c.console.add_web_platform(c.project, "localhost", "localhost").map_err(runtime)?
    {
        writeln!(
            out,
            "the localhost platform waits for an owner or admin to approve it (approval {})",
            term::line(&id)
        )
        .map_err(io)?;
    }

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
    // 6b. Room rules and platforms, as `zarpa deploy --schema` applies them
    // (additive and idempotent, so a resume runs them again safely).
    super::deploy::apply_rooms_and_platforms(&api, c.console, m, c.project, out).map_err(|e| runtime_chain(&e))?;

    // 7. Demo data. Logins are on disk (.zarpa/credentials.json) before each user exists.
    let seed_set = seed::load_seed(c.dest, m, OffsetDateTime::now_utc()).map_err(|e| runtime_chain(&e))?;
    let mut creds = Credentials::open(c.dest).map_err(|e| runtime_chain(&e))?;
    let report = seed::apply_seed(&seed_set, &m.database.id, &api, &mut creds).map_err(|e| runtime_chain(&e))?;
    let already = report.docs_existed
        + report.users_known.len()
        + report.users_existed.len()
        + report.users_unconfirmed.len()
        + report.teams_existed
        + report.memberships_existed;
    if seed_set.teams.is_empty() {
        writeln!(
            out,
            "seed: {} user(s), {} document(s) created, {already} already there",
            report.users_created.len(),
            report.docs_new,
        )
    } else {
        writeln!(
            out,
            "seed: {} user(s), {} team(s), {} membership(s), {} document(s) created, {already} already there",
            report.users_created.len(),
            report.teams_new,
            report.memberships_new,
            report.docs_new,
        )
    }
    .map_err(io)?;
    for user in &report.labels_skipped {
        writeln!(
            err,
            "warning: the labels of seed user {} were not set: that user already existed and this folder \
             did not create it, so it may belong to someone else",
            term::line(user)
        )
        .map_err(io)?;
    }
    for (team, user) in &report.memberships_skipped {
        writeln!(
            err,
            "warning: seed user {} was not added to team {}: that user already existed and this folder \
             did not create it, so it may belong to someone else",
            term::line(user),
            term::line(team)
        )
        .map_err(io)?;
    }

    // 8. The app's server key (the manifest's data/teams scopes, bound to this agent token).
    // A key an earlier run already wrote to .env.local is kept, not minted
    // again: each mint counts toward the token's 20 live keys.
    // The key is recorded in .zarpa/credentials.json, bound to its project,
    // the moment it exists; only that record is trusted (never .env.local,
    // which a repo can ship), so a resume never writes another project's key.
    let existing = read_env_local(c.dest).unwrap_or_default();
    let kept_key = creds.server_key_for(c.project);
    let server_key = match (&m.server_key, kept_key) {
        (Some(_), Some(k)) => Some(k),
        (Some(k), None) => {
            let key = c
                .console
                .create_runtime_key(c.project, &format!("{}-server", m.template_id()), &k.scopes, SERVER_KEY_DAYS)
                .map_err(runtime)?;
            creds.set_server_key(c.project, &key).map_err(|e| runtime_chain(&e))?;
            Some(key)
        }
        (None, _) => None,
    };

    // 8b. The app's publishable key (engine gap 8, task C5).
    let client_key = publishable_key(c, err)?;

    // 9. .env.local (0600, git-ignored).
    let vars = env_entries(c, server_key.as_ref(), client_key.as_deref(), &report, &existing, err).map_err(io)?;
    if let Some(bad) = vars.iter().find(|v| crate::envfile::public_secret(&v.name, &v.value)) {
        return Err(runtime(format!(
            "{} holds a secret key (zk_…) or agent token (zat_…), and public variables (NEXT_PUBLIC_, VITE_, PUBLIC_, \
             EXPO_PUBLIC_) ship to every browser. Move it to a server-only variable in .env.local, then run zarpa init --resume",
            term::line(&bad.name)
        )));
    }
    write_env_local(c.dest, &vars).map_err(|e| runtime_chain(&e))?;
    writeln!(out, "wrote .env.local (keys and the demo login stay there; never commit it)").map_err(io)?;
    if server_key.is_some() {
        writeln!(out, "{SERVER_KEY_NOTE}").map_err(io)?;
    }
    // 9b. The template wants the key required: only now that the app has it.
    if m.client_key.as_ref().is_some_and(|k| k.required) {
        if client_key.is_some() {
            c.console.require_client_key(c.project, true).map_err(runtime)?;
            writeln!(out, "requireClientKey on: requests without NEXT_PUBLIC_ZARPA_CLIENT_KEY are refused")
                .map_err(io)?;
        } else {
            writeln!(
                err,
                "warning: this template asks for a required publishable key, but the engine has none; \
                 the project accepts requests without one"
            )
            .map_err(io)?;
        }
    }

    // 10. Dependencies.
    if !no_install {
        npm_install(c.dest, err).map_err(io)?;
    }

    // 11. Doctor (engine findings and the local key scan).
    let doctor_report = doctor::collect(c.console, c.project, c.dest)?;
    let blocking = doctor::render(&doctor_report, c.locale, out).map_err(io)?;

    // 12. Next steps.
    let dir = term::shell_quote(&c.dest.display().to_string());
    writeln!(out, "\nnext: cd {dir} && npm run dev").map_err(io)?;
    if blocking > 0 {
        writeln!(err, "zarpa init: fix the doctor findings above, then run: cd {dir} && zarpa doctor").map_err(io)?;
        return Ok(exit::RUNTIME);
    }
    Ok(exit::OK)
}

/// The app's publishable key: the live one an earlier run of this init
/// made (same name), else a new one. `None`, with a warning, on an engine
/// without publishable keys (before gap 8): the app then works as before.
fn publishable_key(c: &Ctx<'_>, err: &mut dyn Write) -> Result<Option<String>, Failure> {
    let name = format!("{}-web", c.m.template_id());
    let Some(keys) = c.console.client_keys(c.project).map_err(runtime)? else {
        writeln!(
            err,
            "warning: this engine has no publishable keys (zpk_) yet, so NEXT_PUBLIC_ZARPA_CLIENT_KEY is not written; \
             after the engine is updated, run zarpa init --resume to add it"
        )
        .map_err(runtime)?;
        return Ok(None);
    };
    if let Some(k) = keys.iter().find(|k| k.name == name && k.enabled && !k.replaced) {
        return Ok(Some(k.key.clone()));
    }
    Ok(Some(c.console.create_client_key(c.project, &name).map_err(runtime)?.key))
}

/// The `.env.local` lines, in the documented order.
fn env_entries(
    c: &Ctx<'_>,
    server_key: Option<&Secret>,
    client_key: Option<&str>,
    report: &SeedReport,
    existing: &[(String, String)],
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
    // Public by design: a publishable key only identifies the app.
    if let Some(k) = client_key {
        vars.push(plain("NEXT_PUBLIC_ZARPA_CLIENT_KEY", k.to_string()));
    }
    if let Some(k) = server_key {
        vars.push(secret(SERVER_KEY_ENV, k.expose().to_string()));
    }
    // The server key's old name: replaced when init writes the key (its
    // value is never trusted, a repo can ship it), else kept with a hint.
    let legacy = existing.iter().any(|(k, v)| k == LEGACY_SERVER_KEY_ENV && !v.is_empty());
    if legacy && server_key.is_some() {
        writeln!(
            err,
            "note: {LEGACY_SERVER_KEY_ENV} in .env.local is the server key's old name; it is now {SERVER_KEY_ENV}"
        )?;
    } else if legacy && !existing.iter().any(|(k, _)| k == SERVER_KEY_ENV) {
        writeln!(
            err,
            "note: {LEGACY_SERVER_KEY_ENV} in .env.local is deprecated; rename it to {SERVER_KEY_ENV} (the SDK still reads the old name)"
        )?;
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
    // A value the user already set (an earlier run, then their edit) wins over the default.
    for e in &m.env {
        let value = existing
            .iter()
            .find(|(k, v)| *k == e.name && !v.is_empty())
            .map(|(_, v)| v.clone())
            .or_else(|| e.default.clone())
            .unwrap_or_default();
        vars.push(EnvEntry { name: e.name.clone(), value, secret: e.secret });
    }
    // Lines the user added stay, after zarpa's own.
    for (k, v) in existing {
        if legacy && server_key.is_some() && k == LEGACY_SERVER_KEY_ENV {
            continue;
        }
        if !vars.iter().any(|x| &x.name == k) {
            vars.push(EnvEntry { name: k.clone(), value: v.clone(), secret: false });
        }
    }
    Ok(vars)
}

/// A child process without any `ZARPA_*` variable: `npm
/// install` runs every dependency's lifecycle scripts, and none of them may
/// read the agent token.
pub fn child_command(program: &str) -> std::process::Command {
    let mut cmd = std::process::Command::new(program);
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("ZARPA_") {
            cmd.env_remove(&k);
        }
    }
    cmd
}

/// `npm install` in the project; a missing or failing npm is a warning.
fn npm_install(dir: &Path, err: &mut dyn Write) -> std::io::Result<()> {
    match child_command("npm").arg("install").current_dir(dir).status() {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => writeln!(err, "warning: npm install failed ({s}); run it yourself in the project folder"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            writeln!(err, "warning: npm was not found; install Node.js, then run npm install in the project folder")
        }
        Err(e) => writeln!(err, "warning: could not run npm install ({e}); run it yourself"),
    }
}
