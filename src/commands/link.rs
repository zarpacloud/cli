//! `zarpa link [--dir] [--project <id> | --new <name>] [--root <path>]
//! [--yes] [--dry-run] [--json] [--allow-dirty]`: makes any app folder a
//! Zarpa project folder.
//!
//! 1. Detects the app (`crate::detect`) and plans its config fixes
//!    (`crate::fixes`): shown as a diff, applied only with consent (`y`)
//!    or `--yes`; `--dry-run --json` returns the plan and writes nothing.
//! 2. Needs a login: without one it starts a browser login for this folder
//!    (`intent: link`, asking for the named or new project only).
//! 3. Picks the project (`--project`, `--new`, the token's only project, or
//!    a choice), writes `zarpa.json` (schema version 2, merged into an
//!    existing file: only a missing `site` or `variables` is added),
//!    `.zarpa/project.json`, the user's proof and `.gitignore` lines.
//! 4. Adds `localhost` as a web platform and the manifest's `platforms`
//!    (an agent's custom domain waits for a person's approval).
//! 5. Creates a git repository with a first commit as the person when the
//!    folder has none (never another author, never an attribution line).
//!
//! A `.zarpa/project.json` the user's proof does not vouch for (a cloned
//! repo can plant one) or that names another engine is refused, as in
//! every other command.
use super::login::{self, LoginArgs};
use super::{CliEnv, Failure, now_using, proofs, runtime, trusted_endpoint, usage};
use crate::auth::device::{Intent, Request};
use crate::auth::store;
use crate::console::{ConsoleApi, PlatformOutcome};
use crate::detect::{self, DetectOpts, Detection, SitePlan};
use crate::envfile::{self, ProjectFile};
use crate::exit;
use crate::fixes::{self, AllowDirty, Patch};
use crate::fixhint::{self, Fix};
use crate::git::{self, Git, GitOutcome};
use crate::manifest::{self, Mode, Variable};
use crate::term;
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

/// The `$schema` a new `zarpa.json` points editors at.
pub const SCHEMA_URL: &str = "https://github.com/zarpacloud/cli/raw/main/schema/zarpa.schema.json";
/// The site id `link` writes.
pub const SITE_ID: &str = "web";

/// Parsed `zarpa link` flags.
#[derive(Debug, Clone, Default)]
pub struct LinkArgs {
    pub dir: PathBuf,
    pub project: Option<String>,
    pub new: Option<String>,
    pub root: Option<PathBuf>,
    pub yes: bool,
    pub dry_run: bool,
    pub json: bool,
    pub allow_dirty: bool,
    pub endpoint: Option<String>,
    /// stdin is a terminal: ask before applying fixes and to pick a project.
    pub interactive: bool,
    /// How a needed login runs (store, browser, poll sleep).
    pub login: LoginArgs,
    pub git: Git,
}

type Fail = (Failure, Option<Fix>);

fn plain(f: Failure) -> Fail {
    (f, None)
}

/// A failure with the catalog fix `id`, its summary naming this case.
fn with_fix(code: i32, msg: impl Into<String>, id: &'static str, summary: &str, cmd: &str) -> Fail {
    (Failure(code, msg.into()), Some(Fix::with(id, summary, Some(cmd.into()))))
}

pub fn run(args: &LinkArgs, env: CliEnv, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    match link(args, &env, out, err) {
        Ok(code) => code,
        Err((Failure(code, message), fix)) => {
            if args.json {
                let kind = fix.as_ref().map_or("link_failed", |f| f.id);
                let _ = writeln!(out, "{}", fixhint::error_json(kind, &message, fix.as_ref()));
            } else {
                let _ = writeln!(err, "zarpa link: {}", term::text(&message));
                if let Some(f) = fix {
                    let _ = writeln!(err, "{}", f.human());
                }
            }
            code
        }
    }
}

