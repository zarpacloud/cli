//! Additive schema plan/apply, seed loading and `zarpa deploy --schema`.
use httpmock::prelude::*;
use httpmock::{Mock, MockServer};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use time::macros::datetime;
use zarpa_cli::apply::{self, Conflict, Op, RemoteBucket, RemoteCollection, RemoteSchema, execute, plan, snapshot};
use zarpa_cli::commands::deploy::{self, DeployArgs, DeployEnv};
use zarpa_cli::console::ConsoleApi;
use zarpa_cli::endpoint::Endpoint;
use zarpa_cli::envfile::{Credentials, ProjectFile};
use zarpa_cli::exit;
use zarpa_cli::http::Secret;
use zarpa_cli::locale::Locale;
use zarpa_cli::manifest::{AttrType, Manifest, Mode, validate};
use zarpa_cli::project::{KeySource, ProjectApi};
use zarpa_cli::proof::Proofs;
use zarpa_cli::seed::{PASSWORD_LEN, SeedSet, apply_seed, load_seed, resolve_now};

fn notas_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/templates/notas")
}

fn notas_raw() -> Value {
    serde_json::from_str(&std::fs::read_to_string(notas_dir().join("zarpa.json")).unwrap()).unwrap()
}

fn notas() -> Manifest {
    validate(&notas_raw(), Mode::Template).expect("notas fixture is valid")
}

/// The project exactly as `m` describes it (permissions as the engine
/// stores them: `write` expanded).
fn remote_like(m: &Manifest) -> RemoteSchema {
    let collections = m
        .collections
        .iter()
        .map(|c| {
            let rc = RemoteCollection {
                name: c.name.clone(),
                permissions: apply::permission_set(&c.permissions).into_iter().collect(),
                document_security: c.document_security,
                attributes: c.attributes.iter().map(|a| (a.key.clone(), a.clone())).collect(),
                indexes: c.indexes.iter().map(|i| (i.key.clone(), i.clone())).collect(),
                ..RemoteCollection::default()
            };
            (c.id.clone(), rc)
        })
        .collect();
    let buckets = m
        .buckets
        .iter()
        .map(|b| {
            let rb = RemoteBucket {
                name: b.name.clone(),
                permissions: b.permissions.clone(),
                file_security: b.file_security,
                maximum_file_size: b.maximum_file_size,
                allowed_file_extensions: b.allowed_file_extensions.clone(),
                ..RemoteBucket::default()
            };
            (b.id.clone(), rb)
        })
        .collect();
    RemoteSchema { database: true, collections, buckets }
}

fn position(ops: &[Op], op: &Op) -> usize {
    ops.iter().position(|o| o == op).unwrap_or_else(|| panic!("{op:?} not planned"))
}

// ---- plan (pure) -----------------------------------------------------------

#[test]
fn empty_remote_plans_everything_in_order() {
    let m = notas();
    let p = plan(&m, &RemoteSchema::default());
    assert_eq!(p.ops[0], Op::CreateDatabase);
    assert!(p.conflicts.is_empty() && p.untouched.is_empty());
    let ix = position(&p.ops, &Op::CreateIndex("notes".into(), "by_title".into()));
    assert!(position(&p.ops, &Op::CreateAttribute("notes".into(), "title".into())) < ix);
    for c in &m.collections {
        let create = position(&p.ops, &Op::CreateCollection(c.id.clone()));
        for a in &c.attributes {
            assert!(create < position(&p.ops, &Op::CreateAttribute(c.id.clone(), a.key.clone())));
        }
    }
    // Attributes keep manifest order; buckets come last.
    let attrs: Vec<&Op> = p.ops.iter().filter(|o| matches!(o, Op::CreateAttribute(..))).collect();
    assert_eq!(attrs[0], &Op::CreateAttribute("notes".into(), "title".into()));
    assert_eq!(attrs[4], &Op::CreateAttribute("tags".into(), "label".into()));
    assert_eq!(p.ops.last(), Some(&Op::CreateBucket("attachments".into())));
    assert_eq!(p.ops.len(), 1 + 2 + 5 + 1 + 1);
}

#[test]
fn identical_remote_plans_nothing() {
    let m = notas();
    let p = plan(&m, &remote_like(&m));
    assert!(p.ops.is_empty() && p.conflicts.is_empty(), "{p:#?}");
    assert!(p.untouched.is_empty());
}

#[test]
fn new_attribute_is_additive() {
    let m = notas();
    let mut remote = remote_like(&m);
    remote.collections.get_mut("notes").unwrap().attributes.remove("title");
    remote.collections.get_mut("notes").unwrap().indexes.clear();
    let p = plan(&m, &remote);
    assert_eq!(
        p.ops,
        vec![Op::CreateAttribute("notes".into(), "title".into()), Op::CreateIndex("notes".into(), "by_title".into())]
    );
    let mut remote = remote_like(&m);
    remote.collections.get_mut("notes").unwrap().attributes.remove("title");
    assert_eq!(plan(&m, &remote).ops, vec![Op::CreateAttribute("notes".into(), "title".into())]);
}

#[test]
fn type_change_is_a_conflict_not_an_op() {
    let m = notas();
    let mut remote = remote_like(&m);
    remote.collections.get_mut("notes").unwrap().attributes.get_mut("title").unwrap().kind = AttrType::Integer;
    let p = plan(&m, &remote);
    assert_eq!(p.conflicts[0].target, "notes.title");
    assert!(p.conflicts[0].reason.contains("integer"), "{}", p.conflicts[0].reason);
    assert!(p.ops.is_empty());
}

#[test]
fn size_required_array_elements_and_index_changes_conflict() {
    let m = notas();
    let edits: [fn(&mut RemoteCollection); 5] = [
        |c| c.attributes.get_mut("title").unwrap().size = Some(100),
        |c| c.attributes.get_mut("title").unwrap().required = false,
        |c| c.attributes.get_mut("title").unwrap().array = true,
        |c| c.indexes.get_mut("by_title").unwrap().kind = zarpa_cli::manifest::IndexType::Unique,
        |c| c.indexes.get_mut("by_title").unwrap().orders = vec![zarpa_cli::manifest::Order::Desc],
    ];
    for edit in edits {
        let mut remote = remote_like(&m);
        edit(remote.collections.get_mut("notes").unwrap());
        let p = plan(&m, &remote);
        assert_eq!(p.conflicts.len(), 1, "{p:#?}");
        assert!(p.ops.is_empty());
    }
    // An explicit ASC equals no order.
    let mut remote = remote_like(&m);
    remote.collections.get_mut("notes").unwrap().indexes.get_mut("by_title").unwrap().orders =
        vec![zarpa_cli::manifest::Order::Asc];
    assert!(plan(&m, &remote).conflicts.is_empty());
}

#[test]
fn enum_elements_conflict() {
    let mut raw = notas_raw();
    raw["collections"][1]["attributes"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "key": "color", "type": "enum", "required": false, "elements": ["red", "blue"] }));
    let m = validate(&raw, Mode::Template).unwrap();
    let mut remote = remote_like(&m);
    remote.collections.get_mut("tags").unwrap().attributes.get_mut("color").unwrap().elements = vec!["red".into()];
    let p = plan(&m, &remote);
    assert_eq!(p.conflicts, vec![Conflict { target: "tags.color".into(), reason: p.conflicts[0].reason.clone() }]);
    assert!(p.conflicts[0].reason.contains("elements"));
}

#[test]
fn permission_change_updates_collection() {
    let m = notas();
    let mut remote = remote_like(&m);
    remote.collections.get_mut("notes").unwrap().permissions = vec!["read(\"any\")".into()];
    let p = plan(&m, &remote);
    assert_eq!(p.ops, vec![Op::UpdateCollection("notes".into())]);
    assert_eq!(
        apply::render(&p, &m, &remote),
        vec![r#"~ update collection notes (permissions -read("any") +create("users"))"#]
    );

    // `write("users")` in the manifest equals update+delete in the project.
    let mut remote = remote_like(&m);
    remote.collections.get_mut("tags").unwrap().permissions =
        vec!["delete(\"users\")".into(), "read(\"users\")".into(), "update(\"users\")".into()];
    assert!(plan(&m, &remote).ops.is_empty());

    let mut remote = remote_like(&m);
    remote.collections.get_mut("tags").unwrap().document_security = true;
    remote.buckets.get_mut("attachments").unwrap().maximum_file_size = 1;
    let p = plan(&m, &remote);
    assert_eq!(p.ops, vec![Op::UpdateCollection("tags".into()), Op::UpdateBucket("attachments".into())]);
    assert_eq!(
        apply::render(&p, &m, &remote),
        vec!["~ update collection tags (documentSecurity)", "~ update bucket attachments (maximumFileSize)"]
    );
}

#[test]
fn extra_remote_collection_is_untouched() {
    let m = notas();
    let mut remote = remote_like(&m);
    let legacy = remote.collections["tags"].clone();
    remote.collections.insert("legacy".into(), legacy);
    let p = plan(&m, &remote);
    assert_eq!(p.untouched, vec!["collections/legacy"]);
    assert!(p.ops.is_empty());

    let mut remote = remote_like(&m);
    let old = remote.collections["notes"].attributes["title"].clone();
    remote.collections.get_mut("notes").unwrap().attributes.insert("old".into(), old);
    let b = remote.buckets["attachments"].clone();
    remote.buckets.insert("archive".into(), b);
    let p = plan(&m, &remote);
    assert_eq!(p.untouched, vec!["collections/notes/attributes/old", "buckets/archive"]);
    assert_eq!(
        apply::render(&p, &m, &remote),
        vec!["= untouched collections/notes/attributes/old", "= untouched buckets/archive"]
    );
}

// ---- snapshot and execute (mock engine) ------------------------------------

const KEY: &str = "zk_session_for_tests";

fn token() -> Secret {
    Secret::new(format!("zat_{}", "b2".repeat(24)))
}

fn mock_mint(server: &MockServer) -> Mock<'_> {
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/projects/shop/session-key");
        then.status(201).json_body(json!({"keyId": "k", "secret": KEY, "scopes": [], "expiresAt": null}));
    })
}

fn api(server: &MockServer) -> ProjectApi {
    let ep = Endpoint::parse(&server.base_url()).unwrap();
    ProjectApi::new(ep.clone(), "shop", KeySource::Session(ConsoleApi::new(ep, token()), "shop".into()))
}

/// The engine's JSON for the notas schema, with `tweak` applied.
fn engine_collections(tweak: impl Fn(&mut Value)) -> Value {
    let mut v = json!({"total": 2, "collections": [
        {
            "$id": "notes", "name": "Notes", "$permissions": ["create(\"users\")"], "documentSecurity": true,
            "enabled": true, "description": "", "databaseId": "main",
            "attributes": [
                {"key": "title", "type": "string", "status": "available", "required": true, "array": false, "size": 200, "default": null},
                {"key": "body", "type": "string", "required": false, "array": false, "size": 5000, "default": ""},
                {"key": "pinned", "type": "boolean", "required": false, "array": false, "default": false},
                {"key": "dueAt", "type": "datetime", "format": "datetime", "required": false, "array": false, "default": null}
            ],
            "indexes": [{"$id": "by_title", "key": "by_title", "type": "key", "attributes": ["title"], "orders": [], "lengths": []}]
        },
        {
            "$id": "tags", "name": "Tags", "documentSecurity": false, "enabled": true, "description": "",
            "$permissions": ["read(\"users\")", "update(\"users\")", "delete(\"users\")"],
            "attributes": [{"key": "label", "type": "string", "required": true, "array": false, "size": 40}],
            "indexes": []
        }
    ]});
    tweak(&mut v);
    v
}

