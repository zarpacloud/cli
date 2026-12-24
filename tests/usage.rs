//! `zarpa usage` and the post-command usage warning against a mock engine.
use httpmock::prelude::*;
use httpmock::{Mock, MockServer};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use time::OffsetDateTime;
use zarpa_cli::commands::CliEnv;
use zarpa_cli::commands::usage::{UsageArgs, run};
use zarpa_cli::exit;
use zarpa_cli::http::Secret;
use zarpa_cli::locale::Locale;
use zarpa_cli::usage::{self, Usage};

fn token() -> Secret {
    Secret::new(format!("zat_{}", "a1".repeat(24)))
}

fn env(server: &MockServer, config: &Path) -> CliEnv {
    CliEnv {
        token: Ok(token()),
        token_endpoint: None,
        endpoint: Some(server.base_url()),
        config_dir: Some(config.to_path_buf()),
        locale: Locale::En,
    }
}

fn item(key: &str, unit: &str, used: i64, cap: Option<i64>, state: &str, reason: Option<&str>) -> Value {
    let pct = cap.map(|c| ((used as f64) * 1000.0 / (c as f64)).round() / 10.0);
    json!({"key": key, "unit": unit, "used": used, "cap": cap, "pct": pct, "state": state, "reason": reason})
}

/// An answer in the engine's shape (agent tokens: spend without amounts).
fn body(egress: (i64, &str, Option<&str>)) -> Value {
    json!({
        "period": {"start": "2026-12-01T00:00:00Z", "resetsAt": "2027-01-01T00:00:00Z"},
        "items": [
            item("egress", "bytes", egress.0, Some(10_000_000_000), egress.1, egress.2),
            item("requests", "requests", 120_300, Some(1_000_000), "ok", None),
            item("users", "users", 40, Some(10_000), "ok", None),
            item("storage", "bytes", 1_200_000_000, Some(2_000_000_000), "ok", None),
            item("database", "bytes", 300_000_000, Some(1_000_000_000), "ok", None),
            item("fn_executions", "executions", 0, Some(500_000), "ok", None),
            item("rt_messages", "messages", 0, None, "ok", None),
        ],
        "spend": {"state": "ok"},
        "alerts": [],
        "top": [],
    })
}

fn me(server: &MockServer) -> Mock<'_> {
    server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/console/me");
        then.status(200).json_body(json!({"agentToken": {"orgId": "o1"}}));
    })
}

fn usage_now(server: &MockServer, b: Value) -> Mock<'_> {
    server.mock(|when, then| {
        when.method(GET)
            .path("/v1/zarpa/console/orgs/o1/usage/now")
            .header("authorization", format!("Bearer {}", token().expose()));
        then.status(200).json_body(b);
    })
}

fn run_usage(server: &MockServer, config: &Path, json: bool) -> (i32, String, String) {
    let dir = tempfile::tempdir().unwrap();
    let args = UsageArgs { dir: dir.path().to_path_buf(), json, ..UsageArgs::default() };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run(&args, env(server, config), &mut out, &mut err);
    (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
}

#[test]
fn usage_prints_table_with_renewal() {
    let server = MockServer::start();
    me(&server);
    usage_now(&server, body((8_100_000_000, "warn", None)));
    let config = tempfile::tempdir().unwrap();
    let (code, out, err) = run_usage(&server, config.path(), false);
    assert_eq!(code, exit::OK, "{err}");
    assert!(out.contains("organization o1") && out.contains("renews 2027-01-01"), "{out}");
    assert!(out.contains("traffic") && out.contains("8.1 GB of 10.0 GB") && out.contains("81 %"), "{out}");
    assert!(out.contains("120 300 of 1 000 000"), "{out}");
    assert!(out.contains("0 of unlimited"), "{out}");
    assert!(out.contains("traffic at 81 %: it stops at 100 % until the renewal on 2027-01-01"), "{out}");
    // No amounts: the spending limit shows only its state.
    assert!(out.contains("spending limit") && !out.contains('$'), "{out}");
}

#[test]
fn usage_json_matches_engine_shape() {
    // Every field the CLI reads is in the engine's golden shape.
    let golden: Value = serde_json::from_str(
        &std::fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/engine/usage-now.json"),
        )
        .unwrap(),
    )
    .unwrap();
    for p in ["/period/start", "/period/resetsAt", "/spend/state"] {
        assert!(golden.pointer(p).is_some(), "{p}");
    }
    for k in ["key", "unit", "used", "cap", "pct", "state", "reason"] {
        assert!(golden["items"][0].get(k).is_some(), "items[].{k}");
    }
    // --json prints the engine's answer unchanged.
    let server = MockServer::start();
    me(&server);
    let b = body((1, "ok", None));
    usage_now(&server, b.clone());
    let config = tempfile::tempdir().unwrap();
    let (code, out, _) = run_usage(&server, config.path(), true);
    assert_eq!(code, exit::OK);
    assert_eq!(serde_json::from_str::<Value>(out.trim()).unwrap(), b);
    let u = Usage::parse(&b).unwrap();
    assert_eq!((u.items.len(), u.resets_at.as_str(), u.spend_state.as_str()), (7, "2027-01-01T00:00:00Z", "ok"));
}

