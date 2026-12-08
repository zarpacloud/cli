//! Engine clients against a mock server: endpoint rules, secrets, 429
//! retry, session-key re-mint, conflicts and capability discovery.
use httpmock::prelude::*;
use httpmock::{HttpMockRequest, MockServer};
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use zarpa_cli::capabilities::{self, Capabilities, FALLBACK_WARNING};
use zarpa_cli::console::{ConsoleApi, RUNTIME_KEY_DEFAULT_DAYS};
use zarpa_cli::endpoint::{DEFAULT_ENDPOINT, Endpoint, segment};
use zarpa_cli::http::{Http, MAX_ATTEMPTS, Secret, USER_AGENT};
use zarpa_cli::manifest::{AttrType, Attribute, Collection, Database, SeedUser};
use zarpa_cli::project::{Created, KeySource, ProjectApi};

fn token() -> Secret {
    Secret::new(format!("zat_{}", "a1".repeat(24)))
}

const SESSION_KEY: &str = "zk_session_0123456789abcdef";

thread_local! {
    /// This test's user config folder (each test runs on its own thread;
    /// the folder goes when the thread ends). Tests never read ~/.config.
    static CONFIG: tempfile::TempDir = tempfile::tempdir().unwrap();
}

fn config_dir() -> std::path::PathBuf {
    CONFIG.with(|c| c.path().to_path_buf())
}

fn endpoint(server: &MockServer) -> Endpoint {
    Endpoint::parse(&server.base_url()).expect("mock server is loopback")
}

fn console(server: &MockServer) -> ConsoleApi {
    ConsoleApi::new(endpoint(server), token())
}

fn session_project(server: &MockServer) -> ProjectApi {
    ProjectApi::new(endpoint(server), "shop", KeySource::Session(console(server), "shop".into()))
}

/// Matches only the first request to `path`; later ones fall through to the
/// next mock (mocks are tried in creation order).
fn first_call_to(path: &'static str) -> impl Fn(&HttpMockRequest) -> bool + Send + Sync + 'static {
    let used = Arc::new(AtomicBool::new(false));
    move |req| req.uri().path() == path && !used.swap(true, Ordering::SeqCst)
}

fn links() -> Collection {
    Collection {
        id: "links".into(),
        name: "Links".into(),
        public: false,
        document_security: false,
        permissions: vec!["read(\"users\")".into()],
        attributes: vec![],
        indexes: vec![],
    }
}

// ---- endpoint --------------------------------------------------------------

#[test]
fn endpoint_refuses_plain_http_remote() {
    assert!(Endpoint::parse("http://api.example.com").is_err());
    assert_eq!(Endpoint::parse("http://localhost:8790/v1/").unwrap().v1(), "http://localhost:8790/v1");

    let err = Endpoint::parse("http://10.0.0.5:8790").unwrap_err();
    assert!(err.contains("https"), "{err}");
    for ok in ["http://127.0.0.1:8790", "http://127.4.5.6", "http://[::1]:8790", "http://LOCALHOST:1"] {
        assert!(Endpoint::parse(ok).unwrap().is_loopback(), "{ok}");
    }
    for bad in ["http://localhost.example.com", "http://[::2]", "http://0.0.0.0", "ftp://localhost", "not a url"] {
        assert!(Endpoint::parse(bad).is_err(), "{bad} should be refused");
    }
}

#[test]
fn endpoint_normalizes_and_rejects_credentials() {
    let e = Endpoint::parse(DEFAULT_ENDPOINT).unwrap();
    assert_eq!(e.v1(), "https://api.zarpa.run/v1");
    assert!(!e.is_loopback());
    assert_eq!(Endpoint::parse("https://api.zarpa.run/v1").unwrap(), e);
    assert_eq!(Endpoint::parse(" https://API.zarpa.run:443/ ").unwrap(), e);
    assert_eq!(e.console("/me"), "https://api.zarpa.run/v1/zarpa/console/me");
    assert_eq!(e.capabilities(), "https://api.zarpa.run/v1/zarpa/capabilities");
    assert_eq!(Endpoint::parse("https://x.example.com/zarpa/v1/").unwrap().v1(), "https://x.example.com/zarpa/v1");
    assert!(Endpoint::parse("https://u:p@api.zarpa.run").is_err());
    assert!(Endpoint::parse("https://api.zarpa.run/?x=1").is_err());
}

#[test]
fn path_segments_cannot_escape() {
    for bad in ["", ".", ".."] {
        assert!(segment(bad).is_err(), "{bad:?}");
    }
    assert_eq!(segment("my.db-1_x").unwrap(), "my.db-1_x");
    assert_eq!(segment("../x").unwrap(), "..%2Fx");
    assert_eq!(segment("%2e%2e").unwrap(), "%252e%252e");
}

// ---- secrets ---------------------------------------------------------------

#[test]
fn secret_never_prints() {
    let s = Secret::new("zat_".to_string() + &"a".repeat(48));
    assert_eq!(format!("{s:?}"), "zat_****");
    assert_eq!(format!("{s}"), "zat_****");
    assert_eq!(format!("{:?}", Secret::new(SESSION_KEY)), "zk_****");
    assert_eq!(format!("{}", Secret::new("hunter2-password")), "****");

    // Clients holding secrets print them redacted too.
    let server = MockServer::start();
    let raw = token().expose().to_string();
    let c = console(&server);
    let p = ProjectApi::new(endpoint(&server), "shop", KeySource::Fixed(Secret::new(SESSION_KEY)));
    let s = session_project(&server);
    for dump in [format!("{c:?}"), format!("{p:?}"), format!("{s:?}"), format!("{:?}", KeySource::Fixed(token()))] {
        assert!(!dump.contains(&raw) && !dump.contains(SESSION_KEY), "secret leaked: {dump}");
    }
}

#[test]
fn token_shape_is_checked_without_echoing_it() {
    let good = format!("zat_{}", "a1".repeat(24));
    assert_eq!(Secret::token(&format!("{good}\n")).unwrap().expose(), good);
    for bad in [format!("zat_{}", "A".repeat(48)), format!("zk_{}", "a".repeat(48)), "zat_short".into(), String::new()]
    {
        let err = Secret::token(&bad).unwrap_err().to_string();
        assert!(err.contains("ZARPA_TOKEN"), "{err}");
        assert!(bad.is_empty() || !err.contains(&bad), "error echoes the token: {err}");
    }
}

// ---- http ------------------------------------------------------------------

#[test]
fn http_retries_429_with_retry_after() {
    let server = MockServer::start();
    let limited = server.mock(|when, then| {
        when.method(GET).path("/thing").is_true(first_call_to("/thing"));
        then.status(429)
            .header("Retry-After", "1")
            .json_body(json!({"message": "slow down", "code": 429, "type": "general_rate_limit_exceeded"}));
    });
    let ok = server.mock(|when, then| {
        when.method(GET).path("/thing");
        then.status(200).json_body(json!({"ok": true}));
    });
    let http = Http::new();
    let started = Instant::now();
    let resp = http.send(http.client().get(server.url("/thing"))).expect("second attempt succeeds");
    assert_eq!(resp.status().as_u16(), 200);
    assert!(started.elapsed() >= Duration::from_millis(900), "Retry-After was not honored");
    limited.assert_calls(1);
    ok.assert_calls(1);
}

#[test]
fn http_gives_up_after_max_attempts() {
    let server = MockServer::start();
    let limited = server.mock(|when, then| {
        when.method(POST).path("/thing");
        then.status(429)
            .header("Retry-After", "0")
            .json_body(json!({"message": "slow down", "code": 429, "type": "general_rate_limit_exceeded"}));
    });
    let http = Http::new();
    let err = http.send(http.client().post(server.url("/thing")).json(&json!({"a": 1}))).unwrap_err();
    assert_eq!((err.status, err.kind.as_str()), (429, "general_rate_limit_exceeded"));
    limited.assert_calls(MAX_ATTEMPTS as usize);
}

#[test]
fn http_never_retries_the_agent_key_limit() {
    // 20 live runtime keys per agent token: waiting never frees one, so even
    // a Retry-After (the engine sends none) does not cause a retry.
    let server = MockServer::start();
    let limited = server.mock(|when, then| {
        when.path("/thing");
        then.status(429)
            .header("Retry-After", "0")
            .json_body(json!({"message": "20 keys", "code": 429, "type": "agent_key_limit_exceeded"}));
    });
    let http = Http::new();
    let err = http.send(http.client().get(server.url("/thing"))).unwrap_err();
    assert_eq!((err.status, err.kind.as_str()), (429, "agent_key_limit_exceeded"));
    assert!(err.message.contains("revoke old keys in the Zarpa console"), "{err}");
    assert!(err.message.contains("20 keys"), "engine message kept: {err}");
    limited.assert_calls(1);
}

#[test]
fn http_retries_other_429s_without_retry_after() {
    let server = MockServer::start();
    let limited = server.mock(|when, then| {
        when.path("/thing").is_true(first_call_to("/thing"));
        then.status(429).json_body(json!({"message": "busy", "code": 429, "type": "general_rate_limit_exceeded"}));
    });
    let ok = server.mock(|when, then| {
        when.path("/thing");
        then.status(200).json_body(json!({"ok": true}));
    });
    let http = Http::new();
    assert!(http.send(http.client().get(server.url("/thing"))).is_ok());
    limited.assert_calls(1);
    ok.assert_calls(1);
}

#[test]
fn http_does_not_follow_redirects() {
    let elsewhere = MockServer::start();
    let stolen = elsewhere.mock(|when, then| {
        when.any_request();
        then.status(200);
    });
    let server = MockServer::start();
    server.mock(|when, then| {
        when.any_request();
        then.status(307).header("Location", elsewhere.url("/v1/databases"));
    });
    let p = ProjectApi::new(endpoint(&server), "shop", KeySource::Fixed(Secret::new(SESSION_KEY)));
    let err = p.get_database("main").unwrap_err();
    assert_eq!(err.status, 307);
    stolen.assert_calls(0);
}

#[test]
fn non_json_errors_keep_a_message() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.any_request();
        then.status(502).body("bad gateway from the proxy");
    });
    let err = console(&server).me().unwrap_err();
    assert_eq!((err.status, err.kind.as_str()), (502, "unknown"));
    assert!(err.message.contains("bad gateway"), "{err}");
}

// ---- console ---------------------------------------------------------------

#[test]
fn console_sends_bearer_and_no_csrf_header() {
    let server = MockServer::start();
    let me = server.mock(|when, then| {
        when.method(GET)
            .path("/v1/zarpa/console/me")
            .header("authorization", format!("Bearer {}", token().expose()))
            .header("user-agent", USER_AGENT)
            .header_missing("cookie")
            .header_missing("x-zarpa-console");
        then.status(200).json_body(json!({
            "account": {"id": "a1"}, "organizations": [],
            "agentToken": {"id": "t1", "name": "ci", "orgId": "org-1"}
        }));
    });
    assert_eq!(console(&server).me().unwrap().org_id, "org-1");
    me.assert_calls(1);
}

