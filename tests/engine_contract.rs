//! The CLI against the engine's real console answers: bodies in
//! `tests/fixtures/engine/` are copied from the engine's device and
//! token-self routes and the shapes its own tests assert.
use httpmock::prelude::*;
use httpmock::{Mock, MockServer};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;
use zarpa_cli::auth::device::{Intent, Request};
use zarpa_cli::auth::store::{self, Store};
use zarpa_cli::auth::{self, Meta, Revoked, StoreKind};
use zarpa_cli::commands::CliEnv;
use zarpa_cli::commands::login::{self, LoginArgs};
use zarpa_cli::commands::whoami::{self, WhoamiArgs};
use zarpa_cli::endpoint::Endpoint;
use zarpa_cli::exit;
use zarpa_cli::http::{Http, Secret};

fn fixture(name: &str) -> Value {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/engine").join(name);
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

/// Replies with a fixture's body and the status its `code` (errors) says.
fn reply<'a>(server: &'a MockServer, method: Method, path: &str, name: &str) -> Mock<'a> {
    let body = fixture(name);
    let status = body.get("code").and_then(Value::as_u64).map_or(200, |c| u16::try_from(c).unwrap());
    server.mock(|when, then| {
        when.method(method).path(format!("/v1/zarpa/console{path}"));
        then.status(status).json_body(body);
    })
}

fn no_sleep(_: Duration) {}

fn env_of(home: &Path) -> CliEnv {
    let h = home.display().to_string();
    CliEnv::from_vars(&move |k: &str| (k == "XDG_CONFIG_HOME").then(|| h.clone()), &mut Vec::new())
}

fn args(server: &MockServer) -> LoginArgs {
    LoginArgs {
        endpoint: Some(server.base_url()),
        no_browser: true,
        store: Some("file".into()),
        sleep: no_sleep,
        ..LoginArgs::default()
    }
}

fn run_login(server: &MockServer, home: &Path) -> (i32, String, String) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = login::run(&args(server), env_of(home), &mut out, &mut err);
    (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
}

#[test]
fn device_code_request_uses_only_the_engines_fields() {
    let allowed: Vec<String> = serde_json::from_value(fixture("device_code_request_keys.json")).unwrap();
    let req = Request {
        new_project: Some("shop".into()),
        folder: Some("shop".into()),
        intent: Intent::Link,
        project_ids: vec!["p1".into()],
        ..Request::default()
    };
    let body = req.body("ana-laptop");
    for k in body.as_object().unwrap().keys() {
        assert!(allowed.contains(k), "the engine does not read {k}");
    }
    assert_eq!(body["client"], "zarpa-cli");
    assert_eq!(body["clientVersion"], env!("CARGO_PKG_VERSION"));
    assert_eq!(body["clientHost"], "ana-laptop");
    assert_eq!(body["newProject"], json!({"name": "shop"}));
    assert_eq!(body["intent"], "link");
    // The engine's default scopes are the CLI's default too.
    assert_eq!(Request::default().body("h")["scopes"], json!(["read", "write", "doctor", "deploy"]));
}

#[test]
fn login_against_engine_answers() {
    let server = MockServer::start();
    let start = server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/device/code").json_body_includes(format!(
            r#"{{"client": "zarpa-cli", "clientVersion": "{}"}}"#,
            env!("CARGO_PKG_VERSION")
        ));
        then.status(200).json_body(fixture("device_code_200.json"));
    });
    let code = fixture("device_code_200.json")["device_code"].as_str().unwrap().to_string();
    let token = server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/device/token").json_body(json!({"device_code": code}));
        then.status(200).json_body(fixture("device_token_200.json"));
    });
    let home = tempfile::tempdir().unwrap();
    let (rc, out, err) = run_login(&server, home.path());
    assert_eq!(rc, exit::OK, "{out}\n{err}");
    start.assert();
    token.assert();
    assert!(err.contains("BCDF-GHJK") && err.contains("https://console.zarpa.test/console/device"), "{err}");
    assert!(!out.contains("zat_") && !err.contains("zat_") && !err.contains(&code));
    let (t, m) =
        store::get(&home.path().join("zarpa"), &Endpoint::parse(&server.base_url()).unwrap()).unwrap().unwrap();
    let want = fixture("device_token_200.json");
    assert_eq!(t.expose(), want["token"]);
    assert_eq!(m.token_id, want["tokenId"]);
    assert_eq!(m.org_name.as_deref(), Some("Ana's shop"));
    assert_eq!(m.project_ids, vec!["shop".to_string()]);
    assert_eq!(m.expires_at, want["expiresAt"]);
}

