//! `zarpa login`, `logout` and `whoami` against a mock engine (the device
//! routes of the console API). Every test forces the file store.
use httpmock::prelude::*;
use httpmock::{Mock, MockServer};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::io::Cursor;
use std::path::Path;
use std::time::Duration;
use zarpa_cli::auth::store::{self, Store};
use zarpa_cli::auth::{Meta, StoreKind};
use zarpa_cli::commands::login::{self, LoginArgs};
use zarpa_cli::commands::logout::{self, LogoutArgs};
use zarpa_cli::commands::whoami::{self, WhoamiArgs};
use zarpa_cli::commands::{CliEnv, doctor, mcp};
use zarpa_cli::endpoint::Endpoint;
use zarpa_cli::envfile::{ProjectFile, UserConfig};
use zarpa_cli::exit;
use zarpa_cli::http::Secret;

const DEVICE_CODE: &str = "dev-code-SECRET-1234567890";
const USER_CODE: &str = "BCDF-GHJK";

fn new_token() -> String {
    format!("zat_{}", "n1".repeat(24))
}

fn old_token() -> String {
    format!("zat_{}", "o2".repeat(24))
}

fn in_days(days: i64) -> String {
    let at = time::OffsetDateTime::now_utc() + time::Duration::days(days);
    at.format(&time::format_description::well_known::Rfc3339).unwrap()
}

/// What a test does on the n-th sleep.
type SleepHook = Box<dyn FnMut(u32)>;

thread_local! {
    /// What the next sleeps do (the login's poll waits), and what they were asked.
    static ON_SLEEP: RefCell<Option<SleepHook>> = RefCell::new(None);
    static SLEPT: RefCell<Vec<Duration>> = const { RefCell::new(Vec::new()) };
}

/// The login's sleep: records the wait, runs the test's hook with the
/// number of the sleep (1, 2, ...), returns at once.
fn fake_sleep(d: Duration) {
    let n = SLEPT.with(|s| {
        s.borrow_mut().push(d);
        s.borrow().len()
    });
    ON_SLEEP.with(|h| {
        if let Some(f) = h.borrow_mut().as_mut() {
            f(u32::try_from(n).unwrap());
        }
    });
}

fn on_sleep(f: impl FnMut(u32) + 'static) {
    SLEPT.with(|s| s.borrow_mut().clear());
    ON_SLEEP.with(|h| *h.borrow_mut() = Some(Box::new(f)));
}

fn slept() -> Vec<Duration> {
    SLEPT.with(|s| s.borrow().clone())
}

/// A mock engine that lives as long as the test process (the sleep hook
/// swaps its mocks).
fn server() -> &'static MockServer {
    Box::leak(Box::new(MockServer::start()))
}

fn start_mock(server: &MockServer, expires_in: u64, interval: u64) -> Mock<'_> {
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/device/code").json_body_includes(r#"{"client": "zarpa-cli"}"#);
        then.status(200).json_body(json!({
            "device_code": DEVICE_CODE,
            "user_code": USER_CODE,
            "verification_uri": format!("{}/console/device", server.base_url()),
            "verification_uri_complete": format!("{}/console/device?code={USER_CODE}", server.base_url()),
            "expires_in": expires_in,
            "interval": interval,
        }));
    })
}

fn poll_error<'a>(server: &'a MockServer, status: u16, kind: &str) -> Mock<'a> {
    server.mock(|when, then| {
        when.method(POST)
            .path("/v1/zarpa/console/device/token")
            .json_body_includes(format!(r#"{{"device_code": "{DEVICE_CODE}"}}"#));
        then.status(status).json_body(json!({"message": "not yet", "code": status, "type": kind, "version": "1"}));
    })
}

fn granted_body(token: &str) -> Value {
    json!({
        "token": token,
        "tokenId": "tok-new",
        "expiresAt": in_days(30),
        "org": {"id": "acme", "name": "Acme"},
        "scopes": ["read", "write", "doctor", "deploy"],
        "projectIds": ["shop"],
    })
}

fn poll_success(server: &MockServer) -> Mock<'_> {
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/device/token");
        then.status(200).json_body(granted_body(&new_token()));
    })
}

