//! `zarpa import pocketbase` with two mock servers: a PocketBase source
//! and the Zarpa target.
use httpmock::prelude::*;
use httpmock::{HttpMockRequest, Mock, MockServer};
use serde_json::{Value, json};
use std::io::Cursor;
use std::sync::{Arc, Mutex};
use zarpa_cli::commands::CliEnv;
use zarpa_cli::commands::import::{self, ImportArgs, Kind};
use zarpa_cli::endpoint::Endpoint;
use zarpa_cli::envfile::ProjectFile;
use zarpa_cli::exit;
use zarpa_cli::http::Secret;
use zarpa_cli::import::pocketbase::file_id;
use zarpa_cli::locale::Locale;
use zarpa_cli::proof::Proofs;

const TOKEN: &str = "pb_superuser_token_123";
const EMAIL: &str = "root@example.com";
const PASSWORD: &str = "pb-root-password";
const HASH_ANA: &str = "$2a$10$abcdefghijklmnopqrstuuJ0qKXc8Jz8lU1h3m1C5nB2pQnB3sL7u";
const ANA_EMAIL: &str = "ana@example.com";

type Bodies = Arc<Mutex<Vec<(String, String)>>>;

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
            kind: Kind::Pocketbase,
            pb_url: Some(source.base_url()),
            only: Some(only.into()),
            yes: true,
            dir: self.dir.path().to_path_buf(),
            pb_email_env: Some(EMAIL.into()),
            key_env: Some(PASSWORD.into()),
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

fn recorder(store: &Bodies) -> impl Fn(&HttpMockRequest) -> bool + Send + Sync + 'static {
    let store = Arc::clone(store);
    move |req| {
        store
            .lock()
            .unwrap()
            .push((req.uri().path().to_string(), String::from_utf8_lossy(&req.body_vec()).into_owned()));
        true
    }
}

fn target_create<'a>(t: &'a MockServer, bodies: &Bodies) -> Mock<'a> {
    t.mock(|when, then| {
        when.is_true(|r| matches!(r.method_str(), "POST" | "PUT" | "PATCH") && !r.uri().path().contains("session-key"))
            .is_true(recorder(bodies));
        then.status(201).json_body(json!({"$id": "x"}));
    })
}

fn users_collection() -> Value {
    json!({"id": "pbc_users", "name": "users", "type": "auth", "system": false,
        "listRule": "id = @request.auth.id", "viewRule": "id = @request.auth.id", "createRule": "",
        "updateRule": "id = @request.auth.id", "deleteRule": null,
        "fields": [
            {"name": "id", "type": "text", "primaryKey": true, "system": true},
            {"name": "password", "type": "password", "hidden": true, "system": true},
            {"name": "tokenKey", "type": "text", "hidden": true, "system": true},
            {"name": "email", "type": "email", "system": true, "required": true},
            {"name": "emailVisibility", "type": "bool", "system": true},
            {"name": "verified", "type": "bool", "system": true},
            {"name": "name", "type": "text", "max": 255},
            {"name": "avatar", "type": "file", "maxSelect": 1, "maxSize": 0},
            {"name": "created", "type": "autodate"}, {"name": "updated", "type": "autodate", "onUpdate": true}],
        "indexes": ["CREATE UNIQUE INDEX `idx_tokenKey_pbc_users` ON `users` (`tokenKey`)",
                    "CREATE UNIQUE INDEX `idx_email_pbc_users` ON `users` (`email`) WHERE `email` != ''"]})
}

