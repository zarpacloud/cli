//! `zarpa import appwrite` with two mock servers: the Appwrite source and
//! the Zarpa target.
use httpmock::prelude::*;
use httpmock::{HttpMockRequest, Mock, MockServer};
use serde_json::{Value, json};
use std::io::Cursor;
use std::sync::{Arc, Mutex};
use zarpa_cli::commands::CliEnv;
use zarpa_cli::commands::import::{self, ImportArgs};
use zarpa_cli::endpoint::Endpoint;
use zarpa_cli::envfile::ProjectFile;
use zarpa_cli::exit;
use zarpa_cli::http::Secret;
use zarpa_cli::import::appwrite::user_import;
use zarpa_cli::locale::Locale;
use zarpa_cli::proof::Proofs;

const KEY: &str = "standard_source_key_123";
const ARGON: &str = "$argon2id$v=19$m=65536,t=4,p=3$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaA";
const BCRYPT: &str = "$2y$10$abcdefghijklmnopqrstuuJ0qKXc8Jz8lU1h3m1C5nB2pQnB3sL7u";

struct World {
    config: tempfile::TempDir,
    dir: tempfile::TempDir,
}

fn world(target: &MockServer) -> World {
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
    fn args(&self, source: &MockServer, only: &str) -> ImportArgs {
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

    fn run(&self, target: &MockServer, a: &ImportArgs) -> (i32, String, String) {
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

    fn state(&self) -> String {
        std::fs::read_to_string(self.dir.path().join(".zarpa/import.json")).unwrap_or_default()
    }
}

/// A source list route answering `body`, checking the key and project.
fn source_get<'a>(s: &'a MockServer, path: &str, body: Value) -> Mock<'a> {
    s.mock(|when, then| {
        when.method(GET).path(path.to_string()).header("x-appwrite-key", KEY).header("x-appwrite-project", "legacy");
        then.status(200).json_body(body);
    })
}

fn empty_lists(s: &MockServer) {
    source_get(s, "/v1/databases", json!({"total": 0, "databases": []}));
    source_get(s, "/v1/storage/buckets", json!({"total": 0, "buckets": []}));
}

fn recorder(store: &Arc<Mutex<Vec<(String, String)>>>) -> impl Fn(&HttpMockRequest) -> bool + Send + Sync + 'static {
    let store = Arc::clone(store);
    move |req| {
        store
            .lock()
            .unwrap()
            .push((req.uri().path().to_string(), String::from_utf8_lossy(&req.body_vec()).into_owned()));
        true
    }
}

fn target_create<'a>(t: &'a MockServer, bodies: &Arc<Mutex<Vec<(String, String)>>>) -> Mock<'a> {
    t.mock(|when, then| {
        when.is_true(|r| matches!(r.method_str(), "POST" | "PUT" | "PATCH") && !r.uri().path().contains("session-key"))
            .is_true(recorder(bodies));
        then.status(201).json_body(json!({"$id": "x"}));
    })
}

fn notes_collection() -> Value {
    json!({"$id": "notes", "name": "Notes", "$permissions": ["read(\"users\")", "create(\"users\")"], "documentSecurity": true,
        "enabled": true,
        "attributes": [{"key": "title", "type": "string", "size": 200, "required": true, "array": false, "status": "available"},
                       {"key": "owner", "type": "relationship", "status": "available"}],
        "indexes": [{"key": "by_title", "type": "key", "attributes": ["title"], "orders": ["ASC"], "status": "available"}]})
}

