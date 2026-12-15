//! Detection: what a folder is and how Zarpa would build and serve it,
//! decided only by reading files (never by running anything).
//!
//! A declarative table of rules ([`rules::RULES`]), most specific first,
//! looks at `package.json` dependencies, config files and a few marker files;
//! the first rule that matches gives the site plan (framework, static or
//! server, install, build, output, start command, static directories) and
//! the config fixes it would need (`output: 'standalone'`, an adapter swap,
//! listening on `PORT`). Around it: the package manager ([`pm`]), Bun apps
//! and the build runtime ([`bun`]), the
//! monorepo app ([`monorepo`]), the environment variables the code reads
//! ([`envscan`]) and the backend SDKs it uses ([`sdks`]).
//!
//! Reading is bounded and never leaves the folder: symbolic links are never
//! followed (not as a file, not as a folder on the way), a file over
//! [`MAX_FILE_BYTES`] is skipped with a warning, and the source walk stops at
//! [`MAX_WALK_FILES`] files or [`MAX_WALK_BYTES`] bytes.
pub mod angular;
pub mod astro;
pub mod bun;
pub mod envscan;
pub mod monorepo;
pub mod next;
pub mod node;
pub mod nuxt;
pub mod pm;
pub mod remix;
pub mod rules;
pub mod sdks;
pub mod static_;
pub mod sveltekit;
pub mod vite;

use crate::manifest::{self, Mode, SiteAdapter};
use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

/// Largest file detection reads.
pub const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// Most source files the variable and feature scans read.
pub const MAX_WALK_FILES: usize = 5_000;
/// Most bytes the source scans read in all.
pub const MAX_WALK_BYTES: u64 = 20 * 1024 * 1024;
/// Folders the source walk never enters: dependencies, VCS data and build
/// outputs.
pub const SKIP_DIRS: [&str; 15] = [
    "node_modules",
    ".git",
    ".next",
    ".nuxt",
    ".output",
    ".svelte-kit",
    ".astro",
    ".turbo",
    ".vercel",
    ".netlify",
    ".zarpa",
    ".cache",
    "dist",
    "build",
    "out",
];
/// Source extensions the scans read.
pub const SOURCE_EXTS: [&str; 11] = ["js", "jsx", "ts", "tsx", "mjs", "cjs", "mts", "cts", "svelte", "vue", "astro"];

/// Options of [`detect`].
#[derive(Debug, Clone, Default)]
pub struct DetectOpts {
    /// The app's folder inside a monorepo (`--root apps/web`).
    pub root: Option<PathBuf>,
}

/// How Zarpa would build and serve the folder: the fields of a manifest
/// `site` with every default filled in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SitePlan {
    /// A key of [`manifest::SITE_FRAMEWORKS`].
    pub framework: String,
    pub adapter: SiteAdapter,
    pub install: String,
    pub build: String,
    pub output: String,
    /// Server apps only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    /// `node` server apps only: folders served as files.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub static_dirs: Option<Vec<String>>,
    /// Single-page apps: the file served for unknown paths.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
    /// The app's folder inside the repository (`.` for the folder itself).
    pub root: String,
    /// `npm`, `pnpm`, `yarn` or `bun`; empty when nothing is installed.
    pub package_manager: String,
    /// The runtime that builds and runs the app: `node-22`, or `bun-1.4`
    /// (`bun-1.4-browser`) for a Bun app.
    pub build_runtime: String,
}

impl SitePlan {
    /// The manifest `site` this plan stands for (every field explicit, so
    /// what was detected is exactly what is deployed).
    pub fn to_site(&self, id: &str, name: &str) -> manifest::Site {
        let ssr = self.adapter == SiteAdapter::Ssr;
        manifest::Site {
            id: id.into(),
            name: name.into(),
            framework: self.framework.clone(),
            adapter: Some(self.adapter),
            install_command: Some(self.install.clone()),
            build_command: Some(self.build.clone()),
            output_directory: Some(self.output.clone()),
            fallback_file: self.fallback.clone(),
            start_command: if ssr { self.start.clone() } else { None },
            static_directories: self.static_dirs.clone(),
            root: (self.root != ".").then(|| self.root.clone()),
            build_runtime: serde_json::from_value(Value::String(self.build_runtime.clone())).ok(),
            app_kind: None,
            variables: Vec::new(),
            subdomain: None,
        }
    }
}

/// A config change detection proposes (applied by `zarpa link` with
/// consent). `alternative` marks a choice instead of the recommended one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FixProposal {
    pub id: String,
    /// The file to change, relative to the app folder.
    pub file: String,
    pub summary: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub alternative: bool,
}

