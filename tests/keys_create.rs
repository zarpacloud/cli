//! `zarpa keys create`: the key goes only into the env file (mode 0600,
//! one line replaced, git-ignored), never on screen or in `--json`; and
//! `zarpa env pull --with-project`.
use httpmock::prelude::*;
use httpmock::{HttpMockRequest, Mock, MockServer};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use zarpa_cli::commands::CliEnv;
use zarpa_cli::commands::keys::{self, KeysArgs};
use zarpa_cli::endpoint::Endpoint;
use zarpa_cli::envfile::ProjectFile;
use zarpa_cli::exit;
use zarpa_cli::git::Git;
use zarpa_cli::http::Secret;
use zarpa_cli::locale::Locale;
use zarpa_cli::proof::Proofs;

const KEY: &str = "zk_fake_test_key_never_real_0000000000000000";

struct Proj {
    config: tempfile::TempDir,
    dir: tempfile::TempDir,
    gitconfig: PathBuf,
}

fn project(server: &MockServer) -> Proj {
    let (config, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    ProjectFile { endpoint: server.base_url(), project_id: "shop".into(), org_id: "o".into(), pending: false }
        .write(dir.path())
        .unwrap();
    Proofs::new(config.path()).record("shop", "o", &Endpoint::parse(&server.base_url()).unwrap(), dir.path()).unwrap();
    let gitconfig = config.path().join("gitconfig");
    std::fs::write(&gitconfig, "[user]\n\tname = T\n\temail = t@example.com\n").unwrap();
    Proj { config, dir, gitconfig }
}

impl Proj {
    fn env(&self, server: &MockServer) -> CliEnv {
        CliEnv {
            token: Ok(Secret::new(format!("zat_{}", "d5".repeat(24)))),
            token_endpoint: None,
            endpoint: Some(server.base_url()),
            config_dir: Some(self.config.path().to_path_buf()),
            locale: Locale::En,
        }
    }

    fn args(&self, env_file: Option<&str>) -> KeysArgs {
        KeysArgs {
            name: "local-dev".into(),
            scopes: "documents.read,rows.read".into(),
            env_file: env_file.map(PathBuf::from),
            dir: self.dir.path().to_path_buf(),
            git: Git { off: false, global_config: Some(self.gitconfig.clone()) },
            ..KeysArgs::default()
        }
    }

    fn keys(&self, server: &MockServer, args: &KeysArgs) -> (i32, String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = keys::run(args, self.env(server), &mut out, &mut err);
        let (out, err) = (String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap());
        assert!(!out.contains(KEY) && !err.contains(KEY), "the key was printed:\n{out}\n{err}");
        (code, out, err)
    }

    fn git(&self, args: &[&str]) {
        let ok = Command::new("git")
            .arg("-C")
            .arg(self.dir.path())
            .args(args)
            .env("GIT_CONFIG_GLOBAL", &self.gitconfig)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(ok.status.success(), "{}", String::from_utf8_lossy(&ok.stderr));
    }

    fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.dir.path().join(rel)).unwrap_or_default()
    }
}

/// The console's key route, recording bodies.
fn mint<'a>(server: &'a MockServer, seen: &Arc<Mutex<Vec<Value>>>) -> Mock<'a> {
    let store = Arc::clone(seen);
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/projects/shop/keys").is_true(move |r: &HttpMockRequest| {
            store.lock().unwrap().push(serde_json::from_slice(&r.body_vec()).unwrap());
            true
        });
        then.status(201)
            .json_body(json!({"secret": KEY, "item": {"id": "key1", "name": "local-dev", "prefix": "zk_fake_",
            "scopes": ["documents.read", "rows.read"], "expiresAt": "2027-03-14T10:00:00Z"}}));
    })
}

fn mode(p: &Path) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }
    #[cfg(not(unix))]
    {
        let _ = p;
        0o600
    }
}

#[test]
fn without_an_env_file_nothing_is_created() {
    let server = MockServer::start();
    let any = server.mock(|when, then| {
        when.any_request();
        then.status(500);
    });
    let p = project(&server);
    let (code, _, err) = p.keys(&server, &p.args(None));
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("never prints a key") && err.contains("--env-file"), "{err}");
    assert_eq!(any.calls(), 0);
}

