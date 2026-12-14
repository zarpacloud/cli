//! Sites: `zarpa deploy --site` (prebuilt folder, or source built in the
//! engine's runner) and `zarpa site list|rollback|open`.
//!
//! What is uploaded is read once, scanned for keys and packed from the
//! same bytes (`crate::pack`): `.zarpa/`, `.env*`, `.git` and
//! `node_modules` never leave, and a key anywhere blocks the upload. A
//! static source upload with nothing to build is refused, so a project
//! folder is never published as it is.
//!
//! An app with a server (`adapter: ssr`) is always built by the engine:
//! its output folder is the server bundle, which the engine runs and never
//! serves as files (only the framework's static folders, such as
//! `build/client`, are public). Its output may therefore be the built
//! project folder (`./` for sveltekit and node); the same exclusions keep
//! secret files out of the upload.
use super::hosting::{self, Packed, Wait, s};
use super::{CliEnv, Failure, finish, project_target, read_manifest, runtime, usage, vouch_explicit};
use crate::capabilities;
use crate::console::{ConsoleApi, seg};
use crate::exit;
use crate::manifest::{Manifest, Site};
use crate::project::{KeySource, Method, ProjectApi};
use crate::term;
use serde_json::{Map, Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};

/// The build runtime of a new site that neither declares nor is detected
/// as anything else.
const BUILD_RUNTIME: &str = "node-22";

