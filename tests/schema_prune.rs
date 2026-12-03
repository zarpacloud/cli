//! `zarpa schema diff` and `zarpa schema prune` against a mock engine.
use httpmock::prelude::*;
use httpmock::{HttpMockRequest, MockServer};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use zarpa_cli::commands::CliEnv;
use zarpa_cli::commands::schema::{self, SchemaAction, SchemaArgs};
use zarpa_cli::endpoint::Endpoint;
use zarpa_cli::envfile::ProjectFile;
use zarpa_cli::exit;
use zarpa_cli::http::Secret;
use zarpa_cli::locale::Locale;
use zarpa_cli::proof::Proofs;

fn manifest() -> Value {
    json!({"schemaVersion": 2, "collections": [{
        "id": "notes", "name": "Notes", "documentSecurity": true, "permissions": [],
        "attributes": [
            {"key": "title", "type": "string", "required": true, "size": 200},
            {"key": "body", "type": "string", "required": false, "size": 5000}
        ],
        "indexes": [{"key": "by_title", "type": "key", "attributes": ["title"]}]
    }]})
}

fn attr(key: &str, ty: &str, size: Option<i64>) -> Value {
    let mut a = json!({"key": key, "type": ty, "required": true, "array": false, "status": "available"});
    if let Some(s) = size {
        a["size"] = json!(s);
    }
    a
}

/// The project: `title` became an integer, `body` is missing, `old` and
/// `by_old` and collection `legacy` and bucket `avatars` are extra.
fn drifted() -> (Value, Value) {
    let notes = json!({
        "$id": "notes", "name": "Notes", "$permissions": [], "documentSecurity": true, "enabled": true,
        "attributes": [attr("title", "integer", None), attr("old", "string", Some(10))],
        "indexes": [
            {"key": "by_title", "type": "key", "attributes": ["title"], "orders": [], "status": "available"},
            {"key": "by_old", "type": "key", "attributes": ["old"], "orders": [], "status": "available"}
        ]
    });
    let legacy = json!({"$id": "legacy", "name": "Legacy", "$permissions": [], "documentSecurity": false, "attributes": [], "indexes": []});
    let avatars = json!({"$id": "avatars", "name": "Avatars", "$permissions": [], "fileSecurity": false,
        "maximumFileSize": 1000, "allowedFileExtensions": []});
    (json!({"total": 2, "collections": [notes, legacy]}), json!({"total": 1, "buckets": [avatars]}))
}

fn engine(server: &MockServer, collections: Value, buckets: Value) {
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/projects/shop/session-key");
        then.status(201).json_body(json!({"keyId": "k", "secret": "zk_session", "scopes": [], "expiresAt": null}));
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/databases/main");
        then.status(200).json_body(json!({"$id": "main", "name": "Main"}));
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/databases/main/collections");
        then.status(200).json_body(collections);
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/storage/buckets");
        then.status(200).json_body(buckets);
    });
}

struct World {
    config: tempfile::TempDir,
    dir: tempfile::TempDir,
}

fn world(server: &MockServer, m: &Value) -> World {
    let config = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("zarpa.json"), m.to_string()).unwrap();
    ProjectFile { endpoint: server.base_url(), project_id: "shop".into(), org_id: "o".into(), pending: false }
        .write(dir.path())
        .unwrap();
    Proofs::new(config.path()).record("shop", "o", &Endpoint::parse(&server.base_url()).unwrap(), dir.path()).unwrap();
    World { config, dir }
}

impl World {
    fn run(&self, server: &MockServer, action: SchemaAction, yes: bool, json: bool) -> (i32, String, String) {
        let env = CliEnv {
            token: Ok(Secret::new(format!("zat_{}", "a9".repeat(24)))),
            token_endpoint: None,
            endpoint: Some(server.base_url()),
            config_dir: Some(self.config.path().to_path_buf()),
            locale: Locale::En,
        };
        let args = SchemaArgs {
            action,
            dir: PathBuf::from(self.dir.path()),
            project: None,
            endpoint: None,
            json,
            yes,
            all_undeclared: false,
            interactive: false,
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = schema::run(&args, env, &mut out, &mut err);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }
}

#[test]
fn diff_reports_extra_missing_and_changed_attributes() {
    let server = MockServer::start();
    let (c, b) = drifted();
    engine(&server, c, b);
    let w = world(&server, &manifest());
    let (code, out, err) = w.run(&server, SchemaAction::Diff, false, true);
    assert_eq!(code, exit::RUNTIME, "{out}\n{err}");
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["missing"], json!(["create attribute notes.body"]));
    assert_eq!(v["changed"][0]["target"], "notes.title");
    assert_eq!(
        v["extra"],
        json!([
            "collections/notes/attributes/old",
            "collections/notes/indexes/by_old",
            "collections/legacy",
            "buckets/avatars"
        ])
    );
    let (_, human, _) = w.run(&server, SchemaAction::Diff, false, false);
    assert!(human.contains("+ create attribute notes.body") && human.contains("! notes.title"), "{human}");
    assert!(human.contains("never changed in place") && human.contains("- buckets/avatars"), "{human}");
}