#[test]
fn the_key_goes_only_into_the_env_file() {
    let server = MockServer::start();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let m = mint(&server, &seen);
    let p = project(&server);
    std::fs::write(p.dir.path().join(".env.local"), "# mine\nSERVER_API_KEY=old\nOTHER=keep\n").unwrap();
    let (code, out, err) = p.keys(&server, &p.args(Some(".env.local")));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    m.assert_calls(1);
    assert_eq!(
        seen.lock().unwrap()[0],
        json!({"name": "local-dev", "scopes": ["documents.read", "rows.read"], "expiresInDays": 90})
    );
    assert_eq!(p.read(".env.local"), format!("# mine\nSERVER_API_KEY={KEY}\nOTHER=keep\n"));
    assert_eq!(mode(&p.dir.path().join(".env.local")), 0o600);
    let fp = keys::fingerprint(KEY);
    assert_eq!(fp.len(), 8);
    assert!(out.contains(&format!("fingerprint {fp}")) && out.contains("scopes documents.read, rows.read"), "{out}");
    assert!(out.contains("expires 2027-03-14T10:00:00Z") && !out.contains("zk_fake_"), "{out}");
    // --json: the same facts, never the key.
    let args =
        KeysArgs { json: true, var: Some("APP_KEY".into()), expires: Some("30d".into()), ..p.args(Some(".env")) };
    let (code, out, _) = p.keys(&server, &args);
    assert_eq!(code, exit::OK);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["fingerprint"], fp);
    assert_eq!(
        (v["var"].clone(), v["name"].clone(), v["tightened"].clone()),
        (json!("APP_KEY"), json!("local-dev"), json!(false))
    );
    assert_eq!(v["gitignored"], Value::Null, "not a repository");
    assert_eq!(seen.lock().unwrap()[1]["expiresInDays"], 30);
    assert_eq!(p.read(".env"), format!("# Written by zarpa. Never commit this file.\nAPP_KEY={KEY}\n"));
    assert_eq!(mode(&p.dir.path().join(".env")), 0o600);
}

#[cfg(unix)]
#[test]
fn a_looser_file_is_tightened_and_said_so() {
    use std::os::unix::fs::PermissionsExt;
    let server = MockServer::start();
    mint(&server, &Arc::new(Mutex::new(Vec::new())));
    let p = project(&server);
    let f = p.dir.path().join(".env.local");
    std::fs::write(&f, "A=1\n").unwrap();
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
    let (code, out, _) = p.keys(&server, &p.args(Some(".env.local")));
    assert_eq!(code, exit::OK);
    assert_eq!(mode(&f), 0o600);
    assert!(out.contains(".env.local was readable by others: its mode is 0600 now"), "{out}");
}

#[test]
fn in_a_repository_the_file_is_git_ignored_once_and_tracked_files_warned() {
    let server = MockServer::start();
    mint(&server, &Arc::new(Mutex::new(Vec::new())));
    let p = project(&server);
    p.git(&["init", "-q"]);
    std::fs::write(p.dir.path().join(".gitignore"), "node_modules\n").unwrap();
    let (code, _, err) = p.keys(&server, &p.args(Some(".env.dev")));
    assert_eq!(code, exit::OK, "{err}");
    assert_eq!(p.read(".gitignore"), "node_modules\n.env.dev\n");
    assert!(err.contains(".env.dev added to"), "{err}");
    // Again: already ignored, no duplicate line.
    let (code, _, _) = p.keys(&server, &p.args(Some(".env.dev")));
    assert_eq!(code, exit::OK);
    assert_eq!(p.read(".gitignore"), "node_modules\n.env.dev\n");
    // A tracked file: a loud warning.
    std::fs::write(p.dir.path().join("secrets.env"), "X=1\n").unwrap();
    p.git(&["add", "secrets.env"]);
    let args = KeysArgs { json: true, ..p.args(Some("secrets.env")) };
    let (code, out, err) = p.keys(&server, &args);
    assert_eq!(code, exit::OK);
    assert!(err.contains("WARNING: secrets.env is tracked by git"), "{err}");
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!((v["tracked"].clone(), v["gitignored"].clone()), (json!(true), json!(true)));
}

