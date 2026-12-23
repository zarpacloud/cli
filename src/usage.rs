//! The organization's live usage (`GET /v1/zarpa/console/orgs/{org}/usage/now`,
//! engine golden `contracts/usage-now.json`): the table of `zarpa usage`
//! and the one-line warning other commands print when a monthly limit is at
//! 80 % or more.
//!
//! The warning never slows a command down: it reads a small cache in the
//! user config folder (`usage-cache.json`, kept 10 minutes), refreshes it
//! at most once per 10 minutes with a short timeout and no retry, stays
//! silent when the engine cannot be reached (the failure is cached too) and
//! prints at most one line per 10 minutes (`ZARPA_NO_USAGE_WARNING=1`: none).
use crate::commands::CliEnv;
use crate::endpoint::Endpoint;
use crate::term;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;
use time::OffsetDateTime;

mod text;
use text::{amount, day, effect, state, stop_text};
pub use text::{bytes, fix_id, label, slows};

/// How long a cached answer (or a failed check) and a printed warning last.
pub const CACHE_SECONDS: i64 = 600;
/// Whole-request timeout of the warning's refresh (two requests at most).
pub const QUICK_TIMEOUT: Duration = Duration::from_millis(1500);
/// Set to `1` to turn the post-command warning off.
pub const NO_WARNING_ENV: &str = "ZARPA_NO_USAGE_WARNING";
/// The cache file, in the user config folder.
pub const CACHE_FILE: &str = "usage-cache.json";

/// One monthly resource of the engine's answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub key: String,
    #[serde(default)]
    pub unit: String,
    #[serde(default)]
    pub used: i64,
    /// `None`: unlimited.
    #[serde(default)]
    pub cap: Option<i64>,
    #[serde(default)]
    pub pct: Option<f64>,
    /// `ok`, `warn` (80 % or more) or `stopped`.
    pub state: String,
    /// When stopped: `plan` or `spend_cap`.
    #[serde(default)]
    pub reason: Option<String>,
}

/// The parts of the engine's answer the CLI reads.
#[derive(Debug, Clone, PartialEq)]
pub struct Usage {
    pub start: String,
    pub resets_at: String,
    pub items: Vec<Item>,
    /// `ok`, `warn` or `stopped` (the spending limit; amounts are never shown).
    pub spend_state: String,
}

impl Usage {
    /// Reads the engine's answer; `None` when it is not that shape.
    pub fn parse(v: &Value) -> Option<Usage> {
        let items: Vec<Item> = serde_json::from_value(v.get("items")?.clone()).ok()?;
        Some(Usage {
            start: v.pointer("/period/start").and_then(Value::as_str).unwrap_or_default().to_string(),
            resets_at: v.pointer("/period/resetsAt").and_then(Value::as_str).unwrap_or_default().to_string(),
            items,
            spend_state: v.pointer("/spend/state").and_then(Value::as_str).unwrap_or("ok").to_string(),
        })
    }

    /// The items at 80 % or more (or stopped).
    pub fn alerting(&self) -> Vec<&Item> {
        self.items.iter().filter(|i| i.state == "warn" || i.state == "stopped").collect()
    }
}

