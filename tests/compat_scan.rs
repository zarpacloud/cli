//! `zarpa doctor --compat`: the scan of Appwrite, Supabase, Firebase and PocketBase
//! use, against the embedded matrix (and the engine's when it answers).
use httpmock::prelude::*;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use zarpa_cli::commands::CliEnv;
use zarpa_cli::commands::doctor::{self, DoctorArgs};
use zarpa_cli::compat::{self, Finding, Report, matrix::Matrix};
use zarpa_cli::exit;
use zarpa_cli::locale::Locale;

fn fixture(case: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/compat").join(case)
}

fn scan(case: &str) -> Report {
    compat::scan(&fixture(case), &Matrix::embedded())
}

fn find<'a>(r: &'a Report, usage: &str) -> &'a Finding {
    r.findings.iter().find(|f| f.usage == usage).unwrap_or_else(|| panic!("no {usage} in {:#?}", r.findings))
}

#[test]
fn appwrite_app_reports_supported_and_unserved_calls_with_file_line() {
    let r = scan("appwrite-next");
    let list = find(&r, "databases.listDocuments");
    assert_eq!((list.file.as_str(), list.line, list.status.as_str()), ("app/page.tsx", 3, "supported"));
    let magic = find(&r, "account.createMagicURLToken");
    assert_eq!((magic.line, magic.status.as_str(), magic.effort.as_str()), (4, "supported", "low"));
    let avatars = find(&r, "new Avatars()");
    assert_eq!((avatars.line, avatars.status.as_str()), (5, "unsupported"));
    assert!(avatars.zarpa.contains("Generate images"), "{}", avatars.zarpa);
    assert_eq!(find(&r, "storage.getFileView").status, "supported");
    assert_eq!(find(&r, "users.list").file, "lib/admin.ts");
    let plan = &r.plan.iter().find(|p| p.source == "appwrite").unwrap().steps;
    assert!(plan.iter().any(|s| s.contains("1 call(s)")), "{plan:?}");
}

#[test]
fn appwrite_sdk_outside_supported_range_warned() {
    let r = scan("appwrite-next");
    let sdk = r.sdks.iter().find(|s| s.package == "appwrite").unwrap();
    assert!(!sdk.supported);
    assert_eq!(sdk.supported_range.as_deref(), Some(">=29.3.1 <30"));
    assert_eq!(find(&r, "appwrite@^16.0.0").status, "partial");
    // In range: no warning.
    let r = scan("mixed");
    let sdk = r.sdks.iter().find(|s| s.package == "node-appwrite").unwrap();
    assert!(sdk.supported);
    assert!(!r.findings.iter().any(|f| f.usage.starts_with("node-appwrite@")));
}

#[test]
fn supabase_app_reports_from_rpc_auth_storage_channel_with_plan() {
    let r = scan("supabase-vite");
    assert_eq!(find(&r, ".from('todos')").line, 1);
    assert_eq!(find(&r, ".rpc()").status, "unsupported");
    assert_eq!(find(&r, "auth").line, 3);
    assert_eq!(find(&r, "storage.from()").line, 4);
    assert!(!r.findings.iter().any(|f| f.usage == ".from('avatars')"), "storage.from is not a table");
    assert_eq!(find(&r, ".channel()").line, 5);
    assert_eq!(find(&r, "functions.invoke()").line, 6);
    let policy = find(&r, "RLS policy");
    assert_eq!((policy.file.as_str(), policy.line), ("supabase/migrations/001_init.sql", 3));
    assert_eq!(find(&r, "SQL migrations").status, "partial");
    let plan = &r.plan.iter().find(|p| p.source == "supabase").unwrap().steps;
    assert!(plan.iter().any(|s| s.contains("RLS policy")) && plan.iter().any(|s| s.contains("bcrypt")), "{plan:?}");
}

#[test]
fn firebase_app_reports_firestore_auth_storage_functions_with_plan() {
    let r = scan("firebase-react");
    for (usage, line) in [
        ("Firestore", 5),
        ("onSnapshot", 7),
        ("Firebase Auth", 8),
        ("Cloud Storage", 9),
        ("Cloud Functions (httpsCallable)", 10),
    ] {
        let f = find(&r, usage);
        assert_eq!((f.file.as_str(), f.line), ("src/fb.ts", line), "{usage}");
    }
    let docs: Vec<&Finding> = r.findings.iter().filter(|f| f.usage == "Firestore collection()/doc()").collect();
    assert!(docs.iter().all(|f| f.file == "src/fb.ts"), "collection() without a Firestore import is not Firestore");
    assert_eq!(find(&r, "Firestore security rules").file, "firestore.rules");
    let plan = &r.plan.iter().find(|p| p.source == "firebase").unwrap().steps;
    assert!(
        plan.iter().any(|s| s.contains("scrypt")) && plan.iter().any(|s| s.contains("firestore.rules")),
        "{plan:?}"
    );
}

