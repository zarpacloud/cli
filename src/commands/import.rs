//! `zarpa import appwrite --endpoint <url> --project <id> [--only
//! schema,users,teams,data,files,code] [--resume] [--dry-run] [--yes]`,
//! and `zarpa import supabase|firebase|pocketbase`.
//!
//! The source key comes from `APPWRITE_API_KEY`, a prompt with the typing
//! hidden, or stdin when it is piped; never from an argument. The key and
//! the users' password hashes stay in memory: the state file
//! (`.zarpa/import.json`) holds ids, cursors and counts only. The target is
//! this folder's linked Zarpa project (or `--target-project`). A dry-run
//! report comes first; the import runs after `--yes` or a `y`.
use super::{CliEnv, Failure, finish, project_target, runtime, usage, vouch_explicit};
use crate::console::ConsoleApi;
use crate::endpoint::Endpoint;
use crate::exit;
use crate::http::Secret;
use crate::import::{appwrite, data::Chosen, report, state::State};
use crate::project::{KeySource, ProjectApi};
use crate::term;
use std::io::{BufRead, Write};
use std::path::PathBuf;

/// Where the source key may come from.
pub const KEY_ENV: &str = "APPWRITE_API_KEY";

/// Which backend.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Appwrite,
    Supabase,
    Firebase,
    Pocketbase,
}

/// Parsed flags of `zarpa import appwrite|supabase|firebase`.
#[derive(Debug, Clone, Default)]
pub struct ImportArgs {
    pub kind: Kind,
    /// Supabase: an extra CA (PEM) for the database's TLS certificate.
    pub ca: Option<PathBuf>,
    /// Firebase: the Auth export (`firebase auth:export users.json --format=json`).
    pub users_file: Option<PathBuf>,
    /// Firebase: `firestore.rules`, listed as a checklist.
    pub rules: Option<PathBuf>,
    /// Firebase: the hash parameters' salt separator (base64).
    pub salt_separator: Option<String>,
    pub rounds: Option<u32>,
    pub mem_cost: Option<u32>,
    /// PocketBase: the server (`--url` or `POCKETBASE_URL`).
    pub pb_url: Option<String>,
    /// PocketBase: its `data.db`, read-only, for the password hashes.
    pub sqlite: Option<PathBuf>,
    /// PocketBase: `POCKETBASE_TOKEN` (a superuser token).
    pub pb_token_env: Option<String>,
    /// PocketBase: `POCKETBASE_ADMIN_EMAIL` (the password is `key_env`).
    pub pb_email_env: Option<String>,
    /// The Appwrite endpoint (`https://cloud.appwrite.io/v1`).
    pub endpoint: String,
    /// The Appwrite project id.
    pub project: String,
    pub only: Option<String>,
    /// Appwrite: only the documents of these collections, ahead of the rest.
    pub collections: Option<String>,
    pub resume: bool,
    pub dry_run: bool,
    pub yes: bool,
    pub dir: PathBuf,
    /// The Zarpa project (default: this folder's).
    pub target_project: Option<String>,
    /// The Zarpa engine (default: the trusted one).
    pub zarpa_endpoint: Option<String>,
    /// The source secret (Appwrite key, Supabase database URL, Firebase
    /// signer key) was given as an argument (refused).
    pub key_on_argv: bool,
    /// The secret from its environment variable (`APPWRITE_API_KEY`,
    /// `SUPABASE_DB_URL`, `FIREBASE_HASH_KEY`).
    pub key_env: Option<String>,
    /// stdin is a terminal.
    pub tty: bool,
}

pub fn run(args: &ImportArgs, env: CliEnv, input: &mut dyn BufRead, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let result = import(args, env, input, out, err);
    finish("import", result, err)
}