/// The folder's name as a site name (1-128 characters).
fn folder_name(dir: &Path) -> String {
    let raw = std::fs::canonicalize(dir)
        .ok()
        .and_then(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_string))
        .unwrap_or_else(|| "app".into());
    let clean: String = raw.chars().filter(|c| !c.is_control()).take(64).collect();
    if clean.trim().is_empty() { "app".into() } else { clean }
}

/// A project id from a name: lowercase letters, digits and `-`, plus six
/// random characters.
fn project_id_from(name: &str) -> String {
    use rand::Rng;
    let mut base: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    base.truncate(28);
    let base = base.trim_end_matches('-');
    let base = if base.is_empty() || !base.starts_with(|c: char| c.is_ascii_alphanumeric()) { "app" } else { base };
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::rng();
    let tail: String = (0..6).map(|_| char::from(CHARS[rng.random_range(0..CHARS.len())])).collect();
    format!("{base}-{tail}")
}

/// The detected variables as manifest variables (public prefixes are not
/// secret; everything else is, the default).
fn variables_of(d: &Detection) -> Vec<Variable> {
    d.variables
        .iter()
        .map(|v| Variable {
            name: v.name.clone(),
            secret: (!v.secret).then_some(false),
            required: None,
            description: None,
            default: None,
            generate: None,
            from: None,
            same_as: None,
        })
        .collect()
}

/// `"key": <value>` with the value's lines indented under `indent`.
fn prop_text(key: &str, value: &Value, indent: &str) -> String {
    let pretty = serde_json::to_string_pretty(value).unwrap_or_default();
    let body = pretty.lines().enumerate().map(|(i, l)| if i == 0 { l.to_string() } else { format!("{indent}{l}") });
    format!("\"{key}\": {}", body.collect::<Vec<_>>().join("\n"))
}

/// What `link` writes into `zarpa.json`.
#[derive(Debug, Clone)]
pub struct ManifestWrite {
    /// The new text (`None`: unchanged).
    pub text: Option<String>,
    /// Detected variables left out (their names break the contract, such as
    /// `ZARPA_` names or secrets under a public prefix).
    pub skipped_variables: Vec<String>,
    /// What changed, for the summary.
    pub what: &'static str,
}

/// The `zarpa.json` for `plan`: a new version 2 file, or the existing one
/// with only a missing `site` (or its missing `variables`) added as text
/// (its formatting and key order stay). The result must validate.
pub fn manifest_write(
    existing: Option<&str>,
    plan: &SitePlan,
    vars: &[Variable],
    name: &str,
) -> Result<ManifestWrite, String> {
    let mut vars: Vec<Variable> = vars.to_vec();
    let mut skipped = Vec::new();
    loop {
        let attempt = manifest_attempt(existing, plan, &vars, name)?;
        let Some(text) = &attempt.0 else {
            return Ok(ManifestWrite { text: None, skipped_variables: skipped, what: attempt.1 });
        };
        let raw: Value = serde_json::from_str(text).map_err(|e| format!("zarpa.json would not be JSON: {e}"))?;
        match manifest::validate(&raw, Mode::Project) {
            Ok(_) => return Ok(ManifestWrite { text: attempt.0, skipped_variables: skipped, what: attempt.1 }),
            Err(issues) => {
                // A detected variable the contract refuses is left out; any
                // other issue is the file's own and is reported.
                let bad: Vec<usize> = issues
                    .iter()
                    .filter_map(|i| i.path.strip_prefix("/site/variables/"))
                    .filter_map(|r| r.split('/').next()?.parse().ok())
                    .collect();
                if bad.is_empty() || vars.is_empty() {
                    let lines: Vec<String> = issues.iter().map(|i| term::line(&i.to_string())).collect();
                    return Err(format!("zarpa.json would be invalid:\n{}", lines.join("\n")));
                }
                let mut keep = Vec::new();
                for (i, v) in vars.into_iter().enumerate() {
                    if bad.contains(&i) { skipped.push(v.name) } else { keep.push(v) }
                }
                vars = keep;
            }
        }
    }
}