/// A variable the code reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VarProposal {
    pub name: String,
    /// `false` for names under a public build-time prefix (sent to the
    /// browser by the framework).
    pub secret: bool,
    /// Where it was seen, `file:line` (at most three).
    pub seen_in: Vec<String>,
}

/// Something the person should know; never blocks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Warning {
    pub id: String,
    pub message: String,
}

/// A backend SDK the app depends on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SdkUse {
    /// `appwrite`, `supabase`, `firebase` or `zarpa`.
    pub family: String,
    pub package: String,
    pub version: String,
}

/// Why a folder cannot be a Zarpa site, and what to do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Refusal {
    pub id: String,
    pub message: String,
}

/// What [`detect`] found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Detection {
    /// `None` when the folder is refused or a monorepo app must be chosen.
    pub plan: Option<SitePlan>,
    /// `zarpa.json` (its `site` wins) or `detected`.
    pub source: String,
    /// The rule that matched.
    pub rule: String,
    /// Why: one sentence.
    pub reason: String,
    pub fixes: Vec<FixProposal>,
    pub variables: Vec<VarProposal>,
    pub warnings: Vec<Warning>,
    pub sdks: Vec<SdkUse>,
    /// Monorepo without `--root`: the app folders to choose from.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refusal: Option<Refusal>,
}

/// A rule's verdict before the shared parts are added.
#[derive(Debug, Clone)]
pub struct Found {
    pub plan: SitePlan,
    pub reason: String,
    pub fixes: Vec<FixProposal>,
}

/// `package.json`, parsed.
#[derive(Debug, Clone, Default)]
pub struct Pkg {
    pub raw: Value,
    /// dependencies, devDependencies, peerDependencies and
    /// optionalDependencies: name → version range.
    pub deps: BTreeMap<String, String>,
    pub scripts: BTreeMap<String, String>,
}

impl Pkg {
    pub fn parse(text: &str) -> Option<Pkg> {
        let raw: Value = serde_json::from_str(text).ok()?;
        raw.as_object()?;
        let mut deps = BTreeMap::new();
        for key in ["optionalDependencies", "peerDependencies", "devDependencies", "dependencies"] {
            for (k, v) in raw.get(key).and_then(Value::as_object).into_iter().flatten() {
                deps.insert(k.clone(), v.as_str().unwrap_or("").to_string());
            }
        }
        let scripts = raw
            .get("scripts")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
            .collect();
        Some(Pkg { raw, deps, scripts })
    }

    pub fn has(&self, dep: &str) -> bool {
        self.deps.contains_key(dep)
    }

    pub fn has_prefix(&self, prefix: &str) -> bool {
        self.deps.keys().any(|k| k.starts_with(prefix))
    }

    pub fn script(&self, name: &str) -> Option<&str> {
        self.scripts.get(name).map(String::as_str)
    }

    pub fn str_field(&self, key: &str) -> Option<&str> {
        self.raw.get(key).and_then(Value::as_str)
    }
}

/// The folder being detected, with a bounded, link-refusing reader.
pub struct Ctx {
    /// The app folder (the repository root joined with `root`).
    pub dir: PathBuf,
    /// The app folder relative to the repository (`.`).
    pub root: String,
    pub pkg: Option<Pkg>,
    pub pm: pm::PackageManager,
    /// A Bun app ([`bun::signal`]): its commands run with bun.
    pub bun: bool,
    warnings: RefCell<Vec<Warning>>,
}

impl Ctx {
    pub fn warn(&self, id: &str, message: impl Into<String>) {
        let w = Warning { id: id.into(), message: message.into() };
        let mut all = self.warnings.borrow_mut();
        if !all.contains(&w) {
            all.push(w);
        }
    }

    /// Whether `rel` is a real file (not a link) in the folder.
    pub fn is_file(&self, rel: &str) -> bool {
        real_entry(&self.dir, rel).is_some_and(|m| m.is_file())
    }

    /// Whether `rel` is a real folder (no link on the way).
    pub fn is_dir(&self, rel: &str) -> bool {
        real_entry(&self.dir, rel).is_some_and(|m| m.is_dir())
    }

    /// Reads `rel` as text: `None` when absent, a link, not UTF-8 or larger
    /// than [`MAX_FILE_BYTES`] (that one with a warning).
    pub fn read(&self, rel: &str) -> Option<String> {
        let meta = real_entry(&self.dir, rel)?;
        if !meta.is_file() {
            return None;
        }
        if meta.len() > MAX_FILE_BYTES {
            self.warn("huge_file_skipped", format!("{rel} is larger than 2 MB and was not read"));
            return None;
        }
        read_no_follow(&self.dir.join(rel), MAX_FILE_BYTES)
    }