#[test]
fn diff_exit_code_1_when_drift() {
    let server = MockServer::start();
    let notes = json!({
        "$id": "notes", "name": "Notes", "$permissions": [], "documentSecurity": true,
        "attributes": [attr("title", "string", Some(200)), {"key": "body", "type": "string", "required": false, "array": false, "size": 5000, "status": "available"}],
        "indexes": [{"key": "by_title", "type": "key", "attributes": ["title"], "orders": [], "status": "available"}]
    });
    engine(&server, json!({"total": 1, "collections": [notes]}), json!({"total": 0, "buckets": []}));
    let w = world(&server, &manifest());
    let (code, out, err) = w.run(&server, SchemaAction::Diff, false, false);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("in sync"), "{out}");
    let server = MockServer::start();
    let (c, b) = drifted();
    engine(&server, c, b);
    let w = world(&server, &manifest());
    assert_eq!(w.run(&server, SchemaAction::Diff, false, false).0, 1);
}

fn recorder(store: &Arc<Mutex<Vec<String>>>) -> impl Fn(&HttpMockRequest) -> bool + Send + Sync + 'static {
    let store = Arc::clone(store);
    move |req| {
        store.lock().unwrap().push(req.uri().path().to_string());
        true
    }
}

#[test]
fn prune_with_agent_token_creates_one_approval_per_removal_and_prints_ids() {
    let server = MockServer::start();
    let (c, b) = drifted();
    engine(&server, c, b);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let deletes = server.mock(|when, then| {
        when.method(DELETE).is_true(recorder(&seen));
        then.status(202).json_body(
            json!({"message": "needs approval", "code": 202, "type": "approval_required", "approvalId": "apr_x"}),
        );
    });
    let w = world(&server, &manifest());
    // Without --yes (and no terminal) nothing is removed.
    let (code, out, err) = w.run(&server, SchemaAction::Prune, false, false);
    assert_eq!(code, exit::USAGE, "{out}\n{err}");
    assert_eq!(deletes.calls(), 0);
    let (code, out, err) = w.run(&server, SchemaAction::Prune, true, false);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert_eq!(
        *seen.lock().unwrap(),
        [
            "/v1/databases/main/collections/notes/indexes/by_old",
            "/v1/databases/main/collections/notes/attributes/old",
            "/v1/databases/main/collections/legacy"
        ],
        "zarpa.json declares no buckets: the bucket is left alone"
    );
    assert_eq!(out.matches("waits for an owner or admin to approve it (approval apr_x)").count(), 3, "{out}");
    let (_, out, _) = w.run(&server, SchemaAction::Prune, true, true);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(
        v["removals"][0],
        json!({"target": "collections/notes/indexes/by_old", "status": "approval", "approvalId": "apr_x"})
    );
}

#[test]
fn prune_never_changes_types_in_place() {
    let server = MockServer::start();
    let (c, b) = drifted();
    engine(&server, c, b);
    let seen = Arc::new(Mutex::new(Vec::new()));
    server.mock(|when, then| {
        when.method(DELETE).is_true(recorder(&seen));
        then.status(204);
    });
    let writes = server.mock(|when, then| {
        when.is_true(|r| {
            matches!(r.method_str(), "POST" | "PUT" | "PATCH") && r.uri().path().starts_with("/v1/databases")
        });
        then.status(500);
    });
    let w = world(&server, &manifest());
    let (code, out, err) = w.run(&server, SchemaAction::Prune, true, false);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(err.contains("notes.title") && err.contains("never changed in place"), "{err}");
    assert!(!seen.lock().unwrap().iter().any(|p| p.ends_with("/title")));
    assert_eq!(writes.calls(), 0, "no create or update: prune only removes");
    assert!(out.contains("collections/legacy: removed"), "{out}");
}

#[test]
fn prune_never_touches_kinds_zarpa_json_does_not_manage() {
    let server = MockServer::start();
    let (c, b) = drifted();
    engine(&server, c, b);
    let deletes = server.mock(|when, then| {
        when.method(DELETE);
        then.status(204);
    });
    // A site-only zarpa.json: no collections, no buckets.
    let site_only = json!({"schemaVersion": 2, "site": {"id": "web", "name": "Web", "framework": "vite"}});
    let w = world(&server, &site_only);
    let (code, out, err) = w.run(&server, SchemaAction::Prune, true, false);
    assert_eq!(code, exit::USAGE, "{out}\n{err}");
    assert!(err.contains("declares no collections and buckets") && err.contains("--all-undeclared"), "{err}");
    assert_eq!(deletes.calls(), 0);
    // Collections declared, buckets not: the bucket is left alone.
    let w = world(&server, &manifest());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut d = deletes;
    d.delete();
    server.mock(|when, then| {
        when.method(DELETE).is_true(recorder(&seen));
        then.status(204);
    });
    let (code, _, err) = w.run(&server, SchemaAction::Prune, true, false);
    assert_eq!(code, exit::OK, "{err}");
    assert!(!seen.lock().unwrap().iter().any(|p| p.contains("/storage/buckets")), "{:?}", seen.lock().unwrap());
    assert!(err.contains("left alone") && err.contains("buckets/avatars"), "{err}");
}