#[test]
fn schema_imported_with_permissions_and_indexes() {
    let (source, target) = (MockServer::start(), MockServer::start());
    source_get(&source, "/v1/databases", json!({"total": 1, "databases": [{"$id": "main", "name": "Main"}]}));
    source_get(&source, "/v1/databases/main/collections", json!({"total": 1, "collections": [notes_collection()]}));
    source_get(&source, "/v1/databases/main/collections/notes/documents", json!({"total": 0, "documents": []}));
    source_get(
        &source,
        "/v1/storage/buckets",
        json!({"total": 1, "buckets": [{"$id": "avatars", "name": "Avatars",
        "$permissions": ["read(\"any\")"], "fileSecurity": false, "maximumFileSize": 1000, "allowedFileExtensions": ["png"]}]}),
    );
    source_get(&source, "/v1/storage/buckets/avatars/files", json!({"total": 0, "files": []}));
    let w = world(&target);
    let bodies = Arc::new(Mutex::new(Vec::new()));
    target_create(&target, &bodies);
    let (code, out, err) = w.run(&target, &w.args(&source, "schema"));
    // The relationship attribute cannot be imported: reported, exit 1.
    assert_eq!(code, exit::RUNTIME, "{out}\n{err}");
    assert!(out.contains("relationship"), "{out}");
    let b = bodies.lock().unwrap().clone();
    let body = |p: &str| -> Value {
        serde_json::from_str(&b.iter().find(|(path, _)| path == p).unwrap_or_else(|| panic!("{p} in {b:?}")).1).unwrap()
    };
    assert_eq!(body("/v1/databases")["databaseId"], "main");
    let c = body("/v1/databases/main/collections");
    assert_eq!((c["collectionId"].clone(), c["documentSecurity"].clone()), (json!("notes"), json!(true)));
    assert_eq!(c["permissions"], json!(["read(\"users\")", "create(\"users\")"]));
    assert_eq!(body("/v1/databases/main/collections/notes/attributes/string")["size"], 200);
    assert_eq!(body("/v1/databases/main/collections/notes/indexes")["key"], "by_title");
    let bucket = body("/v1/storage/buckets");
    assert_eq!(
        (bucket["bucketId"].clone(), bucket["allowedFileExtensions"].clone()),
        (json!("avatars"), json!(["png"]))
    );
}

fn doc(i: usize) -> Value {
    json!({"$id": format!("d{i:03}"), "$permissions": ["read(\"user:u1\")"], "$createdAt": "2026-01-01T00:00:00.000+00:00",
        "$updatedAt": "2026-01-02T00:00:00.000+00:00", "$databaseId": "main", "$collectionId": "notes", "$sequence": i, "title": format!("t{i}")})
}

fn schema_source(s: &MockServer) {
    source_get(s, "/v1/databases", json!({"total": 1, "databases": [{"$id": "main", "name": "Main"}]}));
    let mut c = notes_collection();
    c["attributes"].as_array_mut().unwrap().pop();
    source_get(s, "/v1/databases/main/collections", json!({"total": 1, "collections": [c]}));
    source_get(s, "/v1/storage/buckets", json!({"total": 0, "buckets": []}));
}

