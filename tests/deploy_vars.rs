//! `zarpa deploy` with schema version 2: variables checked and set before
//! any upload, room rules, function scopes, platforms, engine fixes, and an
//! unlinked folder.
use httpmock::prelude::*;
use httpmock::{HttpMockRequest, Mock, MockServer};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use zarpa_cli::commands::CliEnv;
use zarpa_cli::commands::deploy::{self, DeployArgs};
use zarpa_cli::commands::hosting::Wait;
use zarpa_cli::console::ConsoleApi;
use zarpa_cli::endpoint::Endpoint;
use zarpa_cli::envfile::ProjectFile;
use zarpa_cli::exit;
use zarpa_cli::http::Secret;
use zarpa_cli::locale::Locale;
use zarpa_cli::manifest::{self, Mode};
use zarpa_cli::project::{KeySource, ProjectApi};
use zarpa_cli::proof::Proofs;

const SCOPES: [&str; 6] =
    ["functions.read", "functions.write", "sites.read", "sites.write", "rooms.read", "rooms.write"];
const SITE_URL: &str = "https://web-abc123.sites.test";

fn token() -> Secret {
    Secret::new(format!("zat_{}", "d5".repeat(24)))
}

struct Run {
    _config: tempfile::TempDir,
    config: PathBuf,
    dir: tempfile::TempDir,
}

/// A linked project folder (project `shop`, vouched for) with `m`.
fn linked(server: &MockServer, m: &Value) -> Run {
    let config = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("zarpa.json"), m.to_string()).unwrap();
    ProjectFile { endpoint: server.base_url(), project_id: "shop".into(), org_id: "o".into(), pending: false }
        .write(dir.path())
        .unwrap();
    let ep = Endpoint::parse(&server.base_url()).unwrap();
    Proofs::new(config.path()).record("shop", "o", &ep, dir.path()).unwrap();
    Run { config: config.path().to_path_buf(), _config: config, dir }
}

impl Run {
    fn env(&self, server: &MockServer) -> CliEnv {
        CliEnv {
            token: Ok(token()),
            token_endpoint: None,
            endpoint: Some(server.base_url()),
            config_dir: Some(self.config.clone()),
            locale: Locale::En,
        }
    }

    fn deploy(&self, server: &MockServer, args: DeployArgs) -> (i32, String, String) {
        let args = DeployArgs {
            dir: self.dir.path().to_path_buf(),
            wait: Wait { interval: Duration::from_millis(1), timeout: Duration::from_secs(10) },
            ..args
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = deploy::run(&args, self.env(server), &mut out, &mut err);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    fn write(&self, rel: &str, text: &str) {
        let p = self.dir.path().join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
}

fn engine() -> MockServer {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/capabilities");
        then.status(200).json_body(
            json!({"version": "zarpa-1", "capabilities": ["db", "sites", "functions", "site-apps", "rooms"]}),
        );
    });
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/projects/shop/session-key");
        then.status(201).json_body(json!({"keyId": "k", "secret": "zk_session", "scopes": SCOPES, "expiresAt": null}));
    });
    server
}

fn site_json() -> Value {
    json!({
        "$id": "web", "name": "Web", "framework": "other", "installCommand": "", "buildCommand": "",
        "outputDirectory": "./", "fallbackFile": "", "adapter": "static", "enabled": true, "logging": true,
        "timeout": 30, "deploymentRetention": 0, "description": "", "deploymentId": "d1", "url": SITE_URL
    })
}

fn first_call_to(path: &'static str) -> impl Fn(&HttpMockRequest) -> bool + Send + Sync + 'static {
    let used = Arc::new(AtomicBool::new(false));
    move |req| req.uri().path() == path && !used.swap(true, Ordering::SeqCst)
}

fn recorder(store: &Arc<Mutex<Vec<String>>>) -> impl Fn(&HttpMockRequest) -> bool + Send + Sync + 'static {
    let store = Arc::clone(store);
    move |req| {
        store.lock().unwrap().push(String::from_utf8_lossy(&req.body_vec()).into_owned());
        true
    }
}

/// A v2 manifest with a static site holding `vars`.
fn site_with(vars: Value) -> Value {
    json!({"schemaVersion": 2, "site": {"id": "web", "name": "Web", "framework": "vite", "variables": vars}})
}

