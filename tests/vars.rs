//! Variable resolution (`generate`, `from`, `sameAs`, required) and
//! `zarpa env set|list|pull|unset`: values only ever travel to the engine.
use httpmock::prelude::*;
use httpmock::{HttpMockRequest, Mock, MockServer};
use serde_json::{Value, json};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use zarpa_cli::commands::CliEnv;
use zarpa_cli::commands::env::{self, EnvAction, EnvArgs};
use zarpa_cli::endpoint::Endpoint;
use zarpa_cli::envfile::ProjectFile;
use zarpa_cli::exit;
use zarpa_cli::http::Secret;
use zarpa_cli::locale::Locale;
use zarpa_cli::manifest::{self, Builtin, Manifest, Mode};
use zarpa_cli::proof::Proofs;
use zarpa_cli::vars::{self, EngineVar, EngineVars, Known, Target, VarValue};

fn full() -> Manifest {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/manifest/v2/full.json");
    manifest::validate(&serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap(), Mode::Project).unwrap()
}

/// Known values, counting server keys minted.
#[derive(Default)]
struct Fake {
    minted: usize,
}

impl Known for Fake {
    fn value(&mut self, b: Builtin) -> anyhow::Result<VarValue> {
        Ok(match b {
            Builtin::Endpoint => VarValue::Now(Secret::new("https://api.example.com/v1")),
            Builtin::ProjectId => VarValue::Now(Secret::new("shop")),
            Builtin::SiteUrl => VarValue::SiteUrl,
            Builtin::ClientKey => VarValue::Now(Secret::new("zpk_public")),
            Builtin::ServerKey => {
                self.minted += 1;
                VarValue::Now(Secret::new(format!("zk_minted{}", self.minted)))
            }
        })
    }
}

fn site() -> Target {
    Target::Site("web".into())
}

fn digest() -> Target {
    Target::Function("digest".into())
}

fn ev(key: &str, secret: bool, value: Option<&str>) -> EngineVar {
    EngineVar { id: format!("id-{key}"), key: key.into(), secret, value: value.map(str::to_string), generated: false }
}

fn empty_engine() -> EngineVars {
    EngineVars::from([(site(), vec![]), (digest(), vec![])])
}

fn value_of(r: &vars::Resolution, t: &Target, name: &str) -> String {
    match &r.to_set.iter().find(|s| &s.target == t && s.name == name).unwrap().value {
        VarValue::Now(s) => s.expose().to_string(),
        VarValue::SiteUrl => "<site url>".into(),
        VarValue::Deferred(b) => format!("<made when written: {}>", b.as_str()),
    }
}

#[test]
fn missing_required_reported_with_targets() {
    let r = vars::resolve(&full(), &empty_engine(), &mut Fake::default()).unwrap();
    assert_eq!(r.missing, vec![(site(), "STRIPE_KEY".to_string())]);
    let msg = vars::missing_message(&r.missing);
    assert!(msg.contains("zarpa env set STRIPE_KEY --site web") && msg.contains("variables_missing"), "{msg}");
    // A default fills in an optional public one.
    assert_eq!(value_of(&r, &site(), "PUBLIC_SITE_TITLE"), "My shop");
}

#[test]
fn generated_secret_set_once_and_never_rotated_on_redeploy() {
    let r = vars::resolve(&full(), &empty_engine(), &mut Fake::default()).unwrap();
    let v = value_of(&r, &site(), "SESSION_SECRET");
    assert!(v.len() == 64 && v.chars().all(|c| c.is_ascii_hexdigit()));
    let b64 = value_of(&r, &site(), "DIGEST_SECRET");
    assert_eq!(b64.len(), 43, "32 bytes base64url without padding");
    assert_ne!(vars::generate(manifest::Gen::Hex32), vars::generate(manifest::Gen::Hex32));
    // Already on the engine: never set again.
    let mut engine = empty_engine();
    engine.get_mut(&site()).unwrap().push(ev("SESSION_SECRET", true, None));
    let r = vars::resolve(&full(), &engine, &mut Fake::default()).unwrap();
    assert!(!r.to_set.iter().any(|s| s.name == "SESSION_SECRET"));
}

