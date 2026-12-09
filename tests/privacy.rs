//! `zarpa privacy` against a mocked engine (the shapes of the engine's
//! privacy routes).
use httpmock::MockServer;
use httpmock::prelude::*;
use serde_json::json;
use std::path::PathBuf;
use zarpa_cli::commands::CliEnv;
use zarpa_cli::commands::keyed::KeyedTarget;
use zarpa_cli::commands::privacy::{self, PrivacyAction, PrivacyArgs};
use zarpa_cli::endpoint::Endpoint;
use zarpa_cli::envfile::ProjectFile;
use zarpa_cli::exit;
use zarpa_cli::http::Secret;
use zarpa_cli::locale::Locale;
use zarpa_cli::proof::Proofs;

struct World {
    base: tempfile::TempDir,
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
    World { base, config, dir }
}

impl World {
    fn args(&self, action: PrivacyAction) -> PrivacyArgs {
        PrivacyArgs {
            action,
            target: KeyedTarget { dir: self.dir.clone(), key_env: Some("SHOP_KEY".into()), ..Default::default() },
            json: false,
            yes: false,
            interactive: false,
        }
    }

    fn run(&self, server: &MockServer, args: &PrivacyArgs, stdin: &str) -> (i32, String, String) {
        let env = CliEnv {
            token: Ok(Secret::new(format!("zat_{}", "p1".repeat(24)))),
            token_endpoint: None,
            endpoint: Some(server.base_url()),
            config_dir: Some(self.config.path().to_path_buf()),
            locale: Locale::En,
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut input = std::io::Cursor::new(stdin.as_bytes().to_vec());
        let var = |k: &str| (k == "SHOP_KEY").then(|| "zk_adminkey".to_string());
        let code = privacy::run(args, env, &var, &mut input, &mut out, &mut err);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }
}

fn page(n: u32, next: Option<&str>) -> serde_json::Value {
    json!({
        "exportedAt": "2026-12-08T00:00:00Z",
        "user": if n == 1 { json!({"$id": "u1", "email": "ana@example.com"}) } else { json!({}) },
        "sessions": [], "identities": [], "memberships": [],
        "documents": [{"databaseId": "main", "collectionId": "notes", "data": {"page": n}}],
        "files": if n == 2 { json!([{"bucketId": "b", "$id": "f1", "name": "a.png", "sizeOriginal": 3, "download": "/v1/x"}]) } else { json!([]) },
        "nextCursor": next
    })
}

#[test]
fn export_writes_all_pages_to_file() {
    let server = MockServer::start();
    let p3 = server.mock(|when, then| {
        when.method(GET)
            .path("/v1/zarpa/users/u1/export")
            .query_param("cursor", "c3")
            .header("x-appwrite-key", "zk_adminkey");
        then.status(200).json_body(page(3, None));
    });
    let p2 = server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/users/u1/export").query_param("cursor", "c2");
        then.status(200).json_body(page(2, Some("c3")));
    });
    let p1 = server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/users/u1/export").query_param_missing("cursor");
        then.status(200).json_body(page(1, Some("c2")));
    });
    let w = world(&server);
    let file = w.base.path().join("u1.json");
    let args = w.args(PrivacyAction::Export { user: "u1".into(), output: Some(file.clone()) });
    let (code, out, err) = w.run(&server, &args, "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    p1.assert_calls(1);
    p2.assert_calls(1);
    p3.assert_calls(1);
    assert!(out.contains("3 documents, 1 files listed"), "{out}");
    // The data goes to the file, never to the terminal.
    assert!(!out.contains("ana@example.com"), "{out}");
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(v["user"]["$id"], "u1");
    let pages: Vec<u64> =
        v["documents"].as_array().unwrap().iter().map(|d| d["data"]["page"].as_u64().unwrap()).collect();
    assert_eq!(pages, vec![1, 2, 3]);
    assert_eq!(v["files"][0]["$id"], "f1");
    assert!(v["nextCursor"].is_null());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }

    // An existing file is never overwritten, and nothing is asked of the engine.
    let (code, _, err) = w.run(&server, &args, "");
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("already exists"), "{err}");
    p1.assert_calls(1);
}

#[test]
fn export_without_a_users_read_key_says_how() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/projects/shop/session-key");
        then.status(201).json_body(json!({"keyId": "k", "secret": "zk_session", "scopes": [], "expiresAt": null}));
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/users/u1/export");
        then.status(401).json_body(json!({"message": "The key is missing the users.read scope.", "code": 401, "type": "general_unauthorized_scope"}));
    });
    let w = world(&server);
    let mut args = w.args(PrivacyAction::Export { user: "u1".into(), output: None });
    args.target.key_env = None;
    args.json = true;
    let (code, _, err) = w.run(&server, &args, "");
    assert_eq!(code, exit::RUNTIME);
    assert!(err.contains("users.read") && err.contains("--key-env"), "{err}");
}