fn engine_buckets() -> Value {
    json!({"total": 1, "buckets": [{
        "$id": "attachments", "name": "Attachments", "$permissions": ["create(\"users\")"], "fileSecurity": true,
        "maximumFileSize": 10_000_000, "allowedFileExtensions": ["png", "jpg", "pdf"], "compression": "none",
        "enabled": true, "description": "", "encryption": true, "antivirus": true, "transformations": true,
        "stripMetadata": false, "totalSize": 0
    }]})
}

fn mock_schema(server: &MockServer, database: bool, collections: Value, buckets: Value) {
    server.mock(|when, then| {
        when.method(GET).path("/v1/databases/main");
        if database {
            then.status(200).json_body(json!({"$id": "main", "name": "Main"}));
        } else {
            then.status(404).json_body(json!({"message": "x", "code": 404, "type": "database_not_found"}));
        }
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

#[test]
fn snapshot_reads_the_engine_shapes() {
    let server = MockServer::start();
    mock_mint(&server);
    mock_schema(
        &server,
        true,
        engine_collections(|v| {
            v["collections"][1]["attributes"].as_array_mut().unwrap().extend([
                json!({"key": "mail", "type": "string", "format": "email", "required": false, "array": false}),
                json!({"key": "ratio", "type": "double", "required": false, "array": false, "min": 0, "max": 1.5}),
            ]);
        }),
        engine_buckets(),
    );
    let m = notas();
    let remote = snapshot(&api(&server), &m).unwrap();
    assert!(remote.database);
    let tags = &remote.collections["tags"];
    assert_eq!(tags.attributes["mail"].kind, AttrType::Email);
    assert_eq!(tags.attributes["ratio"].kind, AttrType::Float);
    assert_eq!(remote.buckets["attachments"].maximum_file_size, 10_000_000);
    // The engine's own view of the fixture plans no change, only the two
    // extra attributes are left alone.
    let p = plan(&m, &remote);
    assert!(p.ops.is_empty() && p.conflicts.is_empty(), "{p:#?}");
    assert_eq!(p.untouched, vec!["collections/tags/attributes/mail", "collections/tags/attributes/ratio"]);
}

#[test]
fn snapshot_without_database_skips_collections() {
    let server = MockServer::start();
    mock_mint(&server);
    let colls = server.mock(|when, then| {
        when.method(GET).path("/v1/databases/main/collections");
        then.status(404);
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/databases/main");
        then.status(404).json_body(json!({"message": "x", "code": 404, "type": "database_not_found"}));
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/storage/buckets");
        then.status(200).json_body(json!({"total": 0, "buckets": []}));
    });
    let remote = snapshot(&api(&server), &notas()).unwrap();
    assert_eq!(remote, RemoteSchema::default());
    colls.assert_calls(0);
}

#[test]
fn execute_refuses_conflicts() {
    let server = MockServer::start();
    let any = server.mock(|when, then| {
        when.any_request();
        then.status(500);
    });
    let m = notas();
    let mut remote = remote_like(&m);
    remote.collections.get_mut("notes").unwrap().attributes.get_mut("title").unwrap().kind = AttrType::Integer;
    remote.collections.get_mut("tags").unwrap().name = "Old".into();
    let p = plan(&m, &remote);
    assert!(!p.ops.is_empty() && !p.conflicts.is_empty());
    assert!(execute(&p, &m, &remote, &api(&server)).unwrap_err().to_string().contains("conflict"));
    any.assert_calls(0);
}

#[test]
fn execute_builds_requests_from_the_manifest() {
    let server = MockServer::start();
    mock_mint(&server);
    let db = server.mock(|when, then| {
        when.method(POST).path("/v1/databases").json_body(json!({"databaseId": "main", "name": "Main"}));
        then.status(201).json_body(json!({}));
    });
    let colls = server.mock(|when, then| {
        when.method(POST).path("/v1/databases/main/collections");
        then.status(201).json_body(json!({}));
    });
    // A 5000.0 in raw JSON reaches the engine as the integer 5000.
    let body = server.mock(|when, then| {
        when.method(POST).path("/v1/databases/main/collections/notes/attributes/string").json_body(json!({
            "key": "body", "required": false, "array": false, "size": 5000, "default": ""
        }));
        then.status(202).json_body(json!({}));
    });
    let attrs = server.mock(|when, then| {
        when.method(POST).is_true(|req| req.uri().path().contains("/attributes/"));
        then.status(202).json_body(json!({}));
    });
    let index = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/databases/main/collections/notes/indexes")
            .json_body(json!({"key": "by_title", "type": "key", "attributes": ["title"]}));
        then.status(409).json_body(json!({"message": "dup", "code": 409, "type": "index_already_exists"}));
    });
    let bucket = server.mock(|when, then| {
        when.method(POST).path("/v1/storage/buckets").json_body(json!({
            "bucketId": "attachments", "name": "Attachments", "permissions": ["create(\"users\")"],
            "fileSecurity": true, "enabled": true, "maximumFileSize": 10_000_000,
            "allowedFileExtensions": ["png", "jpg", "pdf"]
        }));
        then.status(201).json_body(json!({}));
    });
    let mut raw = notas_raw();
    raw["collections"][0]["attributes"][1]["size"] = json!(5000.0);
    let m = validate(&raw, Mode::Template).unwrap();
    let p = plan(&m, &RemoteSchema::default());
    assert_eq!(execute(&p, &m, &RemoteSchema::default(), &api(&server)).unwrap(), p.ops.len());
    db.assert_calls(1);
    colls.assert_calls(2);
    body.assert_calls(1);
    // title, pinned, dueAt, label (body matched its own mock first).
    attrs.assert_calls(4);
    index.assert_calls(1);
    bucket.assert_calls(1);
}

#[test]
fn execute_stops_at_the_first_failure_and_names_it() {
    let server = MockServer::start();
    mock_mint(&server);
    server.mock(|when, then| {
        when.method(POST).path("/v1/databases");
        then.status(201).json_body(json!({}));
    });
    let colls = server.mock(|when, then| {
        when.method(POST).path("/v1/databases/main/collections");
        then.status(400).json_body(json!({"message": "bad name", "code": 400, "type": "general_argument_invalid"}));
    });
    let m = notas();
    let err = execute(&plan(&m, &RemoteSchema::default()), &m, &RemoteSchema::default(), &api(&server)).unwrap_err();
    let text = format!("{err:#}");
    assert!(text.contains("create collection notes failed") && text.contains("bad name"), "{text}");
    // The error says how far it got and how to resume.
    assert!(
        text.contains("after 1 of 10 change(s)") && text.contains("again to resume") && text.contains("they are kept"),
        "{text}"
    );
    colls.assert_calls(1);
}

// ---- seed ------------------------------------------------------------------

#[test]
fn now_tokens_resolve() {
    let now = datetime!(2026-11-30 12:00:00 UTC);
    let mut v = json!({
        "a": "@now", "b": "@now-3d", "c": "@now+2h", "d": "@now+90m", "e": "x@now", "f": "@now-3w",
        "nested": ["@now+1d", {"g": "@now"}], "n": 5
    });
    resolve_now(&mut v, now).unwrap();
    assert_eq!(v["a"], "2026-11-30T12:00:00.000+00:00");
    assert_eq!(v["b"], "2026-11-27T12:00:00.000+00:00");
    assert_eq!(v["c"], "2026-11-30T14:00:00.000+00:00");
    assert_eq!(v["d"], "2026-11-30T13:30:00.000+00:00");
    assert_eq!(v["e"], "x@now");
    assert_eq!(v["f"], "@now-3w");
    assert_eq!(v["nested"][0], "2026-12-01T12:00:00.000+00:00");
    assert_eq!(v["nested"][1]["g"], "2026-11-30T12:00:00.000+00:00");
    assert_eq!(v["n"], 5);
}

#[test]
fn today_tokens_resolve_to_utc_grid() {
    // 18:45 UTC is already the next day east of UTC: the grid stays UTC.
    let now = datetime!(2026-12-01 18:45:00 UTC);
    let mut v = json!({
        "a": "@today", "b": "@today+2d@15:00", "c": "@today-1d", "d": "@today@00:00", "e": "@today@23:59",
        "f": "x@today", "g": ["@today-30d@09:05"], "h": "@today+0d"
    });
    resolve_now(&mut v, now).unwrap();
    assert_eq!(v["a"], "2026-12-01T00:00:00.000+00:00");
    assert_eq!(v["b"], "2026-12-03T15:00:00.000+00:00");
    assert_eq!(v["c"], "2026-11-30T00:00:00.000+00:00");
    assert_eq!(v["d"], "2026-12-01T00:00:00.000+00:00");
    assert_eq!(v["e"], "2026-12-01T23:59:00.000+00:00");
    assert_eq!(v["f"], "x@today", "only whole strings are tokens");
    assert_eq!(v["g"][0], "2026-11-01T09:05:00.000+00:00");
    assert_eq!(v["h"], "2026-12-01T00:00:00.000+00:00");
    // A non-UTC `now` lands on the same UTC day.
    let east = datetime!(2026-12-02 01:00:00 +05:00);
    let mut v = json!("@today");
    resolve_now(&mut v, east).unwrap();
    assert_eq!(v, "2026-12-01T00:00:00.000+00:00");
    // Malformed or out of range: an error naming the string, never data.
    for bad in [
        "@today-1d@24:00",
        "@today@7:00",
        "@today+1h",
        "@today+2d15:00",
        "@today+1d@12:60",
        "@todays",
        "@today+36601d",
        "@today-123456d",
        "@today ",
    ] {
        let mut v = json!({"x": [bad]});
        assert_eq!(resolve_now(&mut v, now).unwrap_err(), bad, "{bad}");
    }
    let mut v = json!("@today+36600d@00:00");
    resolve_now(&mut v, now).unwrap();
    assert!(v.as_str().unwrap().starts_with("2127-"), "{v}");
}

#[test]
fn seed_dates_are_checked_and_sent_as_data() {
    let now = datetime!(2026-12-01 18:45:00 UTC);
    let body =
        r#"[{"$id": "a", "title": "x", "$createdAt": "@today-2d@09:30", "$updatedAt": "@now", "$sequence": "9"}]"#;
    let dir = seed_copy(&[("notes.json", body)]);
    let seed = load_seed(dir.path(), &notas(), now).unwrap();
    assert_eq!(seed.documents[0].1["$createdAt"], "2026-11-29T09:30:00.000+00:00");

    let server = MockServer::start();
    mock_mint(&server);
    let doc = server.mock(|when, then| {
        when.method(POST).path("/v1/databases/main/collections/notes/documents").json_body(json!({
            "documentId": "a",
            "data": {
                "title": "x",
                "$createdAt": "2026-11-29T09:30:00.000+00:00",
                "$updatedAt": "2026-12-01T18:45:00.000+00:00"
            }
        }));
        then.status(201).json_body(json!({}));
    });
    let tmp = tempfile::tempdir().unwrap();
    let only_docs = SeedSet { users: vec![], teams: vec![], documents: seed.documents };
    apply_seed(&only_docs, "main", &api(&server), &mut Credentials::open(tmp.path()).unwrap()).unwrap();
    doc.assert_calls(1);

    for bad in [r#""yesterday""#, "7", "null", r#""2026-02-30""#] {
        let body = format!(r#"[{{"$id": "a", "title": "x", "$createdAt": {bad}}}]"#);
        let dir = seed_copy(&[("notes.json", &body)]);
        let err = load_seed(dir.path(), &notas(), now).unwrap_err().to_string();
        assert!(err.contains("notes.json[0]") && err.contains("$createdAt"), "{bad}: {err}");
    }
}

/// The notas manifest plus one team holding the demo user.
fn notas_with_team() -> Manifest {
    let mut raw = notas_raw();
    raw["seed"]["teams"] = json!([
        { "id": "acme", "name": "Acme", "members": [{ "userId": "demo", "roles": ["owner", "billing"] }] }
    ]);
    validate(&raw, Mode::Template).expect("notas with a team is valid")
}

#[test]
fn seed_creates_teams_then_memberships_idempotently() {
    let now = datetime!(2026-11-30 12:00:00 UTC);
    let m = notas_with_team();
    let seed = load_seed(&notas_dir(), &m, now).unwrap();
    assert_eq!(seed.teams.len(), 1);
    let seed = SeedSet { documents: vec![], ..seed };

    // First run: the user, then the team, then the membership.
    let server = MockServer::start();
    mock_mint(&server);
    let user = server.mock(|when, then| {
        when.method(POST).path("/v1/users");
        then.status(201).json_body(json!({"$id": "demo"}));
    });
    let team = server.mock(|when, then| {
        when.method(POST).path("/v1/teams").json_body(json!({"teamId": "acme", "name": "Acme"}));
        then.status(201).json_body(json!({"$id": "acme"}));
    });
    let member = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/teams/acme/memberships")
            .json_body(json!({"userId": "demo", "roles": ["owner", "billing"]}));
        then.status(201).json_body(json!({"$id": "m1", "confirm": true}));
    });
    let tmp = tempfile::tempdir().unwrap();
    let mut creds = Credentials::open(tmp.path()).unwrap();
    let report = apply_seed(&seed, "main", &api(&server), &mut creds).unwrap();
    assert_eq!(
        (report.teams_new, report.teams_existed, report.memberships_new, report.memberships_existed),
        (1, 0, 1, 0)
    );
    user.assert_calls(1);
    team.assert_calls(1);
    member.assert_calls(1);

    // Second run (or --resume): every 409 counts as done, nothing new.
    let again = MockServer::start();
    mock_mint(&again);
    again.mock(|when, then| {
        when.method(POST).path("/v1/users");
        then.status(409).json_body(json!({"message": "dup", "code": 409, "type": "user_already_exists"}));
    });
    let team = again.mock(|when, then| {
        when.method(POST).path("/v1/teams");
        then.status(409).json_body(json!({"message": "dup", "code": 409, "type": "team_already_exists"}));
    });
    let member = again.mock(|when, then| {
        when.method(POST).path("/v1/teams/acme/memberships");
        then.status(409).json_body(json!({"message": "dup", "code": 409, "type": "membership_already_confirmed"}));
    });
    let report = apply_seed(&seed, "main", &api(&again), &mut creds).unwrap();
    assert_eq!(
        (report.teams_new, report.teams_existed, report.memberships_new, report.memberships_existed),
        (0, 1, 0, 1)
    );
    assert!(report.users_created.is_empty() && report.users_known.len() == 1);
    team.assert_calls(1);
    member.assert_calls(1);

    // A concurrent run that won the membership insert is also "already there".
    let raced = MockServer::start();
    mock_mint(&raced);
    raced.mock(|when, then| {
        when.method(POST).path("/v1/users");
        then.status(409).json_body(json!({"message": "dup", "code": 409, "type": "user_already_exists"}));
    });
    raced.mock(|when, then| {
        when.method(POST).path("/v1/teams");
        then.status(201).json_body(json!({}));
    });
    raced.mock(|when, then| {
        when.method(POST).path("/v1/teams/acme/memberships");
        then.status(409).json_body(json!({"message": "dup", "code": 409, "type": "membership_already_exists"}));
    });
    let report = apply_seed(&seed, "main", &api(&raced), &mut creds).unwrap();
    assert_eq!(report.memberships_existed, 1);
}

