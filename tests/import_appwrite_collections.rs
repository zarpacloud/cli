//! `zarpa import appwrite --collections`: large collections ahead of the
//! rest, then their changes and everything else with `--resume`.
#[path = "support/import_appwrite.rs"]
mod support;

use httpmock::HttpMockRequest;
use httpmock::MockServer;
use httpmock::prelude::*;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use support::*;
use zarpa_cli::commands::import::ImportArgs;
use zarpa_cli::exit;

const NOTES: &str = "/v1/databases/main/collections/notes/documents";
const TAGS: &str = "/v1/databases/main/collections/tags/documents";

/// `main` with `notes` (large, copied ahead) and `tags`.
fn source_with_two(s: &MockServer) -> httpmock::Mock<'_> {
    let mut notes = notes_collection();
    notes["attributes"].as_array_mut().unwrap().pop();
    let mut tags = notes.clone();
    tags["$id"] = json!("tags");
    source_get(s, "/v1/databases", json!({"total": 1, "databases": [{"$id": "main", "name": "Main"}]}));
    source_get(s, "/v1/databases/main/collections", json!({"total": 2, "collections": [notes, tags]}));
    source_get(s, TAGS, json!({"total": 1, "documents": [doc(50)]}));
    source_get(s, "/v1/storage/buckets", json!({"total": 0, "buckets": []}))
}

fn ahead(w: &World, source: &MockServer, list: &str) -> ImportArgs {
    ImportArgs { only: None, collections: Some(list.into()), ..w.args(source, "") }
}

fn state(w: &World) -> Value {
    serde_json::from_str(&w.state()).unwrap()
}

/// `(path, body)` of what was written into document routes and transactions.
fn written(bodies: &Arc<Mutex<Vec<(String, String)>>>) -> Vec<(String, Value)> {
    let taken = std::mem::take(&mut *bodies.lock().unwrap());
    taken
        .into_iter()
        .filter(|(p, _)| p.contains("/documents") || p.contains("/transactions"))
        .map(|(p, b)| (p, serde_json::from_str(&b).unwrap()))
        .collect()
}

#[test]
fn chosen_go_first_and_resume_brings_changes_and_the_rest() {
    let (source, target) = (MockServer::start(), MockServer::start());
    source_with_two(&source);
    // First pass: two notes. Meanwhile d001 changes and d003 is added.
    let mut first = source.mock(|when, then| {
        when.method(GET).path(NOTES);
        then.status(200).json_body(json!({"total": 2, "documents": [doc(1), doc(2)]}));
    });
    let w = world(&target);
    let bodies = Arc::new(Mutex::new(Vec::new()));
    target_create(&target, &bodies);
    let (code, out, err) = w.run(&target, &ahead(&w, &source, "main/notes"));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    let sent = written(&bodies);
    assert!(sent.iter().all(|(p, _)| p != TAGS), "only the chosen one: {sent:?}");
    let s = state(&w);
    assert_eq!(s["done"], json!([]), "the data phase stays open and the schema is read again");
    assert_eq!(s["cursors"]["documents/main/notes"], "d002");
    let since = s["ahead"]["documents/main/notes"].as_str().unwrap().to_string();

    first.delete();
    target.mock(|when, then| {
        when.method(GET).path_matches("^/v1/databases/main/collections/(notes|tags)$");
        then.status(200).json_body(notes_collection());
    });
    let is = |r: &HttpMockRequest, q: &str| r.query_params().iter().any(|(_, v)| v.contains(q));
    source.mock(|when, then| {
        when.method(GET).path(NOTES).is_true(move |r| is(r, "cursorAfter") && is(r, "d002") && !is(r, "$updatedAt"));
        then.status(200).json_body(json!({"total": 3, "documents": [doc(3)]}));
    });
    // The report's count.
    source.mock(|when, then| {
        when.method(GET).path(NOTES).query_param("queries[]", json!({"method": "limit", "values": [1]}).to_string());
        then.status(200).json_body(json!({"total": 3, "documents": [doc(1)]}));
    });
    let mut edited = doc(1);
    edited["title"] = json!("edited");
    let asked = json!({"method": "greaterThanEqual", "attribute": "$updatedAt", "values": [since]}).to_string();
    let changed = source.mock(|when, then| {
        when.method(GET).path(NOTES).query_param("queries[]", asked);
        then.status(200).json_body(json!({"total": 2, "documents": [edited, doc(3)]}));
    });
    let resume = ImportArgs { resume: true, ..w.args(&source, "schema,data") };
    let (code, out, err) = w.run(&target, &resume);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert_eq!(changed.calls(), 1);
    let sent = written(&bodies);
    let created: Vec<&Value> =
        sent.iter().filter(|(p, _)| p == NOTES || p == TAGS).map(|(_, b)| &b["documentId"]).collect();
    assert_eq!(created, ["d003", "d050"], "the added note and the other collection, nothing twice");
    let ops = &sent.iter().find(|(p, _)| p.ends_with("/operations")).unwrap().1["operations"];
    assert_eq!(
        ops[0],
        json!({"action": "upsert", "databaseId": "main", "collectionId": "notes", "documentId": "d001",
            "data": {"title": "edited", "$permissions": ["read(\"user:u1\")"],
                "$createdAt": "2026-01-01T00:00:00.000+00:00", "$updatedAt": "2026-01-02T00:00:00.000+00:00"}})
    );
    let s = state(&w);
    assert_eq!(s["done"], json!(["data"]));
    let c = &s["counts"]["documents/main/notes"];
    assert_eq!([&c["read"], &c["imported"], &c["updated"], &c["failed"]], [3, 3, 2, 0], "{c}");
    assert!(out.contains("documents/main/notes: 2 copied again"), "{out}");
}

