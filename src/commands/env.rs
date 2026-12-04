//! `zarpa env set|list|pull|unset`: the variables of the project's site and
//! functions, never their secret values.
//!
//! - `set NAME [--site <id> | --function <id>]` reads the value from a
//!   hidden prompt (a terminal) or from stdin when it is piped. A value on
//!   the command line is refused: it would stay in shell history and in the
//!   process list. A variable that shares its value (`sameAs`) is set on
//!   every target of its group at once.
//! - `list` shows names, set or missing, secret or public, and where the
//!   value comes from. Values are never printed, not even public ones.
//! - `pull` writes the site's non-secret values into `.env.local`, keeping
//!   every other line of the file; secret values never leave the engine.
//! - `unset NAME` deletes the variable.
use super::{CliEnv, Failure, finish, project_target, read_manifest, runtime, usage, vouch_explicit};
use crate::console::ConsoleApi;
use crate::envfile;
use crate::exit;
use crate::http::Secret;
use crate::manifest::{Manifest, Mode};
use crate::project::{KeySource, ProjectApi};
use crate::term;
use crate::vars::{self, EngineVar, Target, ToSet, VarValue, Written};
use serde_json::json;
use std::io::{Read, Write};
use std::path::PathBuf;

/// What `zarpa env` does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvAction {
    /// `value_on_argv`: the person typed a value after the name (refused).
    Set {
        name: String,
        value_on_argv: bool,
    },
    List,
    Pull,
    Unset {
        name: String,
    },
}

/// Parsed `zarpa env` flags.
#[derive(Debug, Clone)]
pub struct EnvArgs {
    pub action: EnvAction,
    pub site: Option<String>,
    pub function: Option<String>,
    pub dir: PathBuf,
    pub project: Option<String>,
    pub endpoint: Option<String>,
    pub json: bool,
    /// stdin is a terminal: `set` prompts with the echo off.
    pub tty: bool,
}

/// Runs the command; `input` is stdin.
pub fn run(args: &EnvArgs, env: CliEnv, input: &mut dyn Read, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let result = env_cmd(args, env, input, out, err);
    finish("env", result, err)
}

/// The targets a name belongs to: the flag's, else every declared target
/// of its `sameAs` group, else the site.
fn targets_for(m: &Manifest, args: &EnvArgs, name: &str) -> Result<Vec<(Target, bool)>, Failure> {
    if let Some(s) = &args.site {
        return Ok(vec![(Target::Site(s.clone()), secret_of(m, &Target::Site(s.clone()), name))]);
    }
    if let Some(f) = &args.function {
        return Ok(vec![(Target::Function(f.clone()), secret_of(m, &Target::Function(f.clone()), name))]);
    }
    for group in vars::groups(m) {
        if group.iter().any(|(_, v)| v.name == name) {
            return Ok(group.into_iter().map(|(t, v)| (t, v.is_secret())).collect());
        }
    }
    match &m.site {
        Some(s) => Ok(vec![(Target::Site(s.id.clone()), true)]),
        None => Err(usage(format!(
            "{} is not declared in zarpa.json: name the target with --site <id> or --function <id>",
            term::line(name)
        ))),
    }
}

/// The declared `secret` flag (true for an undeclared name).
fn secret_of(m: &Manifest, t: &Target, name: &str) -> bool {
    vars::declared(m).into_iter().find(|(dt, v)| dt == t && v.name == name).is_none_or(|(_, v)| v.is_secret())
}