/// The environment of one run: config folder `<home>/zarpa`, no
/// `ZARPA_TOKEN`, no `ZARPA_ENDPOINT`.
fn env_of(home: &Path, extra: &[(&str, String)]) -> CliEnv {
    let extra: Vec<(String, String)> = extra.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
    let var = move |k: &str| {
        if k == "XDG_CONFIG_HOME" {
            return Some(home.display().to_string());
        }
        extra.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone())
    };
    CliEnv::from_vars(&var, &mut Vec::new())
}

fn args(server: &MockServer, json: bool) -> LoginArgs {
    LoginArgs {
        endpoint: Some(server.base_url()),
        no_browser: true,
        json,
        store: Some("file".into()),
        sleep: fake_sleep,
        ..LoginArgs::default()
    }
}

fn run_login(a: &LoginArgs, home: &Path) -> (i32, String, String) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = login::run(a, env_of(home, &[]), &mut out, &mut err);
    (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
}

fn config_dir(home: &Path) -> std::path::PathBuf {
    home.join("zarpa")
}

fn endpoint(server: &MockServer) -> Endpoint {
    Endpoint::parse(&server.base_url()).unwrap()
}

/// Nothing secret in what the CLI printed.
fn assert_no_secret(out: &str, err: &str) {
    for s in [out, err] {
        assert!(!s.contains("zat_"), "a token was printed: {s}");
        assert!(!s.contains(DEVICE_CODE), "the device code was printed: {s}");
    }
}

/// Pending twice, then approved.
fn pending_twice_then_success(server: &'static MockServer) {
    let mut pending = Some(poll_error(server, 400, "device_authorization_pending"));
    on_sleep(move |n| {
        if n == 3 {
            let mut p = pending.take().unwrap();
            assert_eq!(p.calls(), 2, "two pending polls before the approval");
            p.delete();
            poll_success(server);
        }
    });
}

#[test]
fn login_prints_code_and_uri_then_stores_token() {
    let server = server();
    let start = start_mock(server, 600, 5);
    pending_twice_then_success(server);
    let home = tempfile::tempdir().unwrap();
    let (code, out, err) = run_login(&args(server, false), home.path());
    assert_eq!(code, exit::OK, "{out}\n{err}");
    start.assert();
    assert!(err.contains(USER_CODE) && err.contains("/console/device"), "{err}");
    assert!(out.contains("Logged in to Acme (acme)") && out.contains("tok-new"), "{out}");
    assert_eq!(slept(), vec![Duration::from_secs(5); 3]);
    let (t, m) = store::get(&config_dir(home.path()), &endpoint(server)).unwrap().unwrap();
    assert_eq!(t.expose(), new_token());
    assert_eq!((m.org_id.as_str(), m.token_id.as_str(), m.store), ("acme", "tok-new", StoreKind::File));
    assert_eq!(m.project_ids, vec!["shop".to_string()]);
    assert_no_secret(&out, &err);
}

#[test]
fn slow_down_increases_interval() {
    let server = server();
    start_mock(server, 600, 5);
    let mut slow = Some(poll_error(server, 400, "device_slow_down"));
    on_sleep(move |n| {
        if n == 2 {
            slow.take().unwrap().delete();
            poll_success(server);
        }
    });
    let home = tempfile::tempdir().unwrap();
    let (code, out, err) = run_login(&args(server, false), home.path());
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert_eq!(slept(), vec![Duration::from_secs(5), Duration::from_secs(10)]);
}

#[test]
fn expired_and_denied_exit_with_fix() {
    for (status, kind, fix_id) in
        [(400, "device_code_expired", "device_code_expired"), (403, "device_access_denied", "device_access_denied")]
    {
        let server = server();
        start_mock(server, 600, 5);
        poll_error(server, status, kind);
        on_sleep(|_| {});
        let home = tempfile::tempdir().unwrap();
        let (code, out, err) = run_login(&args(server, false), home.path());
        assert_eq!(code, exit::RUNTIME, "{kind}");
        assert!(err.contains("Fix:") && err.contains("zarpa login"), "{err}");
        assert!(store::get(&config_dir(home.path()), &endpoint(server)).unwrap().is_none());

        let (code, out2, _) = run_login(&args(server, true), home.path());
        assert_eq!(code, exit::RUNTIME);
        let last: Value = serde_json::from_str(out2.lines().last().unwrap()).unwrap();
        assert_eq!(last["error"]["fix"]["id"], fix_id, "{last}");
        assert_eq!(last["error"]["fix"]["kind"], "relogin");
        assert_no_secret(&out, &err);
    }
    // Never approved within expires_in: expired without asking the engine again.
    let server = server();
    start_mock(server, 10, 5);
    let pending = poll_error(server, 400, "device_authorization_pending");
    on_sleep(|_| {});
    let home = tempfile::tempdir().unwrap();
    let (code, _, err) = run_login(&args(server, false), home.path());
    assert_eq!(code, exit::RUNTIME);
    assert!(err.contains("expired"), "{err}");
    assert_eq!(pending.calls(), 2);
}

