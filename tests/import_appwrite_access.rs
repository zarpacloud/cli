//! `zarpa import appwrite`: permissions changed at the source between a copy
//! ahead (`--collections`) and the next run are reported.
#[path = "support/import_appwrite.rs"]
mod support;

use httpmock::MockServer;
use httpmock::prelude::*;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use support::*;
use zarpa_cli::commands::import::ImportArgs;
use zarpa_cli::exit;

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
    // Everything is done by now, and it is still said until it is set.
    assert_eq!(state(&w)["done"], json!(["data", "schema"]));
    let (code, out, _) = w.run(&target, &ImportArgs { resume: true, ..w.args(&source, "schema,data") });
    assert_eq!(code, exit::RUNTIME, "{out}");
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