#[test]
fn bad_flags_are_refused_before_any_request() {
    let server = MockServer::start();
    let any = server.mock(|when, then| {
        when.any_request();
        then.status(500);
    });
    let p = project(&server);
    let cases: Vec<(KeysArgs, &str)> = vec![
        (KeysArgs { expires: Some("never".into()), ..p.args(Some(".env")) }, "always expire"),
        (KeysArgs { expires: Some("0d".into()), ..p.args(Some(".env")) }, "1d to 3650d"),
        (KeysArgs { expires: Some("3651d".into()), ..p.args(Some(".env")) }, "1d to 3650d"),
        (KeysArgs { expires: Some("90".into()), ..p.args(Some(".env")) }, "1d to 3650d"),
        (KeysArgs { scopes: "account".into(), ..p.args(Some(".env")) }, "user scope"),
        (KeysArgs { scopes: "*".into(), ..p.args(Some(".env")) }, "wildcards"),
        (KeysArgs { var: Some("NEXT_PUBLIC_KEY".into()), ..p.args(Some(".env")) }, "browser"),
        (KeysArgs { var: Some("BAD-NAME".into()), ..p.args(Some(".env")) }, "not a variable name"),
        (KeysArgs { ..p.args(Some("missing/dir/.env")) }, "does not exist"),
    ];
    for (args, needle) in cases {
        let (code, _, err) = p.keys(&server, &args);
        assert_eq!(code, exit::USAGE, "{needle}");
        assert!(err.contains(needle), "{needle}: {err}");
    }
    assert_eq!(any.calls(), 0);
    assert_eq!(keys::parse_expires("365d"), Ok(365));
}

#[test]
fn env_pull_with_project_writes_the_endpoint_and_project() {
    use zarpa_cli::commands::env::{self, EnvAction, EnvArgs};
    let server = MockServer::start();
    let p = project(&server);
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/manifest/v2/full.json");
    std::fs::copy(fixture, p.dir.path().join("zarpa.json")).unwrap();
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/projects/shop/session-key");
        then.status(201).json_body(json!({"keyId": "k", "secret": "zk_session", "scopes": []}));
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web");
        then.status(200).json_body(json!({"$id": "web"}));
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web/variables");
        then.status(200).json_body(json!({"total": 2, "variables": [
            {"$id": "a", "key": "SESSION_SECRET", "value": "", "secret": true},
            {"$id": "b", "key": "PUBLIC_SITE_TITLE", "value": "Shop", "secret": false}]}));
    });
    std::fs::write(p.dir.path().join(".env.local"), "# mine\nSERVER_API_KEY=zk_x\n").unwrap();
    let args = EnvArgs {
        action: EnvAction::PullWithProject,
        site: None,
        function: None,
        dir: p.dir.path().to_path_buf(),
        project: None,
        endpoint: None,
        json: true,
        tty: false,
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = env::run(&args, p.env(&server), &mut std::io::empty(), &mut out, &mut err);
    assert_eq!(code, exit::OK, "{}", String::from_utf8_lossy(&err));
    let base = server.base_url();
    assert_eq!(
        p.read(".env.local"),
        format!(
            "# mine\nSERVER_API_KEY=zk_x\nPUBLIC_SITE_TITLE=Shop\nZARPA_ENDPOINT={base}\nZARPA_PROJECT_ID=shop\n\
             NEXT_PUBLIC_ZARPA_ENDPOINT={base}/v1\nNEXT_PUBLIC_ZARPA_PROJECT=shop\n"
        )
    );
    let v: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(
        v["names"],
        json!([
            "PUBLIC_SITE_TITLE",
            "ZARPA_ENDPOINT",
            "ZARPA_PROJECT_ID",
            "NEXT_PUBLIC_ZARPA_ENDPOINT",
            "NEXT_PUBLIC_ZARPA_PROJECT"
        ])
    );
}