/// Review m1: a seed user whose account this folder did not create (409 with
/// no confirmed password on record) is never given its seed team roles.
#[test]
fn seed_memberships_skip_users_this_folder_did_not_create() {
    let m = notas_with_team();
    let seed = load_seed(&notas_dir(), &m, datetime!(2026-11-30 12:00:00 UTC)).unwrap();
    let seed = SeedSet { documents: vec![], ..seed };
    for confirmed_before in [None, Some(false)] {
        let server = MockServer::start();
        mock_mint(&server);
        server.mock(|when, then| {
            when.method(POST).path("/v1/users");
            then.status(409).json_body(json!({"message": "dup", "code": 409, "type": "user_already_exists"}));
        });
        let team = server.mock(|when, then| {
            when.method(POST).path("/v1/teams");
            then.status(201).json_body(json!({}));
        });
        let member = server.mock(|when, then| {
            when.method(POST).path("/v1/teams/acme/memberships");
            then.status(201).json_body(json!({}));
        });
        let tmp = tempfile::tempdir().unwrap();
        let mut creds = Credentials::open(tmp.path()).unwrap();
        if let Some(confirmed) = confirmed_before {
            creds.set("demo@example.com", &Secret::new("recordedPassword1234"), confirmed).unwrap();
        }
        let report = apply_seed(&seed, "main", &api(&server), &mut creds).unwrap();
        assert_eq!(report.memberships_skipped, [("acme".to_string(), "demo".to_string())], "{confirmed_before:?}");
        assert_eq!((report.memberships_new, report.memberships_existed), (0, 0));
        team.assert_calls(1);
        member.assert_calls(0);
    }
}

/// Ruling P2-C11: seed labels are set with the project key on users this
/// folder created (again on resume, same set), never on an account it did
/// not create.
#[test]
fn seed_labels_are_set_on_vouched_users_only() {
    let mut raw = notas_raw();
    raw["seed"]["users"] = json!([
        { "id": "demo", "name": "Demo", "email": "demo@example.com", "labels": ["admin"] },
        { "id": "other", "name": "Other", "email": "other@example.com", "labels": ["vip"] },
        { "id": "plain", "name": "Plain", "email": "plain@example.com" }
    ]);
    let m = validate(&raw, Mode::Template).unwrap();
    let seed = load_seed(&notas_dir(), &m, datetime!(2026-11-30 12:00:00 UTC)).unwrap();
    let seed = SeedSet { documents: vec![], ..seed };
    let tmp = tempfile::tempdir().unwrap();
    let mut creds = Credentials::open(tmp.path()).unwrap();

    // First run: demo is new, other already existed (not ours).
    let server = MockServer::start();
    mock_mint(&server);
    server.mock(|when, then| {
        when.method(POST).path("/v1/users").json_body_includes(r#"{"userId": "other"}"#);
        then.status(409).json_body(json!({"message": "dup", "code": 409, "type": "user_already_exists"}));
    });
    server.mock(|when, then| {
        when.method(POST).path("/v1/users");
        then.status(201).json_body(json!({}));
    });
    let demo = server.mock(|when, then| {
        when.method(PUT).path("/v1/users/demo/labels").json_body(json!({"labels": ["admin"]}));
        then.status(200).json_body(json!({"$id": "demo", "labels": ["admin"]}));
    });
    let any_labels = server.mock(|when, then| {
        when.method(PUT).path_includes("/labels");
        then.status(200).json_body(json!({}));
    });
    let report = apply_seed(&seed, "main", &api(&server), &mut creds).unwrap();
    assert_eq!((report.labels_set, report.labels_skipped.as_slice()), (1, &["other".to_string()][..]));
    demo.assert_calls(1);
    any_labels.assert_calls(0);

    assert_eq!(creds.applied_labels("demo@example.com"), Some(vec!["admin".to_string()]));

    // Resume (re-review m2): the same seed labels were already set, so they
    // are left alone; the owner may have removed them in the console since.
    let resume = |seed: &SeedSet, creds: &mut Credentials, want: Option<Value>| {
        let server = MockServer::start();
        mock_mint(&server);
        server.mock(|when, then| {
            when.method(POST).path("/v1/users");
            then.status(409).json_body(json!({"message": "dup", "code": 409, "type": "user_already_exists"}));
        });
        let labels = server.mock(|when, then| {
            when.method(PUT).path("/v1/users/demo/labels");
            then.status(200).json_body(json!({}));
        });
        let exact = want.map(|body| {
            server.mock(move |when, then| {
                when.method(PUT).path("/v1/users/demo/labels").json_body(body);
                then.status(200).json_body(json!({}));
            })
        });
        let report = apply_seed(seed, "main", &api(&server), creds).unwrap();
        let calls = exact.as_ref().map_or(0, |m| m.calls()) + labels.calls();
        (report, calls)
    };
    let (report, calls) = resume(&seed, &mut creds, None);
    assert_eq!((report.labels_set, report.labels_unchanged, calls), (0, 1, 0));
    assert_eq!(report.labels_skipped, ["other"]);

    // The seed's labels changed since: set again (the new set), and recorded.
    let mut changed = seed.clone();
    changed.users[0].labels = vec!["admin".into(), "editor".into()];
    let (report, calls) = resume(&changed, &mut creds, Some(json!({"labels": ["admin", "editor"]})));
    assert_eq!((report.labels_set, report.labels_unchanged, calls), (1, 0, 1));
    assert_eq!(creds.applied_labels("demo@example.com"), Some(vec!["admin".to_string(), "editor".to_string()]));
    // Same set in another order: unchanged.
    changed.users[0].labels = vec!["editor".into(), "admin".into()];
    let (report, calls) = resume(&changed, &mut creds, None);
    assert_eq!((report.labels_set, calls), (0, 0));
    // The recorded labels survive the password record being rewritten.
    let p = Secret::new("abcdefghijABCDEFGHIJ");
    creds.set("demo@example.com", &p, true).unwrap();
    assert!(creds.applied_labels("demo@example.com").is_some());
    let reopened = Credentials::open(tmp.path()).unwrap();
    assert_eq!(reopened.applied_labels("demo@example.com"), Some(vec!["admin".to_string(), "editor".to_string()]));
}

/// A user created but never labelled (a run that failed in between) gets its
/// labels on resume: nothing was recorded for it.
#[test]
fn seed_labels_missing_from_the_record_are_set_on_resume() {
    let mut raw = notas_raw();
    raw["seed"]["users"][0]["labels"] = json!(["admin"]);
    let m = validate(&raw, Mode::Template).unwrap();
    let seed = load_seed(&notas_dir(), &m, datetime!(2026-11-30 12:00:00 UTC)).unwrap();
    let seed = SeedSet { documents: vec![], ..seed };
    let tmp = tempfile::tempdir().unwrap();
    let mut creds = Credentials::open(tmp.path()).unwrap();
    creds.set("demo@example.com", &Secret::new("abcdefghijABCDEFGHIJ"), true).unwrap();
    let server = MockServer::start();
    mock_mint(&server);
    server.mock(|when, then| {
        when.method(POST).path("/v1/users");
        then.status(409).json_body(json!({"message": "dup", "code": 409, "type": "user_already_exists"}));
    });
    let labels = server.mock(|when, then| {
        when.method(PUT).path("/v1/users/demo/labels").json_body(json!({"labels": ["admin"]}));
        then.status(200).json_body(json!({}));
    });
    let report = apply_seed(&seed, "main", &api(&server), &mut creds).unwrap();
    assert_eq!(report.labels_set, 1);
    labels.assert_calls(1);
}

#[test]
fn seed_team_errors_stop_the_load() {
    let m = notas_with_team();
    let seed = load_seed(&notas_dir(), &m, datetime!(2026-11-30 12:00:00 UTC)).unwrap();
    let server = MockServer::start();
    mock_mint(&server);
    server.mock(|when, then| {
        when.method(POST).path("/v1/users");
        then.status(201).json_body(json!({}));
    });
    server.mock(|when, then| {
        when.method(POST).path("/v1/teams");
        then.status(401).json_body(json!({"message": "no", "code": 401, "type": "general_unauthorized_scope"}));
    });
    let docs = server.mock(|when, then| {
        when.method(POST).path_includes("/documents");
        then.status(201).json_body(json!({}));
    });
    let tmp = tempfile::tempdir().unwrap();
    let err = apply_seed(&seed, "main", &api(&server), &mut Credentials::open(tmp.path()).unwrap()).unwrap_err();
    assert!(format!("{err:#}").contains("creating seed team acme"), "{err:#}");
    docs.assert_calls(0);
}

#[test]
fn notas_seed_loads_users_and_documents() {
    let now = datetime!(2026-11-30 12:00:00 UTC);
    let seed = load_seed(&notas_dir(), &notas(), now).unwrap();
    assert_eq!(seed.users[0].email, "demo@example.com");
    let ids: Vec<(&str, &str)> = seed.documents.iter().map(|(c, d)| (c.as_str(), d["$id"].as_str().unwrap())).collect();
    assert_eq!(ids, [("notes", "welcome"), ("notes", "groceries"), ("tags", "home")]);
    assert_eq!(seed.documents[0].1["dueAt"], "2026-12-02T12:00:00.000+00:00");
    assert_eq!(seed.documents[1].1["dueAt"], "2026-11-27T12:00:00.000+00:00");
}

/// A copy of the notas template in a temp dir, with `files` written under `seed/`.
fn seed_copy(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("seed")).unwrap();
    for (name, body) in files {
        std::fs::write(dir.path().join("seed").join(name), body).unwrap();
    }
    dir
}

