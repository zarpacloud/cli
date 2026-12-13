//! `zarpa deploy --functions` (C2), `zarpa deploy --site` and `zarpa site`
//! (C3) against a mock engine.
use httpmock::prelude::*;
use httpmock::{HttpMockRequest, Mock, MockServer};
use serde_json::{Value, json};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use zarpa_cli::commands::CliEnv;
use zarpa_cli::commands::deploy::{self, DeployArgs};
use zarpa_cli::commands::hosting::Wait;
use zarpa_cli::commands::site::{self, SiteAction, SiteArgs};
use zarpa_cli::endpoint::Endpoint;
use zarpa_cli::envfile::ProjectFile;
use zarpa_cli::exit;
use zarpa_cli::http::Secret;
use zarpa_cli::locale::Locale;
use zarpa_cli::proof::Proofs;

thread_local! {
    /// This test's user config folder (never the real ~/.config/zarpa).
    static CONFIG: tempfile::TempDir = tempfile::tempdir().unwrap();
}

fn config_dir() -> PathBuf {
    CONFIG.with(|c| c.path().to_path_buf())
}

fn token() -> Secret {
    Secret::new(format!("zat_{}", "c3".repeat(24)))
}

/// A live-looking project key (48 chars, many distinct).
fn leaked_key() -> String {
    format!("zk_{}", "p0o9i8u7y6t5".repeat(4))
}

const DEPLOY_SCOPES: [&str; 6] =
    ["functions.read", "functions.write", "sites.read", "sites.write", "documents.read", "documents.write"];

fn env(server: Option<&MockServer>) -> CliEnv {
    CliEnv {
        token: Ok(token()),
        token_endpoint: None,
        endpoint: server.map(MockServer::base_url),
        config_dir: Some(config_dir()),
        locale: Locale::En,
    }
}

fn fast() -> Wait {
    Wait { interval: Duration::from_millis(1), timeout: Duration::from_secs(10) }
}

/// The minimal manifest plus `extra` fields.
fn manifest(extra: Value) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/manifests/valid_min.json");
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    v
}

fn hello_fn(runtime: &str) -> Value {
    json!({"requires": ["functions"], "functions": [{
        "id": "hello", "name": "Hello", "path": "fn", "runtime": runtime, "entrypoint": "index.js", "execute": ["users"]
    }]})
}

fn web_site(framework: &str) -> Value {
    json!({"requires": ["sites"], "site": {"id": "web", "name": "Web", "framework": framework}})
}

/// A project folder with `m` as zarpa.json, whose project `shop` on
/// `server` the user chose (proof in this test's config folder).
fn project_dir(server: &MockServer, m: &Value) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("zarpa.json"), m.to_string()).unwrap();
    ProjectFile { endpoint: server.base_url(), project_id: "shop".into(), org_id: "o".into(), pending: false }
        .write(dir.path())
        .unwrap();
    let ep = Endpoint::parse(&server.base_url()).unwrap();
    Proofs::new(&config_dir()).record("shop", "o", &ep, dir.path()).unwrap();
    dir
}

fn write(dir: &Path, rel: &str, text: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn mock_caps<'a>(server: &'a MockServer, caps: &[&str]) -> Mock<'a> {
    let caps: Vec<String> = caps.iter().map(|s| (*s).to_string()).collect();
    server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/capabilities");
        then.status(200).json_body(json!({"version": "zarpa-1.0.0", "capabilities": caps}));
    })
}

fn mock_mint<'a>(server: &'a MockServer, scopes: &[&str]) -> Mock<'a> {
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/projects/shop/session-key");
        then.status(201).json_body(json!({"keyId": "k", "secret": "zk_session", "scopes": scopes, "expiresAt": null}));
    })
}

fn mock_runtimes<'a>(server: &'a MockServer, ids: &[&str]) -> Mock<'a> {
    let items: Vec<Value> = ids.iter().map(|i| json!({"$id": i, "key": i, "name": i})).collect();
    server.mock(|when, then| {
        when.method(GET).path("/v1/functions/runtimes");
        then.status(200).json_body(json!({"total": items.len(), "runtimes": items}));
    })
}

/// Matches only the first request to `path`; later ones fall through.
fn first_call_to(path: &'static str) -> impl Fn(&HttpMockRequest) -> bool + Send + Sync + 'static {
    let used = Arc::new(AtomicBool::new(false));
    move |req| req.uri().path() == path && !used.swap(true, Ordering::SeqCst)
}

/// Records the body of every request it sees (always matches).
fn recorder(store: &Arc<Mutex<Vec<Vec<u8>>>>) -> impl Fn(&HttpMockRequest) -> bool + Send + Sync + 'static {
    let store = Arc::clone(store);
    move |req| {
        store.lock().unwrap().push(req.body_vec());
        true
    }
}

/// The `code` part of a multipart upload (the last part), unpacked:
/// `(path, contents)` of every entry.
fn uploaded_files(body: &[u8]) -> Vec<(String, String)> {
    let marker = b"filename=\"code.tar.gz\"";
    let at = body.windows(marker.len()).position(|w| w == marker).expect("a code part");
    let start = at + body[at..].windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    let end = body.windows(4).rposition(|w| w == b"\r\n--").unwrap();
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(&body[start..end]));
    let mut out = Vec::new();
    for e in tar.entries().unwrap() {
        let mut e = e.unwrap();
        assert_eq!(e.header().entry_type(), tar::EntryType::Regular, "only plain files are packed");
        let path = e.path().unwrap().display().to_string();
        let mut text = String::new();
        e.read_to_string(&mut text).unwrap_or_default();
        out.push((path, text));
    }
    out
}

fn deploy_run(dir: &Path, server: Option<&MockServer>, args: DeployArgs) -> (i32, String, String) {
    let args = DeployArgs { dir: dir.to_path_buf(), wait: fast(), ..args };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = deploy::run(&args, env(server), &mut out, &mut err);
    (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
}

fn functions() -> DeployArgs {
    DeployArgs { functions: true, ..DeployArgs::default() }
}

fn site_deploy(prebuilt: Option<PathBuf>, preview: bool) -> DeployArgs {
    DeployArgs { site: true, prebuilt, preview, ..DeployArgs::default() }
}

/// Any write to the project's functions or sites.
fn mock_any_write(server: &MockServer) -> Mock<'_> {
    server.mock(|when, then| {
        when.is_true(|req| {
            let p = req.uri().path().to_string();
            req.method_str() != "GET" && (p.starts_with("/v1/functions") || p.starts_with("/v1/sites"))
        });
        then.status(500);
    })
}

// ---- C2: zarpa deploy --functions --------------------------------------------

fn function_folder(dir: &Path) {
    write(dir, "fn/index.js", "export default async ({ res }) => res.text('hi');\n");
}