#[test]
fn pocketbase_app_reports_sdk_calls_filters_hooks_with_plan() {
    let r = scan("pocketbase-svelte");
    let at = |usage: &str| {
        let f = find(&r, usage);
        (f.file.clone(), f.line, f.status.clone())
    };
    assert_eq!(at("new PocketBase()"), ("src/lib/pb.ts".into(), 2, "partial".into()));
    let login = find(&r, "collection('users').authWithPassword");
    assert!(login.zarpa.contains("createEmailPasswordSession"), "{}", login.zarpa);
    assert_eq!(at("collection('users').requestOTP"), ("src/lib/pb.ts".into(), 4, "unsupported".into()));
    assert_eq!(find(&r, "authStore").line, 5);
    let list = find(&r, "collection('posts').getList");
    assert!(list.zarpa.contains("databases.listDocuments"), "{}", list.zarpa);
    // A simple filter gets its Query calls; one with @request is by hand.
    let simple = find(&r, "filter 'published = true && views > 10'");
    assert_eq!(simple.zarpa, "queries: [Query.equal(\"published\", true), Query.greaterThan(\"views\", 10)]");
    assert!(find(&r, "filter 'author = @request.auth.id'").zarpa.contains("by hand"));
    assert_eq!(find(&r, "expand").line, 2);
    assert!(find(&r, "collection('posts').getOne").zarpa.contains("getDocument"));
    assert!(find(&r, "collection('posts').create").zarpa.contains("createDocument"));
    assert!(find(&r, "collection('posts').subscribe").zarpa.contains("client.subscribe"));
    assert!(find(&r, "files.getURL").zarpa.contains("getFileView"));
    assert_eq!(at("pb_hooks"), ("pb_hooks/main.pb.js".into(), 1, "partial".into()));
    assert_eq!(find(&r, "pb_migrations").file, "pb_migrations/1700000000_created_posts.js");
    let plan = &r.plan.iter().find(|p| p.source == "pocketbase").unwrap().steps;
    for want in ["zarpa import pocketbase", "bcrypt", "filter string", "expand", "API rules", "pb_hooks"] {
        assert!(plan.iter().any(|s| s.contains(want)), "{want} in {plan:?}");
    }
    // Rendered for a person, under its own heading.
    let mut out = Vec::new();
    compat::render(&r, &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("pocketbase:") && text.contains("x src/lib/pb.ts:4"), "{text}");
    // A chain Prettier broke after `.collection(…)` is found on its first line; Array.filter is not a filter.
    let wrapped = find(&r, "collection('comments').getFirstListItem");
    assert_eq!((wrapped.file.as_str(), wrapped.line), ("src/lib/posts.ts", 8));
    assert_eq!(r.findings.iter().filter(|f| f.usage.starts_with("filter")).count(), 2, "{:#?}", r.findings);
    // Other apps get no PocketBase findings.
    assert!(!scan("supabase-vite").findings.iter().any(|f| f.source == "pocketbase"));
    // pb_hooks without the SDK: the hooks only, not another SDK's collection() or expand.
    let h = scan("pocketbase-hooks-only");
    let pb: Vec<&str> = h.findings.iter().filter(|f| f.source == "pocketbase").map(|f| f.usage.as_str()).collect();
    assert_eq!(pb, ["pb_hooks"], "{pb:?}");
}

#[test]
fn json_shape_stable() {
    let v = serde_json::to_value(scan("mixed")).unwrap();
    let keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, ["findings", "matrix", "plan", "sdks", "truncated"]);
    let f = &v["findings"][0];
    let fkeys: Vec<&str> = f.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(fkeys, ["effort", "file", "line", "source", "status", "usage", "zarpa"]);
    assert_eq!(v["matrix"], "embedded");
    let s = &v["sdks"][0];
    assert_eq!(s["source"], "appwrite");
    assert!(v["plan"].as_array().unwrap().iter().all(|p| p["steps"].is_array()));
}

