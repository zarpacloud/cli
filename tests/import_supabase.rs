//! `zarpa import supabase` against a throwaway database on the local test
//! Postgres (port 55471; a database and a read-only role of its own,
//! dropped afterwards) and a mock Zarpa engine. Skipped, with a line, when
//! that Postgres is not running.
use httpmock::prelude::*;
use httpmock::{HttpMockRequest, MockServer};
use serde_json::{Value, json};
use std::io::Cursor;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use zarpa_cli::commands::CliEnv;
use zarpa_cli::commands::import::{self, ImportArgs, Kind};
use zarpa_cli::endpoint::Endpoint;
use zarpa_cli::envfile::ProjectFile;
use zarpa_cli::exit;
use zarpa_cli::http::Secret;
use zarpa_cli::import::supabase;
use zarpa_cli::locale::Locale;
use zarpa_cli::proof::Proofs;

const ADMIN: &str = "postgres://postgres:zarpa@127.0.0.1:55471/postgres";
const BCRYPT: &str = "$2a$10$abcdefghijklmnopqrstuuJ0qKXc8Jz8lU1h3m1C5nB2pQnB3sL7u";
static N: AtomicUsize = AtomicUsize::new(0);

/// A database and a read-only role of this test, dropped on drop.
struct Source {
    db: String,
    role: String,
}

