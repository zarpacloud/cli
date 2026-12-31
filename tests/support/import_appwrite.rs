//! Shared by the `zarpa import appwrite` tests: two mock servers, the
//! Appwrite source and the Zarpa target.
#![allow(dead_code)] // Each test binary uses a part of it.
use httpmock::prelude::*;
use httpmock::{HttpMockRequest, Mock, MockServer};
use serde_json::{Value, json};
use std::io::Cursor;
use std::sync::{Arc, Mutex};
use zarpa_cli::commands::CliEnv;
use zarpa_cli::commands::import::{self, ImportArgs};
use zarpa_cli::endpoint::Endpoint;
use zarpa_cli::envfile::ProjectFile;
use zarpa_cli::http::Secret;
use zarpa_cli::locale::Locale;
use zarpa_cli::proof::Proofs;

pub const KEY: &str = "standard_source_key_123";
pub const ARGON: &str = "$argon2id$v=19$m=65536,t=4,p=3$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaA";
pub const BCRYPT: &str = "$2y$10$abcdefghijklmnopqrstuuJ0qKXc8Jz8lU1h3m1C5nB2pQnB3sL7u";

pub struct World {
    pub config: tempfile::TempDir,
    pub dir: tempfile::TempDir,
}

pub fn world(target: &MockServer) -> World {
    let config = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    ProjectFile { endpoint: target.base_url(), project_id: "shop".into(), org_id: "o".into(), pending: false }
        .write(dir.path())
        .unwrap();
    Proofs::new(config.path()).record("shop", "o", &Endpoint::parse(&target.base_url()).unwrap(), dir.path()).unwrap();
    target.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/projects/shop/session-key");
        then.status(201).json_body(json!({"keyId": "k", "secret": "zk_session", "scopes": [], "expiresAt": null}));
    });
    World { config, dir }
}

impl World {
    pub fn args(&self, source: &MockServer, only: &str) -> ImportArgs {
        ImportArgs {
            endpoint: source.base_url(),
            project: "legacy".into(),
            only: Some(only.into()),
            yes: true,
            dir: self.dir.path().to_path_buf(),
            key_env: Some(KEY.into()),
            ..ImportArgs::default()
        }
    }

    pub fn run(&self, target: &MockServer, a: &ImportArgs) -> (i32, String, String) {
        let env = CliEnv {
            token: Ok(Secret::new(format!("zat_{}", "c4".repeat(24)))),
            token_endpoint: None,
            endpoint: Some(target.base_url()),
            config_dir: Some(self.config.path().to_path_buf()),
            locale: Locale::En,
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = import::run(a, env, &mut Cursor::new(Vec::new()), &mut out, &mut err);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    pub fn state(&self) -> String {
        std::fs::read_to_string(self.dir.path().join(".zarpa/import.json")).unwrap_or_default()
    }
}

/// A source list route answering `body`, checking the key and project.
pub fn source_get<'a>(s: &'a MockServer, path: &str, body: Value) -> Mock<'a> {
    s.mock(|when, then| {
        when.method(GET).path(path.to_string()).header("x-appwrite-key", KEY).header("x-appwrite-project", "legacy");
        then.status(200).json_body(body);
    })
}

pub fn empty_lists(s: &MockServer) {
    source_get(s, "/v1/databases", json!({"total": 0, "databases": []}));
    source_get(s, "/v1/storage/buckets", json!({"total": 0, "buckets": []}));
}

pub fn recorder(
    store: &Arc<Mutex<Vec<(String, String)>>>,
) -> impl Fn(&HttpMockRequest) -> bool + Send + Sync + 'static {
    let store = Arc::clone(store);
    move |req| {
        store
            .lock()
            .unwrap()
            .push((req.uri().path().to_string(), String::from_utf8_lossy(&req.body_vec()).into_owned()));
        true
    }
}

pub fn target_create<'a>(t: &'a MockServer, bodies: &Arc<Mutex<Vec<(String, String)>>>) -> Mock<'a> {
    t.mock(|when, then| {
        when.is_true(|r| matches!(r.method_str(), "POST" | "PUT" | "PATCH") && !r.uri().path().contains("session-key"))
            .is_true(recorder(bodies));
        then.status(201).json_body(json!({"$id": "x"}));
    })
}

pub fn notes_collection() -> Value {
    json!({"$id": "notes", "name": "Notes", "$permissions": ["read(\"users\")", "create(\"users\")"], "documentSecurity": true,
        "enabled": true,
        "attributes": [{"key": "title", "type": "string", "size": 200, "required": true, "array": false, "status": "available"},
                       {"key": "owner", "type": "relationship", "status": "available"}],
        "indexes": [{"key": "by_title", "type": "key", "attributes": ["title"], "orders": ["ASC"], "status": "available"}]})
}

pub fn doc(i: usize) -> Value {
    json!({"$id": format!("d{i:03}"), "$permissions": ["read(\"user:u1\")"], "$createdAt": "2026-01-01T00:00:00.000+00:00",
        "$updatedAt": "2026-01-02T00:00:00.000+00:00", "$databaseId": "main", "$collectionId": "notes", "$sequence": i, "title": format!("t{i}")})
}

pub fn schema_source(s: &MockServer) {
    source_get(s, "/v1/databases", json!({"total": 1, "databases": [{"$id": "main", "name": "Main"}]}));
    let mut c = notes_collection();
    c["attributes"].as_array_mut().unwrap().pop();
    source_get(s, "/v1/databases/main/collections", json!({"total": 1, "collections": [c]}));
    source_get(s, "/v1/storage/buckets", json!({"total": 0, "buckets": []}));
}

pub const NOTES: &str = "/v1/databases/main/collections/notes/documents";
pub const TAGS: &str = "/v1/databases/main/collections/tags/documents";

/// `main` with `notes` (large, copied ahead) and `tags`.
pub fn source_with_two(s: &MockServer) -> Mock<'_> {
    let mut notes = notes_collection();
    notes["attributes"].as_array_mut().unwrap().pop();
    let mut tags = notes.clone();
    tags["$id"] = json!("tags");
    source_get(s, "/v1/databases", json!({"total": 1, "databases": [{"$id": "main", "name": "Main"}]}));
    source_get(s, "/v1/databases/main/collections", json!({"total": 2, "collections": [notes, tags]}));
    source_get(s, TAGS, json!({"total": 1, "documents": [doc(50)]}));
    source_get(s, "/v1/storage/buckets", json!({"total": 0, "buckets": []}))
}

pub fn ahead(w: &World, source: &MockServer, list: &str) -> ImportArgs {
    ImportArgs { only: None, collections: Some(list.into()), ..w.args(source, "") }
}

pub fn state(w: &World) -> Value {
    serde_json::from_str(&w.state()).unwrap()
}
