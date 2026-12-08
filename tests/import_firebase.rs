//! `zarpa import firebase`: Auth export users with Firebase's modified
//! scrypt hashes, and Firestore rules as a checklist.
use httpmock::prelude::*;
use httpmock::{HttpMockRequest, MockServer};
use serde_json::{Value, json};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use zarpa_cli::commands::CliEnv;
use zarpa_cli::commands::import::{self, ImportArgs, Kind};
use zarpa_cli::endpoint::Endpoint;
use zarpa_cli::envfile::ProjectFile;
use zarpa_cli::exit;
use zarpa_cli::http::Secret;
use zarpa_cli::locale::Locale;
use zarpa_cli::proof::Proofs;

const SIGNER: &str = "jxspr8Ki0RYycVU8zykbdLGjFQ3McFUH0uiiTvC8pVMXAn210wjLNmdZJzxUECKbm0QsEmYUSDzZvpjeJ9WmXA==";

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/firebase").join(name)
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

struct World {
    config: tempfile::TempDir,
    dir: tempfile::TempDir,
    target: MockServer,
    bodies: Arc<Mutex<Vec<(String, String)>>>,
}

fn world() -> World {
    let target = MockServer::start();
    let config = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    ProjectFile { endpoint: target.base_url(), project_id: "shop".into(), org_id: "o".into(), pending: false }
        .write(dir.path())
        .unwrap();
    Proofs::new(config.path()).record("shop", "o", &Endpoint::parse(&target.base_url()).unwrap(), dir.path()).unwrap();
    target.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/projects/shop/session-key");
        then.status(201).json_body(json!({"keyId": "k", "secret": "zk_session", "scopes": [], "expiresAt": null}));
    });
    let bodies = Arc::new(Mutex::new(Vec::new()));
    target.mock(|when, then| {
        when.is_true(|r| r.method_str() != "GET" && !r.uri().path().contains("session-key")).is_true(recorder(&bodies));
        then.status(201).json_body(json!({"$id": "x"}));
    });
    World { config, dir, target, bodies }
}

impl World {
    fn args(&self) -> ImportArgs {
        ImportArgs {
            kind: Kind::Firebase,
            users_file: Some(fixture("users.json")),
            yes: true,
            dir: self.dir.path().to_path_buf(),
            key_env: Some(SIGNER.into()),
            ..ImportArgs::default()
        }
    }

    fn run(&self, a: &ImportArgs) -> (i32, String, String) {
        let env = CliEnv {
            token: Ok(Secret::new(format!("zat_{}", "f6".repeat(24)))),
            token_endpoint: None,
            endpoint: Some(self.target.base_url()),
            config_dir: Some(self.config.path().to_path_buf()),
            locale: Locale::En,
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = import::run(a, env, &mut Cursor::new(Vec::new()), &mut out, &mut err);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    fn at(&self, path: &str) -> Vec<Value> {
        self.bodies
            .lock()
            .unwrap()
            .iter()
            .filter(|(p, _)| p == path)
            .map(|(_, b)| serde_json::from_str(b).unwrap())
            .collect()
    }
}

#[test]
fn firebase_auth_export_scrypt_modified_imported_with_project_params() {
    let w = world();
    let (code, out, err) = w.run(&w.args());
    assert_eq!(code, exit::OK, "{out}\n{err}");
    let users = w.at("/v1/users/scrypt-modified");
    assert_eq!(users.len(), 2);
    let ana = &users[0];
    assert_eq!(ana["userId"], "Zx8fKq2LmN3pQ4rS5tU6vW7xY8z1");
    assert_eq!(ana["passwordSalt"], "42xEC+ixf3L2lw==");
    assert_eq!(ana["passwordSaltSeparator"], "Bw==");
    assert_eq!(ana["passwordSignerKey"], SIGNER);
    assert!(ana["password"].as_str().unwrap().starts_with("lSrfV15cpx95"));
    assert_eq!(ana["name"], "Ana");
    assert_eq!(w.at("/v1/users")[0]["phone"], "+15550002222");
    assert_eq!(w.at("/v1/users/Zx8fKq2LmN3pQ4rS5tU6vW7xY8z1/verification")[0]["emailVerification"], true);
    assert_eq!(w.at("/v1/users/Ab1cDe2fGh3iJk4lMn5oPq6rSt7u/status")[0]["status"], false);
    let state = std::fs::read_to_string(w.dir.path().join(".zarpa/import.json")).unwrap();
    for leaked in [SIGNER, "lSrfV15cpx95", "42xEC+ixf3L2lw==", "ana@example.com"] {
        assert!(!out.contains(leaked) && !err.contains(leaked) && !state.contains(leaked), "{leaked}");
    }
    // Other hash parameters are refused before anything is copied.
    let w = world();
    let (code, _, err) = w.run(&ImportArgs { rounds: Some(10), ..w.args() });
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("rounds 8 and memory cost 14"), "{err}");
    assert!(w.bodies.lock().unwrap().is_empty());
}

#[test]
fn firestore_rules_listed_as_checklist() {
    let w = world();
    let (_, out, _) = w.run(&ImportArgs { rules: Some(fixture("firestore.rules")), ..w.args() });
    assert!(out.contains("to do by hand:"), "{out}");
    assert!(
        out.contains(
            "/notes/{noteId}: allow read: if request.auth != null: express it as collection and document permissions"
        ),
        "{out}"
    );
    assert!(out.contains("allow write: if request.auth.uid == resource.data.owner"), "{out}");
}

#[test]
fn signer_key_from_argv_refused() {
    let w = world();
    let (code, _, err) = w.run(&ImportArgs { key_on_argv: true, ..w.args() });
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("FIREBASE_HASH_KEY"), "{err}");
    assert!(w.bodies.lock().unwrap().is_empty());
}
