//! `zarpa deploy` of the multiplayer blocks against a mock engine: a room
//! worker deployed as a function before its rule, then leaderboards and
//! queues; re-runs change nothing; nothing is written when a worker is
//! missing.
use httpmock::prelude::*;
use httpmock::{HttpMockRequest, Mock, MockServer};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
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

const SCOPES: [&str; 4] = ["functions.read", "functions.write", "rooms.read", "rooms.write"];
const USERS: [&str; 2] = ["read(\"users\")", "update(\"users\")"];

/// Requests seen, in order: a label and the raw body.
type Log = Arc<Mutex<Vec<(&'static str, Vec<u8>)>>>;

fn game() -> Value {
    json!({"schemaVersion": 2,
        "rooms": [
            {"id": "match-*", "worker": "rooms/match.ts", "permissions": USERS, "tickHz": 30, "sendHz": 15,
             "memory": 1024, "ticketRequired": true,
             "inputSchema": {"play": {"fields": {"card": {"type": "string", "maxLen": 16}}, "cooldownMs": 500}}},
            {"id": "lobby", "permissions": ["read(\"users\")"], "listed": true}],
        "matchmaking": [{"id": "duel", "roomPrefix": "match-", "minPlayers": 2, "maxPlayers": 2,
                         "regions": ["eu", "us"], "skillLeaderboard": "elo", "permissions": ["read(\"users\")"]}],
        "leaderboards": [{"id": "elo", "sort": "desc", "operator": "latest", "reset": "never",
                          "permissions": ["read(\"users\")"]}]})
}

struct Project {
    _config: tempfile::TempDir,
    config: std::path::PathBuf,
    dir: tempfile::TempDir,
}

/// A linked project folder (project `shop`, vouched for) with `m` and a
/// worker folder.
fn project(server: &MockServer, m: &Value) -> Project {
    let config = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("zarpa.json"), m.to_string()).unwrap();
    ProjectFile { endpoint: server.base_url(), project_id: "shop".into(), org_id: "o".into(), pending: false }
        .write(dir.path())
        .unwrap();
    let ep = Endpoint::parse(&server.base_url()).unwrap();
    Proofs::new(config.path()).record("shop", "o", &ep, dir.path()).unwrap();
    for (rel, text) in [
        ("rooms/match.ts", "export default { onTick(room: unknown): void {} };\n"),
        ("rooms/package.json", "{\"type\": \"module\"}\n"),
        ("rooms/.env", "SECRET=1\n"),
        ("web/index.html", "<p>hi</p>\n"),
    ] {
        let p = dir.path().join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    Project { config: config.path().to_path_buf(), _config: config, dir }
}

fn deploy_run(p: &Project, server: &MockServer, schema: bool, functions: bool) -> (i32, String, String) {
    let args = DeployArgs {
        schema,
        functions,
        dir: p.dir.path().to_path_buf(),
        wait: Wait { interval: Duration::from_millis(1), timeout: Duration::from_secs(10) },
        ..DeployArgs::default()
    };
    let env = CliEnv {
        token: Ok(Secret::new(format!("zat_{}", "e7".repeat(24)))),
        token_endpoint: None,
        endpoint: Some(server.base_url()),
        config_dir: Some(p.config.clone()),
        locale: Locale::En,
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = deploy::run(&args, env, &mut out, &mut err);
    (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
}

/// Capabilities, session key, runtimes, an empty schema and a clean doctor.
fn engine() -> MockServer {
    let server = MockServer::start();
    let mocks: [(&str, Value); 6] = [
        ("/v1/zarpa/capabilities", json!({"version": "zarpa-1", "capabilities": ["db", "functions", "rooms"]})),
        ("/v1/functions/runtimes", json!({"total": 2, "runtimes": [{"$id": "node-22"}, {"$id": "bun-1.3"}]})),
        ("/v1/databases/main", json!({"$id": "main", "name": "Main"})),
        ("/v1/databases/main/collections", json!({"total": 0, "collections": []})),
        ("/v1/storage/buckets", json!({"total": 0, "buckets": []})),
        ("/v1/zarpa/console/projects/shop/doctor", json!({"lastRunAt": null, "findings": []})),
    ];
    for (path, body) in mocks {
        server.mock(|when, then| {
            when.method(GET).path(path);
            then.status(200).json_body(body);
        });
    }
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/projects/shop/session-key");
        then.status(201).json_body(json!({"keyId": "k", "secret": "zk_session", "scopes": SCOPES, "expiresAt": null}));
    });
    server
}

/// Logs `label` (and the body) each time a `method` request to `path` arrives.
fn logged(
    log: &Log,
    label: &'static str,
    method: &'static str,
    path: &'static str,
) -> impl Fn(&HttpMockRequest) -> bool + Send + Sync + 'static {
    let log = Arc::clone(log);
    move |req| {
        let hit = req.method_str() == method && req.uri().path() == path;
        if hit {
            log.lock().unwrap().push((label, req.body_vec()));
        }
        hit
    }
}

/// The position and JSON body of the first `label` request.
fn first(log: &Log, label: &str) -> (usize, Value) {
    let log = log.lock().unwrap();
    let (i, (_, body)) = log.iter().enumerate().find(|(_, (l, _))| *l == label).expect(label);
    (i, serde_json::from_slice(body).unwrap_or(Value::Null))
}

