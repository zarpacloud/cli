//! `zarpa import appwrite`: documents, in batches and one by one.
#[path = "support/import_appwrite.rs"]
mod support;

use httpmock::MockServer;
use httpmock::prelude::*;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use support::*;
use zarpa_cli::exit;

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