#[test]
fn json_mode_prints_uri_first_and_result_last_without_token() {
    let server = server();
    start_mock(server, 600, 5);
    pending_twice_then_success(server);
    let home = tempfile::tempdir().unwrap();
    let (code, out, err) = run_login(&args(server, true), home.path());
    assert_eq!(code, exit::OK, "{out}\n{err}");
    let lines: Vec<Value> = out.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines.len(), 2, "{out}");
    assert_eq!(lines[0]["userCode"], USER_CODE);
    assert_eq!(lines[0]["expiresIn"], 600);
    assert!(lines[0]["verificationUri"].as_str().unwrap().ends_with("/console/device"));
    assert_eq!(lines[1]["ok"], true);
    assert_eq!(lines[1]["tokenId"], "tok-new");
    assert_eq!(lines[1]["store"], "file");
    assert!(lines[1].get("token").is_none());
    assert_no_secret(&out, &err);
}

#[test]
fn token_never_printed() {
    let server = server();
    start_mock(server, 600, 5);
    pending_twice_then_success(server);
    let home = tempfile::tempdir().unwrap();
    let (_, out, err) = run_login(&args(server, false), home.path());
    assert_no_secret(&out, &err);
    for (args, label) in [
        (WhoamiArgs { endpoint: Some(server.base_url()), offline: true, json: false }, "offline"),
        (WhoamiArgs { endpoint: Some(server.base_url()), offline: true, json: true }, "offline json"),
    ] {
        let (mut o, mut e) = (Vec::new(), Vec::new());
        assert_eq!(whoami::run(&args, env_of(home.path(), &[]), &mut o, &mut e), exit::OK, "{label}");
        assert_no_secret(&String::from_utf8(o).unwrap(), &String::from_utf8(e).unwrap());
    }
    // The config file holds the details, never the token.
    let config = std::fs::read_to_string(config_dir(home.path()).join("config.json")).unwrap();
    assert!(!config.contains("zat_"));
}

/// Saves `old_token()` as the login for `server`.
fn save_old_login(server: &MockServer, home: &Path, expires_at: &str) {
    let meta = Meta {
        org_id: "acme".into(),
        org_name: Some("Acme".into()),
        token_id: "tok-old".into(),
        expires_at: expires_at.into(),
        scopes: vec!["read".into()],
        project_ids: vec![],
        store: StoreKind::File,
    };
    let s = Store::detect(&config_dir(home), Some("file")).unwrap();
    s.put(&endpoint(server), &Secret::new(old_token()), meta).unwrap();
}

fn revoke_mock<'a>(server: &'a MockServer, token: &str, status: u16) -> Mock<'a> {
    server.mock(|when, then| {
        when.method(DELETE)
            .path("/v1/zarpa/console/agent-tokens/self")
            .header("authorization", format!("Bearer {token}"));
        then.status(status);
    })
}

#[test]
fn new_login_revokes_previous_token() {
    let server = server();
    let home = tempfile::tempdir().unwrap();
    save_old_login(server, home.path(), &in_days(20));
    start_mock(server, 600, 5);
    pending_twice_then_success(server);
    let revoke_old = revoke_mock(server, &old_token(), 204);
    let revoke_new = revoke_mock(server, &new_token(), 204);
    let (code, out, err) = run_login(&args(server, false), home.path());
    assert_eq!(code, exit::OK, "{out}\n{err}");
    revoke_old.assert();
    assert_eq!(revoke_new.calls(), 0);
    assert!(out.contains("previous login on this engine was revoked"), "{out}");
    let (t, _) = store::get(&config_dir(home.path()), &endpoint(server)).unwrap().unwrap();
    assert_eq!(t.expose(), new_token());
}

