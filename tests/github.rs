//! `zarpa github` against a mocked engine (shapes from the engine's
//! "Deploy from GitHub" routes: console installations and repositories,
//! `/v1/sites/{id}/vcs`, `/vcs/runs` and `/deployments/vcs`).
use httpmock::prelude::*;
use httpmock::{Mock, MockServer};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use zarpa_cli::commands::CliEnv;
use zarpa_cli::commands::github::{self, GITHUB_FIXES, GithubAction, GithubArgs, GithubTarget, Options};
use zarpa_cli::commands::hosting::Wait;
use zarpa_cli::endpoint::Endpoint;
use zarpa_cli::envfile::ProjectFile;
use zarpa_cli::exit;
use zarpa_cli::http::Secret;
use zarpa_cli::locale::Locale;
use zarpa_cli::proof::Proofs;

const SECRET: &str = "ghp_n0tF0rPr1nt1ng";

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok, "git {args:?} failed");
}

/// A repository on branch `release` whose `origin` carries a token, with
/// the project in its `packages` folder: `zarpa.json` names site `web`
/// with `root: "web"`, and the user chose project `shop` there.
struct World {
    _repo: tempfile::TempDir,
    config: tempfile::TempDir,
    dir: PathBuf,
}

fn world(server: &MockServer) -> World {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q", "-b", "release"]);
    git(repo.path(), &["remote", "add", "origin", &format!("https://bot:{SECRET}@github.com/acme/mono.git")]);
    let dir = repo.path().join("packages");
    std::fs::create_dir(&dir).unwrap();
    let manifest =
        json!({"schemaVersion": 2, "site": {"id": "web", "name": "Web", "framework": "vite", "root": "web"}});
    std::fs::write(dir.join("zarpa.json"), manifest.to_string()).unwrap();
    let config = tempfile::tempdir().unwrap();
    ProjectFile { endpoint: server.base_url(), project_id: "shop".into(), org_id: "o".into(), pending: false }
        .write(&dir)
        .unwrap();
    Proofs::new(config.path()).record("shop", "o", &Endpoint::parse(&server.base_url()).unwrap(), &dir).unwrap();
    World { _repo: repo, config, dir }
}

impl World {
    fn args(&self, action: GithubAction) -> GithubArgs {
        GithubArgs {
            action,
            target: GithubTarget::Site(None),
            dir: self.dir.clone(),
            project: None,
            endpoint: None,
            json: false,
        }
    }

    fn run_in(&self, server: &MockServer, args: &GithubArgs, locale: Locale) -> (i32, String, String) {
        let env = CliEnv {
            token: Ok(Secret::new(format!("zat_{}", "g1".repeat(24)))),
            token_endpoint: None,
            endpoint: Some(server.base_url()),
            config_dir: Some(self.config.path().to_path_buf()),
            locale,
        };
        let opts = Options {
            wait: Wait { interval: Duration::from_millis(20), timeout: Duration::from_secs(10) },
            console_url: None,
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = github::run_with(args, env, &opts, &mut out, &mut err);
        let (out, err) = (String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap());
        assert!(!out.contains(SECRET) && !err.contains(SECRET), "the remote's token leaked:\n{out}\n{err}");
        (code, out, err)
    }

    fn run(&self, server: &MockServer, args: &GithubArgs) -> (i32, String, String) {
        self.run_in(server, args, Locale::En)
    }
}

/// Capabilities (with or without GitHub deploys), a session key with
/// `scopes`, and the project's organization `o`.
fn engine_with(server: &MockServer, github: bool, scopes: &[&str]) {
    engine_as(server, github, scopes, &["read", "deploy"]);
}

/// [`engine_with`] for an agent token holding `agent` scopes.
fn engine_as(server: &MockServer, github: bool, scopes: &[&str], agent: &[&str]) {
    let agent: Vec<String> = agent.iter().map(|s| (*s).to_string()).collect();
    server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/console/agent-tokens/self");
        then.status(200).json_body(json!({"id": "t1", "name": "ci", "org": {"id": "o", "name": "Acme"},
                                          "role": "admin", "scopes": agent, "projectIds": [],
                                          "createdAt": "2026-12-01T00:00:00Z", "expiresAt": null,
                                          "source": "console", "owner": {"id": "a1", "name": "Ana"}}));
    });
    let mut caps = vec!["db", "auth", "storage", "sites"];
    if github {
        caps.push("github-deploy");
    }
    let scopes: Vec<String> = scopes.iter().map(|s| (*s).to_string()).collect();
    server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/capabilities");
        then.status(200).json_body(json!({"version": "zarpa-0.1.0", "capabilities": caps}));
    });
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/projects/shop/session-key");
        then.status(201).json_body(json!({"keyId": "k", "secret": "zk_session", "scopes": scopes, "expiresAt": null}));
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/console/projects/shop");
        then.status(200).json_body(json!({"id": "shop", "orgId": "o", "name": "Shop"}));
    });
}

fn engine(server: &MockServer) {
    engine_with(server, true, &["sites.read", "sites.write"]);
}

fn installation(id: &str, login: &str) -> Value {
    json!({"installationId": id, "accountLogin": login, "accountType": "Organization",
           "repositorySelection": "selected", "suspended": false, "connectedBy": "account:a1",
           "connectedAt": "2026-12-07T10:00:00.000+00:00"})
}

fn installations<'a>(server: &'a MockServer, items: Vec<Value>) -> Mock<'a> {
    server.mock(move |when, then| {
        when.method(GET).path("/v1/zarpa/console/orgs/o/vcs/installations");
        then.status(200).json_body(json!({"total": items.len(), "installations": items}));
    })
}