/// A site upload ready to go.
pub(crate) struct Prepared {
    site: Site,
    /// Deployment form fields (commands and output folder).
    fields: Vec<(&'static str, String)>,
    prebuilt: bool,
    packed: Packed,
    /// What creating or updating the site did, when that ran before the
    /// upload (see [`Prepared::upsert_now`]).
    upserted: Option<&'static str>,
    /// The runtime a new site is created with: zarpa.json's `buildRuntime`,
    /// else the detected one (`bun-1.4` for a Bun app).
    runtime: &'static str,
}

impl Prepared {
    /// Creates the site (or brings its settings in line) ahead of the
    /// upload, so its address is known before the functions deploy;
    /// [`deploy`] reports what was done and does not repeat it.
    pub(crate) fn upsert_now(&mut self, api: &ProjectApi) -> Result<(), Failure> {
        let path = format!("/sites/{}", seg(&self.site.id).map_err(runtime)?);
        self.upserted = Some(upsert_with(api, &self.site, &path, self.runtime)?);
        Ok(())
    }
}

/// Checks and packs the site of zarpa.json; writes nothing. `prebuilt` is
/// a finished build (relative to the current directory) inside `dir`.
pub(crate) fn prepare(
    api: &ProjectApi,
    m: &Manifest,
    dir: &Path,
    prebuilt: Option<&Path>,
) -> Result<Prepared, Failure> {
    let site = m
        .site
        .clone()
        .ok_or_else(|| usage("zarpa.json declares no site: add \"site\": {\"id\", \"name\", \"framework\"}"))?;
    let what = format!("site {}", site.id);
    let set = site.settings();
    let ssr = site.is_ssr();
    if ssr && prebuilt.is_some() {
        // The packer never takes node_modules, which a server bundle needs
        // (Next's standalone output holds its own): the engine installs
        // and builds it instead.
        return Err(usage(format!(
            "{what}: --prebuilt is for static sites; an app with a server (adapter ssr) is built by the engine, \
             which installs its dependencies: run zarpa deploy --site without --prebuilt"
        )));
    }
    let (root, fields) = match prebuilt {
        Some(p) => {
            let root = crate::pack::under(dir, p).map_err(|m| usage(format!("{what}: --prebuilt {m}")))?;
            // Review M1: a project folder is never published as it is.
            let project = dir.canonicalize().map_err(|e| usage(format!("cannot open {}: {e}", dir.display())))?;
            if root == project || root.join("zarpa.json").exists() || root.join(".zarpa").exists() {
                return Err(usage(format!(
                    "{what}: --prebuilt {} is a project folder (it holds zarpa.json or .zarpa/), and a project \
                     folder is never published as it is: point --prebuilt at your build output (e.g. dist/)",
                    term::line(&p.display().to_string())
                )));
            }
            // A finished build: nothing to install or build, all of it served.
            (
                root,
                vec![
                    ("installCommand", String::new()),
                    ("buildCommand", String::new()),
                    ("outputDirectory", "./".into()),
                ],
            )
        }
        // Static files with nothing to build, in the folder zarpa.json names
        // explicitly (`zarpa link` writes `./` for a plain HTML folder):
        // that folder is uploaded as it is, without zarpa.json, `.zarpa/`,
        // any dotfile or dot-folder and `node_modules`.
        None if !ssr
            && site.output_directory.is_some()
            && set.install_command.trim().is_empty()
            && set.build_command.trim().is_empty() =>
        {
            let out = site.output_directory.as_deref().unwrap_or("./");
            let root = if crate::pack::is_root(out) {
                dir.canonicalize().map_err(|e| usage(format!("cannot open {}: {e}", dir.display())))?
            } else {
                crate::pack::inside(dir, out).map_err(|m| usage(format!("{what}: outputDirectory {m}")))?
            };
            hosting::require_scope(api, "sites.write")?;
            // Function folders under the served folder hold server code:
            // never published as files (paths relative to the served folder).
            let base = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
            let workers: Vec<String> = m.room_workers().into_iter().map(|w| w.root).collect();
            let functions: Vec<String> = m
                .functions
                .iter()
                .map(|f| &f.path)
                .chain(&workers)
                .filter_map(|p| {
                    let abs = base.join(p.trim_start_matches("./"));
                    abs.strip_prefix(&root).ok().map(|r| r.to_string_lossy().replace('\\', "/"))
                })
                .collect();
            let packed = hosting::pack_served_folder_without(&what, &root, true, &functions)?;
            let fields = vec![
                ("installCommand", String::new()),
                ("buildCommand", String::new()),
                ("outputDirectory", "./".into()),
            ];
            let runtime = new_site_runtime(&site, dir);
            return Ok(Prepared { site, fields, prebuilt: false, packed, upserted: None, runtime });
        }
        None => {
            // Static only: an ssr output is the server bundle, never
            // published as files (see the module comment).
            if !ssr && set.install_command.trim().is_empty() && set.build_command.trim().is_empty() {
                return Err(usage(format!(
                    "{what}: framework {} has nothing to build, so the whole project folder would be published; pass \
                     --prebuilt <folder> with the files to serve (your build output, e.g. dist/), set \
                     buildCommand, or name the folder to serve with outputDirectory in zarpa.json (\"./\" for plain \
                     HTML files)",
                    site.framework
                )));
            }
            if !ssr && crate::pack::is_root(&set.output_directory) {
                return Err(usage(format!(
                    "{what}: outputDirectory {:?} would publish the whole built project folder: point \
                     outputDirectory in zarpa.json at your build output (e.g. ./dist)",
                    term::line(&set.output_directory)
                )));
            }
            let root = dir.canonicalize().map_err(|e| usage(format!("cannot open {}: {e}", dir.display())))?;
            (
                root,
                vec![
                    ("installCommand", set.install_command.clone()),
                    ("buildCommand", set.build_command.clone()),
                    ("outputDirectory", set.output_directory.clone()),
                ],
            )
        }
    };
    hosting::require_scope(api, "sites.write")?;
    let packed = if prebuilt.is_some() {
        hosting::pack_served_folder(&what, &root, false)?
    } else {
        let mut p = hosting::pack_folder(&what, &root)?;
        // Built by the engine: the local build output, when there is one,
        // tells what the deployed files will weigh.
        if !ssr && let Ok(out) = crate::pack::inside(&root, &set.output_directory) {
            p.summary = crate::localscan::scan_served_folder(&out);
            p.summary_note = true;
        }
        p
    };
    let runtime = new_site_runtime(&site, dir);
    Ok(Prepared { site, fields, prebuilt: prebuilt.is_some(), packed, upserted: None, runtime })
}

/// zarpa.json's `buildRuntime`, else what detection finds in the app's
/// folder (`bun-1.4` for a Bun app), else [`BUILD_RUNTIME`].
fn new_site_runtime(site: &Site, dir: &Path) -> &'static str {
    if let Some(r) = site.build_runtime {
        return r.as_str();
    }
    let opts = crate::detect::DetectOpts { root: site.root.as_ref().map(PathBuf::from) };
    crate::detect::build_runtime(dir, opts, site.is_ssr()).unwrap_or(BUILD_RUNTIME)
}