    /// The first of `names` that is a real file.
    pub fn first_file(&self, names: &[&str]) -> Option<String> {
        names.iter().find(|n| self.is_file(n)).map(|n| n.to_string())
    }

    /// The first config file of `stem` (`next.config`) with a JS/TS
    /// extension, and its text without comments.
    pub fn config(&self, stem: &str) -> Option<(String, String)> {
        ["ts", "mts", "mjs", "js", "cjs", "cts"].iter().find_map(|ext| {
            let name = format!("{stem}.{ext}");
            self.read(&name).map(|t| (name, strip_comments(&t)))
        })
    }

    /// The first `stem.<ext>` config entry that exists in any form, a
    /// symbolic link included (it is never read, but a fix must name it,
    /// so writing to it is refused instead of creating a second config).
    pub fn config_name(&self, stem: &str) -> Option<String> {
        ["ts", "mts", "mjs", "js", "cjs", "cts"]
            .iter()
            .map(|ext| format!("{stem}.{ext}"))
            .find(|n| std::fs::symlink_metadata(self.dir.join(n)).is_ok())
    }

    /// Every source file below the folder (bounded walk, links never
    /// followed, [`SKIP_DIRS`] skipped), as `(relative path, text)`.
    pub fn sources(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let (mut files, mut bytes) = (0usize, 0u64);
        let mut stack = vec![(self.dir.clone(), String::new())];
        while let Some((dir, rel)) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            let mut entries: Vec<_> = entries.filter_map(Result::ok).collect();
            entries.sort_by_key(|e| e.file_name());
            for e in entries {
                let Ok(ft) = e.file_type() else { continue };
                let Some(name) = e.file_name().to_str().map(str::to_string) else { continue };
                let path = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
                if ft.is_symlink() {
                    continue;
                }
                if ft.is_dir() {
                    if !SKIP_DIRS.contains(&name.as_str()) {
                        stack.push((e.path(), path));
                    }
                    continue;
                }
                let ext = name.rsplit_once('.').map_or("", |(_, x)| x);
                if !ft.is_file() || !SOURCE_EXTS.contains(&ext) {
                    continue;
                }
                let len = e.metadata().map_or(0, |m| m.len());
                if len > MAX_FILE_BYTES {
                    self.warn("huge_file_skipped", format!("{path} is larger than 2 MB and was not read"));
                    continue;
                }
                if files >= MAX_WALK_FILES || bytes + len > MAX_WALK_BYTES {
                    self.warn("scan_truncated", "the source scan stopped early (too many files or bytes)");
                    return out;
                }
                if let Some(text) = read_no_follow(&e.path(), MAX_FILE_BYTES) {
                    files += 1;
                    bytes += len;
                    out.push((path, text));
                }
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// The package manager's run command for a script (`npm run build`).
    pub fn run(&self, script: &str) -> String {
        self.pm.run(script)
    }

    /// The install command (empty without `package.json`).
    pub fn install(&self) -> String {
        if self.pkg.is_some() { self.pm.install() } else { String::new() }
    }

    pub fn pkg(&self) -> &Pkg {
        static EMPTY: LazyLock<Pkg> = LazyLock::new(Pkg::default);
        self.pkg.as_ref().unwrap_or(&EMPTY)
    }

    /// A plan with this folder's install command, root and package manager.
    pub fn plan(&self, framework: &str, adapter: SiteAdapter, build: String, output: &str) -> SitePlan {
        SitePlan {
            framework: framework.into(),
            adapter,
            install: self.install(),
            build,
            output: output.into(),
            start: None,
            static_dirs: None,
            fallback: None,
            root: self.root.clone(),
            package_manager: if self.pkg.is_some() { self.pm.name().into() } else { String::new() },
            build_runtime: if self.bun { bun::BUN } else { bun::NODE }.into(),
        }
    }

    /// The command that starts a built server file: `node <file>`, or
    /// `bun <file>` in a Bun app.
    pub fn start_file(&self, cmd: &str) -> String {
        if self.bun { bun::start(cmd) } else { cmd.to_string() }
    }

    /// A `node` server plan: build script if any, `./` as the bundle
    /// (`node <file>` starts with bun in a Bun app).
    pub fn node_plan(&self, start: &str, static_dirs: &[&str]) -> SitePlan {
        let build = if self.pkg().script("build").is_some() { self.run("build") } else { String::new() };
        SitePlan {
            start: Some(self.start_file(start)),
            static_dirs: Some(static_dirs.iter().map(|s| s.to_string()).collect()),
            ..self.plan("node", SiteAdapter::Ssr, build, "./")
        }
    }
}

/// The entry `rel` below `dir` when neither it nor any folder on the way
/// is a symbolic link, and `rel` stays inside `dir`.
fn real_entry(dir: &Path, rel: &str) -> Option<std::fs::Metadata> {
    let rel = Path::new(rel);
    if rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return None;
    }
    let mut at = dir.to_path_buf();
    let mut meta = None;
    for c in rel.components() {
        at.push(c);
        let m = std::fs::symlink_metadata(&at).ok()?;
        if m.file_type().is_symlink() {
            return None;
        }
        meta = Some(m);
    }
    meta
}

/// Reads at most `max` bytes of `path` without following a final link.
fn read_no_follow(path: &Path, max: u64) -> Option<String> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let f = opts.open(path).ok()?;
    let mut buf = Vec::new();
    f.take(max + 1).read_to_end(&mut buf).ok()?;
    if buf.len() as u64 > max {
        return None;
    }
    String::from_utf8(buf).ok()
}