fn repositories<'a>(server: &'a MockServer, installation: &str, items: Vec<Value>) -> Mock<'a> {
    let path = format!("/v1/zarpa/console/orgs/o/vcs/installations/{installation}/repositories");
    server.mock(move |when, then| {
        when.method(GET).path(path).query_param("search", "mono");
        then.status(200).json_body(json!({"repositories": items, "hasMore": false}));
    })
}

fn link(branch: &str, root: &str) -> Value {
    json!({"linked": true, "provider": "github", "status": "active", "installationId": "123",
           "repositoryId": "987", "repository": "acme/mono", "repositoryUrl": "https://github.com/acme/mono",
           "branch": branch, "rootDirectory": root, "previews": true, "silent": false, "locale": "en",
           "linkedBy": "agent:t1", "$createdAt": "2026-12-07T10:00:00.000+00:00",
           "$updatedAt": "2026-12-07T10:00:00.000+00:00"})
}

fn run_json(id: &str, state: &str, reason: Value, deployment: &str) -> Value {
    let sha = format!("{:0<40}", id.len());
    json!({"$id": id, "kind": "manual", "state": state, "reason": reason, "commitHash": sha,
           "commitMessage": format!("Commit of {id}\n\nbody"), "commitAuthor": "Ana",
           "commitUrl": format!("https://github.com/acme/mono/commit/{sha}"), "branch": "release",
           "pullRequest": null, "pullRequestUrl": "", "deploymentId": deployment,
           "previewUrl": if deployment.is_empty() { String::new() } else { format!("https://{deployment}.sites.onzarpa.com") },
           "reported": "pending", "$createdAt": "2026-12-08T10:00:00.000+00:00",
           "$updatedAt": "2026-12-08T10:00:00.000+00:00"})
}

fn runs<'a>(server: &'a MockServer, items: Vec<Value>) -> Mock<'a> {
    server.mock(move |when, then| {
        when.method(GET).path("/v1/sites/web/vcs/runs").header("x-appwrite-key", "zk_session");
        then.status(200).json_body(json!({"total": items.len(), "runs": items}));
    })
}

fn connect() -> GithubAction {
    GithubAction::Connect { repo: None, branch: None, root: None, previews: true, silent: false }
}

fn deploy(branch: Option<&str>, wait: bool) -> GithubAction {
    GithubAction::Deploy { branch: branch.map(str::to_string), wait }
}

#[test]
fn connect_uses_git_remote_branch_and_folder() {
    let server = MockServer::start();
    engine(&server);
    installations(&server, vec![installation("111", "other"), installation("123", "acme")]);
    let other = repositories(&server, "111", vec![]);
    let acme = repositories(
        &server,
        "123",
        vec![json!({"id": "987", "fullName": "acme/mono", "private": true, "defaultBranch": "main",
                    "pushedAt": "2026-12-07T09:00:00Z"})],
    );
    let put = server.mock(|when, then| {
        when.method(PUT).path("/v1/sites/web/vcs").header("x-appwrite-key", "zk_session").json_body(json!({
            "installationId": "123", "repositoryId": "987", "branch": "main",
            "rootDirectory": "packages/web", "previews": true, "silent": false, "locale": "en"
        }));
        then.status(200).json_body(link("main", "packages/web"));
    });
    let w = world(&server);
    let (code, out, err) = w.run(&server, &w.args(connect()));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("acme/mono"), "{out}");
    assert!(out.contains("main") && out.contains("packages/web"), "{out}");
    // The work branch checked out is never published by surprise: the
    // repository's default branch is linked, and a note (Spanish first,
    // then English) says how to choose another one.
    assert!(!out.contains("release"), "{out}");
    let es = err.find("Nota:").expect("Spanish note");
    let en = err.find("Note:").expect("English note");
    assert!(es < en, "{err}");
    assert!(err.contains("--branch release"), "{err}");
    // Linking already queued the first deployment: no second one is suggested.
    assert!(out.contains("already queued") && out.contains("zarpa github status"), "{out}");
    assert!(!out.contains("zarpa github deploy"), "{out}");
    other.assert_calls(1);
    acme.assert_calls(1);
    put.assert_calls(1);

    // Flags win over git, and --json prints the engine's link.
    let server = MockServer::start();
    engine(&server);
    installations(&server, vec![installation("123", "acme")]);
    repositories(
        &server,
        "123",
        vec![
            json!({"id": "987", "fullName": "Acme/Mono", "private": false, "defaultBranch": "main", "pushedAt": null}),
        ],
    );
    let put = server.mock(|when, then| {
        when.method(PUT).path("/v1/sites/web/vcs").json_body(json!({
            "installationId": "123", "repositoryId": "987", "branch": "main",
            "rootDirectory": "site", "previews": false, "silent": true, "locale": "en"
        }));
        then.status(200).json_body(link("main", "site"));
    });
    let w = world(&server);
    let action = GithubAction::Connect {
        repo: Some("https://github.com/acme/mono".into()),
        branch: Some("main".into()),
        root: Some("./site/".into()),
        previews: false,
        silent: true,
    };
    let mut args = w.args(action);
    args.json = true;
    let (code, out, err) = w.run(&server, &args);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["repository"], "acme/mono");
    assert_eq!(v["branch"], "main");
    put.assert_calls(1);

    // A repository without a default branch needs --branch: nothing is linked.
    let server = MockServer::start();
    engine(&server);
    installations(&server, vec![installation("123", "acme")]);
    repositories(
        &server,
        "123",
        vec![json!({"id": "987", "fullName": "acme/mono", "private": true, "defaultBranch": "", "pushedAt": null})],
    );
    let put = server.mock(|when, then| {
        when.method(PUT).path("/v1/sites/web/vcs");
        then.status(200).json_body(link("release", ""));
    });
    let w = world(&server);
    let (code, _, err) = w.run(&server, &w.args(connect()));
    assert_eq!(code, exit::USAGE, "{err}");
    assert!(err.contains("--branch"), "{err}");
    put.assert_calls(0);
}

