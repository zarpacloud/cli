//! `zarpa db snapshots | restore | restore status | restore undo | restore
//! cancel`: the project database's snapshots and restores (console routes
//! `/projects/{id}/snapshots`, `/restores`, `/restores/{id}/undo`,
//! `/restores/{id}/cancel`).
//!
//! A restore is from a snapshot (nightly, or the one taken before each
//! approved destructive change). Restoring to a moment is not available:
//! the engine refuses it, so the hidden `--before` / `--at` flags fail here,
//! before any request, with what to do instead.
//!
//! A restore never runs in place: the engine builds a new database and
//! swaps it in, with a pause of seconds. Money, security and side-effect
//! tables keep their live values, and keys, platforms, functions and sites
//! are not part of it. An owner or admin restores at once; an agent
//! token's restore becomes an approval, and the CLI waits for the decision
//! and then for the restore. A person confirms by typing the project id
//! (`--yes` for scripts).
use super::hosting::Wait;
use super::{CliEnv, Failure, finish, project_target, runtime, usage, vouch_explicit};
use crate::console::{ConsoleApi, seg};
use crate::exit;
use crate::term;
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::path::PathBuf;

/// What `zarpa db` does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DbAction {
    Snapshots,
    /// From `snapshot`. `before` and `at` (a moment) are refused locally.
    Restore {
        snapshot: Option<String>,
        before: Option<String>,
        at: Option<String>,
    },
    /// The restore (default: the newest).
    Status {
        restore: Option<String>,
    },
    Undo {
        restore: Option<String>,
    },
    /// Cancel a restore still queued.
    Cancel {
        restore: Option<String>,
    },
}

/// Said for `--before` / `--at`: the engine's own words for a moment.
pub const MOMENT_UNAVAILABLE: &str = "Restoring to a moment is not available yet. Restore a snapshot instead: \
    zarpa db snapshots lists them (the nightly ones and the one taken before each destructive change), \
    then zarpa db restore --snapshot <id>.";

/// Parsed flags.
#[derive(Debug, Clone)]
pub struct DbArgs {
    pub action: DbAction,
    pub dir: PathBuf,
    pub project: Option<String>,
    pub endpoint: Option<String>,
    pub json: bool,
    /// Skip the typed confirmation (scripts).
    pub yes: bool,
    /// stdin is a terminal: confirm by typing the project id.
    pub interactive: bool,
    /// How approvals and restores are awaited.
    pub wait: Wait,
}

/// What a restore leaves as it is, shown before confirming.
pub const NOT_RESTORED: &str = "Not restored: keys, platforms, functions, sites, mail providers, billable usage, \
                                revoked sessions and tokens, unsubscribes, and files deleted before the last 7 days.";

pub fn run(args: &DbArgs, env: CliEnv, input: &mut dyn BufRead, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let result = db(args, env, input, out, err);
    finish("db", result, err)
}

