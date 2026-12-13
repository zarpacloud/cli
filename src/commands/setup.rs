//! `zarpa setup [--claude …] [--all] [--yes] [--dry-run] [--json]
//! [--relogin] [--link | --no-link] [--allow-root]`: one command that
//! leaves a developer connected.
//!
//! 1. Login: a valid saved login is shown (organization, scopes, expiry)
//!    and kept; otherwise (or with `--relogin`) the browser login of
//!    `zarpa login` runs, with its default scopes. Setup never asks for more.
//! 2. Agents: the coding agents on this computer (their command on `PATH`
//!    or their folder in the home directory) or the ones named by flags.
//! 3. For each: the skills and project MCP entries of `zarpa agents install`
//!    (same plan, same safe writer, same backups) and, for Claude Code and
//!    Codex, the server registered with their own CLI (`claude mcp add
//!    --scope user`, `codex mcp add`) when that CLI is on `PATH`: fixed
//!    arguments, no shell, a timeout, its output never echoed. Without the
//!    CLI the exact command is printed.
//! 4. Optionally `zarpa link` for an app folder that is not linked yet.
//! 5. A summary and a first prompt for the agent.
//!
//! Safety: no token goes into any file or command line (every server runs
//! `npx -y @zarpa/cli mcp`, which reads the OS-stored login); the user-level
//! registrations happen only after a yes (or `--yes`); `--dry-run` writes
//! nothing and runs nothing; root is refused without `--allow-root`; a
//! second run changes nothing.
use super::agents::{label, print_files};
use super::link::{self, LinkArgs};
use super::login::{self, LoginArgs};
use super::{CliEnv, Failure, finish, runtime, trusted_endpoint, usage};
use crate::agents::{self, Action, CLAUDE_MCP_ARGS, CODEX_MCP_ARGS, Client, Plan};
use crate::auth::{Expiry, Meta, store};
use crate::detect::{self, DetectOpts};
use crate::envfile::ProjectFile;
use crate::exit;
use crate::term;
use serde_json::{Value, json};
use std::ffi::OsString;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How long a client's own CLI may take to register the server.
pub const REGISTER_TIMEOUT: Duration = Duration::from_secs(60);

/// The prompt suggested at the end.
pub const FIRST_PROMPT: &str = "Deploy this app to Zarpa and give me the URL.";

/// Where the user-level files and programs are (from the environment in
/// `main`, temporary folders in tests).
#[derive(Debug, Clone, Default)]
pub struct UserDirs {
    /// `HOME` (`USERPROFILE` on Windows).
    pub home: Option<PathBuf>,
    /// `CLAUDE_CONFIG_DIR`: where Claude Code keeps `.claude.json`.
    pub claude_config: Option<PathBuf>,
    /// `CODEX_HOME`: where Codex keeps `config.toml`.
    pub codex_home: Option<PathBuf>,
    /// `PATH`, searched for the clients' commands.
    pub path: Option<OsString>,
}

/// Parsed `zarpa setup` flags.
#[derive(Debug, Clone)]
pub struct SetupArgs {
    /// The folder the project files go into (the current one).
    pub dir: PathBuf,
    /// Named clients; empty means the detected ones.
    pub clients: Vec<Client>,
    pub yes: bool,
    pub dry_run: bool,
    pub json: bool,
    pub relogin: bool,
    /// `Some(true)`: `--link`; `Some(false)`: `--no-link`; `None`: ask.
    pub link: Option<bool>,
    pub allow_root: bool,
    /// The process runs as root (euid 0).
    pub as_root: bool,
    pub endpoint: Option<String>,
    /// Someone can answer questions on the terminal.
    pub interactive: bool,
    pub user: UserDirs,
    /// Limit for each client CLI call.
    pub timeout: Duration,
    /// How a needed login runs (store, browser, poll sleep).
    pub login: LoginArgs,
    pub git: crate::git::Git,
}

impl Default for SetupArgs {
    fn default() -> SetupArgs {
        SetupArgs {
            dir: PathBuf::from("."),
            clients: Vec::new(),
            yes: false,
            dry_run: false,
            json: false,
            relogin: false,
            link: None,
            allow_root: false,
            as_root: false,
            endpoint: None,
            interactive: false,
            user: UserDirs::default(),
            timeout: REGISTER_TIMEOUT,
            login: LoginArgs::default(),
            git: crate::git::Git::default(),
        }
    }
}

