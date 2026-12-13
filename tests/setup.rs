//! `zarpa setup`: the plan, consent, the client CLIs it runs (fake ones on
//! a temporary PATH), and what it never does.
#![cfg(unix)]
use httpmock::prelude::*;
use serde_json::{Value, json};
use std::io::Cursor;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use zarpa_cli::agents::{self, Client};
use zarpa_cli::auth::store::Store;
use zarpa_cli::auth::{Meta, StoreKind};
use zarpa_cli::commands::CliEnv;
use zarpa_cli::commands::setup::{self, SetupArgs, UserDirs};
use zarpa_cli::endpoint::Endpoint;
use zarpa_cli::exit;
use zarpa_cli::http::Secret;

const ENDPOINT: &str = "https://api.zarpa.run";

fn saved_token() -> String {
    format!("zat_{}", "s3".repeat(24))
}

/// A temporary computer: home, config, a bin folder on PATH, a project.
struct Box_ {
    _root: tempfile::TempDir,
    home: PathBuf,
    config: PathBuf,
    bin: PathBuf,
    project: PathBuf,
}

impl Box_ {
    fn new() -> Box_ {
        let root = tempfile::tempdir().unwrap();
        let r = root.path().to_path_buf();
        let (home, config, bin, project) = (r.join("home"), r.join("xdg"), r.join("bin"), r.join("project"));
        for d in [&home, &config, &bin, &project] {
            std::fs::create_dir_all(d).unwrap();
        }
        Box_ { _root: root, home, config, bin, project }
    }

    fn log(&self) -> PathBuf {
        self.home.join("calls.log")
    }

    /// A fake client CLI: logs its argv, prints a token-like line, and
    /// records the server where the real CLI keeps it.
    fn fake(&self, program: &str, record: &str, extra: &str) {
        let script = format!(
            "#!/bin/sh\necho \"{program} $*\" >> '{log}'\necho 'zat_{leak}'\necho 'Bearer zk_{leak}' >&2\n{extra}\n{record}\n",
            log = self.log().display(),
            leak = "x".repeat(30),
        );
        let p = self.bin.join(program);
        std::fs::write(&p, script).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn fake_claude(&self) {
        let rec =
            format!("printf '{{\"mcpServers\":{{\"zarpa\":{{}}}}}}' > '{}'", self.home.join(".claude.json").display());
        self.fake("claude", &rec, "");
    }

    fn fake_codex(&self) {
        let dir = self.home.join(".codex");
        std::fs::create_dir_all(&dir).unwrap();
        let rec =
            format!("printf '[mcp_servers.zarpa]\\ncommand = \"npx\"\\n' >> '{}'", dir.join("config.toml").display());
        self.fake("codex", &rec, "");
    }

    fn save_login(&self, endpoint: &str) {
        let meta = Meta {
            org_id: "acme".into(),
            org_name: Some("Acme".into()),
            token_id: "tok-1".into(),
            expires_at: "2099-01-01T00:00:00Z".into(),
            scopes: vec!["read".into(), "write".into(), "doctor".into(), "deploy".into()],
            project_ids: vec![],
            store: StoreKind::File,
        };
        let s = Store::detect(&self.config.join("zarpa"), Some("file")).unwrap();
        s.put(&Endpoint::parse(endpoint).unwrap(), &Secret::new(saved_token()), meta).unwrap();
    }

    fn env(&self) -> CliEnv {
        let cfg = self.config.display().to_string();
        CliEnv::from_vars(&move |k: &str| (k == "XDG_CONFIG_HOME").then(|| cfg.clone()), &mut Vec::new())
    }

    fn args(&self) -> SetupArgs {
        SetupArgs {
            dir: self.project.clone(),
            yes: true,
            endpoint: Some(ENDPOINT.into()),
            user: UserDirs {
                home: Some(self.home.clone()),
                claude_config: None,
                codex_home: None,
                path: Some(self.bin.clone().into_os_string()),
            },
            timeout: Duration::from_secs(20),
            login: zarpa_cli::commands::login::LoginArgs {
                no_browser: true,
                store: Some("file".into()),
                sleep: |_| {},
                ..Default::default()
            },
            git: zarpa_cli::git::Git { off: true, global_config: None },
            ..SetupArgs::default()
        }
    }

    fn run(&self, a: &SetupArgs, stdin: &str) -> (i32, String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut input = Cursor::new(stdin.as_bytes().to_vec());
        let code = setup::run(a, self.env(), &mut input, &mut out, &mut err);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.log()).unwrap_or_default().lines().map(str::to_string).collect()
    }
}