#[test]
fn from_endpoint_project_server_key_resolved() {
    let mut fake = Fake::default();
    let r = vars::resolve(&full(), &empty_engine(), &mut fake).unwrap();
    assert_eq!(value_of(&r, &site(), "NEXT_PUBLIC_ZARPA_ENDPOINT"), "https://api.example.com/v1");
    // A server key is minted only when it is written, never during resolution.
    assert_eq!(value_of(&r, &site(), "SERVER_API_KEY"), "<made when written: serverKey>");
    assert!(r.to_set.iter().find(|s| s.name == "SERVER_API_KEY").unwrap().secret);
    assert_eq!(fake.minted, 0);
    // Present: the secret key is never minted again; a public value in step is left alone.
    let mut engine = empty_engine();
    engine.get_mut(&site()).unwrap().extend([
        ev("SERVER_API_KEY", true, None),
        ev("NEXT_PUBLIC_ZARPA_ENDPOINT", false, Some("https://api.example.com/v1")),
    ]);
    let mut fake = Fake::default();
    let r = vars::resolve(&full(), &engine, &mut fake).unwrap();
    assert_eq!(fake.minted, 0);
    assert!(!r.to_set.iter().any(|s| s.name == "SERVER_API_KEY" || s.name == "NEXT_PUBLIC_ZARPA_ENDPOINT"));
    // A public value out of step is replaced in place.
    engine.get_mut(&site()).unwrap()[1] = ev("NEXT_PUBLIC_ZARPA_ENDPOINT", false, Some("https://old.example.com/v1"));
    let r = vars::resolve(&full(), &engine, &mut Fake::default()).unwrap();
    let s = r.to_set.iter().find(|s| s.name == "NEXT_PUBLIC_ZARPA_ENDPOINT").unwrap();
    assert_eq!(s.existing_id.as_deref(), Some("id-NEXT_PUBLIC_ZARPA_ENDPOINT"));
}

#[test]
fn same_as_shares_one_value_between_site_and_function() {
    let r = vars::resolve(&full(), &empty_engine(), &mut Fake::default()).unwrap();
    assert_eq!(value_of(&r, &site(), "DIGEST_SECRET"), value_of(&r, &digest(), "DIGEST_SECRET"));
}

#[test]
fn a_group_that_gains_a_member_never_regenerates_the_value() {
    // The site's generated secret exists; the function joined the group
    // later. The site's value is never touched; the new member is missing.
    let mut engine = empty_engine();
    engine.get_mut(&site()).unwrap().push(ev("DIGEST_SECRET", true, None));
    let r = vars::resolve(&full(), &engine, &mut Fake::default()).unwrap();
    assert!(!r.to_set.iter().any(|s| s.name == "DIGEST_SECRET"), "{:?}", r.to_set);
    assert!(r.missing.contains(&(digest(), "DIGEST_SECRET".to_string())), "{:?}", r.missing);
    assert!(r.notes.iter().any(|n| n.contains("zarpa env set DIGEST_SECRET")), "{:?}", r.notes);
}

#[test]
fn partial_deploys_cannot_split_a_new_group() {
    // The function does not exist yet: nothing is generated for the site
    // alone (the two would end up with different values).
    let engine = EngineVars::from([(site(), vec![])]);
    let r = vars::resolve(&full(), &engine, &mut Fake::default()).unwrap();
    assert!(!r.to_set.iter().any(|s| s.name == "DIGEST_SECRET"));
    assert!(r.missing.contains(&(site(), "DIGEST_SECRET".to_string())));
    assert!(r.notes.iter().any(|n| n.contains("deploy them together")), "{:?}", r.notes);
    // Both exist (only one is being deployed): one value, written to both now.
    let r = vars::resolve(&full(), &empty_engine(), &mut Fake::default()).unwrap();
    let both: Vec<&vars::ToSet> = r.to_set.iter().filter(|s| s.name == "DIGEST_SECRET").collect();
    assert_eq!(both.len(), 2);
    assert_eq!(value_of(&r, &site(), "DIGEST_SECRET"), value_of(&r, &digest(), "DIGEST_SECRET"));
}

// ---- zarpa env ---------------------------------------------------------------

fn token() -> Secret {
    Secret::new(format!("zat_{}", "e7".repeat(24)))
}