fn posts_collection() -> Value {
    json!({"id": "pbc_posts", "name": "posts", "type": "base", "system": false,
        "listRule": "", "viewRule": "", "createRule": "@request.auth.id != \"\"",
        "updateRule": "author = @request.auth.id", "deleteRule": null,
        "fields": [
            {"name": "id", "type": "text", "primaryKey": true, "system": true},
            {"name": "title", "type": "text", "required": true, "max": 200},
            {"name": "slug", "type": "text"},
            {"name": "status", "type": "select", "maxSelect": 1, "values": ["draft", "live"]},
            {"name": "tags", "type": "select", "maxSelect": 5, "values": ["a", "news"]},
            {"name": "meta", "type": "json"},
            {"name": "author", "type": "relation", "maxSelect": 1, "collectionId": "pbc_users"},
            {"name": "cover", "type": "file", "maxSelect": 1, "maxSize": 2000000},
            {"name": "secret", "type": "file", "maxSelect": 1, "protected": true, "maxSize": 3000000},
            {"name": "views", "type": "number", "onlyInt": true},
            {"name": "rating", "type": "number"},
            {"name": "notes", "type": "text", "hidden": true},
            {"name": "published", "type": "bool"},
            {"name": "when", "type": "date"},
            {"name": "created", "type": "autodate"}, {"name": "updated", "type": "autodate", "onUpdate": true}],
        "indexes": ["CREATE UNIQUE INDEX `idx_slug` ON `posts` (`slug`)"]})
}

/// A PocketBase with `users` (auth), `posts` (base), a view and a system collection.
fn source(s: &MockServer, users: Value, posts: Value) {
    s.mock(|when, then| {
        when.method(POST)
            .path("/api/collections/_superusers/auth-with-password")
            .json_body(json!({"identity": EMAIL, "password": PASSWORD}));
        then.status(200).json_body(json!({"token": TOKEN, "record": {"id": "root"}}));
    });
    s.mock(|when, then| {
        when.method(GET).path("/api/collections").header("authorization", TOKEN);
        then.status(200).json_body(json!({"page": 1, "perPage": 200, "totalPages": 1, "totalItems": 4, "items": [
            users_collection(), posts_collection(),
            {"id": "pbc_stats", "name": "stats", "type": "view", "fields": [], "indexes": []},
            {"id": "pbc_su", "name": "_superusers", "type": "auth", "system": true, "fields": [], "indexes": []}
        ]}));
    });
    for (coll, items) in [("users", users), ("posts", posts)] {
        let n = items.as_array().unwrap().len();
        s.mock(|when, then| {
            when.method(GET).path(format!("/api/collections/{coll}/records")).query_param("perPage", "1");
            then.status(200).json_body(json!({"totalItems": n, "items": []}));
        });
        s.mock(|when, then| {
            when.method(GET)
                .path(format!("/api/collections/{coll}/records"))
                .query_param("perPage", "200")
                .query_param("sort", "id")
                .query_param_missing("filter")
                .header("authorization", TOKEN);
            then.status(200).json_body(json!({"items": items}));
        });
    }
}

fn users_records() -> Value {
    json!([
        {"id": "u1", "email": ANA_EMAIL, "verified": true, "name": "Ana", "avatar": "", "created": "2024-01-01 00:00:00.000Z", "updated": "2024-01-01 00:00:00.000Z"},
        {"id": "u2", "email": "bo@example.com", "verified": false, "name": "", "avatar": "bo_k2.png", "created": "2024-01-02 00:00:00.000Z", "updated": "2024-03-02 00:00:00.000Z"}
    ])
}

fn posts_records() -> Value {
    json!([{"id": "p1", "title": "Hello", "slug": "hello", "status": "live", "tags": ["news"], "meta": {"k": 1},
        "author": "u1", "cover": "cover_x.png", "secret": "", "views": 3, "rating": 4.5, "published": true,
        "when": "2024-02-03 04:05:06.000Z", "created": "2024-01-05 10:00:00.000Z", "updated": "2024-01-06 10:00:00.000Z"}])
}

/// The SQL API: present, answering only u1's hash.
fn sql_api(s: &MockServer) {
    s.mock(|when, then| {
        when.method(POST).path("/api/sql").header("authorization", TOKEN).body_includes("SELECT 1");
        then.status(200).json_body(json!({"columns": [], "rows": [[1]]}));
    });
    s.mock(|when, then| {
        when.method(POST).path("/api/sql").body_includes("FROM \\\"users\\\"");
        then.status(200).json_body(json!({"rows": [["u1", "2024-01-01 00:00:00.000Z", HASH_ANA]]}));
    });
    s.mock(|when, then| {
        when.method(POST).path("/api/sql").body_includes("FROM \\\"posts\\\"").body_includes("\\\"notes\\\"");
        then.status(200).json_body(json!({"rows": [["p1", "2024-01-06 10:00:00.000Z", "hidden note"]]}));
    });
}

