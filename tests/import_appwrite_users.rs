//! `zarpa import appwrite`: users, their hashes and the details after them.
#[path = "support/import_appwrite.rs"]
mod support;

use httpmock::MockServer;
use httpmock::prelude::*;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use support::*;
use zarpa_cli::exit;
use zarpa_cli::import::appwrite::user_import;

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