struct Proj {
    _config: tempfile::TempDir,
    config: PathBuf,
    dir: tempfile::TempDir,
}

fn project(server: &MockServer) -> Proj {
    let config = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/manifest/v2/full.json"),
        dir.path().join("zarpa.json"),
    )
    .unwrap();
    ProjectFile { endpoint: server.base_url(), project_id: "shop".into(), org_id: "o".into(), pending: false }
        .write(dir.path())
        .unwrap();
    Proofs::new(config.path()).record("shop", "o", &Endpoint::parse(&server.base_url()).unwrap(), dir.path()).unwrap();
    Proj { config: config.path().to_path_buf(), _config: config, dir }
}

impl Proj {
    fn run(&self, server: &MockServer, action: EnvAction, json: bool, stdin: &str) -> (i32, String, String) {
        self.run_on(server, action, json, stdin, None)
    }

    /// [`Proj::run`] with `--function <id>`.
    fn run_on(
        &self,
        server: &MockServer,
        action: EnvAction,
        json: bool,
        stdin: &str,
        function: Option<&str>,
    ) -> (i32, String, String) {
        let env = CliEnv {
            token: Ok(token()),
            token_endpoint: None,
            endpoint: Some(server.base_url()),
            config_dir: Some(self.config.clone()),
            locale: Locale::En,
        };
        let args = EnvArgs {
            action,
            site: None,
            function: function.map(String::from),
            dir: self.dir.path().to_path_buf(),
            project: None,
            endpoint: None,
            json,
            tty: false,
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = env::run(&args, env, &mut Cursor::new(stdin.as_bytes().to_vec()), &mut out, &mut err);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }
}

fn engine_with(server: &MockServer, site_vars: Value, fn_vars: Value) {
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/projects/shop/session-key");
        then.status(201).json_body(json!({"keyId": "k", "secret": "zk_session", "scopes": [], "expiresAt": null}));
    });
    for (path, body) in [("/v1/sites/web", json!({"$id": "web"})), ("/v1/functions/digest", json!({"$id": "digest"}))] {
        server.mock(|when, then| {
            when.method(GET).path(path);
            then.status(200).json_body(body);
        });
    }
    for (path, list) in [("/v1/sites/web/variables", site_vars), ("/v1/functions/digest/variables", fn_vars)] {
        server.mock(|when, then| {
            when.method(GET).path(path);
            then.status(200).json_body(json!({"total": list.as_array().unwrap().len(), "variables": list}));
        });
    }
}

fn recorder(store: &Arc<Mutex<Vec<(String, String)>>>) -> impl Fn(&HttpMockRequest) -> bool + Send + Sync + 'static {
    let store = Arc::clone(store);
    move |req| {
        store
            .lock()
            .unwrap()
            .push((req.uri().path().to_string(), String::from_utf8_lossy(&req.body_vec()).into_owned()));
        true
    }
}

#[test]
fn env_set_refuses_value_argument() {
    let server = MockServer::start();
    let any = server.mock(|when, then| {
        when.any_request();
        then.status(500);
    });
    let p = project(&server);
    let (code, _, err) = p.run(&server, EnvAction::Set { name: "STRIPE_KEY".into(), value_on_argv: true }, false, "");
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("never takes the value as an argument") && err.contains("printf %s"), "{err}");
    assert_eq!(any.calls(), 0);
}

#[test]
fn env_set_refuses_a_reserved_key_before_reading_the_value() {
    let server = MockServer::start();
    let any = server.mock(|when, then| {
        when.any_request();
        then.status(500);
    });
    let p = project(&server);
    for name in ["ZARPA_API_KEY", "appwrite_x", "node_options"] {
        let (code, _, err) =
            p.run(&server, EnvAction::Set { name: name.into(), value_on_argv: false }, false, "zk_never_read");
        assert_eq!(code, exit::USAGE, "{name}");
        assert!(err.contains("the engine refuses it"), "{err}");
    }
    let (_, _, err) = p.run(&server, EnvAction::Set { name: "ZARPA_API_KEY".into(), value_on_argv: false }, false, "");
    assert!(err.contains("SERVER_API_KEY"), "{err}");
    assert_eq!(any.calls(), 0);
}