/// The engine's users: `GET /v1/users/{id}` answers each with its email.
fn target_users(t: &MockServer, users: &[(&str, &str)]) {
    for (id, email) in users {
        t.mock(|when, then| {
            when.method(GET).path(format!("/v1/users/{id}"));
            then.status(200).json_body(json!({"$id": id, "email": email}));
        });
    }
}

fn file_routes(s: &MockServer) {
    s.mock(|when, then| {
        when.method(GET).path("/api/files/pbc_posts/p1/cover_x.png").header("authorization", TOKEN);
        then.status(200).body("cover-bytes");
    });
    s.mock(|when, then| {
        when.method(GET).path("/api/files/pbc_users/u2/bo_k2.png");
        then.status(200).body("avatar-bytes");
    });
}

fn by<'a>(b: &'a [(String, String)], path: &str) -> Vec<&'a str> {
    b.iter().filter(|(p, _)| p == path).map(|(_, body)| body.as_str()).collect()
}

fn json_at(b: &[(String, String)], path: &str) -> Value {
    serde_json::from_str(by(b, path).first().unwrap_or_else(|| panic!("{path} in {b:?}"))).unwrap()
}

#[test]
fn full_import_schema_users_data_files() {
    let (src, target) = (MockServer::start(), MockServer::start());
    source(&src, users_records(), posts_records());
    sql_api(&src);
    file_routes(&src);
    let w = world(&target);
    target_users(&target, &[("u1", ANA_EMAIL), ("u2", "bo@example.com")]);
    let bodies: Bodies = Arc::new(Mutex::new(Vec::new()));
    target_create(&target, &bodies);
    let (code, out, err) = w.run(&target, &w.args(&src, "schema,users,data,files"));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    let b = bodies.lock().unwrap().clone();

    // Schema: one database, posts and the users' profile fields, typed attributes, the unique index, buckets.
    assert_eq!(json_at(&b, "/v1/databases")["databaseId"], "main");
    let colls: Vec<Value> =
        by(&b, "/v1/databases/main/collections").iter().map(|s| serde_json::from_str(s).unwrap()).collect();
    let ids: Vec<&str> = colls.iter().map(|c| c["collectionId"].as_str().unwrap()).collect();
    assert_eq!(ids, ["users", "posts"], "views and system collections are skipped");
    assert!(colls.iter().all(|c| c["permissions"] == json!([]) && c["documentSecurity"] == false));
    let attr = |kind: &str, key: &str| -> Value {
        by(&b, &format!("/v1/databases/main/collections/posts/attributes/{kind}"))
            .iter()
            .map(|s| serde_json::from_str::<Value>(s).unwrap())
            .find(|a| a["key"] == key)
            .unwrap_or_else(|| panic!("{kind} {key}"))
    };
    assert_eq!(
        (attr("string", "title")["size"].clone(), attr("string", "title")["required"].clone()),
        (json!(200), json!(true))
    );
    assert_eq!(attr("enum", "status")["elements"], json!(["draft", "live"]));
    assert_eq!(attr("string", "tags")["array"], true);
    assert_eq!(attr("string", "meta")["size"], 16384);
    assert_eq!(attr("string", "author")["array"], false);
    attr("integer", "views");
    attr("float", "rating");
    attr("boolean", "published");
    attr("datetime", "when");
    let profile: Vec<&str> = b
        .iter()
        .filter(|(p, _)| p.starts_with("/v1/databases/main/collections/users/attributes/"))
        .map(|(_, s)| s.as_str())
        .collect();
    assert_eq!(profile.len(), 2, "name and avatar only, never email or password: {profile:?}");
    let ix = json_at(&b, "/v1/databases/main/collections/posts/indexes");
    assert_eq!(
        (ix["key"].clone(), ix["type"].clone(), ix["attributes"].clone()),
        (json!("idx_slug"), json!("unique"), json!(["slug"]))
    );
    assert!(
        by(&b, "/v1/databases/main/collections/users/indexes").is_empty(),
        "account indexes stay with the accounts"
    );
    let buckets: Vec<Value> = by(&b, "/v1/storage/buckets").iter().map(|s| serde_json::from_str(s).unwrap()).collect();
    assert_eq!(buckets.iter().map(|b| b["bucketId"].clone()).collect::<Vec<_>>(), [json!("users"), json!("posts")]);
    assert_eq!(buckets[1]["maximumFileSize"], 3_000_000, "the largest field limit");
    assert_eq!(buckets[0]["maximumFileSize"], 5 * 1024 * 1024, "PocketBase's default limit");

    // Users: the hash where the SQL API had one, the rest without a password.
    let ana = json_at(&b, "/v1/users/bcrypt");
    assert_eq!(ana, json!({"userId": "u1", "email": ANA_EMAIL, "name": "Ana", "password": HASH_ANA}));
    let bo = json_at(&b, "/v1/users");
    assert_eq!(bo, json!({"userId": "u2", "email": "bo@example.com"}));
    assert_eq!(json_at(&b, "/v1/users/u1/labels")["labels"], json!(["users"]));
    assert_eq!(json_at(&b, "/v1/users/u1/verification")["emailVerification"], true);
    assert!(by(&b, "/v1/users/u2/verification").is_empty());

    // Data: ids, dates, relation as a plain id, JSON as text, the file id the files phase uploads under.
    let doc = json_at(&b, "/v1/databases/main/collections/posts/documents");
    assert_eq!(doc["documentId"], "p1");
    let d = &doc["data"];
    assert_eq!(d["author"], "u1");
    assert_eq!(d["meta"], "{\"k\":1}");
    assert_eq!(d["tags"], json!(["news"]));
    assert_eq!(d["when"], "2024-02-03T04:05:06.000Z");
    assert_eq!(d["$createdAt"], "2024-01-05T10:00:00.000Z");
    let cover = file_id("posts", "p1", "cover_x.png");
    assert_eq!(d["cover"], json!(cover));
    assert_eq!(d["notes"], "hidden note", "a hidden field the API left out is read through the SQL API");
    assert!(d.get("secret").is_none(), "an empty file field is left out");
    let profile_doc = by(&b, "/v1/databases/main/collections/users/documents");
    assert_eq!(profile_doc.len(), 2);

    // Files: streamed into the collection's bucket under the same id.
    let up = by(&b, "/v1/storage/buckets/posts/files");
    assert_eq!(up.len(), 1);
    assert!(up[0].contains(&cover) && up[0].contains("cover-bytes") && up[0].contains("cover_x.png"));
    let av = by(&b, "/v1/storage/buckets/users/files");
    assert!(av[0].contains(&file_id("users", "u2", "bo_k2.png")) && av[0].contains("avatar-bytes"));

    // The report: counts, the rules checklist with suggestions, the users without a password.
    assert!(out.contains("documents/posts") && out.contains("files/posts"), "{out}");
    assert!(out.contains("posts: listRule \"\" and viewRule \"\" → read(\"any\")"), "{out}");
    assert!(out.contains("updateRule \"author = @request.auth.id\" → turn on document security"), "{out}");
    assert!(out.contains("deleteRule null (locked) → grant no delete permission"), "{out}");
    assert!(out.contains("relation to users kept as the plain id"), "{out}");
    assert!(out.contains("collection stats: a view collection"), "{out}");
    assert!(out.contains("auth collection users: 1 user(s) have no password on Zarpa and must reset it"), "{out}");
    // Never a hash, password, token or email in the output or the state.
    let state = w.state();
    for secret in [HASH_ANA, PASSWORD, TOKEN, ANA_EMAIL, EMAIL] {
        assert!(!out.contains(secret) && !err.contains(secret) && !state.contains(secret), "{secret} leaked");
    }
}