/// A site that exists, with these engine variables, and a working upload.
fn mock_site<'a>(server: &'a MockServer, engine_vars: Value) -> Mock<'a> {
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web");
        then.status(200).json_body(site_json());
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web/variables");
        then.status(200).json_body(json!({"total": engine_vars.as_array().unwrap().len(), "variables": engine_vars}));
    });
    server.mock(|when, then| {
        when.method(PUT).path("/v1/sites/web");
        then.status(200).json_body(site_json());
    });
    server.mock(|when, then| {
        when.method(POST).path("/v1/sites/web/deployments");
        then.status(202).json_body(json!({"$id": "d1", "status": "ready", "previewUrl": SITE_URL}));
    })
}

#[test]
fn missing_required_stops_before_upload_with_variables_missing_fix() {
    let server = engine();
    let upload = mock_site(&server, json!([]));
    let writes = server.mock(|when, then| {
        when.is_true(|r| r.method_str() != "GET" && r.uri().path().starts_with("/v1/sites"));
        then.status(500);
    });
    let run = linked(
        &server,
        &site_with(json!([{"name": "STRIPE_KEY"}, {"name": "PUBLIC_TITLE", "secret": false, "required": false}])),
    );
    run.write("index.html", "<h1>hi</h1>");
    let (code, out, err) = run.deploy(&server, DeployArgs { site: true, ..DeployArgs::default() });
    assert_eq!(code, exit::USAGE, "{out}\n{err}");
    assert!(err.contains("STRIPE_KEY (site web)") && err.contains("zarpa env set STRIPE_KEY --site web"), "{err}");
    assert!(err.contains("variables_missing") && err.contains("Nothing was uploaded"), "{err}");
    assert!(!err.contains("PUBLIC_TITLE"), "optional variables are not missing: {err}");
    assert_eq!(upload.calls(), 0);
    assert_eq!(writes.calls(), 0);
}

#[test]
fn generated_secret_set_once_and_never_rotated_on_redeploy() {
    let server = engine();
    let upload = mock_site(&server, json!([]));
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let set = server.mock(|when, then| {
        when.method(POST).path("/v1/sites/web/variables").is_true(recorder(&bodies));
        then.status(201).json_body(json!({"$id": "v1"}));
    });
    let run = linked(
        &server,
        &site_with(json!([
            {"name": "SESSION_SECRET", "generate": "hex32"},
            {"name": "PUBLIC_API", "secret": false, "from": "endpoint"},
            {"name": "PUBLIC_PROJECT", "secret": false, "from": "projectId"},
            {"name": "PUBLIC_URL", "secret": false, "from": "siteUrl"}
        ])),
    );
    run.write("index.html", "<h1>hi</h1>");
    let (code, out, err) = run.deploy(&server, DeployArgs { site: true, ..DeployArgs::default() });
    assert_eq!(code, exit::OK, "{out}\n{err}");
    upload.assert();
    assert_eq!(set.calls(), 4);
    let sent: Vec<Value> = bodies.lock().unwrap().iter().map(|b| serde_json::from_str(b).unwrap()).collect();
    let by = |k: &str| sent.iter().find(|b| b["key"] == k).unwrap().clone();
    let secret = by("SESSION_SECRET");
    let value = secret["value"].as_str().unwrap().to_string();
    assert!(value.len() == 64 && value.chars().all(|c| c.is_ascii_hexdigit()), "{value}");
    assert_eq!(secret["secret"], true);
    assert_eq!(by("PUBLIC_API")["value"], format!("{}/v1", server.base_url()));
    assert_eq!(
        (by("PUBLIC_API")["secret"].clone(), by("PUBLIC_PROJECT")["value"].clone()),
        (json!(false), json!("shop"))
    );
    assert_eq!(by("PUBLIC_URL")["value"], SITE_URL);
    assert!(!out.contains(&value) && !err.contains(&value), "a generated value is never printed");
    assert!(out.contains("site web variable SESSION_SECRET: set"), "{out}");

    // Redeploy: the engine has them all; nothing is set again.
    let server = engine();
    mock_site(
        &server,
        json!([
            {"$id": "a", "key": "SESSION_SECRET", "value": "", "secret": true},
            {"$id": "b", "key": "PUBLIC_API", "value": format!("{}/v1", server.base_url()), "secret": false},
            {"$id": "c", "key": "PUBLIC_PROJECT", "value": "shop", "secret": false},
            {"$id": "d", "key": "PUBLIC_URL", "value": SITE_URL, "secret": false}
        ]),
    );
    let none = server.mock(|when, then| {
        when.is_true(|r| r.method_str() != "GET" && r.uri().path().contains("/variables"));
        then.status(500);
    });
    let run2 = linked(
        &server,
        &serde_json::from_str(&std::fs::read_to_string(run.dir.path().join("zarpa.json")).unwrap()).unwrap(),
    );
    run2.write("index.html", "<h1>hi</h1>");
    let (code, out, err) = run2.deploy(&server, DeployArgs { site: true, ..DeployArgs::default() });
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert_eq!(none.calls(), 0, "never rotated, nothing rewritten");
}

