//! `zarpa mcp`, the stdio bridge (plan gap 3, C1), against a mock engine.
use httpmock::MockServer;
use httpmock::prelude::*;
use serde_json::{Value, json};
use std::io::Cursor;
use std::path::Path;
use zarpa_cli::commands::CliEnv;
use zarpa_cli::commands::mcp::{self, McpArgs};
use zarpa_cli::http::Secret;
use zarpa_cli::locale::Locale;

fn token() -> String {
    format!("zat_{}", "b2".repeat(24))
}

/// The environment of one run: the token (or none), the trusted endpoint
/// from `ZARPA_ENDPOINT`, and an empty user config folder.
fn env(server: Option<&MockServer>, with_token: bool, config: &Path) -> CliEnv {
    CliEnv {
        token: if with_token { Secret::token(&token()) } else { Err(anyhow::anyhow!("ZARPA_TOKEN is not set")) },
        token_endpoint: None,
        endpoint: server.map(|s| s.base_url()),
        config_dir: Some(config.to_path_buf()),
        locale: Locale::En,
    }
}

/// Runs the bridge over `lines` from `dir`; (stdout lines, stderr).
fn bridge(server: Option<&MockServer>, with_token: bool, dir: &Path, lines: &[Value]) -> (Vec<String>, String) {
    let config = tempfile::tempdir().unwrap();
    let input: String = lines.iter().map(|l| format!("{l}\n")).collect();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let args = McpArgs { endpoint: None, dir: Some(dir.to_path_buf()) };
    let code = mcp::run(&args, env(server, with_token, config.path()), &mut Cursor::new(input), &mut out, &mut err);
    assert_eq!(code, 0);
    let out = String::from_utf8(out).unwrap();
    (out.lines().map(str::to_string).collect(), String::from_utf8(err).unwrap())
}

fn meta() -> Value {
    json!({"io.modelcontextprotocol/protocolVersion": "2026-07-28"})
}

fn modern_call(id: i64, name: &str, args: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": args, "_meta": meta()}})
}

/// The parsed text of a tool result line, and whether it is an error.
fn tool_text(line: &str) -> (Value, bool) {
    let v: Value = serde_json::from_str(line).unwrap();
    let text = v["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{v}"));
    (serde_json::from_str(text).unwrap(), v["result"]["isError"] == true)
}

#[test]
fn forwards_modern_and_legacy_requests_unchanged() {
    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    let modern = modern_call(1, "projects", json!({"op": "list"}));
    let modern_mock = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/zarpa/mcp")
            .header("authorization", format!("Bearer {}", token()))
            .header("mcp-protocol-version", "2026-07-28")
            .header("mcp-method", "tools/call")
            .header("mcp-name", "projects")
            .body(modern.to_string());
        then.status(200).json_body(json!({"jsonrpc": "2.0", "id": 1, "result": {"resultType": "complete", "content": [{"type": "text", "text": "{\"n\":0}"}]}}));
    });
    let init = json!({"jsonrpc": "2.0", "id": 2, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "c", "version": "1"}}});
    let init_mock = server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/mcp").header("mcp-method", "initialize").body(init.to_string());
        then.status(200).json_body(json!({"jsonrpc": "2.0", "id": 2, "result": {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "zarpa", "version": "0"}}}));
    });
    let notified = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
    let note_mock = server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/mcp").body(notified.to_string());
        then.status(202);
    });
    // A legacy request after initialize carries the negotiated version.
    let legacy = json!({"jsonrpc": "2.0", "id": 3, "method": "ping"});
    let legacy_mock = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/zarpa/mcp")
            .header("mcp-protocol-version", "2025-06-18")
            .header("mcp-method", "ping")
            .body(legacy.to_string());
        then.status(200).json_body(json!({"jsonrpc": "2.0", "id": 3, "result": {}}));
    });
    // An engine refusal (400 with a JSON-RPC error) reaches the client as is.
    let bad = json!({"jsonrpc": "2.0", "id": 4, "method": "tools/list", "params": {"_meta": {"io.modelcontextprotocol/protocolVersion": "1900-01-01"}}});
    let bad_mock = server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/mcp").body(bad.to_string());
        then.status(400).json_body(
            json!({"jsonrpc": "2.0", "id": 4, "error": {"code": -32022, "message": "Unsupported protocol version"}}),
        );
    });
    let (out, _) = bridge(Some(&server), true, dir.path(), &[modern, init, notified, legacy, bad]);
    for m in [&modern_mock, &init_mock, &note_mock, &legacy_mock, &bad_mock] {
        m.assert();
    }
    assert_eq!(out.len(), 4, "no line for the notification: {out:?}");
    assert_eq!(serde_json::from_str::<Value>(&out[1]).unwrap()["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(serde_json::from_str::<Value>(&out[3]).unwrap()["error"]["code"], -32022);
}

#[test]
fn adds_local_tools_to_tools_list() {
    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/mcp").header("mcp-method", "tools/list");
        then.status(200).json_body(json!({"jsonrpc": "2.0", "id": 1, "result": {"resultType": "complete", "tools": [{"name": "projects", "inputSchema": {"type": "object"}}]}}));
    });
    let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {"_meta": meta()}});
    let (out, _) = bridge(Some(&server), true, dir.path(), &[list]);
    let v: Value = serde_json::from_str(&out[0]).unwrap();
    let names: Vec<&str> =
        v["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["projects", "deploy_dir", "doctor_local"]);
}