/// The secret of `kind`: its variable name and prompt.
fn secret_of(kind: Kind) -> (&'static str, &'static str) {
    match kind {
        Kind::Appwrite => (KEY_ENV, "Appwrite API key of the source project"),
        Kind::Supabase => (crate::import::supabase::URL_ENV, "Supabase database URL (read-only use)"),
        Kind::Firebase => (crate::import::firebase::KEY_ENV, "Firebase password hash signer key (base64)"),
        Kind::Pocketbase => ("POCKETBASE_TOKEN or POCKETBASE_ADMIN_PASSWORD", "PocketBase superuser password"),
    }
}

fn read_key(args: &ImportArgs, input: &mut dyn BufRead) -> Result<Secret, Failure> {
    let (var, prompt) = secret_of(args.kind);
    if let Some(k) = args.key_env.as_deref().filter(|k| !k.trim().is_empty()) {
        return Ok(Secret::new(k.trim()));
    }
    let raw = if args.tty {
        rpassword::prompt_password(format!("{prompt} (typing is hidden): "))
            .map_err(|e| usage(format!("cannot read it ({e}); set {var} or pipe it on stdin")))?
    } else {
        let mut line = String::new();
        input.read_line(&mut line).map_err(|e| usage(format!("cannot read the key from stdin: {e}")))?;
        line
    };
    let key = raw.trim();
    if key.is_empty() {
        return Err(usage(format!("nothing given: set {var}, type it at the prompt or pipe it on stdin")));
    }
    Ok(Secret::new(key))
}