/// JS/TS text without `//` and `/* */` comments; strings and template
/// literals are kept as they are (a URL's `//` is not a comment).
pub fn strip_comments(src: &str) -> String {
    let b = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    let mut quote: Option<u8> = None;
    let mut start = 0;
    while i < b.len() {
        let c = b[i];
        if let Some(q) = quote {
            if c == b'\\' {
                i += 2;
                continue;
            }
            if c == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match c {
            b'"' | b'\'' | b'`' => {
                quote = Some(c);
                i += 1;
            }
            b'/' if b.get(i + 1) == Some(&b'/') => {
                out.push_str(&src[start..i]);
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                start = i;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                out.push_str(&src[start..i]);
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(b.len());
                start = i;
            }
            _ => i += 1,
        }
    }
    out.push_str(&src[start.min(src.len())..]);
    out
}

/// The literal string value of `key: '...'` in config text.
pub fn string_prop(src: &str, key: &str) -> Option<String> {
    let re = Regex::new(&format!(r#"\b{}\s*:\s*(?:'([^']*)'|"([^"]*)"|`([^`$]*)`)"#, regex::escape(key))).ok()?;
    let caps = re.captures(src)?;
    caps.get(1).or_else(|| caps.get(2)).or_else(|| caps.get(3)).map(|m| m.as_str().to_string())
}

/// The literal boolean value of `key: true|false` in config text.
pub fn bool_prop(src: &str, key: &str) -> Option<bool> {
    let re = Regex::new(&format!(r"\b{}\s*:\s*(true|false)\b", regex::escape(key))).ok()?;
    re.captures(src).map(|c| &c[1] == "true")
}

/// Whether config text imports `module` (`from 'module'` or `require('module')`).
pub fn imports(src: &str, module: &str) -> bool {
    let m = regex::escape(module);
    static CACHE: LazyLock<std::sync::Mutex<BTreeMap<String, Regex>>> = LazyLock::new(Default::default);
    let mut cache = CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let re = cache.entry(m.clone()).or_insert_with(|| {
        Regex::new(&format!(r#"(?:from\s*|require\s*\(\s*|import\s*\(\s*|import\s+)['"]{m}['"]"#))
            .expect("import regex")
    });
    re.is_match(src)
}

/// `dir/package.json` parsed, when it is a real file (not a link) that
/// parses.
pub fn read_package_json(dir: &Path) -> Option<Pkg> {
    let meta = std::fs::symlink_metadata(dir.join("package.json")).ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
        return None;
    }
    Pkg::parse(&read_no_follow(&dir.join("package.json"), MAX_FILE_BYTES)?)
}

/// Detects the folder `dir` (see the module docs). Errors only for a
/// `--root` that is not a folder inside `dir`.
pub fn detect(dir: &Path, opts: DetectOpts) -> anyhow::Result<Detection> {
    let ctx = context(dir, &opts)?;
    let mut d = Detection {
        plan: None,
        source: "detected".into(),
        rule: String::new(),
        reason: String::new(),
        fixes: Vec::new(),
        variables: Vec::new(),
        warnings: Vec::new(),
        sdks: sdks::detect(&ctx),
        candidates: Vec::new(),
        refusal: None,
    };

    // 0: a site declared in zarpa.json wins; nothing else is guessed.
    if let Some(site) = declared_site(&ctx) {
        let s = site.settings();
        d.plan = Some(SitePlan {
            framework: site.framework.clone(),
            adapter: s.adapter,
            install: s.install_command,
            build: s.build_command,
            output: s.output_directory,
            start: (!s.start_command.is_empty()).then_some(s.start_command),
            static_dirs: s.static_directories,
            fallback: (!s.fallback_file.is_empty()).then_some(s.fallback_file),
            root: site.root.clone().unwrap_or_else(|| ctx.root.clone()),
            package_manager: ctx.pkg.as_ref().map_or(String::new(), |_| ctx.pm.name().into()),
            build_runtime: match site.build_runtime {
                Some(r) => r.as_str().into(),
                None => bun::runtime(&ctx, ctx.bun, site.is_ssr()).into(),
            },
        });
        d.source = "zarpa.json".into();
        d.rule = "zarpa_json".into();
        d.reason = "zarpa.json declares the site; detection is skipped".into();
    } else if opts.root.is_none()
        && let Some(candidates) = monorepo::candidates(&ctx)
    {
        // 1: a monorepo root without an app of its own.
        d.rule = "monorepo".into();
        d.reason = if candidates.is_empty() {
            "this is a monorepo root; choose the app folder with --root".into()
        } else {
            format!("this is a monorepo root; choose the app with --root ({})", candidates.join(", "))
        };
        d.candidates = candidates;
    } else {
        match rules::RULES.iter().find_map(|(name, rule)| rule(&ctx).map(|f| (*name, f))) {
            Some((name, f)) => {
                d.rule = name.into();
                d.reason = f.reason;
                d.fixes = f.fixes;
                d.plan = Some(f.plan);
            }
            None => {
                let r = static_::refusal(&ctx);
                d.rule = "none".into();
                d.reason = r.message.clone();
                d.refusal = Some(r);
            }
        }
    }
    if let Some(plan) = d.plan.as_mut() {
        if d.source == "detected" {
            plan.build_runtime = bun::runtime(&ctx, ctx.bun, plan.adapter == SiteAdapter::Ssr).into();
        }
        if !ctx.bun {
            node::check_engines(&ctx);
        }
        d.variables = envscan::scan(&ctx);
    }
    d.warnings = ctx.warnings.into_inner();
    Ok(d)
}

/// The folder's context: `package.json`, the package manager and whether
/// it is a Bun app (a Bun app without a bun lockfile installs with bun).
fn context(dir: &Path, opts: &DetectOpts) -> anyhow::Result<Ctx> {
    let (app_dir, root) = match &opts.root {
        Some(r) => (monorepo::checked_root(dir, r)?, monorepo::root_label(r)),
        None => (dir.to_path_buf(), ".".to_string()),
    };
    let mut ctx = Ctx {
        dir: app_dir,
        root,
        pkg: None,
        pm: pm::PackageManager::Npm,
        bun: false,
        warnings: RefCell::new(Vec::new()),
    };
    if std::fs::symlink_metadata(ctx.dir.join("package.json")).is_ok_and(|m| m.file_type().is_symlink()) {
        ctx.warn("symlink_ignored", "package.json is a symbolic link and was not read");
    }
    if let Some(text) = ctx.read("package.json") {
        match Pkg::parse(&text) {
            Some(p) => ctx.pkg = Some(p),
            None => ctx.warn("package_json_invalid", "package.json is not valid JSON; it was ignored"),
        }
    }
    ctx.pm = pm::detect(&ctx, dir);
    ctx.bun = bun::signal(&ctx).is_some();
    if ctx.bun && ctx.pm != pm::PackageManager::Bun {
        ctx.pm = pm::PackageManager::BunNoLock;
    }
    Ok(ctx)
}

/// The runtime a new site for the app in `dir` builds and runs on (what
/// [`detect`] would plan): `bun-1.4` or `bun-1.4-browser` for a Bun app,
/// else `node-22`. Writes no warning anywhere.
pub fn build_runtime(dir: &Path, opts: DetectOpts, ssr: bool) -> anyhow::Result<&'static str> {
    let ctx = context(dir, &opts)?;
    Ok(bun::runtime(&ctx, ctx.bun, ssr))
}

/// The `site` of a valid `zarpa.json` in the folder; an invalid file is a
/// warning and detection goes on.
fn declared_site(ctx: &Ctx) -> Option<manifest::Site> {
    let text = ctx.read("zarpa.json")?;
    let raw: Value = serde_json::from_str(&text).ok()?;
    raw.get("site")?;
    match manifest::validate(&raw, Mode::Project) {
        Ok(m) => m.site,
        Err(_) => {
            ctx.warn(
                "zarpa_json_invalid",
                "zarpa.json declares a site but is invalid (run zarpa validate); detected instead",
            );
            None
        }
    }
}
