//! The package manager: `packageManager` in `package.json` first, then the
//! lockfile (`pnpm-lock.yaml`, `bun.lock`/`bun.lockb`, `yarn.lock`), else
//! npm. In a monorepo app the lockfile usually sits at the repository root,
//! so that is looked at too. Installs are reproducible when a lockfile
//! exists (`npm ci`, `--frozen-lockfile`, `--immutable`).
use super::Ctx;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageManager {
    Npm,
    /// With `package-lock.json` (or `npm-shrinkwrap.json`): `npm ci`.
    NpmCi,
    Pnpm,
    /// Yarn 1 (classic).
    Yarn1,
    /// Yarn 2+ (Berry: `.yarnrc.yml`, or `packageManager: yarn@2+`).
    YarnBerry,
    Bun,
    /// A Bun app without a bun lockfile (its runtime has no npm): `bun install`.
    BunNoLock,
}

impl PackageManager {
    pub fn name(self) -> &'static str {
        match self {
            PackageManager::Npm | PackageManager::NpmCi => "npm",
            PackageManager::Pnpm => "pnpm",
            PackageManager::Yarn1 | PackageManager::YarnBerry => "yarn",
            PackageManager::Bun | PackageManager::BunNoLock => "bun",
        }
    }

    pub fn install(self) -> String {
        match self {
            PackageManager::Npm => "npm install",
            PackageManager::NpmCi => "npm ci",
            PackageManager::Pnpm => "corepack pnpm install --frozen-lockfile",
            PackageManager::Yarn1 => "corepack yarn install --frozen-lockfile",
            PackageManager::YarnBerry => "corepack yarn install --immutable",
            PackageManager::Bun => "bun install --frozen-lockfile",
            PackageManager::BunNoLock => "bun install",
        }
        .into()
    }

    /// The command that runs a `package.json` script.
    pub fn run(self, script: &str) -> String {
        match self {
            PackageManager::Npm | PackageManager::NpmCi => format!("npm run {script}"),
            PackageManager::Pnpm => format!("corepack pnpm run {script}"),
            PackageManager::Yarn1 | PackageManager::YarnBerry => format!("corepack yarn run {script}"),
            PackageManager::Bun | PackageManager::BunNoLock => format!("bun run {script}"),
        }
    }
}

/// The package manager of the app in `ctx`; `repo` is the repository root
/// (the same folder outside a monorepo).
pub fn detect(ctx: &Ctx, repo: &Path) -> PackageManager {
    if let Some(field) = ctx.pkg.as_ref().and_then(|p| p.str_field("packageManager")) {
        let (name, version) = field.split_once('@').unwrap_or((field, ""));
        let major: u32 = version.split('.').next().and_then(|m| m.parse().ok()).unwrap_or(0);
        let lock = |f: &str| ctx.is_file(f) || repo_file(repo, f);
        match name {
            "pnpm" => return PackageManager::Pnpm,
            "bun" => return PackageManager::Bun,
            "yarn" if major >= 2 => return PackageManager::YarnBerry,
            "yarn" => return PackageManager::Yarn1,
            "npm" if lock("package-lock.json") => return PackageManager::NpmCi,
            "npm" => return PackageManager::Npm,
            _ => {}
        }
    }
    let has = |f: &str| ctx.is_file(f) || repo_file(repo, f);
    if has("pnpm-lock.yaml") {
        PackageManager::Pnpm
    } else if has("bun.lock") || has("bun.lockb") {
        PackageManager::Bun
    } else if has("yarn.lock") {
        if has(".yarnrc.yml") || has(".yarnrc.yaml") { PackageManager::YarnBerry } else { PackageManager::Yarn1 }
    } else if has("package-lock.json") || has("npm-shrinkwrap.json") {
        PackageManager::NpmCi
    } else {
        PackageManager::Npm
    }
}

/// A real file (not a link) at the repository root.
fn repo_file(repo: &Path, name: &str) -> bool {
    std::fs::symlink_metadata(repo.join(name)).is_ok_and(|m| m.is_file())
}
