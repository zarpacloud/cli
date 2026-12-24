//! `from: "serverKey"`: `zarpa deploy` asks the engine for the app's own
//! key (it never expires and survives `zarpa logout`), goes on while a
//! person decides, never asks twice, and still works on an engine without the route.
use httpmock::MockServer;
use httpmock::prelude::*;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use zarpa_cli::exit;

#[path = "support/gen_engine.rs"]
mod support;
use support::{created, deploy, engine, generate_route, linked, plain_writes};

const URL: &str = "/console/o/approvals";

fn app() -> Value {
    json!({"schemaVersion": 2, "serverKey": {"scopes": ["documents.read", "documents.write"]},
        "site": {"id": "web", "name": "Web", "framework": "vite",
                 "variables": [{"name": "SERVER_API_KEY", "from": "serverKey"}]}})
}

/// The older key, minted through the login: it must not be asked for.
fn minted(server: &MockServer) -> httpmock::Mock<'_> {
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/projects/shop/keys");
        then.status(201).json_body(json!({"secret": "zk_minted"}));
    })
}

fn pending(server: &MockServer, status: &str, scopes: Value) {
    server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/console/me");
        then.status(200).json_body(json!({"agentToken": {"orgId": "o"}}));
    });
    let list = json!([{"id": "apr_1", "status": status, "action": "variable.generate", "projectId": "shop",
        "environment": null, "target": "sites/web/variables/SERVER_API_KEY",
        "payload": {"target": "site", "targetId": "web",
                    "request": {"key": "SERVER_API_KEY", "kind": "apikey", "scopes": scopes}}}]);
    server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/console/orgs/o/approvals");
        then.status(200).json_body(list);
    });
}

#[test]
fn the_app_gets_its_own_key_with_the_declared_scopes() {
    let server = engine(json!([]), json!([]));
    let (seen, old, plain) = (Arc::new(Mutex::new(Vec::new())), minted(&server), plain_writes(&server));
    let url = format!("{}{URL}", server.base_url());
    let answer = json!({"type": "approval_required", "code": 202, "message": "needs approval", "approvalId": "apr_9",
        "fix": {"id": "approval_required", "kind": "console", "summary": "approve it", "url": url}});
    let route = generate_route(&server, "sites/web", 202, answer, &seen);
    let run = linked(&server, &app());
    let (code, out, err) = deploy(&server, &run, true, false);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    route.assert_calls(1);
    assert_eq!(
        seen.lock().unwrap()[0],
        json!({"key": "SERVER_API_KEY", "kind": "apikey", "overwrite": false, "scopes": ["documents.read", "documents.write"]})
    );
    assert_eq!((old.calls(), plain.calls()), (0, 0), "no key through the login, no value from the CLI");
    assert!(out.contains("missing until approval apr_9 is granted in the console"), "{out}");
    assert!(out.contains("An owner or admin of the organization grants it"), "{out}");
    assert!(out.contains("(zarpa logout) cancels it"), "{out}");
    assert!(out.contains("Until then the app cannot use its data"), "{out}");
    assert!(out.contains(&url) && out.contains("no new deploy"), "{out}");
}

#[test]
fn a_second_deploy_reuses_the_request_that_waits() {
    let server = engine(json!([]), json!([]));
    pending(&server, "pending", json!(["documents.write", "documents.read"]));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let route = generate_route(&server, "sites/web", 201, created("SERVER_API_KEY", "apikey"), &seen);
    let run = linked(&server, &app());
    let (code, out, err) = deploy(&server, &run, true, false);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert_eq!(route.calls(), 0, "{out}");
    assert!(out.contains("SERVER_API_KEY: still waits for approval apr_1"), "{out}");
}

#[test]
fn a_decided_request_or_one_with_other_scopes_is_asked_again() {
    let same = json!(["documents.read", "documents.write"]);
    for (status, scopes) in [("rejected", same), ("pending", json!(["documents.read", "teams.write"]))] {
        let server = engine(json!([]), json!([]));
        pending(&server, status, scopes);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let route = generate_route(&server, "sites/web", 201, created("SERVER_API_KEY", "apikey"), &seen);
        let run = linked(&server, &app());
        let (code, out, err) = deploy(&server, &run, true, false);
        assert_eq!(code, exit::OK, "{out}\n{err}");
        route.assert_calls(1);
    }
}

#[test]
fn a_key_already_there_is_kept_and_an_old_one_is_explained() {
    let held = |generated: Value| {
        let mut v = json!({"$id": "v1", "key": "SERVER_API_KEY", "value": "", "secret": true});
        if !generated.is_null() {
            v["generated"] = generated;
        }
        json!([v])
    };
    for (vars, noted) in [(held(json!({"kind": "apikey", "apiKeyId": "k1"})), false), (held(Value::Null), true)] {
        let server = engine(vars, json!([]));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (old, plain) = (minted(&server), plain_writes(&server));
        let route = generate_route(&server, "sites/web", 201, created("SERVER_API_KEY", "apikey"), &seen);
        let run = linked(&server, &app());
        let (code, out, err) = deploy(&server, &run, true, false);
        assert_eq!(code, exit::OK, "{out}\n{err}");
        assert_eq!((route.calls(), old.calls(), plain.calls()), (0, 0, 0));
        assert_eq!(out.contains("zarpa env generate SERVER_API_KEY --site web --overwrite"), noted, "{out}");
    }
}

#[test]
fn an_older_engine_still_gets_the_minted_key() {
    let server = engine(json!([]), json!([]));
    let seen = Arc::new(Mutex::new(Vec::new()));
    generate_route(&server, "sites/web", 405, json!({}), &seen);
    let (old, plain) = (minted(&server), plain_writes(&server));
    let run = linked(&server, &app());
    let (code, out, err) = deploy(&server, &run, true, false);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert_eq!((old.calls(), plain.calls()), (1, 1));
    assert!(!out.contains("zk_minted") && !err.contains("zk_minted"));
}