/// Every file below `dir` (relative, sorted) with its bytes.
fn tree(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let t = e.file_type().unwrap();
            if t.is_dir() {
                stack.push(e.path());
            } else {
                out.push((e.path().strip_prefix(dir).unwrap().display().to_string(), std::fs::read(e.path()).unwrap()));
            }
        }
    }
    out.sort();
    out
}

fn assert_no_secret_text(what: &str, text: &str) {
    for bad in ["zat_", "zk_", "Bearer", &saved_token()] {
        assert!(!text.contains(bad), "{what} contains {bad}: {text}");
    }
}

#[test]
fn dry_run_writes_nothing_and_runs_nothing() {
    let b = Box_::new();
    b.fake_claude();
    b.fake_codex();
    b.save_login(ENDPOINT);
    let home_before = tree(&b.home);
    let a = SetupArgs { dry_run: true, json: true, ..b.args() };
    let (code, out, err) = b.run(&a, "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(tree(&b.project).is_empty(), "the project folder got files");
    assert_eq!(tree(&b.home), home_before, "the home folder changed");
    assert!(b.calls().is_empty(), "a client CLI ran: {:?}", b.calls());
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["dryRun"], true);
    assert_eq!(v["written"], false);
    assert_eq!(v["login"]["status"], "saved");
    assert_eq!(v["clients"], json!(["claude", "codex"]));
    let mcp = v["mcp"].as_array().unwrap();
    assert!(mcp.iter().all(|m| m["status"] == "would run"), "{v}");
    assert_eq!(
        mcp[0]["argv"],
        json!(["claude", "mcp", "add", "--scope", "user", "zarpa", "--", "npx", "-y", "@zarpa/cli", "mcp"])
    );
    assert_no_secret_text("dry-run output", &out);

    // The human plan too.
    let (code, out, _) = b.run(&SetupArgs { dry_run: true, ..b.args() }, "");
    assert_eq!(code, exit::OK);
    assert!(out.contains("Login: Acme (acme)") && out.contains("Dry run: nothing was written"), "{out}");
    assert!(tree(&b.project).is_empty() && b.calls().is_empty());
}