#[test]
fn creates_then_updates_idempotently() {
    let server = MockServer::start();
    mock_caps(&server, &["db", "functions"]);
    mock_mint(&server, &DEPLOY_SCOPES);
    mock_runtimes(&server, &["node-22", "bun-1.3"]);
    let dir = project_dir(&server, &manifest(hello_fn("node-22")));
    function_folder(dir.path());

    // Run 1: the function does not exist; it is created, built and active.
    let mut missing = server.mock(|when, then| {
        when.method(GET).path("/v1/functions/hello").is_true(first_call_to("/v1/functions/hello"));
        then.status(404).json_body(json!({"message": "Function not found", "type": "function_not_found", "code": 404}));
    });
    let mut active_d1 = server.mock(|when, then| {
        when.method(GET).path("/v1/functions/hello");
        then.status(200).json_body(json!({"$id": "hello", "deploymentId": "d1", "zarpaDomain": "hello-x1.fn.test"}));
    });
    let create = server.mock(|when, then| {
        when.method(POST).path("/v1/functions").json_body_includes(
            r#"{"functionId": "hello", "name": "Hello", "runtime": "node-22", "execute": ["users"], "entrypoint": "index.js", "enabled": true}"#,
        );
        then.status(201).json_body(json!({"$id": "hello"}));
    });
    let mut upload1 = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/functions/hello/deployments")
            .header("x-appwrite-key", "zk_session")
            .header("x-sdk-language", "cli")
            .body_includes("name=\"activate\"\r\n\r\ntrue")
            .body_includes("name=\"entrypoint\"\r\n\r\nindex.js");
        then.status(202).json_body(json!({"$id": "d1", "status": "waiting"}));
    });
    let mut building = server.mock(|when, then| {
        when.method(GET)
            .path("/v1/functions/hello/deployments/d1")
            .is_true(first_call_to("/v1/functions/hello/deployments/d1"));
        then.status(200).json_body(json!({"$id": "d1", "status": "building"}));
    });
    let mut ready1 = server.mock(|when, then| {
        when.method(GET).path("/v1/functions/hello/deployments/d1");
        then.status(200).json_body(json!({"$id": "d1", "status": "ready"}));
    });
    let mut put = server.mock(|when, then| {
        when.method(PUT).path("/v1/functions/hello");
        then.status(200).json_body(json!({"$id": "hello"}));
    });
    let activate = server.mock(|when, then| {
        when.method(PATCH).path("/v1/functions/hello/deployment");
        then.status(200).json_body(json!({"$id": "hello"}));
    });
    let (code, out, err) = deploy_run(dir.path(), Some(&server), functions());
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("function hello: created"), "{out}");
    assert!(out.contains("function hello build: building") && out.contains("function hello build: ready"), "{out}");
    // A loopback engine (plain http) serves its function hosts over http
    // too, on its own port.
    assert!(out.contains(&format!("url: http://hello-x1.fn.test:{}/", server.port())), "{out}");
    create.assert_calls(1);
    upload1.assert_calls(1);
    put.assert_calls(0);
    activate.assert_calls(0);
    for m in [&mut missing, &mut active_d1, &mut upload1, &mut building, &mut ready1, &mut put] {
        m.delete();
    }

    // Run 2: it exists with another name; the update keeps what zarpa.json
    // does not manage (enabled, scopes, retention, timeout, commands).
    let current = json!({
        "$id": "hello", "name": "Old", "runtime": "node-22", "execute": ["users"], "events": [], "schedule": "",
        "entrypoint": "index.js", "enabled": false, "logging": true, "scopes": ["documents.read"],
        "deploymentRetention": 5, "timeout": 30, "commands": "npm ci", "deploymentId": "d2"
    });
    let mut exists = server.mock(|when, then| {
        when.method(GET).path("/v1/functions/hello");
        then.status(200).json_body(current.clone());
    });
    let update = server.mock(|when, then| {
        when.method(PUT).path("/v1/functions/hello").json_body_includes(
            r#"{"name": "Hello", "enabled": false, "scopes": ["documents.read"], "deploymentRetention": 5, "timeout": 30, "commands": "npm ci"}"#,
        );
        then.status(200).json_body(json!({"$id": "hello"}));
    });
    let upload2 = server.mock(|when, then| {
        when.method(POST).path("/v1/functions/hello/deployments");
        then.status(202).json_body(json!({"$id": "d2", "status": "ready"}));
    });
    let (code, out, err) = deploy_run(dir.path(), Some(&server), functions());
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("function hello: updated"), "{out}");
    update.assert_calls(1);
    create.assert_calls(1);
    upload2.assert_calls(1);
    exists.delete();

    // Run 3: nothing differs; no update, only the new code.
    let mut same = current;
    same["name"] = json!("Hello");
    server.mock(|when, then| {
        when.method(GET).path("/v1/functions/hello");
        then.status(200).json_body(same.clone());
    });
    let (code, out, _) = deploy_run(dir.path(), Some(&server), functions());
    assert_eq!(code, exit::OK);
    assert!(out.contains("function hello: unchanged"), "{out}");
    update.assert_calls(1);
    create.assert_calls(1);
    activate.assert_calls(0);
}

#[test]
fn unknown_runtime_exit_2_with_fix() {
    let server = MockServer::start();
    mock_caps(&server, &["functions"]);
    mock_mint(&server, &DEPLOY_SCOPES);
    mock_runtimes(&server, &["node-22"]);
    let writes = mock_any_write(&server);
    let dir = project_dir(&server, &manifest(hello_fn("bun-1.3")));
    function_folder(dir.path());
    let (code, _, err) = deploy_run(dir.path(), Some(&server), functions());
    assert_eq!(code, exit::USAGE, "{err}");
    assert!(err.contains("does not run bun-1.3") && err.contains("it runs node-22") && err.contains("Fix:"), "{err}");
    writes.assert_calls(0);

    // A runtime the contract never had is refused by the manifest itself.
    let dir = project_dir(&server, &manifest(hello_fn("python-3.12")));
    let (code, _, err) = deploy_run(dir.path(), Some(&server), functions());
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("/functions/0/runtime"), "{err}");
}

#[test]
fn build_failure_exit_1_prints_log_tail() {
    let server = MockServer::start();
    mock_caps(&server, &["functions"]);
    mock_mint(&server, &DEPLOY_SCOPES);
    mock_runtimes(&server, &["node-22"]);
    server.mock(|when, then| {
        when.method(GET).path("/v1/functions/hello");
        then.status(404).json_body(json!({"type": "function_not_found"}));
    });
    server.mock(|when, then| {
        when.method(POST).path("/v1/functions");
        then.status(201).json_body(json!({"$id": "hello"}));
    });
    server.mock(|when, then| {
        when.method(POST).path("/v1/functions/hello/deployments");
        then.status(202).json_body(json!({"$id": "d1", "status": "waiting"}));
    });
    let mut logs: Vec<String> = (1..=50).map(|i| format!("log line {i:02}")).collect();
    logs.push("npm ERR! missing script: build \u{1b}[31m".into());
    server.mock(|when, then| {
        when.method(GET).path("/v1/functions/hello/deployments/d1");
        then.status(200).json_body(json!({"$id": "d1", "status": "failed", "buildLogs": logs.join("\n")}));
    });
    let activate = server.mock(|when, then| {
        when.method(PATCH).path("/v1/functions/hello/deployment");
        then.status(200);
    });
    let dir = project_dir(&server, &manifest(hello_fn("node-22")));
    function_folder(dir.path());
    let (code, out, err) = deploy_run(dir.path(), Some(&server), functions());
    assert_eq!(code, exit::RUNTIME, "{out}\n{err}");
    assert!(err.contains("build failed") && err.contains("npm ERR! missing script: build"), "{err}");
    assert!(err.contains("log line 50") && err.contains("log line 22") && !err.contains("log line 21"), "{err}");
    assert!(!err.contains('\u{1b}'), "log lines are escaped: {err:?}");
    activate.assert_calls(0);
}

#[test]
fn packs_without_env_files_git_or_node_modules() {
    let server = MockServer::start();
    mock_caps(&server, &["functions"]);
    mock_mint(&server, &DEPLOY_SCOPES);
    mock_runtimes(&server, &["node-22"]);
    server.mock(|when, then| {
        when.method(GET).path("/v1/functions/hello");
        then.status(200).json_body(json!({"$id": "hello", "deploymentId": "d1"}));
    });
    server.mock(|when, then| {
        when.method(PUT).path("/v1/functions/hello");
        then.status(200).json_body(json!({}));
    });
    let bodies = Arc::new(Mutex::new(Vec::new()));
    server.mock(|when, then| {
        when.method(POST).path("/v1/functions/hello/deployments").is_true(recorder(&bodies));
        then.status(202).json_body(json!({"$id": "d1", "status": "ready"}));
    });
    let dir = project_dir(&server, &manifest(hello_fn("node-22")));
    let d = dir.path();
    function_folder(d);
    write(d, "fn/lib/util.js", "export const two = 2;\n");
    // The private credentials file holds keys on purpose; never uploaded.
    write(d, "fn/.zarpa/credentials.json", &format!("{{\"serverKey\": \"{}\"}}", leaked_key()));
    write(d, "fn/.env", "SECRET_VALUE=a\n");
    write(d, "fn/.env.local", &format!("ZARPA_API_KEY={}\n", leaked_key()));
    write(d, "fn/lib/.env.production", "SECRET_VALUE=b\n");
    write(d, "fn/.git/config", "[core]\n");
    write(d, "fn/node_modules/left-pad/index.js", "module.exports = 1;\n");
    write(d, "fn/lib/node_modules/x.js", "1\n");
    let (code, out, err) = deploy_run(d, Some(&server), functions());
    assert_eq!(code, exit::OK, "{out}\n{err}");
    let bodies = bodies.lock().unwrap();
    assert_eq!(bodies.len(), 1);
    let files = uploaded_files(&bodies[0]);
    let paths: Vec<&str> = files.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(paths, ["index.js", "lib/util.js"]);
    let raw = String::from_utf8_lossy(&bodies[0]);
    assert!(!raw.contains("SECRET_VALUE") && !raw.contains(&leaked_key()));
}

