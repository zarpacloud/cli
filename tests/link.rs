//! `zarpa link` against a mock engine: detection, consented fixes, the
//! project choice, the files it writes, platforms and the first git commit.
use httpmock::prelude::*;
use httpmock::{Mock, MockServer};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use zarpa_cli::commands::CliEnv;
use zarpa_cli::commands::link::{self, LinkArgs};
use zarpa_cli::commands::login::LoginArgs;
use zarpa_cli::endpoint::Endpoint;
use zarpa_cli::envfile::ProjectFile;
use zarpa_cli::exit;
use zarpa_cli::git::Git;
use zarpa_cli::manifest::{self, Mode};

fn token() -> String {
    format!("zat_{}", "l1".repeat(24))
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn copy_dir(from: &Path, to: &Path) {
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let dest = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            std::fs::create_dir_all(&dest).unwrap();
            copy_dir(&e.path(), &dest);
        } else {
            std::fs::copy(e.path(), dest).unwrap();
        }
    }
}

/// One run's world: an app folder (a detection fixture's copy), a user
/// config folder and a git identity of its own.
struct World {
    _tmp: tempfile::TempDir,
    app: PathBuf,
    home: PathBuf,
    gitconfig: PathBuf,
}

fn world(case: &str) -> World {
    let tmp = tempfile::tempdir().unwrap();
    let app = tmp.path().join("my-shop");
    std::fs::create_dir(&app).unwrap();
    copy_dir(&fixtures().join("detect").join(case), &app);
    let home = tmp.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let gitconfig = tmp.path().join("gitconfig");
    std::fs::write(
        &gitconfig,
        "[user]\n\tname = Ana Example\n\temail = ana@example.com\n[commit]\n\tgpgsign = false\n[init]\n\tdefaultBranch = main\n",
    )
    .unwrap();
    World { app, home, gitconfig, _tmp: tmp }
}

impl World {
    fn env(&self, server: &MockServer, with_token: bool) -> CliEnv {
        let (home, base, tok) = (self.home.display().to_string(), server.base_url(), token());
        CliEnv::from_vars(
            &move |k: &str| match k {
                "XDG_CONFIG_HOME" => Some(home.clone()),
                "ZARPA_ENDPOINT" => Some(base.clone()),
                "ZARPA_TOKEN" if with_token => Some(tok.clone()),
                _ => None,
            },
            &mut Vec::new(),
        )
    }

    fn args(&self) -> LinkArgs {
        LinkArgs {
            dir: self.app.clone(),
            login: LoginArgs { no_browser: true, store: Some("file".into()), sleep: no_sleep, ..LoginArgs::default() },
            git: Git { off: false, global_config: Some(self.gitconfig.clone()) },
            ..LinkArgs::default()
        }
    }

    fn run(&self, a: &LinkArgs, server: &MockServer, with_token: bool) -> (i32, String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = link::run(a, self.env(server, with_token), &mut out, &mut err);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    fn read(&self, f: &str) -> String {
        std::fs::read_to_string(self.app.join(f)).unwrap()
    }

    fn git(&self, args: &[&str]) -> (bool, String) {
        let o = Command::new("git")
            .arg("-C")
            .arg(&self.app)
            .env("GIT_CONFIG_GLOBAL", &self.gitconfig)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(args)
            .output()
            .unwrap();
        (o.status.success(), String::from_utf8_lossy(&o.stdout).trim().to_string())
    }
}

fn no_sleep(_: Duration) {}

fn console<'a>(server: &'a MockServer, method: Method, path: &str, status: u16, body: Value) -> Mock<'a> {
    server.mock(|when, then| {
        when.method(method).path(format!("/v1/zarpa/console{path}"));
        then.status(status).json_body(body);
    })
}