#[test]
fn documents_by_cursor_keep_ids_and_permissions() {
    let (source, target) = (MockServer::start(), MockServer::start());
    schema_source(&source);
    let first: Vec<Value> = (0..100).map(doc).collect();
    source.mock(|when, then| {
        when.method(GET)
            .path("/v1/databases/main/collections/notes/documents")
            .is_true(|r| !r.uri().to_string().contains("cursorAfter"));
        then.status(200).json_body(json!({"total": 101, "documents": first}));
    });
    source.mock(|when, then| {
        when.method(GET)
            .path("/v1/databases/main/collections/notes/documents")
            .query_param("queries[]", json!({"method": "cursorAfter", "values": ["d099"]}).to_string());
        then.status(200).json_body(json!({"total": 101, "documents": [doc(100)]}));
    });
    let w = world(&target);
    let bodies = Arc::new(Mutex::new(Vec::new()));
    target_create(&target, &bodies);
    let (code, out, err) = w.run(&target, &w.args(&source, "data"));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    let b = bodies.lock().unwrap().clone();
    let sent: Vec<(&str, Value)> = b.iter().map(|(p, b)| (p.as_str(), serde_json::from_str(b).unwrap())).collect();
    // The first page is one transaction; the last one, a single document, goes alone.
    let paths: Vec<&str> = sent.iter().map(|(p, _)| *p).collect();
    assert_eq!(
        paths,
        [
            "/v1/databases/transactions",
            "/v1/databases/transactions/x/operations",
            "/v1/databases/transactions/x",
            "/v1/databases/main/collections/notes/documents"
        ]
    );
    let ops = sent[1].1["operations"].as_array().unwrap();
    let ids: Vec<&str> = ops.iter().map(|o| o["documentId"].as_str().unwrap()).collect();
    assert_eq!(ids, (0..100).map(|i| format!("d{i:03}")).collect::<Vec<_>>(), "in the source's order");
    assert_eq!(
        ops[0],
        json!({"action": "create", "databaseId": "main", "collectionId": "notes", "documentId": "d000",
            "data": {"title": "t0", "$permissions": ["read(\"user:u1\")"],
                "$createdAt": "2026-01-01T00:00:00.000+00:00", "$updatedAt": "2026-01-02T00:00:00.000+00:00"}})
    );
    assert_eq!(sent[2].1, json!({"commit": true}));
    let last = &sent[3].1;
    assert_eq!(
        (last["documentId"].clone(), last["permissions"].clone()),
        (json!("d100"), json!(["read(\"user:u1\")"]))
    );
    assert_eq!(
        last["data"],
        json!({"title": "t100", "$createdAt": "2026-01-01T00:00:00.000+00:00", "$updatedAt": "2026-01-02T00:00:00.000+00:00"})
    );
}

/// A source with one page of three documents.
fn three_documents(s: &MockServer) {
    schema_source(s);
    let page = json!({"total": 3, "documents": [doc(1), doc(2), doc(3)]});
    source_get(s, "/v1/databases/main/collections/notes/documents", page);
}

fn counts(w: &World) -> Value {
    serde_json::from_str::<Value>(&w.state()).unwrap()["counts"]["documents/main/notes"].clone()
}

#[test]
fn refused_batch_goes_one_by_one_and_names_the_failure() {
    let (source, target) = (MockServer::start(), MockServer::start());
    three_documents(&source);
    let w = world(&target);
    let refuse = |path: &'static str, id: &'static str, status: u16, kind: &'static str| {
        target.mock(|when, then| {
            when.method(POST).path(path).json_body_includes(json!({"documentId": id}).to_string());
            then.status(status).json_body(json!({"message": "ana@example.com", "code": status, "type": kind}));
        });
    };
    let single = "/v1/databases/main/collections/notes/documents";
    refuse(single, "d002", 409, "document_already_exists");
    refuse(single, "d003", 400, "document_invalid_structure");
    target.mock(|when, then| {
        when.method(PATCH).path("/v1/databases/transactions/x");
        then.status(409).json_body(json!({"message": "no", "code": 409, "type": "transaction_conflict"}));
    });
    let dropped = target.mock(|when, then| {
        when.method(DELETE).path("/v1/databases/transactions/x");
        then.status(204);
    });
    target_create(&target, &Arc::new(Mutex::new(Vec::new())));
    let (code, out, err) = w.run(&target, &w.args(&source, "data"));
    assert_eq!(code, exit::RUNTIME, "the refused document is reported: {out}\n{err}");
    let c = counts(&w);
    assert_eq!([&c["read"], &c["imported"], &c["existed"], &c["failed"]], [3, 1, 1, 1], "{c}");
    assert!(out.contains("document main/notes/d003") && out.contains("document_invalid_structure (400)"), "{out}");
    assert!(!out.contains("ana@example.com"), "{out}");
    assert_eq!(dropped.calls(), 1);
}