#[test]
fn connect_without_installation_prints_fix_and_console_url() {
    let server = MockServer::start();
    engine(&server);
    installations(&server, vec![installation("123", "acme")]);
    repositories(&server, "123", vec![]);
    let put = server.mock(|when, then| {
        when.method(PUT).path("/v1/sites/web/vcs");
        then.status(200).json_body(link("release", ""));
    });
    let w = world(&server);
    let (code, out, err) = w.run(&server, &w.args(connect()));
    assert_eq!(code, exit::USAGE, "{out}\n{err}");
    assert!(err.contains("acme/mono"), "{err}");
    // The fix comes from the CLI's catalog, with the engine's text and the console page.
    let fix = zarpa_cli::fixhint::entry("github_app_not_installed").unwrap();
    assert!(err.contains(&format!("Fix: {}", fix.en)), "{err}");
    let settings = format!("{}/console/o/settings", server.base_url());
    assert!(err.contains(&settings), "{err}");

    // An agent reads the same as JSON on stdout; no installation at all is the same case.
    let server = MockServer::start();
    engine(&server);
    installations(&server, vec![]);
    let w = world(&server);
    let mut args = w.args(connect());
    args.json = true;
    let (code, out, _) = w.run(&server, &args);
    assert_eq!(code, exit::USAGE);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["error"]["type"], "github_app_not_installed");
    assert_eq!(v["error"]["fix"]["id"], "github_app_not_installed");
    assert_eq!(v["error"]["fix"]["kind"], "console");
    assert_eq!(v["error"]["fix"]["url"], format!("{}/console/o/settings", server.base_url()));
    put.assert_calls(0);

    // A folder whose remote is not on GitHub asks for --repo before any request.
    let server = MockServer::start();
    let any = server.mock(|_, then| {
        then.status(500);
    });
    let w = world(&server);
    git(w.dir.parent().unwrap(), &["remote", "set-url", "origin", "https://gitlab.com/acme/mono.git"]);
    let (code, _, err) = w.run(&server, &w.args(connect()));
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("--repo"), "{err}");
    any.assert_calls(0);
}

#[test]
fn connect_as_agent_reports_pending_approval() {
    let server = MockServer::start();
    engine(&server);
    installations(&server, vec![installation("123", "acme")]);
    repositories(
        &server,
        "123",
        vec![json!({"id": "987", "fullName": "acme/mono", "private": true, "defaultBranch": "main", "pushedAt": null})],
    );
    let put = server.mock(|when, then| {
        when.method(PUT).path("/v1/sites/web/vcs").json_body_includes(r#"{"locale": "es"}"#);
        then.status(202).json_body(json!({
            "message": "This operation needs approval: an owner or admin of the organization must approve it in the Zarpa console.",
            "code": 202, "type": "approval_required", "version": "x", "approvalId": "apr_7",
            "fix": {"id": "approval_required", "kind": "console", "summary": "Ask an owner or admin to approve it.",
                    "approvalId": "apr_7"}
        }));
    });
    let w = world(&server);
    let (code, out, err) = w.run_in(&server, &w.args(connect()), Locale::Es);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("Esperando la aprobación de un dueño o admin"), "{out}");
    assert!(out.contains("apr_7"), "{out}");
    assert!(out.contains("se publica en cuanto la aprueben"), "{out}");
    assert!(!out.contains("zarpa github deploy"), "{out}");

    let mut args = w.args(connect());
    args.json = true;
    let (code, out, _) = w.run_in(&server, &args, Locale::Es);
    assert_eq!(code, exit::OK);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["pending"], true);
    assert_eq!(v["approvalId"], "apr_7");
    assert_eq!(v["repository"], "acme/mono");
    put.assert_calls(2);
}

#[test]
fn status_prints_link_and_runs() {
    let server = MockServer::start();
    engine(&server);
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web/vcs");
        then.status(200).json_body(link("release", "packages/web"));
    });
    let items: Vec<Value> = (1..=7)
        .map(|i| run_json(&format!("run{i}"), if i == 2 { "failed" } else { "ready" }, Value::Null, &format!("d{i}")))
        .collect();
    runs(&server, items);
    let w = world(&server);
    let (code, out, err) = w.run(&server, &w.args(GithubAction::Status));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("acme/mono") && out.contains("release") && out.contains("packages/web"), "{out}");
    assert!(out.contains("Commit of run1") && out.contains("Commit of run5"), "{out}");
    assert!(!out.contains("Commit of run6"), "only the last 5 runs: {out}");
    assert!(out.contains("failed"), "{out}");

    let mut args = w.args(GithubAction::Status);
    args.json = true;
    let (_, out, _) = w.run(&server, &args);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["link"]["repository"], "acme/mono");
    assert_eq!(v["runs"].as_array().unwrap().len(), 5);

    // Not linked yet: says how to link, exit 0. A function uses its own routes.
    let server = MockServer::start();
    engine_with(&server, true, &["functions.read", "functions.write"]);
    let get = server.mock(|when, then| {
        when.method(GET).path("/v1/functions/fn1/vcs");
        then.status(200).json_body(json!({"linked": false}));
    });
    let w = world(&server);
    let mut args = w.args(GithubAction::Status);
    args.target = GithubTarget::Function("fn1".into());
    let (code, out, _) = w.run(&server, &args);
    assert_eq!(code, exit::OK);
    assert!(out.contains("zarpa github connect"), "{out}");
    get.assert_calls(1);
}