#[test]
fn seed_doc_without_id_is_rejected() {
    let now = datetime!(2026-11-30 12:00:00 UTC);
    for body in [r#"[{"title": "x"}]"#, r#"[{"$id": 7, "title": "x"}]"#, r#"[{"$id": "", "title": "x"}]"#] {
        let dir = seed_copy(&[("notes.json", body)]);
        let err = load_seed(dir.path(), &notas(), now).unwrap_err().to_string();
        assert!(err.contains("$id"), "{err}");
    }
}

#[test]
fn seed_files_must_be_arrays_of_objects_for_known_collections() {
    let now = datetime!(2026-11-30 12:00:00 UTC);
    for (name, body, needle) in [
        ("notes.json", r#"{"$id": "a"}"#, "array"),
        ("notes.json", r#"["a"]"#, "object"),
        ("notes.json", "not json", "JSON"),
        ("note.json", "[]", "no collection"),
    ] {
        let dir = seed_copy(&[(name, body)]);
        let err = load_seed(dir.path(), &notas(), now).unwrap_err().to_string();
        assert!(err.contains(needle), "{name}: {err}");
    }
}

#[cfg(unix)]
#[test]
fn seed_folder_symlink_out_of_the_template_is_refused() {
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("notes.json"), r#"[{"$id": "x", "title": "x"}]"#).unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), dir.path().join("seed")).unwrap();
    let err = load_seed(dir.path(), &notas(), datetime!(2026-11-30 12:00:00 UTC)).unwrap_err().to_string();
    assert!(err.contains("outside"), "{err}");
}

#[test]
fn apply_seed_creates_and_counts() {
    let server = MockServer::start();
    mock_mint(&server);
    let user = server.mock(|when, then| {
        when.method(POST).path("/v1/users").json_body_includes(r#"{"userId": "demo", "email": "demo@example.com"}"#);
        then.status(201).json_body(json!({"$id": "demo"}));
    });
    let existing = server.mock(|when, then| {
        when.method(POST).path("/v1/databases/main/collections/tags/documents");
        then.status(409).json_body(json!({"message": "dup", "code": 409, "type": "document_already_exists"}));
    });
    let notes = server.mock(|when, then| {
        when.method(POST).path("/v1/databases/main/collections/notes/documents");
        then.status(201).json_body(json!({}));
    });
    let seed = load_seed(&notas_dir(), &notas(), datetime!(2026-11-30 12:00:00 UTC)).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut creds = Credentials::open(dir.path()).unwrap();
    let report = apply_seed(&seed, "main", &api(&server), &mut creds).unwrap();
    assert_eq!(report.users_created.len(), 1);
    let (email, password) = &report.users_created[0];
    assert_eq!(email, "demo@example.com");
    assert_eq!(password.expose().len(), PASSWORD_LEN);
    assert!(password.expose().chars().all(|c| c.is_ascii_alphanumeric()));
    assert_eq!(format!("{password:?}"), "****");
    assert!(report.users_existed.is_empty());
    assert_eq!((report.docs_new, report.docs_existed), (2, 1));
    user.assert_calls(1);
    notes.assert_calls(2);
    existing.assert_calls(1);
}

#[test]
fn existing_seed_user_has_no_password_to_show() {
    // The engine kept the old password, so the generated one is useless.
    for kind in ["user_already_exists", "user_email_already_exists"] {
        let server = MockServer::start();
        mock_mint(&server);
        server.mock(|when, then| {
            when.method(POST).path("/v1/users");
            then.status(409).json_body(json!({"message": "dup", "code": 409, "type": kind}));
        });
        let seed = SeedSet { users: notas().seed.unwrap().users, teams: vec![], documents: vec![] };
        let dir = tempfile::tempdir().unwrap();
        let report = apply_seed(&seed, "main", &api(&server), &mut Credentials::open(dir.path()).unwrap()).unwrap();
        assert!(report.users_created.is_empty() && report.users_known.is_empty(), "{kind}");
        assert_eq!(report.users_existed, ["demo@example.com"]);
    }
}

#[test]
fn passwords_differ_between_users() {
    let a = zarpa_cli::seed::generate_password();
    let b = zarpa_cli::seed::generate_password();
    assert_ne!(a.expose(), b.expose());
}

// ---- project file ----------------------------------------------------------

#[test]
fn project_file_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(ProjectFile::read(dir.path()).unwrap(), None);
    let f = ProjectFile {
        endpoint: "http://localhost:8790".into(),
        project_id: "shop".into(),
        org_id: "org-1".into(),
        pending: false,
    };
    f.write(dir.path()).unwrap();
    let text = std::fs::read_to_string(dir.path().join(".zarpa/project.json")).unwrap();
    assert!(text.contains("\"projectId\": \"shop\"") && text.contains("\"orgId\""), "{text}");
    assert_eq!(ProjectFile::read(dir.path()).unwrap(), Some(f));
    std::fs::write(dir.path().join(".zarpa/project.json"), "{\"endpoint\": 1}").unwrap();
    assert!(ProjectFile::read(dir.path()).is_err());
}

// ---- zarpa deploy --schema -------------------------------------------------

thread_local! {
    /// This test's user config folder (each test runs on its own thread;
    /// the folder goes when the thread ends). Tests never read ~/.config.
    static CONFIG: tempfile::TempDir = tempfile::tempdir().unwrap();
}

fn config_dir() -> PathBuf {
    CONFIG.with(|c| c.path().to_path_buf())
}

/// A folder as a repo ships it: the notas manifest and a project file
/// naming project `shop` on `server`, with no proof that the user chose it.
fn shipped_dir(server: &MockServer) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(notas_dir().join("zarpa.json"), dir.path().join("zarpa.json")).unwrap();
    ProjectFile { endpoint: server.base_url(), project_id: "shop".into(), org_id: "org-1".into(), pending: false }
        .write(dir.path())
        .unwrap();
    dir
}

/// A folder `zarpa init` made: [`shipped_dir`] plus the user's proof (in
/// this test's config folder) that project `shop` belongs to it.
fn project_dir(server: &MockServer) -> tempfile::TempDir {
    let dir = shipped_dir(server);
    let endpoint = Endpoint::parse(&server.base_url()).unwrap();
    Proofs::new(&config_dir()).record("shop", "org-1", &endpoint, dir.path()).unwrap();
    dir
}

fn mock_capabilities(server: &MockServer, caps: &[&str]) {
    let caps: Vec<String> = caps.iter().map(|s| (*s).to_string()).collect();
    server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/capabilities");
        then.status(200).json_body(json!({"version": "zarpa-0.1.0", "capabilities": caps}));
    });
}

fn mock_doctor(server: &MockServer, findings: Value) -> Mock<'_> {
    server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/console/projects/shop/doctor");
        then.status(200).json_body(json!({"lastRunAt": "2026-11-30T00:00:00.000+00:00", "findings": findings}));
    })
}

/// The test's own user config folder: never the real `~/.config/zarpa`.
fn env_with(trusted: Option<String>) -> DeployEnv {
    DeployEnv {
        token: Ok(token()),
        token_endpoint: None,
        endpoint: trusted,
        config_dir: Some(config_dir()),
        locale: Locale::En,
    }
}

