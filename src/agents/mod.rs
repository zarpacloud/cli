//! What `zarpa agents install` writes into a project folder so coding
//! agents know Zarpa: the Zarpa skills, the AGENTS.md (or GEMINI.md) block,
//! the Cursor rule and the MCP entry of each client's project config
//! (Google Antigravity reads the same `.agents/skills`, the AGENTS.md block
//! and its workspace `.agents/mcp_config.json`).
//!
//! The skill files are embedded from the knowledge repository's build
//! (`files/`, copied by its `vendor-into.mjs cli`), with a `PIN` of their
//! SHA-256 sums, so the installed skills match the CLI that writes them.
//!
//! Rules, in order of importance:
//! - Nothing holds a token or key: MCP entries run `npx -y @zarpa/cli mcp`,
//!   which reads the CLI's own login.
//! - Nothing outside the folder is touched, and nothing is written through
//!   a symbolic link: a link anywhere on a target's path refuses the whole
//!   install before any write.
//! - A person's file is never overwritten without a backup, kept under
//!   `.zarpa/backups/<path>` (that folder ignores itself for git, so a
//!   backup of a config holding another server's key is never committed),
//!   with the original's mode. Files are written through a temp file opened
//!   with `O_EXCL | O_NOFOLLOW` (a link planted at the temp name is removed,
//!   never followed); a rewritten file keeps its mode, a new MCP config is
//!   0600. AGENTS.md and GEMINI.md change only between
//!   the `<!-- zarpa:start -->` and `<!-- zarpa:end -->` markers. A JSON
//!   config only gains the `zarpa` entry; one that already has a `zarpa`
//!   entry is kept as it is, and one that is not plain JSON (comments) is
//!   left alone with the snippet to add by hand.
//! - Only the current user's own files are edited: a file owned by
//!   another account refuses the whole install before any write.
//! - Running it again changes nothing (each file is compared first). A
//!   skill file the CLI wrote before and nobody edited (its sum is in the
//!   folder's `.zarpa-pin`) is replaced without a backup.
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

include!(concat!(env!("OUT_DIR"), "/agents_files.rs"));

/// The embedded files: path inside `files/` and bytes, in `PIN` order.
pub fn embedded() -> &'static [(&'static str, &'static [u8])] {
    FILES
}

/// The `PIN` the knowledge build wrote: `<sha256>  <path>` per file.
pub const PIN: &str = include_str!("files/PIN");

/// Markers around the Zarpa block in AGENTS.md and GEMINI.md.
pub const START: &str = "<!-- zarpa:start -->";
pub const END: &str = "<!-- zarpa:end -->";
/// Folder of the backups made before a person's file is changed.
pub const BACKUP_DIR: &str = ".zarpa/backups";
/// Sums of the skill files this CLI wrote, per skills folder.
pub const SKILLS_PIN: &str = ".zarpa-pin";
/// Antigravity's workspace MCP config (`mcpServers`, read by its IDE, App
/// and CLI next to the global `~/.gemini/config/mcp_config.json`).
pub const ANTIGRAVITY_MCP: &str = ".agents/mcp_config.json";
/// The MCP server every client runs: the CLI's local bridge, no token.
pub const MCP_COMMAND: &str = "npx";
pub const MCP_ARGS: [&str; 3] = ["-y", "@zarpa/cli", "mcp"];
/// Printed for Codex, whose MCP servers live in the user's own config.
pub const CODEX_MCP_ADD: &str = "codex mcp add zarpa -- npx -y @zarpa/cli mcp";
/// `zarpa setup`'s fixed arguments for Codex's own CLI (no token, no
/// string from anywhere else): the same server as [`CODEX_MCP_ADD`].
pub const CODEX_MCP_ARGS: [&str; 8] = ["mcp", "add", "zarpa", "--", MCP_COMMAND, MCP_ARGS[0], MCP_ARGS[1], MCP_ARGS[2]];
/// `zarpa setup`'s fixed arguments for Claude Code's own CLI: the server
/// for every folder (user scope), next to the project's `.mcp.json`.
pub const CLAUDE_MCP_ARGS: [&str; 10] =
    ["mcp", "add", "--scope", "user", "zarpa", "--", MCP_COMMAND, MCP_ARGS[0], MCP_ARGS[1], MCP_ARGS[2]];

