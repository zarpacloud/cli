//! Live tests against a real engine (the dev stack). Ignored by default:
//!
//! ```sh
//! scripts/dev-stack.sh up cli            # in the engine worktree
//! set -a; source /mnt/games/zarpa-devstack/cli/env; set +a
//! ZARPA_LIVE_ENDPOINT=$ZARPA_ENDPOINT ZARPA_LIVE_TOKEN=$ZARPA_TOKEN \
//!   cargo test --test live -- --ignored --test-threads=1
//! scripts/dev-stack.sh down cli
//! ```
//!
//! Each test creates its own project through the real `zarpa` binary, with
//! the engine trusted through `ZARPA_ENDPOINT` (ruling C16) and a throwaway
//! user config folder.
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use zarpa_cli::envfile::{ProjectFile, read_env_local};

struct Live {
    endpoint: String,
    token: String,
    config: tempfile::TempDir,
}

fn live() -> Live {
    let get = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("{k} is not set; see the header of tests/live.rs"));
    Live { endpoint: get("ZARPA_LIVE_ENDPOINT"), token: get("ZARPA_LIVE_TOKEN"), config: tempfile::tempdir().unwrap() }
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

impl Live {
    fn zarpa(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_zarpa"))
            .args(args)
            .env("ZARPA_TOKEN", &self.token)
            .env("ZARPA_ENDPOINT", &self.endpoint)
            .env("XDG_CONFIG_HOME", self.config.path())
            .env("LANG", "C")
            .env_remove("ZARPA_TEMPLATES_SOURCE")
            .output()
            .expect("zarpa runs")
    }

    /// `zarpa init --template notas` into a new temp folder.
    fn init_notas(&self) -> (tempfile::TempDir, PathBuf) {
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("notas");
        let source = fixtures().display().to_string();
        let out = self.zarpa(&[
            "init",
            "--template",
            "notas",
            "--source",
            &source,
            "--dir",
            dir.to_str().unwrap(),
            "--no-install",
        ]);
        assert_eq!(out.status.code(), Some(0), "init failed:\n{}\n{}", text(&out.stdout), text(&out.stderr));
        (base, dir)
    }

    /// A request to the project's Appwrite-compatible routes with `key`.
    fn project_call(&self, dir: &Path, method: reqwest::Method, path: &str, body: Option<Value>) -> (u16, Value) {
        let project = ProjectFile::read(dir).unwrap().unwrap().project_id;
        let key = env_value(dir, "ZARPA_API_KEY");
        let mut rb = reqwest::blocking::Client::new()
            .request(method, format!("{}/v1{path}", self.endpoint.trim_end_matches('/')))
            .header("X-Appwrite-Project", project)
            .header("X-Appwrite-Key", key);
        if let Some(b) = body {
            rb = rb.json(&b);
        }
        let resp = rb.send().unwrap();
        let status = resp.status().as_u16();
        (status, resp.json().unwrap_or(Value::Null))
    }
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn env_value(dir: &Path, name: &str) -> String {
    read_env_local(dir).unwrap().into_iter().find(|(k, _)| k == name).map(|(_, v)| v).unwrap_or_default()
}

#[test]
#[ignore]
fn live_init_notas_creates_everything() {
    let l = live();
    let (_keep, dir) = l.init_notas();
    let key = env_value(&dir, "ZARPA_API_KEY");
    assert!(key.starts_with("zk_") && key.len() == 51, "ZARPA_API_KEY is a runtime key");
    assert!(!env_value(&dir, "ZARPA_DEMO_PASSWORD").is_empty());

    // The seed, read with the app's own server key.
    let mut total = 0;
    for coll in ["notes", "tags"] {
        let (status, v) =
            l.project_call(&dir, reqwest::Method::GET, &format!("/databases/main/collections/{coll}/documents"), None);
        assert_eq!(status, 200, "{v}");
        total += v["total"].as_u64().unwrap();
    }
    assert_eq!(total, 3);

    let out = l.zarpa(&["doctor", "--json", "--dir", dir.to_str().unwrap()]);
    let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{}", text(&out.stderr)));
    assert_eq!(v["findings"], serde_json::json!([]), "{v:#}");
    assert_eq!(out.status.code(), Some(0));
}

#[test]
#[ignore]
fn live_deploy_is_idempotent_and_additive() {
    let l = live();
    let (_keep, dir) = l.init_notas();
    let path = dir.join("zarpa.json");
    let mut m: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    m["collections"][0]["attributes"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({ "key": "color", "type": "string", "required": false, "size": 20 }));
    std::fs::write(&path, serde_json::to_string_pretty(&m).unwrap()).unwrap();

    let d = dir.to_str().unwrap();
    let first = l.zarpa(&["deploy", "--schema", "--dir", d]);
    let out = text(&first.stdout);
    assert_eq!(first.status.code(), Some(0), "{out}\n{}", text(&first.stderr));
    assert!(out.contains("+ create attribute notes.color") && out.contains("applied 1 change(s)"), "{out}");

    let second = l.zarpa(&["deploy", "--schema", "--dir", d]);
    let out = text(&second.stdout);
    assert_eq!(second.status.code(), Some(0), "{out}\n{}", text(&second.stderr));
    assert!(out.contains("nothing to apply"), "{out}");
}

#[test]
#[ignore]
fn live_runtime_key_cannot_change_schema() {
    let l = live();
    let (_keep, dir) = l.init_notas();
    let body = serde_json::json!({"databaseId": "other", "name": "Other"});
    let (status, v) = l.project_call(&dir, reqwest::Method::POST, "/databases", Some(body));
    assert_eq!(status, 401, "{v}");
}