#[test]
fn dry_run_shows_the_plan_and_writes_nothing() {
    let (src, target) = (MockServer::start(), MockServer::start());
    source(&src, users_records(), posts_records());
    sql_api(&src);
    let w = world(&target);
    let bodies: Bodies = Arc::new(Mutex::new(Vec::new()));
    target_create(&target, &bodies);
    let mut a = w.args(&src, "schema,users,data,files");
    a.dry_run = true;
    a.yes = false;
    let (code, out, err) = w.run(&target, &a);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(bodies.lock().unwrap().is_empty(), "a dry run writes nothing");
    assert!(w.state().is_empty());
    for want in [
        "auth collection users: 2 user(s), with their bcrypt password hashes (through the superuser SQL API)",
        "collection posts → collection posts: 1 document(s)",
        "status (select) → enum",
        "tags (select) → string[]",
        "author (relation) → string",
        "1 index(es), 1 unique",
        "files → bucket posts",
        "collection stats: skipped",
        "createRule \"@request.auth.id != \"\"\" → create(\"users\")",
        "notes (text) → string (hidden: read directly)",
        "Stop writes to PocketBase while it runs",
        "Dry run: nothing was copied.",
    ] {
        assert!(out.contains(want), "{want} in\n{out}");
    }
}

#[test]
fn sqlite_copy_gives_hashes_only_where_it_is_as_new_as_the_record() {
    let (src, target) = (MockServer::start(), MockServer::start());
    source(&src, users_records(), json!([]));
    // PocketBase before 0.39: no SQL API.
    src.mock(|when, then| {
        when.method(POST).path("/api/sql");
        then.status(404).json_body(json!({"status": 404, "message": "Not found."}));
    });
    let db_dir = tempfile::tempdir().unwrap();
    let db = db_dir.path().join("data.db");
    {
        let c = rusqlite::Connection::open(&db).unwrap();
        c.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE _collections (id TEXT PRIMARY KEY, name TEXT);
             INSERT INTO _collections VALUES ('pbc_users', 'users'), ('pbc_posts', 'posts');
             CREATE TABLE users (id TEXT PRIMARY KEY, password TEXT, email TEXT, updated TEXT);",
        )
        .unwrap();
        // u1 as new as the server's record; u2 changed since the copy (an old password).
        c.execute(
            "INSERT INTO users VALUES ('u1', ?1, 'x', '2024-01-01 00:00:00.000Z'), ('u2', ?1, 'y', '2024-01-02 00:00:00.000Z')",
            [HASH_ANA],
        )
        .unwrap();
    }
    let before = std::fs::read(&db).unwrap();
    let w = world(&target);
    let bodies: Bodies = Arc::new(Mutex::new(Vec::new()));
    target_create(&target, &bodies);
    let mut a = w.args(&src, "users");
    a.sqlite = Some(db.clone());
    let (code, out, err) = w.run(&target, &a);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    let b = bodies.lock().unwrap().clone();
    let with_hash = by(&b, "/v1/users/bcrypt");
    assert_eq!(with_hash.len(), 1, "{b:?}");
    assert!(with_hash[0].contains("\"u1\""));
    assert_eq!(json_at(&b, "/v1/users")["userId"], "u2", "the stale hash is never used");
    assert!(out.contains("1 user(s) have no password") && out.contains("stale backup, reset needed"), "{out}");
    assert_eq!(std::fs::read(&db).unwrap(), before, "the SQLite file is only read");
    for side in ["data.db-wal", "data.db-shm"] {
        assert!(!db_dir.path().join(side).exists(), "{side} was created");
    }

    // A non-empty -wal beside the file: a live database, warned about.
    let live = db_dir.path().join("live.db");
    std::fs::copy(&db, &live).unwrap();
    std::fs::write(db_dir.path().join("live.db-wal"), b"not checkpointed").unwrap();
    let w3 = world(&target);
    let mut a = w3.args(&src, "users");
    a.sqlite = Some(live);
    a.dry_run = true;
    let (code, _, err) = w3.run(&target, &a);
    assert_eq!(code, exit::OK, "{err}");
    assert!(err.contains("live.db-wal holds changes") && err.contains("consistent copy"), "{err}");

    // A data.db of another PocketBase is refused before anything is copied.
    let other = db_dir.path().join("other.db");
    rusqlite::Connection::open(&other).unwrap().execute_batch("CREATE TABLE _collections (id TEXT);").unwrap();
    let w2 = world(&target);
    let mut a = w2.args(&src, "users");
    a.sqlite = Some(other);
    let (code, _, err) = w2.run(&target, &a);
    assert_eq!(code, exit::RUNTIME, "{err}");
    assert!(err.contains("not this PocketBase's data.db"), "{err}");
}