/// A coding agent the install writes for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Client {
    Claude,
    Codex,
    Cursor,
    Vscode,
    Zed,
    Gemini,
    /// Google Antigravity (IDE, App and `agy` CLI).
    Antigravity,
}

impl Client {
    pub const ALL: [Client; 7] = [
        Client::Claude,
        Client::Codex,
        Client::Cursor,
        Client::Vscode,
        Client::Zed,
        Client::Gemini,
        Client::Antigravity,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Client::Claude => "claude",
            Client::Codex => "codex",
            Client::Cursor => "cursor",
            Client::Vscode => "vscode",
            Client::Zed => "zed",
            Client::Gemini => "gemini",
            Client::Antigravity => "antigravity",
        }
    }

    /// The clients of a folder when none is named: Claude Code, Codex and
    /// Cursor always, VS Code, Zed and Gemini CLI when their folder exists,
    /// Antigravity when its workspace MCP config (`.agents/mcp_config.json`)
    /// or its legacy `.agent/` folder exists (`.agents/` alone is shared
    /// with Codex and Cursor, so it says nothing).
    pub fn defaults(dir: &Path) -> Vec<Client> {
        let mut out = vec![Client::Claude, Client::Codex, Client::Cursor];
        for (c, folder) in [(Client::Vscode, ".vscode"), (Client::Zed, ".zed"), (Client::Gemini, ".gemini")] {
            if dir.join(folder).is_dir() {
                out.push(c);
            }
        }
        if dir.join(ANTIGRAVITY_MCP).is_file() || dir.join(".agent").is_dir() {
            out.push(Client::Antigravity);
        }
        out
    }
}

/// What happens to one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Create,
    /// Replaced; `backup` names the copy of the old content, when one is made.
    Update {
        backup: Option<PathBuf>,
    },
    Unchanged,
    /// Left as it is, with the reason (and what to do by hand).
    Kept(String),
}

/// One file of the plan, relative to the folder.
#[derive(Debug, Clone)]
pub struct Change {
    pub path: PathBuf,
    pub action: Action,
    pub content: Vec<u8>,
    /// An MCP config (may hold other servers' keys): created 0600.
    pub private: bool,
}

/// Everything an install would do, computed without writing.
#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub changes: Vec<Change>,
    /// Commands the person runs (Codex's MCP server).
    pub commands: Vec<String>,
}