#[test]
fn env_set_node_options_on_the_site_is_public_and_checked() {
    let server = MockServer::start();
    engine_with(&server, json!([]), json!([]));
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let posts = server.mock(|when, then| {
        when.method(POST).path_matches(regex::Regex::new("/variables$").unwrap()).is_true(recorder(&bodies));
        then.status(201).json_body(json!({"$id": "v"}));
    });
    let p = project(&server);
    let set = || EnvAction::Set { name: "NODE_OPTIONS".into(), value_on_argv: false };
    // Only --max-old-space-size words, 256..4096 MB: nothing is sent otherwise.
    for bad in ["--require ./x.js", "--max-old-space-size=8192", "--max-old-space-size=100", "--inspect"] {
        let (code, _, err) = p.run(&server, set(), false, bad);
        assert_eq!(code, exit::USAGE, "{bad}");
        assert!(err.contains("--max-old-space-size=<MB>"), "{err}");
    }
    posts.assert_calls(0);
    let (code, out, err) = p.run(&server, set(), false, "--max-old-space-size=2048\n");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    posts.assert_calls(1);
    let (path, body) = bodies.lock().unwrap()[0].clone();
    assert_eq!(path, "/v1/sites/web/variables");
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        json!({"key": "NODE_OPTIONS", "value": "--max-old-space-size=2048", "secret": false})
    );
    // Functions keep it reserved.
    let (code, _, err) = p.run_on(&server, set(), false, "--max-old-space-size=2048", Some("digest"));
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("the engine refuses it"), "{err}");
    posts.assert_calls(1);
}

#[test]
fn env_set_reads_piped_stdin() {
    let server = MockServer::start();
    engine_with(&server, json!([]), json!([]));
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let posts = server.mock(|when, then| {
        when.method(POST).path_matches(regex::Regex::new("/variables$").unwrap()).is_true(recorder(&bodies));
        then.status(201).json_body(json!({"$id": "v"}));
    });
    let p = project(&server);
    let (code, out, err) =
        p.run(&server, EnvAction::Set { name: "STRIPE_KEY".into(), value_on_argv: false }, false, "sk_test_123\n");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    posts.assert_calls(1);
    let (path, body) = bodies.lock().unwrap()[0].clone();
    assert_eq!(path, "/v1/sites/web/variables");
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        json!({"key": "STRIPE_KEY", "value": "sk_test_123", "secret": true})
    );
    assert!(!out.contains("sk_test_123") && !err.contains("sk_test_123"));
    assert!(out.contains("STRIPE_KEY set on site web (secret)"), "{out}");
    // A shared variable is set on every target of its group.
    let (code, _, err) =
        p.run(&server, EnvAction::Set { name: "DIGEST_SECRET".into(), value_on_argv: false }, false, "shared\n");
    assert_eq!(code, exit::OK, "{err}");
    let paths: Vec<String> = bodies.lock().unwrap()[1..].iter().map(|(p, _)| p.clone()).collect();
    assert_eq!(paths, ["/v1/sites/web/variables", "/v1/functions/digest/variables"]);
    // Nothing piped: refused.
    let (code, _, err) = p.run(&server, EnvAction::Set { name: "STRIPE_KEY".into(), value_on_argv: false }, false, "");
    assert_eq!(code, exit::USAGE, "{err}");
}

#[test]
fn json_output_has_names_never_values() {
    let server = MockServer::start();
    engine_with(&server, json!([{"$id": "a", "key": "STRIPE_KEY", "value": "", "secret": true}]), json!([]));
    let put = server.mock(|when, then| {
        when.method(PUT)
            .path("/v1/sites/web/variables/a")
            .json_body(json!({"key": "STRIPE_KEY", "value": "sk_live_x", "secret": true}));
        then.status(200).json_body(json!({"$id": "a"}));
    });
    let p = project(&server);
    let (code, out, _) =
        p.run(&server, EnvAction::Set { name: "STRIPE_KEY".into(), value_on_argv: false }, true, "sk_live_x");
    assert_eq!(code, exit::OK);
    put.assert();
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["targets"][0]["target"], "site web");
    assert!(!out.contains("sk_live_x"), "{out}");
}

