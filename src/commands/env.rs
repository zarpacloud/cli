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
//!   `--with-project` adds the engine and project ids (not secret).
//! - `unset NAME` deletes the variable.
//! - `generate NAME --kind <kind>` has the engine make a value it never
//!   shows (see [`super::env_generate`]).
pub use super::env_input::MAX_VALUE_BYTES;
use super::env_input::read_value;
use super::env_targets::{ensure_target, targets_for};
use super::{CliEnv, Failure, finish, project_target, read_manifest, runtime, usage, vouch_explicit};
use crate::console::ConsoleApi;
use crate::exit;
use crate::manifest::Mode;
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
    /// `pull --with-project`: also the engine and project ids.
    PullWithProject,
    Generate(super::env_generate::GenerateOpts),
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
                let w = vars::write(&api, &s, None).map_err(|e| super::hosting::engine(&t.label(), &e))?;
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
        EnvAction::Generate(g) => return super::env_generate::run(args, g, &m, &api, input, out, err),
        EnvAction::Pull | EnvAction::PullWithProject => {
            let with_project = args.action == EnvAction::PullWithProject;
            super::env_pull::pull(args, &m, &api, with_project, out)?;
        }
    }
    Ok(exit::OK)
}