#[test]
fn engine_without_transactions_is_asked_once_per_collection() {
    let (source, target) = (MockServer::start(), MockServer::start());
    schema_source(&source);
    let first: Vec<Value> = (0..100).map(doc).collect();
    source.mock(|when, then| {
        when.method(GET)
            .path("/v1/databases/main/collections/notes/documents")
            .is_true(|r| !r.uri().to_string().contains("cursorAfter"));
        then.status(200).json_body(json!({"total": 102, "documents": first}));
    });
    source.mock(|when, then| {
        when.method(GET)
            .path("/v1/databases/main/collections/notes/documents")
            .is_true(|r| r.uri().to_string().contains("cursorAfter"));
        then.status(200).json_body(json!({"total": 102, "documents": [doc(100), doc(101)]}));
    });
    let w = world(&target);
    let asked = target.mock(|when, then| {
        when.method(POST).path("/v1/databases/transactions");
        then.status(501).json_body(json!({"message": "no", "code": 501, "type": "general_not_implemented"}));
    });
    let bodies = Arc::new(Mutex::new(Vec::new()));
    target_create(&target, &bodies);
    let (code, out, err) = w.run(&target, &w.args(&source, "data"));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert_eq!((asked.calls(), bodies.lock().unwrap().len()), (1, 102));
    assert_eq!(counts(&w)["imported"], 102);
}

/// Two users with a password and a phone (the first one verified), one with
/// only a phone and one without.
fn users_with_phones(s: &MockServer) {
    let users = json!([
        {"$id": "u_pass", "email": "ana@example.com", "password": ARGON, "hash": "argon2", "hashOptions": {},
         "phone": "+593900000001", "phoneVerification": true},
        {"$id": "u_new", "email": "bo@example.com", "password": BCRYPT, "hash": "bcrypt", "hashOptions": {},
         "phone": "+593900000002", "phoneVerification": false},
        {"$id": "u_phone", "password": "", "phone": "+593900000003", "phoneVerification": true},
        {"$id": "u_none", "email": "cy@example.com", "password": ARGON, "hash": "argon2", "hashOptions": {}, "phone": ""}
    ]);
    source_get(s, "/v1/users", json!({"total": 4, "users": users}));
}

/// The answer of a user's phone verification route: the user with `phone`.
fn phone_route(t: &MockServer, uid: &str, phone: &str, bodies: &Arc<Mutex<Vec<(String, String)>>>) {
    t.mock(|when, then| {
        when.method(PATCH).path(format!("/v1/users/{uid}/verification/phone")).is_true(recorder(bodies));
        then.status(200).json_body(json!({"$id": uid, "phone": phone}));
    });
}

#[test]
fn phone_of_a_user_with_password_is_kept() {
    let (source, target) = (MockServer::start(), MockServer::start());
    users_with_phones(&source);
    let w = world(&target);
    let (created, verified) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
    phone_route(&target, "u_pass", "+593900000001", &verified);
    phone_route(&target, "u_new", "+593900000002", &verified);
    phone_route(&target, "u_phone", "+593900000003", &verified);
    target_create(&target, &created);
    let (code, out, err) = w.run(&target, &w.args(&source, "users"));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    let phones: Vec<Value> = created
        .lock()
        .unwrap()
        .iter()
        .map(|(_, b)| serde_json::from_str::<Value>(b).unwrap()["phone"].clone())
        .collect();
    assert_eq!(phones, [json!("+593900000001"), json!("+593900000002"), json!("+593900000003"), Value::Null]);
    let marked: Vec<(String, bool)> = verified
        .lock()
        .unwrap()
        .iter()
        .map(|(p, b)| (p.clone(), serde_json::from_str::<Value>(b).unwrap()["phoneVerification"].as_bool().unwrap()))
        .collect();
    let route = |u: &str| format!("/v1/users/{u}/verification/phone");
    // Checked first; only a phone that was verified is marked so.
    assert_eq!(
        marked,
        [
            (route("u_pass"), false),
            (route("u_pass"), true),
            (route("u_new"), false),
            (route("u_phone"), false),
            (route("u_phone"), true)
        ]
    );
}