#[test]
fn deploy_in_unlinked_folder_non_interactive_exit_2_project_not_linked() {
    let server = MockServer::start();
    let any = server.mock(|when, then| {
        when.any_request();
        then.status(500);
    });
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("zarpa.json"), site_with(json!([])).to_string()).unwrap();
    let config = tempfile::tempdir().unwrap();
    let env = CliEnv {
        token: Ok(token()),
        token_endpoint: None,
        endpoint: Some(server.base_url()),
        config_dir: Some(config.path().to_path_buf()),
        locale: Locale::En,
    };
    let args = DeployArgs { site: true, dir: dir.path().to_path_buf(), ..DeployArgs::default() };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = deploy::run(&args, env, &mut out, &mut err);
    let err = String::from_utf8(err).unwrap();
    assert_eq!(code, exit::USAGE);
    assert!(
        err.contains("not linked") && err.contains("Fix: zarpa link") && err.contains("project_not_linked"),
        "{err}"
    );
    assert_eq!(any.calls(), 0);
}

#[test]
fn engine_fix_printed_under_error() {
    let server = engine();
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web");
        then.status(404).json_body(json!({"message": "Site not found", "code": 404, "type": "site_not_found"}));
    });
    // The billing page is on the engine's own site (a fix URL elsewhere is dropped).
    let billing = format!("{}/console/billing", server.base_url());
    server.mock(|when, then| {
        when.method(POST).path("/v1/sites");
        then.status(403).json_body(json!({
            "message": "This project's plan does not include apps with a server.", "code": 403,
            "type": "general_service_disabled", "version": "zarpa-1",
            "fix": {"id": "plan_without_functions", "kind": "upgrade_plan",
                    "summary": "Upgrade the plan, or deploy a static site", "url": billing}
        }));
    });
    let run = linked(&server, &json!({"schemaVersion": 2, "site": {"id": "web", "name": "Web", "framework": "vite"}}));
    run.write("index.html", "<h1>hi</h1>");
    let (code, out, err) = run.deploy(&server, DeployArgs { site: true, ..DeployArgs::default() });
    assert_eq!(code, exit::RUNTIME, "{out}\n{err}");
    let lines: Vec<&str> = err.lines().collect();
    let at = lines.iter().position(|l| l.contains("plan does not include")).expect("the error");
    assert_eq!(
        lines.get(at + 1).copied(),
        Some(format!("Fix: Upgrade the plan, or deploy a static site ({billing})").as_str()),
        "{err}"
    );
}

fn api(server: &MockServer) -> ProjectApi {
    ProjectApi::new(Endpoint::parse(&server.base_url()).unwrap(), "shop", KeySource::Fixed(Secret::new("zk_test")))
}

fn manifest_of(v: Value) -> manifest::Manifest {
    manifest::validate(&v, Mode::Project).unwrap()
}