#[test]
fn privacy_restore_needs_confirmation_flag_in_non_tty() {
    let server = MockServer::start();
    let restore = server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/users/u1/restore").header("x-appwrite-key", "zk_adminkey");
        then.status(204);
    });
    let w = world(&server);
    let args = w.args(PrivacyAction::Restore { user: "u1".into() });
    let (code, _, err) = w.run(&server, &args, "");
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("--yes"), "{err}");
    restore.assert_calls(0);

    let mut args = args;
    args.yes = true;
    let (code, out, err) = w.run(&server, &args, "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    restore.assert_calls(1);
    assert!(out.contains("user u1 keeps the account"), "{out}");
}

#[test]
fn restore_refused_shows_the_engine_reason() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/users/u1/restore");
        then.status(403).json_body(json!({"message": "The key is missing the users.write scope.", "code": 403, "type": "general_unauthorized_scope"}));
    });
    let w = world(&server);
    let mut args = w.args(PrivacyAction::Restore { user: "u1".into() });
    args.yes = true;
    let (code, _, err) = w.run(&server, &args, "");
    assert_eq!(code, exit::RUNTIME);
    assert!(err.contains("users.write"), "{err}");
}

#[test]
fn pending_masks_emails() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/users/pending-deletion");
        then.status(200).json_body(json!({"total": 1, "users": [
            {"$id": "u1", "email": "ana@example.com", "deletionRequestedAt": "2026-12-01", "deleteAfter": "2026-12-08"}
        ]}));
    });
    let w = world(&server);
    let (code, out, err) = w.run(&server, &w.args(PrivacyAction::Pending), "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert_eq!(out.trim(), "u1  a***@example.com  asked 2026-12-01  deleted after 2026-12-08");
}

#[test]
fn erasures_verify_exits_1_without_a_record() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/users/erasures/verify").query_param("userId", "u1");
        then.status(200).json_body(json!({"userHash": "ab", "erased": true, "erasedAt": "2026-12-08T10:00:00Z"}));
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/users/erasures/verify").query_param("userId", "u2");
        then.status(200).json_body(json!({"userHash": "cd", "erased": false, "erasedAt": null}));
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/users/erasures");
        then.status(200).json_body(json!({"total": 1, "erasures": [{"$id": "e1", "userHash": "0123456789abcdef0123", "origin": "self",
            "requestedAt": "a", "erasedAt": "2026-12-08", "summary": {"sessions": 2, "identities": 0, "memberships": 1, "files": 3,
            "documents": {"main/notes": {"deleted": 4, "anonymized": 1}}, "messages": 5}}]}));
    });
    let w = world(&server);
    let (code, out, _) = w.run(&server, &w.args(PrivacyAction::Erasures { verify: Some("u1".into()) }), "");
    assert_eq!(code, exit::OK);
    assert!(out.contains("user u1 was deleted on 2026-12-08T10:00:00Z"), "{out}");
    let (code, out, _) = w.run(&server, &w.args(PrivacyAction::Erasures { verify: Some("u2".into()) }), "");
    assert_eq!(code, exit::RUNTIME);
    assert!(out.contains("no deletion record for user u2"), "{out}");
    let (code, out, _) = w.run(&server, &w.args(PrivacyAction::Erasures { verify: None }), "");
    assert_eq!(code, exit::OK);
    assert_eq!(out.trim(), "2026-12-08  self  0123456789ab  sessions 2, files 3, documents 5, messages 5");
}

#[test]
fn show_reads_the_console_settings() {
    let server = MockServer::start();
    let show = server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/console/projects/shop/privacy");
        then.status(200).json_body(json!({"selfDelete": true, "graceDays": 7, "reauthMinutes": 15, "eraseFiles": false,
            "collections": [{"databaseId": "main", "collectionId": "notes", "ownerAttribute": "ownerId", "mode": "delete"}]}));
    });
    let w = world(&server);
    let (code, out, err) = w.run(&server, &w.args(PrivacyAction::Show), "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    show.assert_calls(1);
    assert!(out.contains("days to change their mind: 7"), "{out}");
    assert!(out.contains("main/notes: documents whose ownerId is the user are deleted"), "{out}");
}

#[test]
fn export_to_the_terminal_needs_json() {
    let server = MockServer::start();
    let any = server.mock(|_, then| {
        then.status(500);
    });
    let w = world(&server);
    let args = w.args(PrivacyAction::Export { user: "u1".into(), output: None });
    let (code, out, err) = w.run(&server, &args, "");
    assert_eq!(code, exit::USAGE, "{out}\n{err}");
    assert!(err.contains("-o <file>"), "{err}");
    any.assert_calls(0);
}