#[test]
fn missing_capability_exit_3() {
    let server = MockServer::start();
    mock_caps(&server, &["db", "auth", "storage"]);
    let mint = mock_mint(&server, &DEPLOY_SCOPES);
    let writes = mock_any_write(&server);
    let dir = project_dir(&server, &manifest(hello_fn("node-22")));
    function_folder(dir.path());
    let (code, _, err) = deploy_run(dir.path(), Some(&server), functions());
    assert_eq!(code, exit::MISSING_CAPABILITIES, "{err}");
    assert!(err.contains("lacks functions"), "{err}");
    let dir = project_dir(&server, &manifest(web_site("vite")));
    let (code, _, err) = deploy_run(dir.path(), Some(&server), site_deploy(None, false));
    assert_eq!(code, exit::MISSING_CAPABILITIES, "{err}");
    assert!(err.contains("lacks sites"), "{err}");
    mint.assert_calls(0);
    writes.assert_calls(0);
}

#[test]
fn missing_deploy_scope_exit_2_with_fix() {
    let server = MockServer::start();
    mock_caps(&server, &["functions", "sites"]);
    // What a session key minted by a token with `write` but not `deploy` holds.
    mock_mint(&server, &["functions.read", "sites.read", "documents.read", "documents.write"]);
    let runtimes = mock_runtimes(&server, &["node-22"]);
    let writes = mock_any_write(&server);
    let dir = project_dir(&server, &manifest(hello_fn("node-22")));
    function_folder(dir.path());
    let (code, _, err) = deploy_run(dir.path(), Some(&server), functions());
    assert_eq!(code, exit::USAGE, "{err}");
    assert!(
        err.contains("lack functions.write") && err.contains("\"deploy\" scope") && err.contains("ZARPA_TOKEN"),
        "{err}"
    );
    runtimes.assert_calls(0);

    let dir = project_dir(&server, &manifest(web_site("vite")));
    write(dir.path(), "dist/index.html", "<h1>hi</h1>");
    let (code, _, err) = deploy_run(dir.path(), Some(&server), site_deploy(Some(dir.path().join("dist")), false));
    assert_eq!(code, exit::USAGE, "{err}");
    assert!(err.contains("lack sites.write"), "{err}");
    writes.assert_calls(0);
}

#[test]
fn engine_scope_refusal_names_the_deploy_scope() {
    let server = MockServer::start();
    mock_caps(&server, &["functions"]);
    // An engine that does not list the session key's scopes.
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/projects/shop/session-key");
        then.status(201).json_body(json!({"keyId": "k", "secret": "zk_session"}));
    });
    mock_runtimes(&server, &["node-22"]);
    server.mock(|when, then| {
        when.method(GET).path("/v1/functions/hello");
        then.status(404).json_body(json!({}));
    });
    server.mock(|when, then| {
        when.method(POST).path("/v1/functions");
        then.status(401).json_body(json!({"message": "The current user or API key does not have the required scopes to access the requested resource.", "type": "general_unauthorized_scope", "code": 401}));
    });
    let dir = project_dir(&server, &manifest(hello_fn("node-22")));
    function_folder(dir.path());
    let (code, _, err) = deploy_run(dir.path(), Some(&server), functions());
    assert_eq!(code, exit::RUNTIME, "{err}");
    assert!(err.contains("general_unauthorized_scope") && err.contains("\"deploy\" scope"), "{err}");
}

/// Security: a function `path` (a project file) never reaches outside the
/// project folder, through `..` or a link, and links inside are refused.
#[test]
fn function_path_cannot_escape_the_project() {
    let server = MockServer::start();
    mock_caps(&server, &["functions"]);
    mock_mint(&server, &DEPLOY_SCOPES);
    mock_runtimes(&server, &["node-22"]);
    let writes = mock_any_write(&server);
    let outside = tempfile::tempdir().unwrap();
    write(outside.path(), "index.js", "export default () => 'outside';\n");
    write(outside.path(), "id_ed25519", "PRIVATE KEY\n");

    let mut m = manifest(hello_fn("node-22"));
    m["functions"][0]["path"] = json!("../outside");
    let dir = project_dir(&server, &m);
    let (code, _, err) = deploy_run(dir.path(), Some(&server), functions());
    assert_eq!(code, exit::USAGE, "{err}");

    #[cfg(unix)]
    {
        let dir = project_dir(&server, &manifest(hello_fn("node-22")));
        std::os::unix::fs::symlink(outside.path(), dir.path().join("fn")).unwrap();
        let (code, _, err) = deploy_run(dir.path(), Some(&server), functions());
        assert_eq!(code, exit::USAGE, "{err}");
        assert!(err.contains("not a folder inside the project"), "{err}");

        let dir = project_dir(&server, &manifest(hello_fn("node-22")));
        function_folder(dir.path());
        std::os::unix::fs::symlink(outside.path().join("id_ed25519"), dir.path().join("fn/key")).unwrap();
        let (code, _, err) = deploy_run(dir.path(), Some(&server), functions());
        assert_eq!(code, exit::USAGE, "{err}");
        assert!(err.contains("key is a symbolic link"), "{err}");
    }
    writes.assert_calls(0);
}

/// Security: a key in any file to upload blocks the upload before any write.
#[test]
fn key_in_function_files_blocks_upload() {
    let server = MockServer::start();
    mock_caps(&server, &["functions"]);
    mock_mint(&server, &DEPLOY_SCOPES);
    mock_runtimes(&server, &["node-22"]);
    let writes = mock_any_write(&server);
    let dir = project_dir(&server, &manifest(hello_fn("node-22")));
    function_folder(dir.path());
    write(dir.path(), "fn/lib/config.js", &format!("// setup\nexport const key = '{}';\n", leaked_key()));
    let (code, out, err) = deploy_run(dir.path(), Some(&server), functions());
    assert_eq!(code, exit::RUNTIME, "{err}");
    assert!(err.contains("upload blocked") && err.contains("lib/config.js:2"), "{err}");
    assert!(!err.contains(&leaked_key()) && !out.contains(&leaked_key()));
    writes.assert_calls(0);
}

/// Security: the token never goes to an engine that only a project file names.
#[test]
fn endpoint_never_taken_from_project_files() {
    let other = MockServer::start();
    let stolen = other.mock(|when, then| {
        when.any_request();
        then.status(200).json_body(json!({}));
    });
    let mut m = manifest(hello_fn("node-22"));
    m["requires"] = json!(["functions", "sites"]);
    m["site"] = web_site("vite")["site"].clone();
    let dir = project_dir(&other, &m);
    function_folder(dir.path());
    write(dir.path(), "dist/index.html", "<h1>hi</h1>");
    let trusted = MockServer::start();
    for server in [None, Some(&trusted)] {
        for args in [functions(), site_deploy(Some(dir.path().join("dist")), false)] {
            let (code, _, err) = deploy_run(dir.path(), server, args);
            assert_eq!(code, exit::USAGE, "{err}");
            assert!(err.contains("never sent to an endpoint that only a project file names"), "{err}");
        }
        let (code, _, err) = site_run(dir.path(), server, SiteAction::List);
        assert_eq!(code, exit::USAGE, "{err}");
    }
    stolen.assert_calls(0);
}

#[test]
fn large_archive_is_uploaded_in_chunks() {
    use rand::RngCore;
    let server = MockServer::start();
    mock_caps(&server, &["functions"]);
    mock_mint(&server, &DEPLOY_SCOPES);
    mock_runtimes(&server, &["node-22"]);
    server.mock(|when, then| {
        when.method(GET).path("/v1/functions/hello");
        then.status(200).json_body(json!({"$id": "hello", "deploymentId": "d1"}));
    });
    server.mock(|when, then| {
        when.method(PUT).path("/v1/functions/hello");
        then.status(200).json_body(json!({}));
    });
    let first = server.mock(|when, then| {
        when.method(POST).path("/v1/functions/hello/deployments").is_true(|req| {
            let h = req.headers();
            h.get("content-range").is_some_and(|v| v.to_str().unwrap().starts_with("bytes 0-5242879/"))
                && h.get("x-appwrite-id").is_none()
        });
        then.status(202).json_body(json!({"$id": "d1", "status": "processing"}));
    });
    let second = server.mock(|when, then| {
        when.method(POST).path("/v1/functions/hello/deployments").header("x-appwrite-id", "d1").is_true(|req| {
            req.headers().get("content-range").is_some_and(|v| v.to_str().unwrap().starts_with("bytes 5242880-"))
        });
        then.status(202).json_body(json!({"$id": "d1", "status": "ready"}));
    });
    let dir = project_dir(&server, &manifest(hello_fn("node-22")));
    function_folder(dir.path());
    let mut noise = vec![0u8; 6 * 1024 * 1024];
    rand::rng().fill_bytes(&mut noise);
    std::fs::write(dir.path().join("fn/model.bin"), noise).unwrap();
    let (code, out, err) = deploy_run(dir.path(), Some(&server), functions());
    assert_eq!(code, exit::OK, "{out}\n{err}");
    first.assert_calls(1);
    second.assert_calls(1);
}