fn manifest_attempt(
    existing: Option<&str>,
    plan: &SitePlan,
    vars: &[Variable],
    name: &str,
) -> Result<(Option<String>, &'static str), String> {
    let mut site = serde_json::to_value(plan.to_site(SITE_ID, name)).map_err(|e| e.to_string())?;
    if !vars.is_empty() {
        site["variables"] = serde_json::to_value(vars).map_err(|e| e.to_string())?;
    }
    let Some(text) = existing else {
        let v = json!({"$schema": SCHEMA_URL, "schemaVersion": 2, "site": site});
        return Ok((Some(serde_json::to_string_pretty(&v).unwrap_or_default() + "\n"), "written"));
    };
    let raw: Value = serde_json::from_str(text).map_err(|e| format!("zarpa.json is not valid JSON: {e}"))?;
    let version = raw.get("schemaVersion").and_then(Value::as_u64).unwrap_or(0);
    match raw.get("site") {
        Some(s) if s.get("variables").is_some() || vars.is_empty() => Ok((None, "kept")),
        Some(_) if version < 2 => Ok((None, "kept")),
        Some(_) => {
            let re = regex::Regex::new(r#""site"\s*:\s*\{"#).map_err(|e| e.to_string())?;
            let m = re.find(text).ok_or("cannot find the site in zarpa.json")?;
            let brace = m.end() - 1;
            let indent = fixes::indent_after(text, brace);
            let prop = prop_text("variables", &serde_json::to_value(vars).unwrap_or_default(), &indent);
            Ok((Some(fixes::insert_first_prop(text, brace, &prop)), "variables added"))
        }
        None if version < 2 => Err(
            "zarpa.json uses schemaVersion 1 (the template format) and has no site: set \"schemaVersion\": 2 or add the site by hand"
                .into(),
        ),
        None => {
            let brace = text.find('{').ok_or("zarpa.json is not an object")?;
            let indent = fixes::indent_after(text, brace);
            Ok((Some(fixes::insert_first_prop(text, brace, &prop_text("site", &site, &indent))), "site added"))
        }
    }
}

/// Asks a yes/no question on stderr, reading the answer from stdin.
fn confirm(question: &str, err: &mut dyn Write) -> bool {
    let _ = write!(err, "{question} [y/N] ");
    let _ = err.flush();
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).is_ok() && matches!(line.trim(), "y" | "Y" | "yes")
}

