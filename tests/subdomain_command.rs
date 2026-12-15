//! `zarpa site subdomain` against a mocked engine: the human output, the
//! `--json` objects (success and error) and the exit codes.
use httpmock::MockServer;
use httpmock::prelude::*;
use serde_json::{Value, json};
use std::path::PathBuf;
use zarpa_cli::commands::CliEnv;
use zarpa_cli::commands::subdomain::{self, SubdomainAction, SubdomainArgs};
use zarpa_cli::endpoint::Endpoint;
use zarpa_cli::envfile::ProjectFile;
use zarpa_cli::exit;
use zarpa_cli::http::Secret;
use zarpa_cli::locale::Locale;
use zarpa_cli::proof::Proofs;

struct World {
    _base: tempfile::TempDir,
    config: tempfile::TempDir,
    dir: PathBuf,
}

fn world(server: &MockServer) -> World {
    let base = tempfile::tempdir().unwrap();
    let config = tempfile::tempdir().unwrap();
    let dir = base.path().join("app");
    std::fs::create_dir(&dir).unwrap();
    ProjectFile { endpoint: server.base_url(), project_id: "shop".into(), org_id: "o".into(), pending: false }
        .write(&dir)
        .unwrap();
    Proofs::new(config.path()).record("shop", "o", &Endpoint::parse(&server.base_url()).unwrap(), &dir).unwrap();
    World { _base: base, config, dir }
}

/// Capabilities with sites, and a session key with `sites.write`.
fn engine(server: &MockServer) {
    server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/capabilities");
        then.status(200).json_body(json!({"version": "zarpa-0.1.0", "capabilities": ["sites"]}));
    });
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/projects/shop/session-key");
        then.status(201)
            .json_body(json!({"keyId": "k", "secret": "zk_session", "scopes": ["sites.write"], "expiresAt": null}));
    });
}

fn status(label: Value) -> Value {
    json!({
        "siteId": "web", "label": label,
        "host": if label.is_null() { Value::Null } else { json!("mi-tiendita.onzarpa.com") },
        "url": if label.is_null() { Value::Null } else { json!("https://mi-tiendita.onzarpa.com") },
        "defaultHost": "web-k3j7xq.onzarpa.com", "defaultUrl": "https://web-k3j7xq.onzarpa.com",
        "renames": {"limit": 2, "used": 1, "remaining": 1, "windowDays": 30, "resetsAt": "2027-01-13T00:00:00Z"},
        "organization": {"used": 1, "limit": 5}, "holdDays": 30
    })
}

fn run(
    server: &MockServer,
    world: &World,
    action: SubdomainAction,
    site: Option<&str>,
    json: bool,
) -> (i32, String, String) {
    let args = SubdomainArgs {
        action,
        site: site.map(str::to_string),
        dir: world.dir.clone(),
        endpoint: None,
        project: None,
        json,
    };
    let env = CliEnv {
        token: Ok(Secret::new(format!("zat_{}", "d1".repeat(24)))),
        token_endpoint: None,
        endpoint: Some(server.base_url()),
        config_dir: Some(world.config.path().to_path_buf()),
        locale: Locale::En,
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = subdomain::run(&args, env, &mut out, &mut err);
    (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
}

#[test]
fn show_json_is_the_engine_status() {
    let server = MockServer::start();
    engine(&server);
    let get = server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web/subdomain");
        then.status(200).json_body(status(json!("mi-tiendita")));
    });
    let w = world(&server);
    let (code, out, _) = run(&server, &w, SubdomainAction::Show, Some("web"), true);
    assert_eq!(code, exit::OK);
    get.assert();
    let v: Value = serde_json::from_str(out.trim()).expect("one JSON object");
    assert_eq!(v, status(json!("mi-tiendita")));
}

