//! Plain Node servers (Express, Fastify, Hono, Koa, NestJS, or none): the
//! start command is `scripts.start`, else `node <main>`, else
//! `node index.js` (NestJS: `node dist/main` after its build). The server
//! must listen on `PORT`; a literal port gets a fix.
use super::{Ctx, FixProposal, Found};
use regex::Regex;
use std::sync::LazyLock;

/// Server frameworks, for the reason line.
const SERVERS: [&str; 6] = ["express", "fastify", "hono", "koa", "@hapi/hapi", "@nestjs/core"];
/// The Node version the runtime serves.
pub const RUNTIME_NODE_MAJOR: u64 = 22;

static LISTEN_LITERAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\.listen\(\s*(?:\{\s*port\s*:\s*)?(\d{2,5})\b").expect("listen regex"));

pub fn rule(ctx: &Ctx) -> Option<Found> {
    let p = ctx.pkg.as_ref()?;
    let server = SERVERS.iter().find(|s| p.has(s)).copied();
    let nest = p.has("@nestjs/core");
    let start = if nest {
        "node dist/main".to_string()
    } else if p.script("start").is_some() {
        match ctx.pm {
            super::pm::PackageManager::Npm | super::pm::PackageManager::NpmCi => "npm start".to_string(),
            _ => ctx.run("start"),
        }
    } else if let Some(main) = p.str_field("main").filter(|m| ctx.is_file(m.trim_start_matches("./"))) {
        format!("node {main}")
    } else if ctx.is_file("index.js") {
        "node index.js".to_string()
    } else {
        return None;
    };
    let statics: &[&str] = if ctx.is_dir("public") { &["public"] } else { &[] };
    let plan = ctx.node_plan(&start, statics);
    let fixes = port_fixes(ctx);
    let what = server.map_or_else(|| "a Node server".to_string(), |s| format!("a Node server ({s})"));
    Some(Found { plan, reason: format!("package.json starts {what} with {start}"), fixes })
}

/// A fix per file that listens on a literal port and never reads `PORT`.
fn port_fixes(ctx: &Ctx) -> Vec<FixProposal> {
    let mut out = Vec::new();
    for (path, text) in ctx.sources() {
        if text.contains("process.env.PORT") || text.contains("env.PORT") {
            continue;
        }
        let code = super::strip_comments(&text);
        let Some(c) = LISTEN_LITERAL.captures(&code) else { continue };
        let port = c[1].to_string();
        let line = text.lines().position(|l| l.contains(".listen(")).map_or(1, |i| i + 1);
        out.push(FixProposal {
            id: "env_port".into(),
            file: path.clone(),
            summary: format!(
                "{path}:{line} listens on {port}; Zarpa gives the port in PORT: use process.env.PORT ?? {port}"
            ),
            alternative: false,
        });
    }
    out
}

/// Warns when `engines.node` excludes the runtime's Node version.
pub fn check_engines(ctx: &Ctx) {
    let Some(range) = ctx.pkg.as_ref().and_then(|p| p.raw.pointer("/engines/node")).and_then(|v| v.as_str()) else {
        return;
    };
    if admits(range, (RUNTIME_NODE_MAJOR, 12, 0)) == Some(false) {
        ctx.warn(
            "engines_node_incompatible",
            format!(
                "package.json engines.node is \"{}\", but Zarpa builds and runs Node {RUNTIME_NODE_MAJOR}; check that the app works on it",
                crate::term::line(range)
            ),
        );
    }
}

type Version = (u64, u64, u64);

/// Whether a semver range admits `v`; `None` when the range is not
/// understood (no warning then).
pub fn admits(range: &str, v: Version) -> Option<bool> {
    let mut any_known = false;
    for alt in range.split("||") {
        let alt = alt.trim();
        if alt.is_empty() || alt == "*" || alt.eq_ignore_ascii_case("x") || alt == "latest" {
            return Some(true);
        }
        // `a - b` hyphen ranges.
        let comparators: Vec<String> = match alt.split_once(" - ") {
            Some((lo, hi)) => vec![format!(">={}", lo.trim()), format!("<={}", hi.trim())],
            None => alt.split_whitespace().map(str::to_string).collect(),
        };
        let mut ok = true;
        for c in &comparators {
            match comparator(c, v) {
                Some(r) => ok &= r,
                None => return None,
            }
        }
        any_known = true;
        if ok {
            return Some(true);
        }
    }
    any_known.then_some(false)
}

fn comparator(c: &str, v: Version) -> Option<bool> {
    let (op, rest) = ["^", "~", ">=", "<=", ">", "<", "="]
        .iter()
        .find_map(|op| c.strip_prefix(op).map(|r| (*op, r)))
        .unwrap_or(("", c));
    let rest = rest.trim().trim_start_matches('v');
    let parts: Vec<&str> = rest.split('.').collect();
    let num = |i: usize| -> Option<Option<u64>> {
        match parts.get(i) {
            None => Some(None),
            Some(p) if *p == "x" || *p == "X" || *p == "*" => Some(None),
            Some(p) => p.parse().ok().map(Some),
        }
    };
    let (major, minor, patch) = (num(0)??, num(1)?, num(2)?);
    let full = (major, minor.unwrap_or(0), patch.unwrap_or(0));
    Some(match op {
        "^" => v.0 == major && v >= full,
        "~" => v.0 == major && minor.is_none_or(|m| v.1 == m) && v >= full,
        ">=" => v >= full,
        ">" => v > full_upper(major, minor, patch),
        "<=" => v <= full_upper(major, minor, patch),
        "<" => v < full,
        _ => v.0 == major && minor.is_none_or(|m| v.1 == m) && patch.is_none_or(|p| v.2 == p),
    })
}

/// The highest version a partial version stands for (`20` → 20.∞.∞).
fn full_upper(major: u64, minor: Option<u64>, patch: Option<u64>) -> Version {
    match (minor, patch) {
        (None, _) => (major, u64::MAX, u64::MAX),
        (Some(m), None) => (major, m, u64::MAX),
        (Some(m), Some(p)) => (major, m, p),
    }
}