fn link(args: &LinkArgs, env: &CliEnv, out: &mut dyn Write, err: &mut dyn Write) -> Result<i32, Fail> {
    let dir = &args.dir;
    if !dir.is_dir() {
        return Err(plain(usage(format!("{} is not a folder", term::line(&dir.display().to_string())))));
    }
    let trusted = trusted_endpoint(args.endpoint.as_deref(), env).map_err(plain)?;
    let endpoint = trusted.endpoint.clone();

    // A project file the user did not vouch for is never trusted.
    let existing_file = ProjectFile::read(dir).map_err(|e| plain(usage(format!("{e:#}"))))?;
    let mut linked: Option<String> = None;
    if let Some(f) = &existing_file {
        trusted.confirm_project_file(&f.endpoint).map_err(|m| plain(usage(m)))?;
        let vouched = env
            .config_dir
            .as_deref()
            .map(crate::proof::Proofs::new)
            .is_some_and(|p| p.vouches(&f.project_id, &f.org_id, &endpoint, dir).unwrap_or(false));
        if vouched && !f.pending {
            linked = Some(f.project_id.clone());
        } else if args.project.as_deref() != Some(f.project_id.as_str()) && args.new.is_none() {
            return Err(plain(usage(format!(
                "{} names project {}, which you have not chosen for this folder (a cloned repo can name anyone's \
                 project). Pass --project {} only if you created this folder yourself, or --new <name>",
                ProjectFile::path(Path::new(".")).display(),
                term::line(&f.project_id),
                term::line(&f.project_id)
            ))));
        }
    }

    // 1. What the folder is.
    let d = detect::detect(dir, DetectOpts { root: args.root.clone() }).map_err(|e| plain(usage(format!("{e:#}"))))?;
    if let Some(r) = &d.refusal {
        // The refusal's own id (runtime_unsupported, start_command_missing, nothing_to_deploy).
        let id = fixhint::entry(&r.id).map_or("runtime_unsupported", |e| e.id);
        let fix = Fix::with(id, r.message.clone(), None);
        return Err((Failure(exit::USAGE, r.message.clone()), Some(fix)));
    }
    let Some(plan) = d.plan.clone() else {
        let first = d.candidates.first().cloned().unwrap_or_else(|| "apps/web".into());
        return Err(with_fix(
            exit::USAGE,
            d.reason.clone(),
            "choose_root",
            "name the app folder of this monorepo",
            &format!("zarpa link --root {first}"),
        ));
    };
    let patches = fixes::plan(&d, dir);
    let recommended: Vec<Patch> = patches.iter().filter(|p| !p.alternative && p.after.is_some()).cloned().collect();
    let name = folder_name(dir);
    let manifest_path = dir.join("zarpa.json");
    let existing = fixes::read_inside(dir, "zarpa.json").map_err(|e| plain(usage(format!("{e:#}"))))?;
    let mw = manifest_write(existing.as_deref(), &plan, &variables_of(&d), &name).map_err(|m| plain(usage(m)))?;

    if args.dry_run {
        let writes: Vec<String> = [
            mw.text.as_ref().map(|_| "zarpa.json".to_string()),
            Some(".zarpa/project.json".into()),
            Some(".gitignore".into()),
        ]
        .into_iter()
        .flatten()
        .chain(recommended.iter().map(|p| p.file.clone()))
        .collect();
        // How it should run (design 2026-12-11): a proposal with its reason, never applied.
        let (mode, why) = crate::mode::suggest(&dir.join(&plan.root), plan.adapter == manifest::SiteAdapter::Ssr);
        let v = json!({
            "dryRun": true,
            "mode": mode,
            "why": why,
            "detection": d,
            "patches": patches,
            "zarpaJson": mw.what,
            "skippedVariables": mw.skipped_variables,
            "project": args.project.clone().or(linked.clone()),
            "newProject": args.new,
            "writes": writes,
            "next": "zarpa link --yes",
        });
        if args.json {
            writeln!(out, "{v}").map_err(|e| plain(runtime(e)))?;
        } else {
            print_plan(&d, &plan, &patches, out).map_err(|e| plain(runtime(e)))?;
            writeln!(out, "Dry run: nothing was written.").map_err(|e| plain(runtime(e)))?;
        }
        return Ok(exit::OK);
    }
    if !args.json {
        print_plan(&d, &plan, &patches, out).map_err(|e| plain(runtime(e)))?;
    }

    // 2. The config fixes, with consent.
    let consent = !recommended.is_empty() && (args.yes || (args.interactive && confirm("Apply these changes?", err)));
    let mut applied = Vec::new();
    if consent {
        let dirty = if args.allow_dirty { AllowDirty::Yes } else { AllowDirty::No };
        fixes::apply(dir, &recommended, dirty).map_err(|e| plain(usage(format!("{e:#}"))))?;
        applied = recommended.iter().map(|p| p.file.clone()).collect();
    } else if !recommended.is_empty() && !args.json {
        writeln!(out, "Config fixes not applied: run zarpa link --yes to apply them, or edit the files yourself.")
            .map_err(|e| plain(runtime(e)))?;
    }

    // 3. A login, then the project.
    let config_dir = env.config_dir.clone().ok_or_else(|| plain(usage("cannot find your user config folder")))?;
    let (token, scoped, granted_project) = match env.token_for(&endpoint) {
        Ok(t) => {
            let meta = store::get(&config_dir, &endpoint).ok().flatten().filter(|(s, _)| *s == t).map(|(_, m)| m);
            (t, meta.is_some_and(|m| !m.project_ids.is_empty()), None)
        }
        Err(_) => {
            let req = Request {
                intent: Intent::Link,
                folder: Some(name.clone()),
                project_ids: args.project.clone().or(linked.clone()).into_iter().collect(),
                new_project: args.new.clone(),
                ..Request::default()
            };
            let la = LoginArgs { json: args.json, ..args.login.clone() };
            let saved = login::device_login(&endpoint, &config_dir, &req, &la, out, err)?;
            let scoped = !saved.granted.meta.project_ids.is_empty();
            (saved.granted.token, scoped, saved.granted.project)
        }
    };
    let console = ConsoleApi::new(endpoint.clone(), token);
    let info = choose_project(args, &console, linked.as_deref(), scoped, granted_project, err)?;

    // 4. The files.
    if let Some(text) = &mw.text {
        // Never through a link (replace_file checks the entry too).
        fixes::checked_path(dir, "zarpa.json").map_err(|e| plain(usage(format!("{e:#}"))))?;
        envfile::replace_file(dir, "zarpa.json", text.as_bytes(), 0o644)
            .map_err(|e| plain(runtime(format!("{e:#}"))))?;
    }
    let pf = ProjectFile {
        endpoint: endpoint.base().into(),
        project_id: info.id.clone(),
        org_id: info.org_id.clone(),
        pending: false,
    };
    pf.write(dir).map_err(|e| plain(runtime(format!("{e:#}"))))?;
    proofs(env)
        .map_err(plain)?
        .record(&info.id, &info.org_id, &endpoint, dir)
        .map_err(|e| plain(runtime(format!("{e:#}"))))?;
    envfile::ensure_gitignore(
        dir,
        &envfile::PROJECT_IGNORED,
        "# Local settings, secrets and zarpa state: never commit them.",
    )
    .map_err(|e| plain(runtime(format!("{e:#}"))))?;

    // 5. Platforms: localhost for the dev server, then the manifest's own.
    let mut platforms = Vec::new();
    let mut add = |kind: &str, label: &str, host: Option<&str>, key: Option<&str>| {
        let r = console.add_platform(&info.id, kind, label, host, key);
        let ident = host.or(key).unwrap_or(label).to_string();
        platforms.push(match r {
            Ok(PlatformOutcome::Added) => json!({"platform": ident, "status": "added"}),
            Ok(PlatformOutcome::Exists) => json!({"platform": ident, "status": "exists"}),
            Ok(PlatformOutcome::Approval(id)) => json!({"platform": ident, "status": "approval", "approvalId": id}),
            Err(e) => json!({"platform": ident, "status": "error", "message": e.to_string()}),
        });
    };
    add("web", "localhost", Some("localhost"), None);
    let written = std::fs::read_to_string(&manifest_path).ok();
    let declared = written
        .as_deref()
        .and_then(|t| serde_json::from_str::<Value>(t).ok())
        .and_then(|raw| manifest::validate(&raw, Mode::Project).ok())
        .map(|m| m.platforms)
        .unwrap_or_default();
    for p in &declared {
        let label = p.name.clone().unwrap_or_else(|| p.hostname.clone().or(p.key.clone()).unwrap_or_default());
        add(p.kind.as_str(), &label, p.hostname.as_deref(), p.key.as_deref());
    }

    // 6. Git: a first repository and commit as the person.
    let git_outcome = args.git.init_and_commit(dir, git::FIRST_COMMIT_MESSAGE);

    if args.json {
        let git_json = match &git_outcome {
            GitOutcome::Committed(h) => json!({"status": "committed", "commit": h}),
            GitOutcome::NoIdentity => json!({"status": "no_identity"}),
            GitOutcome::GitMissing => json!({"status": "git_missing"}),
            GitOutcome::AlreadyRepo => json!({"status": "existing_repository"}),
            GitOutcome::Skipped => json!({"status": "skipped"}),
            GitOutcome::CommitFailed(e) => json!({"status": "commit_failed", "message": e}),
        };
        let pending: Vec<&str> = recommended.iter().filter(|_| !consent).map(|p| p.file.as_str()).collect();
        let manual: Vec<&Patch> = patches.iter().filter(|p| p.manual.is_some()).collect();
        let v = json!({
            "ok": true,
            "project": {"id": info.id, "orgId": info.org_id},
            "endpoint": endpoint.base(),
            "site": plan,
            "zarpaJson": mw.what,
            "variables": d.variables.iter().map(|v| json!({"name": v.name, "secret": v.secret})).collect::<Vec<_>>(),
            "skippedVariables": mw.skipped_variables,
            "fixesApplied": applied,
            "fixesPending": pending,
            "manualFixes": manual,
            "platforms": platforms,
            "git": git_json,
            "next": "zarpa deploy",
        });
        writeln!(out, "{v}").map_err(|e| plain(runtime(e)))?;
        return Ok(exit::OK);
    }
    let w = |out: &mut dyn Write, l: String| writeln!(out, "{l}").map_err(|e| plain(runtime(e)));
    w(out, now_using(&info.id))?;
    w(out, format!("zarpa.json: {}", mw.what))?;
    if !mw.skipped_variables.is_empty() {
        w(out, format!("variables left out of zarpa.json (rename them): {}", mw.skipped_variables.join(", ")))?;
    }
    for p in &platforms {
        let host = p["platform"].as_str().unwrap_or("");
        let line = match p["status"].as_str() {
            Some("approval") => format!(
                "platform {}: waits for an owner or admin to approve it (approval {})",
                term::line(host),
                term::line(p["approvalId"].as_str().unwrap_or(""))
            ),
            Some("error") => {
                format!("platform {}: {}", term::line(host), term::line(p["message"].as_str().unwrap_or("")))
            }
            Some(s) => format!("platform {}: {s}", term::line(host)),
            None => continue,
        };
        w(out, line)?;
    }
    if let Some(l) = git::describe(&git_outcome) {
        w(out, l)?;
    }
    w(out, "Next: zarpa deploy".into())?;
    Ok(exit::OK)
}