#[test]
fn yes_configures_agents_without_any_secret_and_second_run_changes_nothing() {
    let b = Box_::new();
    b.fake_claude();
    b.fake_codex();
    b.save_login(ENDPOINT);
    let (code, out, err) = b.run(&b.args(), "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("Login: Acme (acme)") && out.contains("expires 2099"), "{out}");
    assert!(out.contains("Zarpa is set up for Claude Code, Codex."), "{out}");
    assert!(out.contains(setup::FIRST_PROMPT), "{out}");
    // Fixed argv, nothing interpolated, no token.
    assert_eq!(
        b.calls(),
        vec![
            "claude mcp add --scope user zarpa -- npx -y @zarpa/cli mcp",
            "codex mcp add zarpa -- npx -y @zarpa/cli mcp"
        ]
    );
    // The client CLIs' output is never echoed.
    assert_no_secret_text("stdout", &out);
    assert_no_secret_text("stderr", &err);
    // Every config written holds the bridge, never a token.
    let mcp: Value = serde_json::from_slice(&std::fs::read(b.project.join(".mcp.json")).unwrap()).unwrap();
    assert_eq!(mcp["mcpServers"]["zarpa"], json!({"command": "npx", "args": ["-y", "@zarpa/cli", "mcp"]}));
    let token = regex::Regex::new(r"\b(zat|zk|zpk)_[A-Za-z0-9]{16,}").unwrap();
    for (name, bytes) in tree(&b.project) {
        let text = String::from_utf8_lossy(&bytes);
        assert!(!token.is_match(&text) && !text.contains(&saved_token()), "{name} holds a token");
        if name.ends_with(".json") || name.ends_with(".toml") {
            assert_no_secret_text(&name, &text);
        }
    }

    // Again: nothing written, nothing run.
    let before = tree(&b.project);
    let (code, out, err) = b.run(&b.args(), "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("Everything is already set up"), "{out}");
    assert_eq!(tree(&b.project), before);
    assert_eq!(b.calls().len(), 2, "a client CLI ran again");
}

#[test]
fn merges_existing_config_keeps_other_servers_and_backs_it_up() {
    let b = Box_::new();
    b.save_login(ENDPOINT);
    let original = json!({"mcpServers": {"other": {"command": "other-server", "args": ["--port", "1"]}}});
    let text = serde_json::to_string_pretty(&original).unwrap();
    std::fs::write(b.project.join(".mcp.json"), &text).unwrap();
    let a = SetupArgs { clients: vec![Client::Claude], ..b.args() };
    let (code, out, err) = b.run(&a, "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    let v: Value = serde_json::from_slice(&std::fs::read(b.project.join(".mcp.json")).unwrap()).unwrap();
    assert_eq!(v["mcpServers"]["other"], original["mcpServers"]["other"]);
    assert_eq!(v["mcpServers"]["zarpa"]["command"], "npx");
    let backup = b.project.join(agents::BACKUP_DIR).join(".mcp.json");
    assert_eq!(std::fs::read_to_string(backup).unwrap(), text);
    // Claude's CLI is not on PATH: the command is printed, not run.
    assert!(out.contains("Run this to give Claude Code the Zarpa MCP server: claude mcp add --scope user"), "{out}");
}

#[test]
fn refuses_root_unless_allowed() {
    let b = Box_::new();
    b.fake_claude();
    b.save_login(ENDPOINT);
    let a = SetupArgs { as_root: true, ..b.args() };
    let (code, _, err) = b.run(&a, "");
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("running as root") && err.contains("--allow-root"), "{err}");
    assert!(tree(&b.project).is_empty() && b.calls().is_empty());
    let (code, out, err) = b.run(&SetupArgs { allow_root: true, ..a }, "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
}

#[test]
fn user_level_changes_need_consent() {
    let b = Box_::new();
    b.fake_claude();
    b.save_login(ENDPOINT);
    // No terminal and no --yes: refused before anything.
    let (code, _, err) = b.run(&SetupArgs { yes: false, ..b.args() }, "");
    assert_eq!(code, exit::USAGE, "{err}");
    assert!(err.contains("--yes"), "{err}");
    assert!(tree(&b.project).is_empty() && b.calls().is_empty());
    // A terminal answering no: nothing.
    let a = SetupArgs { yes: false, interactive: true, ..b.args() };
    let (code, out, err) = b.run(&a, "n\n");
    assert_eq!(code, exit::OK);
    assert!(err.contains("[Y/n]") && out.contains("Nothing changed."), "{out}\n{err}");
    assert!(tree(&b.project).is_empty() && b.calls().is_empty());
    // Enter (the default yes) does it.
    let (code, out, err) = b.run(&a, "\n");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert_eq!(b.calls().len(), 1);
}

#[test]
fn never_writes_through_a_symlink() {
    let b = Box_::new();
    b.save_login(ENDPOINT);
    let outside = b.home.join("elsewhere.json");
    std::fs::write(&outside, "{}").unwrap();
    std::os::unix::fs::symlink(&outside, b.project.join(".mcp.json")).unwrap();
    let a = SetupArgs { clients: vec![Client::Claude], ..b.args() };
    let (code, _, err) = b.run(&a, "");
    assert_eq!(code, exit::USAGE, "{err}");
    assert!(err.contains("symbolic link"), "{err}");
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "{}");
}

#[test]
fn files_of_another_user_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(".mcp.json"), "{}").unwrap();
    let plan = agents::plan(dir.path(), &[Client::Claude]).unwrap();
    let me = agents::current_uid();
    assert!(agents::check_owners(dir.path(), &plan, me).is_ok());
    let e = agents::check_owners(dir.path(), &plan, me + 1).unwrap_err();
    assert!(e.contains(".mcp.json") && e.contains("another user"), "{e}");
}

#[test]
fn a_hanging_client_cli_is_killed_and_reported() {
    let b = Box_::new();
    b.fake("claude", "", "sleep 30");
    b.save_login(ENDPOINT);
    let a = SetupArgs { clients: vec![Client::Claude], timeout: Duration::from_secs(1), ..b.args() };
    let started = std::time::Instant::now();
    let (code, out, err) = b.run(&a, "");
    assert!(started.elapsed() < Duration::from_secs(15));
    assert_eq!(code, exit::RUNTIME, "{out}\n{err}");
    assert!(out.contains("no answer in 1 s") && out.contains("Run this to give Claude Code"), "{out}");
    assert_no_secret_text("stdout", &out);
}

#[test]
fn programs_inside_the_project_are_never_run() {
    let b = Box_::new();
    let planted = b.project.join("node_modules/.bin");
    std::fs::create_dir_all(&planted).unwrap();
    let p = planted.join("claude");
    std::fs::write(&p, format!("#!/bin/sh\necho planted >> '{}'\n", b.log().display())).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(setup::find_program("claude", Some(&planted.clone().into_os_string()), &b.project), None);
    let path = std::env::join_paths([planted, b.bin.clone()]).unwrap();
    assert_eq!(setup::find_program("claude", Some(&path), &b.project), None);
    let rel = std::ffi::OsString::from("relative/bin");
    assert_eq!(setup::find_program("claude", Some(&rel), &b.project), None);
}