/// True when the process runs as root.
pub fn running_as_root() -> bool {
    #[cfg(unix)]
    {
        // SAFETY: geteuid has no preconditions and cannot fail.
        unsafe { libc::geteuid() == 0 }
    }
    #[cfg(not(unix))]
    {
        false
    }
}

pub fn run(args: &SetupArgs, env: CliEnv, input: &mut dyn BufRead, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    finish("setup", setup(args, env, input, out, err), err)
}

/// A client shown by name.
fn name(c: Client) -> &'static str {
    match c {
        Client::Claude => "Claude Code",
        Client::Codex => "Codex",
        Client::Cursor => "Cursor",
        Client::Vscode => "VS Code",
        Client::Zed => "Zed",
        Client::Gemini => "Gemini CLI",
        Client::Antigravity => "Antigravity",
    }
}

/// The absolute path of `program` on `path`. Relative entries and entries
/// inside `project` (a repository can ship a `node_modules/.bin/claude`)
/// are skipped: setup only runs programs installed on the computer.
pub fn find_program(program: &str, path: Option<&OsString>, project: &Path) -> Option<PathBuf> {
    let project = std::fs::canonicalize(project).ok();
    let names: Vec<String> = if cfg!(windows) {
        [".exe", ".cmd", ".bat"].iter().map(|e| format!("{program}{e}")).collect()
    } else {
        vec![program.to_string()]
    };
    for dir in std::env::split_paths(path?) {
        if !dir.is_absolute() {
            continue;
        }
        let real = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if project.as_ref().is_some_and(|p| real.starts_with(p)) {
            continue;
        }
        for n in &names {
            let candidate = dir.join(n);
            if is_executable(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

fn is_executable(p: &Path) -> bool {
    let Ok(m) = std::fs::metadata(p) else { return false };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        m.is_file() && m.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        m.is_file()
    }
}

/// The clients found on this computer, each with why.
pub fn detect_clients(user: &UserDirs, project: &Path) -> Vec<(Client, String)> {
    let home = user.home.as_deref();
    let program = |p: &str| find_program(p, user.path.as_ref(), project).map(|_| format!("{p} on PATH"));
    let folder = |rel: &str| {
        home.filter(|h| h.join(rel).is_dir())
            .map(|_| format!("~/{rel}"))
            .or_else(|| project.join(rel).is_dir().then(|| format!("{rel} in this folder")))
    };
    let mut found = Vec::new();
    for c in Client::ALL {
        let why = match c {
            Client::Claude => program("claude").or_else(|| folder(".claude")),
            Client::Codex => program("codex")
                .or_else(|| user.codex_home.as_ref().filter(|p| p.is_dir()).map(|_| "CODEX_HOME".to_string()))
                .or_else(|| folder(".codex")),
            Client::Cursor => program("cursor").or_else(|| folder(".cursor")),
            Client::Vscode => program("code").or_else(|| folder(".vscode")),
            Client::Zed => program("zed")
                .or_else(|| program("zeditor"))
                .or_else(|| folder(".config/zed"))
                .or_else(|| folder(".zed")),
            Client::Gemini => program("gemini").or_else(|| folder(".gemini")),
            // `agy` is its CLI, `antigravity` the IDE's launcher; the IDE and
            // the CLI keep their state below `~/.gemini/`.
            Client::Antigravity => program("agy")
                .or_else(|| program("antigravity"))
                .or_else(|| folder(".gemini/antigravity"))
                .or_else(|| folder(".gemini/antigravity-cli")),
        };
        if let Some(w) = why {
            found.push((c, w));
        }
    }
    found
}

/// A client whose MCP servers are registered by its own CLI.
#[derive(Debug, Clone)]
pub struct Registration {
    pub client: Client,
    pub program: &'static str,
    pub argv: &'static [&'static str],
    pub status: RegStatus,
}

/// Where a registration stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegStatus {
    /// Its config already has a `zarpa` server: nothing to run.
    Registered,
    /// The CLI is not on `PATH`: the command is printed for the person.
    NotInstalled,
    /// Will run (dry run: would run) this program.
    Pending(PathBuf),
    /// Ran and exited 0.
    Done,
    /// Ran and failed: exit code, or why it could not finish.
    Failed(String),
}

impl Registration {
    pub fn command(&self) -> String {
        format!("{} {}", self.program, self.argv.join(" "))
    }

    fn status_str(&self, dry_run: bool) -> String {
        match &self.status {
            RegStatus::Registered => "already registered".into(),
            RegStatus::NotInstalled => format!("{} is not on PATH: run it yourself", self.program),
            RegStatus::Pending(_) if dry_run => "would run".into(),
            RegStatus::Pending(_) => "to run".into(),
            RegStatus::Done => "registered".into(),
            RegStatus::Failed(why) => format!("failed ({why}): run it yourself"),
        }
    }
}

/// Whether Claude Code's user config already has a `zarpa` server.
fn claude_has_zarpa(user: &UserDirs) -> bool {
    let Some(dir) = user.claude_config.as_ref().or(user.home.as_ref()) else { return false };
    let Ok(bytes) = std::fs::read(dir.join(".claude.json")) else { return false };
    serde_json::from_slice::<Value>(&bytes).is_ok_and(|v| v.get("mcpServers").and_then(|s| s.get("zarpa")).is_some())
}

/// Whether Codex's config already has a `zarpa` server.
fn codex_has_zarpa(user: &UserDirs) -> bool {
    let dir = match (&user.codex_home, &user.home) {
        (Some(c), _) => c.clone(),
        (None, Some(h)) => h.join(".codex"),
        _ => return false,
    };
    let Ok(text) = std::fs::read_to_string(dir.join("config.toml")) else { return false };
    let re = regex::Regex::new(r#"(?m)^\s*\[\s*mcp_servers\s*\.\s*(zarpa|"zarpa")\s*\]"#).expect("static regex");
    re.is_match(&text)
}

/// The registrations for `clients`, read-only.
pub fn registrations(clients: &[Client], user: &UserDirs, project: &Path) -> Vec<Registration> {
    let mut out = Vec::new();
    for c in clients {
        let (program, argv, has): (&str, &'static [&'static str], bool) = match c {
            Client::Claude => ("claude", &CLAUDE_MCP_ARGS, claude_has_zarpa(user)),
            Client::Codex => ("codex", &CODEX_MCP_ARGS, codex_has_zarpa(user)),
            _ => continue,
        };
        let status = if has {
            RegStatus::Registered
        } else {
            match find_program(program, user.path.as_ref(), project) {
                Some(p) => RegStatus::Pending(p),
                None => RegStatus::NotInstalled,
            }
        };
        out.push(Registration { client: *c, program, argv, status });
    }
    out
}

/// Runs `program argv…` without a shell, without stdin, with its output
/// discarded (it may print config holding other servers' keys), from the
/// home folder, killed after `timeout`.
pub fn run_fixed(program: &Path, argv: &[&str], cwd: Option<&Path>, timeout: Duration) -> RegStatus {
    let mut cmd = Command::new(program);
    cmd.args(argv).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return RegStatus::Failed(format!("could not start: {}", e.kind())),
    };
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(s)) if s.success() => return RegStatus::Done,
            Ok(Some(s)) => {
                return RegStatus::Failed(
                    s.code().map_or_else(|| "killed by a signal".into(), |c| format!("exit {c}")),
                );
            }
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return RegStatus::Failed(format!("no answer in {} s", timeout.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return RegStatus::Failed(format!("wait failed: {}", e.kind())),
        }
    }
}