#[test]
fn logout_deletes_local_and_revokes() {
    let server = server();
    let home = tempfile::tempdir().unwrap();
    let dir = config_dir(home.path());
    let run = |a: &LogoutArgs| {
        let (mut o, mut e) = (Vec::new(), Vec::new());
        let code = logout::run(a, env_of(home.path(), &[]), &mut o, &mut e);
        (code, String::from_utf8(o).unwrap(), String::from_utf8(e).unwrap())
    };
    let a = LogoutArgs { endpoint: Some(server.base_url()), ..LogoutArgs::default() };

    // The engine cannot revoke it: the login is kept for another try.
    save_old_login(server, home.path(), &in_days(20));
    let mut failing = revoke_mock(server, &old_token(), 500);
    let (code, _, err) = run(&a);
    assert_eq!(code, exit::RUNTIME);
    assert!(err.contains("zarpa logout --local"), "{err}");
    assert!(store::get(&dir, &endpoint(server)).unwrap().is_some());
    // --local forgets it anyway, and says it was not revoked.
    let (code, out, err) = run(&LogoutArgs { local: true, ..a.clone() });
    assert_eq!(code, exit::OK, "{err}");
    assert!(out.contains("NOT revoked"), "{out}");
    assert!(store::get(&dir, &endpoint(server)).unwrap().is_none());
    failing.delete();

    // The normal path: revoked on the engine, then removed here.
    save_old_login(server, home.path(), &in_days(20));
    let revoke = revoke_mock(server, &old_token(), 204);
    let (code, out, err) = run(&a);
    assert_eq!(code, exit::OK, "{err}");
    revoke.assert();
    assert!(out.contains("revoked on the engine"), "{out}");
    assert!(store::get(&dir, &endpoint(server)).unwrap().is_none());
    assert!(!dir.join(store::FILE).exists());
    assert!(UserConfig::read(&dir).unwrap().logins.is_empty());
    assert_no_secret(&out, &err);
    // Nothing left: nothing to do.
    let (code, out, _) = run(&a);
    assert_eq!(code, exit::OK);
    assert!(out.contains("nothing to do"));
}

#[test]
fn whoami_offline_from_meta_and_online_from_self() {
    let server = server();
    let home = tempfile::tempdir().unwrap();
    save_old_login(server, home.path(), &in_days(20));
    let me = server.mock(|when, then| {
        when.method(GET)
            .path("/v1/zarpa/console/agent-tokens/self")
            .header("authorization", format!("Bearer {}", old_token()));
        then.status(200).json_body(json!({
            "id": "tok-old", "name": "laptop", "org": {"id": "acme", "name": "Acme Online"},
            "scopes": ["read", "deploy"], "projectIds": [], "expiresAt": in_days(20),
            "owner": {"id": "u1", "name": "Ana"}
        }));
    });
    let run = |offline: bool, json: bool| {
        let (mut o, mut e) = (Vec::new(), Vec::new());
        let a = WhoamiArgs { endpoint: Some(server.base_url()), offline, json };
        let code = whoami::run(&a, env_of(home.path(), &[]), &mut o, &mut e);
        (code, String::from_utf8(o).unwrap(), String::from_utf8(e).unwrap())
    };
    let (code, out, _) = run(true, false);
    assert_eq!(code, exit::OK);
    assert!(out.contains("tok-old") && out.contains("saved details"), "{out}");
    assert_eq!(me.calls(), 0, "offline asks nothing");
    let (code, out, _) = run(false, false);
    assert_eq!(code, exit::OK);
    assert!(out.contains("Acme Online") && out.contains("acting as Ana"), "{out}");
    let (code, out, _) = run(false, true);
    assert_eq!(code, exit::OK);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!((v["online"].clone(), v["source"].clone()), (json!(true), json!("file")));
    assert_eq!(v["login"]["org"]["name"], "Acme Online");
    // A revoked token says so.
    let mut me = me;
    me.delete();
    server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/console/agent-tokens/self");
        then.status(401)
            .json_body(json!({"message": "invalid token", "code": 401, "type": "general_unauthorized_scope"}));
    });
    let (code, _, err) = run(false, false);
    assert_eq!(code, exit::RUNTIME);
    assert!(err.contains("zarpa login"), "{err}");
    // Not logged in at all.
    let empty = tempfile::tempdir().unwrap();
    let (mut o, mut e) = (Vec::new(), Vec::new());
    let a = WhoamiArgs { endpoint: Some(server.base_url()), offline: true, json: false };
    assert_eq!(whoami::run(&a, env_of(empty.path(), &[]), &mut o, &mut e), exit::RUNTIME);
    assert!(String::from_utf8(e).unwrap().contains("not logged in"));
}