#[test]
fn taken_id_or_email_is_a_conflict_and_gets_no_profile() {
    let (src, target) = (MockServer::start(), MockServer::start());
    let mut users = users_records();
    // No email on PocketBase; on Zarpa the id belongs to someone with one.
    users
        .as_array_mut()
        .unwrap()
        .push(json!({"id": "u3", "email": "", "name": "Cy", "updated": "2024-01-01 00:00:00.000Z"}));
    source(&src, users, json!([]));
    sql_api(&src);
    let w = world(&target);
    // Both creates answer 409; u1 is the same person (an earlier run), u2's email belongs to someone else.
    target.mock(|when, then| {
        when.method(POST).path("/v1/users/bcrypt");
        then.status(409).json_body(json!({"type": "user_already_exists", "message": "x", "code": 409}));
    });
    target.mock(|when, then| {
        when.method(POST).path("/v1/users");
        then.status(409).json_body(json!({"type": "user_already_exists", "message": "x", "code": 409}));
    });
    target.mock(|when, then| {
        when.method(GET).path("/v1/users/u1");
        then.status(200).json_body(json!({"$id": "u1", "email": ANA_EMAIL, "labels": ["vip"]}));
    });
    target.mock(|when, then| {
        when.method(GET).path("/v1/users/u3");
        then.status(200).json_body(json!({"$id": "u3", "email": "other@example.com", "labels": ["admins"]}));
    });
    target.mock(|when, then| {
        when.method(GET).path("/v1/users/u2");
        then.status(404).json_body(json!({"type": "user_not_found", "message": "x", "code": 404}));
    });
    let bodies: Bodies = Arc::new(Mutex::new(Vec::new()));
    target_create(&target, &bodies);
    let (code, out, err) = w.run(&target, &w.args(&src, "users,data"));
    assert_eq!(code, exit::RUNTIME, "the conflict is a failure: {out}\n{err}");
    assert!(out.contains("user u2: its id or email is already used by another Zarpa user"), "{out}");
    let b = bodies.lock().unwrap().clone();
    // The same user existed: the label is added to its labels, never replacing them; the others get nothing.
    assert_eq!(json_at(&b, "/v1/users/u1/labels")["labels"], json!(["vip", "users"]));
    assert!(by(&b, "/v1/users/u2/labels").is_empty());
    assert!(out.contains("user u3: its id or email is already used"), "{out}");
    assert!(by(&b, "/v1/users/u3/labels").is_empty() && by(&b, "/v1/users/u3/verification").is_empty());
    let docs: Vec<Value> = by(&b, "/v1/databases/main/collections/users/documents")
        .iter()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(docs.len(), 1, "no profile document for a user Zarpa does not have: {docs:?}");
    assert_eq!(docs[0]["documentId"], "u1");
    assert!(out.contains("record users/u2: no Zarpa user with this id and email"), "{out}");
    assert!(!out.contains("bo@example.com") && !w.state().contains("bo@example.com"));
}