#[test]
fn rooms_applied_additively_and_rerun_is_noop() {
    let m = manifest_of(json!({"schemaVersion": 2, "rooms": [
        {"id": "scene-*", "name": "Boards", "permissions": ["read(\"users\")", "update(\"users\")"], "graceSeconds": 30},
        {"id": "lobby", "permissions": ["read(\"any\")"]}
    ]}));
    let server = MockServer::start();
    let mut missing = server.mock(|when, then| {
        when.method(GET).path_matches(regex_path());
        then.status(404).json_body(json!({"message": "Room not found", "code": 404, "type": "room_not_found"}));
    });
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let create = server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/rooms").is_true(recorder(&bodies));
        then.status(201).json_body(json!({}));
    });
    let lines = zarpa_cli::apply::apply_rooms(&api(&server), &m).unwrap();
    assert_eq!(lines, ["room rule scene-*: created", "room rule lobby: created"]);
    create.assert_calls(2);
    let first: Value = serde_json::from_str(&bodies.lock().unwrap()[0]).unwrap();
    assert_eq!(
        first,
        json!({"roomId": "scene-*", "name": "Boards", "permissions": ["read(\"users\")", "update(\"users\")"], "graceSeconds": 30})
    );
    missing.delete();
    // The engine has both, as declared: nothing written.
    server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/rooms/scene-%2A");
        then.status(200).json_body(
            json!({"$id": "scene-*", "name": "Boards", "$permissions": ["update(\"users\")", "read(\"users\")"],
            "maxMembers": null, "stateWriters": "members", "graceSeconds": 30}),
        );
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/rooms/lobby");
        then.status(200).json_body(json!({"$id": "lobby", "name": "lobby", "$permissions": ["read(\"any\")"],
            "maxMembers": null, "stateWriters": "members", "graceSeconds": 30}));
    });
    let put = server.mock(|when, then| {
        when.method(PUT);
        then.status(200).json_body(json!({}));
    });
    let lines = zarpa_cli::apply::apply_rooms(&api(&server), &m).unwrap();
    assert_eq!(lines, ["room rule scene-*: unchanged", "room rule lobby: unchanged"]);
    create.assert_calls(2);
    assert_eq!(put.calls(), 0);
}

fn regex_path() -> regex::Regex {
    regex::Regex::new("^/v1/zarpa/rooms/.+$").unwrap()
}

#[test]
fn room_removed_from_manifest_is_not_deleted() {
    let server = MockServer::start();
    let delete = server.mock(|when, then| {
        when.method(DELETE);
        then.status(204);
    });
    let list = server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/rooms");
        then.status(200).json_body(json!({"total": 1, "rules": [{"$id": "old-room"}]}));
    });
    let m = manifest_of(json!({"schemaVersion": 2}));
    assert!(zarpa_cli::apply::apply_rooms(&api(&server), &m).unwrap().is_empty());
    // A rule that differs is brought in line, never deleted and re-created.
    let m = manifest_of(json!({"schemaVersion": 2, "rooms": [{"id": "lobby", "permissions": ["read(\"users\")"]}]}));
    server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/rooms/lobby");
        then.status(200).json_body(json!({"$id": "lobby", "name": "lobby", "$permissions": ["read(\"any\")"]}));
    });
    let put = server.mock(|when, then| {
        when.method(PUT)
            .path("/v1/zarpa/rooms/lobby")
            .json_body(json!({"name": "lobby", "permissions": ["read(\"users\")"]}));
        then.status(200).json_body(json!({}));
    });
    let lines = zarpa_cli::apply::apply_rooms(&api(&server), &m).unwrap();
    assert_eq!(lines, ["room rule lobby: updated"]);
    put.assert();
    assert_eq!((delete.calls(), list.calls()), (0, 0));
}