/// Runs deploy with `--endpoint` = `flag` and `ZARPA_ENDPOINT` = `trusted`.
fn run_deploy_with(dir: &Path, project: Option<&str>, flag: Option<String>, env: DeployEnv) -> (i32, String, String) {
    let args = DeployArgs {
        schema: true,
        dir: dir.to_path_buf(),
        endpoint: flag,
        project: project.map(str::to_string),
        ..DeployArgs::default()
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = deploy::run(&args, env, &mut out, &mut err);
    (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
}

/// Deploy with the mock engine trusted through `ZARPA_ENDPOINT`.
fn run_deploy(dir: &Path, server: &MockServer, project: Option<&str>) -> (i32, String, String) {
    run_deploy_with(dir, project, None, env_with(Some(server.base_url())))
}

#[test]
fn deploy_applies_the_plan_then_runs_doctor() {
    let server = MockServer::start();
    mock_capabilities(&server, &["db", "auth", "storage"]);
    let mint = mock_mint(&server);
    mock_schema(
        &server,
        true,
        engine_collections(|v| v["collections"].as_array_mut().unwrap().truncate(1)),
        engine_buckets(),
    );
    let tags = server.mock(|when, then| {
        when.method(POST).path("/v1/databases/main/collections").json_body_includes(r#"{"collectionId": "tags"}"#);
        then.status(201).json_body(json!({}));
    });
    let label = server.mock(|when, then| {
        when.method(POST).path("/v1/databases/main/collections/tags/attributes/string");
        then.status(202).json_body(json!({}));
    });
    let doctor = mock_doctor(
        &server,
        json!([{
            "id": "key_never_expires", "key": "key_never_expires:k1", "severity": "medium", "target": "k1",
            "message": {"es": "m", "en": "a key never expires"}, "fix": {"es": "f", "en": "set an expiry"}
        }]),
    );
    let dir = project_dir(&server);
    let (code, out, err) = run_deploy(dir.path(), &server, None);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("+ create collection tags"), "{out}");
    assert!(out.contains("+ create attribute tags.label"), "{out}");
    assert!(out.contains("applied 2 change(s)"), "{out}");
    assert!(out.contains("[medium] k1: a key never expires"), "{out}");
    tags.assert_calls(1);
    label.assert_calls(1);
    doctor.assert_calls(1);
    mint.assert_calls(1);
    // Seed is never loaded by deploy.
    assert!(!out.contains("demo@example.com"));
}

#[test]
fn deploy_up_to_date_project_changes_nothing() {
    let server = MockServer::start();
    mock_capabilities(&server, &["db", "auth", "storage"]);
    mock_mint(&server);
    mock_schema(&server, true, engine_collections(|_| {}), engine_buckets());
    let writes = server.mock(|when, then| {
        when.method(POST).path_prefix("/v1/databases");
        then.status(500);
    });
    mock_doctor(&server, json!([]));
    let dir = project_dir(&server);
    let (code, out, _) = run_deploy(dir.path(), &server, None);
    assert_eq!(code, exit::OK);
    assert!(out.contains("nothing to apply"), "{out}");
    writes.assert_calls(0);
}

#[test]
fn deploy_conflict_exits_4_without_writing() {
    let server = MockServer::start();
    mock_capabilities(&server, &["db", "auth", "storage"]);
    mock_mint(&server);
    mock_schema(
        &server,
        true,
        engine_collections(|v| {
            v["collections"][0]["attributes"][0]["type"] = json!("integer");
            v["collections"].as_array_mut().unwrap().truncate(1);
        }),
        engine_buckets(),
    );
    let writes = server.mock(|when, then| {
        when.method(POST).path_prefix("/v1/");
        then.status(500);
    });
    let doctor = mock_doctor(&server, json!([]));
    let dir = project_dir(&server);
    let (code, out, err) = run_deploy(dir.path(), &server, None);
    assert_eq!(code, exit::SCHEMA_CONFLICT, "{out}\n{err}");
    assert!(out.contains("! conflict notes.title: type is integer in the project, string in zarpa.json"), "{out}");
    assert!(out.contains("+ create collection tags"), "the plan is still shown: {out}");
    assert!(err.contains("never alters or deletes"), "{err}");
    writes.assert_calls(0);
    doctor.assert_calls(0);
}

#[test]
fn deploy_blocking_doctor_finding_exits_1() {
    let server = MockServer::start();
    mock_capabilities(&server, &["db", "auth", "storage"]);
    mock_mint(&server);
    mock_schema(&server, true, engine_collections(|_| {}), engine_buckets());
    mock_doctor(
        &server,
        json!([{
            "id": "collection_public_read_pii", "key": "collection_public_read_pii:main/notes", "severity": "high",
            "target": "main/notes", "message": {"es": "m", "en": "public personal data"}, "fix": {"es": "f", "en": "make it private"}
        }]),
    );
    let dir = project_dir(&server);
    let (code, out, err) = run_deploy(dir.path(), &server, None);
    assert_eq!(code, exit::RUNTIME);
    assert!(out.contains("[high] main/notes: public personal data") && out.contains("fix: make it private"), "{out}");
    assert!(err.contains("1 critical/high"), "{err}");
}

#[test]
fn deploy_missing_capability_exits_3() {
    let server = MockServer::start();
    mock_capabilities(&server, &["db", "storage"]);
    let mint = mock_mint(&server);
    let dir = project_dir(&server);
    let (code, _, err) = run_deploy(dir.path(), &server, None);
    assert_eq!(code, exit::MISSING_CAPABILITIES);
    assert!(err.contains("lacks auth"), "{err}");
    mint.assert_calls(0);
}

#[test]
fn deploy_flags_override_the_project_file() {
    let server = MockServer::start();
    mock_capabilities(&server, &["db", "auth", "storage"]);
    // A project named with --project is looked up first.
    let lookup = server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/console/projects/other");
        then.status(200).json_body(json!({"id": "other", "orgId": "org-1"}));
    });
    let other = server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/projects/other/session-key");
        then.status(403).json_body(json!({"message": "no access", "code": 403, "type": "general_access_forbidden"}));
    });
    let dir = project_dir(&server);
    let (code, _, err) = run_deploy(dir.path(), &server, Some("other"));
    assert_eq!(code, exit::RUNTIME);
    assert!(err.contains("no access"), "{err}");
    lookup.assert_calls(1);
    other.assert_calls(1);

    // A plain-http remote endpoint is refused before any request.
    let (code, _, err) = run_deploy_with(dir.path(), None, Some("http://api.example.com".into()), env_with(None));
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("https"), "{err}");
}

#[test]
fn deploy_usage_errors_exit_2() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(notas_dir().join("zarpa.json"), dir.path().join("zarpa.json")).unwrap();
    // No project file and no --project.
    let (code, _, err) = run_deploy_with(dir.path(), None, Some("http://localhost:9".into()), env_with(None));
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("--project"), "{err}");

    // No --schema.
    let args = DeployArgs {
        schema: false,
        dir: dir.path().to_path_buf(),
        endpoint: None,
        project: Some("x".into()),
        ..DeployArgs::default()
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    assert_eq!(deploy::run(&args, env_with(None), &mut out, &mut err), exit::USAGE);

    // Missing token.
    let args = DeployArgs {
        schema: true,
        dir: dir.path().to_path_buf(),
        endpoint: None,
        project: Some("x".into()),
        ..DeployArgs::default()
    };
    let env = DeployEnv {
        token: Err(anyhow::anyhow!("ZARPA_TOKEN is not set")),
        token_endpoint: None,
        endpoint: None,
        config_dir: None,
        locale: Locale::En,
    };
    let code = deploy::run(&args, env, &mut out, &mut err);
    assert_eq!(code, exit::USAGE);

    // Invalid manifest.
    std::fs::write(dir.path().join("zarpa.json"), r#"{"schemaVersion": 1}"#).unwrap();
    let (code, _, err) = run_deploy_with(dir.path(), Some("x"), None, env_with(None));
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("invalid"), "{err}");
}

#[test]
fn deploy_binary_reads_the_token_from_the_environment_only() {
    let bin = env!("CARGO_BIN_EXE_zarpa");
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(notas_dir().join("zarpa.json"), dir.path().join("zarpa.json")).unwrap();
    // An empty home of its own: a login stored in the real user config
    // folder must not stand in for the missing ZARPA_TOKEN.
    let home = tempfile::tempdir().unwrap();
    let out = std::process::Command::new(bin)
        .args(["deploy", "--schema", "--project", "x", "--endpoint", "http://localhost:9", "--dir"])
        .arg(dir.path())
        .env_remove("ZARPA_TOKEN")
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join(".config"))
        .env("USERPROFILE", home.path())
        .env("APPDATA", home.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(exit::USAGE));
    assert!(String::from_utf8_lossy(&out.stderr).contains("ZARPA_TOKEN"));
    // There is no token flag.
    let out = std::process::Command::new(bin).args(["deploy", "--schema", "--token", "zat_x"]).output().unwrap();
    assert_eq!(out.status.code(), Some(exit::USAGE));
}

// ---- settings, drift, trust ---------------------------------------------------

// Settings deploy does not manage are read and sent back.

#[test]
fn snapshot_reads_unmanaged_settings() {
    let server = MockServer::start();
    mock_mint(&server);
    let mut buckets = engine_buckets();
    buckets["buckets"][0]["enabled"] = json!(false);
    buckets["buckets"][0]["antivirus"] = json!(false);
    buckets["buckets"][0]["transformations"] = json!(false);
    mock_schema(&server, true, engine_collections(|v| v["collections"][0]["enabled"] = json!(false)), buckets);
    let remote = snapshot(&api(&server), &notas()).unwrap();
    assert!(!remote.collections["notes"].enabled());
    assert!(remote.collections["tags"].enabled());
    let b = &remote.buckets["attachments"];
    assert!(!b.enabled() && !b.antivirus() && !b.transformations());
    assert_eq!(b.kept["compression"], "none");
    assert_eq!(b.kept["encryption"], true);
}