#[test]
fn phone_the_engine_drops_is_reported_and_never_verified() {
    let (source, target) = (MockServer::start(), MockServer::start());
    users_with_phones(&source);
    let w = world(&target);
    let verified = Arc::new(Mutex::new(Vec::new()));
    phone_route(&target, "u_pass", "", &verified);
    phone_route(&target, "u_new", "", &verified);
    phone_route(&target, "u_phone", "+593900000003", &verified);
    target_create(&target, &Arc::new(Mutex::new(Vec::new())));
    let (code, out, err) = w.run(&target, &w.args(&source, "users"));
    assert_eq!(code, exit::RUNTIME, "{out}\n{err}");
    assert!(out.contains("user u_pass: phone") && out.contains("user u_new: phone"), "{out}");
    assert!(out.contains("phone_not_kept") && !out.contains("user u_phone"), "{out}");
    let b = verified.lock().unwrap().clone();
    assert!(b.iter().all(|(p, b)| p.contains("u_phone") || b.contains("false")), "{b:?}");
    assert!(!out.contains("+5939") && !err.contains("+5939") && !w.state().contains("+5939"), "a phone leaked");
}

#[test]
fn change_waiting_for_approval_is_reported_not_counted_as_done() {
    let (source, target) = (MockServer::start(), MockServer::start());
    let users = json!([{"$id": "u1", "email": "ana@example.com", "password": ARGON, "hash": "argon2", "hashOptions": {},
        "labels": ["admin"], "status": false}]);
    source_get(&source, "/v1/users", json!({"total": 1, "users": users}));
    let w = world(&target);
    target.mock(|when, then| {
        when.method(PUT).path("/v1/users/u1/labels");
        then.status(202).json_body(json!({"type": "approval_required", "approvalId": "ap1"}));
    });
    let blocked = target.mock(|when, then| {
        when.method(PATCH).path("/v1/users/u1/status");
        then.status(200).json_body(json!({"$id": "u1"}));
    });
    target_create(&target, &Arc::new(Mutex::new(Vec::new())));
    let (code, out, err) = w.run(&target, &w.args(&source, "users"));
    assert_eq!(code, exit::RUNTIME, "{out}\n{err}");
    assert!(out.contains("user u1: labels") && out.contains("approval_required"), "{out}");
    assert_eq!(blocked.calls(), 1, "the parts after the one that waits are still written");
}

fn users_source(s: &MockServer) {
    let users = json!([
        {"$id": "u_argon", "email": "ana@example.com", "name": "Ana", "password": ARGON, "hash": "argon2",
         "hashOptions": {"type": "argon2", "memoryCost": 65536, "timeCost": 4, "threads": 3},
         "labels": ["admin"], "status": true, "emailVerification": true, "prefs": {"theme": "dark"}, "registration": "2026-01-01"},
        {"$id": "u_bcrypt", "email": "bo@example.com", "password": BCRYPT, "hash": "bcrypt", "hashOptions": {"type": "bcrypt"},
         "status": false, "labels": [], "prefs": {}},
        {"$id": "u_scrypt", "email": "cy@example.com", "password": "c2NyeXB0aGFzaA==", "hash": "scrypt",
         "hashOptions": {"type": "scrypt", "salt": "salty", "costCpu": 16384, "costMemory": 8, "costParallel": 1, "length": 64}},
        {"$id": "u_fire", "email": "di@example.com", "password": "ZmlyZWJhc2VoYXNo", "hash": "scryptMod",
         "hashOptions": {"type": "scryptMod", "salt": "c2FsdA==", "saltSeparator": "Bw==", "signerKey": "a2V5"}},
        {"$id": "u_oauth", "email": "ed@example.com", "password": "", "hash": "argon2", "hashOptions": {}},
        {"$id": "u_plain", "email": "fi@example.com", "password": "secret-plain", "hash": "plaintext", "hashOptions": {}}
    ]);
    source_get(s, "/v1/users", json!({"total": 6, "users": users}));
}