#[test]
fn console_me_requires_an_agent_token() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.path("/v1/zarpa/console/me");
        then.status(200).json_body(json!({"account": {"id": "a1"}, "organizations": [], "agentToken": null}));
    });
    assert_eq!(console(&server).me().unwrap_err().kind, "unexpected_response");
}

#[test]
fn console_project_platform_and_doctor_calls() {
    let server = MockServer::start();
    let create = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/zarpa/console/orgs/org-1/projects")
            .json_body(json!({"name": "Shop", "projectId": "shop"}));
        then.status(201).json_body(json!({"id": "shop", "orgId": "org-1", "name": "Shop"}));
    });
    let platform = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/zarpa/console/projects/shop/platforms")
            .json_body(json!({"kind": "web", "name": "Local", "hostname": "localhost"}));
        then.status(409).json_body(json!({"message": "dup", "code": 409, "type": "platform_already_exists"}));
    });
    let doctor = server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/console/projects/shop/doctor");
        then.status(200).json_body(json!({"lastRunAt": "2026-11-30T00:00:00.000+00:00", "findings": [{
            "id": "collection_public_read_pii", "key": "collection_public_read_pii:main/links",
            "severity": "high", "target": "main/links",
            "message": {"es": "m", "en": "m"}, "fix": {"es": "f", "en": "f"}
        }]}));
    });
    let c = console(&server);
    let p = c.create_project("org-1", "shop", "Shop").unwrap();
    assert_eq!((p.id.as_str(), p.org_id.as_str()), ("shop", "org-1"));
    c.add_web_platform("shop", "Local", "localhost").expect("409 platform_already_exists is fine");
    let report = c.doctor("shop").unwrap();
    assert_eq!(report.findings[0].severity, "high");
    assert_eq!(report.findings[0].fix.en, "f");
    create.assert_calls(1);
    platform.assert_calls(1);
    doctor.assert_calls(1);
}

#[test]
fn console_platform_other_errors_surface() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.path("/v1/zarpa/console/projects/shop/platforms");
        then.status(403).json_body(json!({"message": "no", "code": 403, "type": "general_access_forbidden"}));
    });
    assert_eq!(console(&server).add_web_platform("shop", "Local", "localhost").unwrap_err().status, 403);
}

#[test]
fn console_runtime_key_sends_scopes_and_days() {
    let server = MockServer::start();
    let mint = server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/projects/shop/keys").json_body(json!({
            "name": "acortador server", "scopes": ["documents.read", "documents.write"], "expiresInDays": 90
        }));
        then.status(201).json_body(json!({"item": {"id": "k1"}, "secret": "zk_runtime_secret"}));
    });
    let c = console(&server);
    let scopes = vec!["documents.read".to_string(), "documents.write".to_string()];
    let key = c.create_runtime_key("shop", "acortador server", &scopes, RUNTIME_KEY_DEFAULT_DAYS).unwrap();
    assert_eq!(key.expose(), "zk_runtime_secret");
    mint.assert_calls(1);

    // Out-of-range lifetimes never reach the engine.
    for days in [0, 366] {
        assert_eq!(c.create_runtime_key("shop", "x", &scopes, days).unwrap_err().kind, "argument_invalid");
    }
    mint.assert_calls(1);
}

#[test]
fn console_runtime_key_limit_is_reported() {
    let server = MockServer::start();
    let mint = server.mock(|when, then| {
        when.path("/v1/zarpa/console/projects/shop/keys");
        then.status(429).json_body(json!({"message": "limit", "code": 429, "type": "agent_key_limit_exceeded"}));
    });
    let err = console(&server).create_runtime_key("shop", "x", &["rows.read".into()], 30).unwrap_err();
    assert_eq!((err.status, err.kind.as_str()), (429, "agent_key_limit_exceeded"));
    assert!(err.to_string().contains("revoke old keys"), "{err}");
    mint.assert_calls(1);
}

// ---- project ---------------------------------------------------------------

fn mint_mock(server: &MockServer) -> httpmock::Mock<'_> {
    server.mock(|when, then| {
        when.method(POST)
            .path("/v1/zarpa/console/projects/shop/session-key")
            .header("authorization", format!("Bearer {}", token().expose()));
        then.status(201).json_body(json!({
            "keyId": "k1", "secret": SESSION_KEY, "scopes": ["databases.write"], "expiresAt": "2026-11-30T00:15:00.000+00:00"
        }));
    })
}

const DOCS: &str = "/v1/databases/main/collections/links/documents";

const OLD_KEY: &str = "zk_old_session_key";
const NEW_KEY: &str = "zk_new_session_key";

/// First mint answers `OLD_KEY`, every later one `NEW_KEY`.
fn rotating_mints(server: &MockServer) -> (httpmock::Mock<'_>, httpmock::Mock<'_>) {
    const MINT: &str = "/v1/zarpa/console/projects/shop/session-key";
    let first = server.mock(|when, then| {
        when.method(POST).path(MINT).is_true(first_call_to(MINT));
        then.status(201).json_body(json!({"keyId": "k1", "secret": OLD_KEY, "scopes": [], "expiresAt": null}));
    });
    let later = server.mock(|when, then| {
        when.method(POST).path(MINT);
        then.status(201).json_body(json!({"keyId": "k2", "secret": NEW_KEY, "scopes": [], "expiresAt": null}));
    });
    (first, later)
}

#[test]
fn project_api_remints_session_key_once_on_401() {
    let server = MockServer::start();
    let (first_mint, later_mint) = rotating_mints(&server);
    // The engine's answer to an expired or revoked key (ctx.rs).
    let expired = server.mock(|when, then| {
        when.method(POST).path(DOCS).header("x-appwrite-key", OLD_KEY);
        then.status(401).json_body(json!({"message": "expired", "code": 401, "type": "user_unauthorized"}));
    });
    let created = server.mock(|when, then| {
        when.method(POST)
            .path(DOCS)
            .header("x-appwrite-project", "shop")
            .header("x-appwrite-key", NEW_KEY)
            .json_body(json!({"documentId": "d1", "data": {"slug": "a"}, "permissions": ["read(\"any\")"]}));
        then.status(201).json_body(json!({"$id": "d1"}));
    });
    let p = session_project(&server);
    let doc =
        json!({"$id": "d1", "$permissions": ["read(\"any\")"], "$sequence": "x", "$collectionId": "y", "slug": "a"});
    assert_eq!(p.create_document("main", "links", &doc).unwrap(), Created::New);
    first_mint.assert_calls(1);
    later_mint.assert_calls(1);
    expired.assert_calls(1);
    created.assert_calls(1);

    // The fresh key replaced the cached one: the next call sends NEW_KEY
    // straight away, with no mint.
    p.create_document("main", "links", &doc).unwrap();
    later_mint.assert_calls(1);
    expired.assert_calls(1);
    created.assert_calls(2);
}

#[test]
fn project_api_gives_up_after_second_401() {
    let server = MockServer::start();
    let (first_mint, later_mint) = rotating_mints(&server);
    let denied = server.mock(|when, then| {
        when.path(DOCS);
        then.status(401).json_body(json!({"message": "no", "code": 401, "type": "user_unauthorized"}));
    });
    let err = session_project(&server).create_document("main", "links", &json!({"slug": "a"})).unwrap_err();
    assert_eq!((err.status, err.kind.as_str()), (401, "user_unauthorized"));
    first_mint.assert_calls(1);
    later_mint.assert_calls(1);
    denied.assert_calls(2);
}

#[test]
fn scope_denial_is_not_reminted() {
    // A read-only session key refused a write: a new key would be refused too.
    let server = MockServer::start();
    let (first_mint, later_mint) = rotating_mints(&server);
    let denied = server.mock(|when, then| {
        when.path(DOCS);
        then.status(401).json_body(json!({"message": "scope", "code": 401, "type": "general_unauthorized_scope"}));
    });
    let err = session_project(&server).create_document("main", "links", &json!({"slug": "a"})).unwrap_err();
    assert_eq!(err.kind, "general_unauthorized_scope");
    first_mint.assert_calls(1);
    later_mint.assert_calls(0);
    denied.assert_calls(1);
}

#[test]
fn seed_document_ids_and_permissions_are_typed() {
    let server = MockServer::start();
    mint_mock(&server);
    let docs = server.mock(|when, then| {
        when.path(DOCS);
        then.status(201).json_body(json!({"$id": "x"}));
    });
    let p = session_project(&server);
    for bad in [json!({"$id": 7, "slug": "a"}), json!({"$id": "d1", "$permissions": "read(\"any\")"}), json!(["x"])] {
        assert_eq!(p.create_document("main", "links", &bad).unwrap_err().kind, "argument_invalid", "{bad}");
    }
    docs.assert_calls(0);
}

#[test]
fn fixed_key_is_never_reminted() {
    let server = MockServer::start();
    let mint = mint_mock(&server);
    let denied = server.mock(|when, then| {
        when.path(DOCS).header("x-appwrite-key", "zk_fixed");
        then.status(401).json_body(json!({"message": "no", "code": 401, "type": "user_unauthorized"}));
    });
    let p = ProjectApi::new(endpoint(&server), "shop", KeySource::Fixed(Secret::new("zk_fixed")));
    assert_eq!(p.create_document("main", "links", &json!({"slug": "a"})).unwrap_err().status, 401);
    mint.assert_calls(0);
    denied.assert_calls(1);
}

#[test]
fn conflict_maps_to_existed() {
    let server = MockServer::start();
    mint_mock(&server);
    let exists = server.mock(|when, then| {
        when.method(POST).path("/v1/databases/main/collections").json_body(json!({
            "collectionId": "links", "name": "Links", "permissions": ["read(\"users\")"],
            "documentSecurity": false, "enabled": true
        }));
        then.status(409).json_body(json!({"message": "dup", "code": 409, "type": "collection_already_exists"}));
    });
    let p = session_project(&server);
    assert_eq!(p.create_collection("main", &links()).unwrap(), Created::Existed);
    exists.assert_calls(1);
}

#[test]
fn other_conflicts_and_errors_are_errors() {
    let server = MockServer::start();
    mint_mock(&server);
    server.mock(|when, then| {
        when.path("/v1/databases");
        then.status(409).json_body(json!({"message": "busy", "code": 409, "type": "document_update_conflict"}));
    });
    server.mock(|when, then| {
        when.path("/v1/users");
        then.status(400).json_body(json!({"message": "bad", "code": 400, "type": "general_argument_invalid"}));
    });
    let p = session_project(&server);
    let db = Database::default();
    assert_eq!(p.create_database(&db).unwrap_err().kind, "document_update_conflict");
    let u = SeedUser { id: "demo".into(), name: "Demo".into(), email: "demo@example.com".into(), labels: vec![] };
    assert_eq!(p.create_user(&u, &Secret::new("pw-123456789")).unwrap_err().status, 400);
}