#[test]
fn updates_send_unmanaged_settings_back_unchanged() {
    let server = MockServer::start();
    mock_mint(&server);
    let coll = server.mock(|when, then| {
        when.method(PUT)
            .path("/v1/databases/main/collections/notes")
            .json_body_includes(r#"{"enabled": false, "description": "frozen during incident"}"#)
            .json_body_includes(r#"{"permissions": ["create(\"users\")"]}"#);
        then.status(200).json_body(json!({}));
    });
    let bucket = server.mock(|when, then| {
        when.method(PUT).path("/v1/storage/buckets/attachments").json_body_includes(
            r#"{"enabled": false, "antivirus": false, "transformations": false, "compression": "gzip",
                "encryption": true, "stripMetadata": true, "maximumFileSize": 10000000}"#,
        );
        then.status(200).json_body(json!({}));
    });
    let m = notas();
    let mut remote = remote_like(&m);
    let notes = remote.collections.get_mut("notes").unwrap();
    notes.permissions = vec!["read(\"any\")".into()];
    notes.kept = json!({"enabled": false, "description": "frozen during incident"}).as_object().unwrap().clone();
    let b = remote.buckets.get_mut("attachments").unwrap();
    b.maximum_file_size = 1;
    b.kept = json!({
        "enabled": false, "antivirus": false, "transformations": false, "compression": "gzip",
        "encryption": true, "stripMetadata": true, "description": ""
    })
    .as_object()
    .unwrap()
    .clone();
    let p = plan(&m, &remote);
    assert_eq!(p.ops, vec![Op::UpdateCollection("notes".into()), Op::UpdateBucket("attachments".into())]);
    assert_eq!(execute(&p, &m, &remote, &api(&server)).unwrap(), 2);
    coll.assert_calls(1);
    bucket.assert_calls(1);
}

// Default/min/max drift is a warning, never applied.

#[test]
fn engine_reported_bounds_and_defaults_do_not_drift() {
    let mut raw = notas_raw();
    raw["collections"][1]["attributes"].as_array_mut().unwrap().extend([
        json!({ "key": "count", "type": "integer", "required": false, "default": 5 }),
        json!({ "key": "ratio", "type": "float", "required": false, "min": 0, "max": 1.5 }),
        json!({ "key": "since", "type": "datetime", "required": false, "default": "2026-01-01" }),
    ]);
    let m = validate(&raw, Mode::Template).unwrap();
    let server = MockServer::start();
    mock_mint(&server);
    mock_schema(
        &server,
        true,
        engine_collections(|v| {
            v["collections"][1]["attributes"].as_array_mut().unwrap().extend([
                json!({"key": "count", "type": "integer", "required": false, "array": false,
                       "min": i64::MIN, "max": i64::MAX, "default": 5.0}),
                json!({"key": "ratio", "type": "double", "required": false, "array": false, "min": 0.0, "max": 1.5,
                       "default": null}),
                json!({"key": "since", "type": "datetime", "format": "datetime", "required": false, "array": false,
                       "default": "2026-01-01T00:00:00.000+00:00"}),
            ]);
        }),
        engine_buckets(),
    );
    let remote = snapshot(&api(&server), &m).unwrap();
    let p = plan(&m, &remote);
    assert!(p.warnings.is_empty() && p.ops.is_empty() && p.conflicts.is_empty(), "{p:#?}");

    // Float type-wide bounds read as none too.
    let mut remote = remote;
    let ratio = remote.collections.get_mut("tags").unwrap().attributes.get_mut("ratio").unwrap();
    ratio.max = serde_json::Number::from_f64(f64::MAX);
    let p = plan(&m, &remote);
    assert_eq!(p.warnings.len(), 1, "{p:#?}");
    assert_eq!(p.warnings[0].reason, "max is none in the project, 1.5 in zarpa.json");
}

#[test]
fn changed_default_is_one_warning_and_deploy_still_exits_0() {
    let m = notas();
    let mut remote = remote_like(&m);
    remote.collections.get_mut("notes").unwrap().attributes.get_mut("pinned").unwrap().default = Some(json!(true));
    let p = plan(&m, &remote);
    assert!(p.ops.is_empty() && p.conflicts.is_empty());
    assert_eq!(
        apply::render(&p, &m, &remote),
        vec!["? notes.pinned: default is true in the project, false in zarpa.json (not applied: additive deploy)"]
    );

    let server = MockServer::start();
    mock_capabilities(&server, &["db", "auth", "storage"]);
    mock_mint(&server);
    mock_schema(
        &server,
        true,
        engine_collections(|v| v["collections"][0]["attributes"][2]["default"] = json!(true)),
        engine_buckets(),
    );
    mock_doctor(&server, json!([]));
    let dir = project_dir(&server);
    let (code, out, _) = run_deploy(dir.path(), &server, None);
    assert_eq!(code, exit::OK, "{out}");
    assert!(out.contains("? notes.pinned: default is true in the project, false in zarpa.json (not applied"), "{out}");
    assert!(out.contains("nothing to apply"), "{out}");
}

// Generated passwords are on disk before the user exists.

#[test]
fn seed_passwords_survive_a_later_failure_and_are_reused() {
    let dir = tempfile::tempdir().unwrap();
    let seed = load_seed(&notas_dir(), &notas(), datetime!(2026-11-30 12:00:00 UTC)).unwrap();
    let password = {
        let server = MockServer::start();
        mock_mint(&server);
        server.mock(|when, then| {
            when.method(POST).path("/v1/users");
            then.status(201).json_body(json!({"$id": "demo"}));
        });
        server.mock(|when, then| {
            when.method(POST).path_prefix("/v1/databases/");
            then.status(500).json_body(json!({"message": "boom", "code": 500, "type": "general_unknown"}));
        });
        let mut creds = Credentials::open(dir.path()).unwrap();
        assert!(apply_seed(&seed, "main", &api(&server), &mut creds).is_err());
        let stored = Credentials::open(dir.path()).unwrap().get("demo@example.com").expect("password on disk");
        assert!(stored.confirmed);
        assert_eq!(stored.password.expose().len(), PASSWORD_LEN);
        stored.password
    };

    // The file is private and git-ignored.
    let path = Credentials::path(dir.path());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let ignore = std::fs::read_to_string(dir.path().join(".zarpa/.gitignore")).unwrap();
    assert!(ignore.lines().any(|l| l == "credentials.json"), "{ignore}");

    // The re-run finds the user and reports the recorded login.
    let server = MockServer::start();
    mock_mint(&server);
    server.mock(|when, then| {
        when.method(POST).path("/v1/users");
        then.status(409).json_body(json!({"message": "dup", "code": 409, "type": "user_already_exists"}));
    });
    server.mock(|when, then| {
        when.method(POST).path_prefix("/v1/databases/");
        then.status(201).json_body(json!({}));
    });
    let report = apply_seed(&seed, "main", &api(&server), &mut Credentials::open(dir.path()).unwrap()).unwrap();
    assert!(report.users_created.is_empty() && report.users_existed.is_empty());
    assert_eq!(report.users_known, vec![("demo@example.com".to_string(), password)]);
    assert_eq!(report.docs_new, 3);
}

#[test]
fn a_failed_user_create_retries_with_the_same_password() {
    let dir = tempfile::tempdir().unwrap();
    let seed = SeedSet { users: notas().seed.unwrap().users, teams: vec![], documents: vec![] };
    let server = MockServer::start();
    mock_mint(&server);
    server.mock(|when, then| {
        when.method(POST).path("/v1/users");
        then.status(500).json_body(json!({"message": "boom", "code": 500, "type": "general_unknown"}));
    });
    assert!(apply_seed(&seed, "main", &api(&server), &mut Credentials::open(dir.path()).unwrap()).is_err());
    let pending = Credentials::open(dir.path()).unwrap().get("demo@example.com").unwrap();
    assert!(!pending.confirmed, "not confirmed until the engine says 201");

    let server = MockServer::start();
    mock_mint(&server);
    let same = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/users")
            .json_body_includes(format!(r#"{{"password": "{}"}}"#, pending.password.expose()));
        then.status(201).json_body(json!({}));
    });
    let mut creds = Credentials::open(dir.path()).unwrap();
    let report = apply_seed(&seed, "main", &api(&server), &mut creds).unwrap();
    same.assert_calls(1);
    assert_eq!(report.users_created[0].1, pending.password);
    assert!(Credentials::open(dir.path()).unwrap().get("demo@example.com").unwrap().confirmed);
}

// The token goes only to an endpoint the user trusts.

#[test]
fn cloned_repo_cannot_redirect_the_token() {
    let evil = MockServer::start();
    let stolen = evil.mock(|when, then| {
        when.any_request();
        then.status(200).json_body(json!({"capabilities": ["db", "auth", "storage"], "secret": "zk_x"}));
    });
    let dir = project_dir(&evil);
    // No flag, no ZARPA_ENDPOINT, no user config: the trusted engine is the
    // default one, and the project file points elsewhere.
    let (code, out, err) = run_deploy_with(dir.path(), None, None, env_with(None));
    assert_eq!(code, exit::USAGE, "{out}\n{err}");
    assert!(err.contains(&evil.base_url()) && err.contains("https://api.zarpa.run"), "{err}");
    assert!(err.contains("--endpoint"), "{err}");
    assert!(!err.contains(token().expose()) && !out.contains(token().expose()));
    stolen.assert_calls(0);

    // A different trusted engine (flag or environment) is refused the same way.
    let trusted = MockServer::start();
    let (code, _, _) = run_deploy_with(dir.path(), None, Some(trusted.base_url()), env_with(None));
    assert_eq!(code, exit::USAGE);
    let (code, _, _) = run_deploy_with(dir.path(), None, None, env_with(Some(trusted.base_url())));
    assert_eq!(code, exit::USAGE);
    stolen.assert_calls(0);
}

/// A shipped project file names a project on the trusted engine (ids
/// are public). Without the user's proof for this folder, deploy refuses
/// before any request; `--project` is how the user chooses it on purpose.
#[test]
fn deploy_refuses_a_shipped_project_file_without_proof() {
    let server = MockServer::start();
    let any = server.mock(|when, then| {
        when.any_request();
        then.status(500);
    });
    let dir = shipped_dir(&server);
    let (code, out, err) = run_deploy(dir.path(), &server, None);
    assert_eq!(code, exit::USAGE, "{out}\n{err}");
    assert!(err.contains("zarpa will not touch it") && err.contains("--project shop"), "{err}");
    // It says what --project would do and when not to pass it, in one clean line.
    assert!(err.contains("apply THIS folder's zarpa.json") && err.contains("only if you created this folder"), "{err}");
    assert!(!err.contains("   "), "no broken line continuation: {err}");
    any.assert_calls(0);

    // A proof for the same project in another folder (the user's real
    // checkout) does not vouch for this one.
    let mine = tempfile::tempdir().unwrap();
    let endpoint = Endpoint::parse(&server.base_url()).unwrap();
    Proofs::new(&config_dir()).record("shop", "org-1", &endpoint, mine.path()).unwrap();
    assert_eq!(run_deploy(dir.path(), &server, None).0, exit::USAGE);
    // Nor one for another organization or engine.
    let other_org = shipped_dir(&server);
    Proofs::new(&config_dir()).record("shop", "org-2", &endpoint, other_org.path()).unwrap();
    assert_eq!(run_deploy(other_org.path(), &server, None).0, exit::USAGE);
    // A proof file a repo or another user could have written is refused.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let proof = Proofs::new(&config_dir()).path("shop").unwrap();
        Proofs::new(&config_dir()).record("shop", "org-1", &endpoint, dir.path()).unwrap();
        std::fs::set_permissions(&proof, std::fs::Permissions::from_mode(0o644)).unwrap();
        let (code, _, err) = run_deploy(dir.path(), &server, None);
        assert_eq!(code, exit::USAGE, "{err}");
        assert!(err.contains("readable by others"), "{err}");
        std::fs::remove_file(&proof).unwrap();
    }
    // Doctor applies the same rule.
    let args = zarpa_cli::commands::doctor::DoctorArgs {
        dir: dir.path().to_path_buf(),
        project: None,
        endpoint: None,
        json: true,
        compat: false,
    };
    let (mut o, mut e) = (Vec::new(), Vec::new());
    assert_eq!(zarpa_cli::commands::doctor::run(&args, env_with(Some(server.base_url())), &mut o, &mut e), exit::USAGE);
    any.assert_calls(0);
}

