//! `zarpa agents install`: the Zarpa skills, the AGENTS.md block, the
//! Cursor rule and the MCP entries for coding agents, in a project folder
//! (see `crate::agents` for what is written and the safety rules). It shows
//! the plan and asks first; `--yes` for scripts, `--dry-run` writes nothing.
use super::{Failure, finish, runtime, usage};
use crate::agents::{self, Action, Client};
use crate::exit;
use crate::term;
use serde_json::json;
use std::io::{BufRead, Write};
use std::path::PathBuf;

/// Parsed flags.
#[derive(Debug, Clone)]
pub struct AgentsArgs {
    /// Named clients; empty means [`Client::defaults`].
    pub clients: Vec<Client>,
    pub dir: PathBuf,
    pub yes: bool,
    pub dry_run: bool,
    pub json: bool,
    /// Someone can answer the question on the terminal.
    pub interactive: bool,
}

pub fn run(args: &AgentsArgs, input: &mut dyn BufRead, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let result = install(args, input, out, err);
    finish("agents install", result, err)
}

pub(crate) fn label(a: &Action) -> String {
    match a {
        Action::Create => "create".into(),
        Action::Update { backup: Some(b) } => format!("update (backup {})", b.display()),
        Action::Update { backup: None } => "update".into(),
        Action::Unchanged => "unchanged".into(),
        Action::Kept(why) => format!("kept: {why}"),
    }
}

fn install(
    args: &AgentsArgs,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<i32, Failure> {
    let dir = &args.dir;
    if !dir.is_dir() {
        return Err(usage(format!("{} is not a folder", term::line(&dir.display().to_string()))));
    }
    let mut clients = if args.clients.is_empty() { Client::defaults(dir) } else { args.clients.clone() };
    clients.sort();
    clients.dedup();
    let plan = agents::plan(dir, &clients).map_err(usage)?;
    agents::check_links(dir, &plan).map_err(usage)?;
    let io = |e: std::io::Error| runtime(e);
    let writes = plan.writes().count();
    if args.json && (args.dry_run || writes == 0) {
        let files: Vec<_> = plan
            .changes
            .iter()
            .map(|c| json!({"path": c.path.display().to_string(), "action": label(&c.action)}))
            .collect();
        let names: Vec<_> = clients.iter().map(|c| c.as_str()).collect();
        writeln!(out, "{}", json!({"clients": names, "files": files, "run": plan.commands, "written": false}))
            .map_err(io)?;
        return Ok(exit::OK);
    }
    if !args.json {
        let names: Vec<_> = clients.iter().map(|c| c.as_str()).collect();
        writeln!(out, "zarpa agents install for {} in {}", names.join(", "), term::line(&dir.display().to_string()))
            .map_err(io)?;
        print_files(&plan, out).map_err(io)?;
    }
    if writes == 0 {
        if !args.json {
            writeln!(out, "nothing to change").map_err(io)?;
            print_commands(&plan.commands, out)?;
        }
        return Ok(exit::OK);
    }
    if args.dry_run {
        writeln!(out, "dry run: nothing written").map_err(io)?;
        return Ok(exit::OK);
    }
    if !args.yes {
        if !args.interactive {
            return Err(usage(format!(
                "{writes} file(s) to write and none written: pass --yes (or run it in a terminal and answer y)"
            )));
        }
        let _ = write!(err, "Write these {writes} file(s)? [y/N] ");
        let _ = err.flush();
        let mut line = String::new();
        if input.read_line(&mut line).is_err() || !matches!(line.trim(), "y" | "Y" | "yes") {
            writeln!(out, "nothing written").map_err(io)?;
            return Ok(exit::OK);
        }
    }
    let backups = agents::apply(dir, &plan).map_err(runtime)?;
    if args.json {
        let files: Vec<_> = plan
            .changes
            .iter()
            .map(|c| json!({"path": c.path.display().to_string(), "action": label(&c.action)}))
            .collect();
        writeln!(out, "{}", json!({"files": files, "run": plan.commands, "written": true})).map_err(io)?;
        return Ok(exit::OK);
    }
    writeln!(out, "wrote {writes} file(s)").map_err(io)?;
    if !backups.is_empty() {
        // Named so the person knows where the old copies are (git ignores them).
        writeln!(
            out,
            "{} backup(s) of the files changed are in {}/ (git ignores that folder; delete it when you are happy)",
            backups.len(),
            crate::agents::BACKUP_DIR
        )
        .map_err(io)?;
    }
    print_commands(&plan.commands, out)?;
    Ok(exit::OK)
}

fn print_commands(commands: &[String], out: &mut dyn Write) -> Result<(), Failure> {
    for c in commands {
        writeln!(out, "run this to give Codex the Zarpa MCP server: {c}").map_err(runtime)?;
    }
    Ok(())
}

/// The plan, one line per file and one per folder of skill files.
pub(crate) fn print_files(plan: &agents::Plan, out: &mut dyn Write) -> std::io::Result<()> {
    let mut skills: std::collections::BTreeMap<String, (usize, usize)> = Default::default();
    for c in &plan.changes {
        let p = c.path.display().to_string();
        if let Some(root) = [".claude/skills/", ".agents/skills/"].iter().find(|r| p.starts_with(**r)) {
            let e = skills.entry(root.trim_end_matches('/').to_string()).or_default();
            e.0 += 1;
            if matches!(c.action, Action::Create | Action::Update { .. }) {
                e.1 += 1;
            }
            if let Action::Update { backup: Some(_) } = c.action {
                writeln!(out, "  {}: {}", term::line(&p), term::line(&label(&c.action)))?;
            }
            continue;
        }
        writeln!(out, "  {}: {}", term::line(&p), term::line(&label(&c.action)))?;
    }
    for (root, (n, w)) in &skills {
        writeln!(out, "  {root}/zarpa*: {n} skill files, {w} to write")?;
    }
    Ok(())
}
