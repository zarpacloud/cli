//! `zarpa messages` against a mocked engine (the shapes of the engine's
//! resend, retry, suppression and test-send routes).
use httpmock::MockServer;
use httpmock::prelude::*;
use serde_json::json;
use std::path::PathBuf;
use zarpa_cli::commands::CliEnv;
use zarpa_cli::commands::keyed::KeyedTarget;
use zarpa_cli::commands::messages::{self, MessagesAction, MessagesArgs, e164, without_body};
use zarpa_cli::endpoint::Endpoint;
use zarpa_cli::envfile::ProjectFile;
use zarpa_cli::exit;
use zarpa_cli::http::Secret;
use zarpa_cli::locale::Locale;
use zarpa_cli::proof::Proofs;

struct World {
    _base: tempfile::TempDir,
    config: tempfile::TempDir,
    dir: PathBuf,
}

fn world(server: &MockServer) -> World {
    let base = tempfile::tempdir().unwrap();
    let config = tempfile::tempdir().unwrap();
    let dir = base.path().join("app");
    std::fs::create_dir(&dir).unwrap();
    ProjectFile { endpoint: server.base_url(), project_id: "shop".into(), org_id: "o".into(), pending: false }
        .write(&dir)
        .unwrap();
    Proofs::new(config.path()).record("shop", "o", &Endpoint::parse(&server.base_url()).unwrap(), &dir).unwrap();
    World { _base: base, config, dir }
}

impl World {
    fn args(&self, action: MessagesAction) -> MessagesArgs {
        MessagesArgs {
            action,
            target: KeyedTarget { dir: self.dir.clone(), ..Default::default() },
            json: false,
            yes: false,
            interactive: false,
        }
    }

    fn run(&self, server: &MockServer, args: &MessagesArgs, stdin: &str) -> (i32, String, String) {
        let env = CliEnv {
            token: Ok(Secret::new(format!("zat_{}", "m1".repeat(24)))),
            token_endpoint: None,
            endpoint: Some(server.base_url()),
            config_dir: Some(self.config.path().to_path_buf()),
            locale: Locale::En,
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut input = std::io::Cursor::new(stdin.as_bytes().to_vec());
        let var = |k: &str| (k == "SHOP_KEY").then(|| "zk_fixedkey".to_string());
        let code = messages::run(args, env, &var, &mut input, &mut out, &mut err);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }
}

fn session_key(server: &MockServer) {
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/projects/shop/session-key");
        then.status(201).json_body(json!({"keyId": "k", "secret": "zk_session", "scopes": [], "expiresAt": null}));
    });
}

#[test]
fn resend_prints_new_id_and_skipped() {
    let server = MockServer::start();
    session_key(&server);
    let resend = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/zarpa/messaging/messages/m1/resend")
            .header("x-appwrite-key", "zk_session")
            .json_body(json!({"only": "failed"}));
        then.status(201).json_body(json!({
            "$id": "m2", "channel": "email", "providerType": "email", "status": "processing",
            "resendOf": "m1", "resends": [], "bodyUntil": null,
            "data": {"subject": "Tu pedido", "content": "<p>secreto del cuerpo</p>"},
            "skipped": [{"address": "ana@example.com", "reason": "suppressed", "since": "2026-12-01T00:00:00Z"}]
        }));
    });
    let w = world(&server);
    let args = w.args(MessagesAction::Resend { id: "m1".into(), only: Some("failed".into()) });
    let (code, out, err) = w.run(&server, &args, "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    resend.assert_calls(1);
    assert!(out.contains("message m1 resent as m2 (processing)"), "{out}");
    assert!(out.contains("skipped a***@example.com: suppressed since 2026-12-01T00:00:00Z"), "{out}");
    assert!(!out.contains("ana@example.com") && !out.contains("secreto"), "{out}");

    // --json: the engine's answer, without the body.
    let mut args = args;
    args.json = true;
    let (code, out, _) = w.run(&server, &args, "");
    assert_eq!(code, exit::OK);
    let v: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["$id"], "m2");
    assert_eq!(v["skipped"][0]["address"], "ana@example.com");
    assert!(!out.contains("secreto") && !out.contains("Tu pedido"), "{out}");
}