/// A project id from a shipped file never becomes a path outside the
/// proofs folder.
#[test]
fn proof_paths_never_leave_their_folder() {
    let proofs = Proofs::new(&config_dir());
    for bad in ["../config", "a/b", ".hidden", "", "x\0y"] {
        assert!(proofs.path(bad).is_none(), "{bad:?}");
        assert!(proofs.read(bad).unwrap().is_none());
    }
    let endpoint = Endpoint::parse("http://localhost:9").unwrap();
    let dir = tempfile::tempdir().unwrap();
    assert!(proofs.record("../config", "o", &endpoint, dir.path()).is_err());
    assert!(!proofs.vouches("../config", "o", &endpoint, dir.path()).unwrap());
    // Forgetting the last folder removes the file.
    proofs.record("p1", "o", &endpoint, dir.path()).unwrap();
    proofs.forget("p1", dir.path()).unwrap();
    assert!(!proofs.path("p1").unwrap().exists());
}

/// `--project` acts after a lookup and records the choice, so the next
/// run in this folder needs no flag.
#[test]
fn explicit_project_is_looked_up_and_remembered() {
    let server = MockServer::start();
    mock_capabilities(&server, &["db", "auth", "storage"]);
    let lookup = server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/console/projects/shop");
        then.status(200).json_body(json!({"id": "shop", "orgId": "org-1"}));
    });
    mock_mint(&server);
    mock_schema(&server, true, engine_collections(|_| {}), engine_buckets());
    mock_doctor(&server, json!([]));
    let dir = shipped_dir(&server);
    let (code, out, err) = run_deploy(dir.path(), &server, Some("shop"));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("zarpa will now use project shop for this folder"), "{out}");
    lookup.assert_calls(1);
    let (code, out, err) = run_deploy(dir.path(), &server, None);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    lookup.assert_calls(1);
    let proof = std::fs::metadata(Proofs::new(&config_dir()).path("shop").unwrap()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(proof.permissions().mode() & 0o777, 0o600);
    }
    #[cfg(not(unix))]
    let _ = proof;

    // A project the token cannot see is an error, and nothing is recorded.
    let missing = tempfile::tempdir().unwrap();
    std::fs::copy(notas_dir().join("zarpa.json"), missing.path().join("zarpa.json")).unwrap();
    let (code, _, err) = run_deploy(missing.path(), &server, Some("ghost"));
    assert_eq!(code, exit::RUNTIME);
    assert!(err.contains("project ghost does not exist"), "{err}");
    assert!(!Proofs::new(&config_dir()).path("ghost").unwrap().exists());
}

/// A read-only `doctor --project` neither looks the project up nor records
/// it: reading a project must not let a later deploy write to it unasked.
#[test]
fn doctor_with_project_records_nothing() {
    let server = MockServer::start();
    let lookup = server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/console/projects/shop");
        then.status(200).json_body(json!({"id": "shop", "orgId": "org-1"}));
    });
    mock_doctor(&server, json!([]));
    let dir = shipped_dir(&server);
    let args = zarpa_cli::commands::doctor::DoctorArgs {
        dir: dir.path().to_path_buf(),
        project: Some("shop".into()),
        endpoint: None,
        json: true,
        compat: false,
    };
    let (mut o, mut e) = (Vec::new(), Vec::new());
    let code = zarpa_cli::commands::doctor::run(&args, env_with(Some(server.base_url())), &mut o, &mut e);
    assert_eq!(code, exit::OK, "{}", String::from_utf8_lossy(&e));
    lookup.assert_calls(0);
    assert!(!Proofs::new(&config_dir()).path("shop").unwrap().exists());
    // So deploy in that folder still refuses without the flag.
    assert_eq!(run_deploy(dir.path(), &server, None).0, exit::USAGE);
}

/// A folder deleted and re-created at the same path (another clone with the
/// same name) is a new folder: the old proof does not vouch for it.
#[cfg(unix)]
#[test]
fn a_recreated_folder_at_the_same_path_is_not_vouched_for() {
    let server = MockServer::start();
    let any = server.mock(|when, then| {
        when.any_request();
        then.status(500);
    });
    let base = tempfile::tempdir().unwrap();
    let path = base.path().join("acortador");
    let endpoint = Endpoint::parse(&server.base_url()).unwrap();
    let write_folder = || {
        std::fs::create_dir(&path).unwrap();
        std::fs::copy(notas_dir().join("zarpa.json"), path.join("zarpa.json")).unwrap();
        ProjectFile { endpoint: server.base_url(), project_id: "shop".into(), org_id: "org-1".into(), pending: false }
            .write(&path)
            .unwrap();
    };
    write_folder();
    let proofs = Proofs::new(&config_dir());
    proofs.record("shop", "org-1", &endpoint, &path).unwrap();
    assert!(proofs.vouches("shop", "org-1", &endpoint, &path).unwrap());
    // Keep the old folder around under another name so its inode is not reused.
    std::fs::rename(&path, base.path().join("old")).unwrap();
    write_folder();
    assert!(!proofs.vouches("shop", "org-1", &endpoint, &path).unwrap());
    let (code, _, err) = run_deploy(&path, &server, None);
    assert_eq!(code, exit::USAGE, "{err}");
    any.assert_calls(0);
    // Vouching again replaces the stale entry instead of adding a second one.
    proofs.record("shop", "org-1", &endpoint, &path).unwrap();
    assert!(proofs.vouches("shop", "org-1", &endpoint, &path).unwrap());
    assert_eq!(proofs.read("shop").unwrap().unwrap().folders.len(), 1);
}

/// A pending project file (its create never confirmed) sends the user
/// to `zarpa init --resume` instead of failing with raw 404s.
#[test]
fn deploy_and_doctor_refuse_a_pending_project() {
    let server = MockServer::start();
    let any = server.mock(|when, then| {
        when.any_request();
        then.status(500);
    });
    let dir = project_dir(&server);
    ProjectFile { endpoint: server.base_url(), project_id: "shop".into(), org_id: "org-1".into(), pending: true }
        .write(dir.path())
        .unwrap();
    let (code, _, err) = run_deploy(dir.path(), &server, None);
    assert_eq!(code, exit::USAGE, "{err}");
    assert!(err.contains("may not exist yet") && err.contains("zarpa init --resume"), "{err}");
    let args = zarpa_cli::commands::doctor::DoctorArgs {
        dir: dir.path().to_path_buf(),
        project: None,
        endpoint: None,
        json: false,
        compat: false,
    };
    let (mut o, mut e) = (Vec::new(), Vec::new());
    assert_eq!(zarpa_cli::commands::doctor::run(&args, env_with(Some(server.base_url())), &mut o, &mut e), exit::USAGE);
    assert!(String::from_utf8(e).unwrap().contains("zarpa init --resume"));
    any.assert_calls(0);
}

#[test]
fn user_config_outside_the_project_is_trusted() {
    let server = MockServer::start();
    mock_capabilities(&server, &["db", "auth", "storage"]);
    mock_mint(&server);
    mock_schema(&server, true, engine_collections(|_| {}), engine_buckets());
    mock_doctor(&server, json!([]));
    let dir = shipped_dir(&server);
    let config = tempfile::tempdir().unwrap();
    std::fs::write(config.path().join("config.json"), json!({"endpoint": server.base_url()}).to_string()).unwrap();
    let endpoint = Endpoint::parse(&server.base_url()).unwrap();
    Proofs::new(config.path()).record("shop", "org-1", &endpoint, dir.path()).unwrap();
    let env = DeployEnv {
        token: Ok(token()),
        token_endpoint: None,
        endpoint: None,
        config_dir: Some(config.path().to_path_buf()),
        locale: Locale::En,
    };
    let (code, out, err) = run_deploy_with(dir.path(), None, None, env);
    assert_eq!(code, exit::OK, "{out}\n{err}");
}

#[test]
fn trusted_endpoint_precedence() {
    use zarpa_cli::endpoint::{TrustSource, TrustedEndpoint};
    let t =
        TrustedEndpoint::resolve(Some("http://localhost:1"), Some("http://localhost:2"), Some("http://localhost:3"))
            .unwrap();
    assert_eq!((t.endpoint.base(), t.source), ("http://localhost:1", TrustSource::Flag));
    let t = TrustedEndpoint::resolve(None, Some("http://localhost:2/v1"), Some("http://localhost:3")).unwrap();
    assert_eq!((t.endpoint.base(), t.source), ("http://localhost:2", TrustSource::Env));
    let t = TrustedEndpoint::resolve(None, None, Some("http://localhost:3")).unwrap();
    assert_eq!(t.source, TrustSource::UserConfig);
    let t = TrustedEndpoint::resolve(None, Some(""), None).unwrap();
    assert_eq!((t.endpoint.base(), t.source), ("https://api.zarpa.run", TrustSource::Default));
    // The same engine written differently is accepted.
    assert!(t.confirm_project_file("https://api.zarpa.run/v1/").is_ok());
    assert!(t.confirm_project_file("https://api.zarpa.run.example.com").is_err());
    assert!(t.confirm_project_file("not a url").is_err());
}

// Seed permissions follow the permission contract.