#[test]
fn disconnect_unlinks_and_keeps_what_is_published() {
    let server = MockServer::start();
    engine(&server);
    let del = server.mock(|when, then| {
        when.method(DELETE).path("/v1/sites/web/vcs");
        then.status(204);
    });
    let w = world(&server);
    let (code, out, err) = w.run(&server, &w.args(GithubAction::Disconnect));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("stays online"), "{out}");
    del.assert_calls(1);
}

#[test]
fn deploy_waits_and_prints_url() {
    let server = MockServer::start();
    engine(&server);
    let post = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/sites/web/deployments/vcs")
            .json_body(json!({"type": "branch", "reference": "", "activate": true}));
        then.status(202).json_body(run_json("run9", "queued", Value::Null, ""));
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web");
        then.status(200).json_body(json!({"$id": "web", "url": "https://web-k3j2ab.sites.onzarpa.com"}));
    });
    let mut deploying = runs(&server, vec![run_json("run9", "deploying", Value::Null, "d9")]);
    let w = world(&server);
    let args = w.args(deploy(None, true));
    let (code, out, err) = std::thread::scope(|s| {
        let job = s.spawn(|| w.run(&server, &args));
        // The engine moves the run on while the CLI waits.
        let t0 = std::time::Instant::now();
        while deploying.calls() < 2 && t0.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        deploying.delete();
        runs(&server, vec![run_json("run9", "ready", Value::Null, "d9")]);
        job.join().unwrap()
    });
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("deploying") && out.contains("ready"), "{out}");
    assert!(out.contains("https://web-k3j2ab.sites.onzarpa.com"), "{out}");
    assert!(out.contains("https://d9.sites.onzarpa.com"), "{out}");
    post.assert_calls(1);

    // --branch names the branch; --no-wait returns once it is queued.
    let server = MockServer::start();
    engine(&server);
    let post = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/sites/web/deployments/vcs")
            .json_body(json!({"type": "branch", "reference": "hotfix", "activate": true}));
        then.status(202).json_body(run_json("run10", "queued", Value::Null, ""));
    });
    let list = runs(&server, vec![]);
    let w = world(&server);
    let (code, out, _) = w.run(&server, &w.args(deploy(Some("hotfix"), false)));
    assert_eq!(code, exit::OK);
    assert!(out.contains("run10") && out.contains("zarpa github status"), "{out}");
    post.assert_calls(1);
    list.assert_calls(0);
}

#[test]
fn deploy_failure_prints_engine_fix_and_exits_1() {
    let server = MockServer::start();
    engine(&server);
    server.mock(|when, then| {
        when.method(POST).path("/v1/sites/web/deployments/vcs");
        then.status(202).json_body(run_json("run3", "queued", Value::Null, ""));
    });
    runs(&server, vec![run_json("run3", "failed", json!("build_command_failed"), "d3")]);
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web/deployments/d3");
        then.status(200).json_body(json!({
            "$id": "d3", "status": "failed", "buildLogs": "npm ERR! missing script: build\nexit code 1",
            "errorClass": "build_command_failed",
            "fix": {"id": "build_command_failed", "kind": "edit_file", "summary": "Add a build script to package.json.",
                    "file": "package.json"}
        }));
    });
    let w = world(&server);
    let (code, out, err) = w.run(&server, &w.args(deploy(None, true)));
    assert_eq!(code, exit::RUNTIME, "{out}\n{err}");
    assert!(err.contains("Fix: Add a build script to package.json. (package.json)"), "{err}");
    assert!(err.contains("missing script: build"), "{err}");

    let mut args = w.args(deploy(None, true));
    args.json = true;
    let (code, out, _) = w.run(&server, &args);
    assert_eq!(code, exit::RUNTIME);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["error"]["fix"]["id"], "build_command_failed");
    assert_eq!(v["run"]["$id"], "run3");

    // A run that failed before any build carries a GitHub fix id.
    let server = MockServer::start();
    engine(&server);
    server.mock(|when, then| {
        when.method(POST).path("/v1/sites/web/deployments/vcs");
        then.status(202).json_body(run_json("run4", "queued", Value::Null, ""));
    });
    runs(&server, vec![run_json("run4", "failed", json!("github_root_missing"), "")]);
    let w = world(&server);
    let (code, _, err) = w.run(&server, &w.args(deploy(None, true)));
    assert_eq!(code, exit::RUNTIME);
    let fix = GITHUB_FIXES.iter().find(|f| f.id == "github_root_missing").unwrap();
    assert!(err.contains(&format!("Fix: {}", fix.en)), "{err}");

    // The engine refusing the deploy (no link) prints its fix too.
    let server = MockServer::start();
    engine(&server);
    server.mock(|when, then| {
        when.method(POST).path("/v1/sites/web/deployments/vcs");
        then.status(400).json_body(json!({
            "message": "This site is not linked to a repository.", "code": 400, "type": "general_argument_invalid",
            "version": "x", "fix": {"id": "github_disconnected", "kind": "console",
                                    "summary": "The connection with GitHub was removed. Connect the repository again to keep publishing."}
        }));
    });
    let w = world(&server);
    let (code, _, err) = w.run(&server, &w.args(deploy(None, true)));
    assert_eq!(code, exit::RUNTIME);
    assert!(err.contains("not linked") && err.contains("Fix: The connection with GitHub was removed"), "{err}");
}