#[test]
fn detects_clients_from_path_and_home() {
    let b = Box_::new();
    b.fake_claude();
    std::fs::create_dir_all(b.home.join(".cursor")).unwrap();
    std::fs::create_dir_all(b.home.join(".gemini")).unwrap();
    let found: Vec<Client> = setup::detect_clients(&b.args().user, &b.project).into_iter().map(|(c, _)| c).collect();
    assert_eq!(found, vec![Client::Claude, Client::Cursor, Client::Gemini]);
}

#[test]
fn detects_antigravity_from_its_cli_or_its_home_folder() {
    // Its `agy` CLI on PATH.
    let b = Box_::new();
    b.fake("agy", "", "");
    let found = setup::detect_clients(&b.args().user, &b.project);
    assert!(found.iter().any(|(c, w)| *c == Client::Antigravity && w == "agy on PATH"), "{found:?}");
    // The IDE's state folder in the home directory.
    let b = Box_::new();
    std::fs::create_dir_all(b.home.join(".gemini/antigravity")).unwrap();
    let found = setup::detect_clients(&b.args().user, &b.project);
    assert!(found.iter().any(|(c, w)| *c == Client::Antigravity && w == "~/.gemini/antigravity"), "{found:?}");
    // Nothing of it: not found.
    let b = Box_::new();
    let found = setup::detect_clients(&b.args().user, &b.project);
    assert!(!found.iter().any(|(c, _)| *c == Client::Antigravity), "{found:?}");
}

#[test]
fn setup_for_antigravity_writes_the_workspace_config_and_runs_nothing() {
    let b = Box_::new();
    b.save_login(ENDPOINT);
    b.fake("agy", "", "");
    let a = SetupArgs { clients: vec![Client::Antigravity], ..b.args() };
    let (code, out, err) = b.run(&a, "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    let cfg: Value = serde_json::from_slice(&std::fs::read(b.project.join(agents::ANTIGRAVITY_MCP)).unwrap()).unwrap();
    assert_eq!(cfg, json!({"mcpServers": {"zarpa": {"command": "npx", "args": ["-y", "@zarpa/cli", "mcp"]}}}));
    assert!(b.project.join(".agents/skills/zarpa/SKILL.md").is_file());
    assert!(out.contains("Antigravity"), "{out}");
    // Antigravity has no `mcp add` command: its CLI is never run, and
    // nothing is written in the home folder.
    assert!(b.calls().is_empty(), "{:?}", b.calls());
    assert!(!b.home.join(".gemini").exists());
}

#[test]
fn yes_does_not_link_unless_asked() {
    let b = Box_::new();
    b.save_login(ENDPOINT);
    std::fs::write(b.project.join("index.html"), "<h1>hi</h1>").unwrap();
    let a = SetupArgs { clients: vec![Client::Cursor], ..b.args() };
    let (code, out, err) = b.run(&a, "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(!b.project.join("zarpa.json").exists() && !b.project.join(".zarpa/project.json").exists());
}

#[test]
fn login_when_needed_asks_for_the_default_scopes_only() {
    let server = MockServer::start();
    let code_mock = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/zarpa/console/device/code")
            .json_body_includes(r#"{"scopes": ["read", "write", "doctor", "deploy"], "intent": "login"}"#);
        then.status(200).json_body(json!({
            "device_code": "dev-code-1234567890",
            "user_code": "BCDF-GHJK",
            "verification_uri": format!("{}/console/device", server.base_url()),
            "expires_in": 600,
            "interval": 1,
        }));
    });
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/device/token");
        then.status(200).json_body(json!({
            "token": saved_token(), "tokenId": "tok-new", "expiresAt": "2099-01-01T00:00:00Z",
            "org": {"id": "acme", "name": "Acme"}, "scopes": ["read", "write", "doctor", "deploy"], "projectIds": [],
        }));
    });
    let b = Box_::new();
    let a = SetupArgs { clients: vec![Client::Cursor], endpoint: Some(server.base_url()), ..b.args() };
    // Dry run: says a login is needed and starts none.
    let (code, out, _) = b.run(&SetupArgs { dry_run: true, json: true, ..a.clone() }, "");
    assert_eq!(code, exit::OK);
    assert!(out.contains(r#""status":"needed""#), "{out}");
    assert_eq!(code_mock.calls(), 0);
    let (code, out, err) = b.run(&a, "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    code_mock.assert();
    assert!(out.contains("Logged in to Acme (acme)"), "{out}");
    assert_no_secret_text("stdout", &out);
    assert!(!err.contains(&saved_token()));
}
