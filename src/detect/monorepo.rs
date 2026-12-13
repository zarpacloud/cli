//! Monorepos: a root with workspaces (`package.json` `workspaces`,
//! `pnpm-workspace.yaml`, `turbo.json`, `nx.json`, `lerna.json`) and no
//! framework of its own is not an app. Detection lists the workspace
//! folders a rule recognizes and asks for one (`--root apps/web`).
use super::{Ctx, Pkg, rules};
use anyhow::bail;
use serde_json::Value;
use std::cell::RefCell;
use std::path::{Component, Path, PathBuf};

/// Dependencies that make the root an app itself.
const FRAMEWORK_DEPS: [&str; 16] = [
    "next",
    "@sveltejs/kit",
    "nuxt",
    "astro",
    "@react-router/dev",
    "@remix-run/dev",
    "@angular/core",
    "react-scripts",
    "vite",
    "expo",
    "@tanstack/react-start",
    "express",
    "fastify",
    "hono",
    "koa",
    "@nestjs/core",
];

/// Workspace folders to look in when the root names none we can read.
const DEFAULT_GLOBS: [&str; 2] = ["apps/*", "packages/*"];

/// `Some(app folders)` when `ctx` is a monorepo root without its own app.
pub fn candidates(ctx: &Ctx) -> Option<Vec<String>> {
    let pkg = ctx.pkg.as_ref();
    let workspaces = pkg.and_then(|p| p.raw.get("workspaces"));
    let markers = ["pnpm-workspace.yaml", "turbo.json", "nx.json", "lerna.json"];
    if workspaces.is_none() && !markers.iter().any(|m| ctx.is_file(m)) {
        return None;
    }
    if pkg.is_some_and(|p| FRAMEWORK_DEPS.iter().any(|d| p.has(d))) {
        return None;
    }
    let mut globs: Vec<String> = match workspaces {
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        Some(Value::Object(o)) => o
            .get("packages")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    };
    if let Some(yaml) = ctx.read("pnpm-workspace.yaml") {
        // `packages:` followed by `- 'apps/*'` lines.
        globs.extend(
            yaml.lines()
                .map(str::trim)
                .filter_map(|l| l.strip_prefix("- "))
                .map(|g| g.trim().trim_matches(['\'', '"']).to_string())
                .filter(|g| !g.starts_with('!')),
        );
    }
    if globs.is_empty() {
        globs = DEFAULT_GLOBS.iter().map(|s| s.to_string()).collect();
    }
    let mut found = Vec::new();
    for g in globs {
        for folder in expand(&ctx.dir, &g) {
            if !found.contains(&folder) && is_app(&ctx.dir, &folder) {
                found.push(folder);
            }
        }
    }
    found.sort();
    Some(found)
}

/// The folders a simple workspace glob names: `dir`, `dir/*`; deeper or
/// fancier patterns are skipped.
fn expand(repo: &Path, glob: &str) -> Vec<String> {
    let g = glob.trim_start_matches("./").trim_end_matches('/');
    if g.contains("**") || g.contains('{') || g.is_empty() {
        return Vec::new();
    }
    match g.strip_suffix("/*") {
        Some(parent) if !parent.contains('*') => {
            let Ok(entries) = std::fs::read_dir(repo.join(parent)) else { return Vec::new() };
            let mut out: Vec<String> = entries
                .filter_map(Result::ok)
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .filter_map(|e| e.file_name().to_str().map(|n| format!("{parent}/{n}")))
                .collect();
            out.sort();
            out
        }
        _ if !g.contains('*') => vec![g.to_string()],
        _ => Vec::new(),
    }
}

/// Whether a detector recognizes `folder` as an app.
fn is_app(repo: &Path, folder: &str) -> bool {
    let Ok(dir) = checked_root(repo, Path::new(folder)) else { return false };
    let mut ctx = Ctx {
        dir,
        root: folder.into(),
        pkg: None,
        pm: super::pm::PackageManager::Npm,
        bun: false,
        warnings: RefCell::new(Vec::new()),
    };
    ctx.pkg = ctx.read("package.json").and_then(|t| Pkg::parse(&t));
    ctx.pkg.is_some() && rules::RULES.iter().any(|(_, r)| r(&ctx).is_some())
}

/// `repo/root` when `root` is a relative folder inside `repo` with no
/// symbolic link on the way.
pub fn checked_root(repo: &Path, root: &Path) -> anyhow::Result<PathBuf> {
    let shown = crate::term::line(&root.display().to_string());
    if root.as_os_str().is_empty() || root.components().any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        bail!("--root {shown} must be a folder inside {}", repo.display());
    }
    let mut at = repo.to_path_buf();
    for c in root.components().filter(|c| matches!(c, Component::Normal(_))) {
        at.push(c);
        match std::fs::symlink_metadata(&at) {
            Ok(m) if m.file_type().is_symlink() => {
                bail!("--root {shown} goes through a symbolic link; zarpa does not follow it")
            }
            Ok(m) if m.is_dir() => {}
            _ => bail!("--root {shown} is not a folder inside {}", repo.display()),
        }
    }
    Ok(at)
}

/// `apps/web` as the plan's `root`.
pub fn root_label(root: &Path) -> String {
    let parts: Vec<String> = root
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str().map(str::to_string),
            _ => None,
        })
        .collect();
    if parts.is_empty() { ".".into() } else { parts.join("/") }
}