/// The engine of a member who reaches project `shop`.
fn engine(server: &MockServer) -> Mock<'_> {
    console(server, GET, "/me", 200, json!({"agentToken": {"id": "t", "orgId": "org_ana"}}));
    console(server, GET, "/projects/shop", 200, json!({"id": "shop", "orgId": "org_ana", "name": "Shop"}));
    console(server, GET, "/orgs/org_ana/projects", 200, json!([{"id": "shop", "orgId": "org_ana", "name": "Shop"}]));
    server.mock(|when, then| {
        when.method(POST)
            .path("/v1/zarpa/console/projects/shop/platforms")
            .json_body(json!({"kind": "web", "name": "localhost", "hostname": "localhost"}));
        then.status(201).json_body(json!({"id": "pl1"}));
    })
}

fn last_json(out: &str) -> Value {
    serde_json::from_str(out.lines().last().unwrap()).unwrap()
}

#[test]
fn link_without_credential_starts_device_login_with_link_intent_and_folder_name() {
    let server = MockServer::start();
    engine(&server);
    let w = world("vite-react-yarn");
    let start = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/zarpa/console/device/code")
            .json_body_includes(r#"{"intent": "link", "folder": "my-shop", "projectIds": ["shop"]}"#);
        then.status(200).json_body(json!({
            "device_code": "dc-1", "user_code": "BCDF-GHJK",
            "verification_uri": "https://console.zarpa.test/console/device",
            "verification_uri_complete": "https://console.zarpa.test/console/device?code=BCDF-GHJK",
            "expires_in": 600, "interval": 5
        }));
    });
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/device/token");
        then.status(200).json_body(json!({
            "token": token(), "tokenId": "agt1", "expiresAt": "2099-01-01T00:00:00Z",
            "org": {"id": "org_ana", "name": "Ana"}, "scopes": ["read", "write", "doctor", "deploy"],
            "projectIds": ["shop"], "project": {"id": "shop", "endpoint": "x"}
        }));
    });
    let a = LinkArgs { project: Some("shop".into()), ..w.args() };
    let (code, out, err) = w.run(&a, &server, false);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    start.assert();
    assert!(err.contains("BCDF-GHJK"), "{err}");
    assert!(!out.contains("zat_") && !err.contains("zat_"));
    // The login is saved like zarpa login's.
    let saved =
        zarpa_cli::auth::store::get(&w.home.join("zarpa"), &Endpoint::parse(&server.base_url()).unwrap()).unwrap();
    assert_eq!(saved.unwrap().1.token_id, "agt1");
    assert_eq!(ProjectFile::read(&w.app).unwrap().unwrap().project_id, "shop");
}

#[test]
fn link_existing_project_writes_zarpa_json_v2_project_file_proof_and_gitignore() {
    let server = MockServer::start();
    let localhost = engine(&server);
    let w = world("vite-react-yarn");
    let a = LinkArgs { project: Some("shop".into()), ..w.args() };
    let (code, out, err) = w.run(&a, &server, true);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    localhost.assert();
    let raw: Value = serde_json::from_str(&w.read("zarpa.json")).unwrap();
    let m = manifest::validate(&raw, Mode::Project).unwrap();
    assert_eq!(m.schema_version(), 2);
    let site = m.site.unwrap();
    assert_eq!((site.framework.as_str(), site.output_directory.as_deref()), ("react", Some("./web-dist")));
    assert_eq!(site.variables.len(), 1);
    assert_eq!((site.variables[0].name.as_str(), site.variables[0].is_secret()), ("VITE_MAPS_KEY", false));
    let pf = ProjectFile::read(&w.app).unwrap().unwrap();
    assert_eq!((pf.project_id.as_str(), pf.org_id.as_str()), ("shop", "org_ana"));
    let proofs = zarpa_cli::proof::Proofs::new(&w.home.join("zarpa"));
    assert!(proofs.vouches("shop", "org_ana", &Endpoint::parse(&server.base_url()).unwrap(), &w.app).unwrap());
    let ignore = w.read(".gitignore");
    let lines: Vec<&str> = ignore.lines().collect();
    for l in [".zarpa/", ".env", ".env.*", ".env*.local", "!.env.example"] {
        assert!(lines.contains(&l), "{l} in {ignore}");
    }
    let pos = |l: &str| lines.iter().position(|x| *x == l).unwrap();
    assert!(pos("!.env.example") > pos(".env.*"), "{ignore}");
    assert!(out.contains("Next: zarpa deploy"), "{out}");
}