#[test]
fn resend_refusal_shows_the_fix() {
    let server = MockServer::start();
    session_key(&server);
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/messaging/messages/m1/resend");
        then.status(409).json_body(json!({
            "message": "This message's content is no longer kept.", "code": 409, "type": "message_body_gone",
            "fix": {"id": "message_body_gone", "kind": "console", "summary": "Send it as a new message, or keep messages longer."}
        }));
    });
    let w = world(&server);
    let (code, _, err) = w.run(&server, &w.args(MessagesAction::Resend { id: "m1".into(), only: None }), "");
    assert_eq!(code, exit::RUNTIME);
    assert!(err.contains("no longer kept"), "{err}");
    assert!(err.contains("keep messages longer"), "{err}");
}

#[test]
fn resend_needs_messages_write() {
    let server = MockServer::start();
    session_key(&server);
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/messaging/messages/m1/resend");
        then.status(401).json_body(json!({"message": "The key is missing the messages.write scope.", "code": 401, "type": "general_unauthorized_scope"}));
    });
    let w = world(&server);
    let (code, _, err) = w.run(&server, &w.args(MessagesAction::Resend { id: "m1".into(), only: None }), "");
    assert_eq!(code, exit::RUNTIME);
    assert!(err.contains("messages.write") && err.contains("--key-env"), "{err}");
}

fn retry_engine(server: &MockServer) -> httpmock::Mock<'_> {
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/messaging/messages/retry").header("x-appwrite-key", "zk_session");
        then.status(200).json_body(json!({"total": 2, "retried": 1, "results": [
            {"messageId": "m2", "result": "skipped", "newMessageId": null, "reason": "retry_open"},
            {"messageId": "m1", "result": "retried", "newMessageId": "n1", "reason": ""}
        ]}));
    })
}

#[test]
fn retry_exits_1_when_any_skipped() {
    let server = MockServer::start();
    session_key(&server);
    let retry = retry_engine(&server);
    let w = world(&server);
    let mut args =
        w.args(MessagesAction::Retry { ids: vec!["m1".into(), "m2".into()], channel: None, since: None, until: None });
    args.yes = true;
    let (code, out, err) = w.run(&server, &args, "");
    assert_eq!(code, exit::RUNTIME, "{out}\n{err}");
    retry.assert_calls(1);
    // One line per id, in the order given.
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "m1 retried as n1");
    assert_eq!(lines[1], "m2 not retried: a retry of it is already on its way");
}

#[test]
fn retry_needs_confirmation_flag_in_non_tty() {
    let server = MockServer::start();
    session_key(&server);
    let retry = retry_engine(&server);
    let w = world(&server);
    let args = w.args(MessagesAction::Retry { ids: vec!["m1".into()], channel: None, since: None, until: None });
    let (code, _, err) = w.run(&server, &args, "");
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("--yes"), "{err}");
    retry.assert_calls(0);

    // On a terminal, "no" sends nothing.
    let mut args = args;
    args.interactive = true;
    let (code, out, _) = w.run(&server, &args, "n\n");
    assert_eq!(code, exit::OK);
    assert!(out.contains("nothing sent"), "{out}");
    retry.assert_calls(0);
}

#[test]
fn retry_chunks_ids_by_100() {
    let server = MockServer::start();
    session_key(&server);
    let ids: Vec<String> = (0..150).map(|i| format!("m{i}")).collect();
    let first: Vec<serde_json::Value> = ids[..100]
        .iter()
        .map(|i| json!({"messageId": i, "result": "retried", "newMessageId": format!("n_{i}"), "reason": ""}))
        .collect();
    let second: Vec<serde_json::Value> = ids[100..]
        .iter()
        .map(|i| json!({"messageId": i, "result": "retried", "newMessageId": format!("n_{i}"), "reason": ""}))
        .collect();
    let a = server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/messaging/messages/retry").body_includes("\"m0\"");
        then.status(200).json_body(json!({"total": 100, "retried": 100, "results": first}));
    });
    let b = server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/messaging/messages/retry").body_includes("\"m100\"");
        then.status(200).json_body(json!({"total": 50, "retried": 50, "results": second}));
    });
    let w = world(&server);
    let mut args = w.args(MessagesAction::Retry { ids: ids.clone(), channel: None, since: None, until: None });
    args.yes = true;
    let (code, out, err) = w.run(&server, &args, "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    a.assert_calls(1);
    b.assert_calls(1);
    assert_eq!(out.lines().count(), 150);
}