#[test]
fn hidden_fields_left_out_without_a_direct_read_are_reported() {
    let (src, target) = (MockServer::start(), MockServer::start());
    source(&src, json!([]), posts_records());
    src.mock(|when, then| {
        when.method(POST).path("/api/sql");
        then.status(403).json_body(json!({"status": 403, "message": "Forbidden."}));
    });
    let w = world(&target);
    let bodies: Bodies = Arc::new(Mutex::new(Vec::new()));
    target_create(&target, &bodies);
    let (code, out, err) = w.run(&target, &w.args(&src, "data"));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    let doc = json_at(&bodies.lock().unwrap(), "/v1/databases/main/collections/posts/documents");
    assert!(doc["data"].get("notes").is_none());
    assert!(out.contains("hidden field(s) notes were not in PocketBase's answers"), "{out}");
}

#[test]
fn without_hashes_users_are_created_without_passwords_and_told_to_reset() {
    let (src, target) = (MockServer::start(), MockServer::start());
    source(&src, users_records(), json!([]));
    src.mock(|when, then| {
        when.method(POST).path("/api/sql");
        then.status(403).json_body(json!({"status": 403, "message": "Forbidden."}));
    });
    let w = world(&target);
    let bodies: Bodies = Arc::new(Mutex::new(Vec::new()));
    target_create(&target, &bodies);
    let (code, out, err) = w.run(&target, &w.args(&src, "users"));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    let b = bodies.lock().unwrap().clone();
    assert_eq!(by(&b, "/v1/users").len(), 2);
    assert!(by(&b, "/v1/users/bcrypt").is_empty());
    assert!(out.contains("WITHOUT passwords") && out.contains("--sqlite"), "{out}");
    assert!(out.contains("2 user(s) have no password on Zarpa and must reset it"), "{out}");
}