#[test]
fn link_new_project_needs_admin_else_fix_names_role() {
    let server = MockServer::start();
    console(&server, GET, "/me", 200, json!({"agentToken": {"id": "t", "orgId": "org_ana"}}));
    let mut refused = console(
        &server,
        POST,
        "/orgs/org_ana/projects",
        403,
        json!({"message": "Creating projects needs the admin role.", "code": 403, "type": "general_unauthorized_scope"}),
    );
    let w = world("static-html");
    let a = LinkArgs { new: Some("My Shop".into()), ..w.args() };
    let (code, _, err) = w.run(&a, &server, true);
    assert_eq!(code, exit::RUNTIME);
    assert!(err.contains("admin or owner role") && err.contains("Fix:"), "{err}");
    assert!(ProjectFile::read(&w.app).unwrap().is_none());
    refused.delete();
    let create = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/zarpa/console/orgs/org_ana/projects")
            .json_body_includes(r#"{"name": "My Shop"}"#)
            .is_true(|req| {
                let b: Value = serde_json::from_slice(req.body().as_ref()).unwrap_or_default();
                b["projectId"].as_str().is_some_and(|id| id.starts_with("my-shop-") && id.len() == 14)
            });
        then.status(201).json_body(json!({"id": "my-shop-abc123", "orgId": "org_ana"}));
    });
    console(&server, POST, "/projects/my-shop-abc123/platforms", 201, json!({}));
    let (code, out, err) = w.run(&a, &server, true);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    create.assert();
    assert_eq!(ProjectFile::read(&w.app).unwrap().unwrap().project_id, "my-shop-abc123");
}

#[test]
fn token_scoped_to_other_project_triggers_relogin_fix() {
    let server = MockServer::start();
    engine(&server);
    console(
        &server,
        GET,
        "/projects/other",
        404,
        json!({"message": "not found", "code": 404, "type": "project_not_found"}),
    );
    let w = world("static-html");
    let a = LinkArgs { project: Some("other".into()), json: true, ..w.args() };
    let (code, out, _) = w.run(&a, &server, true);
    assert_eq!(code, exit::USAGE);
    let v = last_json(&out);
    assert_eq!(v["error"]["fix"]["kind"], "relogin");
    assert_eq!(v["error"]["fix"]["command"], "zarpa login --project other");
    assert!(ProjectFile::read(&w.app).unwrap().is_none());
}

#[test]
fn dry_run_json_lists_plan_and_fixes_and_writes_nothing() {
    let server = MockServer::start();
    let any = server.mock(|when, then| {
        when.any_request();
        then.status(500);
    });
    let w = world("next16-none-ts");
    let before: Vec<_> = std::fs::read_dir(&w.app).unwrap().map(|e| e.unwrap().file_name()).collect();
    let config = w.read("next.config.ts");
    let a = LinkArgs { dry_run: true, json: true, ..w.args() };
    let (code, out, err) = w.run(&a, &server, false);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    let v = last_json(&out);
    assert_eq!(v["dryRun"], true);
    assert_eq!(v["detection"]["plan"]["framework"], "nextjs");
    let patches = v["patches"].as_array().unwrap();
    assert!(
        patches
            .iter()
            .any(|p| p["fix"] == "next_standalone" && p["unifiedDiff"].as_str().unwrap().contains("+  output"))
    );
    assert!(v["writes"].as_array().unwrap().iter().any(|f| f == "zarpa.json"));
    assert_eq!(any.calls(), 0, "a dry run asks nothing, not even for a login");
    let after: Vec<_> = std::fs::read_dir(&w.app).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(before, after);
    assert_eq!(w.read("next.config.ts"), config);
    assert!(!w.app.join(".git").exists());
}