#[test]
fn users_imported_with_hash_algorithm_and_options() {
    let (source, target) = (MockServer::start(), MockServer::start());
    users_source(&source);
    let w = world(&target);
    let bodies = Arc::new(Mutex::new(Vec::new()));
    target_create(&target, &bodies);
    let (code, out, err) = w.run(&target, &w.args(&source, "users"));
    assert_eq!(code, exit::RUNTIME, "the plaintext user is reported: {out}\n{err}");
    let b = bodies.lock().unwrap().clone();
    let by = |p: &str| -> Value { serde_json::from_str(&b.iter().find(|(path, _)| path == p).unwrap().1).unwrap() };
    assert_eq!(by("/v1/users/argon2")["password"], ARGON);
    assert_eq!(by("/v1/users/bcrypt")["password"], BCRYPT);
    let s = by("/v1/users/scrypt");
    assert_eq!(
        (s["passwordSalt"].clone(), s["passwordCpu"].clone(), s["passwordMemory"].clone()),
        (json!("salty"), json!(16384), json!(8))
    );
    assert_eq!((s["passwordParallel"].clone(), s["passwordLength"].clone()), (json!(1), json!(64)));
    let f = by("/v1/users/scrypt-modified");
    assert_eq!(
        (f["passwordSalt"].clone(), f["passwordSaltSeparator"].clone(), f["passwordSignerKey"].clone()),
        (json!("c2FsdA=="), json!("Bw=="), json!("a2V5"))
    );
    let o = by("/v1/users");
    assert!(o.get("password").is_none() && o["userId"] == "u_oauth");
    assert_eq!(by("/v1/users/u_argon/labels")["labels"], json!(["admin"]));
    assert_eq!(by("/v1/users/u_argon/verification")["emailVerification"], true);
    assert_eq!(by("/v1/users/u_argon/prefs")["prefs"], json!({"theme": "dark"}));
    assert_eq!(by("/v1/users/u_bcrypt/status")["status"], false);
    assert!(out.contains("user u_plain") && out.contains("plaintext"), "{out}");
    // Mapping unit check.
    assert!(user_import(&json!({"$id": "x", "password": "p", "hash": "unknown"})).is_err());
}

#[test]
fn hashes_never_printed_or_written_to_state() {
    let (source, target) = (MockServer::start(), MockServer::start());
    users_source(&source);
    let w = world(&target);
    target_create(&target, &Arc::new(Mutex::new(Vec::new())));
    let (_, out, err) = w.run(&target, &w.args(&source, "users"));
    let state = w.state();
    assert!(state.contains("u_plain"), "{state}");
    for secret in [ARGON, BCRYPT, "c2NyeXB0aGFzaA==", "secret-plain", "salty", "a2V5", KEY, "ana@example.com", "Ana"] {
        assert!(!out.contains(secret) && !err.contains(secret) && !state.contains(secret), "{secret} leaked");
    }
}

#[test]
fn teams_and_memberships() {
    let (source, target) = (MockServer::start(), MockServer::start());
    source_get(&source, "/v1/teams", json!({"total": 1, "teams": [{"$id": "crew", "name": "Crew"}]}));
    source_get(
        &source,
        "/v1/teams/crew/memberships",
        json!({"total": 2, "memberships": [
            {"$id": "m1", "userId": "u1", "roles": ["owner"], "confirm": true},
            {"$id": "m2", "userId": "u2", "roles": [], "confirm": false}
        ]}),
    );
    let w = world(&target);
    let bodies = Arc::new(Mutex::new(Vec::new()));
    target_create(&target, &bodies);
    let (code, out, err) = w.run(&target, &w.args(&source, "teams"));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    let b = bodies.lock().unwrap().clone();
    assert_eq!(b.len(), 2, "{b:?}");
    assert_eq!(serde_json::from_str::<Value>(&b[0].1).unwrap(), json!({"teamId": "crew", "name": "Crew"}));
    assert_eq!(b[1].0, "/v1/teams/crew/memberships");
    assert_eq!(serde_json::from_str::<Value>(&b[1].1).unwrap(), json!({"userId": "u1", "roles": ["owner"]}));
}