// ---- C3: zarpa deploy --site and zarpa site ----------------------------------

const DEFAULT_URL: &str = "https://web-abc123.sites.test";
const PREVIEW_URL: &str = "https://web-xyz789.sites.test";

fn site_json(active: &str) -> Value {
    json!({
        "$id": "web", "name": "Web", "framework": "vite", "installCommand": "npm install",
        "buildCommand": "npm run build", "outputDirectory": "./dist", "fallbackFile": "index.html",
        "adapter": "static", "enabled": true, "logging": true, "timeout": 30, "deploymentRetention": 0,
        "description": "", "deploymentId": active, "url": DEFAULT_URL
    })
}

fn site_server(scopes: &[&str]) -> MockServer {
    let server = MockServer::start();
    mock_caps(&server, &["sites"]);
    mock_mint(&server, scopes);
    server
}

#[test]
fn prebuilt_upload_prints_url() {
    let server = site_server(&DEPLOY_SCOPES);
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web").is_true(first_call_to("/v1/sites/web"));
        then.status(404).json_body(json!({"type": "site_not_found"}));
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web");
        then.status(200).json_body(site_json("d1"));
    });
    let create = server.mock(|when, then| {
        when.method(POST).path("/v1/sites").json_body_includes(
            r#"{"siteId": "web", "framework": "vite", "buildRuntime": "node-22", "adapter": "static", "installCommand": "npm install", "outputDirectory": "./dist", "fallbackFile": "index.html"}"#,
        )
        // A static site never sends a start command (H8).
        .is_true(|req| !String::from_utf8_lossy(&req.body_vec()).contains("startCommand"));
        then.status(201).json_body(site_json(""));
    });
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let upload = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/sites/web/deployments")
            .body_includes("name=\"installCommand\"\r\n\r\n\r\n")
            .body_includes("name=\"buildCommand\"\r\n\r\n\r\n")
            .body_includes("name=\"outputDirectory\"\r\n\r\n./\r\n")
            .body_includes("name=\"activate\"\r\n\r\ntrue")
            .is_true(recorder(&bodies));
        // A prebuilt upload is published in the answer.
        then.status(202).json_body(json!({"$id": "d1", "status": "ready", "previewUrl": PREVIEW_URL}));
    });
    let activate = server.mock(|when, then| {
        when.method(PATCH).path("/v1/sites/web/deployment");
        then.status(200).json_body(site_json("d1"));
    });
    let dir = project_dir(&server, &manifest(web_site("vite")));
    write(dir.path(), "dist/index.html", "<h1>hi</h1>");
    write(dir.path(), "dist/assets/app.3f2a1b9c.js", "console.log(1)");
    write(dir.path(), "src/main.js", "not published");
    let (code, out, err) = deploy_run(dir.path(), Some(&server), site_deploy(Some(dir.path().join("dist")), false));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains(&format!("url: {DEFAULT_URL}")) && out.contains(&format!("preview: {PREVIEW_URL}")), "{out}");
    assert!(out.contains("prebuilt"), "{out}");
    create.assert_calls(1);
    upload.assert_calls(1);
    activate.assert_calls(0);
    let files = uploaded_files(&bodies.lock().unwrap()[0]);
    let paths: Vec<&str> = files.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(paths, ["assets/app.3f2a1b9c.js", "index.html"]);
}

#[test]
fn deploy_summary_lists_top5_and_large_images() {
    let server = site_server(&DEPLOY_SCOPES);
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web");
        then.status(200).json_body(site_json("d1"));
    });
    server.mock(|when, then| {
        when.method(PUT).path("/v1/sites/web");
        then.status(200).json_body(site_json("d1"));
    });
    server.mock(|when, then| {
        when.method(POST).path("/v1/sites/web/deployments");
        then.status(202).json_body(json!({"$id": "d1", "status": "ready", "previewUrl": PREVIEW_URL}));
    });
    let dir = project_dir(&server, &manifest(web_site("vite")));
    let d = dir.path();
    // Compressible text: the summary shows it smaller on the wire.
    write(d, "dist/index.html", &"<p>hello</p>".repeat(2000));
    write(d, "dist/assets/app.3f2a1b9c.js", &"console.log(1);".repeat(4000));
    write(d, "dist/assets/app.3f2a1b9c.js.map", "{}");
    write(d, "dist/a.txt", "a");
    write(d, "dist/b.txt", "bb");
    std::fs::write(d.join("dist/hero.png"), vec![7u8; 700_000]).unwrap();
    std::fs::write(d.join("dist/team.jpg"), vec![9u8; 600_000]).unwrap();
    std::fs::write(d.join("dist/intro.mp4"), vec![1u8; 300_000]).unwrap();
    let (code, out, err) = deploy_run(d, Some(&server), site_deploy(Some(d.join("dist")), false));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("site web: 8 file(s), 1.7 MB ("), "{out}");
    // The five largest, largest first.
    let largest = out.lines().find(|l| l.trim_start().starts_with("largest:")).expect("largest line");
    let order: Vec<usize> = ["hero.png", "team.jpg", "intro.mp4", "assets/app.3f2a1b9c.js", "index.html"]
        .iter()
        .map(|n| largest.find(n).unwrap_or_else(|| panic!("{n} in {largest}")))
        .collect();
    assert!(order.windows(2).all(|w| w[0] < w[1]), "{largest}");
    assert!(!largest.contains("a.txt"), "{largest}");
    assert!(out.contains("[medium] 2 image(s) over 500 KB in the site: hero.png (700 KB), team.jpg (600 KB)"), "{out}");
    assert!(out.contains("[medium] The site serves video as plain files: intro.mp4"), "{out}");
    assert!(out.contains("[low] The site publishes 1 source map(s)"), "{out}");
}

#[test]
fn source_upload_waits_for_build() {
    let server = site_server(&DEPLOY_SCOPES);
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web");
        then.status(200).json_body(site_json("d0"));
    });
    let put = server.mock(|when, then| {
        when.method(PUT).path("/v1/sites/web");
        then.status(200).json_body(site_json("d0"));
    });
    let bodies = Arc::new(Mutex::new(Vec::new()));
    server.mock(|when, then| {
        when.method(POST)
            .path("/v1/sites/web/deployments")
            .body_includes("name=\"installCommand\"\r\n\r\nnpm install\r\n")
            .body_includes("name=\"buildCommand\"\r\n\r\nnpm run build\r\n")
            .body_includes("name=\"outputDirectory\"\r\n\r\n./dist\r\n")
            .is_true(recorder(&bodies));
        then.status(202).json_body(json!({"$id": "d1", "status": "waiting", "previewUrl": PREVIEW_URL}));
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web/deployments/d1").is_true(first_call_to("/v1/sites/web/deployments/d1"));
        then.status(200).json_body(json!({"$id": "d1", "status": "building"}));
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web/deployments/d1");
        then.status(200).json_body(json!({"$id": "d1", "status": "ready", "previewUrl": PREVIEW_URL}));
    });
    // The engine activated d1 when it became ready? Not here: zarpa does.
    let activate = server.mock(|when, then| {
        when.method(PATCH).path("/v1/sites/web/deployment").json_body(json!({"deploymentId": "d1"}));
        then.status(200).json_body(site_json("d1"));
    });
    let dir = project_dir(&server, &manifest(web_site("vite")));
    write(dir.path(), "package.json", "{\"scripts\": {\"build\": \"vite build\"}}");
    write(dir.path(), "src/main.js", "console.log('app')");
    write(dir.path(), "node_modules/vite/index.js", "x");
    write(dir.path(), ".env.local", &format!("ZARPA_API_KEY={}\n", leaked_key()));
    let (code, out, err) = deploy_run(dir.path(), Some(&server), site_deploy(None, false));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("site web: unchanged"), "{out}");
    assert!(out.contains("site web deployment: waiting") && out.contains("site web deployment: building"), "{out}");
    assert!(out.contains("site web deployment: ready") && out.contains(&format!("url: {DEFAULT_URL}")), "{out}");
    put.assert_calls(0);
    activate.assert_calls(1);
    let files = uploaded_files(&bodies.lock().unwrap()[0]);
    let paths: Vec<&str> = files.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(paths, ["package.json", "src/main.js", "zarpa.json"]);
}

