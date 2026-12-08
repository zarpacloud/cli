//! `zarpa schema diff` and `zarpa schema prune`.
//!
//! `diff` compares the project with `zarpa.json`: what is missing (`zarpa
//! deploy --schema` adds it), what differs in a way only a destructive
//! change could fix (a type, size, `required` or `array` change), and what
//! the project has that `zarpa.json` lacks. It exits 1 when anything
//! differs, so CI can use it.
//!
//! `prune` removes what `zarpa.json` lacks (indexes, attributes,
//! collections, buckets), one delete per item, after `--yes` or a `y` at
//! the prompt. With an agent token every removal becomes an approval the
//! owner or an admin decides in the console (and a snapshot is taken first
//! when it runs); the ids are printed. A changed type is never changed in
//! place: the way is a new attribute, a backfill, then a prune of the old.
use super::{CliEnv, Failure, finish, project_target, read_manifest, runtime, runtime_chain, usage, vouch_explicit};
use crate::apply::{self, Op};
use crate::console::{ConsoleApi, seg};
use crate::exit;
use crate::manifest::Mode;
use crate::project::{KeySource, ProjectApi};
use crate::term;
use serde_json::json;
use std::io::{BufRead, Write};
use std::path::PathBuf;

/// What the command does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemaAction {
    Diff,
    Prune,
}

/// Parsed flags.
#[derive(Debug, Clone)]
pub struct SchemaArgs {
    pub action: SchemaAction,
    pub dir: PathBuf,
    pub project: Option<String>,
    pub endpoint: Option<String>,
    pub json: bool,
    /// `prune`: remove without asking.
    pub yes: bool,
    /// `prune`: also remove collections or buckets when zarpa.json declares
    /// none of that kind (otherwise those kinds are left alone).
    pub all_undeclared: bool,
    /// stdin is a terminal (`prune` asks).
    pub interactive: bool,
}

/// How a type change is done without losing data.
pub const CHANGE_GUIDANCE: &str = "never changed in place: add a new attribute, copy the data into it, point the app at it, \
                                   then remove the old one with zarpa schema prune";

pub fn run(args: &SchemaArgs, env: CliEnv, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let result = schema(args, env, out, err);
    finish("schema", result, err)
}

/// One removal `prune` makes, in order: indexes, attributes, collections,
/// buckets (an attribute an index uses goes after the index).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removal {
    /// As `diff` names it (`collections/notes/attributes/old`).
    pub target: String,
    /// The engine route below `/v1`.
    pub path: String,
}

/// The removals for the `untouched` items of a plan.
pub fn removals(untouched: &[String], database: &str) -> Result<Vec<Removal>, String> {
    let db = seg(database).map_err(|e| e.to_string())?;
    let s = |x: &str| seg(x).map_err(|e| e.to_string());
    let mut out: Vec<(u8, Removal)> = Vec::new();
    for u in untouched {
        let parts: Vec<&str> = u.split('/').collect();
        let (rank, path) = match parts.as_slice() {
            ["collections", c, "indexes", k] => (0, format!("/databases/{db}/collections/{}/indexes/{}", s(c)?, s(k)?)),
            ["collections", c, "attributes", k] => {
                (1, format!("/databases/{db}/collections/{}/attributes/{}", s(c)?, s(k)?))
            }
            ["collections", c] => (2, format!("/databases/{db}/collections/{}", s(c)?)),
            ["buckets", b] => (3, format!("/storage/buckets/{}", s(b)?)),
            _ => continue,
        };
        out.push((rank, Removal { target: u.clone(), path }));
    }
    out.sort_by_key(|(r, _)| *r);
    Ok(out.into_iter().map(|(_, r)| r).collect())
}