impl Plan {
    /// Files that would be created or updated.
    pub fn writes(&self) -> impl Iterator<Item = &Change> {
        self.changes.iter().filter(|c| matches!(c.action, Action::Create | Action::Update { .. }))
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn file(path: &str) -> &'static [u8] {
    FILES.iter().find(|(p, _)| *p == path).map(|(_, b)| *b).unwrap_or_default()
}

/// The Zarpa block (with its markers), from the embedded AGENTS.md block.
pub fn block() -> String {
    String::from_utf8_lossy(file("agents-md.md")).trim_end().to_string()
}

/// `text` with the Zarpa block put in: replaced between the markers, or
/// appended. Markers that are not exactly one start before one end are an
/// error (never guessed).
pub fn with_block(text: &str, block: &str) -> Result<String, String> {
    let (starts, ends) = (text.matches(START).count(), text.matches(END).count());
    match (starts, ends) {
        (0, 0) => {
            let mut out = text.to_string();
            if !out.is_empty() {
                if !out.ends_with('\n') {
                    out.push('\n');
                }
                out.push('\n');
            }
            out.push_str(block);
            out.push('\n');
            Ok(out)
        }
        (1, 1) => {
            let s = text.find(START).unwrap_or(0);
            let e = text.find(END).unwrap_or(0);
            if e < s {
                return Err(format!("its {END} comes before {START}: fix the markers by hand"));
            }
            Ok(format!("{}{block}{}", &text[..s], &text[e + END.len()..]))
        }
        _ => Err(format!("it has {starts} {START} and {ends} {END} markers (one of each expected): fix them by hand")),
    }
}

/// The MCP entry of a client config. Antigravity takes the plain
/// `command`/`args` shape: its config rejects a `type` field.
fn mcp_entry(client: Client) -> Value {
    match client {
        Client::Vscode => json!({"type": "stdio", "command": MCP_COMMAND, "args": MCP_ARGS}),
        _ => json!({"command": MCP_COMMAND, "args": MCP_ARGS}),
    }
}

/// The JSON config file and the key holding the servers, per client.
fn mcp_config(client: Client) -> Option<(&'static str, &'static str)> {
    match client {
        Client::Claude => Some((".mcp.json", "mcpServers")),
        Client::Cursor => Some((".cursor/mcp.json", "mcpServers")),
        Client::Vscode => Some((".vscode/mcp.json", "servers")),
        Client::Zed => Some((".zed/settings.json", "context_servers")),
        Client::Gemini => Some((".gemini/settings.json", "mcpServers")),
        Client::Antigravity => Some((ANTIGRAVITY_MCP, "mcpServers")),
        Client::Codex => None,
    }
}

/// `{"<key>": {"zarpa": <entry>}}`: the snippet to add by hand.
fn snippet(key: &str, entry: &Value) -> String {
    json!({ key: { "zarpa": entry } }).to_string()
}

/// Refuses paths that leave the folder (never produced by the plan; a guard).
fn inside(rel: &Path) -> bool {
    rel.components().all(|c| matches!(c, Component::Normal(_)))
}

/// The first symbolic link on `rel`'s way below `dir` (the target included).
pub fn symlink_on_path(dir: &Path, rel: &Path) -> Option<PathBuf> {
    let mut p = dir.to_path_buf();
    for c in rel.components() {
        p.push(c);
        match std::fs::symlink_metadata(&p) {
            Ok(m) if m.file_type().is_symlink() => return Some(p),
            Ok(_) => {}
            Err(_) => return None,
        }
    }
    None
}

fn read_opt(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match std::fs::read(path) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

/// The backup path for `rel`: `.zarpa/backups/<rel>`, or with a number when
/// an older backup is there (an older backup is never replaced).
fn backup_name(dir: &Path, rel: &Path) -> PathBuf {
    let base = Path::new(BACKUP_DIR).join(rel);
    if std::fs::symlink_metadata(dir.join(&base)).is_err() {
        return base;
    }
    (2..)
        .map(|n| PathBuf::from(format!("{}-{n}", base.display())))
        .find(|p| std::fs::symlink_metadata(dir.join(p)).is_err())
        .unwrap_or_default()
}

/// Builds the plan for `clients` in `dir`; reads, never writes.
pub fn plan(dir: &Path, clients: &[Client]) -> Result<Plan, String> {
    let mut changes: BTreeMap<PathBuf, Change> = BTreeMap::new();
    let mut commands = Vec::new();
    let mut add = |dir: &Path, rel: PathBuf, content: Vec<u8>, kind: Kind| -> Result<(), String> {
        if changes.contains_key(&rel) {
            return Ok(());
        }
        let c = change(dir, &rel, content, kind)?;
        changes.insert(rel, c);
        Ok(())
    };
    let mut skill_roots = Vec::new();
    if clients.contains(&Client::Claude) {
        skill_roots.push(".claude/skills");
    }
    // `.agents/skills` is read by Codex, Cursor and Antigravity alike.
    if clients.iter().any(|c| matches!(c, Client::Codex | Client::Cursor | Client::Antigravity)) {
        skill_roots.push(".agents/skills");
    }
    for root in skill_roots {
        let pinned = read_pin(&dir.join(root).join(SKILLS_PIN))?;
        let mut pin = String::new();
        for (path, bytes) in FILES.iter().filter(|(p, _)| p.starts_with("skills/")) {
            let inner = path.trim_start_matches("skills/");
            pin.push_str(&format!("{}  {inner}\n", sha256_hex(bytes)));
            let ours = pinned.get(inner).cloned();
            add(dir, Path::new(root).join(inner), bytes.to_vec(), Kind::Skill { pinned: ours })?;
        }
        add(dir, Path::new(root).join(SKILLS_PIN), pin.into_bytes(), Kind::Owned)?;
    }
    if clients
        .iter()
        .any(|c| matches!(c, Client::Codex | Client::Cursor | Client::Vscode | Client::Zed | Client::Antigravity))
    {
        add(dir, PathBuf::from("AGENTS.md"), Vec::new(), Kind::Block)?;
    }
    if clients.contains(&Client::Gemini) {
        add(dir, PathBuf::from("GEMINI.md"), Vec::new(), Kind::Block)?;
    }
    if clients.contains(&Client::Cursor) {
        add(dir, PathBuf::from(".cursor/rules/zarpa.mdc"), file("cursor/zarpa.mdc").to_vec(), Kind::Owned)?;
    }
    for c in clients {
        if let Some((path, key)) = mcp_config(*c) {
            add(dir, PathBuf::from(path), Vec::new(), Kind::Mcp { key, entry: mcp_entry(*c) })?;
        }
    }
    if clients.contains(&Client::Codex) {
        commands.push(CODEX_MCP_ADD.to_string());
    }
    Ok(Plan { changes: changes.into_values().collect(), commands })
}

/// How a file is produced.
enum Kind {
    /// A skill file; `pinned` is the sum the CLI recorded for it.
    Skill { pinned: Option<String> },
    /// A file only Zarpa writes (the rule, the pin): replaced as it is,
    /// with a backup when someone edited it.
    Owned,
    /// AGENTS.md / GEMINI.md: the block between the markers.
    Block,
    /// A JSON config gaining `key.zarpa`.
    Mcp { key: &'static str, entry: Value },
}

fn read_pin(path: &Path) -> Result<BTreeMap<String, String>, String> {
    let Some(bytes) = read_opt(path)? else { return Ok(BTreeMap::new()) };
    Ok(String::from_utf8_lossy(&bytes)
        .lines()
        .filter_map(|l| l.split_once("  "))
        .map(|(sum, p)| (p.to_string(), sum.to_string()))
        .collect())
}

fn change(dir: &Path, rel: &Path, content: Vec<u8>, kind: Kind) -> Result<Change, String> {
    if !inside(rel) {
        return Err(format!("{} is outside the folder", rel.display()));
    }
    let shown = rel.display();
    let current = read_opt(&dir.join(rel))?;
    let backup = |current: &Option<Vec<u8>>| current.as_ref().map(|_| backup_name(dir, rel));
    let private = matches!(kind, Kind::Mcp { .. });
    let (action, content) = match kind {
        Kind::Skill { pinned } => match &current {
            None => (Action::Create, content),
            Some(c) if *c == content => (Action::Unchanged, content),
            // Written by this CLI earlier and untouched since: no backup.
            Some(c) if pinned.as_deref() == Some(sha256_hex(c).as_str()) => (Action::Update { backup: None }, content),
            Some(_) => (Action::Update { backup: backup(&current) }, content),
        },
        Kind::Owned => match &current {
            None => (Action::Create, content),
            Some(c) if *c == content => (Action::Unchanged, content),
            Some(_) if rel.ends_with(SKILLS_PIN) => (Action::Update { backup: None }, content),
            Some(_) => (Action::Update { backup: backup(&current) }, content),
        },
        Kind::Block => {
            let text = match &current {
                None => String::new(),
                Some(b) => String::from_utf8(b.clone()).map_err(|_| format!("{shown} is not UTF-8 text"))?,
            };
            match with_block(&text, &block()) {
                Err(why) => (Action::Kept(format!("{shown}: {why}")), Vec::new()),
                Ok(new) if current.is_some() && new == text => (Action::Unchanged, new.into_bytes()),
                Ok(new) if current.is_none() => (Action::Create, new.into_bytes()),
                Ok(new) => (Action::Update { backup: backup(&current) }, new.into_bytes()),
            }
        }
        Kind::Mcp { key, entry } => {
            let by_hand = snippet(key, &entry);
            match &current {
                None => (Action::Create, pretty(&json!({ key: { "zarpa": entry } }))),
                Some(b) => match serde_json::from_slice::<Value>(b) {
                    Ok(Value::Object(mut root)) => match root.get(key) {
                        Some(Value::Object(servers)) if servers.get("zarpa") == Some(&entry) => {
                            (Action::Unchanged, b.clone())
                        }
                        Some(Value::Object(servers)) if servers.contains_key("zarpa") => (
                            Action::Kept(format!(
                                "{shown} already has a \"zarpa\" server that differs: it runs `{}`, not `{}`. Kept as it \
                                 is; check that you set it up",
                                server_command(&servers["zarpa"]),
                                server_command(&entry)
                            )),
                            Vec::new(),
                        ),
                        Some(Value::Object(_)) | None => {
                            let servers = root.entry(key).or_insert_with(|| Value::Object(Map::new()));
                            if let Value::Object(s) = servers {
                                s.insert("zarpa".into(), entry);
                            }
                            (Action::Update { backup: backup(&current) }, pretty(&Value::Object(root)))
                        }
                        Some(_) => (
                            Action::Kept(format!("{shown}: \"{key}\" is not an object; add {by_hand} by hand")),
                            Vec::new(),
                        ),
                    },
                    _ => (
                        Action::Kept(format!("{shown} is not plain JSON (comments?); add {by_hand} by hand")),
                        Vec::new(),
                    ),
                },
            }
        }
    };
    Ok(Change { path: rel.to_path_buf(), action, content, private })
}

/// `command args…` of an MCP server entry, for a person to compare.
fn server_command(v: &Value) -> String {
    let s = |x: &Value| match x {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    // A local server names its `command`; a remote one its `url` (most
    // clients) or `serverUrl` (Antigravity).
    let target = ["command", "url", "serverUrl"].iter().find_map(|k| v.get(*k)).map(s).unwrap_or_default();
    let mut parts = vec![target];
    if let Some(Value::Array(a)) = v.get("args") {
        parts.extend(a.iter().map(s));
    }
    parts.join(" ").chars().take(200).collect()
}

fn pretty(v: &Value) -> Vec<u8> {
    let mut s = serde_json::to_string_pretty(v).unwrap_or_default();
    s.push('\n');
    s.into_bytes()
}

/// Refuses the plan when a symbolic link is on any target's path; nothing
/// has been written yet.
pub fn check_links(dir: &Path, plan: &Plan) -> Result<(), String> {
    for c in plan.writes() {
        if let Some(link) = symlink_on_path(dir, &c.path) {
            return Err(format!(
                "{} is a symbolic link: zarpa never writes through links, so nothing was installed",
                link.display()
            ));
        }
        if let Some(b) = backup_of(c)
            && let Some(link) = symlink_on_path(dir, b)
        {
            return Err(format!("{} is a symbolic link: nothing was installed", link.display()));
        }
    }
    Ok(())
}

/// The current user's id: the owner every file zarpa edits must have.
#[cfg(unix)]
pub fn current_uid() -> u32 {
    crate::auth::store::current_uid()
}

/// Refuses the plan when a file it would change (or back up over) exists
/// and is not owned by `uid`: a file someone else put in the folder (root,
/// another account) is never edited on their behalf. Nothing has been
/// written yet. Off Unix there is no owner to compare.
#[cfg_attr(not(unix), allow(unused_variables))]
pub fn check_owners(dir: &Path, plan: &Plan, uid: u32) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        for c in plan.writes() {
            let path = dir.join(&c.path);
            if let Ok(m) = std::fs::symlink_metadata(&path)
                && m.uid() != uid
            {
                return Err(format!(
                    "{} belongs to another user (uid {}): zarpa only edits your own files, so nothing was installed",
                    c.path.display(),
                    m.uid()
                ));
            }
        }
    }
    Ok(())
}

fn backup_of(c: &Change) -> Option<&PathBuf> {
    match &c.action {
        Action::Update { backup: Some(b) } => Some(b),
        _ => None,
    }
}

/// One safe write: relative path, bytes, mode of a new file.
type WriteFn<'a> = dyn Fn(&Path, &[u8], u32) -> Result<(), String> + 'a;

/// Makes `.zarpa/backups` ready before the first backup: the folder is
/// 0700 (backups may hold other servers' keys) and its `.gitignore` is
/// exactly `*`; one a repository shipped with anything else is rewritten.
fn prepare_backup_dir(dir: &Path, write: &WriteFn<'_>) -> Result<(), String> {
    let folder = Path::new(BACKUP_DIR);
    if let Some(link) = symlink_on_path(dir, folder) {
        return Err(format!("{} is a symbolic link: zarpa never writes through links", link.display()));
    }
    let abs = dir.join(folder);
    std::fs::create_dir_all(&abs).map_err(|e| format!("cannot create {}: {e}", abs.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&abs, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("cannot make {} private: {e}", abs.display()))?;
    }
    let ignore = folder.join(".gitignore");
    let ok = std::fs::symlink_metadata(dir.join(&ignore)).is_ok_and(|m| m.file_type().is_file())
        && std::fs::read(dir.join(&ignore)).is_ok_and(|b| b == b"*\n");
    if !ok {
        // A link planted there is replaced by the safe writer, never followed.
        write(&ignore, b"*\n", 0o644)?;
    }
    Ok(())
}

/// Writes the plan: backups first (under `.zarpa/backups/`, which ignores
/// itself for git), then each file through
/// [`crate::fixes::write_replace_bytes`] (never through a link; the mode of
/// an existing file kept). Each path is checked for links again right
/// before its write. Returns the backups made.
pub fn apply(dir: &Path, plan: &Plan) -> Result<Vec<PathBuf>, String> {
    check_links(dir, plan)?;
    #[cfg(unix)]
    check_owners(dir, plan, current_uid())?;
    let write = |rel: &Path, bytes: &[u8], mode: u32| -> Result<(), String> {
        if let Some(link) = symlink_on_path(dir, rel) {
            return Err(format!("{} is a symbolic link: zarpa never writes through links", link.display()));
        }
        crate::fixes::write_replace_bytes(&dir.join(rel), bytes, mode).map_err(|e| format!("{e:#}"))
    };
    let mut backups = Vec::new();
    for c in plan.writes() {
        if let Some(b) = backup_of(c) {
            if backups.is_empty() {
                prepare_backup_dir(dir, &write)?;
            }
            let target = dir.join(&c.path);
            let old = std::fs::read(&target).map_err(|e| format!("cannot back up {}: {e}", c.path.display()))?;
            #[cfg(unix)]
            let mode = {
                use std::os::unix::fs::MetadataExt;
                std::fs::symlink_metadata(&target).map_or(0o600, |m| m.mode() & 0o777)
            };
            #[cfg(not(unix))]
            let mode = 0o600;
            write(b, &old, mode)?;
            backups.push(b.clone());
        }
        write(&c.path, &c.content, if c.private { 0o600 } else { 0o644 })?;
    }
    Ok(backups)
}