fn import(
    args: &ImportArgs,
    env: CliEnv,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<i32, Failure> {
    if args.key_on_argv {
        let (var, _) = secret_of(args.kind);
        return Err(usage(format!(
            "zarpa import never takes the source key, database URL or signer key as an argument (shell history and \
             process lists keep it): set {var}, or run it and type it, or pipe it on stdin. Rotate it if it was real"
        )));
    }
    if args.kind != Kind::Appwrite {
        return other(args, env, input, out, err);
    }
    let chosen = args.collections.as_deref().map(Chosen::parse).transpose().map_err(usage)?;
    let only = args.only.as_deref().or(chosen.as_ref().map(|_| "schema,data"));
    let phases = appwrite::phases(only).map_err(usage)?;
    if chosen.is_some() && (!phases.contains(&"data") || phases.iter().any(|p| !matches!(*p, "schema" | "data"))) {
        return Err(usage("--collections copies documents only: use it alone, or with --only data or schema,data"));
    }
    let source = Endpoint::parse(&args.endpoint).map_err(|e| usage(format!("--endpoint: {e}")))?;
    if args.project.trim().is_empty() {
        return Err(usage("--project names the Appwrite project to import from"));
    }
    let source_tag = format!("{}#{}", source.base(), args.project);
    let mut state = State::load(&args.dir).map_err(|e| usage(format!("{e:#}")))?.unwrap_or_default();
    let started = !state.counts.is_empty() || !state.done.is_empty();
    if started && state.source != source_tag {
        return Err(usage(format!(
            "this folder holds an import from {}; finish it with --resume, or delete .zarpa/import.json to start over",
            term::line(&state.source)
        )));
    }
    if started && !args.resume && !args.dry_run {
        return Err(usage(
            "an import already ran in this folder: pass --resume to continue it (nothing is copied twice)",
        ));
    }
    state.source = source_tag;

    // The target first: an unusable folder fails before the key is asked.
    let target = project_target(&args.dir, args.zarpa_endpoint.as_deref(), args.target_project.as_deref(), &env)?;
    bind_target(&mut state, &target)?;
    let token = env.token_for(&target.endpoint).map_err(|e| usage(format!("{e:#}")))?;
    let console = ConsoleApi::new(target.endpoint.clone(), token);
    vouch_explicit(&console, &target, &args.dir, env.config_dir.as_deref(), out, err)?;
    let dst = ProjectApi::new(
        target.endpoint.clone(),
        target.project.clone(),
        KeySource::Session(console, target.project.clone()),
    );

    let key = read_key(args, input)?;
    let src = ProjectApi::new(source, args.project.clone(), KeySource::Fixed(key));
    let io = |e: std::io::Error| runtime(e);
    let inv = appwrite::inventory(&src, &phases).map_err(|e| runtime(format!("{e:#}")))?;
    if let Some(name) = chosen.as_ref().and_then(|c| c.missing(&inv.collections())) {
        return Err(usage(format!("--collections {}: the source has no such collection", term::line(&name))));
    }
    appwrite::print_inventory(&inv, &phases, out).map_err(io)?;
    if let Some(list) = args.collections.as_deref() {
        writeln!(out, "  documents of {} only", term::line(list)).map_err(io)?;
    }
    writeln!(out, "into Zarpa project {}", term::line(&target.project)).map_err(io)?;
    if args.dry_run {
        writeln!(out, "Dry run: nothing was copied.").map_err(io)?;
        return Ok(exit::OK);
    }
    if !args.yes {
        if !args.tty {
            return Err(usage("this was the dry-run report; pass --yes to import"));
        }
        let _ = write!(err, "Import it? [y/N] ");
        let _ = err.flush();
        let mut line = String::new();
        let _ = input.read_line(&mut line);
        if !matches!(line.trim(), "y" | "Y" | "yes") {
            return Err(usage("nothing was imported"));
        }
    }
    let result = appwrite::run(&src, &dst, &args.dir, &mut state, &phases, chosen.as_ref(), out);
    let _ = state.save(&args.dir);
    report::render(&state, out).map_err(io)?;
    if let Err(e) = result {
        return Err(Failure(
            exit::RUNTIME,
            format!("{e:#}\nThe import stopped; run it again with --resume to continue"),
        ));
    }
    if state.failures.is_empty() { Ok(exit::OK) } else { Ok(exit::RUNTIME) }
}

/// One folder's import goes into one Zarpa project ([`State::bind_target`]).
fn bind_target(state: &mut State, t: &super::Target) -> Result<(), Failure> {
    state.bind_target(&format!("{}#{}", t.endpoint.base(), t.project)).map_err(|other| {
        usage(format!(
            "this folder holds an import into {}; finish it there with --resume, or import into this project from \
             another folder",
            term::line(&other)
        ))
    })
}

/// The target project's API, the state (checked against `tag`) and the
/// dry-run gate shared by every source.
fn target(
    args: &ImportArgs,
    env: &CliEnv,
    tag: &str,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(ProjectApi, State, String), Failure> {
    let mut state = State::load(&args.dir).map_err(|e| usage(format!("{e:#}")))?.unwrap_or_default();
    let started = !state.counts.is_empty() || !state.done.is_empty();
    if started && state.source != tag {
        return Err(usage(format!(
            "this folder holds an import from {}; finish it with --resume, or delete .zarpa/import.json to start over",
            term::line(&state.source)
        )));
    }
    if started && !args.resume && !args.dry_run {
        return Err(usage(
            "an import already ran in this folder: pass --resume to continue it (nothing is copied twice)",
        ));
    }
    state.source = tag.to_string();
    let t = project_target(&args.dir, args.zarpa_endpoint.as_deref(), args.target_project.as_deref(), env)?;
    bind_target(&mut state, &t)?;
    let token = env.token_for(&t.endpoint).map_err(|e| usage(format!("{e:#}")))?;
    let console = ConsoleApi::new(t.endpoint.clone(), token);
    vouch_explicit(&console, &t, &args.dir, env.config_dir.as_deref(), out, err)?;
    let dst = ProjectApi::new(t.endpoint.clone(), t.project.clone(), KeySource::Session(console, t.project.clone()));
    Ok((dst, state, t.project))
}

/// After the dry-run report: `Ok(true)` to go on.
fn go_on(
    args: &ImportArgs,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<bool, Failure> {
    if args.dry_run {
        writeln!(out, "Dry run: nothing was copied.").map_err(runtime)?;
        return Ok(false);
    }
    if args.yes {
        return Ok(true);
    }
    if !args.tty {
        return Err(usage("this was the dry-run report; pass --yes to import"));
    }
    let _ = write!(err, "Import it? [y/N] ");
    let _ = err.flush();
    let mut line = String::new();
    let _ = input.read_line(&mut line);
    if matches!(line.trim(), "y" | "Y" | "yes") { Ok(true) } else { Err(usage("nothing was imported")) }
}

fn finish_run(
    args: &ImportArgs,
    state: &State,
    result: anyhow::Result<()>,
    out: &mut dyn Write,
) -> Result<i32, Failure> {
    let _ = state.save(&args.dir);
    report::render(state, out).map_err(runtime)?;
    if let Err(e) = result {
        return Err(Failure(
            exit::RUNTIME,
            format!("{e:#}\nThe import stopped; run it again with --resume to continue"),
        ));
    }
    if state.failures.is_empty() { Ok(exit::OK) } else { Ok(exit::RUNTIME) }
}

/// Supabase and Firebase.
fn other(
    args: &ImportArgs,
    env: CliEnv,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<i32, Failure> {
    use crate::import::{firebase, supabase};
    let io = |e: std::io::Error| runtime(e);
    match args.kind {
        Kind::Supabase => {
            let phases: Vec<&str> = match args.only.as_deref() {
                None => supabase::PHASES.to_vec(),
                Some(list) => {
                    let mut v = Vec::new();
                    for p in list.split(',').map(str::trim).filter(|p| !p.is_empty()) {
                        let k = supabase::PHASES
                            .iter()
                            .find(|k| **k == p)
                            .ok_or_else(|| usage(format!("--only {}: use users,tables", term::line(p))))?;
                        v.push(*k);
                    }
                    v
                }
            };
            let (dst, mut state, project) = target(args, &env, "supabase", out, err)?;
            let url = read_key(args, input)?;
            supabase::check_url(url.expose()).map_err(|e| usage(format!("{e:#}")))?;
            let mut client =
                supabase::connect(url.expose(), args.ca.as_deref()).map_err(|e| runtime(format!("{e:#}")))?;
            let (users, tables) = supabase::inventory(&mut client, &phases).map_err(|e| runtime(format!("{e:#}")))?;
            supabase::print_inventory(users, &tables, &phases, out).map_err(io)?;
            writeln!(out, "into Zarpa project {}", term::line(&project)).map_err(io)?;
            if !go_on(args, input, out, err)? {
                return Ok(exit::OK);
            }
            let result = supabase::run(&mut client, &dst, &args.dir, &mut state, &phases, out);
            finish_run(args, &state, result, out)
        }
        Kind::Firebase => {
            let file = args.users_file.as_deref().ok_or_else(|| usage("--users <export.json> names the Firebase Auth export (firebase auth:export users.json --format=json)"))?;
            let users = firebase::read_export(file).map_err(|e| usage(format!("{e:#}")))?;
            let rules = match &args.rules {
                Some(r) => firebase::rules_checklist(
                    &std::fs::read_to_string(r).map_err(|e| usage(format!("cannot read {}: {e}", r.display())))?,
                ),
                None => Vec::new(),
            };
            let tag = format!("firebase:{}", file.file_name().and_then(|n| n.to_str()).unwrap_or("users"));
            let (dst, mut state, project) = target(args, &env, &tag, out, err)?;
            let params = firebase::HashParams {
                signer_key: read_key(args, input)?,
                salt_separator: args.salt_separator.clone().unwrap_or_else(|| "Bw==".into()),
                rounds: args.rounds.unwrap_or(firebase::ROUNDS),
                mem_cost: args.mem_cost.unwrap_or(firebase::MEM_COST),
            };
            params.check().map_err(usage)?;
            writeln!(out, "The import would copy {} user(s), with their password hashes", users.len()).map_err(io)?;
            if !rules.is_empty() {
                writeln!(
                    out,
                    "  and list {} Firestore rule(s) to express as permissions (Firestore data is not copied)",
                    rules.len()
                )
                .map_err(io)?;
            }
            writeln!(out, "into Zarpa project {}", term::line(&project)).map_err(io)?;
            if !go_on(args, input, out, err)? {
                return Ok(exit::OK);
            }
            for r in rules {
                if !state.checklist.contains(&r) {
                    state.checklist.push(r);
                }
            }
            let result = firebase::run(&users, &params, &dst, &args.dir, &mut state, out);
            finish_run(args, &state, result, out)
        }
        Kind::Pocketbase => pocketbase_import(args, env, input, out, err),
        Kind::Appwrite => unreachable!("handled by import"),
    }
}

/// How to sign in to PocketBase: a superuser token, or a superuser's email
/// (from the environment, or typed at the terminal) and password (from the
/// environment, a hidden prompt or stdin).
fn pocketbase_auth(
    args: &ImportArgs,
    input: &mut dyn BufRead,
    err: &mut dyn Write,
) -> Result<crate::import::pocketbase::Auth, Failure> {
    use crate::import::pocketbase::{Auth, EMAIL_ENV, TOKEN_ENV};
    if let Some(t) = args.pb_token_env.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        return Ok(Auth::Token(Secret::new(t)));
    }
    let email = match args.pb_email_env.as_deref().map(str::trim).filter(|e| !e.is_empty()) {
        Some(e) => e.to_string(),
        None if args.tty => {
            let _ = write!(err, "PocketBase superuser email: ");
            let _ = err.flush();
            let mut line = String::new();
            input.read_line(&mut line).map_err(|e| usage(format!("cannot read the email: {e}")))?;
            line.trim().to_string()
        }
        None => String::new(),
    };
    if email.is_empty() {
        return Err(usage(format!(
            "sign in to PocketBase as a superuser: set {TOKEN_ENV}, or {EMAIL_ENV} with POCKETBASE_ADMIN_PASSWORD \
             (or type the password at the hidden prompt)"
        )));
    }
    Ok(Auth::Password { email, password: read_key(args, input)? })
}

fn pocketbase_import(
    args: &ImportArgs,
    env: CliEnv,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<i32, Failure> {
    use crate::import::pocketbase::{self, Direct, URL_ENV};
    let io = |e: std::io::Error| runtime(e);
    let phases = pocketbase::phases(args.only.as_deref()).map_err(usage)?;
    let url = args.pb_url.as_deref().map(str::trim).filter(|u| !u.is_empty()).ok_or_else(|| {
        usage(format!("--url (or {URL_ENV}) names the PocketBase server, e.g. http://127.0.0.1:8090"))
    })?;
    let base = Endpoint::parse(url).map_err(|e| usage(format!("--url: {e}")))?;
    // A wrong file fails before anything else is asked.
    let sqlite = match &args.sqlite {
        Some(p) => {
            let d = Direct::open_sqlite(p).map_err(|e| usage(format!("--sqlite: {e:#}")))?;
            if let Some(w) = Direct::wal_warning(p) {
                let _ = writeln!(err, "{}", term::line(&w));
            }
            Some(d)
        }
        None => None,
    };
    let tag = format!("pocketbase:{}", base.base());
    let (dst, mut state, project) = target(args, &env, &tag, out, err)?;
    let auth = pocketbase_auth(args, input, err)?;
    let src = pocketbase::Source::connect(base.base(), auth).map_err(|e| runtime(format!("{e:#}")))?;
    let inv = pocketbase::inventory(&src, &phases, sqlite).map_err(|e| runtime(format!("{e:#}")))?;
    pocketbase::print_inventory(&inv, &phases, out).map_err(io)?;
    writeln!(out, "into Zarpa project {}", term::line(&project)).map_err(io)?;
    if !go_on(args, input, out, err)? {
        return Ok(exit::OK);
    }
    let result = pocketbase::run(&src, &dst, &args.dir, &mut state, &phases, &inv, out);
    finish_run(args, &state, result, out)
}