/// Reads the value: a prompt with the echo off on a terminal, else all of
/// stdin (one trailing newline dropped).
fn read_value(args: &EnvArgs, name: &str, input: &mut dyn Read, err: &mut dyn Write) -> Result<Secret, Failure> {
    let raw = if args.tty {
        // The terminal's echo is off while the value is typed (rpassword
        // on Unix and Windows alike); it is never echoed or logged. Ctrl-C
        // during the prompt turns the echo back on before exiting.
        let _ = err.flush();
        restore_echo_on_interrupt();
        rpassword::prompt_password(format!("Value for {name} (typing is hidden): "))
            .map_err(|e| usage(format!("cannot read the value from the terminal ({e}); pipe it on stdin instead")))?
    } else {
        let mut buf = Vec::new();
        input
            .take(MAX_VALUE_BYTES + 1)
            .read_to_end(&mut buf)
            .map_err(|e| usage(format!("cannot read the value from stdin: {e}")))?;
        if buf.len() as u64 > MAX_VALUE_BYTES {
            return Err(usage(format!("the value is larger than {} KB", MAX_VALUE_BYTES / 1024)));
        }
        String::from_utf8(buf).map_err(|_| usage("the value is not UTF-8 text"))?
    };
    let value = raw.strip_suffix('\n').map(|v| v.strip_suffix('\r').unwrap_or(v)).unwrap_or(&raw).to_string();
    if value.is_empty() {
        return Err(usage(
            "the value is empty: type it at the prompt or pipe it (printf %s \"$VALUE\" | zarpa env set NAME)",
        ));
    }
    Ok(Secret::new(value))
}

/// The largest value `env set` takes (the engine's own limit is lower).
pub const MAX_VALUE_BYTES: u64 = 64 * 1024;

/// Ctrl-C at the hidden prompt would leave the terminal without echo:
/// the terminal's settings are saved first and put back on the signal.
#[cfg(unix)]
fn restore_echo_on_interrupt() {
    use std::os::fd::AsRawFd;
    let Ok(tty) = std::fs::OpenOptions::new().read(true).write(true).open("/dev/tty") else { return };
    let mut saved = std::mem::MaybeUninit::<libc::termios>::uninit();
    // SAFETY: tcgetattr fills `saved` for a valid terminal fd.
    if unsafe { libc::tcgetattr(tty.as_raw_fd(), saved.as_mut_ptr()) } != 0 {
        return;
    }
    // SAFETY: initialized by the successful call above.
    let saved = unsafe { saved.assume_init() };
    let _ = ctrlc::set_handler(move || {
        // SAFETY: restores the settings read above on the same terminal.
        unsafe { libc::tcsetattr(tty.as_raw_fd(), libc::TCSANOW, &saved) };
        std::process::exit(130);
    });
}

#[cfg(not(unix))]
fn restore_echo_on_interrupt() {}