/// The settings zarpa.json manages, as the engine names them.
fn managed(site: &Site) -> Map<String, Value> {
    let set = site.settings();
    let mut m = Map::new();
    m.insert("name".into(), json!(site.name));
    m.insert("framework".into(), json!(site.framework));
    m.insert("installCommand".into(), json!(set.install_command));
    m.insert("buildCommand".into(), json!(set.build_command));
    m.insert("outputDirectory".into(), json!(set.output_directory));
    m.insert("fallbackFile".into(), json!(set.fallback_file));
    m.insert("adapter".into(), json!(set.adapter.as_str()));
    if site.is_ssr() {
        m.insert("startCommand".into(), json!(set.start_command));
    }
    // Declared only: omitted, an existing site keeps its own.
    if let Some(r) = site.build_runtime {
        m.insert("buildRuntime".into(), json!(r.as_str()));
    }
    if let Some(k) = site.app_kind {
        m.insert("appKind".into(), json!(k.as_str()));
    }
    // Only a node app declares its own; omitted, the engine's default holds.
    if let Some(dirs) = set.static_directories.filter(|_| site.is_ssr() && site.framework == "node") {
        m.insert("staticDirectories".into(), json!(dirs));
    }
    m
}

/// Settings sent back as the site has them (Appwrite's `PUT` resets them);
/// `buildRuntime` and `appKind` only when zarpa.json leaves them out.
const KEPT: [&str; 7] =
    ["enabled", "logging", "timeout", "deploymentRetention", "description", "buildRuntime", "appKind"];

/// Creates the site with its zarpa.json settings, or brings an existing
/// one in line; a new site without a declared runtime gets `node-22`.
pub(crate) fn upsert(api: &ProjectApi, site: &Site, path: &str) -> Result<&'static str, Failure> {
    upsert_with(api, site, path, site.build_runtime.map_or(BUILD_RUNTIME, |r| r.as_str()))
}

/// [`upsert`], creating a new site on `runtime` when zarpa.json names none.
fn upsert_with(api: &ProjectApi, site: &Site, path: &str, runtime: &str) -> Result<&'static str, Failure> {
    let what = format!("site {}", site.id);
    let want = managed(site);
    let Some(cur) = api.get_opt(path).map_err(|e| hosting::engine(&what, &e))? else {
        let mut body = want;
        body.insert("siteId".into(), json!(site.id));
        body.entry("buildRuntime").or_insert_with(|| json!(runtime));
        api.call(Method::POST, "/sites", &Value::Object(body)).map_err(|e| hosting::engine(&what, &e))?;
        return Ok("created");
    };
    if want.iter().all(|(k, v)| cur.get(k) == Some(v)) {
        return Ok("unchanged");
    }
    let mut body = want;
    for k in KEPT {
        if let Some(v) = cur.get(k).filter(|v| !v.is_null() && !body.contains_key(k)) {
            body.insert(k.into(), v.clone());
        }
    }
    api.call(Method::PUT, path, &Value::Object(body)).map_err(|e| hosting::engine(&what, &e))?;
    Ok("updated")
}