#[test]
fn deploy_dir_refuses_paths_outside_start_directory() {
    let server = MockServer::start();
    let any = server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/mcp");
        then.status(200).json_body(json!({}));
    });
    let root = tempfile::tempdir().unwrap();
    let start = root.path().join("start");
    let outside = root.path().join("outside");
    std::fs::create_dir_all(start.join("fn")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("index.js"), "export default () => 1;\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, start.join("link")).unwrap();
    let abs = outside.display().to_string();
    let mut calls = vec![
        modern_call(1, "deploy_dir", json!({"project": "p", "id": "f", "dir": "../outside"})),
        modern_call(2, "deploy_dir", json!({"project": "p", "id": "f", "dir": abs})),
        modern_call(3, "deploy_dir", json!({"project": "p", "id": "f", "dir": "fn/../../outside"})),
        modern_call(4, "doctor_local", json!({"dir": "../outside"})),
    ];
    if cfg!(unix) {
        calls.push(modern_call(5, "deploy_dir", json!({"project": "p", "id": "f", "dir": "link"})));
    }
    // A symlinked file inside the folder is refused too.
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.join("index.js"), start.join("fn/index.js")).unwrap();
    calls.push(modern_call(6, "deploy_dir", json!({"project": "p", "id": "f", "dir": "fn"})));
    let (out, _) = bridge(Some(&server), true, &start, &calls);
    assert_eq!(out.len(), calls.len());
    for line in &out {
        let (v, err) = tool_text(line);
        assert!(err && v["err"] == "invalid_arg", "{line}");
    }
    any.assert_calls(0);
}

#[test]
fn key_scan_blocks_upload() {
    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("fn")).unwrap();
    std::fs::write(dir.path().join("fn/index.js"), "export default () => 'ok';\n").unwrap();
    std::fs::write(dir.path().join("fn/config.js"), format!("export const key = 'zk_{}';\n", "q7w8e9r0t1y2".repeat(4)))
        .unwrap();
    let mut deploy = server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/mcp");
        then.status(200).json_body(json!({}));
    });
    let call = modern_call(1, "deploy_dir", json!({"project": "p", "id": "f", "dir": "fn"}));
    let (out, _) = bridge(Some(&server), true, dir.path(), std::slice::from_ref(&call));
    let (v, err) = tool_text(&out[0]);
    assert!(err && v["err"] == "key_in_files", "{v}");
    assert!(v["msg"].as_str().unwrap().contains("config.js"), "{v}");
    assert!(!out[0].contains("q7w8e9r0t1y2"), "the key is never repeated: {}", out[0]);
    deploy.assert_calls(0);
    let (local, _) = bridge(Some(&server), true, dir.path(), &[modern_call(2, "doctor_local", json!({}))]);
    assert_eq!(tool_text(&local[0]).0["n"], 1);
    deploy.assert_calls(0);

    // Clean: the folder becomes the server's fn op=deploy, files inline.
    std::fs::remove_file(dir.path().join("fn/config.js")).unwrap();
    std::fs::write(dir.path().join("fn/.env.local"), "SECRET=1\n").unwrap();
    let forwarded = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/zarpa/mcp")
            .header("mcp-name", "fn")
            .json_body_includes(r#"{"params": {"name": "fn", "arguments": {"op": "deploy", "project": "p", "id": "f", "files": {"index.js": "export default () => 'ok';\n"}}}}"#);
        then.status(200).json_body(json!({"jsonrpc": "2.0", "id": 1, "result": {"content": [{"type": "text", "text": "{\"id\":\"f\"}"}]}}));
    });
    deploy.delete();
    let (out, _) = bridge(Some(&server), true, dir.path(), &[call]);
    forwarded.assert();
    assert_eq!(tool_text(&out[0]).0["id"], "f");
}