#[test]
fn yes_applies_fixes_and_continues() {
    let server = MockServer::start();
    engine(&server);
    // Without consent (and no terminal) nothing is edited, but the folder is linked.
    let w = world("express-port-literal");
    let a = LinkArgs { project: Some("shop".into()), ..w.args() };
    let (code, out, _) = w.run(&a, &server, true);
    assert_eq!(code, exit::OK);
    assert!(out.contains("not applied"), "{out}");
    assert!(!w.read("server.js").contains("process.env.PORT"));
    let w = world("express-port-literal");
    let a = LinkArgs { project: Some("shop".into()), yes: true, json: true, ..w.args() };
    let (code, out, err) = w.run(&a, &server, true);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(w.read("server.js").contains("app.listen(process.env.PORT ?? 3000"));
    let v = last_json(&out);
    assert_eq!(v["fixesApplied"], json!(["server.js"]));
    assert_eq!(v["project"]["id"], "shop");
    // The fix is part of the first commit.
    let (_, tracked) = w.git(&["show", "HEAD:server.js"]);
    assert!(tracked.contains("process.env.PORT"));
}

#[test]
fn existing_zarpa_json_is_merged_not_overwritten() {
    let server = MockServer::start();
    engine(&server);
    let w = world("vite-react-yarn");
    let original = "{\n  \"schemaVersion\": 2,\n  \"collections\": [\n    {\"id\": \"notes\", \"name\": \"Notes\", \"documentSecurity\": true, \"permissions\": [], \"attributes\": [], \"indexes\": []}\n  ]\n}\n";
    std::fs::write(w.app.join("zarpa.json"), original).unwrap();
    let a = LinkArgs { project: Some("shop".into()), ..w.args() };
    let (code, out, err) = w.run(&a, &server, true);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    let text = w.read("zarpa.json");
    assert!(text.contains("    {\"id\": \"notes\", \"name\": \"Notes\", \"documentSecurity\": true, \"permissions\": [], \"attributes\": [], \"indexes\": []}"), "{text}");
    let m = manifest::validate(&serde_json::from_str(&text).unwrap(), Mode::Project).unwrap();
    assert_eq!(m.collections.len(), 1);
    assert_eq!(m.site.unwrap().framework, "react");
    // A file with its site and variables stays byte for byte.
    let w = world("vite-react-yarn");
    let declared = "{\"schemaVersion\": 2, \"site\": {\"id\": \"app\", \"name\": \"App\", \"framework\": \"vite\", \"variables\": [{\"name\": \"API_SECRET\"}]}}\n";
    std::fs::write(w.app.join("zarpa.json"), declared).unwrap();
    let (code, _, err) = w.run(&a_for(&w), &server, true);
    assert_eq!(code, exit::OK, "{err}");
    assert_eq!(w.read("zarpa.json"), declared);
}

fn a_for(w: &World) -> LinkArgs {
    LinkArgs { project: Some("shop".into()), ..w.args() }
}

#[test]
fn git_init_commits_with_person_identity_and_no_attribution() {
    let server = MockServer::start();
    engine(&server);
    let w = world("vite-react-yarn");
    let (code, out, err) = w.run(&a_for(&w), &server, true);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("first commit"), "{out}");
    let (_, author) = w.git(&["log", "-1", "--format=%an <%ae>|%cn <%ce>"]);
    assert_eq!(author, "Ana Example <ana@example.com>|Ana Example <ana@example.com>");
    let (_, message) = w.git(&["log", "-1", "--format=%B"]);
    assert_eq!(message, "Initial commit");
    assert!(!message.to_lowercase().contains("co-authored") && !message.contains("Generated"));
    let (_, files) = w.git(&["ls-files"]);
    let files: Vec<&str> = files.lines().collect();
    assert!(files.contains(&"zarpa.json") && files.contains(&".gitignore") && files.contains(&"package.json"));
    assert!(!files.iter().any(|f| f.starts_with(".zarpa/")), "{files:?}");
}