/// Uploads the site, waits for its build (a prebuilt upload is published
/// in the answer), activates it unless `preview`, and prints the default
/// host and the deployment's preview host.
pub(crate) fn deploy(
    api: &ProjectApi,
    p: Prepared,
    vars: &mut super::deploy_writes::VarWrites,
    known: &mut dyn crate::vars::Known,
    preview: bool,
    wait: Wait,
    out: &mut dyn Write,
) -> Result<(), Failure> {
    let io = |e: std::io::Error| runtime(e);
    let what = format!("site {}", p.site.id);
    let path = format!("/sites/{}", seg(&p.site.id).map_err(runtime)?);
    let done = match p.upserted {
        Some(done) => done,
        None => upsert_with(api, &p.site, &path, p.runtime)?,
    };
    writeln!(out, "{what}: {done}").map_err(io)?;
    let target = crate::vars::Target::Site(p.site.id.clone());
    super::deploy_writes::write_vars(api, vars, &target, known, out)?;
    hosting::print_skipped(&what, &p.packed, out)?;
    let mut fields = p.fields.clone();
    fields.push(("activate", (!preview).to_string()));
    let dep = api
        .upload(&format!("{path}/deployments"), &fields, &p.packed.archive)
        .map_err(|e| hosting::engine(&what, &e))?;
    let id = s(&dep, "$id").to_string();
    let kind = if p.prebuilt { "prebuilt" } else { "source, built by the engine" };
    writeln!(
        out,
        "{what}: uploaded {} file(s), {} bytes ({} compressed, {kind}), deployment {}",
        p.packed.paths.len(),
        p.packed.bytes,
        p.packed.archive.len(),
        term::line(&id)
    )
    .map_err(io)?;
    if let Some(sum) = &p.packed.summary {
        let label = if p.packed.summary_note { format!("{what} (your local build)") } else { what.clone() };
        crate::localscan::render_summary(&label, sum, out).map_err(io)?;
    }
    let dep_path = format!("{path}/deployments/{}", seg(&id).map_err(runtime)?);
    let dep = hosting::wait_build(api, &dep_path, dep, wait, &format!("{what} deployment"), out)?;
    if s(&dep, "status") != "ready" {
        return Err(hosting::build_failed(&what, &dep));
    }
    let ep = api.endpoint();
    let preview_url = hosting::with_engine_port(s(&dep, "previewUrl"), ep);
    if preview {
        writeln!(out, "{what}: preview ready (not activated: the default host still serves the active deployment)")
            .map_err(io)?;
        writeln!(out, "  preview: {}", term::line(&preview_url)).map_err(io)?;
        return Ok(());
    }
    let mut site = api.get_opt(&path).map_err(|e| hosting::engine(&what, &e))?.unwrap_or_default();
    if s(&site, "deploymentId") != id {
        site = api
            .call(Method::PATCH, &format!("{path}/deployment"), &json!({"deploymentId": id}))
            .map_err(|e| hosting::engine(&format!("{what}: activating {id}"), &e))?;
    }
    writeln!(out, "{what}: live, active deployment {}", term::line(&id)).map_err(io)?;
    writeln!(out, "  url: {}", term::line(&hosting::with_engine_port(s(&site, "url"), ep))).map_err(io)?;
    writeln!(out, "  preview: {}", term::line(&preview_url)).map_err(io)?;
    Ok(())
}

// ------------------------------------------------------------ zarpa site

/// What `zarpa site` does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SiteAction {
    /// The site's deployments, newest first, the active one marked.
    List,
    /// Activates `to`, or the newest ready deployment older than the active one.
    Rollback { to: Option<String> },
    /// Prints (and opens) the default host, or a deployment's preview host.
    Open { deployment: Option<String>, browser: bool },
    /// Keeps the app always-on at `memory_mb` (a paid add-on), or (`None`)
    /// lets it wake on visits again. An agent's request waits for a person.
    AlwaysOn { memory_mb: Option<i32> },
}

/// The always-on sizes sold (MB).
pub const ALWAYS_ON_SIZES: [i32; 4] = [512, 1024, 2048, 4096];

/// `512mb`, `1gb`, `2 GB`, `4096` → MB; anything else is refused.
pub fn parse_always_on_size(s: &str) -> Result<i32, String> {
    let t: String = s.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_lowercase();
    let mb = if let Some(n) = t.strip_suffix("gb") {
        n.parse::<i32>().ok().and_then(|g| g.checked_mul(1024))
    } else {
        t.strip_suffix("mb").unwrap_or(&t).parse::<i32>().ok()
    };
    mb.filter(|mb| ALWAYS_ON_SIZES.contains(mb))
        .ok_or_else(|| format!("always-on size must be 512mb, 1gb, 2gb or 4gb (got {s:?})"))
}

/// Parsed `zarpa site` flags.
#[derive(Debug, Clone)]
pub struct SiteArgs {
    pub action: SiteAction,
    /// Site id (default: the `site` of zarpa.json).
    pub site: Option<String>,
    pub dir: PathBuf,
    pub endpoint: Option<String>,
    pub project: Option<String>,
}

/// Runs `zarpa site`. Exit codes: 0 ok, 1 runtime error, 2 usage (or the
/// token lacks the deploy scope for a rollback), 3 no sites on the engine.
pub fn run(args: &SiteArgs, env: CliEnv, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let result = site_cmd(args, env, out, err);
    finish("site", result, err)
}

