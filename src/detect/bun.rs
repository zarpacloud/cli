//! Bun apps and the build runtime. An app is a Bun app when it installs
//! with bun (`bun.lock`/`bun.lockb` or `packageManager: bun@…`), has a
//! `bunfig.toml`, depends on `elysia`, starts with `bun …`, or its code
//! calls the `Bun.` APIs. The Bun type packages (`@types/bun`, `bun-types`)
//! count only when no other package manager's lockfile says how the app
//! installs: a Node app that runs its tests on Bun keeps `npm ci`. A Bun app builds and runs
//! on `bun-1.4` (`bun-1.4-browser` when it drives a browser); any other app
//! on `node-22`.
use super::Ctx;
use regex::Regex;
use std::sync::LazyLock;

/// The runtime of Node apps.
pub const NODE: &str = "node-22";
/// The runtime of Bun apps.
pub const BUN: &str = "bun-1.4";
/// Bun 1.4 with headless Chromium (Playwright, Puppeteer).
pub const BUN_BROWSER: &str = "bun-1.4-browser";

/// Dependencies only a Bun app has.
const BUN_DEPS: [&str; 1] = ["elysia"];
/// Bun's type packages: a hint only (a Node app may test on Bun).
const BUN_TYPES: [&str; 2] = ["@types/bun", "bun-types"];
/// Dependencies that drive a browser.
const BROWSER_DEPS: [&str; 4] = ["playwright", "playwright-core", "playwright-chromium", "puppeteer"];

/// A call to a Bun API (`Bun.serve(`, `Bun.file(`, `Bun.env.X`...).
static BUN_API: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bBun\.[a-zA-Z]").expect("bun api regex"));

/// Why the app in `ctx` is a Bun app (`None`: a Node app). The source scan
/// runs only when no file or dependency says so.
pub fn signal(ctx: &Ctx) -> Option<String> {
    let p = ctx.pkg.as_ref()?;
    if matches!(ctx.pm, super::pm::PackageManager::Bun) {
        return Some("it installs with bun".into());
    }
    if ctx.is_file("bunfig.toml") {
        return Some("bunfig.toml".into());
    }
    if let Some(d) = BUN_DEPS.iter().find(|d| p.has(d)) {
        return Some(format!("it depends on {d}"));
    }
    use super::pm::PackageManager as Pm;
    let other_lock = matches!(ctx.pm, Pm::NpmCi | Pm::Pnpm | Pm::Yarn1 | Pm::YarnBerry);
    if !other_lock && let Some(d) = BUN_TYPES.iter().find(|d| p.has(d)) {
        return Some(format!("it depends on {d}"));
    }
    if p.script("start").is_some_and(|s| s.trim_start().starts_with("bun ")) {
        return Some("its start script runs bun".into());
    }
    ctx.sources()
        .into_iter()
        .find(|(_, text)| BUN_API.is_match(&super::strip_comments(text)))
        .map(|(path, _)| format!("{path} uses the Bun APIs"))
}

/// The browser package a server app runs with: among `dependencies` and
/// `optionalDependencies` only (a dev dependency is for tests).
pub fn browser_dep(ctx: &Ctx) -> Option<&'static str> {
    let raw = &ctx.pkg.as_ref()?.raw;
    let runs = |d: &str| ["dependencies", "optionalDependencies"].iter().any(|k| raw[k].get(d).is_some());
    BROWSER_DEPS.iter().find(|d| runs(d)).copied()
}

/// The build runtime of the app in `ctx` (`bun`: it is a Bun app; `ssr`:
/// it runs a server, the only kind that can launch a browser), with the
/// warnings a browser package needs.
pub fn runtime(ctx: &Ctx, bun: bool, ssr: bool) -> &'static str {
    let browser = if ssr { browser_dep(ctx) } else { None };
    match (bun, browser) {
        (true, Some(dep)) if dep.starts_with("puppeteer") => {
            ctx.warn(
                "browser_runtime",
                format!(
                    "{dep}: runtime {BUN_BROWSER} has Chromium and Puppeteer finds it through \
                     PUPPETEER_EXECUTABLE_PATH; give the app 1 GB of memory or more"
                ),
            );
            BUN_BROWSER
        }
        (true, Some(dep)) => {
            ctx.warn(
                "browser_runtime",
                format!(
                    "{dep}: runtime {BUN_BROWSER} has Chromium; launch it with executablePath: \
                     process.env.ZARPA_CHROMIUM_PATH and give the app 1 GB of memory or more"
                ),
            );
            BUN_BROWSER
        }
        (true, None) => BUN,
        (false, Some(dep)) => {
            ctx.warn(
                "browser_needs_bun",
                format!(
                    "{dep}: Chromium runs only on runtime {BUN_BROWSER}; this Node app runs on {NODE}, so the \
                     browser will not start unless you move it to Bun"
                ),
            );
            NODE
        }
        (false, None) => NODE,
    }
}

/// `node <file>` as `bun <file>`; any other command as it is.
pub fn start(cmd: &str) -> String {
    match cmd.strip_prefix("node ") {
        Some(rest) => format!("bun {rest}"),
        None => cmd.to_string(),
    }
}