#[test]
fn choose_folds_the_label_and_prints_its_url() {
    let server = MockServer::start();
    engine(&server);
    let put = server.mock(|when, then| {
        when.method(PUT).path("/v1/sites/web/subdomain").json_body(json!({"label": "mi-tiendita"}));
        then.status(200).json_body(status(json!("mi-tiendita")));
    });
    let w = world(&server);
    let (code, out, err) = run(&server, &w, SubdomainAction::Choose("Mi-Tiendita".into()), Some("web"), false);
    assert_eq!(code, exit::OK, "stderr: {err}");
    put.assert();
    assert!(out.contains("site web: https://mi-tiendita.onzarpa.com"), "{out}");
    assert!(out.contains("default: https://web-k3j7xq.onzarpa.com"), "{out}");
}

#[test]
fn a_refused_label_prints_the_engine_error_and_fix_as_json() {
    let server = MockServer::start();
    engine(&server);
    server.mock(|when, then| {
        when.method(PUT).path("/v1/sites/web/subdomain");
        then.status(409).json_body(json!({
            "type": "domain_already_exists",
            "message": "that label is reserved",
            "fix": {"id": "pick_another_label", "kind": "console", "summary": "choose another label in the console"}
        }));
    });
    let w = world(&server);
    let (code, out, _) = run(&server, &w, SubdomainAction::Choose("shop42".into()), Some("web"), true);
    assert_eq!(code, exit::RUNTIME);
    let v: Value = serde_json::from_str(out.trim()).expect("error object");
    assert_eq!(v["error"]["type"], "domain_already_exists");
    assert_eq!(v["error"]["message"], "that label is reserved");
    assert!(v["error"]["fix"].is_object(), "{v}");
}

#[test]
fn a_project_limit_error_carries_the_limit() {
    let server = MockServer::start();
    engine(&server);
    server.mock(|when, then| {
        when.method(PUT).path("/v1/sites/web/subdomain");
        then.status(403).json_body(json!({
            "type": "project_limit_exceeded", "message": "no more renames",
            "limit": {"key": "site_subdomain_renames", "used": 2, "cap": 2}
        }));
    });
    let w = world(&server);
    let (code, out, _) = run(&server, &w, SubdomainAction::Choose("shop42".into()), Some("web"), true);
    assert_eq!(code, exit::RUNTIME);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["error"]["limit"]["cap"], 2);
}

#[test]
fn check_exits_1_when_the_label_is_taken() {
    let server = MockServer::start();
    engine(&server);
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web/subdomain/availability").query_param("label", "shop42");
        then.status(200).json_body(json!({
            "label": "shop42", "available": false, "reason": "taken", "message": "in use by another site"
        }));
    });
    let w = world(&server);
    let (code, out, _) = run(&server, &w, SubdomainAction::Check("shop42".into()), Some("web"), false);
    assert_eq!(code, exit::RUNTIME);
    assert!(out.contains("shop42: not available (taken)"), "{out}");
}

#[test]
fn an_invalid_label_is_refused_before_any_request() {
    let server = MockServer::start();
    let caps = server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/capabilities");
        then.status(200);
    });
    let w = world(&server);
    let (code, out, err) = run(&server, &w, SubdomainAction::Choose("mi-tienda".into()), Some("web"), true);
    assert_eq!(code, exit::USAGE);
    caps.assert_calls(0);
    assert!(out.contains("\"domain_invalid\""), "{out}");
    assert!(err.is_empty());
}

#[test]
fn release_prints_the_status_without_a_label() {
    let server = MockServer::start();
    engine(&server);
    server.mock(|when, then| {
        when.method(DELETE).path("/v1/sites/web/subdomain");
        then.status(200).json_body(status(Value::Null));
    });
    let w = world(&server);
    let (code, out, _) = run(&server, &w, SubdomainAction::Release, Some("web"), false);
    assert_eq!(code, exit::OK);
    assert!(out.contains("site web: no chosen label"), "{out}");
}

#[test]
fn no_site_is_a_usage_error() {
    let server = MockServer::start();
    let w = world(&server);
    let (code, _, err) = run(&server, &w, SubdomainAction::Show, None, false);
    assert_eq!(code, exit::USAGE);
    assert!(!err.is_empty(), "the refusal is printed");
}