#[test]
fn create_calls_send_the_engine_shapes() {
    let server = MockServer::start();
    mint_mock(&server);
    let attr = server.mock(|when, then| {
        when.method(POST).path("/v1/databases/main/collections/links/attributes/enum").json_body(json!({
            "key": "state", "required": false, "array": false, "default": "on", "elements": ["on", "off"]
        }));
        then.status(202).json_body(json!({"key": "state", "status": "available"}));
    });
    let user = server.mock(|when, then| {
        when.method(POST).path("/v1/users").json_body(json!({
            "userId": "demo", "email": "demo@example.com", "password": "pw-123456789", "name": "Demo"
        }));
        then.status(201).json_body(json!({"$id": "demo"}));
    });
    let p = session_project(&server);
    let a = Attribute {
        key: "state".into(),
        kind: AttrType::Enum,
        required: false,
        array: false,
        size: None,
        default: Some(json!("on")),
        min: None,
        max: None,
        elements: vec!["on".into(), "off".into()],
    };
    assert_eq!(p.create_attribute("main", "links", &a).unwrap(), Created::New);
    let u = SeedUser { id: "demo".into(), name: "Demo".into(), email: "demo@example.com".into(), labels: vec![] };
    assert_eq!(p.create_user(&u, &Secret::new("pw-123456789")).unwrap(), Created::New);
    attr.assert_calls(1);
    user.assert_calls(1);
}

#[test]
fn get_database_404_is_none() {
    let server = MockServer::start();
    mint_mock(&server);
    server.mock(|when, then| {
        when.method(GET).path("/v1/databases/main");
        then.status(404).json_body(json!({"message": "nope", "code": 404, "type": "database_not_found"}));
    });
    assert_eq!(session_project(&server).get_database("main").unwrap(), None);
}

#[test]
fn lists_follow_the_cursor() {
    let server = MockServer::start();
    mint_mock(&server);
    let path = "/v1/databases/main/collections";
    let second = server.mock(|when, then| {
        when.method(GET)
            .path(path)
            .is_true(|req| req.uri().query().is_some_and(|q| q.contains("cursorAfter") && q.contains("%22b%22")));
        then.status(200).json_body(json!({"total": 3, "collections": [{"$id": "c"}]}));
    });
    let first = server.mock(|when, then| {
        when.method(GET).path(path).query_param("queries[]", r#"{"method":"limit","values":[100]}"#);
        then.status(200).json_body(json!({"total": 3, "collections": [{"$id": "a"}, {"$id": "b"}]}));
    });
    let all = session_project(&server).list_collections("main").unwrap();
    let ids: Vec<&str> = all.iter().filter_map(|c| c["$id"].as_str()).collect();
    assert_eq!(ids, ["a", "b", "c"]);
    first.assert_calls(1);
    second.assert_calls(1);
}

// ---- capabilities ----------------------------------------------------------

#[test]
fn capabilities_parses_the_engine_answer() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/capabilities").header_missing("authorization");
        then.status(200)
            .json_body(json!({"version": "zarpa-0.9.0", "capabilities": ["db", "auth", "storage", "functions"]}));
    });
    let caps = capabilities::fetch(&endpoint(&server)).unwrap();
    assert_eq!(caps.version.as_deref(), Some("zarpa-0.9.0"));
    assert!(caps.features.contains("functions"));
}

#[test]
fn capabilities_fallback_on_404() {
    for status in [404, 501] {
        let server = MockServer::start();
        server.mock(|when, then| {
            when.path("/v1/zarpa/capabilities");
            then.status(status).json_body(json!({"message": "x", "code": status, "type": "general_route_not_found"}));
        });
        let mut warn = Vec::new();
        let caps = capabilities::fetch_with_warnings(&endpoint(&server), &mut warn).unwrap();
        assert_eq!(caps, Capabilities::fallback());
        assert_eq!(caps.version, None);
        assert_eq!(caps.features.iter().map(String::as_str).collect::<Vec<_>>(), ["auth", "db", "storage"]);
        assert!(String::from_utf8(warn).unwrap().contains(FALLBACK_WARNING));
    }
}

#[test]
fn capabilities_other_failures_are_errors() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.path("/v1/zarpa/capabilities");
        then.status(500).json_body(json!({"message": "boom", "code": 500, "type": "general_unknown"}));
    });
    assert_eq!(capabilities::fetch(&endpoint(&server)).unwrap_err().status, 500);
}

#[test]
fn capabilities_missing_lists_unknown() {
    let caps = Capabilities::fallback();
    let requires: Vec<String> = ["db", "functions", "cron"].map(String::from).to_vec();
    assert_eq!(caps.missing(&requires), ["functions", "cron"]);
    assert!(caps.missing(&["auth".into(), "storage".into()]).is_empty());
}

#[test]
fn public_secret_reads_lines_like_dotenv() {
    use zarpa_cli::envfile::public_secret;
    let k = format!("zk_{}", "a1".repeat(24));
    for (name, value) in [
        ("NEXT_PUBLIC_A", k.clone()),
        ("export NEXT_PUBLIC_A", k.clone()),
        ("NEXT_PUBLIC_A", format!("\"{k}\"")),
        ("NEXT_PUBLIC_A", format!(" '{k}' ")),
        ("VITE_A", k.clone()),
        ("PUBLIC_A", format!("prefix-{k}")),
        ("EXPO_PUBLIC_A", format!("zat_{}", "b2".repeat(24))),
    ] {
        assert!(public_secret(name, &value), "{name}={value}");
    }
    for (name, value) in [
        ("ZARPA_API_KEY", k.clone()),
        ("NEXT_PUBLIC_ZARPA_CLIENT_KEY", "zpk_abcdefghij0123456789klmnopqrst0123456789".to_string()),
        ("exportNEXT_PUBLIC_A", k.clone()),
        ("NEXT_PUBLIC_A", "plain".to_string()),
    ] {
        assert!(!public_secret(name, &value), "{name}={value}");
    }
}

// ---- zarpa init --------------------------------------------------------------

mod init_cmd {
    use super::*;
    use std::path::{Path, PathBuf};
    use zarpa_cli::commands::CliEnv;
    use zarpa_cli::commands::init::{InitArgs, project_id_for, run};
    use zarpa_cli::envfile::{Credentials, ProjectFile, read_env_local};
    use zarpa_cli::exit;
    use zarpa_cli::locale::Locale;