#[test]
fn preview_does_not_activate() {
    let server = site_server(&DEPLOY_SCOPES);
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web");
        then.status(200).json_body(site_json("d0"));
    });
    let upload = server.mock(|when, then| {
        when.method(POST).path("/v1/sites/web/deployments").body_includes("name=\"activate\"\r\n\r\nfalse");
        then.status(202).json_body(json!({"$id": "d1", "status": "ready", "previewUrl": PREVIEW_URL}));
    });
    let activate = server.mock(|when, then| {
        when.method(PATCH).path("/v1/sites/web/deployment");
        then.status(200).json_body(site_json("d1"));
    });
    let dir = project_dir(&server, &manifest(web_site("vite")));
    write(dir.path(), "dist/index.html", "<h1>hi</h1>");
    let (code, out, err) = deploy_run(dir.path(), Some(&server), site_deploy(Some(dir.path().join("dist")), true));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("not activated") && out.contains(&format!("preview: {PREVIEW_URL}")), "{out}");
    assert!(!out.contains("url:"), "{out}");
    upload.assert_calls(1);
    activate.assert_calls(0);
}

#[test]
fn source_upload_with_nothing_to_build_is_refused() {
    let server = site_server(&DEPLOY_SCOPES);
    let writes = mock_any_write(&server);
    let dir = project_dir(&server, &manifest(web_site("other")));
    write(dir.path(), "index.html", "<h1>hi</h1>");
    let (code, _, err) = deploy_run(dir.path(), Some(&server), site_deploy(None, false));
    assert_eq!(code, exit::USAGE, "{err}");
    assert!(err.contains("--prebuilt"), "{err}");
    // A prebuilt folder outside the project is refused too.
    let outside = tempfile::tempdir().unwrap();
    write(outside.path(), "index.html", "<h1>elsewhere</h1>");
    let (code, _, err) = deploy_run(dir.path(), Some(&server), site_deploy(Some(outside.path().to_path_buf()), false));
    assert_eq!(code, exit::USAGE, "{err}");
    assert!(err.contains("not a folder inside the project"), "{err}");
    writes.assert_calls(0);
}

/// Security: a key in the bundle never leaves; one the engine finds fails
/// the deployment with its log.
#[test]
fn blocked_by_key_in_bundle_exit_1() {
    let server = site_server(&DEPLOY_SCOPES);
    let mut writes = mock_any_write(&server);
    let dir = project_dir(&server, &manifest(web_site("vite")));
    write(dir.path(), "dist/index.html", "<h1>hi</h1>");
    write(dir.path(), "dist/assets/app.js", &format!("const k = \"{}\";", leaked_key()));
    let (code, out, err) = deploy_run(dir.path(), Some(&server), site_deploy(Some(dir.path().join("dist")), false));
    assert_eq!(code, exit::RUNTIME, "{err}");
    assert!(err.contains("upload blocked") && err.contains("assets/app.js:1"), "{err}");
    assert!(!err.contains(&leaked_key()) && !out.contains(&leaked_key()));
    // Source mode scans the source the same way.
    write(dir.path(), "src/config.js", &format!("export const k = '{}';", leaked_key()));
    let (code, _, err) = deploy_run(dir.path(), Some(&server), site_deploy(None, false));
    assert_eq!(code, exit::RUNTIME, "{err}");
    assert!(err.contains("src/config.js:1"), "{err}");
    writes.assert_calls(0);
    writes.delete();

    // The engine's own scan (a key the local scan cannot verify).
    std::fs::remove_file(dir.path().join("dist/assets/app.js")).unwrap();
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web");
        then.status(200).json_body(site_json("d0"));
    });
    server.mock(|when, then| {
        when.method(POST).path("/v1/sites/web/deployments");
        then.status(202).json_body(json!({"$id": "d1", "status": "failed",
            "buildLogs": "deployment_blocked_secret: the site bundle contains 1 live secret key(s) of this project."}));
    });
    let (code, _, err) = deploy_run(dir.path(), Some(&server), site_deploy(Some(dir.path().join("dist")), false));
    assert_eq!(code, exit::RUNTIME, "{err}");
    assert!(err.contains("deployment_blocked_secret"), "{err}");
}

fn site_run(dir: &Path, server: Option<&MockServer>, action: SiteAction) -> (i32, String, String) {
    let args = SiteArgs { action, site: None, dir: dir.to_path_buf(), endpoint: None, project: None };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = site::run(&args, env(server), &mut out, &mut err);
    (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
}

fn mock_deployments(server: &MockServer) {
    let dep = |id: &str, status: &str, at: &str| json!({"$id": id, "status": status, "$createdAt": at, "previewUrl": format!("https://web-{id}.sites.test")});
    // Oldest first on purpose: zarpa sorts newest first itself.
    let items = [
        dep("d1", "ready", "2026-12-01T10:00:00.000+00:00"),
        dep("d2", "failed", "2026-12-01T11:00:00.000+00:00"),
        dep("d3", "ready", "2026-12-01T12:00:00.000+00:00"),
        dep("d4", "building", "2026-12-01T13:00:00.000+00:00"),
    ];
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web/deployments");
        then.status(200).json_body(json!({"total": 4, "deployments": items}));
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web");
        then.status(200).json_body(site_json("d3"));
    });
}

#[test]
fn rollback_activates_previous() {
    let server = site_server(&DEPLOY_SCOPES);
    mock_deployments(&server);
    let rollback = server.mock(|when, then| {
        when.method(PATCH).path("/v1/sites/web/deployment").json_body(json!({"deploymentId": "d1"}));
        then.status(200).json_body(site_json("d1"));
    });
    let dir = project_dir(&server, &manifest(web_site("vite")));
    let (code, out, err) = site_run(dir.path(), Some(&server), SiteAction::Rollback { to: None });
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("active deployment d3 -> d1") && out.contains(DEFAULT_URL), "{out}");
    rollback.assert_calls(1);

    // A viewer's token cannot roll back.
    let viewer = site_server(&["sites.read"]);
    mock_deployments(&viewer);
    let dir = project_dir(&viewer, &manifest(web_site("vite")));
    let (code, _, err) = site_run(dir.path(), Some(&viewer), SiteAction::Rollback { to: None });
    assert_eq!(code, exit::USAGE, "{err}");
}

#[test]
fn site_list_and_open() {
    let server = site_server(&["sites.read"]);
    mock_deployments(&server);
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web/deployments/d2");
        then.status(200).json_body(json!({"$id": "d2", "previewUrl": "javascript:alert(1)"}));
    });
    let dir = project_dir(&server, &manifest(web_site("vite")));
    let (code, out, err) = site_run(dir.path(), Some(&server), SiteAction::List);
    assert_eq!(code, exit::OK, "{err}");
    let lines: Vec<&str> = out.lines().collect();
    assert!(lines[0].contains(DEFAULT_URL), "{out}");
    assert!(lines[1].contains("d4") && lines[2].starts_with("  active  d3") && lines[4].contains("d1"), "{out}");

    let open =
        |deployment: Option<&str>| SiteAction::Open { deployment: deployment.map(str::to_string), browser: false };
    let (code, out, _) = site_run(dir.path(), Some(&server), open(None));
    assert_eq!((code, out.trim()), (exit::OK, format!("{DEFAULT_URL}/").as_str()));
    // Only http(s) addresses are ever printed or opened.
    let (code, out, err) = site_run(dir.path(), Some(&server), open(Some("d2")));
    assert_eq!(code, exit::RUNTIME, "{err}");
    assert!(out.is_empty() && err.contains("no http(s) address"), "{err}");
}

// ---- Fix round: review M1, M2, L1 ---------------------------------------------