fn env_cmd(
    args: &EnvArgs,
    env: CliEnv,
    input: &mut dyn Read,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<i32, Failure> {
    if let EnvAction::Set { name, value_on_argv: true } = &args.action {
        // The value is never repeated, not even in this message.
        return Err(usage(format!(
            "zarpa env set never takes the value as an argument (shell history and process lists would keep it). \
             Run zarpa env set {} and type it, or pipe it: printf %s \"$VALUE\" | zarpa env set {}. If you typed a \
             real secret, rotate it",
            term::line(name),
            term::line(name)
        )));
    }
    if args.site.is_some() && args.function.is_some() {
        return Err(usage("pass --site or --function, not both"));
    }
    // Refused before the value is typed: the engine would refuse the key anyway.
    // `NODE_OPTIONS` is the one reserved key a site takes (its builds' heap);
    // functions keep it reserved.
    if let EnvAction::Set { name, .. } = &args.action {
        let refusal = if args.function.is_none() {
            crate::manifest::site_var_key_refusal(name)
        } else {
            crate::manifest::engine_var_key_refusal(name)
        };
        if let Some(why) = refusal {
            return Err(usage(crate::manifest::reserved_var_message(&term::line(name), &why)));
        }
    }
    let m = read_manifest(&args.dir.join("zarpa.json"), Mode::Project)?;
    let target = project_target(&args.dir, args.endpoint.as_deref(), args.project.as_deref(), &env)?;
    let token = env.token_for(&target.endpoint).map_err(|e| usage(format!("{e:#}")))?;
    let console = ConsoleApi::new(target.endpoint.clone(), token);
    vouch_explicit(&console, &target, &args.dir, env.config_dir.as_deref(), out, err)?;
    let project = target.project.clone();
    let api = ProjectApi::new(target.endpoint.clone(), project.clone(), KeySource::Session(console, project));
    let io = |e: std::io::Error| runtime(e);
    let list_of = |t: &Target| vars::list(&api, t).map_err(|e| super::hosting::engine(&t.label(), &e));
    match &args.action {
        EnvAction::Set { name, .. } => {
            let mut targets = targets_for(&m, args, name)?;
            let node_options = name == crate::manifest::NODE_OPTIONS;
            if node_options {
                if targets.iter().any(|(t, _)| matches!(t, Target::Function(_))) {
                    return Err(usage(crate::manifest::reserved_var_message(
                        name,
                        "is reserved for functions: the runtime sets it to start them",
                    )));
                }
                // Builds never get secret variables: it is always public.
                for t in &mut targets {
                    t.1 = false;
                }
            }
            // Where the value goes, and whether it stays secret, before it is typed.
            let dest: Vec<String> = targets
                .iter()
                .map(|(t, secret)| format!("{} ({})", t.label(), if *secret { "secret" } else { "public" }))
                .collect();
            writeln!(err, "{} will be set on {}", term::line(name), dest.join(", ")).map_err(io)?;
            let value = read_value(args, name, input, err)?;
            if node_options && let Some(why) = crate::manifest::node_options_refusal(Some(value.expose()), false) {
                return Err(usage(why));
            }
            let mut done = Vec::new();
            for (t, secret) in targets {
                ensure_target(&api, &m, &t)?;
                let existing = list_of(&t)?.unwrap_or_default().into_iter().find(|e| &e.key == name);
                let s = ToSet {
                    target: t.clone(),
                    name: name.clone(),
                    value: VarValue::Now(value.clone()),
                    // A secret stays secret (the engine refuses to unset it);
                    // NODE_OPTIONS is never secret.
                    secret: !node_options && (secret || existing.as_ref().is_some_and(|e| e.secret)),
                    existing_id: existing.map(|e| e.id),
                    current: None,
                };
                let w = vars::write(&api, &s, None, None).map_err(|e| super::hosting::engine(&t.label(), &e))?;
                done.push(json!({
                    "target": t.label(),
                    "secret": s.secret,
                    "status": match &w { Written::Approval(_) => "approval", _ => "set" },
                    "approvalId": match w { Written::Approval(id) => Some(id), _ => None },
                }));
            }
            if args.json {
                writeln!(out, "{}", json!({"ok": true, "name": name, "targets": done})).map_err(io)?;
            } else {
                for d in &done {
                    let what = if d["secret"] == true { "secret" } else { "public" };
                    let line = match d["approvalId"].as_str() {
                        Some(id) => {
                            format!("{name} on {}: waits for approval {id}", d["target"].as_str().unwrap_or(""))
                        }
                        None => format!("{name} set on {} ({what})", d["target"].as_str().unwrap_or("")),
                    };
                    writeln!(out, "{}", term::line(&line)).map_err(io)?;
                }
            }
        }
        EnvAction::Unset { name } => {
            let targets = targets_for(&m, args, name)?;
            for (t, _) in targets {
                let Some(e) = list_of(&t)?.unwrap_or_default().into_iter().find(|e| &e.key == name) else { continue };
                let path = format!("{}/{}", t.path().map_err(runtime)?, crate::console::seg(&e.id).map_err(runtime)?);
                api.delete(&path).map_err(|e| super::hosting::engine(&t.label(), &e))?;
                writeln!(out, "{} removed from {}", term::line(name), t.label()).map_err(io)?;
                let required =
                    vars::declared(&m).into_iter().any(|(dt, v)| dt == t && &v.name == name && v.is_required());
                if required {
                    writeln!(
                        err,
                        "note: zarpa.json requires {}; zarpa deploy stops until it is set again",
                        term::line(name)
                    )
                    .map_err(io)?;
                }
            }
        }
        EnvAction::List => {
            let mut rows = Vec::new();
            let mut seen_targets: Vec<Target> = Vec::new();
            if let Some(s) = &m.site {
                seen_targets.push(Target::Site(s.id.clone()));
            }
            seen_targets.extend(m.functions.iter().map(|f| Target::Function(f.id.clone())));
            let declared = vars::declared(&m);
            for t in &seen_targets {
                let engine: Vec<EngineVar> = list_of(t)?.unwrap_or_default();
                for (dt, v) in declared.iter().filter(|(dt, _)| dt == t) {
                    let source = match (v.generate, v.from, &v.same_as) {
                        (Some(_), _, _) => "generated".to_string(),
                        (_, Some(b), _) => format!("from {}", b.as_str()),
                        (_, _, Some(r)) => format!("same as {r}"),
                        _ => "you".to_string(),
                    };
                    let set = engine.iter().any(|e| e.key == v.name);
                    rows.push(json!({"name": v.name, "target": dt.label(), "declared": true, "set": set,
                        "secret": v.is_secret(), "required": v.is_required(), "source": source}));
                }
                for e in engine.iter().filter(|e| !declared.iter().any(|(dt, v)| dt == t && v.name == e.key)) {
                    rows.push(json!({"name": e.key, "target": t.label(), "declared": false, "set": true,
                        "secret": e.secret, "required": false, "source": "engine"}));
                }
            }
            if args.json {
                writeln!(out, "{}", json!({"variables": rows})).map_err(io)?;
            } else {
                for r in &rows {
                    let state = match (r["set"] == true, r["required"] == true) {
                        (true, _) => "set",
                        (false, true) => "MISSING",
                        (false, false) => "not set",
                    };
                    let line = format!(
                        "{:<32} {:<20} {:<8} {:<7} {}",
                        r["name"].as_str().unwrap_or(""),
                        r["target"].as_str().unwrap_or(""),
                        state,
                        if r["secret"] == true { "secret" } else { "public" },
                        r["source"].as_str().unwrap_or("")
                    );
                    writeln!(out, "{}", term::line(&line)).map_err(io)?;
                }
            }
        }
        EnvAction::Pull => {
            let site = m.site.as_ref().ok_or_else(|| usage("zarpa.json declares no site"))?;
            let t = Target::Site(site.id.clone());
            let public: Vec<(String, String)> = list_of(&t)?
                .unwrap_or_default()
                .into_iter()
                .filter(|e| !e.secret)
                .filter_map(|e| e.value.map(|v| (e.key, v)))
                .collect();
            let n = public.len();
            envfile::merge_env_local(&args.dir, &public).map_err(|e| runtime(format!("{e:#}")))?;
            if args.json {
                let names: Vec<&str> = public.iter().map(|(k, _)| k.as_str()).collect();
                writeln!(out, "{}", json!({"ok": true, "file": envfile::ENV_LOCAL, "names": names})).map_err(io)?;
            } else {
                writeln!(
                    out,
                    "{n} public variable(s) written to {}; secret values stay on the engine",
                    envfile::ENV_LOCAL
                )
                .map_err(io)?;
            }
        }
    }
    Ok(exit::OK)
}

/// Variables need their site or function: a declared one that does not
/// exist yet is created with its zarpa.json settings (no deployment).
fn ensure_target(api: &ProjectApi, m: &Manifest, t: &Target) -> Result<(), Failure> {
    let path = t.path().map_err(runtime)?;
    let parent = path.trim_end_matches("/variables");
    if api.get_opt(parent).map_err(|e| super::hosting::engine(&t.label(), &e))?.is_some() {
        return Ok(());
    }
    match t {
        Target::Site(id) => {
            let site = m.site.as_ref().filter(|s| &s.id == id).ok_or_else(|| {
                usage(format!("site {} does not exist and zarpa.json does not declare it", term::line(id)))
            })?;
            super::site::upsert(api, site, parent)?;
        }
        Target::Function(id) => {
            let f = m.functions.iter().find(|f| &f.id == id).ok_or_else(|| {
                usage(format!("function {} does not exist and zarpa.json does not declare it", term::line(id)))
            })?;
            if let super::functions::Upsert::Approval(a) = super::functions::upsert(api, f, parent)? {
                return Err(Failure(
                    exit::RUNTIME,
                    format!(
                        "function {} waits for approval {} before its variables can be set",
                        term::line(id),
                        term::line(&a)
                    ),
                ));
            }
        }
    }
    Ok(())
}