    fn fixtures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
    }

    /// The mock engine is trusted through ZARPA_ENDPOINT.
    fn env(server: &MockServer) -> CliEnv {
        CliEnv {
            token: Ok(token()),
            token_endpoint: None,
            endpoint: Some(server.base_url()),
            config_dir: Some(config_dir()),
            locale: Locale::En,
        }
    }

    fn args(dir: &Path, source: &Path) -> InitArgs {
        InitArgs {
            template: Some("notas".into()),
            endpoint: None,
            dir: Some(dir.to_path_buf()),
            source: Some(source.display().to_string()),
            project_id: None,
            no_install: true,
            resume: false,
            git: zarpa_cli::git::Git { off: true, ..Default::default() },
        }
    }

    fn run_init(a: &InitArgs, env: CliEnv) -> (i32, String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(a, env, &mut out, &mut err);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    fn mock_caps(server: &MockServer) {
        server.mock(|when, then| {
            when.method(GET).path("/v1/zarpa/capabilities");
            then.status(200).json_body(json!({"version": "zarpa-0.1.0", "capabilities": ["db", "auth", "storage"]}));
        });
    }

    fn mock_console(server: &MockServer) -> httpmock::Mock<'_> {
        server.mock(|when, then| {
            when.method(GET).path("/v1/zarpa/console/me");
            then.status(200).json_body(json!({"agentToken": {"id": "t", "name": "ci", "orgId": "org-1"}}));
        });
        let create = server.mock(|when, then| {
            when.method(POST)
                .path("/v1/zarpa/console/orgs/org-1/projects")
                .json_body_includes(r#"{"name": "Notes"}"#)
                .is_true(|req| {
                    let body: serde_json::Value = serde_json::from_slice(req.body().as_ref()).unwrap_or_default();
                    let id = body["projectId"].as_str().unwrap_or_default();
                    id.len() == 12 && id.starts_with("notas-")
                });
            then.status(201).json_body(json!({"id": "notas-abc123", "orgId": "org-1", "name": "Notes"}));
        });
        server.mock(|when, then| {
            when.method(POST)
                .path("/v1/zarpa/console/projects/notas-abc123/platforms")
                .json_body(json!({"kind": "web", "name": "localhost", "hostname": "localhost"}));
            then.status(201).json_body(json!({}));
        });
        server.mock(|when, then| {
            when.method(POST).path("/v1/zarpa/console/projects/notas-abc123/session-key");
            then.status(201).json_body(json!({"keyId": "k", "secret": SESSION_KEY, "scopes": [], "expiresAt": null}));
        });
        server.mock(|when, then| {
            when.method(GET).path("/v1/databases/main");
            then.status(404).json_body(json!({"message": "x", "code": 404, "type": "database_not_found"}));
        });
        server.mock(|when, then| {
            when.method(GET).path("/v1/storage/buckets");
            then.status(200).json_body(json!({"total": 0, "buckets": []}));
        });
        create
    }

    #[test]
    fn generated_project_ids_fit_the_engine() {
        let id = project_id_for("notas");
        assert!(id.starts_with("notas-") && id.len() == 12, "{id}");
        assert!(id[6..].chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()));
        let long = project_id_for(&format!("{}-x", "a".repeat(38)));
        assert!(long.len() <= 36 && !long.contains("--"), "{long}");
    }

    #[test]
    fn init_failure_after_project_is_resumable() {
        let server = MockServer::start();
        mock_caps(&server);
        mock_console(&server);
        server.mock(|when, then| {
            when.method(POST).path("/v1/databases");
            then.status(500).json_body(json!({"message": "disk full", "code": 500, "type": "general_unknown"}));
        });
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("notas");
        let (code, out, err) = run_init(&args(&dir, &fixtures()), env(&server));
        assert_eq!(code, exit::RUNTIME, "{out}\n{err}");
        let file = ProjectFile::read(&dir).unwrap().expect(".zarpa/project.json is written right after create");
        assert_eq!((file.project_id.as_str(), file.org_id.as_str()), ("notas-abc123", "org-1"));
        assert_eq!(file.endpoint, server.base_url());
        assert!(err.contains("disk full"), "{err}");
        assert!(err.contains("Project notas-abc123 was created. Fix the cause and run: cd "), "{err}");
        assert!(err.contains("&& zarpa init --resume"), "{err}");
        assert!(dir.join("zarpa.json").exists(), "the copied app stays for the resume");
    }

    #[test]
    fn init_template_now_initializes_git() {
        let server = MockServer::start();
        mock_caps(&server);
        mock_console(&server);
        server.mock(|when, then| {
            when.method(POST).path("/v1/databases");
            then.status(500).json_body(json!({"message": "disk full", "code": 500, "type": "general_unknown"}));
        });
        let base = tempfile::tempdir().unwrap();
        let gitconfig = base.path().join("gitconfig");
        std::fs::write(
            &gitconfig,
            "[user]\n\tname = Ana Example\n\temail = ana@example.com\n[commit]\n\tgpgsign = false\n",
        )
        .unwrap();
        let dir = base.path().join("notas");
        let a = InitArgs {
            git: zarpa_cli::git::Git { off: false, global_config: Some(gitconfig.clone()) },
            ..args(&dir, &fixtures())
        };
        let (code, out, err) = run_init(&a, env(&server));
        // The schema step fails later; the repository was made right after the copy.
        assert_eq!(code, exit::RUNTIME, "{out}\n{err}");
        assert!(out.contains("git: new repository, first commit"), "{out}");
        let git = |args: &[&str]| {
            let o = std::process::Command::new("git")
                .arg("-C")
                .arg(&dir)
                .env("GIT_CONFIG_GLOBAL", &gitconfig)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args(args)
                .output()
                .unwrap();
            String::from_utf8_lossy(&o.stdout).trim().to_string()
        };
        assert_eq!(git(&["log", "-1", "--format=%an <%ae>|%B"]), "Ana Example <ana@example.com>|Initial commit");
        let files = git(&["ls-files"]);
        assert!(files.lines().any(|f| f == "zarpa.json"), "{files}");
        assert!(!files.lines().any(|f| f.starts_with(".zarpa/") || f.starts_with(".env")), "{files}");
        let ignore = std::fs::read_to_string(dir.join(".gitignore")).unwrap();
        assert!(ignore.lines().any(|l| l == ".zarpa/") && ignore.lines().any(|l| l == "node_modules/"), "{ignore}");
    }

    #[test]
    fn init_resume_hint_carries_a_flag_endpoint() {
        let server = MockServer::start();
        mock_caps(&server);
        mock_console(&server);
        server.mock(|when, then| {
            when.method(POST).path("/v1/databases");
            then.status(500).json_body(json!({"message": "boom", "code": 500, "type": "general_unknown"}));
        });
        let base = tempfile::tempdir().unwrap();
        let mut a = args(&base.path().join("app"), &fixtures());
        a.endpoint = Some(server.base_url());
        let mut e = env(&server);
        e.endpoint = None;
        let (code, _, err) = run_init(&a, e);
        assert_eq!(code, exit::RUNTIME);
        assert!(err.contains(&format!("zarpa init --resume --endpoint {}", server.base_url())), "{err}");
    }

    #[test]
    fn init_stops_before_creating_when_capability_missing() {
        let server = MockServer::start();
        mock_caps(&server);
        let create = mock_console(&server);
        // A source whose notas needs functions and cron.
        let src = tempfile::tempdir().unwrap();
        let tdir = src.path().join("templates/notas");
        std::fs::create_dir_all(&tdir).unwrap();
        let mut m: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(fixtures().join("templates/notas/zarpa.json")).unwrap())
                .unwrap();
        m["requires"] = json!(["db", "auth", "storage", "functions", "cron"]);
        std::fs::write(tdir.join("zarpa.json"), m.to_string()).unwrap();
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("notas");
        let (code, _, err) = run_init(&args(&dir, src.path()), env(&server));
        assert_eq!(code, exit::MISSING_CAPABILITIES);
        assert!(
            err.contains(
                "This template needs features this Zarpa server does not offer yet: functions, cron (coming). \
                 Nothing was created."
            ),
            "{err}"
        );
        create.assert_calls(0);
        assert!(!dir.exists());
    }

    #[test]
    fn init_failure_before_the_project_leaves_nothing() {
        let server = MockServer::start();
        mock_caps(&server);
        server.mock(|when, then| {
            when.method(GET).path("/v1/zarpa/console/me");
            then.status(200).json_body(json!({"agentToken": {"id": "t", "name": "ci", "orgId": "org-1"}}));
        });
        server.mock(|when, then| {
            when.method(POST).path("/v1/zarpa/console/orgs/org-1/projects");
            then.status(403)
                .json_body(json!({"message": "admins only", "code": 403, "type": "general_access_forbidden"}));
        });
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("notas");
        let (code, _, err) = run_init(&args(&dir, &fixtures()), env(&server));
        assert_eq!(code, exit::RUNTIME);
        assert!(err.contains("admins only") && err.contains("Nothing was created"), "{err}");
        assert!(!err.contains("--resume"), "{err}");
        assert!(!dir.exists(), "the copy is removed when no project exists");
        // The proof recorded before the create is withdrawn with the folder.
        let left = std::fs::read_dir(config_dir().join("projects")).map(|d| d.count()).unwrap_or(0);
        assert_eq!(left, 0, "no proof outlives a refused create");

        // An empty folder the user made stays, empty.
        let empty = base.path().join("empty");
        std::fs::create_dir(&empty).unwrap();
        let (code, _, _) = run_init(&args(&empty, &fixtures()), env(&server));
        assert_eq!(code, exit::RUNTIME);
        assert!(empty.is_dir() && std::fs::read_dir(&empty).unwrap().next().is_none());
    }

    #[test]
    fn init_refuses_bad_names_non_empty_dirs_and_untrusted_flags() {
        let server = MockServer::start();
        let any = server.mock(|when, then| {
            when.any_request();
            then.status(500);
        });
        let base = tempfile::tempdir().unwrap();
        let mut a = args(&base.path().join("x"), &fixtures());
        for bad in ["../notas", "Notas", "nope"] {
            a.template = Some(bad.into());
            let (code, _, err) = run_init(&a, env(&server));
            assert_eq!(code, exit::USAGE, "{bad}: {err}");
        }
        let full = base.path().join("full");
        std::fs::create_dir(&full).unwrap();
        std::fs::write(full.join("mine.txt"), "keep").unwrap();
        let mut a = args(&full, &fixtures());
        let (code, _, err) = run_init(&a, env(&server));
        assert_eq!(code, exit::USAGE, "{err}");
        assert!(err.contains("not empty"), "{err}");
        assert_eq!(std::fs::read_dir(&full).unwrap().count(), 1);
        // Plain http to a remote engine is refused before any request.
        a.endpoint = Some("http://api.example.com".into());
        let (code, _, _) = run_init(&a, env(&server));
        assert_eq!(code, exit::USAGE);
        // Every refusal happens before any request.
        any.assert_calls(0);
    }

    /// A copy of the fixtures whose `notas` template declares room rules
    /// and a platform (schema version 2).
    fn fixtures_with_rooms() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        copy_dir(&fixtures(), root.path());
        let path = root.path().join("templates/notas/zarpa.json");
        let mut m: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        m["schemaVersion"] = json!(2);
        m["requires"].as_array_mut().unwrap().push(json!("rooms"));
        m["rooms"] = json!([{ "id": "board-*", "permissions": ["read(\"users\")", "update(\"users\")"] }]);
        m["platforms"] = json!([{ "type": "web", "hostname": "notas.example.com" }]);
        std::fs::write(&path, serde_json::to_string_pretty(&m).unwrap()).unwrap();
        root
    }

    #[test]
    fn init_applies_room_rules_and_platforms_and_resume_keeps_them() {
        let server = MockServer::start();
        server.mock(|when, then| {
            when.method(GET).path("/v1/zarpa/capabilities");
            then.status(200)
                .json_body(json!({"version": "zarpa-0.1.0", "capabilities": ["db", "auth", "storage", "rooms"]}));
        });
        mock_console(&server);
        mock_rest(&server);
        // The rule is missing on the first run and in line afterwards.
        let room_body =
            json!({"$id": "board-*", "name": "board-*", "$permissions": ["read(\"users\")", "update(\"users\")"]});
        let mut missing = server.mock(|when, then| {
            when.method(GET).path("/v1/zarpa/rooms/board-%2A");
            then.status(404).json_body(json!({"message": "x", "code": 404, "type": "room_rule_not_found"}));
        });
        let create_room = server.mock(|when, then| {
            when.method(POST)
                .path("/v1/zarpa/rooms")
                .json_body(json!({"roomId": "board-*", "name": "board-*", "permissions": ["read(\"users\")", "update(\"users\")"]}));
            then.status(201).json_body(room_body.clone());
        });
        let platform = server.mock(|when, then| {
            when.method(POST)
                .path("/v1/zarpa/console/projects/notas-abc123/platforms")
                .json_body_includes(r#"{"hostname": "notas.example.com"}"#);
            then.status(201).json_body(json!({}));
        });
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("notas");
        let src = fixtures_with_rooms();
        let (code, out, err) = run_init(&args(&dir, src.path()), env(&server));
        assert_eq!(code, exit::OK, "{out}\n{err}");
        create_room.assert_calls(1);
        platform.assert_calls(1);
        assert!(
            out.contains("room rule board-*: created") && out.contains("platform notas.example.com: added"),
            "{out}"
        );

        // A resume finds the rule in line and creates nothing.
        missing.delete();
        server.mock(|when, then| {
            when.method(GET).path("/v1/zarpa/rooms/board-%2A");
            then.status(200).json_body(room_body.clone());
        });
        server.mock(|when, then| {
            when.method(GET).path("/v1/zarpa/console/projects/notas-abc123");
            then.status(200).json_body(json!({"id": "notas-abc123", "orgId": "org-1"}));
        });
        let resume = InitArgs { template: None, source: None, resume: true, ..args(&dir, src.path()) };
        let (code, out, err) = run_init(&resume, env(&server));
        assert_eq!(code, exit::OK, "{out}\n{err}");
        create_room.assert_calls(1);
        assert!(out.contains("room rule board-*: unchanged"), "{out}");
    }

    #[test]
    fn init_creates_everything_in_order() {
        let server = MockServer::start();
        mock_caps(&server);
        mock_console(&server);
        let created = server.mock(|when, then| {
            when.method(POST).is_true(|req| {
                let p = req.uri().path().to_string();
                p.starts_with("/v1/databases") || p.starts_with("/v1/storage/buckets")
            });
            then.status(201).json_body(json!({}));
        });
        let users = server.mock(|when, then| {
            when.method(POST).path("/v1/users").json_body_includes(r#"{"email": "demo@example.com"}"#);
            then.status(201).json_body(json!({}));
        });
        let runtime_key = format!("zk_{}", "r7".repeat(24));
        let key = server.mock(|when, then| {
            when.method(POST).path("/v1/zarpa/console/projects/notas-abc123/keys").json_body(json!({
                "name": "notas-server", "scopes": ["documents.read", "documents.write"], "expiresInDays": 365
            }));
            then.status(201).json_body(json!({"item": {}, "secret": runtime_key}));
        });
        let doctor = server.mock(|when, then| {
            when.method(GET).path("/v1/zarpa/console/projects/notas-abc123/doctor");
            then.status(200).json_body(json!({"findings": []}));
        });
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("notas");
        let (code, out, err) = run_init(&args(&dir, &fixtures()), env(&server));
        assert_eq!(code, exit::OK, "{out}\n{err}");
        // database + 2 collections + 5 attributes + 1 index + 1 bucket + 3 documents
        created.assert_calls(1 + 2 + 5 + 1 + 1 + 3);
        users.assert_calls(1);
        key.assert_calls(1);
        doctor.assert_calls(1);

        let env_local = read_env_local(&dir).unwrap();
        let names: Vec<&str> = env_local.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            names,
            [
                "NEXT_PUBLIC_ZARPA_ENDPOINT",
                "NEXT_PUBLIC_ZARPA_PROJECT",
                "NEXT_PUBLIC_ZARPA_DATABASE",
                "SERVER_API_KEY",
                "ZARPA_DEMO_EMAIL",
                "ZARPA_DEMO_PASSWORD"
            ]
        );
        let get = |k: &str| env_local.iter().find(|(n, _)| n == k).unwrap().1.clone();
        assert_eq!(get("NEXT_PUBLIC_ZARPA_ENDPOINT"), format!("{}/v1", server.base_url()));
        assert_eq!(get("NEXT_PUBLIC_ZARPA_PROJECT"), "notas-abc123");
        assert_eq!(get("SERVER_API_KEY"), runtime_key);
        let password = Credentials::open(&dir).unwrap().get("demo@example.com").unwrap().password;
        assert_eq!(get("ZARPA_DEMO_PASSWORD"), password.expose());
        // Secrets never reach the terminal.
        assert!(!out.contains(&runtime_key) && !err.contains(&runtime_key));
        assert!(!out.contains(password.expose()) && !err.contains(password.expose()));
        assert!(out.contains("next: cd ") && out.contains("npm run dev"), "{out}");
        let ignore = std::fs::read_to_string(dir.join(".gitignore")).unwrap();
        assert!(ignore.contains(".env*.local") && ignore.contains(".zarpa/"), "{ignore}");
        // The user learns the key dies with the agent token.
        assert!(out.contains("bound to the agent token"), "{out}");

        // The proof lives outside the project, private, naming this folder.
        let proofs = zarpa_cli::proof::Proofs::new(&config_dir());
        let endpoint = zarpa_cli::endpoint::Endpoint::parse(&server.base_url()).unwrap();
        assert!(proofs.vouches("notas-abc123", "org-1", &endpoint, &dir).unwrap());
        let proof = proofs.read("notas-abc123").unwrap().unwrap();
        assert_eq!(proof.folders, [zarpa_cli::proof::folder_id(&dir).unwrap()]);
        assert_eq!(proof.folders[0].path, std::fs::canonicalize(&dir).unwrap().to_str().unwrap());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(proofs.path("notas-abc123").unwrap()).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
            let folder = std::fs::metadata(config_dir().join("projects")).unwrap().permissions().mode();
            assert_eq!(folder & 0o777, 0o700);
        }
        // The credentials file keeps only secrets bound to the project.
        let creds = std::fs::read_to_string(Credentials::path(&dir)).unwrap();
        assert!(!creds.contains("\"project\""), "{creds}");
    }

    // ---- C5: the app's publishable key (engine gap 8) ----

    const CLIENT_KEY: &str = "zpk_abcdefghij0123456789klmnopqrst0123456789";

    /// The routes init_creates_everything_in_order mocks, minus the keys.
    fn mock_rest(server: &MockServer) -> httpmock::Mock<'_> {
        server.mock(|when, then| {
            when.method(POST).is_true(|req| {
                let p = req.uri().path().to_string();
                p.starts_with("/v1/databases") || p.starts_with("/v1/storage/buckets") || p == "/v1/users"
            });
            then.status(201).json_body(json!({}));
        });
        server.mock(|when, then| {
            when.method(POST).path("/v1/zarpa/console/projects/notas-abc123/keys");
            then.status(201).json_body(json!({"item": {}, "secret": format!("zk_{}", "r7".repeat(24))}));
        });
        server.mock(|when, then| {
            when.method(GET).path("/v1/zarpa/console/projects/notas-abc123/doctor");
            then.status(200).json_body(json!({"findings": []}));
        });
        server.mock(|when, then| {
            when.method(PATCH)
                .path("/v1/zarpa/console/projects/notas-abc123")
                .json_body(json!({"requireClientKey": true}));
            then.status(200).json_body(json!({"id": "notas-abc123", "orgId": "org-1", "requireClientKey": true}));
        })
    }

    fn key_json(name: &str, key: &str, replaced: bool) -> serde_json::Value {
        json!({"id": format!("ck-{name}"), "name": name, "key": key, "platformIds": null, "rateLimitPerMinute": null,
               "enabled": true, "createdAt": "2026-12-01T00:00:00.000+00:00", "expiresAt": null, "lastUsedAt": null,
               "replacedBy": if replaced { json!("ck-next") } else { json!(null) }})
    }

    /// The fixture templates, with `clientKey` set in the notas manifest.
    fn source_with_client_key(required: bool) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        copy_dir(&fixtures(), dir.path());
        let path = dir.path().join("templates/notas/zarpa.json");
        let mut m: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        m["clientKey"] = json!({"required": required});
        std::fs::write(&path, serde_json::to_string_pretty(&m).unwrap()).unwrap();
        dir
    }

    fn copy_dir(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap().flatten() {
            let target = to.join(e.file_name());
            if e.file_type().unwrap().is_dir() {
                copy_dir(&e.path(), &target);
            } else {
                std::fs::copy(e.path(), &target).unwrap();
            }
        }
    }

    #[test]
    fn env_has_client_key_and_no_secret_in_public_vars() {
        let server = MockServer::start();
        mock_caps(&server);
        mock_console(&server);
        let require = mock_rest(&server);
        let list = server.mock(|when, then| {
            when.method(GET).path("/v1/zarpa/console/projects/notas-abc123/client-keys");
            then.status(200).json_body(json!([]));
        });
        let create = server.mock(|when, then| {
            when.method(POST)
                .path("/v1/zarpa/console/projects/notas-abc123/client-keys")
                .json_body(json!({"name": "notas-web"}));
            then.status(201).json_body(key_json("notas-web", CLIENT_KEY, false));
        });
        let source = source_with_client_key(true);
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("notas");
        let (code, out, err) = run_init(&args(&dir, source.path()), env(&server));
        assert_eq!(code, exit::OK, "{out}\n{err}");
        list.assert_calls(1);
        create.assert_calls(1);
        let env_local = read_env_local(&dir).unwrap();
        let get = |k: &str| env_local.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        assert_eq!(get("NEXT_PUBLIC_ZARPA_CLIENT_KEY").as_deref(), Some(CLIENT_KEY));
        // Public variables never hold a secret; the server key stays server-only.
        for (name, value) in &env_local {
            if name.starts_with("NEXT_PUBLIC_") {
                assert!(!value.starts_with("zk_") && !value.starts_with("zat_"), "{name}");
            }
        }
        assert!(get("SERVER_API_KEY").unwrap().starts_with("zk_"));
        // The template asks for it: required only after the app has its key.
        require.assert_calls(1);
        assert!(out.contains("requireClientKey on"), "{out}");
        // A publishable key is not a leak for the local scan.
        assert!(
            zarpa_cli::localscan::key_lines(format!("NEXT_PUBLIC_ZARPA_CLIENT_KEY={CLIENT_KEY}").as_bytes()).is_empty()
        );
    }

    #[test]
    fn resume_reuses_key() {
        let server = MockServer::start();
        mock_caps(&server);
        mock_console(&server);
        let require = mock_rest(&server);
        // An earlier run made notas-web; a rotated copy and other apps' keys are not reused.
        let rotated = "zpk_rotatedrotatedrotatedrotated0123456789";
        server.mock(|when, then| {
            when.method(GET).path("/v1/zarpa/console/projects/notas-abc123/client-keys");
            then.status(200).json_body(json!([
                key_json("notas-web", rotated, true),
                key_json("mobile", "zpk_mobilemobilemobilemobilemobile01234567", false),
                key_json("notas-web", CLIENT_KEY, false),
            ]));
        });
        let create = server.mock(|when, then| {
            when.method(POST).path("/v1/zarpa/console/projects/notas-abc123/client-keys");
            then.status(201).json_body(key_json("notas-web", "zpk_shouldnotbecreated0000000000000000000", false));
        });
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("notas");
        let (code, out, err) = run_init(&args(&dir, &fixtures()), env(&server));
        assert_eq!(code, exit::OK, "{out}\n{err}");
        create.assert_calls(0);
        let env_local = read_env_local(&dir).unwrap();
        let key = env_local.iter().find(|(n, _)| n == "NEXT_PUBLIC_ZARPA_CLIENT_KEY").map(|(_, v)| v.as_str());
        assert_eq!(key, Some(CLIENT_KEY));
        // The fixture template does not ask for a required key.
        require.assert_calls(0);
    }

    #[test]
    fn old_engine_without_route_skips_with_warning() {
        let server = MockServer::start();
        mock_caps(&server);
        mock_console(&server);
        let require = mock_rest(&server);
        let list = server.mock(|when, then| {
            when.method(GET).path("/v1/zarpa/console/projects/notas-abc123/client-keys");
            then.status(404)
                .json_body(json!({"message": "Route not found", "code": 404, "type": "general_route_not_found"}));
        });
        let source = source_with_client_key(true);
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("notas");
        let (code, out, err) = run_init(&args(&dir, source.path()), env(&server));
        assert_eq!(code, exit::OK, "{out}\n{err}");
        list.assert_calls(1);
        assert!(err.contains("no publishable keys") && err.contains("zarpa init --resume"), "{err}");
        assert!(err.contains("accepts requests without one"), "{err}");
        require.assert_calls(0);
        let env_local = read_env_local(&dir).unwrap();
        assert!(env_local.iter().all(|(n, _)| n != "NEXT_PUBLIC_ZARPA_CLIENT_KEY"));
        assert!(env_local.iter().any(|(n, _)| n == "SERVER_API_KEY"));
    }

    #[test]
    fn a_non_publishable_client_key_answer_is_refused() {
        let server = MockServer::start();
        mock_caps(&server);
        mock_console(&server);
        mock_rest(&server);
        server.mock(|when, then| {
            when.method(GET).path("/v1/zarpa/console/projects/notas-abc123/client-keys");
            then.status(200).json_body(json!([key_json("notas-web", &format!("zk_{}", "s3".repeat(24)), false)]));
        });
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("notas");
        let (code, out, err) = run_init(&args(&dir, &fixtures()), env(&server));
        assert_eq!(code, exit::RUNTIME, "{out}\n{err}");
        assert!(err.contains("not a publishable"), "{err}");
        assert!(
            !dir.join(".env.local").exists()
                || read_env_local(&dir).unwrap().iter().all(|(n, _)| n != "NEXT_PUBLIC_ZARPA_CLIENT_KEY")
        );
    }

    /// Review M5: a secret the user kept in a public variable stops
    /// `--resume`, however the line is written.
    #[test]
    fn resume_refuses_a_kept_secret_in_a_public_variable() {
        let server = MockServer::start();
        mock_caps(&server);
        mock_console(&server);
        mock_rest(&server);
        server.mock(|when, then| {
            when.method(GET).path("/v1/zarpa/console/projects/notas-abc123/client-keys");
            then.status(200).json_body(json!([key_json("notas-web", CLIENT_KEY, false)]));
        });
        // The resume looks the project up first.
        server.mock(|when, then| {
            when.method(GET).path("/v1/zarpa/console/projects/notas-abc123");
            then.status(200).json_body(json!({"id": "notas-abc123", "orgId": "org-1", "name": "Notes"}));
        });
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("notas");
        let (code, out, err) = run_init(&args(&dir, &fixtures()), env(&server));
        assert_eq!(code, exit::OK, "{out}\n{err}");
        let leaked = format!("zk_{}", "q9w8e7r6t5y4u3i2o1p0a9s8d7f6g5h4j3k2l1z0x9c8v7b6");
        let path = dir.join(".env.local");
        let original = std::fs::read_to_string(&path).unwrap();
        for line in [
            format!("export NEXT_PUBLIC_ADMIN=\"{leaked}\""),
            format!("VITE_ADMIN='{leaked}'"),
            format!("NEXT_PUBLIC_URL=https://x.example/?k={leaked}"),
        ] {
            std::fs::write(&path, format!("{original}{line}\n")).unwrap();
            let resume = InitArgs { resume: true, source: None, ..args(&dir, &fixtures()) };
            let (code, out, err) = run_init(&resume, env(&server));
            assert_eq!(code, exit::RUNTIME, "{line}: {out}\n{err}");
            assert!(err.contains("server-only variable"), "{err}");
            assert!(!err.contains(&leaked) && !out.contains(&leaked), "never printed");
        }
    }
}

