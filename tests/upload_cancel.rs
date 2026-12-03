//! Review M3: a chunked upload that stops half way (a failed chunk, Ctrl-C,
//! SIGTERM) is deleted on the engine, so it never holds one of the two
//! upload slots of its function for 24 hours. Its own test binary: the
//! upload in progress is recorded per process.
use httpmock::prelude::*;
use httpmock::{Mock, MockServer};
use rand::RngCore;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;
use zarpa_cli::commands::CliEnv;
use zarpa_cli::commands::deploy::{self, DeployArgs};
use zarpa_cli::commands::hosting::Wait;
use zarpa_cli::endpoint::Endpoint;
use zarpa_cli::envfile::ProjectFile;
use zarpa_cli::exit;
use zarpa_cli::http::Secret;
use zarpa_cli::locale::Locale;
use zarpa_cli::proof::Proofs;

/// The tests share the process-wide record of the upload in progress.
static SERIAL: Mutex<()> = Mutex::new(());

const DELETE_PATH: &str = "/v1/functions/hello/deployments/d1";

/// A project with function `hello` whose folder packs to more than one
/// chunk, its engine mocks up to the second chunk, and its config folder.
fn setup(server: &MockServer) -> (tempfile::TempDir, tempfile::TempDir) {
    let config = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/manifests/valid_min.json");
    let mut m: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    m["requires"] = json!(["functions"]);
    m["functions"] = json!([{"id": "hello", "name": "Hello", "path": "fn", "runtime": "node-22",
                             "entrypoint": "index.js", "execute": ["users"]}]);
    std::fs::write(dir.path().join("zarpa.json"), m.to_string()).unwrap();
    std::fs::create_dir_all(dir.path().join("fn")).unwrap();
    std::fs::write(dir.path().join("fn/index.js"), "export default () => 1;\n").unwrap();
    let mut noise = vec![0u8; 6 * 1024 * 1024];
    rand::rng().fill_bytes(&mut noise);
    std::fs::write(dir.path().join("fn/model.bin"), noise).unwrap();
    ProjectFile { endpoint: server.base_url(), project_id: "shop".into(), org_id: "o".into(), pending: false }
        .write(dir.path())
        .unwrap();
    let ep = Endpoint::parse(&server.base_url()).unwrap();
    Proofs::new(config.path()).record("shop", "o", &ep, dir.path()).unwrap();

    server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/capabilities");
        then.status(200).json_body(json!({"capabilities": ["functions"]}));
    });
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/projects/shop/session-key");
        then.status(201).json_body(json!({"secret": "zk_session", "scopes": ["functions.read", "functions.write"]}));
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/functions/runtimes");
        then.status(200).json_body(json!({"runtimes": [{"$id": "node-22"}]}));
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/functions/hello");
        then.status(200).json_body(json!({"$id": "hello", "deploymentId": "d0"}));
    });
    server.mock(|when, then| {
        when.method(PUT).path("/v1/functions/hello");
        then.status(200).json_body(json!({}));
    });
    server.mock(|when, then| {
        when.method(POST)
            .path("/v1/functions/hello/deployments")
            .is_true(|req| req.headers().get("x-appwrite-id").is_none());
        then.status(202).json_body(json!({"$id": "d1", "status": "processing"}));
    });
    (dir, config)
}

fn mock_delete(server: &MockServer) -> Mock<'_> {
    server.mock(|when, then| {
        when.method(DELETE)
            .path(DELETE_PATH)
            .header("x-appwrite-key", "zk_session")
            .header("x-appwrite-project", "shop");
        then.status(204);
    })
}

fn run(dir: &Path, config: &Path, server: &MockServer) -> (i32, String, String) {
    let args = DeployArgs {
        functions: true,
        dir: dir.to_path_buf(),
        wait: Wait { interval: Duration::from_millis(1), timeout: Duration::from_secs(5) },
        ..DeployArgs::default()
    };
    let env = CliEnv {
        token: Ok(Secret::new(format!("zat_{}", "d4".repeat(24)))),
        token_endpoint: None,
        endpoint: Some(server.base_url()),
        config_dir: Some(config.to_path_buf()),
        locale: Locale::En,
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = deploy::run(&args, env, &mut out, &mut err);
    (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
}

#[test]
fn failed_chunk_cancels_the_partial_upload() {
    let _serial = SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let server = MockServer::start();
    let (dir, config) = setup(&server);
    let second = server.mock(|when, then| {
        when.method(POST).path("/v1/functions/hello/deployments").header("x-appwrite-id", "d1");
        then.status(500).json_body(json!({"message": "boom", "type": "general_unknown"}));
    });
    let delete = mock_delete(&server);
    let (code, out, err) = run(dir.path(), config.path(), &server);
    assert_eq!(code, exit::RUNTIME, "{out}\n{err}");
    second.assert_calls(1);
    delete.assert_calls(1);
    assert!(err.contains("the partial upload was canceled on the engine"), "{err}");
    // Nothing is left to cancel afterwards.
    assert!(zarpa_cli::interrupt::cancel_pending().is_none());
}

#[test]
fn interrupt_cancels_the_pending_upload() {
    let _serial = SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let server = MockServer::start();
    let (dir, config) = setup(&server);
    // The second chunk hangs, as on a slow link when Ctrl-C comes.
    let second = server.mock(|when, then| {
        when.method(POST).path("/v1/functions/hello/deployments").header("x-appwrite-id", "d1");
        then.status(202).delay(Duration::from_secs(2)).json_body(json!({"$id": "d1", "status": "ready"}));
    });
    let delete = mock_delete(&server);
    std::thread::scope(|s| {
        let deploying = s.spawn(|| run(dir.path(), config.path(), &server));
        // What the Ctrl-C / SIGTERM handler does, once the upload is under way.
        let mut canceled = None;
        for _ in 0..500 {
            if second.calls() > 0 {
                canceled = zarpa_cli::interrupt::cancel_pending();
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(canceled, Some(true), "the upload in progress was recorded and deleted");
        delete.assert_calls(1);
        let _ = deploying.join().unwrap();
    });
    // A finished upload leaves nothing recorded.
    assert!(zarpa_cli::interrupt::cancel_pending().is_none());
}