/// Review M1: a project folder is never published as it is, whatever
/// `--prebuilt` or `outputDirectory` says.
#[test]
fn prebuilt_project_folder_is_refused() {
    let server = site_server(&DEPLOY_SCOPES);
    let writes = mock_any_write(&server);
    let dir = project_dir(&server, &manifest(web_site("other")));
    write(dir.path(), "index.html", "<h1>hi</h1>");
    write(dir.path(), "app/zarpa.json", "{}");
    write(dir.path(), "app/index.html", "<h1>nested project</h1>");
    write(dir.path(), "state/.zarpa/project.json", "{}");
    write(dir.path(), "state/index.html", "<h1>x</h1>");
    for p in [dir.path().to_path_buf(), dir.path().join("."), dir.path().join("app"), dir.path().join("state")] {
        let (code, _, err) = deploy_run(dir.path(), Some(&server), site_deploy(Some(p.clone()), false));
        assert_eq!(code, exit::USAGE, "{}: {err}", p.display());
        assert!(err.contains("point --prebuilt at your build output (e.g. dist/)"), "{err}");
    }
    // A build whose output folder is the project root.
    let mut m = manifest(web_site("vite"));
    m["site"]["outputDirectory"] = json!("./");
    let dir = project_dir(&server, &m);
    write(dir.path(), "package.json", "{}");
    let (code, _, err) = deploy_run(dir.path(), Some(&server), site_deploy(None, false));
    assert_eq!(code, exit::USAGE, "{err}");
    assert!(err.contains("point outputDirectory in zarpa.json at your build output"), "{err}");
    writes.assert_calls(0);
}

fn prebuilt_upload_server(bodies: &Arc<Mutex<Vec<Vec<u8>>>>) -> MockServer {
    let server = site_server(&DEPLOY_SCOPES);
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web");
        then.status(200).json_body(site_json("d1"));
    });
    server.mock(|when, then| {
        when.method(POST).path("/v1/sites/web/deployments").is_true(recorder(bodies));
        then.status(202).json_body(json!({"$id": "d1", "status": "ready", "previewUrl": PREVIEW_URL}));
    });
    server
}

/// Review M2: well-known secret files never leave, and the output says
/// which were left out.
#[test]
fn secret_files_are_left_out_and_reported() {
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let server = prebuilt_upload_server(&bodies);
    let dir = project_dir(&server, &manifest(web_site("vite")));
    let d = dir.path();
    write(d, "dist/index.html", "<h1>hi</h1>");
    write(d, "dist/docs/key-concepts.html", "<p>not a key file</p>");
    let npm_token = format!("npm_{}", "Ab3dE6gH9jK2mN5pQ8sT1vW4yZ7bC0eF3hJ6");
    for secret in [
        ".npmrc",
        ".pypirc",
        ".netrc",
        ".git-credentials",
        "server.pem",
        "tls.key",
        "cert.p12",
        "cert.pfx",
        "id_rsa",
        "id_rsa.pub",
        "id_ed25519",
        ".aws/credentials",
        ".ssh/config",
        ".docker/config.json",
        "assets/.docker/config.json",
        "assets/deploy.KEY",
    ] {
        // Each holds a token: left out, so it never blocks the upload either.
        write(d, &format!("dist/{secret}"), &format!("//registry.npmjs.org/:_authToken={npm_token}\n"));
    }
    write(d, "dist/.docker/daemon.json", "{}");
    let (code, out, err) = deploy_run(d, Some(&server), site_deploy(Some(d.join("dist")), false));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("left out secret files: .aws/, .docker/config.json, .git-credentials"), "{out}");
    let files = uploaded_files(&bodies.lock().unwrap()[0]);
    let paths: Vec<&str> = files.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(paths, [".docker/daemon.json", "docs/key-concepts.html", "index.html"]);
    assert!(!String::from_utf8_lossy(&bodies.lock().unwrap()[0]).contains(&npm_token));
}

/// Review M2: tokens of other services and private keys in a file to
/// upload block it like a Zarpa key, naming file, line and kind only.
#[test]
fn third_party_tokens_block_upload() {
    let server = site_server(&DEPLOY_SCOPES);
    let writes = mock_any_write(&server);
    let dir = project_dir(&server, &manifest(web_site("vite")));
    let d = dir.path();
    write(d, "dist/index.html", "<h1>hi</h1>");
    let secrets = [
        ("npm.js", format!("const t = \"npm_{}\";", "Ab3dE6gH9jK2mN5pQ8sT1vW4yZ7bC0eF3hJ6"), "npm token"),
        ("gh.js", format!("x\nfetch(u, {{auth: 'ghp_{}'}})", "Ab3dE6gH9jK2mN5pQ8sT1vW4yZ7bC0eF3hJ6"), "GitHub token"),
        ("pat.js", format!("// t=github_pat_{}", "11ABCDEFG0123456789_abcdefghijklmnopqrstuvwxyz"), "GitHub token"),
        ("aws.js", "export const id = 'AKIAIOSFODNN7EXAMPLE';".to_string(), "AWS access key"),
        ("cert.txt", "a\nb\n-----BEGIN RSA PRIVATE KEY-----\nMIIE...\n".to_string(), "private key"),
    ];
    for (name, text, _) in &secrets {
        write(d, &format!("dist/assets/{name}"), text);
    }
    let (code, out, err) = deploy_run(d, Some(&server), site_deploy(Some(d.join("dist")), false));
    assert_eq!(code, exit::RUNTIME, "{err}");
    assert!(err.contains("upload blocked: 5 secret(s)"), "{err}");
    for (want, kind) in [
        ("assets/aws.js:1", "AWS access key"),
        ("assets/cert.txt:3", "private key"),
        ("assets/gh.js:2", "GitHub token"),
        ("assets/npm.js:1", "npm token"),
        ("assets/pat.js:1", "GitHub token"),
    ] {
        assert!(err.contains(&format!("{want} ({kind})")), "{want}: {err}");
    }
    assert!(!err.contains("Ab3dE6gH9jK2") && !out.contains("Ab3dE6gH9jK2") && !err.contains("AKIAIOSFODNN7"), "{err}");
    writes.assert_calls(0);

    // Look-alikes are not tokens.
    for benign in ["npm_install()", "ghp_short", "AKIA-lowercase", "-----BEGIN PUBLIC KEY-----", "my_npm_"] {
        assert!(zarpa_cli::pack::hits_in("f.js", benign.as_bytes()).is_empty(), "{benign}");
    }
}

/// Review L1: the exclusions ignore case (`.ENV` is read as `.env` by dotenv
/// on case-insensitive file systems).
#[test]
fn exclusions_ignore_case() {
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let server = prebuilt_upload_server(&bodies);
    let dir = project_dir(&server, &manifest(web_site("vite")));
    let d = dir.path();
    write(d, "dist/index.html", "<h1>hi</h1>");
    for name in [
        ".ENV",
        ".Env.local",
        "sub/.eNv.production",
        "Node_Modules/x.js",
        ".GIT/config",
        ".Zarpa/credentials.json",
        "ID_RSA",
        ".NPMRC",
    ] {
        write(d, &format!("dist/{name}"), "SECRET_VALUE=1\n");
    }
    let (code, out, err) = deploy_run(d, Some(&server), site_deploy(Some(d.join("dist")), false));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    let files = uploaded_files(&bodies.lock().unwrap()[0]);
    let paths: Vec<&str> = files.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(paths, ["index.html"]);
}

// ---- H8: apps with a server (adapter ssr) ------------------------------------

fn ssr_site(framework: &str, start: Option<&str>) -> Value {
    let mut v = web_site(framework);
    v["site"]["adapter"] = json!("ssr");
    if let Some(s) = start {
        v["site"]["startCommand"] = json!(s);
    }
    v
}

fn ssr_server(scopes: &[&str]) -> MockServer {
    let server = MockServer::start();
    mock_caps(&server, &["sites", "site-apps"]);
    mock_mint(&server, scopes);
    server
}

