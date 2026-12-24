//! `zarpa env generate`: the engine makes the value; the CLI prints and
//! `--json`s only name, kind, length and fingerprint. The mock engine
//! answers with a sentinel value the output must never hold.
use httpmock::prelude::*;
use httpmock::{HttpMockRequest, Mock, MockServer};
use serde_json::{Value, json};
use std::io::Cursor;
use std::path::Path;
use std::sync::{Arc, Mutex};
use zarpa_cli::commands::CliEnv;
use zarpa_cli::commands::env::{self, EnvAction, EnvArgs};
use zarpa_cli::commands::env_generate::GenerateOpts;
use zarpa_cli::endpoint::Endpoint;
use zarpa_cli::envfile::ProjectFile;
use zarpa_cli::exit;
use zarpa_cli::http::Secret;
use zarpa_cli::locale::Locale;
use zarpa_cli::proof::Proofs;

const SENTINEL: &str = "zk_sentinel_value_never_printed_0123456789abcdef";

struct Proj {
    config: tempfile::TempDir,
    dir: tempfile::TempDir,
}

/// The `full.json` project (site `web`, function `digest`, both existing).
fn project(server: &MockServer) -> Proj {
    let (config, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/manifest/v2/full.json");
    std::fs::copy(fixture, dir.path().join("zarpa.json")).unwrap();
    ProjectFile { endpoint: server.base_url(), project_id: "shop".into(), org_id: "o".into(), pending: false }
        .write(dir.path())
        .unwrap();
    Proofs::new(config.path()).record("shop", "o", &Endpoint::parse(&server.base_url()).unwrap(), dir.path()).unwrap();
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/projects/shop/session-key");
        then.status(201).json_body(json!({"keyId": "k", "secret": "zk_session", "scopes": [], "expiresAt": null}));
    });
    for path in ["/v1/sites/web", "/v1/functions/digest"] {
        server.mock(|when, then| {
            when.method(GET).path(path);
            then.status(200).json_body(json!({"$id": "x"}));
        });
    }
    Proj { config, dir }
}

impl Proj {
    fn run(&self, server: &MockServer, g: GenerateOpts, json: bool, tty: bool, stdin: &str) -> (i32, String, String) {
        self.run_on(server, g, json, tty, stdin, None)
    }

    fn run_on(
        &self,
        server: &MockServer,
        g: GenerateOpts,
        json: bool,
        tty: bool,
        stdin: &str,
        function: Option<&str>,
    ) -> (i32, String, String) {
        let env = CliEnv {
            token: Ok(Secret::new(format!("zat_{}", "d5".repeat(24)))),
            token_endpoint: None,
            endpoint: Some(server.base_url()),
            config_dir: Some(self.config.path().to_path_buf()),
            locale: Locale::En,
        };
        let args = EnvArgs {
            action: EnvAction::Generate(g),
            site: None,
            function: function.map(String::from),
            dir: self.dir.path().to_path_buf(),
            project: None,
            endpoint: None,
            json,
            tty,
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = env::run(&args, env, &mut Cursor::new(stdin.as_bytes().to_vec()), &mut out, &mut err);
        let (out, err) = (String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap());
        assert!(!out.contains(SENTINEL) && !err.contains(SENTINEL), "a value was printed:\n{out}\n{err}");
        (code, out, err)
    }
}

fn opts(name: &str, kind: Option<&str>) -> GenerateOpts {
    GenerateOpts { name: name.into(), kind: kind.map(String::from), ..GenerateOpts::default() }
}

fn route<'a>(
    server: &'a MockServer,
    target: &str,
    status: u16,
    body: Value,
    seen: &Arc<Mutex<Vec<Value>>>,
) -> Mock<'a> {
    let store = Arc::clone(seen);
    server.mock(|when, then| {
        when.method(POST).path(format!("/v1/{target}/variables/generate")).is_true(move |r: &HttpMockRequest| {
            store.lock().unwrap().push(serde_json::from_slice(&r.body_vec()).unwrap());
            true
        });
        then.status(status).json_body(body);
    })
}