// ---- zarpa doctor ----------------------------------------------------------

mod doctor_cmd {
    use super::*;
    use std::path::Path;
    use zarpa_cli::commands::CliEnv;
    use zarpa_cli::commands::doctor::{DoctorArgs, run};
    use zarpa_cli::envfile::ProjectFile;
    use zarpa_cli::exit;
    use zarpa_cli::locale::Locale;

    fn env(server: &MockServer, locale: Locale) -> CliEnv {
        CliEnv {
            token: Ok(token()),
            token_endpoint: None,
            endpoint: Some(server.base_url()),
            config_dir: Some(config_dir()),
            locale,
        }
    }

    /// A folder whose project the user chose (proof in the test's config).
    fn project_dir(server: &MockServer) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        ProjectFile { endpoint: server.base_url(), project_id: "shop".into(), org_id: "o".into(), pending: false }
            .write(dir.path())
            .unwrap();
        let endpoint = zarpa_cli::endpoint::Endpoint::parse(&server.base_url()).unwrap();
        zarpa_cli::proof::Proofs::new(&config_dir()).record("shop", "o", &endpoint, dir.path()).unwrap();
        dir
    }

    fn mock_findings(server: &MockServer) {
        server.mock(|when, then| {
            when.method(GET).path("/v1/zarpa/console/projects/shop/doctor");
            then.status(200).json_body(json!({"findings": [
                {"id": "key_never_expires", "key": "key_never_expires:k1", "severity": "medium", "target": "k1",
                 "message": {"es": "llave sin vencimiento", "en": "key never expires"}, "fix": {"es": "f", "en": "f"}},
                {"id": "collection_public_read_pii", "key": "collection_public_read_pii:main/c", "severity": "high",
                 "target": "main/c", "message": {"es": "datos personales públicos", "en": "public personal data"},
                 "fix": {"es": "f", "en": "f"}}
            ]}));
        });
    }

    fn run_doctor(dir: &Path, json: bool, env: CliEnv) -> (i32, String, String) {
        let args = DoctorArgs { dir: dir.to_path_buf(), project: None, endpoint: None, json, compat: false };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(&args, env, &mut out, &mut err);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    #[test]
    fn doctor_merges_server_findings_and_local_keys_worst_first() {
        let server = MockServer::start();
        mock_findings(&server);
        let dir = project_dir(&server);
        let leaked = format!("zk_{}", "q9w8e7r6t5y4u3i2o1p0a9s8d7f6g5h4j3k2l1z0x9c8v7b6");
        std::fs::create_dir_all(dir.path().join(".next/static")).unwrap();
        std::fs::write(dir.path().join(".next/static/app.js"), format!("x=\"{leaked}\"")).unwrap();
        std::fs::write(dir.path().join(".env.local"), format!("ZARPA_API_KEY={leaked}\n")).unwrap();

        let (code, out, _) = run_doctor(dir.path(), true, env(&server, Locale::En));
        assert_eq!(code, exit::RUNTIME);
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        let f = v["findings"].as_array().unwrap();
        let order: Vec<&str> = f.iter().map(|x| x["severity"].as_str().unwrap()).collect();
        assert_eq!(order, ["critical", "high", "medium"]);
        assert_eq!(f[0]["id"], "key_in_repo");
        assert_eq!(f[0]["target"], ".next/static/app.js:1");
        assert!(f[0]["message"]["es"].is_string() && f[0]["fix"]["en"].is_string());
        assert!(!out.contains(&leaked));

        // Text output in the CLI language.
        let (code, out, _) = run_doctor(dir.path(), false, env(&server, Locale::Es));
        assert_eq!(code, exit::RUNTIME);
        assert!(out.contains("[high] main/c: datos personales públicos"), "{out}");
        assert!(out.find("[critical]").unwrap() < out.find("[high]").unwrap());
    }

    #[test]
    fn doctor_without_blocking_findings_exits_0() {
        let server = MockServer::start();
        server.mock(|when, then| {
            when.method(GET).path("/v1/zarpa/console/projects/shop/doctor");
            then.status(200).json_body(json!({"findings": []}));
        });
        let dir = project_dir(&server);
        let (code, out, _) = run_doctor(dir.path(), true, env(&server, Locale::En));
        assert_eq!(code, exit::OK);
        assert_eq!(out.trim(), r#"{"findings":[]}"#);
    }

    #[test]
    fn doctor_never_sends_the_token_to_a_project_file_host() {
        let other = MockServer::start();
        let stolen = other.mock(|when, then| {
            when.any_request();
            then.status(200).json_body(json!({"findings": []}));
        });
        let dir = project_dir(&other);
        let e = CliEnv {
            token: Ok(token()),
            token_endpoint: None,
            endpoint: None,
            config_dir: Some(config_dir()),
            locale: Locale::En,
        };
        let (code, _, err) = run_doctor(dir.path(), true, e);
        assert_eq!(code, exit::USAGE, "{err}");
        stolen.assert_calls(0);
    }
}

// ---- zarpa init --resume and ambiguous creates --------------------------------

mod resume_cmd {
    use super::*;
    use httpmock::Mock;
    use std::path::{Path, PathBuf};
    use zarpa_cli::commands::CliEnv;
    use zarpa_cli::commands::init::{InitArgs, run};
    use zarpa_cli::envfile::{ProjectFile, read_env_local};
    use zarpa_cli::exit;
    use zarpa_cli::locale::Locale;

    const RUNTIME_KEY: &str = "zk_r7t6y5u4i3o2p1a0s9d8f7g6h5j4k3l2z1x0c9v8b7n6m5q4";

    fn fixtures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
    }

    fn env(server: &MockServer) -> CliEnv {
        CliEnv {
            token: Ok(token()),
            token_endpoint: None,
            endpoint: Some(server.base_url()),
            config_dir: Some(config_dir()),
            locale: Locale::En,
        }
    }

    fn init_args(dir: &Path, source: &Path) -> InitArgs {
        InitArgs {
            template: Some("notas".into()),
            endpoint: None,
            dir: Some(dir.to_path_buf()),
            source: Some(source.display().to_string()),
            project_id: Some("notas-abc123".into()),
            no_install: true,
            resume: false,
            git: zarpa_cli::git::Git { off: true, ..Default::default() },
        }
    }

    fn resume_args(dir: &Path) -> InitArgs {
        InitArgs {
            template: None,
            endpoint: None,
            dir: Some(dir.to_path_buf()),
            source: None,
            project_id: None,
            no_install: true,
            resume: true,
            git: zarpa_cli::git::Git { off: true, ..Default::default() },
        }
    }

    fn go(a: &InitArgs, env: CliEnv) -> (i32, String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(a, env, &mut out, &mut err);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    struct Engine<'a> {
        create: Mock<'a>,
        keys: Mock<'a>,
        users: Mock<'a>,
    }

    /// An engine where every step succeeds. Failing mocks made *before* this
    /// call win (mocks are tried in creation order); deleting them lets the
    /// next run succeed.
    fn engine_ok(server: &MockServer) -> Engine<'_> {
        server.mock(|when, then| {
            when.method(GET).path("/v1/zarpa/capabilities");
            then.status(200).json_body(json!({"version": "zarpa-0.1.0", "capabilities": ["db", "auth", "storage"]}));
        });
        server.mock(|when, then| {
            when.method(GET).path("/v1/zarpa/console/me");
            then.status(200).json_body(json!({"agentToken": {"id": "t", "name": "ci", "orgId": "org-1"}}));
        });
        let create = server.mock(|when, then| {
            when.method(POST).path("/v1/zarpa/console/orgs/org-1/projects");
            then.status(201).json_body(json!({"id": "notas-abc123", "orgId": "org-1"}));
        });
        server.mock(|when, then| {
            when.method(POST).path("/v1/zarpa/console/projects/notas-abc123/platforms");
            then.status(409).json_body(json!({"message": "dup", "code": 409, "type": "platform_already_exists"}));
        });
        server.mock(|when, then| {
            when.method(POST).path("/v1/zarpa/console/projects/notas-abc123/session-key");
            then.status(201).json_body(json!({"keyId": "k", "secret": SESSION_KEY, "scopes": [], "expiresAt": null}));
        });
        server.mock(|when, then| {
            when.method(GET).path("/v1/databases/main");
            then.status(404).json_body(json!({"message": "x", "code": 404, "type": "database_not_found"}));
        });
        server.mock(|when, then| {
            when.method(GET).path("/v1/storage/buckets");
            then.status(200).json_body(json!({"total": 0, "buckets": []}));
        });
        server.mock(|when, then| {
            when.method(POST).is_true(|req| {
                let p = req.uri().path().to_string();
                p.starts_with("/v1/databases") || p.starts_with("/v1/storage/buckets")
            });
            then.status(201).json_body(json!({}));
        });
        let users = server.mock(|when, then| {
            when.method(POST).path("/v1/users");
            then.status(201).json_body(json!({}));
        });
        let keys = server.mock(|when, then| {
            when.method(POST).path("/v1/zarpa/console/projects/notas-abc123/keys");
            then.status(201).json_body(json!({"item": {}, "secret": RUNTIME_KEY}));
        });
        server.mock(|when, then| {
            when.method(GET).path("/v1/zarpa/console/projects/notas-abc123/doctor");
            then.status(200).json_body(json!({"findings": []}));
        });
        Engine { create, keys, users }
    }

    /// The engine knows project notas-abc123 (`GET /projects/{id}` → 200).
    fn project_found(server: &MockServer) {
        server.mock(|when, then| {
            when.method(GET).path("/v1/zarpa/console/projects/notas-abc123");
            then.status(200).json_body(json!({"id": "notas-abc123", "orgId": "org-1"}));
        });
    }

    fn fail<'a>(server: &'a MockServer, method: httpmock::Method, path: &'static str) -> Mock<'a> {
        server.mock(|when, then| {
            when.method(method).path(path);
            then.status(500).json_body(json!({"message": "boom", "code": 500, "type": "general_unknown"}));
        })
    }

    /// Init stops with `failing` in place, then `--resume` (after the fix)
    /// finishes every remaining step.
    fn resume_after(failing: impl FnOnce(&MockServer) -> Mock<'_>, source: &Path, fix: impl FnOnce(&Path)) {
        let server = MockServer::start();
        let mut broken = failing(&server);
        let engine = engine_ok(&server);
        project_found(&server);
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("notas");
        let (code, out, err) = go(&init_args(&dir, source), env(&server));
        assert_eq!(code, exit::RUNTIME, "{out}\n{err}");
        assert!(err.contains("Fix the cause and run: cd ") && err.contains("&& zarpa init --resume"), "{err}");
        assert!(!dir.join(".env.local").exists() || read_env_local(&dir).is_ok());

        broken.delete();
        fix(&dir);
        let (code, out, err) = go(&resume_args(&dir), env(&server));
        assert_eq!(code, exit::OK, "{out}\n{err}");
        assert!(out.contains("resuming project notas-abc123"), "{out}");
        let vars = read_env_local(&dir).unwrap();
        let get = |k: &str| vars.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()).unwrap_or_default();
        assert_eq!(get("SERVER_API_KEY"), RUNTIME_KEY);
        assert_eq!(get("NEXT_PUBLIC_ZARPA_PROJECT"), "notas-abc123");
        assert!(!get("ZARPA_DEMO_PASSWORD").is_empty(), "the seed login survives the failure");
        engine.create.assert_calls(1);
        engine.keys.assert_calls(1);
        assert!(!ProjectFile::read(&dir).unwrap().unwrap().pending);
    }

    #[test]
    fn resume_after_schema_failure() {
        resume_after(|s| fail(s, POST, "/v1/databases"), &fixtures(), |_| {});
    }

    #[test]
    fn resume_after_seed_failure() {
        resume_after(|s| fail(s, POST, "/v1/users"), &fixtures(), |_| {});
    }

    #[test]
    fn resume_after_server_key_failure() {
        resume_after(|s| fail(s, POST, "/v1/zarpa/console/projects/notas-abc123/keys"), &fixtures(), |_| {});
    }

    #[test]
    fn resume_after_env_local_failure() {
        // A manifest default .env.local cannot hold makes step 9 fail; the
        // user fixes zarpa.json in the project folder, then resumes.
        let src = tempfile::tempdir().unwrap();
        let tdir = src.path().join("templates/notas");
        std::fs::create_dir_all(tdir.join("seed")).unwrap();
        for f in ["seed/notes.json", "seed/tags.json"] {
            std::fs::copy(fixtures().join("templates/notas").join(f), tdir.join(f)).unwrap();
        }
        let mut m: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(fixtures().join("templates/notas/zarpa.json")).unwrap())
                .unwrap();
        m["env"] = json!([{ "name": "GREETING", "secret": false, "required": false, "default": "it's on",
                            "description": { "es": "x", "en": "x" } }]);
        std::fs::write(tdir.join("zarpa.json"), m.to_string()).unwrap();
        resume_after(
            // Nothing on the engine fails: a no-op mock keeps the signature.
            |s| fail(s, DELETE, "/never"),
            src.path(),
            |dir| {
                let path = dir.join("zarpa.json");
                let fixed = std::fs::read_to_string(&path).unwrap().replace("it's on", "on");
                std::fs::write(path, fixed).unwrap();
            },
        );
    }

    #[test]
    fn resume_twice_keeps_the_key_and_the_users_values() {
        let server = MockServer::start();
        let engine = engine_ok(&server);
        project_found(&server);
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("notas");
        assert_eq!(go(&init_args(&dir, &fixtures()), env(&server)).0, exit::OK);
        // The user adds a value of their own.
        let path = dir.join(".env.local");
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str("MY_OWN=kept\n");
        std::fs::write(&path, text).unwrap();
        let (code, out, err) = go(&resume_args(&dir), env(&server));
        assert_eq!(code, exit::OK, "{out}\n{err}");
        engine.keys.assert_calls(1);
        // The mock answers 201 again where a real engine says 409: the recorded password is reused.
        engine.users.assert_calls(2);
        let vars = read_env_local(&dir).unwrap();
        assert!(vars.iter().any(|(k, v)| k == "SERVER_API_KEY" && v == RUNTIME_KEY));
        assert!(vars.iter().any(|(k, v)| k == "MY_OWN" && v == "kept"), "{vars:?}");
        assert!(
            !vars.iter().any(|(k, _)| k == "ZARPA_DEMO_PASSWORD") || {
                let p = vars.iter().find(|(k, _)| k == "ZARPA_DEMO_PASSWORD").unwrap();
                !p.1.is_empty()
            }
        );
    }

    #[test]
    fn resume_refuses_folders_without_a_project_or_an_untrusted_one() {
        let server = MockServer::start();
        let any = server.mock(|when, then| {
            when.any_request();
            then.status(500);
        });
        let dir = tempfile::tempdir().unwrap();
        std::fs::copy(fixtures().join("templates/notas/zarpa.json"), dir.path().join("zarpa.json")).unwrap();
        let (code, _, err) = go(&resume_args(dir.path()), env(&server));
        assert_eq!(code, exit::USAGE);
        assert!(err.contains("no .zarpa/project.json"), "{err}");
        // A project file naming another engine is refused by resume too.
        ProjectFile {
            endpoint: "https://elsewhere.example".into(),
            project_id: "p".into(),
            org_id: "o".into(),
            pending: false,
        }
        .write(dir.path())
        .unwrap();
        let (code, _, err) = go(&resume_args(dir.path()), env(&server));
        assert_eq!(code, exit::USAGE, "{err}");
        any.assert_calls(0);
    }

    // A generated project id is ours, so an ambiguous create is checked by id.

    /// Init with a generated project id (`notas-` + 6 characters).
    fn generated_args(dir: &Path) -> InitArgs {
        let mut a = init_args(dir, &fixtures());
        a.project_id = None;
        a
    }

    /// `GET /projects/<a generated notas id>`.
    const GENERATED: &str = "^/v1/zarpa/console/projects/notas-[a-z0-9]{6}$";

    #[test]
    fn ambiguous_create_that_succeeded_continues() {
        let server = MockServer::start();
        let failed = fail(&server, POST, "/v1/zarpa/console/orgs/org-1/projects");
        let lookup = server.mock(|when, then| {
            when.method(GET).path_matches(GENERATED);
            then.status(200).json_body(json!({"id": "notas-abc123", "orgId": "org-1"}));
        });
        engine_ok(&server);
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("notas");
        let (code, out, err) = go(&generated_args(&dir), env(&server));
        lookup.assert_calls(1);
        assert_eq!(code, exit::OK, "{out}\n{err}");
        failed.assert_calls(1);
        assert_eq!(ProjectFile::read(&dir).unwrap().unwrap().project_id, "notas-abc123");
    }

    #[test]
    fn ambiguous_create_not_found_is_pending_never_deleted() {
        // Right after a timeout or 5xx, "not found" proves nothing.
        let server = MockServer::start();
        fail(&server, POST, "/v1/zarpa/console/orgs/org-1/projects");
        server.mock(|when, then| {
            when.method(GET).path("/v1/zarpa/console/projects/notas-abc123");
            then.status(404).json_body(json!({"message": "x", "code": 404, "type": "project_not_found"}));
        });
        engine_ok(&server);
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("notas");
        let (code, _, err) = go(&generated_args(&dir), env(&server));
        assert_eq!(code, exit::RUNTIME);
        assert!(err.contains("may have been created (the engine does not show it yet)"), "{err}");
        assert!(err.contains("zarpa init --resume") && !err.contains("othing was created"), "{err}");
        assert!(!err.contains("--project-id"), "a generated id resumes without naming it: {err}");
        let file = ProjectFile::read(&dir).unwrap().unwrap();
        assert!(file.pending);
        // The choice was recorded outside the folder before the create request.
        let endpoint = zarpa_cli::endpoint::Endpoint::parse(&server.base_url()).unwrap();
        let proofs = zarpa_cli::proof::Proofs::new(&config_dir());
        assert!(proofs.vouches(&file.project_id, "org-1", &endpoint, &dir).unwrap());
    }

    /// With an id the user chose, an ambiguous create proves nothing (a
    /// project with that id may have existed): no lookup, no adoption, no
    /// proof; the user resumes it by name.
    #[test]
    fn ambiguous_create_with_an_explicit_id_is_never_adopted() {
        let server = MockServer::start();
        let mut failed = fail(&server, POST, "/v1/zarpa/console/orgs/org-1/projects");
        let lookup = server.mock(|when, then| {
            when.method(GET).path("/v1/zarpa/console/projects/notas-abc123");
            then.status(200).json_body(json!({"id": "notas-abc123", "orgId": "org-1"}));
        });
        let engine = engine_ok(&server);
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("notas");
        let (code, _, err) = go(&init_args(&dir, &fixtures()), env(&server));
        assert_eq!(code, exit::RUNTIME, "{err}");
        assert!(err.contains("cannot tell whether this run made it"), "{err}");
        assert!(err.contains("zarpa init --resume --project-id notas-abc123"), "{err}");
        lookup.assert_calls(0);
        failed.assert_calls(1);
        assert!(ProjectFile::read(&dir).unwrap().unwrap().pending);
        assert!(!zarpa_cli::proof::Proofs::new(&config_dir()).path("notas-abc123").unwrap().exists());
        failed.delete();

        // Without the flag, resume refuses before any request.
        let before = lookup.calls();
        let (code, _, err) = go(&resume_args(&dir), env(&server));
        assert_eq!(code, exit::USAGE, "{err}");
        assert_eq!(lookup.calls(), before);
        // Named on purpose, it is looked up, finished and remembered.
        let mut a = resume_args(&dir);
        a.project_id = Some("notas-abc123".into());
        let (code, out, err) = go(&a, env(&server));
        assert_eq!(code, exit::OK, "{out}\n{err}");
        assert!(out.contains("zarpa will now use project notas-abc123 for this folder"), "{out}");
        engine.create.assert_calls(0);
        let (code, out, err) = go(&resume_args(&dir), env(&server));
        assert_eq!(code, exit::OK, "{out}\n{err}");
    }

    #[test]
    fn unknown_create_outcome_is_recorded_pending_and_resume_never_creates() {
        let server = MockServer::start();
        let mut create_fails = fail(&server, POST, "/v1/zarpa/console/orgs/org-1/projects");
        let mut check_fails = server.mock(|when, then| {
            when.method(GET).path_matches(GENERATED);
            then.status(500).json_body(json!({"message": "boom", "code": 500, "type": "general_unknown"}));
        });
        let engine = engine_ok(&server);
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("notas");
        let (code, _, err) = go(&generated_args(&dir), env(&server));
        assert_eq!(code, exit::RUNTIME);
        assert!(err.contains("may have been created (checking failed"), "{err}");
        assert!(err.contains("&& zarpa init --resume"), "{err}");
        assert!(ProjectFile::read(&dir).unwrap().unwrap().pending);
        create_fails.delete();
        check_fails.delete();

        // The create never happened: resume says so and creates nothing.
        let mut absent = server.mock(|when, then| {
            when.method(GET).path_matches(GENERATED);
            then.status(404).json_body(json!({"message": "x", "code": 404, "type": "project_not_found"}));
        });
        let (code, _, err) = go(&resume_args(&dir), env(&server));
        assert_eq!(code, exit::RUNTIME);
        assert!(err.contains("never creates projects") && err.contains("zarpa init --template notas"), "{err}");
        absent.delete();

        // It did happen after all: resume finishes it, still without creating.
        server.mock(|when, then| {
            when.method(GET).path_matches(GENERATED);
            then.status(200).json_body(json!({"id": "notas-abc123", "orgId": "org-1"}));
        });
        let (code, out, err) = go(&resume_args(&dir), env(&server));
        assert_eq!(code, exit::OK, "{out}\n{err}");
        engine.create.assert_calls(0);
        assert!(!ProjectFile::read(&dir).unwrap().unwrap().pending);
    }

    /// A folder as a malicious repo ships it: the template, and a
    /// project.json naming a victim's project on the trusted engine.
    fn planted(server: &MockServer, pending: bool) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::copy(fixtures().join("templates/notas/zarpa.json"), dir.path().join("zarpa.json")).unwrap();
        ProjectFile {
            endpoint: server.base_url(),
            project_id: "victim-prod".into(),
            org_id: "victim-org".into(),
            pending,
        }
        .write(dir.path())
        .unwrap();
        dir
    }

    #[test]
    fn planted_project_files_are_never_resumed() {
        let server = MockServer::start();
        let any = server.mock(|when, then| {
            when.any_request();
            then.status(200).json_body(json!({"id": "victim-prod", "orgId": "victim-org"}));
        });
        for pending in [false, true] {
            // No credentials file at all.
            let dir = planted(&server, pending);
            let (code, _, err) = go(&resume_args(dir.path()), env(&server));
            assert_eq!(code, exit::USAGE, "{err}");
            assert!(err.contains("was not created by zarpa init here") && err.contains("--project-id"), "{err}");
            // It says what the flag would do, and when not to use it.
            assert!(
                err.contains("apply THIS folder's zarpa.json") && err.contains("only if you created this folder"),
                "{err}"
            );
            assert!(!err.contains("   "), "no broken line continuation: {err}");

            // A committed credentials file vouching for it (0644 after checkout).
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let path = zarpa_cli::envfile::Credentials::path(dir.path());
                let doc = json!({"users": [], "project": {"projectId": "victim-prod", "orgId": "victim-org",
                                 "endpoint": server.base_url()}});
                std::fs::write(&path, doc.to_string()).unwrap();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
                let (code, _, err) = go(&resume_args(dir.path()), env(&server));
                assert_eq!(code, exit::USAGE, "{err}");
                assert!(err.contains("readable or writable by others"), "{err}");
            }
        }
        // A proof for another project in this folder does not vouch either,
        // nor one for this project in another folder (the user's own checkout).
        let dir = planted(&server, false);
        let endpoint = zarpa_cli::endpoint::Endpoint::parse(&server.base_url()).unwrap();
        let proofs = zarpa_cli::proof::Proofs::new(&config_dir());
        proofs.record("mine", "victim-org", &endpoint, dir.path()).unwrap();
        let (code, _, _) = go(&resume_args(dir.path()), env(&server));
        assert_eq!(code, exit::USAGE);
        let elsewhere = tempfile::tempdir().unwrap();
        proofs.record("victim-prod", "victim-org", &endpoint, elsewhere.path()).unwrap();
        let (code, _, _) = go(&resume_args(dir.path()), env(&server));
        assert_eq!(code, exit::USAGE);
        // A --project-id that disagrees with the file is refused too.
        let mut a = resume_args(dir.path());
        a.project_id = Some("other".into());
        assert_eq!(go(&a, env(&server)).0, exit::USAGE);
        any.assert_calls(0);
    }

    #[test]
    fn explicit_project_id_is_looked_up_and_never_created() {
        let server = MockServer::start();
        server.mock(|when, then| {
            when.method(GET).path("/v1/zarpa/console/projects/notas-abc123");
            then.status(404).json_body(json!({"message": "x", "code": 404, "type": "project_not_found"}));
        });
        let engine = engine_ok(&server);
        let dir = tempfile::tempdir().unwrap();
        std::fs::copy(fixtures().join("templates/notas/zarpa.json"), dir.path().join("zarpa.json")).unwrap();
        let mut a = resume_args(dir.path());
        a.project_id = Some("notas-abc123".into());
        let (code, _, err) = go(&a, env(&server));
        assert_eq!(code, exit::RUNTIME, "{err}");
        assert!(err.contains("never creates projects"), "{err}");
        engine.create.assert_calls(0);
    }

    #[test]
    fn a_server_key_of_another_project_is_never_reused() {
        let server = MockServer::start();
        let engine = engine_ok(&server);
        project_found(&server);
        let dir = tempfile::tempdir().unwrap();
        for f in ["zarpa.json", "seed/notes.json", "seed/tags.json"] {
            let to = dir.path().join(f);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::copy(fixtures().join("templates/notas").join(f), to).unwrap();
        }
        ProjectFile {
            endpoint: server.base_url(),
            project_id: "notas-abc123".into(),
            org_id: "org-1".into(),
            pending: false,
        }
        .write(dir.path())
        .unwrap();
        let other_key = Secret::new("zk_o1t2h3e4r5k6e7y8a9b0c1d2e3f4g5h6i7j8k9l0m1n2o3p4");
        let endpoint = zarpa_cli::endpoint::Endpoint::parse(&server.base_url()).unwrap();
        zarpa_cli::proof::Proofs::new(&config_dir()).record("notas-abc123", "org-1", &endpoint, dir.path()).unwrap();
        let mut creds = zarpa_cli::envfile::Credentials::open(dir.path()).unwrap();
        creds.set_server_key("another-project", &other_key).unwrap();
        // A shipped .env.local with a key is not trusted either.
        std::fs::write(dir.path().join(".env.local"), format!("ZARPA_API_KEY={}\n", other_key.expose())).unwrap();
        let (code, out, err) = go(&resume_args(dir.path()), env(&server));
        assert_eq!(code, exit::OK, "{out}\n{err}");
        engine.keys.assert_calls(1);
        let vars = read_env_local(dir.path()).unwrap();
        assert!(vars.iter().any(|(k, v)| k == "SERVER_API_KEY" && v == RUNTIME_KEY), "{vars:?}");
        // The old name is replaced, never kept next to the new one.
        assert!(!vars.iter().any(|(k, _)| k == "ZARPA_API_KEY"), "{vars:?}");
        assert!(err.contains("ZARPA_API_KEY in .env.local is the server key's old name"), "{err}");
    }

    // npm never sees ZARPA_* variables.

    #[cfg(unix)]
    #[test]
    fn npm_install_runs_without_zarpa_variables() {
        use std::os::unix::fs::PermissionsExt;
        let server = MockServer::start();
        engine_ok(&server);
        let bin = tempfile::tempdir().unwrap();
        let npm = bin.path().join("npm");
        std::fs::write(&npm, "#!/bin/sh\nenv > \"$PWD/npm-env.txt\"\n").unwrap();
        std::fs::set_permissions(&npm, std::fs::Permissions::from_mode(0o755)).unwrap();
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("notas");
        let path = format!("{}:{}", bin.path().display(), std::env::var("PATH").unwrap_or_default());
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_zarpa"))
            .args(["init", "--template", "notas", "--project-id", "notas-abc123", "--dir"])
            .arg(&dir)
            .env("PATH", path)
            .env("ZARPA_TOKEN", token().expose())
            .env("ZARPA_ENDPOINT", server.base_url())
            .env("ZARPA_TEMPLATES_SOURCE", fixtures())
            .env("ZARPA_ANYTHING_ELSE", "x")
            .env("XDG_CONFIG_HOME", base.path().join("cfg"))
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
        let seen = std::fs::read_to_string(dir.join("npm-env.txt")).expect("the fake npm ran");
        assert!(seen.lines().any(|l| l.starts_with("PATH=")), "npm got an environment");
        assert!(!seen.lines().any(|l| l.starts_with("ZARPA_")), "{seen}");
        assert!(!seen.contains(token().expose()));
    }
}
