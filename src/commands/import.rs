//! `zarpa import appwrite --endpoint <url> --project <id> [--only
//! schema,users,teams,data,files,code] [--resume] [--dry-run] [--yes]`.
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
use crate::import::{appwrite, report, state::State};
use crate::project::{KeySource, ProjectApi};
use crate::term;
use std::io::{BufRead, Write};
use std::path::PathBuf;

/// Where the source key may come from.
pub const KEY_ENV: &str = "APPWRITE_API_KEY";

/// Parsed flags of `zarpa import appwrite`.
#[derive(Debug, Clone, Default)]
pub struct ImportArgs {
    /// The Appwrite endpoint (`https://cloud.appwrite.io/v1`).
    pub endpoint: String,
    /// The Appwrite project id.
    pub project: String,
    pub only: Option<String>,
    pub resume: bool,
    pub dry_run: bool,
    pub yes: bool,
    pub dir: PathBuf,
    /// The Zarpa project (default: this folder's).
    pub target_project: Option<String>,
    /// The Zarpa engine (default: the trusted one).
    pub zarpa_endpoint: Option<String>,
    /// A key was given as an argument (refused).
    pub key_on_argv: bool,
    /// `APPWRITE_API_KEY`.
    pub key_env: Option<String>,
    /// stdin is a terminal.
    pub tty: bool,
}

pub fn run(args: &ImportArgs, env: CliEnv, input: &mut dyn BufRead, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let result = import(args, env, input, out, err);
    finish("import", result, err)
}

fn read_key(args: &ImportArgs, input: &mut dyn BufRead) -> Result<Secret, Failure> {
    if let Some(k) = args.key_env.as_deref().filter(|k| !k.trim().is_empty()) {
        return Ok(Secret::new(k.trim()));
    }
    let raw = if args.tty {
        rpassword::prompt_password("Appwrite API key of the source project (typing is hidden): ")
            .map_err(|e| usage(format!("cannot read the key ({e}); set {KEY_ENV} or pipe it on stdin")))?
    } else {
        let mut line = String::new();
        input.read_line(&mut line).map_err(|e| usage(format!("cannot read the key from stdin: {e}")))?;
        line
    };
    let key = raw.trim();
    if key.is_empty() {
        return Err(usage(format!("no source key: set {KEY_ENV}, type it at the prompt or pipe it on stdin")));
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
        return Err(usage(format!(
            "zarpa import never takes the source key as an argument (shell history and process lists keep it): \
             set {KEY_ENV}, or run it and type the key, or pipe it on stdin. Rotate the key if it was a real one"
        )));
    }
    let phases = appwrite::phases(args.only.as_deref()).map_err(usage)?;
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
    appwrite::print_inventory(&inv, &phases, out).map_err(io)?;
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
    let result = appwrite::run(&src, &dst, &args.dir, &mut state, &phases, out);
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