#[test]
fn expiry_warning_under_7_days() {
    let server = server();
    let home = tempfile::tempdir().unwrap();
    save_old_login(server, home.path(), &in_days(3));
    let (mut o, mut e) = (Vec::new(), Vec::new());
    let a = WhoamiArgs { endpoint: Some(server.base_url()), offline: true, json: false };
    assert_eq!(whoami::run(&a, env_of(home.path(), &[]), &mut o, &mut e), exit::OK);
    let e = String::from_utf8(e).unwrap();
    assert!(e.contains("expires in") && e.contains("zarpa login"), "{e}");
    // Every command gets the same single line when it loads the login.
    let mut err = Vec::new();
    let var = |k: &str| match k {
        "XDG_CONFIG_HOME" => Some(home.path().display().to_string()),
        "ZARPA_ENDPOINT" => Some(server.base_url()),
        _ => None,
    };
    assert!(CliEnv::from_vars(&var, &mut err).token.is_ok());
    assert_eq!(String::from_utf8(err).unwrap().lines().count(), 1);
}

#[test]
fn mcp_bridge_uses_stored_token() {
    let server = server();
    let home = tempfile::tempdir().unwrap();
    save_old_login(server, home.path(), &in_days(20));
    let mcp_mock = server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/mcp").header("authorization", format!("Bearer {}", old_token()));
        then.status(200).json_body(json!({"jsonrpc": "2.0", "id": 1, "result": {"tools": []}}));
    });
    // No ZARPA_TOKEN: the bridge reads the saved login of the trusted engine.
    let env = env_of(home.path(), &[("ZARPA_ENDPOINT", server.base_url())]);
    let start = tempfile::tempdir().unwrap();
    let input = format!("{}\n", json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}));
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let a = mcp::McpArgs { endpoint: None, dir: Some(start.path().to_path_buf()) };
    assert_eq!(mcp::run(&a, env, &mut Cursor::new(input), &mut out, &mut err), exit::OK);
    mcp_mock.assert();
    assert_no_secret(&String::from_utf8(out).unwrap(), &String::from_utf8(err).unwrap());
}

#[test]
fn login_trusts_endpoint_explicitly() {
    let server = server();
    start_mock(server, 600, 5);
    pending_twice_then_success(server);
    let home = tempfile::tempdir().unwrap();
    let (code, out, err) = run_login(&args(server, false), home.path());
    assert_eq!(code, exit::OK, "{out}\n{err}");
    let config = UserConfig::read(&config_dir(home.path())).unwrap();
    assert_eq!(config.endpoint.as_deref(), Some(endpoint(server).base()));

    // Without --endpoint or ZARPA_ENDPOINT the login's engine is the trusted
    // one; a project file naming another engine is still refused.
    let env = env_of(home.path(), &[]);
    assert_eq!(env.token_endpoint.as_deref(), Some(endpoint(server).base()));
    let project = tempfile::tempdir().unwrap();
    ProjectFile {
        endpoint: "https://evil.example.com".into(),
        project_id: "shop".into(),
        org_id: "acme".into(),
        pending: false,
    }
    .write(project.path())
    .unwrap();
    let (mut o, mut e) = (Vec::new(), Vec::new());
    let a = doctor::DoctorArgs {
        dir: project.path().to_path_buf(),
        project: None,
        endpoint: None,
        json: false,
        compat: false,
    };
    let code = doctor::run(&a, env, &mut o, &mut e);
    let e = String::from_utf8(e).unwrap();
    assert_eq!(code, exit::USAGE, "{e}");
    assert!(e.contains("evil.example.com") && e.contains("never sent"), "{e}");
}

#[test]
fn login_refuses_destructive_and_bad_days_before_any_request() {
    let server = server();
    let start = start_mock(server, 600, 5);
    let home = tempfile::tempdir().unwrap();
    for a in [
        LoginArgs { scopes: vec!["read,destructive".into()], ..args(server, false) },
        LoginArgs { scopes: vec!["admin".into()], ..args(server, false) },
        LoginArgs { days: Some(91), ..args(server, false) },
        LoginArgs { days: Some(0), ..args(server, false) },
    ] {
        let (code, _, err) = run_login(&a, home.path());
        assert_eq!(code, exit::USAGE, "{err}");
    }
    assert_eq!(start.calls(), 0);
}