#[test]
fn function_sensitive_scope_reports_approval_and_continues() {
    let server = engine();
    server.mock(|when, then| {
        when.method(GET).path("/v1/functions/runtimes");
        then.status(200).json_body(json!({"total": 1, "runtimes": [{"$id": "node-22"}]}));
    });
    // `admin` asks for users.read: an agent's create waits for approval.
    let gated = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/functions")
            .json_body_includes(r#"{"functionId": "admin", "scopes": ["users.read"]}"#);
        then.status(202).json_body(
            json!({"message": "needs approval", "code": 202, "type": "approval_required", "approvalId": "apr_9"}),
        );
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/functions/admin");
        then.status(404).json_body(json!({"type": "function_not_found"}));
    });
    let admin_upload = server.mock(|when, then| {
        when.method(POST).path("/v1/functions/admin/deployments");
        then.status(500);
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/functions/digest").is_true(first_call_to("/v1/functions/digest"));
        then.status(404).json_body(json!({"type": "function_not_found"}));
    });
    let ok = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/functions")
            .json_body_includes(r#"{"functionId": "digest", "scopes": ["rows.read"]}"#);
        then.status(201).json_body(json!({"$id": "digest"}));
    });
    server.mock(|when, then| {
        when.method(POST).path("/v1/functions/digest/deployments");
        then.status(202).json_body(json!({"$id": "d1", "status": "ready"}));
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/functions/digest");
        then.status(200).json_body(json!({"$id": "digest", "deploymentId": "d1"}));
    });
    let f = |id: &str, scope: &str| {
        json!({"id": id, "name": id, "path": format!("fn/{id}"), "runtime": "node-22", "entrypoint": "index.js",
               "execute": ["users"], "scopes": [scope]})
    };
    let run = linked(
        &server,
        &json!({"schemaVersion": 2, "functions": [f("admin", "users.read"), f("digest", "rows.read")]}),
    );
    run.write("fn/admin/index.js", "export default () => 1;");
    run.write("fn/digest/index.js", "export default () => 2;");
    let (code, out, err) = run.deploy(&server, DeployArgs { functions: true, ..DeployArgs::default() });
    assert_eq!(code, exit::OK, "{out}\n{err}");
    gated.assert();
    ok.assert();
    assert_eq!(admin_upload.calls(), 0, "its code waits with it");
    assert!(out.contains("function admin: waits for an owner or admin to approve it (approval apr_9"), "{out}");
    assert!(out.contains("function digest: ready"), "{out}");
}

#[test]
fn platform_non_loopback_reports_approval() {
    let server = MockServer::start();
    let p = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/zarpa/console/projects/shop/platforms")
            .json_body(json!({"kind": "web", "name": "shop.example.com", "hostname": "shop.example.com"}));
        then.status(202).json_body(
            json!({"message": "needs approval", "code": 202, "type": "approval_required", "approvalId": "apr_3"}),
        );
    });
    let m = manifest_of(json!({"schemaVersion": 2, "platforms": [{"type": "web", "hostname": "shop.example.com"}]}));
    let console = ConsoleApi::new(Endpoint::parse(&server.base_url()).unwrap(), token());
    let mut out = Vec::new();
    deploy::apply_rooms_and_platforms(&api(&server), &console, &m, "shop", &mut out)
        .unwrap_or_else(|_| panic!("failed"));
    p.assert();
    let out = String::from_utf8(out).unwrap();
    assert!(
        out.contains("platform shop.example.com: waits for an owner or admin to approve it (approval apr_3)"),
        "{out}"
    );
}

/// Site `web` and function `digest` share `SHARED_SECRET` (generated on the site).
fn shared_group() -> Value {
    json!({"schemaVersion": 2,
        "site": {"id": "web", "name": "Web", "framework": "vite",
                 "variables": [{"name": "SHARED_SECRET", "generate": "hex32"}]},
        "functions": [{"id": "digest", "name": "Digest", "path": "fn/digest", "runtime": "node-22", "entrypoint": "index.js",
                       "execute": ["users"], "variables": [{"name": "SHARED_SECRET", "sameAs": "site:SHARED_SECRET"}]}]})
}

fn mock_function_exists(server: &MockServer, vars: Value) {
    server.mock(|when, then| {
        when.method(GET).path("/v1/functions/digest");
        then.status(200).json_body(json!({"$id": "digest", "deploymentId": "d1"}));
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/functions/digest/variables");
        then.status(200).json_body(json!({"total": vars.as_array().unwrap().len(), "variables": vars}));
    });
}