fn site_cmd(args: &SiteArgs, env: CliEnv, out: &mut dyn Write, err: &mut dyn Write) -> Result<i32, Failure> {
    let site_id = match &args.site {
        Some(id) => id.clone(),
        None => read_manifest(&args.dir.join("zarpa.json"), crate::manifest::Mode::Project)?
            .site
            .map(|s| s.id)
            .ok_or_else(|| usage("zarpa.json declares no site; pass --site <id>"))?,
    };
    let target = project_target(&args.dir, args.endpoint.as_deref(), args.project.as_deref(), &env)?;
    let token = env.token_for(&target.endpoint).map_err(|e| usage(format!("{e:#}")))?;
    let caps = capabilities::fetch_with_warnings(&target.endpoint, err).map_err(runtime)?;
    if !caps.features.contains("sites") {
        return Err(Failure(
            exit::MISSING_CAPABILITIES,
            format!("the engine at {} does not host sites", target.endpoint),
        ));
    }
    let console = ConsoleApi::new(target.endpoint.clone(), token);
    let writes = matches!(args.action, SiteAction::Rollback { .. } | SiteAction::AlwaysOn { .. });
    if writes {
        vouch_explicit(&console, &target, &args.dir, env.config_dir.as_deref(), out, err)?;
    }
    let api = ProjectApi::new(
        target.endpoint.clone(),
        target.project.clone(),
        KeySource::Session(console, target.project.clone()),
    );
    if writes {
        hosting::require_scope(&api, "sites.write")?;
    }
    let what = format!("site {site_id}");
    let path = format!("/sites/{}", seg(&site_id).map_err(|e| usage(e.message))?);
    let site = api.get_opt(&path).map_err(|e| hosting::engine(&what, &e))?.ok_or_else(|| {
        runtime(format!(
            "{what} does not exist in project {} (deploy it with zarpa deploy --site)",
            term::line(&target.project)
        ))
    })?;
    let io = |e: std::io::Error| runtime(e);
    match &args.action {
        SiteAction::List => {
            let deps = deployments(&api, &path, &what)?;
            let active = s(&site, "deploymentId");
            writeln!(
                out,
                "site {} ({}): {}",
                term::line(&site_id),
                term::line(s(&site, "framework")),
                term::line(&hosting::with_engine_port(s(&site, "url"), &target.endpoint))
            )
            .map_err(io)?;
            if deps.is_empty() {
                writeln!(out, "  no deployments").map_err(io)?;
            }
            for d in &deps {
                let mark = if s(d, "$id") == active { "active" } else { "" };
                writeln!(
                    out,
                    "  {mark:<6}  {}  {:<9}  {}  {}",
                    term::line(s(d, "$id")),
                    term::line(s(d, "status")),
                    term::line(s(d, "$createdAt")),
                    term::line(&hosting::with_engine_port(s(d, "previewUrl"), &target.endpoint))
                )
                .map_err(io)?;
            }
        }
        SiteAction::Rollback { to } => {
            let active = s(&site, "deploymentId").to_string();
            let target_id = match to {
                Some(t) => t.clone(),
                None => previous_ready(&deployments(&api, &path, &what)?, &active)?,
            };
            let site = api
                .call(Method::PATCH, &format!("{path}/deployment"), &json!({"deploymentId": target_id}))
                .map_err(|e| hosting::engine(&format!("{what}: activating {target_id}"), &e))?;
            let from = if active.is_empty() { "none".to_string() } else { term::line(&active) };
            writeln!(out, "{what}: active deployment {from} -> {}", term::line(&target_id)).map_err(io)?;
            writeln!(out, "  url: {}", term::line(&hosting::with_engine_port(s(&site, "url"), &target.endpoint)))
                .map_err(io)?;
        }
        SiteAction::AlwaysOn { memory_mb } => {
            let body = match memory_mb {
                Some(mb) => json!({"enabled": true, "memoryMb": mb}),
                None => json!({"enabled": false}),
            };
            let answer = api
                .call_answer(Method::PUT, &format!("{path}/always-on"), &body)
                .map_err(|e| hosting::engine(&format!("{what}: always-on"), &e))?
                .unwrap_or_default();
            if s(&answer, "type") == "approval_required" {
                writeln!(
                    out,
                    "{what}: always-on waits for a person's approval (approval {}); an owner or admin decides it in the console (Approvals)",
                    term::line(s(&answer, "approvalId"))
                )
                .map_err(io)?;
            } else if let Some(mb) = answer["alwaysOn"]["memoryMb"].as_i64() {
                let price = answer["monthlyPriceCents"]
                    .as_i64()
                    .map(|c| format!(", ${}.{:02} a month at most", c / 100, c % 100));
                writeln!(
                    out,
                    "{what}: always-on at {mb} MB{}; the plan's app compute is used first, then it is billed per hour while it runs",
                    price.unwrap_or_default()
                )
                .map_err(io)?;
            } else {
                writeln!(out, "{what}: wakes on visits (always-on off)").map_err(io)?;
            }
        }
        SiteAction::Open { deployment, browser } => {
            let url = match deployment {
                None => s(&site, "url").to_string(),
                Some(d) => {
                    let dp = format!("{path}/deployments/{}", seg(d).map_err(|e| usage(e.message))?);
                    let dep = api
                        .get_opt(&dp)
                        .map_err(|e| hosting::engine(&what, &e))?
                        .ok_or_else(|| runtime(format!("{what}: deployment {} does not exist", term::line(d))))?;
                    s(&dep, "previewUrl").to_string()
                }
            };
            let url = web_url(&hosting::with_engine_port(&url, &target.endpoint)).ok_or_else(|| {
                runtime(format!(
                    "{what}: the engine gave no http(s) address for it (is its user-content domain set up?)"
                ))
            })?;
            writeln!(out, "{}", term::line(&url)).map_err(io)?;
            if *browser && let Err(e) = open_browser(&url) {
                // The address is printed: a missing opener is only a warning.
                let _ = writeln!(err, "warning: could not open a browser: {e}");
            }
        }
    }
    Ok(exit::OK)
}

