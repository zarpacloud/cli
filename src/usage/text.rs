//! The words of `zarpa usage`: names, units, and what each limit does.
use super::Item;

/// How a resource is named for people.
pub fn label(key: &str) -> &str {
    match key {
        "egress" => "traffic",
        "requests" => "requests",
        "users" => "active users",
        "storage" => "file storage",
        "database" => "database storage",
        "fn_executions" => "function executions",
        "rt_messages" => "realtime messages",
        "compute" => "compute",
        "ssr_warm" => "app compute",
        "build_minutes" => "build time",
        "api_cpu" => "API database CPU",
        other => other,
    }
}

/// The fix id of a stopped resource (`knowledge/errors.md`, `zarpa` MCP
/// `guide op=error`).
pub fn fix_id(item: &Item) -> &'static str {
    if item.reason.as_deref() == Some("spend_cap") {
        return "spend_cap_reached";
    }
    match item.key.as_str() {
        "egress" => "traffic_limit_reached",
        "requests" => "requests_limit_reached",
        "users" => "users_limit_reached",
        "compute" => "compute_limit_reached",
        "storage" | "database" => "storage_limit_reached",
        _ => "limit_exceeded",
    }
}

/// What stops at a resource's limit, and how it comes back.
pub(super) fn stop_text(item: &Item, resets: &str) -> String {
    let what = match item.key.as_str() {
        "egress" | "requests" => "apps, sites, files and API reads stop answering".to_string(),
        "users" => "new users cannot sign in; existing users keep working".to_string(),
        "storage" => "new uploads are refused; reads and deletes keep working".to_string(),
        "database" => "the database is read-only; reads and deletes keep working".to_string(),
        "fn_executions" => "functions stop running".to_string(),
        "rt_messages" => "realtime connections are closed".to_string(),
        "compute" => {
            "functions, apps with a server and live rooms stop; the API, files and static sites go on".to_string()
        }
        "ssr_warm" => "apps with a server stop".to_string(),
        "build_minutes" => "new builds are refused".to_string(),
        "api_cpu" => {
            "each project may use 0.1 vCPU-hours an hour, then its API calls answer 429 until the next hour".to_string()
        }
        other => format!("{other} stops"),
    };
    let back = match (item.key.as_str(), item.reason.as_deref()) {
        (_, Some("spend_cap")) => {
            format!("raise the spending limit in the console's Billing to continue now{}", renews(resets))
        }
        ("storage" | "database", _) => "delete files or data, or upgrade the plan in the console".to_string(),
        _ => format!("upgrade the plan in the console to continue now{}", renews(resets)),
    };
    format!("{what}; {back}")
}

fn renews(resets: &str) -> String {
    if resets.is_empty() { String::new() } else { format!(", or wait for the renewal on {}", day(resets)) }
}

/// `2027-01-01T00:00:00Z` → `2027-01-01`.
pub(super) fn day(ts: &str) -> &str {
    ts.get(..10).unwrap_or(ts)
}

/// Bytes in decimal units (plans count 1 GB as 10^9 bytes).
pub fn bytes(n: i64) -> String {
    let n = n.max(0) as f64;
    for (unit, size) in [("TB", 1e12), ("GB", 1e9), ("MB", 1e6), ("KB", 1e3)] {
        if n >= size {
            let v = n / size;
            return if v >= 100.0 { format!("{v:.0} {unit}") } else { format!("{v:.1} {unit}") };
        }
    }
    format!("{n:.0} B")
}

/// A count with thin groups of three (`1 000 000`).
fn count(n: i64) -> String {
    let s = n.max(0).to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

pub(super) fn amount(unit: &str, n: i64) -> String {
    match unit {
        "bytes" => bytes(n),
        "gb_hours" => format!("{} GB-h", count(n)),
        "cpu_hours" => format!("{} vCPU-h", count(n)),
        "minutes" => format!("{} min", count(n)),
        _ => count(n),
    }
}

/// The CPU of the API never stops at its limit: the engine says `stopped`
/// and means slow mode, a small share of each hour and then `429`.
pub fn slows(item: &Item) -> bool {
    item.key == "api_cpu"
}

/// The state shown to people.
pub(super) fn state(item: &Item) -> &str {
    if slows(item) && item.state == "stopped" { "slow mode" } else { &item.state }
}

/// What a warning says happens until the renewal.
pub(super) fn effect(stopped: &[&Item]) -> &'static str {
    if stopped.iter().any(|i| i.key == "egress" || i.key == "requests") {
        "apps and the API stop answering"
    } else if stopped.iter().all(|i| slows(i)) {
        "each project's API answers 429 past 0.1 vCPU-hours an hour"
    } else {
        "part of the project stops"
    }
}