impl Source {
    fn new() -> Option<Source> {
        let mut admin = postgres::Client::connect(ADMIN, postgres::NoTls).ok()?;
        let pid = std::process::id().to_string();
        // Leftovers of an earlier, interrupted run of these tests (another process id).
        for r in
            admin.query("SELECT datname::text FROM pg_database WHERE datname LIKE 'zarpa_onb_cli_sb_%'", &[]).unwrap()
        {
            let name: String = r.get(0);
            if !name.starts_with(&format!("zarpa_onb_cli_sb_{pid}_")) {
                let _ = admin.batch_execute(&format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"));
            }
        }
        for r in admin.query("SELECT rolname::text FROM pg_roles WHERE rolname LIKE 'zarpa_onb_cli_ro_%' OR rolname LIKE 'zarpa_onb_cli_sb_%'", &[]).unwrap() {
            let name: String = r.get(0);
            if !name.contains(&format!("_{pid}_")) {
                let _ = admin.batch_execute(&format!("DROP ROLE IF EXISTS {name}"));
            }
        }
        let n = format!("{pid}_{}", N.fetch_add(1, Ordering::SeqCst));
        let (db, role) = (format!("zarpa_onb_cli_sb_{n}"), format!("zarpa_onb_cli_ro_{n}"));
        admin.batch_execute(&format!("CREATE DATABASE {db}")).unwrap();
        admin.batch_execute(&format!("CREATE ROLE {role} LOGIN PASSWORD 'ro_pass'")).unwrap();
        // Dropped even if the setup below fails.
        let me = Source { db: db.clone(), role: role.clone() };
        let mut c = postgres::Client::connect(&me.url("admin"), postgres::NoTls).unwrap();
        c.batch_execute(&format!(
            r#"
            CREATE SCHEMA auth;
            CREATE TABLE auth.users (id uuid PRIMARY KEY, email text, encrypted_password text, phone text,
                email_confirmed_at timestamptz, banned_until timestamptz, raw_user_meta_data jsonb, created_at timestamptz);
            INSERT INTO auth.users VALUES
              ('11111111-1111-1111-1111-111111111111', 'ana@example.com', '{BCRYPT}', NULL, now(), NULL, '{{"full_name": "Ana"}}', '2026-01-01'),
              ('22222222-2222-2222-2222-222222222222', 'bo@example.com', '{BCRYPT}', '15550004444', NULL, now() + interval '1 day', '{{}}', '2026-01-02'),
              ('33333333-3333-3333-3333-333333333333', NULL, NULL, '15550001111', NULL, NULL, '{{}}', '2026-01-03');
            CREATE TABLE public.products (id uuid PRIMARY KEY, name text NOT NULL, code varchar(12), price numeric,
                stock int, active bool, tags text[], meta jsonb, created_at timestamptz, spot point);
            INSERT INTO public.products VALUES
              ('aaaaaaaa-0000-0000-0000-000000000001', 'Tea', 'T1', 2.5, 10, true, '{{a,b}}', '{{"k": 1}}', '2026-02-01', '(1,2)');
            CREATE TABLE public.slugs (key text PRIMARY KEY, v int);
            INSERT INTO public.slugs VALUES ('ok-1', 1), ('hello world', 2);
            ALTER TABLE public.products ENABLE ROW LEVEL SECURITY;
            CREATE POLICY own ON public.products FOR SELECT TO public USING (active);
            GRANT USAGE ON SCHEMA auth, public TO {role};
            GRANT SELECT ON ALL TABLES IN SCHEMA auth, public TO {role};
            "#
        ))
        .unwrap();
        Some(me)
    }

    fn url(&self, user: &str) -> String {
        match user {
            "ro" => format!("postgres://{}:ro_pass@127.0.0.1:55471/{}?sslmode=disable", self.role, self.db),
            _ => format!("postgres://postgres:zarpa@127.0.0.1:55471/{}?sslmode=disable", self.db),
        }
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        if let Ok(mut admin) = postgres::Client::connect(ADMIN, postgres::NoTls) {
            let _ = admin.batch_execute(&format!("DROP DATABASE IF EXISTS {} WITH (FORCE)", self.db));
            let _ = admin.batch_execute(&format!("DROP ROLE IF EXISTS {}", self.role));
        }
    }
}

macro_rules! source_or_skip {
    () => {
        match Source::new() {
            Some(s) => s,
            None => {
                eprintln!("skipped: no test Postgres on 127.0.0.1:55471");
                return;
            }
        }
    };
}

struct World {
    config: tempfile::TempDir,
    dir: tempfile::TempDir,
    target: MockServer,
    bodies: Arc<Mutex<Vec<(String, String)>>>,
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
    // An engine whose hash import routes read `phone`.
    target.mock(|when, then| {
        when.method(POST).path("/v1/users/md5");
        then.status(400).json_body(json!({"message": "Invalid `phone` param", "type": "general_argument_invalid"}));
    });
    let bodies = Arc::new(Mutex::new(Vec::new()));
    target.mock(|when, then| {
        when.is_true(|r| r.method_str() != "GET" && !r.uri().path().contains("session-key")).is_true(recorder(&bodies));
        then.status(201).json_body(json!({"$id": "x"}));
    });
    World { config, dir, target, bodies }
}

impl World {
    fn run(&self, url: &str, only: &str) -> (i32, String, String) {
        let args = ImportArgs {
            kind: Kind::Supabase,
            only: Some(only.into()),
            yes: true,
            dir: self.dir.path().to_path_buf(),
            key_env: Some(url.into()),
            ..ImportArgs::default()
        };
        let env = CliEnv {
            token: Ok(Secret::new(format!("zat_{}", "e5".repeat(24)))),
            token_endpoint: None,
            endpoint: Some(self.target.base_url()),
            config_dir: Some(self.config.path().to_path_buf()),
            locale: Locale::En,
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = import::run(&args, env, &mut Cursor::new(Vec::new()), &mut out, &mut err);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    fn body(&self, path: &str) -> Value {
        let b = self.bodies.lock().unwrap();
        serde_json::from_str(&b.iter().find(|(p, _)| p == path).unwrap_or_else(|| panic!("{path} in {b:?}")).1).unwrap()
    }

    fn bodies_at(&self, path: &str) -> Vec<Value> {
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
fn supabase_users_bcrypt_imported() {
    let src = source_or_skip!();
    let w = world();
    let (code, out, err) = w.run(&src.url("ro"), "users");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    let bcrypt = w.bodies_at("/v1/users/bcrypt");
    assert_eq!(bcrypt.len(), 2);
    assert_eq!(bcrypt[0]["password"], BCRYPT);
    assert_eq!(bcrypt[0]["userId"], "11111111-1111-1111-1111-111111111111");
    assert_eq!(bcrypt[0]["name"], "Ana");
    assert_eq!(bcrypt[1]["phone"], "+15550004444", "a password user keeps the phone");
    assert_eq!(w.body("/v1/users")["phone"], "+15550001111");
    assert_eq!(w.body("/v1/users/11111111-1111-1111-1111-111111111111/verification")["emailVerification"], true);
    assert_eq!(w.body("/v1/users/22222222-2222-2222-2222-222222222222/status")["status"], false);
    let state = std::fs::read_to_string(w.dir.path().join(".zarpa/import.json")).unwrap();
    for leaked in [BCRYPT, "ana@example.com", "ro_pass"] {
        assert!(!state.contains(leaked) && !out.contains(leaked) && !err.contains(leaked), "{leaked}");
    }
}

#[test]
fn supabase_connection_is_read_only() {
    let src = source_or_skip!();
    // Even with an owner's URL, the CLI's session cannot write.
    let mut c = supabase::connect(&src.url("admin"), None).unwrap();
    let e = c.batch_execute("CREATE TABLE public.intruder (id int)").unwrap_err();
    assert!(
        e.to_string().contains("read-only") || e.as_db_error().is_some_and(|d| d.message().contains("read-only")),
        "{e}"
    );
    let e = c.execute("DELETE FROM public.slugs", &[]).unwrap_err();
    assert!(e.as_db_error().is_some_and(|d| d.message().contains("read-only")), "{e}");
    // And the import works with a role that can only read.
    let w = world();
    let (code, out, err) = w.run(&src.url("ro"), "tables");
    assert_eq!(code, exit::RUNTIME, "the point column is reported: {out}\n{err}");
    assert!(!w.bodies_at("/v1/databases/main/collections/products/documents").is_empty());
}

#[test]
fn supabase_public_tables_to_collections_with_inferred_attributes() {
    let src = source_or_skip!();
    let w = world();
    let (_, out, _) = w.run(&src.url("ro"), "tables");
    assert_eq!(w.body("/v1/databases")["databaseId"], "main");
    let products =
        w.bodies_at("/v1/databases/main/collections").into_iter().find(|c| c["collectionId"] == "products").unwrap();
    assert_eq!((products["permissions"].clone(), products["documentSecurity"].clone()), (json!([]), json!(false)));
    let base = "/v1/databases/main/collections/products/attributes";
    let keys = |kind: &str| -> Vec<String> {
        w.bodies_at(&format!("{base}/{kind}")).iter().map(|a| a["key"].as_str().unwrap().to_string()).collect()
    };
    let strings = keys("string");
    for k in ["name", "code", "tags", "meta"] {
        assert!(strings.contains(&k.to_string()), "{k} in {strings:?}");
    }
    assert_eq!(keys("float"), ["price"]);
    assert_eq!(keys("integer"), ["stock"]);
    assert_eq!(keys("boolean"), ["active"]);
    assert_eq!(keys("datetime"), ["created_at"]);
    let code_attr = w.bodies_at(&format!("{base}/string")).into_iter().find(|a| a["key"] == "code").unwrap();
    assert_eq!(code_attr["size"], 12);
    let tags = w.bodies_at(&format!("{base}/string")).into_iter().find(|a| a["key"] == "tags").unwrap();
    assert_eq!(tags["array"], true);
    assert!(out.contains("column products.spot") && out.contains("point"), "{out}");
    let doc = &w.bodies_at("/v1/databases/main/collections/products/documents")[0];
    assert_eq!(doc["documentId"], "aaaaaaaa-0000-0000-0000-000000000001");
    assert_eq!(doc["data"]["name"], "Tea");
    assert_eq!(doc["data"]["meta"], "{\"k\":1}");
    assert_eq!(doc["data"]["tags"], json!(["a", "b"]));
    assert!(doc["data"].get("spot").is_none());
}

#[test]
fn invalid_ids_mapped_and_reported() {
    let src = source_or_skip!();
    let w = world();
    let (_, out, _) = w.run(&src.url("ro"), "tables");
    let ids: Vec<String> = w
        .bodies_at("/v1/databases/main/collections/slugs/documents")
        .iter()
        .map(|d| d["documentId"].as_str().unwrap().to_string())
        .collect();
    let (mapped, was_mapped) = supabase::document_id("hello world");
    assert!(was_mapped && mapped.starts_with('m') && mapped.len() == 21);
    assert_eq!(ids, ["hello world", "ok-1"].iter().map(|s| supabase::document_id(s).0).collect::<Vec<_>>());
    assert!(out.contains("primary key hello world is not a valid id; it became m"), "{out}");
}

#[test]
fn rls_policies_listed_as_checklist() {
    let src = source_or_skip!();
    let w = world();
    let (_, out, _) = w.run(&src.url("ro"), "tables");
    assert!(out.contains("to do by hand:"), "{out}");
    assert!(out.contains("table products: policy \"own\" (SELECT for public) using active"), "{out}");
}

#[test]
fn db_url_from_argv_refused() {
    let w = world();
    let args = ImportArgs {
        kind: Kind::Supabase,
        yes: true,
        dir: w.dir.path().to_path_buf(),
        key_on_argv: true,
        ..ImportArgs::default()
    };
    let env = CliEnv {
        token: Ok(Secret::new(format!("zat_{}", "e5".repeat(24)))),
        token_endpoint: None,
        endpoint: Some(w.target.base_url()),
        config_dir: Some(w.config.path().to_path_buf()),
        locale: Locale::En,
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = import::run(&args, env, &mut Cursor::new(Vec::new()), &mut out, &mut err);
    let err = String::from_utf8(err).unwrap();
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("SUPABASE_DB_URL") && err.contains("never takes"), "{err}");
}