#[test]
fn a_new_member_never_rotates_the_existing_site_secret() {
    let server = engine();
    mock_site(&server, json!([{"$id": "s1", "key": "SHARED_SECRET", "value": "", "secret": true}]));
    mock_function_exists(&server, json!([]));
    let writes = server.mock(|when, then| {
        when.is_true(|r| r.method_str() != "GET" && r.uri().path().contains("/variables"));
        then.status(500);
    });
    let run = linked(&server, &shared_group());
    run.write("index.html", "<h1>hi</h1>");
    let (code, out, err) = run.deploy(&server, DeployArgs { site: true, ..DeployArgs::default() });
    // The site's own variable is set: the site deploys; nothing is rewritten.
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert_eq!(writes.calls(), 0, "the site's secret is never regenerated");
    run.write("fn/digest/index.js", "export default 1");
    server.mock(|when, then| {
        when.method(GET).path("/v1/functions/runtimes");
        then.status(200).json_body(json!({"total": 1, "runtimes": [{"$id": "node-22"}]}));
    });
    let (code, _, err) = run.deploy(&server, DeployArgs { functions: true, ..DeployArgs::default() });
    assert_eq!(code, exit::USAGE, "{err}");
    assert!(err.contains("SHARED_SECRET (function digest)") && err.contains("zarpa env set SHARED_SECRET"), "{err}");
    assert_eq!(writes.calls(), 0);
}

#[test]
fn a_new_shared_value_reaches_every_member_in_one_run() {
    let server = engine();
    let upload = mock_site(&server, json!([]));
    mock_function_exists(&server, json!([]));
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let set = server.mock(|when, then| {
        when.method(POST).is_true(|r| r.uri().path().ends_with("/variables")).is_true(recorder(&bodies));
        then.status(201).json_body(json!({"$id": "v"}));
    });
    let run = linked(&server, &shared_group());
    run.write("index.html", "<h1>hi</h1>");
    // Only the site is deployed; the function exists, so it gets the same value now.
    let (code, out, err) = run.deploy(&server, DeployArgs { site: true, ..DeployArgs::default() });
    assert_eq!(code, exit::OK, "{out}\n{err}");
    upload.assert();
    assert_eq!(set.calls(), 2);
    let values: Vec<String> = bodies
        .lock()
        .unwrap()
        .iter()
        .filter_map(|b| serde_json::from_str::<Value>(b).unwrap()["value"].as_str().map(str::to_string))
        .collect();
    assert_eq!(values[0], values[1]);
    assert!(out.contains("function digest variable SHARED_SECRET: set"), "{out}");
}

#[test]
fn a_server_key_is_minted_only_when_written() {
    let server = engine();
    server.mock(|when, then| {
        when.method(GET).path("/v1/functions/runtimes");
        then.status(200).json_body(json!({"total": 1, "runtimes": [{"$id": "node-22"}]}));
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/functions/admin");
        then.status(404).json_body(json!({"type": "function_not_found"}));
    });
    server.mock(|when, then| {
        when.method(POST).path("/v1/functions");
        then.status(202).json_body(
            json!({"message": "needs approval", "code": 202, "type": "approval_required", "approvalId": "apr_k"}),
        );
    });
    let mint = server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/projects/shop/keys");
        then.status(201).json_body(json!({"secret": "zk_minted"}));
    });
    let m = json!({"schemaVersion": 2, "serverKey": {"scopes": ["documents.read"]},
        "functions": [{"id": "admin", "name": "Admin", "path": "fn/admin", "runtime": "node-22", "entrypoint": "index.js",
                       "execute": ["users"], "scopes": ["users.read"],
                       "variables": [{"name": "SERVER_KEY", "from": "serverKey"}]}]});
    let run = linked(&server, &m);
    run.write("fn/admin/index.js", "export default 1");
    let (code, out, err) = run.deploy(&server, DeployArgs { functions: true, ..DeployArgs::default() });
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("approval apr_k"), "{out}");
    assert_eq!(mint.calls(), 0, "the function waits for approval: no key is minted and lost");
}

/// comunidad's shape: the site's `SITE_URL` comes from the site's address,
/// and function `digest` shares it (and a generated secret) by `sameAs`.
fn site_url_group() -> Value {
    json!({"schemaVersion": 2,
        "site": {"id": "web", "name": "Web", "framework": "vite", "variables": [
            {"name": "DIGEST_SECRET", "generate": "hex32"},
            {"name": "SITE_URL", "secret": false, "from": "siteUrl"}]},
        "functions": [{"id": "digest", "name": "Digest", "path": "fn/digest", "runtime": "node-22",
                       "entrypoint": "index.js", "execute": ["users"], "variables": [
            {"name": "DIGEST_SECRET", "sameAs": "site:DIGEST_SECRET"},
            {"name": "SITE_URL", "secret": false, "sameAs": "site:SITE_URL"}]}]})
}