fn made(key: &str, kind: &str, extra: Value) -> Value {
    let mut v = json!({"key": key, "variableId": "v1", "kind": kind, "length": 64, "fingerprint": "a1b2c3d4",
        "createdAt": "2026-12-14T10:00:00Z", "regenerated": false, "value": SENTINEL});
    v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    v
}

#[test]
fn generates_on_the_engine_and_prints_only_the_fingerprint() {
    let server = MockServer::start();
    let p = project(&server);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let r = route(&server, "sites/web", 201, made("SESSION_SECRET", "hex:32", json!({})), &seen);
    // The kind defaults to the declared `generate` (hex32 -> hex:32).
    let (code, out, err) = p.run(&server, opts("SESSION_SECRET", None), false, false, "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    r.assert_calls(1);
    assert_eq!(seen.lock().unwrap()[0], json!({"key": "SESSION_SECRET", "kind": "hex:32", "overwrite": false}));
    assert!(
        out.contains("SESSION_SECRET created on site web: kind hex:32, length 64, fingerprint a1b2c3d4, created 2026-12-14T10:00:00Z"),
        "{out}"
    );
    let (code, out, _) = p.run(&server, opts("SESSION_SECRET", Some("uuid")), true, false, "");
    assert_eq!(code, exit::OK);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(
        v,
        json!({"ok": true, "name": "SESSION_SECRET", "target": "site web", "status": "created", "kind": "hex:32",
               "length": 64, "fingerprint": "a1b2c3d4", "createdAt": "2026-12-14T10:00:00Z", "also": []})
    );
    assert_eq!(seen.lock().unwrap()[1]["kind"], "uuid", "--kind wins over zarpa.json");
}

#[test]
fn a_shared_name_is_generated_once_for_its_group() {
    let server = MockServer::start();
    let p = project(&server);
    let seen = Arc::new(Mutex::new(Vec::new()));
    route(&server, "sites/web", 201, made("DIGEST_SECRET", "password:32", json!({})), &seen);
    let (code, out, err) = p.run(&server, opts("DIGEST_SECRET", Some("password:32")), true, false, "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert_eq!(seen.lock().unwrap()[0]["also"], json!(["function:digest:DIGEST_SECRET"]));
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["also"], json!([{"target": "function digest", "name": "DIGEST_SECRET"}]));
    // A keypair or an API key cannot be shared: refused before any request.
    let (code, _, err) = p.run(&server, opts("DIGEST_SECRET", Some("ed25519")), false, false, "");
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("cannot be shared"), "{err}");
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[test]
fn overwrite_needs_the_typed_name_or_yes() {
    let server = MockServer::start();
    let p = project(&server);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let r = route(&server, "sites/web", 200, made("SESSION_SECRET", "hex:32", json!({"regenerated": true})), &seen);
    let over = |yes: bool| GenerateOpts { overwrite: true, yes, ..opts("SESSION_SECRET", Some("hex:32")) };
    // No terminal and no --yes: refused, nothing sent.
    let (code, _, err) = p.run(&server, over(false), false, false, "SESSION_SECRET\n");
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("pass --yes"), "{err}");
    // A terminal, the wrong name: refused.
    let (code, _, err) = p.run(&server, over(false), false, true, "SESSION\n");
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("not confirmed: nothing was changed"), "{err}");
    assert_eq!(r.calls(), 0);
    // A terminal, the name typed: sent with overwrite.
    let (code, out, err) = p.run(&server, over(false), false, true, "SESSION_SECRET\n");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(err.contains("Type SESSION_SECRET to confirm"), "{err}");
    assert!(out.contains("SESSION_SECRET regenerated on site web"), "{out}");
    // --yes without a terminal.
    let (code, _, _) = p.run(&server, over(true), false, false, "");
    assert_eq!(code, exit::OK);
    assert_eq!(r.calls(), 2);
    assert!(seen.lock().unwrap().iter().all(|b| b["overwrite"] == true));
}

#[test]
fn an_existing_value_is_reported_with_the_overwrite_hint() {
    let server = MockServer::start();
    let p = project(&server);
    let seen = Arc::new(Mutex::new(Vec::new()));
    route(&server, "sites/web", 409, json!({"type": "variable_already_exists", "code": 409, "message": "x"}), &seen);
    let (code, _, err) = p.run(&server, opts("SESSION_SECRET", None), false, false, "");
    assert_eq!(code, exit::RUNTIME);
    assert!(err.contains("already has a value on site web") && err.contains("--overwrite"), "{err}");
}