#[test]
fn refused_change_goes_alone_and_is_reported() {
    let (source, target) = (MockServer::start(), MockServer::start());
    source_with_two(&source);
    let page = source_get(&source, NOTES, json!({"total": 2, "documents": [doc(1), doc(2)]}));
    let w = world(&target);
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let created = target_create(&target, &bodies);
    let (code, out, err) = w.run(&target, &ahead(&w, &source, "main"));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(page.calls() > 0 && created.calls() > 0);
    let since = state(&w)["ahead"]["documents/main/notes"].clone();

    let mut created = created;
    created.delete();
    let one = |id: &'static str, status: u16, body: Value| {
        target.mock(move |when, then| {
            when.method(PUT).path(format!("{NOTES}/{id}"));
            then.status(status).json_body(body);
        })
    };
    let ok = one("d001", 200, json!({"$id": "d001"}));
    let mut refused =
        one("d002", 400, json!({"message": "ana@example.com", "code": 400, "type": "document_invalid_structure"}));
    target.mock(|when, then| {
        when.method(POST).path("/v1/databases/transactions");
        then.status(501).json_body(json!({"message": "no", "code": 501, "type": "general_not_implemented"}));
    });
    target.mock(|when, then| {
        when.method(POST).path_matches(r"/documents$");
        then.status(409).json_body(json!({"message": "there", "code": 409, "type": "document_already_exists"}));
    });
    target.mock(|when, then| {
        when.method(PUT).path_matches("/tags/documents/");
        then.status(200).json_body(json!({"$id": "d050"}));
    });
    let resume = ImportArgs { resume: true, ..w.args(&source, "data") };
    let (code, out, err) = w.run(&target, &resume);
    assert_eq!(code, exit::RUNTIME, "{out}\n{err}");
    assert_eq!(ok.calls(), 1);
    assert!(out.contains("changed document main/notes/d002: document_invalid_structure (400)"), "{out}");
    assert!(!out.contains("ana@example.com"), "{out}");
    let s = state(&w);
    assert_eq!(s["ahead"]["documents/main/notes"], since, "the same changes are asked for again");
    assert_eq!(s["done"], json!([]), "the data phase is not finished");

    // Accepted this time: the failure is gone and the phase ends.
    refused.delete();
    one("d002", 200, json!({"$id": "d002"}));
    let (code, out, err) = w.run(&target, &resume);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(state(&w)["done"].as_array().unwrap().contains(&json!("data")));
}

#[test]
fn access_changed_between_the_copies_is_reported() {
    let (source, target) = (MockServer::start(), MockServer::start());
    let bucket = json!({"$id": "docs", "name": "Docs", "$permissions": [], "fileSecurity": true, "enabled": true,
        "maximumFileSize": 1000, "allowedFileExtensions": []});
    let mut empty = source_with_two(&source);
    empty.delete();
    source_get(&source, "/v1/storage/buckets", json!({"total": 1, "buckets": [bucket]}));
    source_get(&source, "/v1/storage/buckets/docs/files", json!({"total": 0, "files": []}));
    source_get(&source, NOTES, json!({"total": 1, "documents": [doc(1)]}));
    let w = world(&target);
    target_create(&target, &Arc::new(Mutex::new(Vec::new())));
    let (code, out, err) = w.run(&target, &ahead(&w, &source, "main/notes"));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    // Zarpa holds what the first copy saw: anyone could read all three.
    let open = |mut v: Value| {
        v["$permissions"] = json!(["read(\"any\")"]);
        v
    };
    let holds = |path: &str, v: Value| {
        target.mock(|when, then| {
            when.method(GET).path(path);
            then.status(200).json_body(v);
        });
    };
    holds("/v1/databases/main/collections/notes", open(notes_collection()));
    holds("/v1/databases/main/collections/tags", open(notes_collection()));
    holds("/v1/storage/buckets/docs", open(bucket.clone()));
    // A full list of ordinary failures does not hide it.
    let mut s = state(&w);
    s["failures"] = (0..200).map(|i| json!({"item": format!("file docs/{i}"), "reason": "x"})).collect();
    std::fs::write(w.dir.path().join(".zarpa/import.json"), s.to_string()).unwrap();
    let resume = ImportArgs { resume: true, ..w.args(&source, "schema") };
    let (code, out, err) = w.run(&target, &resume);
    assert_eq!(code, exit::RUNTIME, "{out}\n{err}");
    for item in ["collection main/notes", "collection main/tags", "bucket docs"] {
        assert!(out.contains(&format!("{item}: permissions: changed at the source")), "{item}: {out}");
    }
}