fn mock_runtimes(server: &MockServer) {
    server.mock(|when, then| {
        when.method(GET).path("/v1/functions/runtimes");
        then.status(200).json_body(json!({"total": 1, "runtimes": [{"$id": "node-22"}]}));
    });
}

/// `GET path` answers 404 until `created` is set, then `found`.
fn mock_until_created(server: &MockServer, path: &'static str, created: &Arc<AtomicBool>, found: Value) {
    let before = Arc::clone(created);
    server.mock(|when, then| {
        when.method(GET).path(path).is_true(move |_| !before.load(Ordering::SeqCst));
        then.status(404).json_body(json!({"type": "not_found"}));
    });
    let after = Arc::clone(created);
    server.mock(|when, then| {
        when.method(GET).path(path).is_true(move |_| after.load(Ordering::SeqCst));
        then.status(200).json_body(found);
    });
}

/// A creating `POST path` that flips `created`.
fn mock_create(server: &MockServer, path: &'static str, created: &Arc<AtomicBool>, answer: Value) {
    let flag = Arc::clone(created);
    server.mock(|when, then| {
        when.method(POST).path(path).is_true(move |_| {
            flag.store(true, Ordering::SeqCst);
            true
        });
        then.status(201).json_body(answer);
    });
}

fn bodies_of(store: &Arc<Mutex<Vec<String>>>) -> Vec<Value> {
    store.lock().unwrap().iter().map(|b| serde_json::from_str(b).unwrap()).collect()
}

/// C-1 (T2 report): on a first `--functions --site` deploy the function's
/// `sameAs` of the site's URL got "" (functions deploy before the site).
/// The site is now created first, so both get the real address, without a
/// trailing slash (C-2).
#[test]
fn first_deploy_gives_a_function_the_site_url_it_shares() {
    let server = engine();
    mock_runtimes(&server);
    let site_created = Arc::new(AtomicBool::new(false));
    let mut site = site_json();
    site["url"] = json!("http://web-abc123.sites.localhost");
    mock_until_created(&server, "/v1/sites/web", &site_created, site.clone());
    mock_create(&server, "/v1/sites", &site_created, site);
    server.mock(|when, then| {
        when.method(POST).path("/v1/sites/web/deployments");
        then.status(202).json_body(json!({"$id": "d1", "status": "ready", "previewUrl": SITE_URL}));
    });
    let fn_created = Arc::new(AtomicBool::new(false));
    mock_until_created(&server, "/v1/functions/digest", &fn_created, json!({"$id": "digest", "deploymentId": "d1"}));
    mock_create(&server, "/v1/functions", &fn_created, json!({"$id": "digest"}));
    server.mock(|when, then| {
        when.method(POST).path("/v1/functions/digest/deployments");
        then.status(202).json_body(json!({"$id": "d1", "status": "ready"}));
    });
    let (site_vars, fn_vars) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
    server.mock(|when, then| {
        when.method(POST).path("/v1/sites/web/variables").is_true(recorder(&site_vars));
        then.status(201).json_body(json!({"$id": "v"}));
    });
    server.mock(|when, then| {
        when.method(POST).path("/v1/functions/digest/variables").is_true(recorder(&fn_vars));
        then.status(201).json_body(json!({"$id": "v"}));
    });
    let run = linked(&server, &site_url_group());
    run.write("index.html", "<h1>hi</h1>");
    run.write("fn/digest/index.js", "export default 1");
    let (code, out, err) = run.deploy(&server, DeployArgs { functions: true, site: true, ..DeployArgs::default() });
    assert_eq!(code, exit::OK, "{out}\n{err}");
    let want = format!("http://web-abc123.sites.localhost:{}", server.port());
    let (site_vars, fn_vars) = (bodies_of(&site_vars), bodies_of(&fn_vars));
    let by = |list: &[Value], k: &str| list.iter().find(|b| b["key"] == k).unwrap()["value"].clone();
    assert_eq!(by(&fn_vars, "SITE_URL"), json!(want), "the function gets the site's address");
    assert_eq!(by(&site_vars, "SITE_URL"), json!(want));
    assert_eq!(by(&fn_vars, "DIGEST_SECRET"), by(&site_vars, "DIGEST_SECRET"));
    assert_eq!(out.matches("site web: created").count(), 1, "{out}");
    assert!(!out.contains("site web: unchanged"), "created once, reported once: {out}");
}