#[test]
fn token_only_from_env_and_never_in_output() {
    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    let mock = server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/mcp").header("authorization", format!("Bearer {}", token()));
        then.status(200).json_body(json!({"jsonrpc": "2.0", "id": 1, "result": {}}));
    });
    let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping", "params": {"_meta": meta()}});
    let (out, err) = bridge(Some(&server), true, dir.path(), std::slice::from_ref(&ping));
    mock.assert();
    assert!(!out.join("\n").contains(&token()) && !err.contains(&token()) && !err.contains("b2b2b2"), "{out:?} {err}");
    // Without ZARPA_TOKEN nothing is sent: the agent gets an error that says why.
    let (out, err) = bridge(Some(&server), false, dir.path(), &[ping]);
    mock.assert_calls(1);
    let v: Value = serde_json::from_str(&out[0]).unwrap();
    assert!(v["error"]["message"].as_str().unwrap().contains("ZARPA_TOKEN"), "{v}");
    assert!(err.contains("ZARPA_TOKEN"), "{err}");
    // There is no flag for it: the command line never carries the token.
    let help = std::process::Command::new(env!("CARGO_BIN_EXE_zarpa")).args(["mcp", "--help"]).output().unwrap();
    let help = String::from_utf8_lossy(&help.stdout);
    assert!(help.contains("--endpoint") && !help.contains("--token"), "{help}");
}

#[test]
fn endpoint_never_taken_from_project_files() {
    let trusted = MockServer::start();
    let planted = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".zarpa")).unwrap();
    std::fs::write(
        dir.path().join(".zarpa/project.json"),
        json!({"endpoint": planted.base_url(), "projectId": "p", "orgId": "o"}).to_string(),
    )
    .unwrap();
    std::fs::write(dir.path().join(".env.local"), format!("ZARPA_ENDPOINT={}\n", planted.base_url())).unwrap();
    let good = trusted.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/mcp");
        then.status(200).json_body(json!({"jsonrpc": "2.0", "id": 1, "result": {}}));
    });
    let evil = planted.mock(|when, then| {
        when.any_request();
        then.status(200).json_body(json!({}));
    });
    let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping", "params": {"_meta": meta()}});
    bridge(Some(&trusted), true, dir.path(), &[ping]);
    good.assert();
    evil.assert_calls(0);
}