#[test]
fn users_paged_by_cursor_and_resumed_without_duplicates() {
    let (src, target) = (MockServer::start(), MockServer::start());
    let first: Vec<Value> =
        (0..200).map(|i| json!({"id": format!("u{i:03}"), "email": format!("{i}@example.com")})).collect();
    source(&src, Value::Array(first), json!([]));
    sql_api(&src);
    src.mock(|when, then| {
        when.method(GET).path("/api/collections/users/records").query_param("filter", "id>\"u199\"");
        then.status(200).json_body(json!({"items": [{"id": "u200", "email": "200@example.com"}]}));
    });
    let w = world(&target);
    let bodies: Bodies = Arc::new(Mutex::new(Vec::new()));
    target_create(&target, &bodies);
    let (code, out, err) = w.run(&target, &w.args(&src, "users"));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    let users: Vec<Value> = bodies
        .lock()
        .unwrap()
        .iter()
        .filter(|(p, _)| p == "/v1/users" || p == "/v1/users/bcrypt")
        .map(|(_, s)| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(users.len(), 201);
    assert_eq!(users[200]["userId"], "u200");
    assert!(w.state().contains("\"users/users\": \"u200\""), "{}", w.state());
    // Again without --resume: refused; with it, nothing is copied twice.
    let (code, _, err) = w.run(&target, &w.args(&src, "users"));
    assert_eq!(code, exit::USAGE, "{err}");
    assert!(err.contains("--resume"));
    let mut a = w.args(&src, "users");
    a.resume = true;
    let before = bodies.lock().unwrap().len();
    let (code, out, _) = w.run(&target, &a);
    assert_eq!(code, exit::OK);
    assert!(out.contains("users: done in an earlier run"), "{out}");
    assert_eq!(bodies.lock().unwrap().len(), before);
}

#[test]
fn secrets_never_as_arguments_and_old_servers_refused() {
    let (src, target) = (MockServer::start(), MockServer::start());
    let w = world(&target);
    let mut a = w.args(&src, "schema");
    a.key_on_argv = true;
    let (code, _, err) = w.run(&target, &a);
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("POCKETBASE_TOKEN or POCKETBASE_ADMIN_PASSWORD"), "{err}");
    // No way to sign in.
    let mut a = w.args(&src, "schema");
    a.pb_email_env = None;
    let (code, _, err) = w.run(&target, &a);
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("POCKETBASE_TOKEN") && err.contains("POCKETBASE_ADMIN_EMAIL"), "{err}");
    // Plain http to another machine is refused.
    let mut a = w.args(&src, "schema");
    a.pb_url = Some("http://pb.example.com".into());
    let (code, _, err) = w.run(&target, &a);
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("cleartext"), "{err}");
    // A token from POCKETBASE_TOKEN, and a PocketBase older than 0.23.
    src.mock(|when, then| {
        when.method(GET).path("/api/collections").header("authorization", TOKEN);
        then.status(200)
            .json_body(json!({"totalPages": 1, "items": [{"id": "x", "name": "posts", "type": "base", "schema": []}]}));
    });
    let mut a = w.args(&src, "schema");
    a.pb_email_env = None;
    a.key_env = None;
    a.pb_token_env = Some(TOKEN.into());
    let (code, _, err) = w.run(&target, &a);
    assert_eq!(code, exit::RUNTIME);
    assert!(err.contains("older than 0.23"), "{err}");
    assert!(!err.contains(TOKEN));
}