#[test]
fn missing_capability_exits_3() {
    let server = MockServer::start();
    engine_with(&server, false, &["sites.read", "sites.write"]);
    let any_vcs = server.mock(|when, then| {
        when.path_includes("/vcs");
        then.status(500);
    });
    let w = world(&server);
    for action in [GithubAction::Status, connect(), GithubAction::Disconnect, deploy(None, true)] {
        let (code, _, err) = w.run(&server, &w.args(action.clone()));
        assert_eq!(code, exit::MISSING_CAPABILITIES, "{action:?}: {err}");
        assert!(err.contains("GitHub"), "{err}");
        let mut args = w.args(action);
        args.json = true;
        let (code, out, _) = w.run(&server, &args);
        assert_eq!(code, exit::MISSING_CAPABILITIES);
        let v: Value = serde_json::from_str(out.trim()).unwrap();
        assert_eq!(v["error"]["type"], "capability_missing");
    }
    any_vcs.assert_calls(0);

    // An engine that announces it but has no GitHub App answers 403.
    let server = MockServer::start();
    engine(&server);
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web/vcs");
        then.status(403).json_body(json!({"message": "Deploying from GitHub is not enabled on this server.",
                                          "code": 403, "type": "general_service_disabled", "version": "x"}));
    });
    let w = world(&server);
    let (code, _, _) = w.run(&server, &w.args(GithubAction::Status));
    assert_eq!(code, exit::MISSING_CAPABILITIES);
}

#[test]
fn writes_need_the_deploy_scope() {
    let server = MockServer::start();
    engine_with(&server, true, &["sites.read"]);
    let any_vcs = server.mock(|when, then| {
        when.path_includes("/vcs");
        then.status(500);
    });
    let w = world(&server);
    for action in [connect(), GithubAction::Disconnect, deploy(None, true)] {
        let (code, _, err) = w.run(&server, &w.args(action));
        assert_eq!(code, exit::USAGE, "{err}");
        assert!(err.contains("deploy"), "{err}");
    }
    any_vcs.assert_calls(0);
}

#[test]
fn github_fixes_match_the_engine_catalog() {
    let raw = std::fs::read_to_string("tests/fixtures/engine/fixes.json").unwrap();
    let engine: Vec<Value> = serde_json::from_str(&raw).unwrap();
    assert_eq!(GITHUB_FIXES.len(), 5);
    // github_app_not_installed moved to the CLI's fix catalog (it carries a url there).
    assert!(GITHUB_FIXES.iter().all(|f| f.id != "github_app_not_installed"));
    assert!(GITHUB_FIXES.iter().any(|f| f.id == "github_scopes_changed"));
    for f in GITHUB_FIXES {
        let g = engine.iter().find(|g| g["id"] == f.id).unwrap_or_else(|| panic!("{} not in the engine", f.id));
        assert_eq!(g["kind"], f.kind, "{}", f.id);
        assert_eq!(g["summary"]["en"], f.en, "{}", f.id);
        assert_eq!(g["summary"]["es"], f.es, "{}", f.id);
    }
}

#[test]
fn root_outside_the_repository_is_refused_before_any_request() {
    let server = MockServer::start();
    let any = server.mock(|_, then| {
        then.status(500);
    });
    let w = world(&server);
    for bad in ["../x", "apps/../../x", "/srv/web", "C:\\web", "apps/..", "\\\\server\\share"] {
        let action =
            GithubAction::Connect { repo: None, branch: None, root: Some(bad.into()), previews: true, silent: false };
        let (code, _, err) = w.run(&server, &w.args(action));
        assert_eq!(code, exit::USAGE, "{bad}: {err}");
        assert!(err.contains("--root"), "{bad}: {err}");
    }
    // A zarpa.json whose site.root leaves the repository is refused the same way
    // (zarpa.json itself rejects it, before git or the engine).
    let manifest =
        json!({"schemaVersion": 2, "site": {"id": "web", "name": "Web", "framework": "vite", "root": "../x"}});
    std::fs::write(w.dir.join("zarpa.json"), manifest.to_string()).unwrap();
    let (code, _, _) = w.run(&server, &w.args(connect()));
    assert_eq!(code, exit::USAGE);
    any.assert_calls(0);
}

#[test]
fn connect_needs_the_read_scope() {
    // Looking up the repository reads the organization's GitHub accounts:
    // an agent token without `read` is told so before any lookup.
    let server = MockServer::start();
    engine_as(&server, true, &["sites.read", "sites.write"], &["deploy"]);
    let list = installations(&server, vec![installation("123", "acme")]);
    let w = world(&server);
    let (code, _, err) = w.run(&server, &w.args(connect()));
    assert_eq!(code, exit::USAGE, "{err}");
    assert!(err.contains("\"read\""), "{err}");
    let mut args = w.args(connect());
    args.json = true;
    let (_, out, _) = w.run(&server, &args);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["error"]["type"], "scope_missing");
    list.assert_calls(0);
}