/// The engine as a later deploy finds it: the site exists with its URL;
/// `digest` exists with `fn_site_url` (and the shared secret).
fn later_deploy(site_exists: bool, fn_site_url: &str) -> (MockServer, Run) {
    let server = engine();
    mock_runtimes(&server);
    if site_exists {
        mock_site(
            &server,
            json!([{"$id": "s1", "key": "DIGEST_SECRET", "value": "", "secret": true},
                   {"$id": "s2", "key": "SITE_URL", "value": SITE_URL, "secret": false}]),
        );
    } else {
        server.mock(|when, then| {
            when.method(GET).path("/v1/sites/web");
            then.status(404).json_body(json!({"type": "site_not_found"}));
        });
    }
    mock_function_exists(
        &server,
        json!([{"$id": "f1", "key": "DIGEST_SECRET", "value": "", "secret": true},
               {"$id": "f2", "key": "SITE_URL", "value": fn_site_url, "secret": false}]),
    );
    server.mock(|when, then| {
        when.method(PUT).path("/v1/functions/digest");
        then.status(200).json_body(json!({"$id": "digest", "deploymentId": "d1"}));
    });
    server.mock(|when, then| {
        when.method(POST).path("/v1/functions/digest/deployments");
        then.status(202).json_body(json!({"$id": "d1", "status": "ready"}));
    });
    let run = linked(&server, &site_url_group());
    run.write("fn/digest/index.js", "export default 1");
    (server, run)
}

/// A value an earlier deploy left empty (or wrote with a trailing slash)
/// is filled in on the next deploy, from the site that exists now.
#[test]
fn a_later_deploy_fills_an_empty_shared_site_url() {
    for stale in ["", "https://web-abc123.sites.test/"] {
        let (server, run) = later_deploy(true, stale);
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let put = server.mock(|when, then| {
            when.method(PUT).path("/v1/functions/digest/variables/f2").is_true(recorder(&bodies));
            then.status(200).json_body(json!({"$id": "f2"}));
        });
        let (code, out, err) = run.deploy(&server, DeployArgs { functions: true, ..DeployArgs::default() });
        assert_eq!(code, exit::OK, "{out}\n{err}");
        put.assert();
        assert_eq!(bodies_of(&bodies)[0]["value"], SITE_URL, "{stale:?}");
        assert!(out.contains("function digest variable SITE_URL: set"), "{out}");
    }
}

/// An address of another host was set by a person (a custom domain): kept.
#[test]
fn a_later_deploy_keeps_a_site_url_a_person_set() {
    let (server, run) = later_deploy(true, "https://news.example.com");
    let writes = server.mock(|when, then| {
        when.is_true(|r| r.method_str() != "GET" && r.uri().path().contains("/variables"));
        then.status(500);
    });
    let (code, out, err) = run.deploy(&server, DeployArgs { functions: true, ..DeployArgs::default() });
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert_eq!(writes.calls(), 0);
    assert!(out.contains("function digest variable SITE_URL: kept"), "{out}");
}

/// No site yet and none deployed now: nothing (no empty value) is written.
#[test]
fn without_a_site_the_shared_site_url_is_not_written_empty() {
    let (server, run) = later_deploy(false, "");
    let writes = server.mock(|when, then| {
        when.is_true(|r| r.method_str() != "GET" && r.uri().path().contains("/variables"));
        then.status(500);
    });
    let (code, out, err) = run.deploy(&server, DeployArgs { functions: true, ..DeployArgs::default() });
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert_eq!(writes.calls(), 0);
    assert!(out.contains("function digest variable SITE_URL: not set yet"), "{out}");
}
