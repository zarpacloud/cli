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
        let key = env_value(dir, "SERVER_API_KEY");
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
    let key = env_value(&dir, "SERVER_API_KEY");
    assert!(key.starts_with("zk_") && key.len() == 51, "SERVER_API_KEY is a runtime key");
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
    let key = env_value(&dir, "SERVER_API_KEY");
    let third = l.zarpa(&["init", "--resume", "--dir", dir.to_str().unwrap(), "--no-install"]);
    assert_eq!(third.status.code(), Some(0), "{}", text(&third.stderr));
    assert_eq!(env_value(&dir, "SERVER_API_KEY"), key);
}

/// P2 prerequisites end to end: a manifest with `seed.teams`, a server key
/// that asks for `teams.read`, and seed dates (`@today`, `$createdAt`).
#[test]
#[ignore]
fn live_init_seeds_teams_and_dates() {
    let l = live();
    let src = tempfile::tempdir().unwrap();
    let tdir = src.path().join("templates/notas");
    std::fs::create_dir_all(tdir.join("seed")).unwrap();
    std::fs::copy(fixtures().join("templates/notas/seed/tags.json"), tdir.join("seed/tags.json")).unwrap();
    let mut m: Value =
        serde_json::from_str(&std::fs::read_to_string(fixtures().join("templates/notas/zarpa.json")).unwrap()).unwrap();
    m["serverKey"]["scopes"] = serde_json::json!(["documents.read", "documents.write", "teams.read"]);
    m["seed"]["users"][0]["labels"] = serde_json::json!(["admin"]);
    m["seed"]["users"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({ "id": "ana", "name": "Ana", "email": "ana@example.com" }));
    m["seed"]["teams"] = serde_json::json!([{ "id": "acme", "name": "Acme", "members": [
        { "userId": "demo", "roles": ["owner"] },
        { "userId": "ana", "roles": ["member"] }
    ] }]);
    std::fs::write(tdir.join("zarpa.json"), serde_json::to_string_pretty(&m).unwrap()).unwrap();
    let notes = serde_json::json!([
        { "$id": "booked", "title": "Booked", "dueAt": "@today+2d@15:00", "$createdAt": "@today-3d@09:30",
          "$permissions": ["read(\"team:acme\")"] }
    ]);
    std::fs::write(tdir.join("seed/notes.json"), notes.to_string()).unwrap();

    let base = tempfile::tempdir().unwrap();
    let dir = base.path().join("notas");
    let before = time::OffsetDateTime::now_utc().date();
    let first = l.init_from(src.path(), &dir);
    let out = text(&first.stdout);
    assert_eq!(first.status.code(), Some(0), "{out}\n{}", text(&first.stderr));
    assert!(out.contains("2 user(s), 1 team(s), 2 membership(s), 2 document(s) created"), "{out}");

    // The app's server key reads the team (teams.read) but cannot write it.
    let (status, v) = l.project_call(&dir, reqwest::Method::GET, "/teams/acme/memberships", None);
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["total"], 2, "{v}");
    let members = v["memberships"].as_array().unwrap();
    assert!(members.iter().all(|m| m["confirm"] == true), "{v}");
    let body = serde_json::json!({"teamId": "other", "name": "Other"});
    assert_eq!(l.project_call(&dir, reqwest::Method::POST, "/teams", Some(body)).0, 401);

    let (status, doc) =
        l.project_call(&dir, reqwest::Method::GET, "/databases/main/collections/notes/documents/booked", None);
    assert_eq!(status, 200, "{doc}");
    // The load day is `before` unless the run crossed UTC midnight.
    let day = |d: time::Date| format!("{:04}-{:02}-{:02}", d.year(), u8::from(d.month()), d.day());
    let expected = |today: time::Date| {
        (
            format!("{}T15:00:00.000+00:00", day(today + time::Duration::days(2))),
            format!("{}T09:30:00.000+00:00", day(today - time::Duration::days(3))),
        )
    };
    let got = (doc["dueAt"].as_str().unwrap().to_string(), doc["$createdAt"].as_str().unwrap().to_string());
    let after = time::OffsetDateTime::now_utc().date();
    assert!(got == expected(before) || got == expected(after), "{doc}");

    // The demo user carries the label in its own session (P2-C11); signing
    // in as a browser would: project header only, session cookie back.
    let project = ProjectFile::read(&dir).unwrap().unwrap().project_id;
    let http = reqwest::blocking::Client::new();
    let v1 = format!("{}/v1", l.endpoint.trim_end_matches('/'));
    let login = serde_json::json!({"email": "demo@example.com", "password": env_value(&dir, "ZARPA_DEMO_PASSWORD")});
    let resp = http
        .post(format!("{v1}/account/sessions/email"))
        .header("X-Appwrite-Project", &project)
        .json(&login)
        .send()
        .unwrap();
    assert_eq!(resp.status().as_u16(), 201);
    let cookies: Vec<String> = resp
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|c| c.to_str().ok()?.split(';').next().map(str::to_string))
        .collect();
    assert!(!cookies.is_empty(), "a browser sign-in sets the session cookie");
    let me: Value = http
        .get(format!("{v1}/account"))
        .header("X-Appwrite-Project", &project)
        .header(reqwest::header::COOKIE, cookies.join("; "))
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(me["labels"], serde_json::json!(["admin"]), "{me}");

    // A resume finds everything there and creates nothing.
    let again = l.zarpa(&["init", "--resume", "--dir", dir.to_str().unwrap(), "--no-install"]);
    let out = text(&again.stdout);
    assert_eq!(again.status.code(), Some(0), "{out}\n{}", text(&again.stderr));
    assert!(out.contains("0 user(s), 0 team(s), 0 membership(s), 0 document(s) created, 7 already there"), "{out}");
}