/// Prints the detected plan and every fix (diffs and manual edits).
fn print_plan(d: &Detection, plan: &SitePlan, patches: &[Patch], out: &mut dyn Write) -> std::io::Result<()> {
    let kind = if plan.adapter == manifest::SiteAdapter::Ssr { "a server app" } else { "a static site" };
    writeln!(out, "Detected {} ({kind}): {}", plan.framework, term::line(&d.reason))?;
    writeln!(out, "  install: {}", if plan.install.is_empty() { "-" } else { &plan.install })?;
    writeln!(out, "  build:   {}", if plan.build.is_empty() { "-" } else { &plan.build })?;
    writeln!(out, "  output:  {}", plan.output)?;
    writeln!(out, "  runtime: {}", plan.build_runtime)?;
    if let Some(s) = &plan.start {
        writeln!(out, "  start:   {s}")?;
    }
    if !d.variables.is_empty() {
        let names: Vec<String> =
            d.variables.iter().map(|v| format!("{}{}", v.name, if v.secret { "" } else { " (public)" })).collect();
        writeln!(out, "  variables: {}", names.join(", "))?;
    }
    for w in &d.warnings {
        writeln!(out, "  warning: {}", term::line(&w.message))?;
    }
    for p in patches {
        let tag = if p.alternative { " (alternative, not applied by --yes)" } else { "" };
        match &p.manual {
            Some(m) => writeln!(out, "Fix {}{tag}, by hand: {}", p.fix, term::line(m))?,
            None => {
                writeln!(out, "Fix {}{tag}:", p.fix)?;
                for l in p.unified_diff.lines() {
                    writeln!(out, "  {}", term::line(l))?;
                }
            }
        }
    }
    Ok(())
}