#[test]
fn spanish_agrees_with_a_function_and_translates_states() {
    let server = MockServer::start();
    engine_with(&server, true, &["functions.read", "functions.write"]);
    let mut l = link("main", "");
    l["status"] = json!("active");
    server.mock(|when, then| {
        when.method(GET).path("/v1/functions/fn1/vcs");
        then.status(200).json_body(l);
    });
    let mut ready = run_json("run1", "ready", Value::Null, "d1");
    ready["kind"] = json!("production");
    let failed = run_json("run2", "failed", json!("github_root_missing"), "");
    server.mock(|when, then| {
        when.method(GET).path("/v1/functions/fn1/vcs/runs");
        then.status(200).json_body(json!({"total": 2, "runs": [ready, failed]}));
    });
    server.mock(|when, then| {
        when.method(DELETE).path("/v1/functions/fn1/vcs");
        then.status(204);
    });
    let w = world(&server);
    let mut args = w.args(GithubAction::Status);
    args.target = GithubTarget::Function("fn1".into());
    let (code, out, err) = w.run_in(&server, &args, Locale::Es);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.starts_with("La función fn1"), "{out}");
    assert!(out.contains("estado: activo"), "{out}");
    assert!(out.contains("publicado") && out.contains("falló") && out.contains("producción"), "{out}");
    for raw in ["ready", "failed", "production", "active"] {
        assert!(!out.contains(raw), "{raw} untranslated: {out}");
    }

    args.action = GithubAction::Disconnect;
    let (code, out, _) = w.run_in(&server, &args, Locale::Es);
    assert_eq!(code, exit::OK);
    assert!(out.starts_with("La función fn1 ya no está enlazada"), "{out}");
}

#[test]
fn deploy_wait_rides_out_transient_errors() {
    let server = MockServer::start();
    engine(&server);
    server.mock(|when, then| {
        when.method(POST).path("/v1/sites/web/deployments/vcs");
        then.status(202).json_body(run_json("run5", "queued", Value::Null, ""));
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web");
        then.status(200).json_body(json!({"$id": "web", "url": "https://web-k3j2ab.sites.onzarpa.com"}));
    });
    let mut down = server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web/vcs/runs");
        then.status(502).body("bad gateway");
    });
    let w = world(&server);
    let args = w.args(deploy(None, true));
    let (code, out, err) = std::thread::scope(|s| {
        let job = s.spawn(|| w.run(&server, &args));
        // Two failed polls in a row, then the engine answers again.
        let t0 = std::time::Instant::now();
        while down.calls() < 2 && t0.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        down.delete();
        runs(&server, vec![run_json("run5", "ready", Value::Null, "d5")]);
        job.join().unwrap()
    });
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("https://web-k3j2ab.sites.onzarpa.com"), "{out}");

    // Down for good: three retries with backoff, then exit 1.
    let server = MockServer::start();
    engine(&server);
    server.mock(|when, then| {
        when.method(POST).path("/v1/sites/web/deployments/vcs");
        then.status(202).json_body(run_json("run6", "queued", Value::Null, ""));
    });
    let down = server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web/vcs/runs");
        then.status(503).body("unavailable");
    });
    let w = world(&server);
    let (code, _, err) = w.run(&server, &w.args(deploy(None, true)));
    assert_eq!(code, exit::RUNTIME, "{err}");
    down.assert_calls(4);
}

#[test]
fn unlink_without_a_link_changes_nothing() {
    let server = MockServer::start();
    engine(&server);
    let del = server.mock(|when, then| {
        when.method(DELETE).path("/v1/sites/web/vcs");
        then.status(404).json_body(json!({"message": "This site is not linked to a repository.", "code": 404,
                                          "type": "general_route_not_found", "version": "x"}));
    });
    let w = world(&server);
    let (code, out, err) = w.run(&server, &w.args(GithubAction::Disconnect));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("nothing to unlink"), "{out}");
    let mut args = w.args(GithubAction::Disconnect);
    args.json = true;
    let (code, out, _) = w.run(&server, &args);
    assert_eq!(code, exit::OK);
    assert_eq!(serde_json::from_str::<Value>(out.trim()).unwrap(), json!({"disconnected": false}));
    del.assert_calls(2);

    // A site that does not exist is an error, not "nothing to unlink".
    let server = MockServer::start();
    engine(&server);
    server.mock(|when, then| {
        when.method(DELETE).path("/v1/sites/web/vcs");
        then.status(404).json_body(json!({"message": "Site not found.", "code": 404, "type": "site_not_found",
                                          "version": "x"}));
    });
    let w = world(&server);
    let (code, _, err) = w.run(&server, &w.args(GithubAction::Disconnect));
    assert_eq!(code, exit::RUNTIME, "{err}");
}