#[test]
fn protected_large_file_streams_in_chunks_under_its_id() {
    let (src, target) = (MockServer::start(), MockServer::start());
    let rec = json!([{"id": "p9", "title": "Big", "cover": "", "secret": "s_big.bin"}]);
    source(&src, json!([]), rec);
    src.mock(|when, then| {
        when.method(POST).path("/api/files/token").header("authorization", TOKEN);
        then.status(200).json_body(json!({"token": "file_tok"}));
    });
    let big = vec![b'z'; 6 * 1024 * 1024 + 10];
    src.mock(|when, then| {
        when.method(GET).path("/api/files/pbc_posts/p9/s_big.bin").query_param("token", "file_tok");
        then.status(200).body(big.clone());
    });
    let w = world(&target);
    let ranges = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&ranges);
    target.mock(|when, then| {
        when.method(POST).path("/v1/storage/buckets/posts/files").is_true(move |r| {
            let range = r.headers().get("content-range").map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
            seen.lock().unwrap().push((range, r.body_vec().len()));
            true
        });
        then.status(201).json_body(json!({"$id": "up1"}));
    });
    let (code, out, err) = w.run(&target, &w.args(&src, "files"));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    let r = ranges.lock().unwrap().clone();
    let total = big.len();
    assert_eq!(r.len(), 2, "{r:?}");
    assert_eq!(r[0].0, format!("bytes 0-{}/{total}", 5 * 1024 * 1024 - 1));
    assert_eq!(r[1].0, format!("bytes {}-{}/{total}", 5 * 1024 * 1024, total - 1));
    assert!(out.contains("files/posts"), "{out}");
    assert!(!out.contains("file_tok") && !w.state().contains("file_tok"));
}

#[test]
fn dry_run_counts_emails_shared_by_auth_collections() {
    let (src, target) = (MockServer::start(), MockServer::start());
    src.mock(|when, then| {
        when.method(POST).path("/api/collections/_superusers/auth-with-password");
        then.status(200).json_body(json!({"token": TOKEN}));
    });
    let mut staff = users_collection();
    staff["id"] = json!("pbc_staff");
    staff["name"] = json!("staff");
    src.mock(|when, then| {
        when.method(GET).path("/api/collections");
        then.status(200).json_body(json!({"totalPages": 1, "items": [users_collection(), staff]}));
    });
    for (coll, email) in [("users", ANA_EMAIL), ("staff", "ANA@example.com")] {
        src.mock(|when, then| {
            when.method(GET).path(format!("/api/collections/{coll}/records")).query_param("perPage", "1");
            then.status(200).json_body(json!({"totalItems": 1, "items": []}));
        });
        src.mock(|when, then| {
            when.method(GET).path(format!("/api/collections/{coll}/records")).query_param("perPage", "200");
            then.status(200).json_body(json!({"items": [{"id": format!("{coll}1"), "email": email}]}));
        });
    }
    sql_api(&src);
    let w = world(&target);
    let mut a = w.args(&src, "users");
    a.dry_run = true;
    let (code, out, err) = w.run(&target, &a);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("1 email(s) belong to users of more than one auth collection"), "{out}");
    assert!(!out.contains(ANA_EMAIL) && !out.to_lowercase().contains("ana@example.com"));
}