#[test]
fn scan_skips_node_modules_and_build_outputs_and_caps_bytes() {
    let r = scan("mixed");
    assert!(
        r.findings.iter().all(|f| !f.file.starts_with("node_modules")
            && !f.file.starts_with("dist")
            && !f.file.starts_with(".next")),
        "{:#?}",
        r.findings
    );
    assert!(!r.findings.iter().any(|f| f.usage == "avatars.getInitials"));
    assert_eq!(find(&r, "tablesDB.listRows").status, "supported");
    // Over the byte budget: the scan stops and says so; a single huge file is skipped.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("package.json"), r#"{"dependencies": {"appwrite": "29.3.1"}}"#).unwrap();
    let big = format!("avatars.getInitials();\n{}", "x".repeat(2 * 1024 * 1024));
    std::fs::write(dir.path().join("huge.js"), big).unwrap();
    let chunk = "x".repeat(900 * 1024);
    for i in 0..7 {
        std::fs::write(dir.path().join(format!("f{i}.js")), format!("users.list();\n{chunk}")).unwrap();
    }
    let r = compat::scan(dir.path(), &Matrix::embedded());
    assert!(r.truncated);
    assert!(!r.findings.iter().any(|f| f.file == "huge.js"));
    assert!(r.findings.iter().filter(|f| f.usage == "users.list").count() < 7);
}

fn run_doctor(dir: &Path, endpoint: &str) -> (i32, String) {
    let config = tempfile::tempdir().unwrap();
    let env = CliEnv {
        token: Err(anyhow::anyhow!("not logged in")),
        token_endpoint: None,
        endpoint: Some(endpoint.into()),
        config_dir: Some(config.path().to_path_buf()),
        locale: Locale::En,
    };
    let args = DoctorArgs { dir: dir.to_path_buf(), project: None, endpoint: None, json: true, compat: true };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = doctor::run(&args, env, &mut out, &mut err);
    (code, String::from_utf8(out).unwrap())
}

#[test]
fn offline_uses_embedded_matrix() {
    // No engine answers (and no login is needed): the embedded matrix.
    let (code, out) = run_doctor(&fixture("appwrite-next"), "http://127.0.0.1:9");
    assert_eq!(code, exit::OK);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["matrix"], "embedded");
    assert!(v["findings"].as_array().unwrap().iter().any(|f| f["usage"] == "account.createMagicURLToken"));
    // The engine's matrix wins when it answers.
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/compat");
        then.status(200).json_body(json!({
            "services": [{"name": "avatars", "status": "full", "notes": "served"}],
            "routes501": [], "sdks": {"appwrite": ">=16 <17"}
        }));
    });
    let (_, out) = run_doctor(&fixture("appwrite-next"), &server.base_url());
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["matrix"], "engine");
    assert_eq!(v["sdks"][0]["supported"], true);
    let av = v["findings"].as_array().unwrap().iter().find(|f| f["usage"] == "new Avatars()").unwrap().clone();
    assert_eq!(av["status"], "supported", "the engine says it serves avatars now");
}

/// The embedded fallback is the engine's matrix, unchanged: equal to the
/// fixture copied from the engine (and to a live engine checkout when
/// `ZARPA_ENGINE_DIR` names one).
#[test]
fn embedded_matrix_is_the_engine_golden() {
    let read = |p: &Path| -> Value { serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap() };
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture = read(&root.join("tests/fixtures/engine/compat.json"));
    let embedded: Value = serde_json::from_str(zarpa_cli::compat::matrix::EMBEDDED).unwrap();
    assert_eq!(embedded, fixture, "src/compat/compat.json drifted: run scripts/sync-compat.sh <engine>");
    if let Ok(engine) = std::env::var("ZARPA_ENGINE_DIR") {
        let golden = read(&Path::new(&engine).join("contracts/compat.json"));
        assert_eq!(fixture, golden, "the engine's matrix changed: run scripts/sync-compat.sh {engine}");
    }
    // What the scan reads from it.
    let m = Matrix::embedded();
    assert_eq!(m.source, "embedded");
    assert_eq!(m.services.len(), fixture["services"].as_array().unwrap().len());
    assert_eq!(m.methods.len(), fixture["methods"].as_object().unwrap().len());
    assert_eq!(m.sdks["appwrite"], fixture["sdks"]["appwrite"]);
    assert_eq!(m.status_of("account", "delete"), "supported");
    assert_eq!(m.status_of("databases", "createDocuments"), "supported");
    assert_eq!(m.status_of("account", "createPushTarget"), "unsupported");
    assert_eq!(m.status_of("avatars", "getInitials"), "unsupported");
    assert_eq!(m.status_of("storage", "getFileView"), "supported");
}