#[test]
fn poll_error_types_from_the_engine() {
    for (name, rc, needle) in [
        ("device_token_400_expired.json", exit::RUNTIME, "expired"),
        ("device_token_403_denied.json", exit::RUNTIME, "denied"),
    ] {
        let server = MockServer::start();
        reply(&server, POST, "/device/code", "device_code_200.json");
        reply(&server, POST, "/device/token", name);
        let home = tempfile::tempdir().unwrap();
        let (code, _, err) = run_login(&server, home.path());
        assert_eq!(code, rc, "{name}");
        assert!(err.contains(needle) && err.contains("Fix:"), "{name}: {err}");
    }
    // Pending and slow_down keep polling (slow_down waits 5 s more).
    let server = MockServer::start();
    reply(&server, POST, "/device/code", "device_code_200.json");
    reply(&server, POST, "/device/token", "device_token_400_pending.json");
    let home = tempfile::tempdir().unwrap();
    let (code, _, err) = run_login(&server, home.path());
    assert_eq!(code, exit::RUNTIME);
    assert!(err.contains("expired"), "never approved within expires_in: {err}");
    let slow = MockServer::start();
    reply(&slow, POST, "/device/code", "device_code_200.json");
    let m = reply(&slow, POST, "/device/token", "device_token_400_slow_down.json");
    let home = tempfile::tempdir().unwrap();
    assert_eq!(run_login(&slow, home.path()).0, exit::RUNTIME);
    // 600 s at 5, 10, 15, ... s between polls: far fewer polls than at 5 s.
    assert!(m.calls() < 20, "{}", m.calls());
}

#[test]
fn engine_without_device_login_says_what_to_do() {
    let server = MockServer::start();
    reply(&server, POST, "/device/code", "device_code_403_service_disabled.json");
    let home = tempfile::tempdir().unwrap();
    let (code, _, err) = run_login(&server, home.path());
    assert_eq!(code, exit::RUNTIME);
    assert!(err.contains("ZARPA_TOKEN") && err.contains("not available"), "{err}");
}

fn save(server: &MockServer, home: &Path, token: &str) {
    let meta = Meta {
        org_id: "org_ana".into(),
        org_name: None,
        token_id: "agt_6f1c2b9e0d4a".into(),
        expires_at: "2099-01-01T00:00:00Z".into(),
        scopes: vec!["read".into()],
        project_ids: vec![],
        store: StoreKind::File,
    };
    Store::detect(&home.join("zarpa"), Some("file"))
        .unwrap()
        .put(&Endpoint::parse(&server.base_url()).unwrap(), &Secret::new(token), meta)
        .unwrap();
}

