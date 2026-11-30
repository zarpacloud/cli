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
    let doc = json!({"$id": "d1", "$permissions": ["read(\"any\")"], "$createdAt": "x", "slug": "a"});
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
    let u = SeedUser { id: "demo".into(), name: "Demo".into(), email: "demo@example.com".into() };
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
    let u = SeedUser { id: "demo".into(), name: "Demo".into(), email: "demo@example.com".into() };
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