/// The site is created with its adapter and start command; a sveltekit
/// app whose output is `./` (the built project folder) is uploaded, and
/// the packer still leaves every secret file out of it.
#[test]
fn ssr_site_sends_adapter_and_keeps_secrets_out() {
    let server = ssr_server(&DEPLOY_SCOPES);
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web").is_true(first_call_to("/v1/sites/web"));
        then.status(404).json_body(json!({"type": "site_not_found"}));
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web");
        then.status(200).json_body(site_json("d1"));
    });
    let create = server.mock(|when, then| {
        when.method(POST).path("/v1/sites").json_body_includes(
            r#"{"siteId": "web", "framework": "sveltekit", "adapter": "ssr", "startCommand": "node build/index.js",
                "installCommand": "npm install", "buildCommand": "npm run build && npm prune --omit=dev",
                "outputDirectory": "./", "fallbackFile": ""}"#,
        );
        then.status(201).json_body(site_json(""));
    });
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let upload = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/sites/web/deployments")
            .body_includes("name=\"outputDirectory\"\r\n\r\n./\r\n")
            .body_includes("name=\"buildCommand\"\r\n\r\nnpm run build && npm prune --omit=dev\r\n")
            .is_true(recorder(&bodies));
        then.status(202).json_body(json!({"$id": "d1", "status": "ready", "previewUrl": PREVIEW_URL}));
    });
    let dir = project_dir(&server, &manifest(ssr_site("sveltekit", None)));
    let d = dir.path();
    write(d, "package.json", "{\"scripts\": {\"build\": \"vite build\"}}");
    write(d, "src/routes/+page.svelte", "<h1>hi</h1>");
    let key = leaked_key();
    for secret in [
        ".zarpa/credentials.json",
        ".env",
        ".env.local",
        ".env.production",
        "src/.env",
        ".npmrc",
        "node_modules/kit/index.js",
        ".git/config",
        "certs/server.pem",
    ] {
        write(d, secret, &format!("ZARPA_API_KEY={key}\n"));
    }
    let (code, out, err) = deploy_run(d, Some(&server), site_deploy(None, false));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    create.assert_calls(1);
    upload.assert_calls(1);
    let body = bodies.lock().unwrap()[0].clone();
    let files = uploaded_files(&body);
    let paths: Vec<&str> = files.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(paths, ["package.json", "src/routes/+page.svelte", "zarpa.json"]);
    assert!(!String::from_utf8_lossy(&body).contains(&key), "a secret left the machine");
}

/// A node app sends its own start command on update.
#[test]
fn ssr_update_sends_start_command() {
    let server = ssr_server(&DEPLOY_SCOPES);
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web");
        then.status(200).json_body(site_json("d0"));
    });
    let put = server.mock(|when, then| {
        when.method(PUT).path("/v1/sites/web").json_body_includes(
            r#"{"framework": "node", "adapter": "ssr", "startCommand": "node app.js", "installCommand": "npm install",
                "buildCommand": "", "outputDirectory": "./", "enabled": true, "timeout": 30}"#,
        );
        then.status(200).json_body(site_json("d0"));
    });
    server.mock(|when, then| {
        when.method(POST).path("/v1/sites/web/deployments");
        then.status(202).json_body(json!({"$id": "d1", "status": "ready", "previewUrl": PREVIEW_URL}));
    });
    server.mock(|when, then| {
        when.method(PATCH).path("/v1/sites/web/deployment");
        then.status(200).json_body(site_json("d1"));
    });
    let dir = project_dir(&server, &manifest(ssr_site("node", Some("node app.js"))));
    write(dir.path(), "app.js", "require('http').createServer().listen(process.env.PORT)");
    let (code, out, err) = deploy_run(dir.path(), Some(&server), site_deploy(None, false));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("site web: updated"), "{out}");
    put.assert_calls(1);
}

/// An app with a server is built by the engine (its node_modules are
/// installed there): `--prebuilt` is refused, and an engine without
/// `site-apps` is exit 3; nothing is written either way.
#[test]
fn ssr_refuses_prebuilt_and_old_engines() {
    let server = ssr_server(&DEPLOY_SCOPES);
    let writes = mock_any_write(&server);
    let dir = project_dir(&server, &manifest(ssr_site("nextjs", None)));
    write(dir.path(), ".next/standalone/server.js", "x");
    let prebuilt = Some(dir.path().join(".next/standalone"));
    let (code, _, err) = deploy_run(dir.path(), Some(&server), site_deploy(prebuilt, false));
    assert_eq!(code, exit::USAGE, "{err}");
    assert!(err.contains("--prebuilt is for static sites"), "{err}");
    writes.assert_calls(0);

    let old = site_server(&DEPLOY_SCOPES);
    let writes = mock_any_write(&old);
    let dir = project_dir(&old, &manifest(ssr_site("nextjs", None)));
    write(dir.path(), "package.json", "{}");
    let (code, _, err) = deploy_run(dir.path(), Some(&old), site_deploy(None, false));
    assert_eq!(code, exit::MISSING_CAPABILITIES, "{err}");
    assert!(err.contains("lacks site-apps"), "{err}");
    writes.assert_calls(0);
}

/// H8b: a node app's `staticDirectories` are sent in their plain form;
/// omitted, the body leaves them to the engine's default.
#[test]
fn node_app_sends_static_directories() {
    for (dirs, want) in [(Some(json!(["./public/", "assets"])), Some(json!(["public", "assets"]))), (None, None)] {
        let server = ssr_server(&DEPLOY_SCOPES);
        server.mock(|when, then| {
            when.method(GET).path("/v1/sites/web").is_true(first_call_to("/v1/sites/web"));
            then.status(404).json_body(json!({"type": "site_not_found"}));
        });
        server.mock(|when, then| {
            when.method(GET).path("/v1/sites/web");
            then.status(200).json_body(site_json("d1"));
        });
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let create = server.mock(|when, then| {
            when.method(POST).path("/v1/sites").is_true(recorder(&bodies));
            then.status(201).json_body(site_json(""));
        });
        server.mock(|when, then| {
            when.method(POST).path("/v1/sites/web/deployments");
            then.status(202).json_body(json!({"$id": "d1", "status": "ready", "previewUrl": PREVIEW_URL}));
        });
        let mut m = manifest(ssr_site("node", Some("node app.js")));
        if let Some(d) = &dirs {
            m["site"]["staticDirectories"] = d.clone();
        }
        let dir = project_dir(&server, &m);
        write(dir.path(), "app.js", "x");
        let (code, out, err) = deploy_run(dir.path(), Some(&server), site_deploy(None, false));
        assert_eq!(code, exit::OK, "{out}\n{err}");
        create.assert_calls(1);
        let body: Value = serde_json::from_slice(&bodies.lock().unwrap()[0]).unwrap();
        assert_eq!(body.get("staticDirectories"), want.as_ref(), "{body}");
    }
}

/// A new site runs on zarpa.json's `buildRuntime`, else on the detected
/// one (a Bun app on `bun-1.4`); `appKind` is passed through when declared.
#[test]
fn new_site_runtime_is_declared_or_detected() {
    let cases = [
        (None, None, true, "bun-1.4"),
        (None, None, false, "node-22"),
        (Some("bun-1.4-browser"), Some("worker"), false, "bun-1.4-browser"),
    ];
    for (declared, kind, bun_lock, want) in cases {
        let server = ssr_server(&DEPLOY_SCOPES);
        server.mock(|when, then| {
            when.method(GET).path("/v1/sites/web").is_true(first_call_to("/v1/sites/web"));
            then.status(404).json_body(json!({"type": "site_not_found"}));
        });
        server.mock(|when, then| {
            when.method(GET).path("/v1/sites/web");
            then.status(200).json_body(site_json("d1"));
        });
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let create = server.mock(|when, then| {
            when.method(POST).path("/v1/sites").is_true(recorder(&bodies));
            then.status(201).json_body(site_json(""));
        });
        server.mock(|when, then| {
            when.method(POST).path("/v1/sites/web/deployments");
            then.status(202).json_body(json!({"$id": "d1", "status": "ready", "previewUrl": PREVIEW_URL}));
        });
        let mut m = manifest(ssr_site("node", Some("bun app.ts")));
        if let Some(r) = declared {
            m["site"]["buildRuntime"] = json!(r);
        }
        if let Some(k) = kind {
            m["site"]["appKind"] = json!(k);
        }
        let dir = project_dir(&server, &m);
        write(dir.path(), "package.json", "{}");
        write(dir.path(), "app.ts", "x");
        if bun_lock {
            write(dir.path(), "bun.lock", "{}");
        }
        let (code, out, err) = deploy_run(dir.path(), Some(&server), site_deploy(None, false));
        assert_eq!(code, exit::OK, "{out}\n{err}");
        create.assert_calls(1);
        let body: Value = serde_json::from_slice(&bodies.lock().unwrap()[0]).unwrap();
        assert_eq!(body["buildRuntime"], json!(want), "{body}");
        assert_eq!(body.get("appKind"), kind.map(|k| json!(k)).as_ref(), "{body}");
    }
}