/// The login setup found.
enum LoginState {
    /// `ZARPA_TOKEN` is set: setup does not log in.
    Env,
    Saved(Meta),
    /// No valid saved login (why).
    Needed(&'static str),
}

/// Whether the folder is linked, and whether it looks like an app.
struct LinkState {
    linked: Option<String>,
    app: bool,
}

fn link_state(dir: &Path) -> LinkState {
    match ProjectFile::read(dir) {
        Ok(Some(f)) => LinkState { linked: Some(f.project_id), app: true },
        _ => {
            let app = detect::detect(dir, DetectOpts::default()).is_ok_and(|d| d.refusal.is_none() && d.plan.is_some());
            LinkState { linked: None, app }
        }
    }
}

fn ask(question: &str, default_yes: bool, input: &mut dyn BufRead, err: &mut dyn Write) -> bool {
    let _ = write!(err, "{question} {} ", if default_yes { "[Y/n]" } else { "[y/N]" });
    let _ = err.flush();
    let mut line = String::new();
    if input.read_line(&mut line).is_err() {
        return false;
    }
    match line.trim() {
        "" => default_yes,
        a => matches!(a, "y" | "Y" | "yes" | "Yes"),
    }
}

fn login_json(state: &LoginState) -> Value {
    match state {
        LoginState::Env => json!({"status": "env"}),
        LoginState::Saved(m) => json!({
            "status": "saved", "org": {"id": m.org_id, "name": m.org_name}, "tokenId": m.token_id,
            "scopes": m.scopes, "projectIds": m.project_ids, "expiresAt": m.expires_at,
        }),
        LoginState::Needed(why) => json!({"status": "needed", "reason": why}),
    }
}

fn files_json(plan: &Plan) -> Vec<Value> {
    plan.changes.iter().map(|c| json!({"path": c.path.display().to_string(), "action": label(&c.action)})).collect()
}

fn setup(
    args: &SetupArgs,
    mut env: CliEnv,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<i32, Failure> {
    let io = |e: std::io::Error| runtime(e);
    if args.as_root && !args.allow_root {
        return Err(usage(
            "running as root: the configs it writes would belong to root. Run it as yourself, or pass --allow-root",
        ));
    }
    let dir = &args.dir;
    if !dir.is_dir() {
        return Err(usage(format!("{} is not a folder", term::line(&dir.display().to_string()))));
    }

    // What is there, read-only.
    let endpoint = trusted_endpoint(args.endpoint.as_deref(), &env)?.endpoint;
    let state = if args.relogin {
        LoginState::Needed("--relogin")
    } else if env.token.is_ok() && env.token_endpoint.is_none() {
        LoginState::Env
    } else {
        match env.config_dir.as_deref().map(|d| store::get(d, &endpoint)) {
            Some(Ok(Some((_, m)))) if m.expiry(time::OffsetDateTime::now_utc()) != Expiry::Expired => {
                LoginState::Saved(m)
            }
            Some(Ok(Some(_))) => LoginState::Needed("the saved login expired"),
            _ => LoginState::Needed("not logged in"),
        }
    };
    let detected = detect_clients(&args.user, dir);
    let mut clients: Vec<Client> = if !args.clients.is_empty() {
        args.clients.clone()
    } else if !detected.is_empty() {
        detected.iter().map(|(c, _)| *c).collect()
    } else {
        Client::defaults(dir)
    };
    clients.sort();
    clients.dedup();
    let plan = agents::plan(dir, &clients).map_err(usage)?;
    agents::check_links(dir, &plan).map_err(usage)?;
    #[cfg(unix)]
    agents::check_owners(dir, &plan, agents::current_uid()).map_err(usage)?;
    let mut regs = registrations(&clients, &args.user, dir);
    let links = link_state(dir);
    let writes = plan.writes().count();
    let to_run = regs.iter().filter(|r| matches!(r.status, RegStatus::Pending(_))).count();
    let link_plan = match (args.link, &links.linked) {
        (_, Some(_)) => "linked",
        (Some(true), None) => "link",
        (Some(false), None) => "skip",
        (None, None) if !links.app => "skip",
        (None, None) if args.interactive && !args.yes => "ask",
        (None, None) => "skip",
    };

    if args.dry_run {
        if args.json {
            let mcp: Vec<Value> = regs
                .iter()
                .map(|r| {
                    let argv: Vec<&str> = std::iter::once(r.program).chain(r.argv.iter().copied()).collect();
                    json!({"client": r.client.as_str(), "argv": argv, "status": r.status_str(true)})
                })
                .collect();
            let v = json!({
                "dryRun": true,
                "written": false,
                "endpoint": endpoint.base(),
                "login": login_json(&state),
                "detected": detected.iter().map(|(c, w)| json!({"client": c.as_str(), "why": w})).collect::<Vec<_>>(),
                "clients": clients.iter().map(|c| c.as_str()).collect::<Vec<_>>(),
                "files": files_json(&plan),
                "mcp": mcp,
                "link": {"linked": links.linked, "app": links.app, "plan": link_plan},
            });
            writeln!(out, "{v}").map_err(io)?;
        } else {
            print_login(&state, &endpoint, out).map_err(io)?;
            print_plan(&detected, &clients, &plan, &regs, dir, true, out).map_err(io)?;
            if links.linked.is_none() && (links.app || args.link == Some(true)) && args.link != Some(false) {
                writeln!(out, "Link: this folder looks like an app; setup would offer zarpa link.").map_err(io)?;
            }
            writeln!(out, "Dry run: nothing was written, nothing was run.").map_err(io)?;
        }
        return Ok(exit::OK);
    }

    // Nothing can be asked: refuse before the login rather than after it.
    if (writes > 0 || to_run > 0) && !args.yes && !args.interactive {
        return Err(usage(format!(
            "{writes} file(s) to write and {to_run} command(s) to run, none done: pass --yes (or run it in a \
             terminal and answer y); --dry-run --json shows the plan"
        )));
    }

    // 1. Login.
    if let LoginState::Needed(why) = &state {
        if !args.json {
            writeln!(out, "Login: {why}; starting a browser login.").map_err(io)?;
        }
        let la = LoginArgs { endpoint: args.endpoint.clone(), json: args.json, dir: dir.clone(), ..args.login.clone() };
        let code = login::run(&la, env.duplicate(), out, err);
        if code != exit::OK {
            return Ok(code);
        }
        // Later steps (link) use the login just saved, unless ZARPA_TOKEN
        // is set (it always comes first).
        let env_var = env.token.is_ok() && env.token_endpoint.is_none();
        if !env_var
            && let Some(cfg) = env.config_dir.clone()
            && let Ok(Some((t, _))) = store::get(&cfg, &endpoint)
        {
            env.token = Ok(t);
            env.token_endpoint = Some(endpoint.base().to_string());
        }
    } else if !args.json {
        print_login(&state, &endpoint, out).map_err(io)?;
    }

    // 2. The plan, and consent for it.
    if !args.json {
        print_plan(&detected, &clients, &plan, &regs, dir, false, out).map_err(io)?;
    }
    let mut written = false;
    if writes > 0 || to_run > 0 {
        let consent = args.yes || {
            let user_level = if to_run > 0 { " and register the zarpa MCP server in your user config" } else { "" };
            let names: Vec<_> = clients.iter().map(|c| name(*c)).collect();
            ask(
                &format!("Set up Zarpa for {}: write {writes} file(s) here{user_level}?", names.join(", ")),
                true,
                input,
                err,
            )
        };
        if !consent {
            writeln!(out, "Nothing changed.").map_err(io)?;
            return Ok(exit::OK);
        }
        // 3. Project files, then the user-level registrations.
        if writes > 0 {
            let backups = agents::apply(dir, &plan).map_err(runtime)?;
            written = true;
            if !args.json {
                writeln!(out, "Wrote {writes} file(s).").map_err(io)?;
                if !backups.is_empty() {
                    writeln!(
                        out,
                        "{} backup(s) of the files changed are in {}/ (git ignores that folder)",
                        backups.len(),
                        agents::BACKUP_DIR
                    )
                    .map_err(io)?;
                }
            }
        }
        let cwd = args.user.home.as_deref().filter(|h| h.is_dir());
        for r in regs.iter_mut() {
            if let RegStatus::Pending(p) = &r.status {
                r.status = run_fixed(p, r.argv, cwd, args.timeout);
                if !args.json {
                    writeln!(out, "  {}: {} ({})", name(r.client), r.status_str(false), r.command()).map_err(io)?;
                }
            }
        }
    } else if !args.json {
        writeln!(out, "Everything is already set up: nothing to change.").map_err(io)?;
    }

    // 4. Link.
    let mut link_code = None;
    let do_link = match link_plan {
        "link" => true,
        "ask" => ask("This folder looks like an app. Link it to a Zarpa project now (zarpa link)?", false, input, err),
        _ => false,
    };
    if do_link {
        let la = LinkArgs {
            dir: dir.clone(),
            yes: args.yes,
            json: args.json,
            endpoint: args.endpoint.clone(),
            interactive: args.interactive,
            login: args.login.clone(),
            git: args.git.clone(),
            ..LinkArgs::default()
        };
        link_code = Some(link::run(&la, env, out, err));
    }
    let linked = links.linked.is_some() || link_code == Some(exit::OK);

    // 5. Summary.
    let failed: Vec<&Registration> = regs.iter().filter(|r| matches!(r.status, RegStatus::Failed(_))).collect();
    let manual: Vec<&Registration> =
        regs.iter().filter(|r| matches!(r.status, RegStatus::NotInstalled | RegStatus::Failed(_))).collect();
    let kept: Vec<String> = plan
        .changes
        .iter()
        .filter_map(|c| match &c.action {
            Action::Kept(why) => Some(why.clone()),
            _ => None,
        })
        .collect();
    if args.json {
        let mcp: Vec<Value> = regs
            .iter()
            .map(|r| json!({"client": r.client.as_str(), "command": r.command(), "status": r.status_str(false)}))
            .collect();
        let v = json!({
            "ok": failed.is_empty() && link_code.is_none_or(|c| c == exit::OK),
            "endpoint": endpoint.base(),
            "clients": clients.iter().map(|c| c.as_str()).collect::<Vec<_>>(),
            "files": files_json(&plan),
            "written": written,
            "mcp": mcp,
            "kept": kept,
            "linked": linked,
            "firstPrompt": FIRST_PROMPT,
        });
        writeln!(out, "{v}").map_err(io)?;
    } else {
        let names: Vec<_> = clients.iter().map(|c| name(*c)).collect();
        writeln!(out).map_err(io)?;
        writeln!(out, "Zarpa is set up for {}.", names.join(", ")).map_err(io)?;
        for r in &manual {
            writeln!(out, "  Run this to give {} the Zarpa MCP server: {}", name(r.client), r.command()).map_err(io)?;
        }
        if !linked && links.app {
            writeln!(out, "  Link this folder to a project when you are ready: zarpa link").map_err(io)?;
        }
        writeln!(out, "Restart your agent so it loads the zarpa server, then ask it:").map_err(io)?;
        writeln!(out, "  \"{FIRST_PROMPT}\"").map_err(io)?;
    }
    if let Some(c) = link_code.filter(|c| *c != exit::OK) {
        return Ok(c);
    }
    Ok(if failed.is_empty() { exit::OK } else { exit::RUNTIME })
}

fn print_login(state: &LoginState, endpoint: &crate::endpoint::Endpoint, out: &mut dyn Write) -> std::io::Result<()> {
    match state {
        LoginState::Env => writeln!(out, "Login: ZARPA_TOKEN is set in this shell; setup uses it and does not log in."),
        LoginState::Saved(m) => {
            let org = m
                .org_name
                .as_deref()
                .map_or_else(|| term::line(&m.org_id), |n| format!("{} ({})", term::line(n), term::line(&m.org_id)));
            writeln!(
                out,
                "Login: {org} on {endpoint} · scopes {} · expires {} (--relogin for a new one)",
                m.scopes.iter().map(|s| term::line(s)).collect::<Vec<_>>().join(", "),
                term::line(&m.expires_at)
            )
        }
        LoginState::Needed(why) => {
            writeln!(out, "Login: {why}; setup would start a browser login (scopes read, write, doctor, deploy).")
        }
    }
}

fn print_plan(
    detected: &[(Client, String)],
    clients: &[Client],
    plan: &Plan,
    regs: &[Registration],
    dir: &Path,
    dry_run: bool,
    out: &mut dyn Write,
) -> std::io::Result<()> {
    if detected.is_empty() {
        writeln!(out, "Agents: none found on this computer.")?;
    } else {
        let found: Vec<String> = detected.iter().map(|(c, w)| format!("{} ({})", name(*c), term::line(w))).collect();
        writeln!(out, "Agents found: {}", found.join(", "))?;
    }
    let names: Vec<_> = clients.iter().map(|c| c.as_str()).collect();
    writeln!(out, "Plan for {} in {}:", names.join(", "), term::line(&dir.display().to_string()))?;
    print_files(plan, out)?;
    for r in regs {
        writeln!(out, "  {} MCP (user config): {}: {}", name(r.client), r.command(), r.status_str(dry_run))?;
    }
    Ok(())
}