#[test]
fn files_streamed_keep_ids() {
    let (source, target) = (MockServer::start(), MockServer::start());
    source_get(
        &source,
        "/v1/storage/buckets",
        json!({"total": 1, "buckets": [{"$id": "avatars", "name": "Avatars",
        "$permissions": [], "fileSecurity": true, "maximumFileSize": 1000, "allowedFileExtensions": []}]}),
    );
    source_get(
        &source,
        "/v1/storage/buckets/avatars/files",
        json!({"total": 1, "files": [
        {"$id": "f1", "name": "a.png", "$permissions": ["read(\"user:u1\")"], "sizeOriginal": 11, "signature": "abc"}]}),
    );
    source.mock(|when, then| {
        when.method(GET).path("/v1/storage/buckets/avatars/files/f1/download").header("x-appwrite-key", KEY);
        then.status(200).body("hello-bytes");
    });
    let w = world(&target);
    let bodies = Arc::new(Mutex::new(Vec::new()));
    target_create(&target, &bodies);
    let (code, out, err) = w.run(&target, &w.args(&source, "files"));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    let (path, body) = bodies.lock().unwrap()[0].clone();
    assert_eq!(path, "/v1/storage/buckets/avatars/files");
    assert!(
        body.contains("name=\"fileId\"\r\n\r\nf1")
            && body.contains("hello-bytes")
            && body.contains("read(\"user:u1\")"),
        "{body}"
    );
    assert!(body.contains("filename=\"a.png\""), "{body}");
}