#[test]
fn token_self_shapes_and_statuses() {
    let token = fixture("device_token_200.json")["token"].as_str().unwrap().to_string();
    let server = MockServer::start();
    let endpoint = Endpoint::parse(&server.base_url()).unwrap();
    let mut me = reply(&server, GET, "/agent-tokens/self", "agent_tokens_self_200.json");
    let info = auth::whoami(&Http::new(), &endpoint, &Secret::new(token.clone())).unwrap();
    assert_eq!(
        (info.id.as_str(), info.org_name.as_deref(), info.owner.as_deref()),
        ("agt_6f1c2b9e0d4a", Some("Ana's shop"), Some("Ana"))
    );
    assert_eq!((info.role.as_deref(), info.source.as_deref()), (Some("developer"), Some("device")));
    let home = tempfile::tempdir().unwrap();
    save(&server, home.path(), &token);
    let (mut o, mut e) = (Vec::new(), Vec::new());
    let a = WhoamiArgs { endpoint: Some(server.base_url()), offline: false, json: false };
    assert_eq!(whoami::run(&a, env_of(home.path()), &mut o, &mut e), exit::OK);
    let o = String::from_utf8(o).unwrap();
    assert!(o.contains("acting as Ana (developer)"), "{o}");
    me.delete();

    reply(&server, GET, "/agent-tokens/self", "agent_tokens_self_401_revoked.json");
    let (mut o, mut e) = (Vec::new(), Vec::new());
    assert_eq!(whoami::run(&a, env_of(home.path()), &mut o, &mut e), exit::RUNTIME);
    assert!(String::from_utf8(e).unwrap().contains("zarpa login"));

    // DELETE: 204 revokes; 401 means it was already invalid; 404 (no
    // such route for this caller) is an error.
    for (status, want) in [(204, Some(Revoked::Now)), (401, Some(Revoked::AlreadyInvalid)), (404, None)] {
        let s = MockServer::start();
        let body = match status {
            401 => fixture("agent_tokens_self_401_revoked.json"),
            404 => fixture("agent_tokens_self_404_session.json"),
            _ => Value::Null,
        };
        s.mock(|when, then| {
            when.method(DELETE)
                .path("/v1/zarpa/console/agent-tokens/self")
                .header("authorization", format!("Bearer {token}"));
            let t = then.status(status);
            if !body.is_null() {
                t.json_body(body);
            }
        });
        let got =
            auth::revoke_self(&Http::new(), &Endpoint::parse(&s.base_url()).unwrap(), &Secret::new(token.clone()));
        assert_eq!(got.ok(), want, "{status}");
    }
}

#[test]
fn login_asks_narrow_by_default_and_all_projects_only_explicitly() {
    let narrow = Request::default().body("h");
    assert!(narrow.get("allProjects").is_none());
    assert_eq!(narrow["projectIds"], json!([]));
    let all = Request { all_projects: true, ..Request::default() };
    assert_eq!(all.body("h")["allProjects"], true);
    assert!(Request { project_ids: vec!["p".into()], ..all.clone() }.check().is_err());
    assert!(Request { new_project: Some("x".into()), ..all }.check().is_err());

    // A folder linked to a project (with the user's proof): the login asks
    // for that project only.
    let server = MockServer::start();
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let endpoint = Endpoint::parse(&server.base_url()).unwrap();
    zarpa_cli::envfile::ProjectFile {
        endpoint: endpoint.base().into(),
        project_id: "shop".into(),
        org_id: "org_ana".into(),
        pending: false,
    }
    .write(folder.path())
    .unwrap();
    zarpa_cli::proof::Proofs::new(&home.path().join("zarpa"))
        .record("shop", "org_ana", &endpoint, folder.path())
        .unwrap();
    let start = server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/device/code").json_body_includes(r#"{"projectIds": ["shop"]}"#);
        then.status(200).json_body(fixture("device_code_200.json"));
    });
    reply(&server, POST, "/device/token", "device_token_200.json");
    let a = LoginArgs { dir: folder.path().to_path_buf(), ..args(&server) };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    assert_eq!(login::run(&a, env_of(home.path()), &mut out, &mut err), exit::OK, "{}", String::from_utf8_lossy(&err));
    start.assert();
    // --all-projects sends the explicit flag.
    let s2 = MockServer::start();
    let all_mock = s2.mock(|when, then| {
        when.method(POST)
            .path("/v1/zarpa/console/device/code")
            .json_body_includes(r#"{"allProjects": true, "projectIds": []}"#);
        then.status(200).json_body(fixture("device_code_200.json"));
    });
    reply(&s2, POST, "/device/token", "device_token_200.json");
    let home2 = tempfile::tempdir().unwrap();
    let a = LoginArgs { all_projects: true, dir: folder.path().to_path_buf(), ..args(&s2) };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    assert_eq!(login::run(&a, env_of(home2.path()), &mut out, &mut err), exit::OK);
    all_mock.assert();
}