/// The site's deployments, newest first (the engine caps a page at 25).
fn deployments(api: &ProjectApi, path: &str, what: &str) -> Result<Vec<Value>, Failure> {
    let query = [
        ("queries[]", json!({"method": "orderDesc", "attribute": "$createdAt"}).to_string()),
        ("queries[]", json!({"method": "limit", "values": [25]}).to_string()),
    ];
    let v = api.get_query(&format!("{path}/deployments"), &query).map_err(|e| hosting::engine(what, &e))?;
    let mut items = v["deployments"].as_array().cloned().unwrap_or_default();
    // ISO 8601 times of one engine compare as text.
    items.sort_by(|a, b| s(b, "$createdAt").cmp(s(a, "$createdAt")));
    Ok(items)
}

/// The newest `ready` deployment created before the active one.
pub(crate) fn previous_ready(deps: &[Value], active: &str) -> Result<String, Failure> {
    if active.is_empty() {
        return Err(usage("the site has no active deployment; choose one with --to <deploymentId>"));
    }
    let Some(at) = deps.iter().position(|d| s(d, "$id") == active) else {
        return Err(usage(format!(
            "the active deployment {} is not among the 25 newest; choose one with --to <deploymentId>",
            term::line(active)
        )));
    };
    deps[at + 1..]
        .iter()
        .find(|d| s(d, "status") == "ready")
        .map(|d| s(d, "$id").to_string())
        .ok_or_else(|| runtime("no earlier ready deployment to roll back to"))
}

/// `raw` when it is an absolute `http(s)` URL (what the engine returns for
/// site hosts); anything else is never handed to the system opener.
pub(crate) fn web_url(raw: &str) -> Option<String> {
    let u = url::Url::parse(raw).ok()?;
    matches!(u.scheme(), "http" | "https").then(|| u.to_string())
}

/// Opens `url` in the default browser, without a shell.
pub(crate) fn open_browser(url: &str) -> std::io::Result<()> {
    use std::process::{Command, Stdio};
    let mut cmd = if cfg!(target_os = "macos") {
        let mut c = Command::new("open");
        c.arg(url);
        c
    } else if cfg!(windows) {
        // Not `cmd /c start`: cmd would interpret `&` in the URL.
        let mut c = Command::new("rundll32");
        c.args(["url.dll,FileProtocolHandler", url]);
        c
    } else {
        let mut c = Command::new("xdg-open");
        c.arg(url);
        c
    };
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map(drop)
}
