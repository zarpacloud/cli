//! `zarpa import appwrite`: schema, teams, files, resume and the report.
#[path = "support/import_appwrite.rs"]
mod support;

use httpmock::MockServer;
use httpmock::prelude::*;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use support::*;
use zarpa_cli::exit;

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