fn schema(args: &SchemaArgs, env: CliEnv, out: &mut dyn Write, err: &mut dyn Write) -> Result<i32, Failure> {
    let m = read_manifest(&args.dir.join("zarpa.json"), Mode::Project)?;
    let target = project_target(&args.dir, args.endpoint.as_deref(), args.project.as_deref(), &env)?;
    let token = env.token_for(&target.endpoint).map_err(|e| usage(format!("{e:#}")))?;
    let console = ConsoleApi::new(target.endpoint.clone(), token);
    vouch_explicit(&console, &target, &args.dir, env.config_dir.as_deref(), out, err)?;
    let project = target.project.clone();
    let api = ProjectApi::new(target.endpoint.clone(), project.clone(), KeySource::Session(console, project.clone()));
    let remote = apply::snapshot(&api, &m).map_err(|e| runtime_chain(&e))?;
    let plan = apply::plan(&m, &remote);
    let io = |e: std::io::Error| runtime(e);
    let creates: Vec<String> = plan
        .ops
        .iter()
        .filter(|o| !matches!(o, Op::UpdateCollection(_) | Op::UpdateBucket(_)))
        .map(|o| o.to_string())
        .collect();
    let updates: Vec<String> = plan
        .ops
        .iter()
        .filter(|o| matches!(o, Op::UpdateCollection(_) | Op::UpdateBucket(_)))
        .map(|o| o.to_string())
        .collect();
    match args.action {
        SchemaAction::Diff => {
            let drift = !(plan.ops.is_empty() && plan.conflicts.is_empty() && plan.untouched.is_empty());
            if args.json {
                let changed: Vec<_> =
                    plan.conflicts.iter().map(|c| json!({"target": c.target, "reason": c.reason})).collect();
                let v = json!({"project": project, "missing": creates, "updates": updates, "changed": changed,
                    "extra": plan.untouched, "drift": drift});
                writeln!(out, "{v}").map_err(io)?;
            } else {
                writeln!(out, "schema of project {} against zarpa.json:", term::line(&project)).map_err(io)?;
                for c in &creates {
                    writeln!(out, "  + {} (zarpa deploy --schema adds it)", term::line(c)).map_err(io)?;
                }
                for u in &updates {
                    writeln!(out, "  ~ {} (zarpa deploy --schema applies it)", term::line(u)).map_err(io)?;
                }
                for c in &plan.conflicts {
                    writeln!(out, "  ! {}: {} ({CHANGE_GUIDANCE})", term::line(&c.target), term::line(&c.reason))
                        .map_err(io)?;
                }
                for u in &plan.untouched {
                    writeln!(out, "  - {} (only in the project; zarpa schema prune removes it)", term::line(u))
                        .map_err(io)?;
                }
                if !drift {
                    writeln!(out, "  in sync").map_err(io)?;
                }
            }
            Ok(if drift { exit::RUNTIME } else { exit::OK })
        }
        SchemaAction::Prune => {
            // Only kinds zarpa.json manages: a file that declares no
            // collections (a site-only project) never prunes the database,
            // one without buckets never prunes storage.
            let manages = |u: &str| {
                args.all_undeclared
                    || (u.starts_with("collections/") && !m.collections.is_empty())
                    || (u.starts_with("buckets/") && !m.buckets.is_empty())
            };
            let (managed, unmanaged): (Vec<String>, Vec<String>) =
                plan.untouched.iter().cloned().partition(|u| manages(u));
            if managed.is_empty() && !unmanaged.is_empty() {
                return Err(usage(format!(
                    "zarpa.json declares no {}, so prune leaves the project's {} alone ({} item(s)). Declare them in \
                     zarpa.json, or pass --all-undeclared to remove every one it lacks",
                    kinds(&unmanaged),
                    kinds(&unmanaged),
                    unmanaged.len()
                )));
            }
            for u in &unmanaged {
                writeln!(err, "left alone (zarpa.json manages none of its kind): {}", term::line(u)).map_err(io)?;
            }
            let list = removals(&managed, &m.database.id).map_err(runtime)?;
            for c in &plan.conflicts {
                writeln!(err, "{}: {} ({CHANGE_GUIDANCE})", term::line(&c.target), term::line(&c.reason))
                    .map_err(io)?;
            }
            if list.is_empty() {
                if args.json {
                    writeln!(out, "{}", json!({"removals": []})).map_err(io)?;
                } else {
                    writeln!(out, "nothing to prune: the project has nothing zarpa.json lacks").map_err(io)?;
                }
                return Ok(exit::OK);
            }
            if !args.json {
                writeln!(out, "to remove from project {} (data in them is deleted):", term::line(&project))
                    .map_err(io)?;
                for r in &list {
                    writeln!(out, "  - {}", term::line(&r.target)).map_err(io)?;
                }
            }
            let consent = args.yes || (args.interactive && confirm(err));
            if !consent {
                return Err(usage(format!(
                    "{} removal(s) listed and none made: pass --yes (or answer y) to remove them",
                    list.len()
                )));
            }
            let mut results = Vec::new();
            for r in &list {
                let answer = api.delete_answer(&r.path).map_err(|e| super::hosting::engine(&r.target, &e))?;
                let approval = answer.as_ref().and_then(crate::vars::approval_of);
                if !args.json {
                    let line = match &approval {
                        Some(id) => format!("{}: waits for an owner or admin to approve it (approval {id})", r.target),
                        None => format!("{}: removed", r.target),
                    };
                    writeln!(out, "{}", term::line(&line)).map_err(io)?;
                }
                results.push(
                    json!({"target": r.target, "status": if approval.is_some() { "approval" } else { "removed" },
                    "approvalId": approval}),
                );
            }
            if args.json {
                writeln!(out, "{}", json!({"removals": results})).map_err(io)?;
            }
            Ok(exit::OK)
        }
    }
}

/// "collections and buckets", "collections" or "buckets" for `items`.
fn kinds(items: &[String]) -> &'static str {
    let c = items.iter().any(|u| u.starts_with("collections/"));
    let b = items.iter().any(|u| u.starts_with("buckets/"));
    match (c, b) {
        (true, true) => "collections and buckets",
        (true, false) => "collections",
        _ => "buckets",
    }
}

fn confirm(err: &mut dyn Write) -> bool {
    let _ = write!(err, "Remove them? [y/N] ");
    let _ = err.flush();
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).is_ok() && matches!(line.trim(), "y" | "Y" | "yes")
}