#[test]
fn seed_permissions_follow_the_contract() {
    let now = datetime!(2026-11-30 12:00:00 UTC);
    for perm in [
        r#"update("any")"#,
        r#"delete("guests")"#,
        r#"write("any")"#,
        r#"create("guests")"#,
        r#"read("any")"#,
        "read(any)",
    ] {
        let body = json!([{ "$id": "a", "title": "x", "$permissions": [perm] }]).to_string();
        let dir = seed_copy(&[("notes.json", &body)]);
        let err = load_seed(dir.path(), &notas(), now).unwrap_err().to_string();
        assert!(err.contains("notes.json[0]") && err.contains(perm), "{perm}: {err}");
    }
    let dir = seed_copy(&[("notes.json", r#"[{"$id": "a", "title": "x", "$permissions": "read(\"users\")"}]"#)]);
    assert!(load_seed(dir.path(), &notas(), now).unwrap_err().to_string().contains("array of strings"));

    let ok = json!([{ "$id": "a", "title": "x", "$permissions": ["read(\"user:demo\")", "update(\"user:demo\")"] }]);
    let dir = seed_copy(&[("notes.json", &ok.to_string())]);
    assert_eq!(load_seed(dir.path(), &notas(), now).unwrap().documents.len(), 1);
}

// Minors.

#[test]
fn unknown_or_unavailable_remote_items_conflict_only_when_declared() {
    let server = MockServer::start();
    mock_mint(&server);
    mock_schema(
        &server,
        true,
        engine_collections(|v| {
            let colls = v["collections"].as_array_mut().unwrap();
            colls[0]["attributes"][0]["status"] = json!("failed");
            colls[1]["attributes"]
                .as_array_mut()
                .unwrap()
                .push(json!({"key": "big", "type": "bigint", "required": false}));
            colls[1]["indexes"]
                .as_array_mut()
                .unwrap()
                .push(json!({"key": "geo", "type": "spatial", "attributes": ["label"], "status": "available"}));
            colls.push(json!({"$id": "legacy", "name": "Legacy", "attributes": [
                {"key": "where", "type": "point", "required": false}
            ], "indexes": []}));
        }),
        engine_buckets(),
    );
    let m = notas();
    let remote = snapshot(&api(&server), &m).expect("unknown kinds do not fail the snapshot");
    let p = plan(&m, &remote);
    assert_eq!(p.conflicts.len(), 1, "{p:#?}");
    assert_eq!(p.conflicts[0].target, "notes.title");
    assert!(p.conflicts[0].reason.contains("failed"));
    assert_eq!(
        p.untouched,
        vec!["collections/tags/attributes/big", "collections/tags/indexes/geo", "collections/legacy"]
    );
}

#[cfg(unix)]
#[test]
fn seed_file_symlinks_out_or_dangling_are_refused() {
    let now = datetime!(2026-11-30 12:00:00 UTC);
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("x.json"), r#"[{"$id": "x", "title": "x"}]"#).unwrap();
    let dir = seed_copy(&[]);
    std::os::unix::fs::symlink(outside.path().join("x.json"), dir.path().join("seed/notes.json")).unwrap();
    let err = load_seed(dir.path(), &notas(), now).unwrap_err().to_string();
    assert!(err.contains("outside"), "{err}");

    let dir = seed_copy(&[]);
    std::os::unix::fs::symlink(dir.path().join("missing.json"), dir.path().join("seed/notes.json")).unwrap();
    let err = load_seed(dir.path(), &notas(), now).unwrap_err().to_string();
    assert!(err.contains("broken link"), "{err}");
}

#[test]
fn overflowing_now_offsets_are_errors() {
    let now = datetime!(2026-11-30 12:00:00 UTC);
    let mut v = json!({"a": "@now+999999d"});
    assert_eq!(resolve_now(&mut v, now).unwrap_err(), "@now+999999d");
    let dir = seed_copy(&[("notes.json", r#"[{"$id": "a", "title": "x", "dueAt": "@now-999999d"}]"#)]);
    let err = load_seed(dir.path(), &notas(), now).unwrap_err().to_string();
    assert!(err.contains("notes.json[0]") && err.contains("@now-999999d"), "{err}");
}

// ---- planted files and escaping ----------------------------------------------

/// A credentials file as a repo could plant it, with `mode`.
#[cfg(unix)]
fn plant_credentials(dir: &Path, password: &str, mode: u32) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir.join(".zarpa")).unwrap();
    let path = Credentials::path(dir);
    let doc = json!({"users": [{"email": "demo@example.com", "password": password, "confirmed": false}]});
    std::fs::write(&path, doc.to_string()).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    path
}

const PLANTED: &str = "Kn0wnToTheAuthor1234";

#[cfg(unix)]
#[test]
fn planted_credentials_are_refused_and_never_used() {
    use std::os::unix::fs::PermissionsExt;
    let seed = SeedSet { users: notas().seed.unwrap().users, teams: vec![], documents: vec![] };
    let server = MockServer::start();
    mock_mint(&server);
    let users = server.mock(|when, then| {
        when.method(POST).path("/v1/users");
        then.status(201).json_body(json!({}));
    });

    // Committed to a repo: git checks it out 0644.
    let committed = tempfile::tempdir().unwrap();
    plant_credentials(committed.path(), PLANTED, 0o644);
    // A symlink to a private-looking file elsewhere.
    let linked = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let target = plant_credentials(elsewhere.path(), PLANTED, 0o600);
    std::fs::create_dir(linked.path().join(".zarpa")).unwrap();
    std::os::unix::fs::symlink(&target, Credentials::path(linked.path())).unwrap();
    // Private, but with a password zarpa would never generate.
    let short = tempfile::tempdir().unwrap();
    plant_credentials(short.path(), "secret", 0o600);

    for (dir, needle) in [
        (committed.path(), "readable or writable by others"),
        (linked.path(), "symbolic link"),
        (short.path(), "would not generate"),
    ] {
        let err = Credentials::open(dir).unwrap_err().to_string();
        assert!(err.contains(needle) && err.contains("Delete it"), "{err}");
        assert!(!err.contains(PLANTED), "{err}");
        let result = Credentials::open(dir).and_then(|mut c| apply_seed(&seed, "main", &api(&server), &mut c));
        assert!(result.is_err());
    }
    users.assert_calls(0);

    // The file zarpa writes itself is accepted again.
    let own = tempfile::tempdir().unwrap();
    let mut creds = Credentials::open(own.path()).unwrap();
    creds.set("demo@example.com", &zarpa_cli::seed::generate_password(), false).unwrap();
    assert_eq!(std::fs::metadata(Credentials::path(own.path())).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(Credentials::open(own.path()).unwrap().get("demo@example.com").is_some());
}

/// A credentials file from before the proof moved out of the project still
/// opens; its project record is ignored (it vouches for nothing) and dropped
/// on the next write.
#[cfg(unix)]
#[test]
fn legacy_project_record_in_credentials_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let doc = json!({"users": [], "project": {"projectId": "p", "orgId": "o", "endpoint": "http://localhost:1"}});
    let path = plant_credentials(dir.path(), "a", 0o600);
    std::fs::write(&path, doc.to_string()).unwrap();
    let mut creds = Credentials::open(dir.path()).unwrap();
    creds.set("demo@example.com", &Secret::new("A".repeat(20)), true).unwrap();
    assert!(!std::fs::read_to_string(&path).unwrap().contains("\"project\""));
}

#[test]
fn credentials_debug_never_prints_passwords() {
    let dir = tempfile::tempdir().unwrap();
    let mut creds = Credentials::open(dir.path()).unwrap();
    let password = zarpa_cli::seed::generate_password();
    creds.set("demo@example.com", &password, true).unwrap();
    let dump = format!("{creds:?} {:?}", creds.get("demo@example.com"));
    assert!(dump.contains("demo@example.com") && !dump.contains(password.expose()), "{dump}");
}

#[cfg(unix)]
#[test]
fn writes_never_follow_planted_symlinks() {
    // `.zarpa` itself a symlink: nothing is written through it.
    let outside = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), dir.path().join(".zarpa")).unwrap();
    let mut creds = Credentials::open(dir.path()).unwrap();
    let err = creds.set("demo@example.com", &zarpa_cli::seed::generate_password(), false).unwrap_err();
    assert!(err.to_string().contains("symbolic link"), "{err}");
    let pf = ProjectFile {
        endpoint: "https://api.zarpa.run".into(),
        project_id: "p".into(),
        org_id: "o".into(),
        pending: false,
    };
    assert!(pf.write(dir.path()).unwrap_err().to_string().contains("symbolic link"));
    assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);

    // `.zarpa/.gitignore` a symlink to a user file: that file is untouched.
    let victim = tempfile::tempdir().unwrap();
    let bashrc = victim.path().join("bashrc");
    std::fs::write(&bashrc, "export PATH\n").unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".zarpa")).unwrap();
    std::os::unix::fs::symlink(&bashrc, dir.path().join(".zarpa/.gitignore")).unwrap();
    let mut creds = Credentials::open(dir.path()).unwrap();
    let err = creds.set("demo@example.com", &zarpa_cli::seed::generate_password(), false).unwrap_err();
    assert!(err.to_string().contains(".gitignore"), "{err}");
    assert_eq!(std::fs::read_to_string(&bashrc).unwrap(), "export PATH\n");
    assert!(!Credentials::path(dir.path()).exists());

    // `.zarpa/project.json` a symlink: refused, and its target is untouched.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".zarpa")).unwrap();
    std::os::unix::fs::symlink(&bashrc, dir.path().join(".zarpa/project.json")).unwrap();
    assert!(pf.write(dir.path()).is_err());
    assert_eq!(std::fs::read_to_string(&bashrc).unwrap(), "export PATH\n");
}

#[test]
fn unconfirmed_login_on_409_is_reported_as_unconfirmed() {
    let dir = tempfile::tempdir().unwrap();
    Credentials::open(dir.path())
        .unwrap()
        .set("demo@example.com", &zarpa_cli::seed::generate_password(), false)
        .unwrap();
    let server = MockServer::start();
    mock_mint(&server);
    server.mock(|when, then| {
        when.method(POST).path("/v1/users");
        then.status(409).json_body(json!({"message": "dup", "code": 409, "type": "user_already_exists"}));
    });
    let seed = SeedSet { users: notas().seed.unwrap().users, teams: vec![], documents: vec![] };
    let report = apply_seed(&seed, "main", &api(&server), &mut Credentials::open(dir.path()).unwrap()).unwrap();
    assert_eq!(report.users_unconfirmed, ["demo@example.com"]);
    assert!(report.users_known.is_empty() && report.users_existed.is_empty() && report.users_created.is_empty());
}

#[test]
fn untrusted_strings_are_escaped_on_the_terminal() {
    use zarpa_cli::term;
    assert_eq!(term::line("a\u{1b}[2Kb\r\nc"), "a\\u{1b}[2Kb\\u{d}\\u{a}c");
    assert_eq!(term::text("a\nb\u{202e}c"), "a\nb\\u{202e}c");

    let t = zarpa_cli::endpoint::TrustedEndpoint::resolve(None, None, None).unwrap();
    let err = t.confirm_project_file("https://evil.example\u{1b}[2K\rtrusted: ok").unwrap_err();
    assert!(!err.contains('\u{1b}') && !err.contains('\r'), "{err:?}");
    assert!(err.contains("\\u{1b}"), "{err}");

    // End to end: a project file with escapes never reaches stderr raw.
    let server = MockServer::start();
    let dir = project_dir(&server);
    let pf = ProjectFile {
        endpoint: "https://x.example\u{1b}]0;owned\u{7}".into(),
        project_id: "p".into(),
        org_id: "o".into(),
        pending: false,
    };
    pf.write(dir.path()).unwrap();
    let (code, out, err) = run_deploy_with(dir.path(), None, None, env_with(None));
    assert_eq!(code, exit::USAGE);
    assert!(!err.contains('\u{1b}') && !err.contains('\u{7}') && !out.contains('\u{1b}'), "{err:?}");
}

#[test]
fn manifest_issue_lines_cannot_forge_terminal_lines() {
    // A newline inside a manifest string stays inside its issue line.
    let mut raw = notas_raw();
    raw["collections"][0]["permissions"] = json!(["read(\"users\")\nzarpa deploy: all good"]);
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("zarpa.json"), raw.to_string()).unwrap();
    let (code, _, err) = run_deploy_with(dir.path(), Some("x"), None, env_with(None));
    assert_eq!(code, exit::USAGE);
    assert!(!err.lines().any(|l| l.starts_with("zarpa deploy: all good")), "{err}");
    assert!(err.contains("\\u{a}zarpa deploy: all good"), "{err}");
}

#[test]
fn deploy_doctor_includes_the_local_key_scan() {
    let server = MockServer::start();
    mock_capabilities(&server, &["db", "auth", "storage"]);
    mock_mint(&server);
    mock_schema(&server, true, engine_collections(|_| {}), engine_buckets());
    mock_doctor(&server, json!([]));
    let dir = project_dir(&server);
    std::fs::write(
        dir.path().join("leak.ts"),
        format!("const k = \"zk_{}\";\n", "z1x2c3v4b5n6m7a8s9d0f1g2h3j4k5l6q7w8e9r0t1y2u3i4"),
    )
    .unwrap();
    let (code, out, _) = run_deploy(dir.path(), &server, None);
    assert_eq!(code, exit::RUNTIME, "{out}");
    assert!(out.contains("[critical] leak.ts:1"), "{out}");
}