#[test]
fn why_explains_a_suppression() {
    let server = MockServer::start();
    session_key(&server);
    let why = server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/messaging/suppressions/ana%40example.com").query_param("channel", "email");
        then.status(200).json_body(json!({
            "address": "ana@example.com", "channel": "email", "suppressed": true, "reason": "bounce",
            "since": "2026-12-01T10:00:00Z", "messageId": "m9"
        }));
    });
    let w = world(&server);
    let args = w.args(MessagesAction::Why { address: "ana@example.com".into(), channel: Some("email".into()) });
    let (code, out, err) = w.run(&server, &args, "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    why.assert_calls(1);
    assert!(
        out.contains("a***@example.com is suppressed (bounce) since 2026-12-01T10:00:00Z, after message m9"),
        "{out}"
    );
    assert!(out.contains("another bounce suppresses it again"), "{out}");
}

#[test]
fn list_filters_by_channel_and_status_and_never_prints_bodies() {
    let server = MockServer::start();
    session_key(&server);
    server.mock(|when, then| {
        when.method(GET).path("/v1/messaging/messages");
        then.status(200).json_body(json!({"total": 3, "messages": [
            {"$id": "a", "channel": "sms", "status": "failed", "$createdAt": "t1", "data": {"content": "codigo 1234"},
             "recipients": [{"address": "+593991234567", "state": "failed", "reason": "x"}]},
            {"$id": "b", "channel": "email", "status": "failed", "$createdAt": "t2"},
            {"$id": "c", "channel": "sms", "status": "sent", "$createdAt": "t3", "resendOf": "a"}
        ]}));
    });
    let w = world(&server);
    let args = w.args(MessagesAction::List { channel: Some("sms".into()), status: Some("failed".into()), limit: 50 });
    let (code, out, err) = w.run(&server, &args, "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert_eq!(out.trim(), "a  sms  failed  t1  1 recipients, 1 not reached");
    let mut args = args;
    args.json = true;
    let (_, out, _) = w.run(&server, &args, "");
    assert!(!out.contains("codigo"), "{out}");
}

#[test]
fn test_send_rejects_a_bad_number_before_calling() {
    let server = MockServer::start();
    let any = server.mock(|_, then| {
        then.status(500);
    });
    let w = world(&server);
    let args = w.args(MessagesAction::Test { provider: "tw1".into(), to: "0991234567".into() });
    let (code, _, err) = w.run(&server, &args, "");
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("international format"), "{err}");
    any.assert_calls(0);
}

#[test]
fn test_send_reports_the_provider_answer() {
    let server = MockServer::start();
    let fixed = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/zarpa/messaging/providers/tw1/test-send")
            .header("x-appwrite-key", "zk_fixedkey")
            .json_body(json!({"to": "+593991234567"}));
        then.status(200).json_body(json!({"ok": true, "providerRef": "SM123", "segments": 1, "message": ""}));
    });
    let w = world(&server);
    let mut args = w.args(MessagesAction::Test { provider: "tw1".into(), to: "+593 99 123 4567".into() });
    args.target.key_env = Some("SHOP_KEY".into());
    let (code, out, err) = w.run(&server, &args, "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    fixed.assert_calls(1);
    assert!(out.contains("accepted the message to +593*****4567 (reference SM123, 1 segment)"), "{out}");
}

#[test]
fn key_env_must_hold_a_secret_key() {
    let server = MockServer::start();
    let w = world(&server);
    let mut args = w.args(MessagesAction::Why { address: "a@b.co".into(), channel: None });
    args.target.key_env = Some("MISSING".into());
    let (code, _, err) = w.run(&server, &args, "");
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("not set"), "{err}");
}

#[test]
fn e164_and_without_body() {
    assert_eq!(e164("+1 (415) 555-0100").as_deref(), Some("+14155550100"));
    assert_eq!(e164("593991234567"), None);
    assert_eq!(e164("+0123456789"), None);
    let v = without_body(
        &json!({"$id": "x", "data": {"subject": "s", "content": "c", "template": {"name": "n", "params": ["p"]}}}),
    );
    assert_eq!(v, json!({"$id": "x", "data": {"template": {"name": "n"}}}));
}
