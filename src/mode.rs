//! Which way a site should run on Zarpa (design 2026-12-11 "siempre
//! activas"), for `zarpa link --dry-run` and agents: files from the CDN
//! (`static`), an app with a server that wakes on visits (`server`), or an
//! always-on app (`always-on`, a paid add-on). Never turns anything on:
//! it only proposes, with the reason.
use std::path::Path;

/// Folders never read: dependencies, builds, version control, and files the
/// browser runs or downloads (their timers are not the server's).
const SKIP: [&str; 15] = [
    "node_modules",
    ".git",
    "dist",
    "build",
    ".next",
    ".output",
    ".svelte-kit",
    "coverage",
    "out",
    "public",
    "static",
    "assets",
    "vendor",
    "uploads",
    "tmp",
];
/// Bounds of the scan: entries visited and bytes per file read.
const MAX_FILES: usize = 2000;
const MAX_BYTES: u64 = 256 * 1024;

/// Packages that only work in a process that never sleeps.
const ALWAYS_PACKAGES: [&str; 6] = ["bull", "bullmq", "bee-queue", "p-queue", "node-cron", "agenda"];
/// Code that keeps working between requests.
const ALWAYS_CODE: [&str; 3] = ["setInterval(", "cron.schedule(", "Bun.cron("];

/// `(mode, why)` for the project in `dir`; `ssr`: the site is an app with a server.
pub fn suggest(dir: &Path, ssr: bool) -> (&'static str, String) {
    if !ssr {
        return ("static", "files only: published from the CDN, data from the Zarpa API (fastest, included)".into());
    }
    if let Some(pkg) = queue_package(dir) {
        return ("always-on", format!("uses {pkg}: in-process queues and schedules need a process that never sleeps"));
    }
    if let Some((needle, file)) = scan(dir, dir, &mut 0) {
        return (
            "always-on",
            format!("{file} uses {}: background work needs a process that never sleeps", needle.trim_end_matches('(')),
        );
    }
    (
        "server",
        "an app with a server that wakes on visits (included); turn it always-on only if it must never sleep".into(),
    )
}

/// The first always-on package among package.json's dependencies.
fn queue_package(dir: &Path) -> Option<&'static str> {
    let text = std::fs::read_to_string(dir.join("package.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let deps = ["dependencies", "optionalDependencies"].iter().filter_map(|k| v[k].as_object()).flatten();
    let names: Vec<&String> = deps.map(|(k, _)| k).collect();
    ALWAYS_PACKAGES.into_iter().find(|p| names.iter().any(|n| n.as_str() == *p))
}

/// The first always-on code pattern in the project's JavaScript or
/// TypeScript sources: `(pattern, path relative to root)`.
fn scan(root: &Path, dir: &Path, seen: &mut usize) -> Option<(&'static str, String)> {
    let mut entries: Vec<_> = std::fs::read_dir(dir).ok()?.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        // Every entry counts, so a huge folder of uploads is never walked whole.
        if *seen >= MAX_FILES {
            return None;
        }
        *seen += 1;
        let path = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        let Ok(kind) = e.file_type() else { continue };
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            if SKIP.contains(&name.as_str()) || name.starts_with('.') {
                continue;
            }
            if let Some(hit) = scan(root, &path, seen) {
                return Some(hit);
            }
            continue;
        }
        let code = ["js", "mjs", "cjs", "ts", "mts", "cts"].iter().any(|x| name.ends_with(&format!(".{x}")));
        if !code || name.ends_with(".d.ts") || e.metadata().map(|m| m.len() > MAX_BYTES).unwrap_or(true) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        if let Some(needle) = ALWAYS_CODE.into_iter().find(|n| text.contains(n)) {
            let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
            return Some((needle, rel));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_without_a_server() {
        assert_eq!(suggest(Path::new("/nonexistent"), false).0, "static");
    }

    #[test]
    fn queue_packages_mean_always_on() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("package.json"), r#"{"dependencies":{"express":"4","bullmq":"5"}}"#).unwrap();
        let (mode, why) = suggest(dir.path(), true);
        assert_eq!(mode, "always-on");
        assert!(why.contains("bullmq"), "{why}");
    }

    #[test]
    fn bun_cron_means_always_on() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/jobs.ts"), "Bun.cron(\"0 3 * * *\", run);").unwrap();
        let (mode, why) = suggest(dir.path(), true);
        assert_eq!(mode, "always-on");
        assert!(why.contains("src/jobs.ts uses Bun.cron"), "{why}");
    }

    #[test]
    fn browser_assets_are_not_read() {
        // A vendored script under public/ runs in the browser, not on the server.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("public/js")).unwrap();
        std::fs::write(dir.path().join("public/js/jquery.min.js"), "setInterval(f, 1)").unwrap();
        std::fs::create_dir_all(dir.path().join("static")).unwrap();
        std::fs::write(dir.path().join("static/app.js"), "setInterval(f, 1)").unwrap();
        assert_eq!(suggest(dir.path(), true).0, "server");
    }

    #[test]
    fn dependencies_and_builds_are_not_read() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("node_modules/x")).unwrap();
        std::fs::write(dir.path().join("node_modules/x/index.js"), "setInterval(f, 1)").unwrap();
        assert_eq!(suggest(dir.path(), true).0, "server");
    }
}