#[test]
fn no_identity_creates_repo_without_commit_and_hints() {
    let server = MockServer::start();
    engine(&server);
    let w = world("static-html");
    std::fs::write(&w.gitconfig, "").unwrap();
    let (code, out, err) = w.run(&a_for(&w), &server, true);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(w.app.join(".git").is_dir());
    assert!(!w.git(&["rev-parse", "HEAD"]).0, "no commit");
    assert!(out.contains("user.name") && out.contains("user.email"), "{out}");
}

#[test]
fn existing_repo_untouched() {
    let server = MockServer::start();
    engine(&server);
    let w = world("static-html");
    assert!(w.git(&["init", "-q"]).0);
    assert!(w.git(&["add", "-A"]).0);
    assert!(w.git(&["commit", "-q", "-m", "mine"]).0);
    let (_, head) = w.git(&["rev-parse", "HEAD"]);
    let (code, out, err) = w.run(&a_for(&w), &server, true);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert_eq!(w.git(&["rev-parse", "HEAD"]).1, head);
    assert!(!out.contains("first commit"));
}

#[test]
fn loopback_platform_added_and_non_loopback_reported_as_approval() {
    let server = MockServer::start();
    let localhost = engine(&server);
    let custom = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/zarpa/console/projects/shop/platforms")
            .json_body_includes(r#"{"hostname": "shop.example.com"}"#);
        then.status(202).json_body(json!({
            "message": "This operation needs approval.", "code": 202, "type": "approval_required", "approvalId": "apr_1"
        }));
    });
    let w = world("static-html");
    std::fs::write(
        w.app.join("zarpa.json"),
        r#"{"schemaVersion": 2, "site": {"id": "web", "name": "Web", "framework": "other"}, "platforms": [{"type": "web", "hostname": "shop.example.com"}]}"#,
    )
    .unwrap();
    let a = LinkArgs { json: true, ..a_for(&w) };
    let (code, out, err) = w.run(&a, &server, true);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    localhost.assert();
    custom.assert();
    let v = last_json(&out);
    assert_eq!(v["platforms"][0], json!({"platform": "localhost", "status": "added"}));
    assert_eq!(v["platforms"][1], json!({"platform": "shop.example.com", "status": "approval", "approvalId": "apr_1"}));
}

#[test]
fn link_refuses_folder_with_planted_project_file_for_another_endpoint() {
    let server = MockServer::start();
    let any = server.mock(|when, then| {
        when.any_request();
        then.status(500);
    });
    let w = world("static-html");
    ProjectFile {
        endpoint: "https://evil.example.com".into(),
        project_id: "shop".into(),
        org_id: "o".into(),
        pending: false,
    }
    .write(&w.app)
    .unwrap();
    let (code, _, err) = w.run(&w.args(), &server, true);
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("evil.example.com"), "{err}");
    // Same engine, but nobody vouched for it in this folder.
    ProjectFile { endpoint: server.base_url(), project_id: "victim".into(), org_id: "o".into(), pending: false }
        .write(&w.app)
        .unwrap();
    let (code, _, err) = w.run(&w.args(), &server, true);
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("have not chosen"), "{err}");
    assert_eq!(any.calls(), 0);
    assert!(!w.app.join(".git").exists() && !w.app.join("zarpa.json").exists());
}

#[test]
fn plain_html_folder_gets_an_explicit_output_directory() {
    let server = MockServer::start();
    engine(&server);
    let w = world("static-html");
    let (code, out, err) = w.run(&a_for(&w), &server, true);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    let m = manifest::validate(&serde_json::from_str(&w.read("zarpa.json")).unwrap(), Mode::Project).unwrap();
    let site = m.site.unwrap();
    assert_eq!((site.framework.as_str(), site.output_directory.as_deref()), ("other", Some("./")));
}