/// The `zarpa usage` table: one line per resource, the renewal date, and a
/// fix line under every stopped resource. Engine text is escaped.
pub fn render(org: &str, u: &Usage, out: &mut dyn Write) -> std::io::Result<()> {
    writeln!(
        out,
        "organization {} · this month since {} · renews {} (UTC)",
        term::line(org),
        term::line(day(&u.start)),
        term::line(day(&u.resets_at))
    )?;
    for i in &u.items {
        let limit = match i.cap {
            Some(c) => amount(&i.unit, c),
            None => "unlimited".into(),
        };
        let used = format!("{} of {limit}", amount(&i.unit, i.used));
        let pct = i.pct.map(|p| format!("{p:.0} %")).unwrap_or_else(|| "-".into());
        writeln!(out, "  {:<20} {:<28} {:>6}  {}", label(&i.key), term::line(&used), pct, term::line(state(i)))?;
    }
    writeln!(out, "  {:<20} {}", "spending limit", term::line(&u.spend_state))?;
    for i in u.items.iter().filter(|i| i.state == "stopped") {
        let what = if slows(i) { "in slow mode" } else { "stopped" };
        writeln!(out, "{} {what}: {}", label(&i.key), term::line(&stop_text(i, &u.resets_at)))?;
        writeln!(out, "  fix: {}", fix_id(i))?;
    }
    for i in u.items.iter().filter(|i| i.state == "warn") {
        writeln!(
            out,
            "{} at {:.0} %: it {} at 100 % until the renewal on {}; check what uses it most in the console's Usage, or upgrade",
            label(&i.key),
            i.pct.unwrap_or(80.0),
            if slows(i) { "is held to 0.1 vCPU-hours an hour (then 429)" } else { "stops" },
            term::line(day(&u.resets_at))
        )?;
    }
    if u.spend_state == "stopped" {
        writeln!(out, "spending limit reached: raised resources are back at the plan's quota; raise it in Billing")?;
        writeln!(out, "  fix: spend_cap_reached")?;
    }
    Ok(())
}

/// The one-line warning for `u`, or `None` when nothing is at 80 %.
pub fn warning_line(org: &str, u: &Usage) -> Option<String> {
    let stopped: Vec<&Item> = u.items.iter().filter(|i| i.state == "stopped").collect();
    let org = term::line(org);
    if !stopped.is_empty() {
        let names: Vec<&str> = stopped.iter().map(|i| label(&i.key)).collect();
        return Some(format!(
            "zarpa: organization {org} reached its monthly {} limit ({} until {} or a plan change); run zarpa usage",
            names.join(" and "),
            effect(&stopped),
            term::line(day(&u.resets_at))
        ));
    }
    let warn: Vec<String> = u
        .items
        .iter()
        .filter(|i| i.state == "warn")
        .map(|i| format!("{:.0} % of its monthly {}", i.pct.unwrap_or(80.0), label(&i.key)))
        .collect();
    if !warn.is_empty() {
        return Some(format!(
            "zarpa: organization {org} used {} (renews {}); run zarpa usage",
            warn.join(" and "),
            term::line(day(&u.resets_at))
        ));
    }
    match u.spend_state.as_str() {
        "stopped" => {
            Some(format!("zarpa: organization {org} reached its spending limit for this month; run zarpa usage"))
        }
        "warn" => {
            Some(format!("zarpa: organization {org} used 80 % of its spending limit for this month; run zarpa usage"))
        }
        _ => None,
    }
}

// ------------------------------------------------------------------ cache

/// The cached check (one: the last endpoint and token used).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cache {
    /// SHA-256 (16 hex) of endpoint and token: another login starts over.
    pub id: String,
    #[serde(default)]
    pub org: String,
    /// Unix seconds of the last check (successful or not).
    #[serde(default)]
    pub checked_at: i64,
    /// Unix seconds of the last printed warning.
    #[serde(default)]
    pub warned_at: i64,
    /// The last answer (`None`: the last check failed).
    #[serde(default)]
    pub line: Option<String>,
}