fn not_found<'a>(server: &'a MockServer, path: &'static str) -> Mock<'a> {
    server.mock(|when, then| {
        when.method(GET).path(path);
        then.status(404).json_body(json!({"message": "not found", "code": 404, "type": "not_found"}));
    })
}

/// The files of the deployment upload (the multipart `code` part).
fn uploaded(log: &Log) -> Vec<String> {
    let body = log.lock().unwrap().iter().find(|(l, _)| *l == "upload").map(|(_, b)| b.clone()).unwrap();
    let marker = b"filename=\"code.tar.gz\"";
    let at = body.windows(marker.len()).position(|w| w == marker).expect("a code part");
    let start = at + body[at..].windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    let end = body.windows(4).rposition(|w| w == b"\r\n--").unwrap();
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(&body[start..end]));
    let mut out: Vec<String> =
        tar.entries().unwrap().map(|e| e.unwrap().path().unwrap().display().to_string()).collect();
    out.sort();
    out
}

#[test]
fn worker_deploys_as_a_function_before_its_rule_then_boards_and_queues() {
    let server = engine();
    let p = project(&server, &game());
    let log: Log = Arc::default();
    let used = Arc::new(AtomicBool::new(false));
    server.mock(|when, then| {
        let used = Arc::clone(&used);
        when.method(GET).path("/v1/functions/room-match").is_true(move |_| !used.swap(true, Ordering::SeqCst));
        then.status(404).json_body(json!({"message": "Function not found", "type": "function_not_found", "code": 404}));
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/functions/room-match");
        then.status(200).json_body(json!({"$id": "room-match", "deploymentId": "d1"}));
    });
    let posts: [(&'static str, &'static str, Value); 5] = [
        ("function", "/v1/functions", json!({"$id": "room-match"})),
        ("upload", "/v1/functions/room-match/deployments", json!({"$id": "d1", "status": "ready"})),
        ("rule", "/v1/zarpa/rooms", json!({})),
        ("board", "/v1/zarpa/leaderboards", json!({})),
        ("queue", "/v1/zarpa/matchmaking/queues", json!({})),
    ];
    for (label, path, answer) in posts {
        server.mock(|when, then| {
            when.is_true(logged(&log, label, "POST", path));
            then.status(201).json_body(answer);
        });
    }
    server.mock(|when, then| {
        when.method(GET).path("/v1/functions/room-match/deployments/d1");
        then.status(200).json_body(json!({"$id": "d1", "status": "ready"}));
    });
    for path in [
        "/v1/zarpa/rooms/match-%2A",
        "/v1/zarpa/rooms/lobby",
        "/v1/zarpa/leaderboards/elo",
        "/v1/zarpa/matchmaking/queues/duel",
    ] {
        not_found(&server, path);
    }
    let (code, out, err) = deploy_run(&p, &server, true, true);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    for line in [
        "room worker room-match: created",
        "room worker room-match: ready, active deployment d1",
        "room rule match-*: created",
        "room rule lobby: created",
        "leaderboard elo: created",
        "matchmaking queue duel: created",
    ] {
        assert!(out.contains(line), "{line}: {out}");
    }
    assert!(!out.contains("url:"), "a worker has no URL: {out}");

    let (f_at, function) = first(&log, "function");
    assert_eq!(function["functionId"], "room-match");
    assert_eq!(function["runtime"], "bun-1.3");
    assert_eq!(function["entrypoint"], "match.ts");
    assert_eq!(function["execute"], json!([]));
    assert_eq!(function["runtimeSpecification"], "s-1vcpu-1gb");
    // Only the worker folder is uploaded, without its .env.
    assert_eq!(uploaded(&log), ["match.ts", "package.json"]);

    let (r_at, rule) = first(&log, "rule");
    assert!(f_at < r_at, "the worker is deployed before its rule");
    assert_eq!(
        rule,
        json!({"roomId": "match-*", "name": "match-*", "permissions": USERS, "authority": "worker",
               "workerFunction": "room-match", "tickHz": 30, "sendHz": 15, "ticketRequired": true,
               "inputSchema": {"play": {"fields": {"card": {"type": "string", "maxLen": 16}}, "cooldownMs": 500}}})
    );
    let (b_at, board) = first(&log, "board");
    let (q_at, queue) = first(&log, "queue");
    assert!(r_at < b_at && b_at < q_at, "rules, then boards, then queues");
    assert_eq!(
        board,
        json!({"leaderboardId": "elo", "name": "elo", "sort": "desc", "operator": "latest", "reset": "never",
               "permissions": ["read(\"users\")"]})
    );
    assert_eq!(
        queue,
        json!({"queueId": "duel", "roomPrefix": "match-", "minPlayers": 2, "maxPlayers": 2, "regions": ["eu", "us"],
               "skillLeaderboard": "elo", "permissions": ["read(\"users\")"]})
    );
}

#[test]
fn missing_worker_file_writes_nothing() {
    let server = engine();
    let mut m = game();
    m["rooms"][0]["worker"] = json!("rooms/gone.ts");
    let p = project(&server, &m);
    let writes = server.mock(|when, then| {
        when.is_true(|req| req.method_str() != "GET" && !req.uri().path().ends_with("/session-key"));
        then.status(500);
    });
    let (code, out, err) = deploy_run(&p, &server, true, true);
    assert_eq!(code, exit::USAGE, "{out}\n{err}");
    assert!(err.contains("room worker room-match: worker gone.ts is not a file"), "{err}");
    assert_eq!(writes.calls(), 0);
}
