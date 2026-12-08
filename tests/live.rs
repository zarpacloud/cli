//! Live tests against a real engine (the dev stack). Ignored by default:
//!
//! ```sh
//! scripts/live-test.sh /path/to/zarpa-engine      # up, test, always down
//! ```
//!
//! which runs, in the engine worktree, `scripts/dev-stack.sh up cli`, then
//! `ZARPA_LIVE_ENDPOINT=$ZARPA_ENDPOINT ZARPA_LIVE_TOKEN=$ZARPA_TOKEN
//! cargo test --test live -- --ignored --test-threads=1`, then `down`.
//! The endpoint must be loopback.
//!
//! Each test creates its own project through the real `zarpa` binary, with
//! the engine trusted through `ZARPA_ENDPOINT` and a throwaway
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
    let endpoint = get("ZARPA_LIVE_ENDPOINT");
    // These tests create projects and keys they never delete: only a
    // throwaway dev stack on this machine may receive them.
    let parsed = zarpa_cli::endpoint::Endpoint::parse(&endpoint).expect("ZARPA_LIVE_ENDPOINT is a URL");
    assert!(parsed.is_loopback(), "live tests only run against a loopback dev stack, not {endpoint}");
    Live { endpoint, token: get("ZARPA_LIVE_TOKEN"), config: tempfile::tempdir().unwrap() }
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
        let out = self.init_from(&fixtures(), &dir);
        assert_eq!(out.status.code(), Some(0), "init failed:\n{}\n{}", text(&out.stdout), text(&out.stderr));
        (base, dir)
    }

    fn init_from(&self, source: &Path, dir: &Path) -> Output {
        let source = source.display().to_string();
        self.zarpa(&[
            "init",
            "--template",
            "notas",
            "--source",
            &source,
            "--dir",
            dir.to_str().unwrap(),
            "--no-install",
        ])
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

    // The same files in another folder (as a clone ships them) are refused:
    // the user never chose that project there.
    let copy = tempfile::tempdir().unwrap();
    std::fs::create_dir(copy.path().join(".zarpa")).unwrap();
    for f in ["zarpa.json", ".zarpa/project.json"] {
        std::fs::copy(dir.join(f), copy.path().join(f)).unwrap();
    }
    let refused = l.zarpa(&["deploy", "--schema", "--dir", copy.path().to_str().unwrap()]);
    let err = text(&refused.stderr);
    assert_eq!(refused.status.code(), Some(2), "{err}");
    assert!(err.contains("--project"), "{err}");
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

#[test]
#[ignore]
fn live_init_resumes_after_a_seed_failure() {
    let l = live();
    // A source whose seed has a title longer than the attribute allows: the
    // engine refuses it at step 7, after the project and schema exist.
    let src = tempfile::tempdir().unwrap();
    let tdir = src.path().join("templates/notas");
    std::fs::create_dir_all(tdir.join("seed")).unwrap();
    for f in ["zarpa.json", "seed/tags.json"] {
        std::fs::copy(fixtures().join("templates/notas").join(f), tdir.join(f)).unwrap();
    }
    let long = "x".repeat(300);
    let notes = serde_json::json!([
        { "$id": "welcome", "title": "Welcome", "pinned": true },
        { "$id": "toolong", "title": long },
        { "$id": "groceries", "title": "Groceries" }
    ]);
    std::fs::write(tdir.join("seed/notes.json"), notes.to_string()).unwrap();

    let base = tempfile::tempdir().unwrap();
    let dir = base.path().join("notas");
    let first = l.init_from(src.path(), &dir);
    let err = text(&first.stderr);
    assert_eq!(first.status.code(), Some(1), "{}\n{err}", text(&first.stdout));
    assert!(err.contains("was created. Fix the cause and run: cd ") && err.contains("zarpa init --resume"), "{err}");
    assert!(!dir.join(".env.local").exists());

    // The fix, then the command the error printed.
    let fixed = std::fs::read_to_string(dir.join("seed/notes.json")).unwrap().replace(&long, "Too long, now short");
    std::fs::write(dir.join("seed/notes.json"), fixed).unwrap();
    let second = l.zarpa(&["init", "--resume", "--dir", dir.to_str().unwrap(), "--no-install"]);
    assert_eq!(second.status.code(), Some(0), "{}\n{}", text(&second.stdout), text(&second.stderr));

    let mut total = 0;
    for coll in ["notes", "tags"] {
        let (status, v) =
            l.project_call(&dir, reqwest::Method::GET, &format!("/databases/main/collections/{coll}/documents"), None);
        assert_eq!(status, 200, "{v}");
        total += v["total"].as_u64().unwrap();
    }
    assert_eq!(total, 4, "3 notes and 1 tag");
    assert!(!env_value(&dir, "ZARPA_DEMO_PASSWORD").is_empty());

    // Resuming a finished project changes nothing and mints no new key.
    let key = env_value(&dir, "ZARPA_API_KEY");
    let third = l.zarpa(&["init", "--resume", "--dir", dir.to_str().unwrap(), "--no-install"]);
    assert_eq!(third.status.code(), Some(0), "{}", text(&third.stderr));
    assert_eq!(env_value(&dir, "ZARPA_API_KEY"), key);
}