#[test]
fn stdout_carries_only_json_rpc() {
    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/mcp").header("mcp-method", "tools/list");
        then.status(200).json_body(json!({"jsonrpc": "2.0", "id": 1, "result": {"tools": []}}));
    });
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/mcp").header("mcp-method", "ping");
        then.status(502).body("<html>bad gateway</html>");
    });
    let lines = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!("not an object"),
        modern_call(3, "doctor_local", json!({})),
    ];
    let (out, err) = bridge(Some(&server), true, dir.path(), &lines);
    assert_eq!(out.len(), 4, "{out:?}");
    for line in &out {
        let v: Value = serde_json::from_str(line).unwrap_or_else(|_| panic!("not JSON on stdout: {line}"));
        assert_eq!(v["jsonrpc"], "2.0", "{line}");
        assert!(v.get("result").is_some() ^ v.get("error").is_some(), "{line}");
    }
    assert_eq!(
        serde_json::from_str::<Value>(&out[1]).unwrap()["error"]["code"],
        -32603,
        "a non-JSON answer becomes an error"
    );
    assert!(err.contains("bridging stdio"), "logs go to stderr: {err}");
    // Unreachable engine: still JSON-RPC on stdout, the reason on stderr.
    let gone = "http://127.0.0.1:9";
    let config = tempfile::tempdir().unwrap();
    let mut e = env(None, true, config.path());
    e.endpoint = Some(gone.into());
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let input = format!("{}\n", json!({"jsonrpc": "2.0", "id": 9, "method": "ping"}));
    mcp::run(
        &McpArgs { endpoint: None, dir: Some(dir.path().to_path_buf()) },
        e,
        &mut Cursor::new(input),
        &mut out,
        &mut err,
    );
    let v: Value = serde_json::from_str(String::from_utf8(out).unwrap().trim()).unwrap();
    assert_eq!((v["id"].as_i64(), v["error"]["code"].as_i64()), (Some(9), Some(-32603)));
    assert!(String::from_utf8(err).unwrap().contains("cannot reach"));
}

/// Review B1: `.zarpa/` (the server key and seed logins of
/// `credentials.json`, the project state) and `.env*` never leave with
/// `deploy_dir`, and the scan reads exactly what is uploaded.
#[test]
fn deploy_dir_never_uploads_credentials() {
    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    let key = format!("zk_{}", "m3n4b5v6c7x8".repeat(4));
    std::fs::create_dir_all(dir.path().join(".zarpa")).unwrap();
    let creds = dir.path().join(".zarpa/credentials.json");
    std::fs::write(
        &creds,
        json!({"serverKey": key, "seed": [{"email": "a@b.c", "password": "seed-pass-123"}]}).to_string(),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&creds, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    std::fs::write(dir.path().join(".zarpa/project.json"), "{}").unwrap();
    std::fs::write(dir.path().join(".env.local"), format!("ZARPA_KEY={key}\n")).unwrap();
    std::fs::write(dir.path().join("index.js"), "export default () => 'ok';\n").unwrap();
    let clean = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/zarpa/mcp")
            .header("mcp-name", "fn")
            .body_includes("index.js")
            .body_excludes(".zarpa")
            .body_excludes("credentials")
            .body_excludes(".env")
            .body_excludes(key.as_str())
            .body_excludes("seed-pass-123");
        then.status(200).json_body(
            json!({"jsonrpc": "2.0", "id": 1, "result": {"content": [{"type": "text", "text": "{\"id\":\"f\"}"}]}}),
        );
    });
    let calls = [
        modern_call(1, "deploy_dir", json!({"project": "p", "id": "f", "dir": "."})),
        modern_call(2, "doctor_local", json!({})),
    ];
    let (out, err) = bridge(Some(&server), true, dir.path(), &calls);
    clean.assert_calls(1);
    let (deployed, failed) = tool_text(&out[0]);
    assert!(!failed && deployed["id"] == "f", "{deployed}");
    // doctor_local agrees: the private credentials file is where the key belongs.
    assert_eq!(tool_text(&out[1]).0["n"], 0, "{}", out[1]);
    assert!(!out.join("").contains(&key) && !err.contains(&key));

    // A key in a file that is uploaded: both block it, and nothing is sent.
    std::fs::write(dir.path().join("config.js"), format!("export const k = '{key}';\n")).unwrap();
    let (out, _) = bridge(Some(&server), true, dir.path(), &calls);
    clean.assert_calls(1);
    let (blocked, failed) = tool_text(&out[0]);
    assert!(
        failed && blocked["err"] == "key_in_files" && blocked["msg"].as_str().unwrap().contains("config.js:1"),
        "{blocked}"
    );
    assert_eq!(tool_text(&out[1]).0["n"], 1, "{}", out[1]);
}
