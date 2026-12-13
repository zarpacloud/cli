//! The environment variables the app reads: `.env.example`,
//! `process.env.X`, `import.meta.env.X`, and SvelteKit's `$env/static/*`
//! imports and `$env/dynamic/*` `env.X`. Names under a framework's public
//! build-time prefix (`NEXT_PUBLIC_`, `PUBLIC_`, `VITE_`, `NUXT_PUBLIC_`,
//! `EXPO_PUBLIC_`) are proposed as non-secret; the rest as secrets. Values
//! are never read, only names.
use super::{Ctx, VarProposal};
use crate::manifest::PUBLIC_PREFIXES;
use regex::Regex;
use std::collections::BTreeMap;
use std::sync::LazyLock;

/// Names every runtime or tool sets itself (the browser paths come with
/// the `bun-1.4-browser` runtime).
const IGNORED: [&str; 15] = [
    "NODE_ENV",
    "PORT",
    "HOST",
    "HOSTNAME",
    "CI",
    "MODE",
    "DEV",
    "PROD",
    "SSR",
    "BASE_URL",
    "TZ",
    "PWD",
    "ZARPA_CHROMIUM_PATH",
    "PUPPETEER_EXECUTABLE_PATH",
    "CHROME_PATH",
];
const MAX_SEEN: usize = 3;

static PROCESS_ENV: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"process\.env(?:\.([A-Z][A-Z0-9_]{1,63})\b|\[\s*['"]([A-Z][A-Z0-9_]{1,63})['"]\s*\])"#).expect("regex")
});
static IMPORT_META: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"import\.meta\.env\.([A-Z][A-Z0-9_]{1,63})\b").expect("regex"));
static SVELTE_STATIC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"import\s*\{([^}]*)\}\s*from\s*['"]\$env/static/(?:private|public)['"]"#).expect("regex")
});
static SVELTE_DYNAMIC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"from\s*['"]\$env/dynamic/(?:private|public)['"]"#).expect("regex"));
static DYNAMIC_USE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\benv\.([A-Z][A-Z0-9_]{1,63})\b").expect("regex"));
static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z][A-Z0-9_]{1,63}$").expect("regex"));

pub fn scan(ctx: &Ctx) -> Vec<VarProposal> {
    let mut found: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut add = |name: &str, at: String| {
        if IGNORED.contains(&name) || !NAME.is_match(name) {
            return;
        }
        let seen = found.entry(name.to_string()).or_default();
        if seen.len() < MAX_SEEN && !seen.contains(&at) {
            seen.push(at);
        }
    };
    for example in [".env.example", ".env.sample", ".env.template"] {
        for (i, line) in ctx.read(example).unwrap_or_default().lines().enumerate() {
            let line = line.trim().trim_start_matches("export ");
            if line.starts_with('#') {
                continue;
            }
            if let Some((name, _)) = line.split_once('=') {
                add(name.trim(), format!("{example}:{}", i + 1));
            }
        }
    }
    for (path, text) in ctx.sources() {
        let dynamic = SVELTE_DYNAMIC.is_match(&text);
        for (i, line) in text.lines().enumerate() {
            let at = || format!("{path}:{}", i + 1);
            for c in PROCESS_ENV.captures_iter(line) {
                if let Some(m) = c.get(1).or_else(|| c.get(2)) {
                    add(m.as_str(), at());
                }
            }
            for c in IMPORT_META.captures_iter(line) {
                add(&c[1], at());
            }
            if dynamic {
                for c in DYNAMIC_USE.captures_iter(line) {
                    add(&c[1], at());
                }
            }
        }
        // `import { A, B as b } from '$env/static/private'` may span lines.
        for c in SVELTE_STATIC.captures_iter(&text) {
            let line = text[..c.get(0).map_or(0, |m| m.start())].lines().count().max(1);
            for item in c[1].split(',') {
                let name = item.split_whitespace().next().unwrap_or("");
                add(name, format!("{path}:{line}"));
            }
        }
    }
    found
        .into_iter()
        .map(|(name, seen_in)| VarProposal {
            secret: !PUBLIC_PREFIXES.iter().any(|p| name.starts_with(p)),
            name,
            seen_in,
        })
        .collect()
}