#[test]
fn an_older_engine_is_named_clearly() {
    for status in [404, 405] {
        let server = MockServer::start();
        let p = project(&server);
        // 404: no mock answers (an empty body); 405: the route's method is unknown.
        if status == 405 {
            server.mock(|when, then| {
                when.method(POST).path("/v1/sites/web/variables/generate");
                then.status(405);
            });
        }
        let (code, _, err) = p.run(&server, opts("SESSION_SECRET", Some("rsa:2048")), false, false, "");
        assert_eq!(code, exit::RUNTIME, "{status}");
        assert!(err.contains("this Zarpa server is too old to generate rsa:2048; update it or set the value with zarpa env set SESSION_SECRET --site web"), "{err}");
    }
}

#[test]
fn api_keys_need_scopes_and_approvals_are_reported() {
    let server = MockServer::start();
    let p = project(&server);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let approval = json!({"type": "approval_required", "code": 202, "message": "m", "approvalId": "apr_7",
        "fix": {"id": "approval_pending", "kind": "wait_approval", "summary": "approve it",
                "url": format!("{}/console/approvals/apr_7", server.base_url())}});
    route(&server, "functions/digest", 202, approval, &seen);
    let key =
        |scopes: Option<&str>| GenerateOpts { scopes: scopes.map(String::from), ..opts("APP_KEY", Some("apikey")) };
    let (code, _, err) = p.run_on(&server, key(None), false, false, "", Some("digest"));
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("needs its scopes"), "{err}");
    for bad in ["account", "documents.*", "documents.read,nope.read"] {
        let (code, _, _) = p.run_on(&server, key(Some(bad)), false, false, "", Some("digest"));
        assert_eq!(code, exit::USAGE, "{bad}");
    }
    assert!(seen.lock().unwrap().is_empty());
    let (code, out, err) = p.run_on(&server, key(Some("users.read")), true, false, "", Some("digest"));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert_eq!(seen.lock().unwrap()[0]["scopes"], json!(["users.read"]));
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["status"], "approval");
    assert_eq!(v["approvalId"], "apr_7");
    assert_eq!(v["approvalUrl"], format!("{}/console/approvals/apr_7", server.base_url()));
    // --scopes is only for apikey.
    let wrong = GenerateOpts { scopes: Some("documents.read".into()), ..opts("SESSION_SECRET", Some("hex:32")) };
    assert_eq!(p.run(&server, wrong, false, false, "").0, exit::USAGE);
}

#[test]
fn the_apps_server_key_needs_no_kind_or_scopes() {
    // `from: "serverKey"` in zarpa.json: the scopes are those of `serverKey`.
    let server = MockServer::start();
    let p = project(&server);
    let seen = Arc::new(Mutex::new(Vec::new()));
    route(&server, "sites/web", 200, made("SERVER_API_KEY", "apikey", json!({"regenerated": true})), &seen);
    let g = GenerateOpts { overwrite: true, yes: true, ..opts("SERVER_API_KEY", None) };
    let (code, out, err) = p.run(&server, g, false, false, "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert_eq!(
        seen.lock().unwrap()[0],
        json!({"key": "SERVER_API_KEY", "kind": "apikey", "overwrite": true,
               "scopes": ["documents.read", "documents.write", "users.status.read"]})
    );
}

#[test]
fn reserved_names_are_refused_before_any_request() {
    let server = MockServer::start();
    let p = project(&server);
    let any = server.mock(|when, then| {
        when.method(POST).path_matches(regex::Regex::new("/variables").unwrap());
        then.status(500);
    });
    let (code, _, err) = p.run(&server, opts("ZARPA_API_KEY", Some("hex:32")), false, false, "");
    assert_eq!(code, exit::USAGE, "{err}");
    let (code, _, err) = p.run(&server, opts("SOMETHING_NEW", None), false, false, "");
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("pass --kind"), "{err}");
    assert_eq!(any.calls(), 0);
}