#[test]
fn env_list_never_prints_secret_values() {
    let server = MockServer::start();
    engine_with(
        &server,
        json!([
            {"$id": "a", "key": "SESSION_SECRET", "value": "", "secret": true},
            {"$id": "b", "key": "PUBLIC_SITE_TITLE", "value": "visible-title", "secret": false},
            {"$id": "c", "key": "EXTRA_TOKEN", "value": "", "secret": true}
        ]),
        json!([]),
    );
    let p = project(&server);
    for json in [false, true] {
        let (code, out, err) = p.run(&server, EnvAction::List, json, "");
        assert_eq!(code, exit::OK, "{err}");
        assert!(out.contains("SESSION_SECRET") && out.contains("STRIPE_KEY") && out.contains("EXTRA_TOKEN"), "{out}");
        assert!(!out.contains("visible-title"), "values are never listed: {out}");
        if json {
            let v: Value = serde_json::from_str(out.trim()).unwrap();
            let stripe = v["variables"].as_array().unwrap().iter().find(|r| r["name"] == "STRIPE_KEY").unwrap().clone();
            assert_eq!((stripe["set"].clone(), stripe["required"].clone()), (json!(false), json!(true)));
        } else {
            assert!(out.lines().any(|l| l.starts_with("STRIPE_KEY") && l.contains("MISSING")), "{out}");
        }
    }
}

#[test]
fn env_pull_writes_only_non_secret_to_env_local() {
    let server = MockServer::start();
    engine_with(
        &server,
        json!([
            {"$id": "a", "key": "SESSION_SECRET", "value": "", "secret": true},
            {"$id": "b", "key": "PUBLIC_SITE_TITLE", "value": "My shop", "secret": false}
        ]),
        json!([]),
    );
    let p = project(&server);
    std::fs::write(p.dir.path().join(".env.local"), "# mine\nPUBLIC_SITE_TITLE=old\nMY_LOCAL=keep\n").unwrap();
    let (code, out, err) = p.run(&server, EnvAction::Pull, false, "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    let text = std::fs::read_to_string(p.dir.path().join(".env.local")).unwrap();
    assert_eq!(text, "# mine\nPUBLIC_SITE_TITLE='My shop'\nMY_LOCAL=keep\n");
    assert!(!text.contains("SESSION_SECRET"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(p.dir.path().join(".env.local")).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}

#[test]
fn env_unset_deletes_and_warns_when_required() {
    let server = MockServer::start();
    engine_with(&server, json!([{"$id": "a", "key": "STRIPE_KEY", "value": "", "secret": true}]), json!([]));
    let del: Mock = server.mock(|when, then| {
        when.method(DELETE).path("/v1/sites/web/variables/a");
        then.status(204);
    });
    let p = project(&server);
    let (code, out, err) = p.run(&server, EnvAction::Unset { name: "STRIPE_KEY".into() }, false, "");
    assert_eq!(code, exit::OK, "{err}");
    del.assert();
    assert!(out.contains("STRIPE_KEY removed from site web") && err.contains("deploy stops"), "{out}\n{err}");
}

#[test]
fn env_set_says_where_before_reading_and_bounds_piped_values() {
    let server = MockServer::start();
    engine_with(&server, json!([]), json!([]));
    let posts = server.mock(|when, then| {
        when.method(POST).path_matches(regex::Regex::new("/variables$").unwrap());
        then.status(201).json_body(json!({"$id": "v"}));
    });
    let p = project(&server);
    let (code, _, err) =
        p.run(&server, EnvAction::Set { name: "DIGEST_SECRET".into(), value_on_argv: false }, false, "x");
    assert_eq!(code, exit::OK, "{err}");
    assert!(err.contains("DIGEST_SECRET will be set on site web (secret), function digest (secret)"), "{err}");
    let big = "a".repeat(usize::try_from(env::MAX_VALUE_BYTES).unwrap() + 1);
    let (code, _, err) =
        p.run(&server, EnvAction::Set { name: "STRIPE_KEY".into(), value_on_argv: false }, false, &big);
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("larger than 64 KB"), "{err}");
    assert_eq!(posts.calls(), 2, "only the first run wrote (two targets)");
}