#[test]
fn repository_lookup_follows_pages() {
    let server = MockServer::start();
    engine(&server);
    installations(&server, vec![installation("123", "acme")]);
    let base = "/v1/zarpa/console/orgs/o/vcs/installations/123/repositories";
    let first = server.mock(|when, then| {
        when.method(GET).path(base).query_param("search", "mono").query_param("page", "1");
        then.status(200).json_body(json!({"repositories": [
            {"id": "1", "fullName": "acme/mono-old", "private": true, "defaultBranch": "main", "pushedAt": null}
        ], "hasMore": true}));
    });
    let second = server.mock(|when, then| {
        when.method(GET).path(base).query_param("search", "mono").query_param("page", "2");
        then.status(200).json_body(json!({"repositories": [
            {"id": "987", "fullName": "acme/mono", "private": true, "defaultBranch": "main", "pushedAt": null}
        ], "hasMore": true}));
    });
    let third = server.mock(|when, then| {
        when.method(GET).path(base).query_param("page", "3");
        then.status(200).json_body(json!({"repositories": [], "hasMore": false}));
    });
    let put = server.mock(|when, then| {
        when.method(PUT).path("/v1/sites/web/vcs").json_body_includes(r#"{"repositoryId": "987"}"#);
        then.status(200).json_body(link("main", "packages/web"));
    });
    let w = world(&server);
    let (code, out, err) = w.run(&server, &w.args(connect()));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    first.assert_calls(1);
    second.assert_calls(1);
    // Found on page 2: no page further is asked for.
    third.assert_calls(0);
    put.assert_calls(1);
}

#[test]
fn no_request_carries_a_token_in_its_address_or_body() {
    use httpmock::HttpMockRequest;
    use std::sync::{Arc, Mutex};
    let agent_token = format!("zat_{}", "g1".repeat(24));
    let secrets = [SECRET.to_string(), agent_token, "zk_session".to_string()];
    // Inspects every request (and never answers one): what leaked, and how
    // many requests it saw.
    let seen = Arc::new(Mutex::new((0usize, Vec::<String>::new())));
    let inspect = {
        let seen = Arc::clone(&seen);
        let secrets = secrets.clone();
        move |req: &HttpMockRequest| {
            let text = format!("{} {}", req.uri_str(), req.body_string());
            let mut s = seen.lock().unwrap();
            s.0 += 1;
            s.1.extend(secrets.iter().filter(|x| text.contains(x.as_str())).map(|x| format!("{x} in {text}")));
            false
        }
    };
    let server = MockServer::start();
    server.mock(|when, then| {
        when.is_true(inspect.clone());
        then.status(599);
    });
    // The inspector catches a leak when there is one.
    let control = reqwest::blocking::Client::new();
    control.post(format!("{}/probe?k={SECRET}", server.base_url())).body("x").send().unwrap();
    assert_eq!(seen.lock().unwrap().1.len(), 1);
    seen.lock().unwrap().1.clear();

    engine(&server);
    installations(&server, vec![installation("123", "acme")]);
    repositories(
        &server,
        "123",
        vec![json!({"id": "987", "fullName": "acme/mono", "private": true, "defaultBranch": "main", "pushedAt": null})],
    );
    server.mock(|when, then| {
        when.method(PUT).path("/v1/sites/web/vcs");
        then.status(200).json_body(link("main", "packages/web"));
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web/vcs");
        then.status(200).json_body(link("main", "packages/web"));
    });
    server.mock(|when, then| {
        when.method(POST).path("/v1/sites/web/deployments/vcs");
        then.status(202).json_body(run_json("run7", "queued", Value::Null, ""));
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web");
        then.status(200).json_body(json!({"$id": "web", "url": "https://web.sites.onzarpa.com"}));
    });
    runs(&server, vec![run_json("run7", "ready", Value::Null, "d7")]);
    server.mock(|when, then| {
        when.method(DELETE).path("/v1/sites/web/vcs");
        then.status(204);
    });
    let w = world(&server);
    for action in [connect(), GithubAction::Status, deploy(Some("main"), true), GithubAction::Disconnect] {
        let (code, out, err) = w.run(&server, &w.args(action));
        assert_eq!(code, exit::OK, "{out}\n{err}");
    }
    let s = seen.lock().unwrap();
    assert!(s.0 >= 15, "the inspector saw only {} requests", s.0);
    assert!(s.1.is_empty(), "{:?}", s.1);
}

#[test]
fn branch_note_reaches_json_and_skips_an_explicit_repo() {
    let repo_list = |server: &MockServer| {
        installations(server, vec![installation("123", "acme")]);
        repositories(
            server,
            "123",
            vec![
                json!({"id": "987", "fullName": "acme/mono", "private": true, "defaultBranch": "main", "pushedAt": null}),
            ],
        );
    };
    // --json: the note an agent needs is a field of the answer too.
    let server = MockServer::start();
    engine(&server);
    repo_list(&server);
    server.mock(|when, then| {
        when.method(PUT).path("/v1/sites/web/vcs").json_body_includes(r#"{"branch": "main"}"#);
        then.status(200).json_body(link("main", "packages/web"));
    });
    let w = world(&server);
    let mut args = w.args(connect());
    args.json = true;
    let (code, out, _) = w.run(&server, &args);
    assert_eq!(code, exit::OK);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["localBranch"], "release");
    assert!(v["note"].as_str().unwrap().contains("--branch release"), "{v}");

    // --repo names another repository than origin: no note about the local branch.
    let action = GithubAction::Connect {
        repo: Some("acme/mono".into()),
        branch: None,
        root: None,
        previews: true,
        silent: false,
    };
    let (code, out, err) = w.run(&server, &w.args(action));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(!err.contains("Nota:") && !err.contains("Note:"), "{err}");

    // --branch is trimmed before it is sent.
    let server = MockServer::start();
    engine(&server);
    repo_list(&server);
    let put = server.mock(|when, then| {
        when.method(PUT).path("/v1/sites/web/vcs").json_body_includes(r#"{"branch": "release"}"#);
        then.status(200).json_body(link("release", "packages/web"));
    });
    let w = world(&server);
    let action = GithubAction::Connect {
        repo: None,
        branch: Some("  release ".into()),
        root: None,
        previews: true,
        silent: false,
    };
    let (code, out, err) = w.run(&server, &w.args(action));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    put.assert_calls(1);
}

#[test]
fn a_function_links_without_previews_and_names_its_scopes() {
    // The engine's function routes (lane C): the same shapes as a site's,
    // without previews or pull request comments.
    let server = MockServer::start();
    engine_with(&server, true, &["functions.read", "functions.write"]);
    installations(&server, vec![installation("123", "acme")]);
    repositories(
        &server,
        "123",
        vec![json!({"id": "987", "fullName": "acme/mono", "private": true, "defaultBranch": "main", "pushedAt": null})],
    );
    let put = server.mock(|when, then| {
        when.method(PUT).path("/v1/functions/fn1/vcs").json_body(json!({
            "installationId": "123", "repositoryId": "987", "branch": "main",
            "rootDirectory": "fns", "previews": false, "silent": false, "locale": "en"
        }));
        then.status(200).json_body(link("main", "fns"));
    });
    let w = world(&server);
    let action =
        GithubAction::Connect { repo: None, branch: None, root: Some("fns".into()), previews: true, silent: true };
    let mut args = w.args(action);
    args.target = GithubTarget::Function("fn1".into());
    let (code, out, err) = w.run(&server, &args);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    put.assert_calls(1);

    // The engine refuses a key without one of the function's own scopes:
    // said in words, not as the deploy-scope advice of a token.
    let server = MockServer::start();
    engine_with(&server, true, &["functions.read", "functions.write"]);
    server.mock(|when, then| {
        when.method(POST).path("/v1/functions/fn1/deployments/vcs");
        then.status(401)
            .json_body(json!({"message": "An API key cannot change a function whose scopes it does not hold.",
                                          "code": 401, "type": "general_unauthorized_scope", "version": "zarpa"}));
    });
    let w = world(&server);
    let mut args = w.args(deploy(None, false));
    args.target = GithubTarget::Function("fn1".into());
    let (code, _, err) = w.run(&server, &args);
    assert_eq!(code, exit::USAGE, "{err}");
    assert!(err.contains("every scope the function uses"), "{err}");
    let (_, _, es) = w.run_in(&server, &args, Locale::Es);
    assert!(es.contains("todos los permisos que ella usa"), "{es}");
}

/// Final review, clients M9: `status`, `deploy` and `disconnect` with
/// `--function` reach the function's own routes, never a site's.
#[test]
fn function_status_deploy_and_disconnect_use_the_function_routes() {
    let server = MockServer::start();
    engine_with(&server, true, &["functions.read", "functions.write"]);
    let get = server.mock(|when, then| {
        when.method(GET).path("/v1/functions/fn1/vcs");
        then.status(200).json_body(link("main", "fns/hello"));
    });
    let mut ready = run_json("run7", "ready", Value::Null, "dfn7");
    ready["previewUrl"] = json!("");
    let list = server.mock(|when, then| {
        when.method(GET).path("/v1/functions/fn1/vcs/runs");
        then.status(200).json_body(json!({"total": 1, "runs": [ready]}));
    });
    let post = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/functions/fn1/deployments/vcs")
            .json_body(json!({"type": "branch", "reference": "", "activate": true}));
        then.status(202).json_body(run_json("run7", "queued", Value::Null, ""));
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/functions/fn1");
        then.status(200).json_body(json!({"$id": "fn1", "name": "hello"}));
    });
    let del = server.mock(|when, then| {
        when.method(DELETE).path("/v1/functions/fn1/vcs");
        then.status(204);
    });
    let sites = server.mock(|when, then| {
        when.path_prefix("/v1/sites/");
        then.status(500);
    });
    let w = world(&server);
    let as_function = |action: GithubAction| {
        let mut args = w.args(action);
        args.target = GithubTarget::Function("fn1".into());
        args
    };
    // status: the link and its runs.
    let (code, out, err) = w.run(&server, &as_function(GithubAction::Status));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("acme/mono") && out.contains("fns/hello") && out.contains("Commit of run7"), "{out}");
    // deploy: queued on the function's route, then ready from its runs.
    let (code, out, err) = w.run(&server, &as_function(deploy(None, true)));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("ready") && out.contains("Commit of run7"), "{out}");
    post.assert_calls(1);
    // --json carries the run as the engine answered it.
    let mut args = as_function(deploy(None, true));
    args.json = true;
    let (code, out, _) = w.run(&server, &args);
    assert_eq!(code, exit::OK);
    let last: Value = serde_json::from_str(out.trim().lines().last().unwrap()).unwrap();
    assert_eq!((last["$id"].as_str(), last["state"].as_str()), (Some("run7"), Some("ready")));
    // disconnect: the function's link goes, what is published stays.
    let (code, out, err) = w.run(&server, &as_function(GithubAction::Disconnect));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("stays online"), "{out}");
    del.assert_calls(1);
    assert!(get.calls() >= 1 && list.calls() >= 2, "status and the waits read the function's runs");
    sites.assert_calls(0);
}

/// The engine's give-ups read as words in both languages, never the raw id.
#[test]
fn given_up_runs_are_explained() {
    for (reason, en, es) in [
        ("attempts_exhausted", "failed several times in a row", "falló varias veces seguidas"),
        ("github_unavailable", "GitHub did not answer for a day", "GitHub no respondió durante un día"),
    ] {
        let server = MockServer::start();
        engine(&server);
        server.mock(|when, then| {
            when.method(POST).path("/v1/sites/web/deployments/vcs");
            then.status(202).json_body(run_json("run4", "queued", Value::Null, ""));
        });
        runs(&server, vec![run_json("run4", "failed", json!(reason), "")]);
        let w = world(&server);
        let (code, _, err) = w.run(&server, &w.args(deploy(None, true)));
        assert_eq!(code, exit::RUNTIME, "{err}");
        assert!(err.contains(en) && !err.contains(reason), "{err}");
        let (_, _, err) = w.run_in(&server, &w.args(deploy(None, true)), Locale::Es);
        assert!(err.contains(es), "{err}");
    }
}