/// The project to link: the folder's own, `--project`, `--new`, the
/// token's only project, or the person's choice.
fn choose_project(
    args: &LinkArgs,
    console: &ConsoleApi,
    linked: Option<&str>,
    scoped: bool,
    granted: Option<String>,
    err: &mut dyn Write,
) -> Result<crate::console::ProjectInfo, Fail> {
    let out_of_reach = |id: &str| {
        with_fix(
            exit::USAGE,
            format!(
                "this login cannot reach project {} (it does not exist, or the token is limited to other projects)",
                term::line(id)
            ),
            "project_out_of_reach",
            "log in again for this project",
            &format!("zarpa login --project {id}"),
        )
    };
    if let Some(name) = &args.new {
        if let Some(id) = granted {
            // Created by the approval itself.
            return console.get_project(&id).map_err(|e| plain(runtime(e)))?.ok_or_else(|| out_of_reach(&id));
        }
        if scoped {
            return Err(with_fix(
                exit::USAGE,
                "this login is limited to other projects, so it could not reach a new one",
                "project_out_of_reach",
                "log out and link again: the approval page then creates the project",
                &format!("zarpa logout && zarpa link --new {name}"),
            ));
        }
        let me = console.me().map_err(|e| plain(runtime(e)))?;
        return console.create_project(&me.org_id, &project_id_from(name), name).map_err(|e| {
            if e.status == 403 || e.status == 401 {
                with_fix(
                    exit::RUNTIME,
                    format!("creating a project needs the admin or owner role in the organization and a token with write ({e})"),
                    "project_create_forbidden",
                    "ask an owner or admin to create the project, then link it",
                    "zarpa link --project <id>",
                )
            } else {
                plain(runtime(e))
            }
        });
    }
    if let Some(id) = args.project.as_deref().or(linked).or(granted.as_deref()) {
        return console.get_project(id).map_err(|e| plain(runtime(e)))?.ok_or_else(|| out_of_reach(id));
    }
    let me = console.me().map_err(|e| plain(runtime(e)))?;
    let all = console.list_projects(&me.org_id).map_err(|e| plain(runtime(e)))?;
    match all.as_slice() {
        [] => Err(with_fix(
            exit::USAGE,
            "this login reaches no project",
            "choose_project",
            "create one for this folder",
            "zarpa link --new <name>",
        )),
        [only] => Ok(crate::console::ProjectInfo { id: only.id.clone(), org_id: only.org_id.clone() }),
        many if args.interactive => {
            for (i, p) in many.iter().enumerate() {
                let _ = writeln!(err, "  {}. {} ({})", i + 1, term::line(&p.name), term::line(&p.id));
            }
            let _ = write!(err, "Project number: ");
            let _ = err.flush();
            let mut line = String::new();
            let _ = std::io::stdin().lock().read_line(&mut line);
            let pick = line.trim().parse::<usize>().ok().and_then(|n| many.get(n.wrapping_sub(1)));
            pick.map(|p| crate::console::ProjectInfo { id: p.id.clone(), org_id: p.org_id.clone() })
                .ok_or_else(|| plain(usage("no project chosen")))
        }
        many => {
            let ids: Vec<String> = many.iter().map(|p| term::line(&p.id)).collect();
            Err(with_fix(
                exit::USAGE,
                format!("this login reaches several projects ({}); choose one", ids.join(", ")),
                "choose_project",
                "name the project (or create one with --new <name>)",
                &format!("zarpa link --project {}", ids[0]),
            ))
        }
    }
}