#[test]
fn access_is_checked_after_a_copy_that_stopped() {
    let (source, target) = (MockServer::start(), MockServer::start());
    source_with_two(&source);
    source_get(&source, NOTES, json!({"total": 1, "documents": [doc(1)]}));
    let w = world(&target);
    // The login loses write access at the first document.
    let mut lost = target.mock(|when, then| {
        when.method(POST).path(NOTES);
        then.status(403).json_body(json!({"message": "no", "code": 403, "type": "general_access_forbidden"}));
    });
    target_create(&target, &Arc::new(Mutex::new(Vec::new())));
    let (code, _, err) = w.run(&target, &ahead(&w, &source, "main/notes"));
    assert_eq!(code, exit::RUNTIME);
    assert!(err.contains("--resume"), "{err}");
    lost.delete();
    // A run of the data alone finishes it without looking at the schema.
    let only_data = ImportArgs { resume: true, ..w.args(&source, "data") };
    let (code, out, err) = w.run(&target, &only_data);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    let mut held = notes_collection();
    held["$permissions"] = json!(["read(\"any\")"]);
    target.mock(|when, then| {
        when.method(GET).path("/v1/databases/main/collections/notes");
        then.status(200).json_body(held);
    });
    let (code, out, err) = w.run(&target, &ImportArgs { resume: true, ..w.args(&source, "schema,data") });
    assert_eq!(code, exit::RUNTIME, "{out}\n{err}");
    assert!(out.contains("collection main/notes: permissions: changed at the source"), "{out}");
}

#[test]
fn access_set_by_hand_clears_the_report() {
    let (source, target) = (MockServer::start(), MockServer::start());
    source_with_two(&source);
    source_get(&source, NOTES, json!({"total": 1, "documents": [doc(1)]}));
    let w = world(&target);
    target_create(&target, &Arc::new(Mutex::new(Vec::new())));
    let (code, ..) = w.run(&target, &ahead(&w, &source, "main/notes"));
    assert_eq!(code, exit::OK);
    let mut s = state(&w);
    s["failures"] = json!([{"item": "collection main/notes: permissions", "reason": "changed at the source"}]);
    std::fs::write(w.dir.path().join(".zarpa/import.json"), s.to_string()).unwrap();
    target.mock(|when, then| {
        when.method(GET).path_matches("^/v1/databases/main/collections/(notes|tags)$");
        then.status(200).json_body(notes_collection());
    });
    let (code, out, err) = w.run(&target, &ImportArgs { resume: true, ..w.args(&source, "schema") });
    assert_eq!(code, exit::OK, "{out}\n{err}");
}

#[test]
fn unknown_names_and_other_parts_are_refused_before_copying() {
    let (source, target) = (MockServer::start(), MockServer::start());
    source_with_two(&source);
    source_get(&source, NOTES, json!({"total": 1, "documents": [doc(1)]}));
    let w = world(&target);
    let bodies = Arc::new(Mutex::new(Vec::new()));
    target_create(&target, &bodies);
    for (args, why) in [
        (ahead(&w, &source, "main/nope"), "--collections main/nope: the source has no such collection"),
        (ahead(&w, &source, "main/"), "write <database>/<collection>"),
        (ImportArgs { only: Some("users,data".into()), ..ahead(&w, &source, "main") }, "copies documents only"),
        (ImportArgs { only: Some("schema".into()), ..ahead(&w, &source, "main") }, "copies documents only"),
    ] {
        let (code, out, err) = w.run(&target, &args);
        assert_eq!(code, exit::USAGE, "{out}\n{err}");
        assert!(err.contains(why), "{err}");
    }
    assert!(bodies.lock().unwrap().is_empty());
}

#[test]
fn a_collection_copied_without_the_flag_cannot_switch_to_it() {
    let (source, target) = (MockServer::start(), MockServer::start());
    source_with_two(&source);
    source_get(&source, NOTES, json!({"total": 1, "documents": [doc(1)]}));
    let w = world(&target);
    let bodies = Arc::new(Mutex::new(Vec::new()));
    target_create(&target, &bodies);
    let (code, ..) = w.run(&target, &w.args(&source, "data"));
    assert_eq!(code, exit::OK);
    // As a run that stopped half way leaves it.
    let path = w.dir.path().join(".zarpa/import.json");
    let mut s = state(&w);
    s["done"] = json!([]);
    std::fs::write(&path, s.to_string()).unwrap();
    bodies.lock().unwrap().clear();
    let (code, out, err) = w.run(&target, &ImportArgs { resume: true, ..ahead(&w, &source, "main/notes") });
    assert_eq!(code, exit::RUNTIME, "{out}\n{err}");
    assert!(err.contains("main/notes was already being copied without --collections"), "{err}");
    assert!(written(&bodies).is_empty());
}