#[test]
fn stopped_shows_fix_and_exit_code_zero() {
    let server = MockServer::start();
    me(&server);
    usage_now(&server, body((10_000_000_001, "stopped", Some("plan"))));
    let config = tempfile::tempdir().unwrap();
    let (code, out, err) = run_usage(&server, config.path(), false);
    assert_eq!(code, exit::OK, "usage informs, it does not fail: {err}");
    assert!(out.contains("traffic stopped: apps, sites, files and API reads stop answering"), "{out}");
    assert!(
        out.contains("upgrade the plan in the console to continue now, or wait for the renewal on 2027-01-01"),
        "{out}"
    );
    assert!(out.contains("fix: traffic_limit_reached"), "{out}");
    // A spending-limit stop names the spending limit instead.
    let mut b = body((10_000_000_001, "stopped", Some("spend_cap")));
    b["spend"] = json!({"state": "stopped"});
    let u = Usage::parse(&b).unwrap();
    let mut out = Vec::new();
    usage::render("o1", &u, &mut out).unwrap();
    let out = String::from_utf8(out).unwrap();
    assert!(out.contains("raise the spending limit") && out.contains("fix: spend_cap_reached"), "{out}");
}

/// The shared pool and the CPU of the API (engine control 0160 and 0161):
/// named, with their units, and slow mode is not called a stop.
#[test]
fn compute_and_api_cpu_are_named_with_their_units() {
    let render = |compute: Value, cpu: Value| {
        let mut b = body((1, "ok", None));
        b["items"].as_array_mut().unwrap().extend([compute, cpu]);
        let u = Usage::parse(&b).unwrap();
        let mut out = Vec::new();
        usage::render("o1", &u, &mut out).unwrap();
        (String::from_utf8(out).unwrap(), usage::warning_line("o1", &u))
    };
    let (out, warning) = render(
        item("compute", "gb_hours", 1_150, Some(1_150), "stopped", Some("plan")),
        item("api_cpu", "cpu_hours", 125, Some(150), "warn", None),
    );
    assert!(out.contains("1 150 GB-h of 1 150 GB-h") && out.contains("125 vCPU-h of 150 vCPU-h"), "{out}");
    assert!(out.contains("compute stopped: functions, apps with a server and live rooms stop"), "{out}");
    assert!(out.contains("fix: compute_limit_reached"), "{out}");
    assert!(
        out.contains("API database CPU at 83 %: it is held to 0.1 vCPU-hours an hour (then 429) at 100 %"),
        "{out}"
    );
    assert!(warning.unwrap().contains("compute limit (part of the project stops"));

    let (out, warning) = render(
        item("compute", "gb_hours", 3, Some(400), "ok", None),
        item("api_cpu", "cpu_hours", 50, Some(50), "stopped", Some("plan")),
    );
    assert!(out.contains("slow mode") && !out.contains("stopped"), "{out}");
    assert!(
        warning.unwrap().contains("API database CPU limit (each project's API answers 429 past 0.1 vCPU-hours an hour")
    );
}