#[test]
fn resume_continues_from_cursor_without_duplicates() {
    let (source, target) = (MockServer::start(), MockServer::start());
    schema_source(&source);
    source.mock(|when, then| {
        when.method(GET)
            .path("/v1/databases/main/collections/notes/documents")
            .is_true(|r| !r.uri().to_string().contains("cursorAfter"));
        then.status(200).json_body(json!({"total": 3, "documents": [doc(1), doc(2), doc(3)]}));
    });
    source.mock(|when, then| {
        when.method(GET)
            .path("/v1/databases/main/collections/notes/documents")
            .query_param("queries[]", json!({"method": "cursorAfter", "values": ["d002"]}).to_string());
        then.status(200).json_body(json!({"total": 3, "documents": [doc(3)]}));
    });
    let w = world(&target);
    let bodies = Arc::new(Mutex::new(Vec::new()));
    // The third document is refused: the login lost write access mid-run.
    let mut refused = target.mock(|when, then| {
        when.method(POST)
            .path("/v1/databases/main/collections/notes/documents")
            .json_body_includes(r#"{"documentId": "d003"}"#);
        then.status(403).json_body(json!({"message": "no", "code": 403, "type": "general_access_forbidden"}));
    });
    let ok = target.mock(|when, then| {
        when.method(POST).path("/v1/databases/main/collections/notes/documents").is_true(recorder(&bodies));
        then.status(201).json_body(json!({"$id": "x"}));
    });
    let (code, _, err) = w.run(&target, &w.args(&source, "data"));
    assert_eq!(code, exit::RUNTIME);
    assert!(err.contains("--resume"), "{err}");
    assert_eq!(ok.calls(), 2);
    // Without --resume a second run is refused (no duplicates by accident).
    let (code, _, err) = w.run(&target, &w.args(&source, "data"));
    assert_eq!(code, exit::USAGE, "{err}");
    refused.delete();
    let mut a = w.args(&source, "data");
    a.resume = true;
    let (code, out, err) = w.run(&target, &a);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    let ids: Vec<String> = bodies
        .lock()
        .unwrap()
        .iter()
        .map(|(_, b)| serde_json::from_str::<Value>(b).unwrap()["documentId"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(ids, ["d001", "d002", "d003"], "each document once");
}

#[test]
fn report_counts_and_checksums_per_collection() {
    let mut sums = Vec::new();
    for _ in 0..2 {
        let (source, target) = (MockServer::start(), MockServer::start());
        schema_source(&source);
        source_get(
            &source,
            "/v1/databases/main/collections/notes/documents",
            json!({"total": 2, "documents": [doc(1), doc(2)]}),
        );
        let w = world(&target);
        target_create(&target, &Arc::new(Mutex::new(Vec::new())));
        let (code, out, err) = w.run(&target, &w.args(&source, "data"));
        assert_eq!(code, exit::OK, "{out}\n{err}");
        let row =
            out.lines().find(|l| l.starts_with("documents/main/notes")).unwrap_or_else(|| panic!("{out}")).to_string();
        let cols: Vec<&str> = row.split_whitespace().collect();
        assert_eq!(&cols[1..5], ["2", "2", "0", "0"], "{row}");
        assert_eq!(cols[5].len(), 16);
        sums.push(cols[5].to_string());
    }
    assert_eq!(sums[0], sums[1], "the same source gives the same checksum");
}

#[test]
fn source_key_from_argv_refused() {
    let (source, target) = (MockServer::start(), MockServer::start());
    let any = source.mock(|when, then| {
        when.any_request();
        then.status(500);
    });
    let w = world(&target);
    let mut a = w.args(&source, "users");
    a.key_on_argv = true;
    let (code, _, err) = w.run(&target, &a);
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("never takes the source key") && err.contains("APPWRITE_API_KEY"), "{err}");
    assert_eq!(any.calls(), 0);
}

#[test]
fn target_permission_errors_reported_not_swallowed() {
    let (source, target) = (MockServer::start(), MockServer::start());
    schema_source(&source);
    source_get(&source, "/v1/databases/main/collections/notes/documents", json!({"total": 0, "documents": []}));
    let w = world(&target);
    target.mock(|when, then| {
        when.method(POST);
        then.status(403).json_body(
            json!({"message": "The current user is not authorized", "code": 403, "type": "general_access_forbidden"}),
        );
    });
    let (code, out, err) = w.run(&target, &w.args(&source, "schema"));
    assert_eq!(code, exit::RUNTIME, "{out}");
    assert!(err.contains("refused the write (403 general_access_forbidden)") && err.contains("--resume"), "{err}");
}

#[test]
fn dry_run_report_comes_first_and_writes_nothing() {
    let (source, target) = (MockServer::start(), MockServer::start());
    schema_source(&source);
    source_get(&source, "/v1/databases/main/collections/notes/documents", json!({"total": 42, "documents": []}));
    source_get(&source, "/v1/users", json!({"total": 7, "users": []}));
    let w = world(&target);
    let writes = target.mock(|when, then| {
        when.is_true(|r| r.method_str() != "GET" && !r.uri().path().contains("session-key"));
        then.status(500);
    });
    for (yes, dry) in [(false, false), (true, true)] {
        let mut a = w.args(&source, "schema,users,data");
        a.yes = yes;
        a.dry_run = dry;
        let (code, out, err) = w.run(&target, &a);
        assert!(
            out.contains("notes: 1 attribute(s), 1 index(es), 42 document(s)") && out.contains("7 user(s)"),
            "{out}"
        );
        if dry {
            assert_eq!(code, exit::OK, "{err}");
        } else {
            assert_eq!(code, exit::USAGE);
            assert!(err.contains("--yes"), "{err}");
        }
    }
    assert_eq!(writes.calls(), 0);
    empty_lists(&MockServer::start());
}
