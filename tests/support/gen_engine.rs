//! A mock engine for deploys with generated variables (shared by the
//! `deploy_generate*` tests): site `web` and function `digest`, uploads
//! that succeed, and a generate route answering what a test asks.
#![allow(dead_code)]
use httpmock::prelude::*;
use httpmock::{HttpMockRequest, Mock, MockServer};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use zarpa_cli::commands::CliEnv;
use zarpa_cli::commands::deploy::{self, DeployArgs};
use zarpa_cli::commands::hosting::Wait;
use zarpa_cli::endpoint::Endpoint;
use zarpa_cli::envfile::ProjectFile;
use zarpa_cli::http::Secret;
use zarpa_cli::locale::Locale;
use zarpa_cli::proof::Proofs;

/// A value the engine must never send and the CLI must never print.
pub const SENTINEL: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c4b5a69788796a5b4c3d2e1f0";
pub const SCOPES: [&str; 4] = ["functions.read", "functions.write", "sites.read", "sites.write"];

pub struct Run {
    pub _config: tempfile::TempDir,
    pub dir: tempfile::TempDir,
}

pub fn linked(server: &MockServer, m: &Value) -> Run {
    let config = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("zarpa.json"), m.to_string()).unwrap();
    std::fs::write(dir.path().join("index.html"), "<h1>hi</h1>").unwrap();
    std::fs::create_dir_all(dir.path().join("fn/digest")).unwrap();
    std::fs::write(dir.path().join("fn/digest/index.js"), "export default 1").unwrap();
    ProjectFile { endpoint: server.base_url(), project_id: "shop".into(), org_id: "o".into(), pending: false }
        .write(dir.path())
        .unwrap();
    let ep = Endpoint::parse(&server.base_url()).unwrap();
    Proofs::new(config.path()).record("shop", "o", &ep, dir.path()).unwrap();
    Run { _config: config, dir }
}

pub fn deploy(server: &MockServer, run: &Run, site: bool, functions: bool) -> (i32, String, String) {
    let env = CliEnv {
        token: Ok(Secret::new(format!("zat_{}", "d5".repeat(24)))),
        token_endpoint: None,
        endpoint: Some(server.base_url()),
        config_dir: Some(PathBuf::from(run._config.path())),
        locale: Locale::En,
    };
    let args = DeployArgs {
        site,
        functions,
        dir: run.dir.path().to_path_buf(),
        wait: Wait { interval: Duration::from_millis(1), timeout: Duration::from_secs(10) },
        ..DeployArgs::default()
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = deploy::run(&args, env, &mut out, &mut err);
    (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
}

/// The engine: capabilities, session key, site `web` and function `digest`
/// existing with `site_vars`/`fn_vars`, working uploads.
pub fn engine(site_vars: Value, fn_vars: Value) -> MockServer {
    let server = MockServer::start();
    let site = json!({"$id": "web", "name": "Web", "framework": "vite", "deploymentId": "d1", "url": "https://web.test",
        "installCommand": "", "buildCommand": "", "outputDirectory": "./", "adapter": "static"});
    let gets = [
        (
            "/v1/zarpa/capabilities",
            json!({"version": "zarpa-1", "capabilities": ["db", "sites", "functions", "site-apps"]}),
        ),
        ("/v1/sites/web", site.clone()),
        ("/v1/sites/web/variables", json!({"total": 0, "variables": site_vars})),
        (
            "/v1/functions/digest",
            json!({"$id": "digest", "deploymentId": "d1", "name": "Digest", "runtime": "node-22"}),
        ),
        ("/v1/functions/digest/variables", json!({"total": 0, "variables": fn_vars})),
        ("/v1/functions/runtimes", json!({"total": 1, "runtimes": [{"$id": "node-22"}]})),
    ];
    for (path, body) in gets {
        server.mock(|when, then| {
            when.method(GET).path(path);
            then.status(200).json_body(body);
        });
    }
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/projects/shop/session-key");
        then.status(201).json_body(json!({"keyId": "k", "secret": "zk_session", "scopes": SCOPES, "expiresAt": null}));
    });
    for path in ["/v1/sites/web", "/v1/functions/digest"] {
        server.mock(|when, then| {
            when.method(PUT).path(path);
            then.status(200).json_body(site.clone());
        });
    }
    for path in ["/v1/sites/web/deployments", "/v1/functions/digest/deployments"] {
        server.mock(|when, then| {
            when.method(POST).path(path);
            then.status(202).json_body(json!({"$id": "d1", "status": "ready", "previewUrl": "https://web.test"}));
        });
    }
    server
}

pub fn recorder(store: &Arc<Mutex<Vec<Value>>>) -> impl Fn(&HttpMockRequest) -> bool + Send + Sync + 'static {
    let store = Arc::clone(store);
    move |req| {
        store.lock().unwrap().push(serde_json::from_slice(&req.body_vec()).unwrap_or(Value::Null));
        true
    }
}

/// `POST <target>/variables/generate` answering `status` with `body`.
pub fn generate_route<'a>(
    server: &'a MockServer,
    target: &str,
    status: u16,
    body: Value,
    seen: &Arc<Mutex<Vec<Value>>>,
) -> Mock<'a> {
    server.mock(|when, then| {
        when.method(POST).path(format!("/v1/{target}/variables/generate")).is_true(recorder(seen));
        then.status(status).json_body(body);
    })
}

pub fn created(key: &str, kind: &str) -> Value {
    // A careless engine that echoes the value: the CLI must not print it.
    json!({"key": key, "variableId": "v1", "kind": kind, "length": 64, "fingerprint": "1a2b3c4d",
           "createdAt": "2026-12-14T10:00:00Z", "regenerated": false, "value": SENTINEL})
}

/// Plain variable writes (a value in the body) answered 201.
pub fn plain_writes(server: &MockServer) -> Mock<'_> {
    server.mock(|when, then| {
        when.method(POST).path_matches(regex::Regex::new("/variables$").unwrap());
        then.status(201).json_body(json!({"$id": "v"}));
    })
}