#[test]
fn post_command_warning_once_per_10_minutes() {
    let server = MockServer::start();
    let me = me(&server);
    let now_mock = usage_now(&server, body((8_500_000_000, "warn", None)));
    let config = tempfile::tempdir().unwrap();
    let env = env(&server, config.path());
    let t0 = OffsetDateTime::now_utc();
    let mut lines = Vec::new();
    for t in [t0, t0 + time::Duration::seconds(5)] {
        let mut err = Vec::new();
        usage::after_command(&env, None, t, &mut err);
        lines.push(String::from_utf8(err).unwrap());
    }
    assert!(
        lines[0].starts_with("zarpa: organization o1 used 85 % of its monthly traffic (renews 2027-01-01)"),
        "{lines:?}"
    );
    assert_eq!(lines[1], "", "two commands in a row show one line");
    // One request each: the second command read the cache.
    me.assert_calls(1);
    now_mock.assert_calls(1);
    // Ten minutes later: checked again (the organization is cached) and shown again.
    let mut err = Vec::new();
    usage::after_command(&env, None, t0 + time::Duration::seconds(601), &mut err);
    assert_eq!(String::from_utf8(err).unwrap().lines().count(), 1);
    me.assert_calls(1);
    now_mock.assert_calls(2);
}

#[test]
fn post_command_warning_silent_below_80_and_offline() {
    let server = MockServer::start();
    me(&server);
    usage_now(&server, body((1_000, "ok", None)));
    let config = tempfile::tempdir().unwrap();
    let mut err = Vec::new();
    usage::after_command(&env(&server, config.path()), None, OffsetDateTime::now_utc(), &mut err);
    assert!(err.is_empty());
    // An engine that cannot be reached: nothing printed, and the failure is
    // cached, so the next command does not try again within 10 minutes.
    let config = tempfile::tempdir().unwrap();
    let dead = CliEnv {
        token: Ok(token()),
        token_endpoint: None,
        endpoint: Some("http://127.0.0.1:9".into()),
        config_dir: Some(config.path().to_path_buf()),
        locale: Locale::En,
    };
    let t = OffsetDateTime::now_utc();
    let started = std::time::Instant::now();
    let mut err = Vec::new();
    usage::after_command(&dead, None, t, &mut err);
    assert!(err.is_empty());
    assert!(started.elapsed() < std::time::Duration::from_secs(4));
    let cache: Value = serde_json::from_slice(&std::fs::read(usage::cache_path(config.path())).unwrap()).unwrap();
    assert_eq!(cache["checkedAt"], json!(t.unix_timestamp()));
    assert_eq!(cache["line"], Value::Null);
    assert!(usage::disabled(&|k| (k == usage::NO_WARNING_ENV).then(|| "1".to_string())));
    assert!(!usage::disabled(&|_| None));
}

/// Review E-I2: the warning after a command goes to the engine the command
/// used (its `--endpoint`), never to another one the user config trusts;
/// with `ZARPA_TOKEN` and no explicit endpoint there is no check at all.
#[test]
fn env_token_warning_never_reaches_another_engine() {
    let (a, b) = (MockServer::start(), MockServer::start());
    let a_any = a.mock(|when, then| {
        when.any_request();
        then.status(404);
    });
    let b_any = b.mock(|when, then| {
        when.any_request();
        then.status(404);
    });
    let base = tempfile::tempdir().unwrap();
    let cfg = base.path().join("cfg");
    zarpa_cli::envfile::UserConfig { endpoint: Some(b.base_url()), ..Default::default() }
        .write(&cfg.join("zarpa"))
        .unwrap();
    let empty = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_zarpa"))
            .args(args)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("ZARPA_TOKEN", token().expose())
            .env("XDG_CONFIG_HOME", &cfg)
            .output()
            .unwrap()
    };
    let dir = empty.path().to_str().unwrap();
    // `env list` with --endpoint A (it stops on the missing zarpa.json; the
    // check still runs, against A).
    run(&["env", "list", "--endpoint", &a.base_url(), "--project", "shop", "--dir", dir]);
    assert!(a_any.calls() >= 1, "the check uses the command's own engine");
    b_any.assert_calls(0);
    // No explicit endpoint with ZARPA_TOKEN: no check.
    let a_calls = a_any.calls();
    run(&["whoami"]);
    // whoami itself asks B (the trusted engine) on purpose; the warning
    // adds nothing after it.
    let after_whoami = b_any.calls();
    run(&["env", "list", "--project", "shop", "--dir", dir]);
    assert_eq!(b_any.calls(), after_whoami, "no warning check with an env token and no explicit endpoint");
    assert_eq!(a_any.calls(), a_calls);
}