/// Items of a list answer: a bare array, or `{<key>: [...]}`.
fn items(v: &Value, key: &str) -> Vec<Value> {
    match v {
        Value::Array(a) => a.clone(),
        _ => v.get(key).and_then(Value::as_array).cloned().unwrap_or_default(),
    }
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

fn human_bytes(n: u64) -> String {
    match n {
        n if n >= 1 << 30 => format!("{:.1} GB", n as f64 / f64::from(1u32 << 30)),
        n if n >= 1 << 20 => format!("{:.1} MB", n as f64 / f64::from(1u32 << 20)),
        n if n >= 1 << 10 => format!("{:.1} KB", n as f64 / 1024.0),
        n => format!("{n} B"),
    }
}

/// Finished states of a restore.
fn restore_finished(status: &str) -> bool {
    matches!(status, "done" | "failed" | "undone")
}

fn db(
    args: &DbArgs,
    env: CliEnv,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<i32, Failure> {
    // Usage errors before any request.
    if let DbAction::Restore { snapshot, before, at } = &args.action {
        if before.is_some() || at.is_some() {
            return Err(usage(MOMENT_UNAVAILABLE));
        }
        if snapshot.is_none() {
            return Err(usage(
                "name the snapshot to restore: zarpa db restore --snapshot <id> (see zarpa db snapshots)",
            ));
        }
    }
    if let DbAction::Cancel { restore: None } = &args.action {
        return Err(usage(
            "name the restore to cancel: zarpa db restore cancel <restore id> (see zarpa db restore status)",
        ));
    }
    if let DbAction::Undo { restore: None } = &args.action {
        return Err(usage(
            "name the restore to undo: zarpa db restore undo <restore id> (see zarpa db restore status)",
        ));
    }
    let target = project_target(&args.dir, args.endpoint.as_deref(), args.project.as_deref(), &env)?;
    let token = env.token_for(&target.endpoint).map_err(|e| usage(format!("{e:#}")))?;
    let console = ConsoleApi::new(target.endpoint.clone(), token);
    vouch_explicit(&console, &target, &args.dir, env.config_dir.as_deref(), out, err)?;
    let project = target.project.clone();
    let base = format!("/projects/{}", seg(&project).map_err(runtime)?);
    let io = |e: std::io::Error| runtime(e);
    let engine = |e: crate::http::ApiError| match e.fix_line() {
        Some(f) => runtime(format!("{e}\n{f}")),
        None => runtime(e),
    };
    match &args.action {
        DbAction::Snapshots => {
            let v = console.get(&format!("{base}/snapshots")).map_err(engine)?;
            let list = items(&v, "snapshots");
            if args.json {
                writeln!(out, "{}", json!({"snapshots": list})).map_err(io)?;
                return Ok(exit::OK);
            }
            if list.is_empty() {
                writeln!(out, "no snapshots yet for project {}", term::line(&project)).map_err(io)?;
                return Ok(exit::OK);
            }
            let header =
                format!("{:<24} {:<11} {:<8} {:>10}  {:<25} EXPIRES", "ID", "KIND", "STATUS", "SIZE", "CREATED");
            writeln!(out, "{header}").map_err(io)?;
            for snap in &list {
                let line = format!(
                    "{:<24} {:<11} {:<8} {:>10}  {:<25} {}",
                    s(snap, "id"),
                    s(snap, "kind"),
                    s(snap, "status"),
                    human_bytes(snap["bytes"].as_u64().unwrap_or(0)),
                    s(snap, "createdAt"),
                    s(snap, "expiresAt")
                );
                writeln!(out, "{}", term::line(&line)).map_err(io)?;
            }
            Ok(exit::OK)
        }
        DbAction::Restore { snapshot, .. } => {
            let body = json!({"snapshotId": snapshot.as_deref().expect("checked above")});
            confirm(args, &project, "restore the database of", input, err)?;
            let answer = console.post(&format!("{base}/restores"), &body).map_err(engine)?;
            follow(args, &console, &base, &answer, out, err)
        }
        DbAction::Status { restore } => {
            let v = console.get(&format!("{base}/restores")).map_err(engine)?;
            let list = items(&v, "restores");
            let item = match restore {
                Some(id) => list.into_iter().find(|r| s(r, "id") == id),
                None => list.into_iter().next(),
            };
            let Some(r) = item else {
                return Err(Failure(exit::RUNTIME, "no restore found for this project".into()));
            };
            print_restore(args, &r, out).map_err(io)?;
            Ok(exit::OK)
        }
        DbAction::Cancel { restore } => {
            let id = restore.as_deref().expect("checked above");
            let path = format!("{base}/restores/{}/cancel", seg(id).map_err(runtime)?);
            let answer = console.post(&path, &json!({})).map_err(engine)?;
            if let Some(approval) = crate::vars::approval_of(&answer) {
                if args.json {
                    writeln!(out, "{}", json!({"approvalId": approval})).map_err(io)?;
                } else {
                    writeln!(
                        out,
                        "cancelling restore {} waits for an owner or admin to approve it in the console (approval {})",
                        term::line(id),
                        term::line(&approval)
                    )
                    .map_err(io)?;
                }
                return Ok(exit::OK);
            }
            print_restore(args, &answer, out).map_err(io)?;
            Ok(exit::OK)
        }
        DbAction::Undo { restore } => {
            let id = restore.as_deref().expect("checked above");
            confirm(args, &project, "undo the restore of", input, err)?;
            let path = format!("{base}/restores/{}/undo", seg(id).map_err(runtime)?);
            let answer = console.post(&path, &json!({})).map_err(engine)?;
            follow(args, &console, &base, &answer, out, err)
        }
    }
}

/// The typed confirmation: the project id at a terminal, else `--yes`.
fn confirm(
    args: &DbArgs,
    project: &str,
    what: &str,
    input: &mut dyn BufRead,
    err: &mut dyn Write,
) -> Result<(), Failure> {
    if args.yes {
        return Ok(());
    }
    if !args.interactive {
        return Err(usage(format!(
            "this would {what} project {}: confirm with --yes (or run it in a terminal and type the project id)",
            term::line(project)
        )));
    }
    let _ = writeln!(err, "{NOT_RESTORED}");
    let _ = write!(err, "Type the project id ({}) to {what} it: ", term::line(project));
    let _ = err.flush();
    let mut line = String::new();
    input.read_line(&mut line).map_err(|e| usage(format!("cannot read the confirmation: {e}")))?;
    if line.trim() != project {
        return Err(usage("the project id did not match; nothing was done"));
    }
    Ok(())
}

/// After a restore (or undo) request: wait for its approval when it needs
/// one, then for the restore to finish, printing each new state.
fn follow(
    args: &DbArgs,
    console: &ConsoleApi,
    base: &str,
    answer: &Value,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<i32, Failure> {
    let io = |e: std::io::Error| runtime(e);
    let deadline = std::time::Instant::now() + args.wait.timeout;
    let mut restore_id = s(answer, "id").to_string();
    if let Some(approval) = crate::vars::approval_of(answer) {
        writeln!(
            err,
            "waits for an owner or admin to approve it in the console (approval {}); waiting for the decision",
            term::line(&approval)
        )
        .map_err(io)?;
        let org = console.me().map_err(runtime)?.org_id;
        loop {
            let v = console.get(&format!("/orgs/{}/approvals", seg(&org).map_err(runtime)?)).map_err(runtime)?;
            let status = items(&v, "approvals")
                .into_iter()
                .find(|a| s(a, "id") == approval)
                .map(|a| s(&a, "status").to_string())
                .unwrap_or_default();
            match status.as_str() {
                "pending" | "" => {}
                "approved" | "done" | "running" | "executed" => break,
                other => {
                    return Err(Failure(
                        exit::RUNTIME,
                        format!("approval {} ended {}: nothing was restored", term::line(&approval), term::line(other)),
                    ));
                }
            }
            if std::time::Instant::now() >= deadline {
                writeln!(
                    out,
                    "approval {} is still pending; check later with zarpa db restore status",
                    term::line(&approval)
                )
                .map_err(io)?;
                return Ok(exit::OK);
            }
            std::thread::sleep(args.wait.interval);
        }
        writeln!(err, "approved").map_err(io)?;
        // Only the restore this approval started: never another one's status.
        loop {
            let v = console.get(&format!("{base}/restores")).map_err(runtime)?;
            if let Some(r) = items(&v, "restores").iter().find(|r| s(r, "approvalId") == approval) {
                restore_id = s(r, "id").to_string();
                break;
            }
            if std::time::Instant::now() >= deadline {
                writeln!(
                    out,
                    "approval {} was approved; its restore has not started yet: check later with zarpa db restore status",
                    term::line(&approval)
                )
                .map_err(io)?;
                return Ok(exit::OK);
            }
            std::thread::sleep(args.wait.interval);
        }
    }
    if restore_id.is_empty() {
        return Err(Failure(exit::RUNTIME, "the engine did not say which restore started".into()));
    }
    let mut last = String::new();
    loop {
        let v = console.get(&format!("{base}/restores")).map_err(runtime)?;
        let Some(r) = items(&v, "restores").into_iter().find(|r| s(r, "id") == restore_id) else {
            return Err(Failure(exit::RUNTIME, format!("restore {} is not listed", term::line(&restore_id))));
        };
        let status = s(&r, "status").to_string();
        if status != last && !args.json {
            writeln!(err, "restore {}: {}", term::line(&restore_id), term::line(&status)).map_err(io)?;
            last = status.clone();
        }
        if restore_finished(&status) {
            print_restore(args, &r, out).map_err(io)?;
            return Ok(if status == "failed" { exit::RUNTIME } else { exit::OK });
        }
        if std::time::Instant::now() >= deadline {
            writeln!(
                out,
                "restore {} is still {status}; check later with zarpa db restore status",
                term::line(&restore_id)
            )
            .map_err(io)?;
            return Ok(exit::OK);
        }
        std::thread::sleep(args.wait.interval);
    }
}

/// One restore: state, source, the pause and the report.
fn print_restore(args: &DbArgs, r: &Value, out: &mut dyn Write) -> std::io::Result<()> {
    if args.json {
        return writeln!(out, "{}", json!({"restore": r}));
    }
    let source = match (
        r.pointer("/source/snapshotId").and_then(Value::as_str),
        r.pointer("/source/targetTime").and_then(Value::as_str),
    ) {
        (Some(id), _) => format!("snapshot {id}"),
        (_, Some(t)) => format!("the moment {t}"),
        _ => "unknown".into(),
    };
    writeln!(out, "restore {}: {} (from {})", term::line(s(r, "id")), term::line(s(r, "status")), term::line(&source))?;
    if let Some(p) = r.get("pauseSeconds").and_then(Value::as_f64) {
        writeln!(out, "  paused the project for {p:.1} s")?;
    }
    if let Some(e) = r.get("error").and_then(Value::as_str) {
        writeln!(out, "  error: {}", term::line(e))?;
    }
    for c in r.pointer("/report/collections").and_then(Value::as_array).into_iter().flatten() {
        writeln!(
            out,
            "  {}: {} → {} documents",
            term::line(s(c, "id")),
            c["before"].as_i64().unwrap_or(0),
            c["after"].as_i64().unwrap_or(0)
        )?;
    }
    if let Some(n) = r.pointer("/report/filesMissing").and_then(Value::as_i64).filter(|n| *n > 0) {
        writeln!(out, "  {n} file(s) whose objects are gone (they answer 404)")?;
    }
    if s(r, "status") == "done" {
        writeln!(out, "  undo within 7 days: zarpa db restore undo {}", term::line(s(r, "id")))?;
    }
    Ok(())
}