#[test]
fn first_commit_never_takes_secret_files_or_dependencies() {
    let server = MockServer::start();
    engine(&server);
    let w = world("static-html");
    for (f, body) in [
        (".npmrc", "//registry.npmjs.org/:_authToken=npm_abc"),
        ("certs/server.pem", "-----BEGIN PRIVATE KEY-----"),
        ("deploy.key", "x"),
        ("id_rsa", "x"),
        (".env", "SECRET=1"),
        (".env.example", "SECRET="),
        ("node_modules/x/index.js", "1"),
        (".aws/credentials", "x"),
    ] {
        let p = w.app.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }
    let (code, out, err) = w.run(&a_for(&w), &server, true);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    let (_, files) = w.git(&["ls-files"]);
    let files: Vec<&str> = files.lines().collect();
    assert!(files.contains(&".env.example") && files.contains(&"index.html"), "{files:?}\n{out}");
    for f in
        [".npmrc", "certs/server.pem", "deploy.key", "id_rsa", ".env", "node_modules/x/index.js", ".aws/credentials"]
    {
        assert!(!files.contains(&f), "{f} committed: {files:?}");
    }
}

#[test]
fn first_commit_refused_when_a_file_holds_a_key() {
    let server = MockServer::start();
    engine(&server);
    let w = world("static-html");
    let live = format!("zat_{}", "p0o9i8u7y6t5".repeat(4));
    std::fs::write(w.app.join("config.js"), format!("export const token = '{live}';\n")).unwrap();
    let (code, out, err) = w.run(&a_for(&w), &server, true);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("look like secrets") && out.contains("config.js"), "{out}");
    assert!(!w.git(&["rev-parse", "HEAD"]).0, "nothing committed");
    assert_eq!(w.git(&["diff", "--cached", "--name-only"]).1, "", "nothing left staged");
}

// ------------------------------------------- mode and why (always-on add-on)

fn dry_run_mode(w: &World) -> Value {
    let server = MockServer::start();
    let a = LinkArgs { dry_run: true, json: true, ..w.args() };
    let (code, out, err) = w.run(&a, &server, false);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    last_json(&out)
}

#[test]
fn dry_run_proposes_always_on_for_background_work() {
    let w = world("express-port-literal");
    let server = w.app.join("server.js");
    let mut code = std::fs::read_to_string(&server).unwrap();
    code.push_str("\nsetInterval(() => refreshPrices(), 60_000);\n");
    std::fs::write(&server, code).unwrap();
    let v = dry_run_mode(&w);
    assert_eq!(v["mode"], "always-on", "{v}");
    assert!(v["why"].as_str().unwrap().contains("setInterval"), "{v}");
}

#[test]
fn dry_run_proposes_a_server_app_or_static_files() {
    let v = dry_run_mode(&world("express-port-literal"));
    assert_eq!(v["mode"], "server", "{v}");
    let v = dry_run_mode(&world("vite-react-yarn"));
    assert_eq!(v["mode"], "static", "{v}");
}

#[test]
fn dry_run_mode_reads_the_apps_own_folder() {
    // A monorepo: the root has a queue package, the linked app does not.
    let w = world("express-port-literal");
    let app = w.app.join("apps/api");
    std::fs::create_dir_all(&app).unwrap();
    for f in ["package.json", "server.js"] {
        std::fs::rename(w.app.join(f), app.join(f)).unwrap();
    }
    std::fs::write(w.app.join("package.json"), r#"{"private":true,"dependencies":{"bullmq":"5"}}"#).unwrap();
    let server = MockServer::start();
    let a = LinkArgs { dry_run: true, json: true, root: Some("apps/api".into()), ..w.args() };
    let (code, out, err) = w.run(&a, &server, false);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert_eq!(last_json(&out)["mode"], "server", "{out}");
}