fn cache_id(endpoint: &Endpoint, token: &str) -> String {
    let d = Sha256::digest(format!("{endpoint}\n{token}").as_bytes());
    d.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

pub fn cache_path(config_dir: &Path) -> PathBuf {
    config_dir.join(CACHE_FILE)
}

fn read_cache(config_dir: &Path) -> Option<Cache> {
    serde_json::from_slice(&std::fs::read(cache_path(config_dir)).ok()?).ok()
}

/// Best effort: a cache that cannot be written only means another check later.
fn write_cache(config_dir: &Path, c: &Cache) {
    if std::fs::create_dir_all(config_dir).is_err() {
        return;
    }
    let Ok(bytes) = serde_json::to_vec(c) else { return };
    let path = cache_path(config_dir);
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// Records a fresh answer that `zarpa usage` just printed (so the next
/// command does not repeat it).
pub fn remember(env: &CliEnv, endpoint: &Endpoint, org: &str, u: &Usage, now: OffsetDateTime) {
    let (Some(dir), Ok(token)) = (env.config_dir.as_deref(), env.token_for(endpoint)) else { return };
    let t = now.unix_timestamp();
    write_cache(
        dir,
        &Cache {
            id: cache_id(endpoint, token.expose()),
            org: org.to_string(),
            checked_at: t,
            warned_at: t,
            line: Some(warning_line(org, u).unwrap_or_default()),
        },
    );
}

/// `GET <console path>` with the short timeout and no retry.
fn quick_get(client: &reqwest::blocking::Client, endpoint: &Endpoint, token: &str, path: &str) -> Option<Value> {
    let res = client
        .get(endpoint.console(path))
        .bearer_auth(token)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .ok()?;
    if !res.status().is_success() {
        return None;
    }
    res.json().ok()
}

/// The warning line of the organization of `token`, fresh from the engine
/// (`None`: unreachable or refused; `Some("")`: nothing to say).
fn fetch_line(endpoint: &Endpoint, token: &str, org: &str) -> Option<(String, String)> {
    let client = reqwest::blocking::Client::builder()
        .timeout(QUICK_TIMEOUT)
        .connect_timeout(QUICK_TIMEOUT)
        .user_agent(crate::http::USER_AGENT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()?;
    let org = if org.is_empty() {
        let me = quick_get(&client, endpoint, token, "/me")?;
        me.pointer("/agentToken/orgId")?.as_str()?.to_string()
    } else {
        org.to_string()
    };
    let seg = crate::endpoint::segment(&org).ok()?;
    let body = quick_get(&client, endpoint, token, &format!("/orgs/{seg}/usage/now"))?;
    let u = Usage::parse(&body)?;
    Some((org.clone(), warning_line(&org, &u).unwrap_or_default()))
}

/// After a command that used the engine: prints the usage warning on `err`
/// at most once per 10 minutes. Silent without a token, a config folder or
/// the engine; never fails the command.
pub fn after_command(env: &CliEnv, endpoint_flag: Option<&str>, now: OffsetDateTime, err: &mut dyn Write) {
    let Some(dir) = env.config_dir.as_deref() else { return };
    // `ZARPA_TOKEN` (no saved login) goes wherever the command was pointed:
    // without an explicit endpoint (flag or ZARPA_ENDPOINT) there is no
    // check, so the token never reaches an engine the run did not name.
    if env.token_endpoint.is_none() && endpoint_flag.is_none() && env.endpoint.is_none() {
        return;
    }
    let Ok(trusted) = crate::commands::trusted_endpoint(endpoint_flag, env) else { return };
    let endpoint = trusted.endpoint;
    let Ok(token) = env.token_for(&endpoint) else { return };
    let id = cache_id(&endpoint, token.expose());
    let t = now.unix_timestamp();
    let mut c = read_cache(dir).filter(|c| c.id == id).unwrap_or(Cache { id, ..Cache::default() });
    if t - c.checked_at >= CACHE_SECONDS || t < c.checked_at {
        c.checked_at = t;
        match fetch_line(&endpoint, token.expose(), &c.org) {
            Some((org, line)) => {
                c.org = org;
                c.line = Some(line);
            }
            None => c.line = None,
        }
    }
    let due = t - c.warned_at >= CACHE_SECONDS || t < c.warned_at;
    if let Some(line) = c.line.as_deref().filter(|l| !l.is_empty() && due) {
        let _ = writeln!(err, "{line}");
        c.warned_at = t;
    }
    write_cache(dir, &c);
}

/// Whether the warning is turned off in this environment.
pub fn disabled(var: &dyn Fn(&str) -> Option<String>) -> bool {
    var(NO_WARNING_ENV).is_some_and(|v| !v.is_empty() && v != "0")
}