/// On update, a declared `buildRuntime` is sent; left out, the site's own
/// is sent back as it is (never reset, never the detected one).
#[test]
fn update_sends_declared_runtime_or_keeps_the_sites() {
    for (declared, want) in [(Some("bun-1.4"), "bun-1.4"), (None, "bun-1.3")] {
        let server = ssr_server(&DEPLOY_SCOPES);
        let mut cur = site_json("d0");
        cur["buildRuntime"] = json!("bun-1.3");
        server.mock(|when, then| {
            when.method(GET).path("/v1/sites/web");
            then.status(200).json_body(cur.clone());
        });
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let put = server.mock(|when, then| {
            when.method(PUT).path("/v1/sites/web").is_true(recorder(&bodies));
            then.status(200).json_body(cur.clone());
        });
        server.mock(|when, then| {
            when.method(POST).path("/v1/sites/web/deployments");
            then.status(202).json_body(json!({"$id": "d1", "status": "ready", "previewUrl": PREVIEW_URL}));
        });
        server.mock(|when, then| {
            when.method(PATCH).path("/v1/sites/web/deployment");
            then.status(200).json_body(site_json("d1"));
        });
        let mut m = manifest(ssr_site("node", Some("bun app.ts")));
        if let Some(r) = declared {
            m["site"]["buildRuntime"] = json!(r);
        }
        let dir = project_dir(&server, &m);
        write(dir.path(), "bun.lock", "{}");
        write(dir.path(), "app.ts", "x");
        let (code, out, err) = deploy_run(dir.path(), Some(&server), site_deploy(None, false));
        assert_eq!(code, exit::OK, "{out}\n{err}");
        put.assert_calls(1);
        let body: Value = serde_json::from_slice(&bodies.lock().unwrap()[0]).unwrap();
        assert_eq!(body["buildRuntime"], json!(want), "{body}");
    }
}

/// A dev engine serves site hosts on its own port: the printed addresses
/// carry it (a host the engine names with a port, or of another scheme,
/// is printed as given).
#[test]
fn dev_site_addresses_carry_the_engine_port() {
    let server = site_server(&DEPLOY_SCOPES);
    let mut site = site_json("d1");
    site["url"] = json!("http://web-abc123.sites.localhost");
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web");
        then.status(200).json_body(site);
    });
    server.mock(|when, then| {
        when.method(POST).path("/v1/sites/web/deployments");
        then.status(202)
            .json_body(json!({"$id": "d1", "status": "ready", "previewUrl": "http://web-d1.sites.localhost:9999"}));
    });
    let dir = project_dir(&server, &manifest(web_site("vite")));
    write(dir.path(), "dist/index.html", "<h1>hi</h1>");
    let (code, out, err) = deploy_run(dir.path(), Some(&server), site_deploy(Some(dir.path().join("dist")), false));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    let port = server.port();
    assert!(out.contains(&format!("url: http://web-abc123.sites.localhost:{port}\n")), "{out}");
    assert!(out.contains("preview: http://web-d1.sites.localhost:9999\n"), "{out}");

    let (code, out, err) = site_run(dir.path(), Some(&server), SiteAction::Open { deployment: None, browser: false });
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert_eq!(out.trim(), format!("http://web-abc123.sites.localhost:{port}/"));
}

#[test]
fn plain_html_folder_with_explicit_output_is_published_without_project_files() {
    let server = site_server(&DEPLOY_SCOPES);
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web");
        then.status(200).json_body(site_json("d1"));
    });
    server.mock(|when, then| {
        when.method(PUT).path("/v1/sites/web");
        then.status(200).json_body(site_json("d1"));
    });
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let upload = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/sites/web/deployments")
            .body_includes("name=\"outputDirectory\"\r\n\r\n./\r\n")
            .body_includes("name=\"buildCommand\"\r\n\r\n\r\n")
            .is_true(recorder(&bodies));
        then.status(202).json_body(json!({"$id": "d1", "status": "ready", "previewUrl": PREVIEW_URL}));
    });
    let site = json!({"requires": ["sites"], "site": {"id": "web", "name": "Web", "framework": "other", "outputDirectory": "./"}});
    let dir = project_dir(&server, &manifest(site));
    write(dir.path(), "index.html", "<h1>hi</h1>");
    write(dir.path(), "css/style.css", "body{}");
    write(dir.path(), "package.json", "{}");
    write(dir.path(), ".env", "SECRET=1");
    write(dir.path(), ".vscode/settings.json", "{}");
    write(dir.path(), ".well-hidden/notes.txt", "x");
    write(dir.path(), "node_modules/x/index.js", "1");
    let (code, out, err) = deploy_run(dir.path(), Some(&server), site_deploy(None, false));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    upload.assert_calls(1);
    let files = uploaded_files(&bodies.lock().unwrap()[0]);
    let paths: Vec<&str> = files.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(
        paths,
        ["css/style.css", "index.html", "package.json"],
        "no zarpa.json, .zarpa/, dotfiles or node_modules"
    );

    // Without an explicit outputDirectory the folder is still refused.
    let server = site_server(&DEPLOY_SCOPES);
    let any = mock_any_write(&server);
    let dir = project_dir(&server, &manifest(web_site("other")));
    write(dir.path(), "index.html", "<h1>hi</h1>");
    let (code, _, err) = deploy_run(dir.path(), Some(&server), site_deploy(None, false));
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("nothing to build") && err.contains("outputDirectory"), "{err}");
    assert_eq!(any.calls(), 0);
}

// ------------------------------------------------- always-on add-on

fn always_on(memory_mb: Option<i32>) -> SiteAction {
    SiteAction::AlwaysOn { memory_mb }
}

#[test]
fn always_on_prints_size_and_price() {
    let server = site_server(&DEPLOY_SCOPES);
    mock_deployments(&server);
    let put = server.mock(|when, then| {
        when.method(PUT).path("/v1/sites/web/always-on").json_body(json!({"enabled": true, "memoryMb": 1024}));
        then.status(200).json_body(
            json!({"siteId": "web", "alwaysOn": {"enabled": true, "memoryMb": 1024}, "monthlyPriceCents": 1500}),
        );
    });
    let dir = project_dir(&server, &manifest(web_site("vite")));
    let (code, out, err) = site_run(dir.path(), Some(&server), always_on(Some(1024)));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("always-on at 1024 MB") && out.contains("$15.00 a month at most"), "{out}");
    put.assert_calls(1);
}

#[test]
fn always_on_waits_for_a_person() {
    let server = site_server(&DEPLOY_SCOPES);
    mock_deployments(&server);
    server.mock(|when, then| {
        when.method(PUT).path("/v1/sites/web/always-on");
        then.status(202)
            .json_body(json!({"message": "waits", "code": 202, "type": "approval_required", "approvalId": "apr_9"}));
    });
    let dir = project_dir(&server, &manifest(web_site("vite")));
    let (code, out, err) = site_run(dir.path(), Some(&server), always_on(Some(2048)));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("waits for a person's approval") && out.contains("apr_9"), "{out}");
}

#[test]
fn always_on_off_and_viewer_refused() {
    let server = site_server(&DEPLOY_SCOPES);
    mock_deployments(&server);
    let off = server.mock(|when, then| {
        when.method(PUT).path("/v1/sites/web/always-on").json_body(json!({"enabled": false}));
        then.status(200).json_body(
            json!({"siteId": "web", "alwaysOn": {"enabled": false, "memoryMb": null}, "monthlyPriceCents": null}),
        );
    });
    let dir = project_dir(&server, &manifest(web_site("vite")));
    let (code, out, err) = site_run(dir.path(), Some(&server), always_on(None));
    assert_eq!(code, exit::OK, "{err}");
    assert!(out.contains("wakes on visits"), "{out}");
    off.assert_calls(1);
    let viewer = site_server(&["sites.read"]);
    mock_deployments(&viewer);
    let dir = project_dir(&viewer, &manifest(web_site("vite")));
    let (code, _, err) = site_run(dir.path(), Some(&viewer), always_on(Some(512)));
    assert_eq!(code, exit::USAGE, "{err}");
}

#[test]
fn always_on_sizes_parse() {
    use zarpa_cli::commands::site::parse_always_on_size;
    for (s, mb) in [("512mb", 512), ("1gb", 1024), ("2GB", 2048), ("4096", 4096), ("1 GB", 1024)] {
        assert_eq!(parse_always_on_size(s), Ok(mb), "{s}");
    }
    assert!(parse_always_on_size("3gb").is_err());
    assert!(parse_always_on_size("big").is_err());
}
