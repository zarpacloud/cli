//! `zarpa github`: deploy a site (or a function) from a GitHub repository.
//!
//! - `status`: the link (repository, branch, folder) and the last 5 runs.
//! - `connect [--repo owner/name] [--branch B] [--root DIR] [--no-previews]
//!   [--silent]`: links the site to the repository. Defaults: the `origin`
//!   remote, the repository's default branch (a different branch checked
//!   out here only gets a note: `--branch` chooses it) and the folder
//!   inside the repository, plus `site.root` of `zarpa.json`. The repository is looked up in the GitHub accounts the
//!   organization connected; connecting an account is done once by a
//!   person in the console, so when none sees the repository the command
//!   stops with the fix `github_app_not_installed` and the console page
//!   that does it. An agent's link waits for an owner's or admin's approval
//!   (exit 0, with the approval id).
//! - `disconnect`: unlinks; what is published stays online.
//! - `deploy [--branch B] [--no-wait]`: deploys the tip of the branch (the
//!   linked production branch by default) and waits for the run to end,
//!   printing the address, or the engine's fix and the build log's tail.
//!
//! The target is `--site ID` or `--function ID` (default: the site of
//! `zarpa.json`). The remote's URL is never printed: it may hold a token.
//! Exit codes: 0 ok (a pending approval too), 1 runtime error or a failed
//! deployment, 2 usage, 3 the engine does not deploy from GitHub. With
//! `--json`, success prints the engine's objects on stdout, and an error
//! prints `{"error": {type, message, fix?}}` on stdout (`deploy` adds the
//! run as `"run"`). Messages follow `LANG` (Spanish or English).
use super::hosting::{self, Wait, s};
use super::{CliEnv, Failure, project_target, read_manifest};
use crate::capabilities;
use crate::console::{ConsoleApi, seg};
use crate::exit;
use crate::fixhint::Fix;
use crate::git;
use crate::http::{ApiError, CONSOLE_URL_ENV, sanitize_fix};
use crate::locale::Locale;
use crate::manifest::Mode;
use crate::project::{KeySource, Method, ProjectApi};
use crate::term;
use serde_json::{Value, json};
use std::io::Write;
use std::path::PathBuf;
use std::time::Instant;

/// The capability an engine announces when it deploys from GitHub.
pub const CAPABILITY: &str = "github-deploy";

/// Runs `status` lists.
const STATUS_RUNS: usize = 5;
/// Failed polls in a row `deploy` rides out before giving up.
const WAIT_RETRIES: u32 = 3;
/// Repository pages looked at per GitHub account (the engine serves 1–10).
const MAX_PAGES: u32 = 10;

/// What `zarpa github` acts on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GithubTarget {
    /// `--site ID`; `None`: the site of `zarpa.json`.
    Site(Option<String>),
    /// `--function ID`.
    Function(String),
}

/// What to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GithubAction {
    Status,
    Connect { repo: Option<String>, branch: Option<String>, root: Option<String>, previews: bool, silent: bool },
    Disconnect,
    Deploy { branch: Option<String>, wait: bool },
}

/// Parsed flags.
#[derive(Debug, Clone)]
pub struct GithubArgs {
    pub action: GithubAction,
    pub target: GithubTarget,
    pub dir: PathBuf,
    pub project: Option<String>,
    pub endpoint: Option<String>,
    pub json: bool,
}

/// What the command takes from outside its flags besides [`CliEnv`].
#[derive(Debug, Clone)]
pub struct Options {
    /// How often and how long `deploy` waits for its run.
    pub wait: Wait,
    /// `ZARPA_CONSOLE_URL` (`https://zarpa.sh/console`): where console
    /// pages are, when not next to the engine.
    pub console_url: Option<String>,
}

impl Options {
    /// The defaults, with `ZARPA_CONSOLE_URL` from the process.
    pub fn from_process() -> Options {
        Options { wait: Wait::default(), console_url: std::env::var(CONSOLE_URL_ENV).ok() }
    }
}

/// One GitHub fix of the engine catalog (`contracts/fixes.json`), with its
/// exact kind and text: the CLI explains them when a run ends with one.
/// `github_app_not_installed`, which the CLI raises itself, lives in the
/// CLI's fix catalog (`crate::fixhint`) with its console page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GithubFix {
    pub id: &'static str,
    pub kind: &'static str,
    pub en: &'static str,
    pub es: &'static str,
}

/// The engine's GitHub fixes (a test keeps them equal to the engine's).
pub const GITHUB_FIXES: &[GithubFix] = &[
    GithubFix {
        id: "github_repo_not_granted",
        kind: "console",
        en: "Give the Zarpa app access to this repository on GitHub, then connect again.",
        es: "Da acceso a este repositorio a la app de Zarpa en GitHub y vuelve a conectar.",
    },
    GithubFix {
        id: "github_disconnected",
        kind: "console",
        en: "The connection with GitHub was removed. Connect the repository again to keep publishing.",
        es: "La conexión con GitHub se quitó. Vuelve a conectar el repositorio para seguir publicando.",
    },
    GithubFix {
        id: "github_source_too_large",
        kind: "edit_file",
        en: "The repository folder is larger than a deployment allows. Choose a smaller root folder or remove heavy files.",
        es: "La carpeta del repositorio pesa más de lo que admite un despliegue. Elige una carpeta raíz más pequeña o saca archivos pesados.",
    },
    GithubFix {
        id: "github_root_missing",
        kind: "edit_file",
        en: "The root folder does not exist in this commit. Fix it in the Git settings.",
        es: "La carpeta raíz no existe en este commit. Corrígela en los ajustes de Git.",
    },
    GithubFix {
        id: "github_scopes_changed",
        kind: "console",
        en: "The function now asks for permissions it did not have when its repository was linked: a person who holds them can link the repository again in the function's Git tab, and the next push publishes.",
        es: "La función ahora pide permisos que no tenía cuando se conectó su repositorio: alguien que los tenga puede volver a conectarlo en la pestaña Git de la función, y el siguiente push se publicará.",
    },
];

fn github_fix(id: &str) -> Option<&'static GithubFix> {
    GITHUB_FIXES.iter().find(|f| f.id == id)
}

/// A run's reason in words: a GitHub fix, or one of the CLI catalog's.
fn reason_fix(id: &str) -> Option<(&'static str, &'static str)> {
    github_fix(id).map(|f| (f.es, f.en)).or_else(|| crate::fixhint::entry(id).map(|e| (e.es, e.en)))
}

/// `text` with its first letter in upper case (a line that starts with
/// «el sitio …»).
fn cap(text: &str) -> String {
    let mut c = text.chars();
    match c.next() {
        Some(first) => first.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// A run's state in the person's language.
fn state_word(l: Locale, state: &str) -> String {
    if !l.spanish() {
        return term::line(state);
    }
    match state {
        "queued" => "en cola".into(),
        "fetching" => "descargando".into(),
        "deploying" => "desplegando".into(),
        "ready" => "publicado".into(),
        "failed" => "falló".into(),
        "canceled" => "cancelado".into(),
        "skipped" => "omitido".into(),
        other => term::line(other),
    }
}

/// A run's kind in the person's language.
fn kind_word(l: Locale, kind: &str) -> String {
    match (l.spanish(), kind) {
        (true, "production") => "producción".into(),
        (true, "preview") => "vista previa".into(),
        (_, other) => term::line(other),
    }
}

/// A link's status in the person's language.
fn link_status_word(l: Locale, status: &str) -> String {
    match (l.spanish(), status) {
        (true, "active") => "activo".into(),
        (true, "disconnected") => "desconectado".into(),
        (_, other) => term::line(other),
    }
}

/// Spanish or English text, by `LANG`.
fn tr(l: Locale, es: &str, en: &str) -> String {
    if l.spanish() { es.to_string() } else { en.to_string() }
}

/// A failure with what an agent needs to act on it.
#[derive(Debug)]
struct Problem {
    code: i32,
    kind: String,
    message: String,
    /// The fix as JSON and as its `Fix:` line.
    fix: Option<Box<(Value, String)>>,
    /// The run a failed `deploy` ended with.
    run: Option<Box<Value>>,
}

impl Problem {
    fn new(code: i32, kind: &str, message: impl Into<String>) -> Problem {
        Problem { code, kind: kind.into(), message: message.into(), fix: None, run: None }
    }

    /// The fix of an engine answer (`{id, kind, summary, url?, ...}`).
    fn fixed_by(mut self, fix: Value) -> Problem {
        let line = ApiError { fix: Some(fix.clone()), ..ApiError::local("", "") }.fix_line().unwrap_or_default();
        self.fix = Some(Box::new((fix, line)));
        self
    }
}

impl From<Failure> for Problem {
    fn from(Failure(code, message): Failure) -> Problem {
        Problem::new(code, "github_failed", message)
    }
}

/// A GitHub fix as the engine shapes it, in the person's language.
fn fix_json(f: &GithubFix, l: Locale, url: Option<&str>) -> Value {
    let mut v = json!({"id": f.id, "kind": f.kind, "summary": if l.spanish() { f.es } else { f.en }});
    if let Some(u) = url {
        v["url"] = json!(u);
    }
    v
}

/// Runs the command with what it reads from outside the project (`env`);
/// returns the exit code.
pub fn run(args: &GithubArgs, env: CliEnv, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    run_with(args, env, &Options::from_process(), out, err)
}

/// [`run`] with explicit [`Options`] (tests wait less).
pub fn run_with(args: &GithubArgs, env: CliEnv, opts: &Options, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    match github(args, env, opts, out, err) {
        Ok(code) => code,
        Err(p) => {
            // Nothing left to report to if the streams are closed.
            if args.json {
                let mut e = json!({"type": p.kind, "message": p.message});
                if let Some(fix) = &p.fix {
                    e["fix"] = fix.0.clone();
                }
                let mut v = json!({ "error": e });
                if let Some(run) = &p.run {
                    v["run"] = (**run).clone();
                }
                let _ = writeln!(out, "{v}");
            } else {
                let _ = writeln!(err, "zarpa github: {}", term::text(&p.message));
                if let Some(fix) = &p.fix {
                    let _ = writeln!(err, "{}", term::line(&fix.1));
                }
            }
            p.code
        }
    }
}

/// A site or a function, with its routes.
struct Resource {
    function: bool,
    id: String,
    /// `/sites/<id>` or `/functions/<id>`.
    path: String,
    /// `site.root` of `zarpa.json`, for that site only.
    manifest_root: Option<String>,
}

impl Resource {
    fn label(&self, l: Locale) -> String {
        let id = term::line(&self.id);
        match (self.function, l.spanish()) {
            (true, true) => format!("la función {id}"),
            (true, false) => format!("function {id}"),
            (false, true) => format!("el sitio {id}"),
            (false, false) => format!("site {id}"),
        }
    }

    /// A Spanish adjective that agrees with the target (`enlazado` →
    /// `enlazada` for «la función»); English words pass unchanged.
    fn agree(&self, l: Locale, word: &str) -> String {
        match word.strip_suffix('o') {
            Some(stem) if self.function && l.spanish() => format!("{stem}a"),
            _ => word.to_string(),
        }
    }

    fn write_scope(&self) -> &'static str {
        if self.function { "functions.write" } else { "sites.write" }
    }
}

/// The target: `--function`, `--site`, or the site of `zarpa.json`.
fn resource(args: &GithubArgs, l: Locale) -> Result<Resource, Problem> {
    let manifest_path = args.dir.join("zarpa.json");
    let manifest_site =
        || -> Result<Option<crate::manifest::Site>, Failure> { Ok(read_manifest(&manifest_path, Mode::Project)?.site) };
    let (function, id, manifest_root) = match &args.target {
        GithubTarget::Function(id) => (true, id.clone(), None),
        GithubTarget::Site(Some(id)) => {
            // The folder's own site keeps its root; a broken zarpa.json
            // does not stop an explicit --site.
            let site = if manifest_path.exists() { manifest_site().ok().flatten() } else { None };
            let root = site.filter(|s| &s.id == id).and_then(|s| s.root);
            (false, id.clone(), root)
        }
        GithubTarget::Site(None) => {
            if !manifest_path.exists() {
                return Err(Problem::new(
                    exit::USAGE,
                    "site_missing",
                    tr(
                        l,
                        "no hay zarpa.json en esta carpeta: indica el sitio con --site <id> (o --function <id>)",
                        "no zarpa.json in this folder: name the site with --site <id> (or --function <id>)",
                    ),
                ));
            }
            let site = manifest_site()?.ok_or_else(|| {
                Problem::new(
                    exit::USAGE,
                    "site_missing",
                    tr(
                        l,
                        "zarpa.json no declara un sitio: indica el sitio con --site <id> (o --function <id>)",
                        "zarpa.json declares no site: name it with --site <id> (or --function <id>)",
                    ),
                )
            })?;
            (false, site.id, site.root)
        }
    };
    let kind = if function { "functions" } else { "sites" };
    let path = format!("/{kind}/{}", seg(&id).map_err(|e| Problem::from(super::usage(e.message)))?);
    Ok(Resource { function, id, path, manifest_root })
}

/// A folder of the repository as the engine takes it: `""` for the root,
/// else `a/b` (no `./`, no trailing `/`, `\` as `/`).
fn clean_root(raw: &str) -> String {
    let parts: Vec<&str> = raw.trim().split(['/', '\\']).filter(|p| !p.is_empty() && *p != ".").collect();
    parts.join("/")
}

/// [`clean_root`] of a folder that stays inside the repository; `None` for
/// an absolute path (`/x`, `C:\x`, `\\server`) or one that climbs out
/// with `..`, which the engine would refuse only after several requests.
fn checked_root(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let drive = raw.as_bytes().get(1) == Some(&b':');
    if raw.starts_with(['/', '\\']) || drive || raw.split(['/', '\\']).any(|p| p == "..") {
        return None;
    }
    Some(clean_root(raw))
}

fn join_root(a: &str, b: &str) -> String {
    clean_root(&format!("{a}/{b}"))
}

/// `owner/name` from `--repo` (also a pasted GitHub address).
fn repo_flag(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.contains("://") || raw.contains('@') {
        return git::github_repo_of(raw);
    }
    git::github_repo_of(&format!("https://github.com/{}", raw.trim_matches('/')))
}

/// What `connect` sends, worked out from flags and git before any request.
struct Plan {
    repo: String,
    /// `--branch`; without it, the repository's default branch.
    branch: Option<String>,
    /// The branch checked out here, only to warn when it is not the one linked.
    local_branch: Option<String>,
    root: String,
}

fn plan(args: &GithubArgs, res: &Resource, l: Locale) -> Result<Plan, Problem> {
    let GithubAction::Connect { repo, branch, root, .. } = &args.action else { unreachable!("connect only") };
    let repo_given = repo.is_some();
    let repo = match repo {
        Some(r) => repo_flag(r).ok_or_else(|| {
            Problem::new(
                exit::USAGE,
                "repository_invalid",
                tr(
                    l,
                    // Not quoted: a pasted address may carry a token.
                    "--repo no nombra un repositorio de GitHub: usa --repo dueño/nombre",
                    "--repo does not name a GitHub repository: use --repo owner/name",
                ),
            )
        })?,
        // The remote's URL may carry a token: it is never quoted.
        None => git::remote_repo(&args.dir).ok_or_else(|| {
            Problem::new(
                exit::USAGE,
                "repository_missing",
                tr(
                    l,
                    "el remoto origin de esta carpeta no está en GitHub (o no hay): indica el repositorio con --repo dueño/nombre",
                    "this folder's origin remote is not on GitHub (or there is none): name the repository with --repo owner/name",
                ),
            )
        })?,
    };
    // The production branch is never the work branch checked out by
    // default: linking publishes it at once.
    let branch = branch.as_deref().map(str::trim).filter(|b| !b.is_empty()).map(str::to_string);
    // The local branch is only compared with origin's repository: with
    // --repo it may belong to another one.
    let local_branch = if repo_given { None } else { git::current_branch(&args.dir) };
    let outside = |what: &str, que: &str| {
        Problem::new(
            exit::USAGE,
            "root_invalid",
            tr(
                l,
                &format!(
                    "{que} debe ser una carpeta dentro del repositorio, como apps/web (sin .. ni rutas absolutas)"
                ),
                &format!(
                    "{what} must be a folder inside the repository, such as apps/web (no .. and no absolute path)"
                ),
            ),
        )
    };
    let root = match root {
        Some(r) => checked_root(r).ok_or_else(|| outside("--root", "--root"))?,
        None => {
            let here = git::path_in_repo(&args.dir).unwrap_or_default();
            let manifest = res.manifest_root.as_deref().unwrap_or("");
            let manifest =
                checked_root(manifest).ok_or_else(|| outside("site.root in zarpa.json", "site.root de zarpa.json"))?;
            join_root(&here, &manifest)
        }
    };
    Ok(Plan { repo, branch, local_branch, root })
}

fn github(
    args: &GithubArgs,
    env: CliEnv,
    opts: &Options,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<i32, Problem> {
    let l = env.locale;
    let res = resource(args, l)?;
    // Everything local is settled before the first request.
    let plan = match &args.action {
        GithubAction::Connect { .. } => Some(plan(args, &res, l)?),
        _ => None,
    };
    let target = project_target(&args.dir, args.endpoint.as_deref(), args.project.as_deref(), &env)?;
    let token = env.token_for(&target.endpoint).map_err(|e| Problem::from(super::usage(format!("{e:#}"))))?;
    let caps =
        capabilities::fetch_with_warnings(&target.endpoint, err).map_err(|e| Problem::from(super::runtime(e)))?;
    if !caps.features.contains(CAPABILITY) {
        return Err(Problem::new(
            exit::MISSING_CAPABILITIES,
            "capability_missing",
            tr(
                l,
                &format!("el motor en {} aún no despliega desde GitHub", target.endpoint),
                &format!("the engine at {} does not deploy from GitHub yet", target.endpoint),
            ),
        ));
    }
    let console = ConsoleApi::new(target.endpoint.clone(), token.clone());
    let api = ProjectApi::new(
        target.endpoint.clone(),
        target.project.clone(),
        KeySource::Session(console.clone(), target.project.clone()),
    );
    if !matches!(args.action, GithubAction::Status) {
        hosting::require_scope(&api, res.write_scope())?;
    }
    let io = |e: std::io::Error| Problem::from(super::runtime(e));
    let ctx = Ctx { args, l, res: &res, api: &api };
    match &args.action {
        GithubAction::Status => ctx.status(out).map_err(|e| e.into_problem(io))?,
        GithubAction::Connect { previews, silent, .. } => {
            let plan = plan.expect("planned above");
            ctx.require_read(&target.endpoint, &token)?;
            let org = console
                .get_project(&target.project)
                .map_err(|e| ctx.engine(&tr(l, "leyendo el proyecto", "reading the project"), &e))?
                .ok_or_else(|| {
                    Problem::new(
                        exit::RUNTIME,
                        "project_not_found",
                        tr(
                            l,
                            &format!(
                                "el proyecto {} no existe (o este token no lo alcanza)",
                                term::line(&target.project)
                            ),
                            &format!(
                                "project {} does not exist (or this token cannot reach it)",
                                term::line(&target.project)
                            ),
                        ),
                    )
                })?
                .org_id;
            let Some(found) = ctx.find_repo(&console, &org, &plan.repo)? else {
                let url = settings_url(&target.endpoint, opts.console_url.as_deref(), &org);
                let fix = Fix::localized("github_app_not_installed", l.spanish(), None).with_url(url);
                return Err(Problem::new(
                    exit::USAGE,
                    fix.id,
                    tr(
                        l,
                        &format!(
                            "ninguna cuenta de GitHub conectada a la organización ve {}: una persona dueña o admin \
                             instala la app de Zarpa en GitHub desde los ajustes de la organización en la consola, \
                             y luego vuelves a ejecutar zarpa github connect",
                            term::line(&plan.repo)
                        ),
                        &format!(
                            "no GitHub account connected to the organization can see {}: an owner or admin installs \
                             the Zarpa app on GitHub from the organization settings in the console, then run zarpa \
                             github connect again",
                            term::line(&plan.repo)
                        ),
                    ),
                )
                .fixed_by(fix.json()));
            };
            ctx.connect(&plan, &found, *previews, *silent, out, err).map_err(|e| e.into_problem(io))?;
        }
        GithubAction::Disconnect => ctx.disconnect(out).map_err(|e| e.into_problem(io))?,
        GithubAction::Deploy { branch, wait } => {
            return ctx.deploy(branch.as_deref(), *wait, opts.wait, out);
        }
    }
    Ok(exit::OK)
}

/// A step's failure: an engine problem, or a write that failed.
enum StepError {
    Problem(Problem),
    Io(std::io::Error),
}

impl StepError {
    fn into_problem(self, io: impl Fn(std::io::Error) -> Problem) -> Problem {
        match self {
            StepError::Problem(p) => p,
            StepError::Io(e) => io(e),
        }
    }
}

impl From<Problem> for StepError {
    fn from(p: Problem) -> StepError {
        StepError::Problem(p)
    }
}

impl From<std::io::Error> for StepError {
    fn from(e: std::io::Error) -> StepError {
        StepError::Io(e)
    }
}

/// The repository as an installation lists it.
struct Found {
    installation: String,
    repository: String,
    full_name: String,
    default_branch: String,
}

/// A GitHub id (text, or a number from an older engine) as text.
fn id_text(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// `<console>/<org>/settings`: where an owner or admin connects GitHub.
/// The console is `ZARPA_CONSOLE_URL` when set, else the console domain of
/// the engine (`https://api.zarpa.run` → `https://zarpa.sh/console`, Zarpa's
/// own split; any other engine → its own registrable domain); an engine on
/// this machine keeps its address.
pub fn settings_url(endpoint: &crate::endpoint::Endpoint, configured: Option<&str>, org: &str) -> String {
    let org = seg(org).unwrap_or_default();
    let configured = configured
        .map(str::trim)
        .filter(|c| url::Url::parse(c).is_ok_and(|u| matches!(u.scheme(), "https" | "http")))
        .map(|c| c.trim_end_matches('/').to_string());
    let base = configured.unwrap_or_else(|| match url::Url::parse(endpoint.base()) {
        Ok(u) if !endpoint.is_loopback() => {
            let domain = crate::auth::device::registrable(u.host_str().unwrap_or_default());
            format!("https://{}/console", crate::auth::device::console_domain(&domain))
        }
        _ => format!("{}/console", endpoint.base()),
    });
    format!("{base}/{org}/settings")
}

struct Ctx<'a> {
    args: &'a GithubArgs,
    l: Locale,
    res: &'a Resource,
    api: &'a ProjectApi,
}

impl Ctx<'_> {
    fn tr(&self, es: &str, en: &str) -> String {
        tr(self.l, es, en)
    }

    /// An engine error as a [`Problem`], with the engine's fix.
    fn engine(&self, what: &str, e: &ApiError) -> Problem {
        let mut p = match e.kind.as_str() {
            "general_service_disabled" => Problem::new(
                exit::MISSING_CAPABILITIES,
                &e.kind,
                self.tr(
                    &format!("este servidor no despliega desde GitHub ({})", term::line(&e.message)),
                    &format!("this server does not deploy from GitHub ({})", term::line(&e.message)),
                ),
            ),
            // A function is linked and deployed with the scopes of whoever
            // asks: the key holds `functions.write` (checked before), so the
            // engine refused one of the function's own scopes.
            "general_unauthorized_scope" if e.status == 401 && self.res.function => Problem::new(
                exit::USAGE,
                &e.kind,
                self.tr(
                    &format!(
                        "{what}: para enlazar o desplegar esta función hacen falta todos los permisos que ella usa, \
                         y tu cuenta no los tiene todos; pide a alguien que los tenga (dueño o admin) que lo haga"
                    ),
                    &format!(
                        "{what}: linking or deploying this function needs every scope the function uses, and your \
                         account does not hold them all; ask someone who does (an owner or admin) to do it"
                    ),
                ),
            ),
            "general_unauthorized_scope" if e.status == 401 => {
                Problem::new(exit::USAGE, &e.kind, format!("{what}: {e}. {}", hosting::DEPLOY_SCOPE_FIX))
            }
            _ => Problem::new(exit::RUNTIME, &e.kind, format!("{what}: {e}")),
        };
        if let Some(fix) = &e.fix
            && let Some(line) = e.fix_line()
        {
            p.fix = Some(Box::new((fix.clone(), line)));
        }
        p
    }

    /// The console routes that list GitHub accounts and repositories need
    /// an agent token's `read` scope (besides `deploy` for the link): said
    /// before any lookup. A person's token has no such scopes (`404`).
    fn require_read(&self, endpoint: &crate::endpoint::Endpoint, token: &crate::http::Secret) -> Result<(), Problem> {
        match crate::auth::whoami(&crate::http::Http::new(), endpoint, token) {
            Ok(me) if !me.scopes.iter().any(|s| s == "read") => Err(Problem::new(
                exit::USAGE,
                "scope_missing",
                self.tr(
                    "buscar el repositorio necesita el alcance \"read\" del token de agente (además de \"deploy\"): \
                     crea un token con los dos en la consola (página Agentes) y expórtalo como ZARPA_TOKEN",
                    "looking up the repository needs the agent token's \"read\" scope (besides \"deploy\"): create a \
                     token with both in the console (Connect > Agents) and export it as ZARPA_TOKEN",
                ),
            )),
            Ok(_) => Ok(()),
            Err(e) if e.status == 404 => Ok(()),
            Err(e) => Err(self.engine(&self.tr("leyendo el token", "reading the token"), &e)),
        }
    }

    /// The repository in the GitHub accounts of organization `org`.
    fn find_repo(&self, console: &ConsoleApi, org: &str, repo: &str) -> Result<Option<Found>, Problem> {
        let org_seg = seg(org).map_err(|e| Problem::from(super::usage(e.message)))?;
        let looking = self.tr("buscando el repositorio", "looking up the repository");
        let list = console.get(&format!("/orgs/{org_seg}/vcs/installations")).map_err(|e| self.engine(&looking, &e))?;
        let name = repo.rsplit('/').next().unwrap_or(repo);
        let search: String = url::form_urlencoded::byte_serialize(name.as_bytes()).collect();
        for inst in list.get("installations").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]) {
            let id = id_text(inst, "installationId");
            if id.is_empty() || inst.get("suspended").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let inst_seg = seg(&id).map_err(|e| Problem::from(super::usage(e.message)))?;
            for page in 1..=MAX_PAGES {
                let path =
                    format!("/orgs/{org_seg}/vcs/installations/{inst_seg}/repositories?search={search}&page={page}");
                let v = match console.get(&path) {
                    Ok(v) => v,
                    // An account that went away meanwhile sees nothing.
                    Err(e) if e.status == 404 => break,
                    Err(e) => return Err(self.engine(&looking, &e)),
                };
                let items = v.get("repositories").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
                if let Some(r) = items.iter().find(|r| s(r, "fullName").eq_ignore_ascii_case(repo)) {
                    return Ok(Some(Found {
                        installation: id,
                        repository: id_text(r, "id"),
                        full_name: s(r, "fullName").to_string(),
                        default_branch: s(r, "defaultBranch").to_string(),
                    }));
                }
                if v.get("hasMore").and_then(Value::as_bool) != Some(true) {
                    break;
                }
            }
        }
        Ok(None)
    }

    fn connect(
        &self,
        plan: &Plan,
        f: &Found,
        previews: bool,
        silent: bool,
        out: &mut dyn Write,
        err: &mut dyn Write,
    ) -> Result<(), StepError> {
        let l = self.l;
        // A function has no previews and no pull request comment: the
        // engine ignores both for it, and the CLI never asks.
        let (previews, silent) = if self.res.function { (false, false) } else { (previews, silent) };
        let branch = match (&plan.branch, f.default_branch.as_str()) {
            (Some(b), _) => b.clone(),
            (None, "") => {
                return Err(Problem::new(
                    exit::USAGE,
                    "branch_missing",
                    self.tr(
                        "GitHub no dice cuál es la rama principal del repositorio: elige la rama de producción con --branch <rama>",
                        "GitHub does not say which branch is the repository's main one: choose the production branch with --branch <branch>",
                    ),
                )
                .into());
            }
            (None, default) => default.to_string(),
        };
        // Both languages: this note decides what goes live. `--json` also
        // carries it as fields, for an agent reading stdout only.
        let local = plan.local_branch.as_deref().filter(|b| plan.branch.is_none() && *b != branch);
        let note = local.map(|local| {
            let (b, local) = (term::line(&branch), term::line(local));
            format!(
                "Nota: se enlaza la rama principal del repositorio, {b}, no tu rama actual {local}. Para publicar \
                 otra rama, vuelve a ejecutar con --branch {local}.\n\
                 Note: linking the repository's default branch, {b}, not your current branch {local}. To publish \
                 another branch, run again with --branch {local}."
            )
        });
        if let Some(n) = &note {
            writeln!(err, "{n}")?;
        }
        let with_note = |mut j: Value| {
            if let (Some(n), Some(local)) = (&note, local) {
                j["localBranch"] = json!(local);
                j["note"] = json!(n);
            }
            j
        };
        let mut body = json!({
            "installationId": f.installation,
            "repositoryId": f.repository,
            "branch": branch,
            "rootDirectory": plan.root,
            "previews": previews,
            "silent": silent,
        });
        // What Zarpa writes on GitHub (statuses, comments) follows LANG.
        match l {
            Locale::Es => body["locale"] = json!("es"),
            Locale::En => body["locale"] = json!("en"),
            _ => {}
        }
        let what = self.tr("enlazando el repositorio", "linking the repository");
        let v =
            self.api.call(Method::PUT, &format!("{}/vcs", self.res.path), &body).map_err(|e| self.engine(&what, &e))?;
        let repo = if f.full_name.is_empty() { plan.repo.clone() } else { f.full_name.clone() };
        let shown_repo = term::line(&repo);
        let shown_branch = term::line(&branch);
        let folder = if plan.root.is_empty() {
            self.tr("la raíz del repositorio", "the repository root")
        } else {
            term::line(&plan.root)
        };
        let label = self.res.label(l);
        if let Some(approval) = crate::vars::approval_of(&v).filter(|a| !a.is_empty()) {
            if self.args.json {
                let j = with_note(json!({"pending": true, "approvalId": approval, "repository": repo,
                                         "branch": branch, "rootDirectory": plan.root}));
                writeln!(out, "{j}")?;
                return Ok(());
            }
            writeln!(
                out,
                "{}",
                self.tr(
                    &format!(
                        "Esperando la aprobación de un dueño o admin en la consola (aprobación {}): {label} se enlaza \
                         a {shown_repo} (rama {shown_branch}, carpeta {folder}) y {shown_branch} se publica en \
                         cuanto la aprueben. Solo se aplica si el token es de un dueño o admin.",
                        term::line(&approval)
                    ),
                    &format!(
                        "Waiting for an owner or admin to approve it in the console (approval {}): {label} links to \
                         {shown_repo} (branch {shown_branch}, folder {folder}) and {shown_branch} is published as \
                         soon as it is approved. It applies only when the token belongs to an owner or admin.",
                        term::line(&approval)
                    ),
                )
            )?;
            return Ok(());
        }
        if self.args.json {
            writeln!(out, "{}", with_note(v))?;
            return Ok(());
        }
        let linked = self.res.agree(l, "enlazado");
        writeln!(
            out,
            "{}",
            cap(&self.tr(
                &format!(
                    "{label} quedó {linked} a {shown_repo} (rama {shown_branch}, carpeta {folder}): cada push a \
                     {shown_branch} se publica solo."
                ),
                &format!(
                    "{label} is linked to {shown_repo} (branch {shown_branch}, folder {folder}): every push to \
                     {shown_branch} publishes it."
                ),
            ))
        )?;
        if previews && !self.res.function {
            writeln!(
                out,
                "{}",
                self.tr("Cada pull request recibe su propia vista previa.", "Every pull request gets its own preview.")
            )?;
        }
        writeln!(
            out,
            "{}",
            // Linking queues the first deployment itself: suggesting a deploy
            // here would spend a second build.
            self.tr(
                &format!(
                    "El primer despliegue de {shown_branch} ya está en cola; zarpa github status muestra cómo va."
                ),
                &format!(
                    "The first deployment of {shown_branch} is already queued; zarpa github status shows how it goes."
                ),
            )
        )?;
        Ok(())
    }

    fn status(&self, out: &mut dyn Write) -> Result<(), StepError> {
        let l = self.l;
        let reading = self.tr("leyendo el enlace con GitHub", "reading the GitHub link");
        let link = self
            .api
            .get_opt(&format!("{}/vcs", self.res.path))
            .map_err(|e| self.engine(&reading, &e))?
            .ok_or_else(|| self.not_found())?;
        let linked = link.get("linked").and_then(Value::as_bool) == Some(true);
        let runs = if linked { self.runs()? } else { Vec::new() };
        let last: Vec<Value> = runs.into_iter().take(STATUS_RUNS).collect();
        if self.args.json {
            writeln!(out, "{}", json!({"link": link, "runs": last}))?;
            return Ok(());
        }
        let label = self.res.label(l);
        if !linked {
            writeln!(
                out,
                "{}",
                cap(&self.tr(
                    &format!(
                        "{label} no está {} a un repositorio de GitHub (zarpa github connect lo enlaza)",
                        self.res.agree(l, "enlazado")
                    ),
                    &format!("{label} is not linked to a GitHub repository (zarpa github connect links it)"),
                ))
            )?;
            return Ok(());
        }
        let root = match s(&link, "rootDirectory") {
            "" => self.tr("raíz del repositorio", "repository root"),
            r => term::line(r),
        };
        let on_off = |b: bool| if b { self.tr("sí", "on") } else { self.tr("no", "off") };
        let flag = |k: &str, default: bool| link.get(k).and_then(Value::as_bool).unwrap_or(default);
        writeln!(out, "{} ← {}", cap(&label), term::line(s(&link, "repository")))?;
        let status = link_status_word(l, s(&link, "status"));
        writeln!(
            out,
            "  {}",
            self.tr(
                &format!("rama: {} · carpeta: {root} · estado: {status}", term::line(s(&link, "branch")),),
                &format!("branch: {} · folder: {root} · status: {status}", term::line(s(&link, "branch")),),
            )
        )?;
        if !self.res.function {
            writeln!(
                out,
                "  {}",
                self.tr(
                    &format!(
                        "vistas previas de pull requests: {} · comentarios en GitHub: {}",
                        on_off(flag("previews", true)),
                        on_off(!flag("silent", false))
                    ),
                    &format!(
                        "pull request previews: {} · comments on GitHub: {}",
                        on_off(flag("previews", true)),
                        on_off(!flag("silent", false))
                    ),
                )
            )?;
        }
        if s(&link, "status") == "disconnected" {
            let fix = github_fix("github_disconnected").expect("catalog");
            writeln!(out, "  Fix: {}", self.tr(fix.es, fix.en))?;
        }
        if last.is_empty() {
            writeln!(out, "{}", self.tr("Aún no hay despliegues desde GitHub.", "No deployments from GitHub yet."))?;
            return Ok(());
        }
        writeln!(out, "{}", self.tr("Últimos despliegues desde GitHub:", "Last deployments from GitHub:"))?;
        let head = if l.spanish() {
            ["ESTADO", "TIPO", "RAMA", "COMMIT", "CUÁNDO", "DETALLE"]
        } else {
            ["STATE", "KIND", "BRANCH", "COMMIT", "WHEN", "DETAIL"]
        };
        let mut rows = vec![head.map(String::from).to_vec()];
        for r in &last {
            rows.push(vec![
                state_word(l, s(r, "state")),
                kind_word(l, s(r, "kind")),
                s(r, "branch").into(),
                commit_cell(r),
                s(r, "$createdAt").chars().take(16).collect::<String>().replace('T', " "),
                self.detail(r),
            ]);
        }
        for line in table(&rows) {
            writeln!(out, "  {line}")?;
        }
        Ok(())
    }

    fn not_found(&self) -> Problem {
        Problem::new(
            exit::RUNTIME,
            if self.res.function { "function_not_found" } else { "site_not_found" },
            self.tr(
                &format!("{} no existe en este proyecto", self.res.label(self.l)),
                &format!("{} does not exist in this project", self.res.label(self.l)),
            ),
        )
    }

    /// The link's runs, newest first.
    fn runs(&self) -> Result<Vec<Value>, Problem> {
        self.runs_raw().map_err(|e| self.runs_failed(&e))
    }

    fn runs_raw(&self) -> Result<Vec<Value>, ApiError> {
        let v = self.api.get_query(&format!("{}/vcs/runs", self.res.path), &[])?;
        Ok(v.get("runs").and_then(Value::as_array).cloned().unwrap_or_default())
    }

    fn runs_failed(&self, e: &ApiError) -> Problem {
        self.engine(&self.tr("leyendo los despliegues desde GitHub", "reading the deployments from GitHub"), e)
    }

    /// A run's DETAIL: its address once ready, else why it stopped.
    fn detail(&self, r: &Value) -> String {
        match s(r, "state") {
            "ready" => hosting::with_engine_port(s(r, "previewUrl"), self.api.endpoint()),
            _ => self.reason(r).unwrap_or_default(),
        }
    }

    /// Why a run stopped, in words; `None` without a reason.
    fn reason(&self, r: &Value) -> Option<String> {
        let reason = r.get("reason").and_then(Value::as_str).filter(|x| !x.is_empty())?;
        Some(match reason {
            "fork" => {
                self.tr("los pull requests de forks nunca se construyen", "pull requests from forks are never built")
            }
            "superseded" => {
                self.tr("un commit más nuevo de la rama tomó su lugar", "a newer commit of the branch took its place")
            }
            "rate_limited" => self.tr(
                "demasiados despliegues desde GitHub en esta hora; vuelve a intentarlo más tarde",
                "too many deployments from GitHub this hour; try again later",
            ),
            "disconnected" => self.tr("el repositorio se desconectó", "the repository was disconnected"),
            "branch_missing" => {
                self.tr("la rama no existe en el repositorio", "the branch does not exist in the repository")
            }
            "pr_closed" => self.tr("el pull request se cerró", "the pull request was closed"),
            // The engine's give-ups (final review, pipeline I2 / clients M5).
            "attempts_exhausted" => self.tr(
                "falló varias veces seguidas; zarpa github deploy lo intenta de nuevo",
                "it failed several times in a row; zarpa github deploy tries again",
            ),
            "github_unavailable" => self.tr(
                "GitHub no respondió durante un día; zarpa github deploy lo publica",
                "GitHub did not answer for a day; zarpa github deploy publishes it",
            ),
            other => match reason_fix(other) {
                Some((es, en)) => self.tr(es, en),
                None => term::line(other),
            },
        })
    }

    fn disconnect(&self, out: &mut dyn Write) -> Result<(), StepError> {
        let what = self.tr("desenlazando el repositorio", "unlinking the repository");
        let label = self.res.label(self.l);
        let linked = self.res.agree(self.l, "enlazado");
        let answer = match self.api.delete_answer(&format!("{}/vcs", self.res.path)) {
            Ok(a) => Some(a),
            Err(e) if e.status == 404 && e.kind == "general_route_not_found" => None,
            Err(e) => return Err(self.engine(&what, &e).into()),
        };
        let approval = answer.clone().flatten().as_ref().and_then(crate::vars::approval_of).filter(|a| !a.is_empty());
        // `None`: there was no link to remove.
        let removed = answer.is_some() && approval.is_none();
        if self.args.json {
            let j = match &approval {
                Some(a) => json!({"disconnected": false, "approvalId": a}),
                None => json!({"disconnected": removed}),
            };
            writeln!(out, "{j}")?;
            return Ok(());
        }
        let line = match (approval, removed) {
            (Some(a), _) => self.tr(
                &format!(
                    "Esperando la aprobación de un dueño o admin en la consola (aprobación {}); hasta entonces sigue {}.",
                    term::line(&a),
                    self.res.agree(self.l, "enlazado")
                ),
                &format!(
                    "Waiting for an owner or admin to approve it in the console (approval {}); it stays linked until then.",
                    term::line(&a)
                ),
            ),
            (None, true) => cap(&self.tr(
                &format!("{label} ya no está {linked} a GitHub; lo publicado sigue en línea."),
                &format!("{label} is no longer linked to GitHub; what is published stays online."),
            )),
            (None, false) => cap(&self.tr(
                &format!("{label} no estaba {linked} a un repositorio; no hay nada que desenlazar."),
                &format!("{label} was not linked to a repository; nothing to unlink."),
            )),
        };
        writeln!(out, "{line}")?;
        Ok(())
    }

    fn deploy(&self, branch: Option<&str>, wait: bool, every: Wait, out: &mut dyn Write) -> Result<i32, Problem> {
        let io = |e: std::io::Error| Problem::from(super::runtime(e));
        let body = json!({"type": "branch", "reference": branch.unwrap_or(""), "activate": true});
        let what = self.tr("desplegando desde GitHub", "deploying from GitHub");
        let first = self
            .api
            .call(Method::POST, &format!("{}/deployments/vcs", self.res.path), &body)
            .map_err(|e| self.engine(&what, &e))?;
        let id = s(&first, "$id").to_string();
        if !wait {
            if self.args.json {
                writeln!(out, "{first}").map_err(io)?;
            } else {
                writeln!(
                    out,
                    "{}",
                    self.tr(
                        &format!(
                            "En cola: despliegue {} de la rama {}; zarpa github status muestra cómo va.",
                            term::line(&id),
                            term::line(or(s(&first, "branch"), branch.unwrap_or("")))
                        ),
                        &format!(
                            "Queued: run {} of branch {}; zarpa github status shows how it goes.",
                            term::line(&id),
                            term::line(or(s(&first, "branch"), branch.unwrap_or("")))
                        ),
                    )
                )
                .map_err(io)?;
            }
            return Ok(exit::OK);
        }
        let started = Instant::now();
        let mut run = first;
        let mut shown = String::new();
        let mut failures = 0u32;
        loop {
            let state = s(&run, "state").to_string();
            if state != shown && !self.args.json {
                let commit = match s(&run, "commitHash") {
                    "" => String::new(),
                    h => format!(" ({})", term::line(&h.chars().take(7).collect::<String>())),
                };
                writeln!(
                    out,
                    "{}: {}{commit}",
                    self.tr("Despliegue desde GitHub", "Deployment from GitHub"),
                    state_word(self.l, &state)
                )
                .map_err(io)?;
                shown = state.clone();
            }
            if matches!(state.as_str(), "ready" | "failed" | "canceled" | "skipped") {
                break;
            }
            if started.elapsed() >= every.timeout {
                return Err(Problem::new(
                    exit::RUNTIME,
                    "github_deploy_timeout",
                    self.tr(
                        &format!(
                            "sigue {} tras {} s; el despliegue continúa en Zarpa (zarpa github status muestra cómo va)",
                            state_word(self.l, &state),
                            every.timeout.as_secs()
                        ),
                        &format!(
                            "still {} after {} s; the deployment goes on in Zarpa (zarpa github status shows how it goes)",
                            term::line(&state),
                            every.timeout.as_secs()
                        ),
                    ),
                ));
            }
            // A failed poll is retried a few times, waiting longer each
            // time: the deployment goes on in the engine meanwhile.
            std::thread::sleep(every.interval * 2u32.pow(failures));
            let list = match self.runs_raw() {
                Ok(list) => {
                    failures = 0;
                    list
                }
                Err(e) if transient(&e) && failures < WAIT_RETRIES => {
                    failures += 1;
                    continue;
                }
                Err(e) => return Err(self.runs_failed(&e)),
            };
            run = list.into_iter().find(|r| s(r, "$id") == id).ok_or_else(|| {
                Problem::new(
                    exit::RUNTIME,
                    "github_run_missing",
                    self.tr(
                        &format!("el despliegue {} ya no aparece (zarpa github status)", term::line(&id)),
                        &format!("run {} is gone (zarpa github status)", term::line(&id)),
                    ),
                )
            })?;
        }
        if s(&run, "state") == "ready" {
            return self.ready(&run, out).map(|()| exit::OK).map_err(io);
        }
        Err(self.ended(run))
    }

    /// A ready run: its commit and addresses.
    fn ready(&self, run: &Value, out: &mut dyn Write) -> std::io::Result<()> {
        if self.args.json {
            return writeln!(out, "{run}");
        }
        let ep = self.api.endpoint();
        let live = self.api.get_opt(&self.res.path).ok().flatten().map(|v| {
            if self.res.function {
                hosting::function_url(ep, self.api.project_id(), &self.res.id, &v)
            } else {
                hosting::with_engine_port(s(&v, "url"), ep)
            }
        });
        let message = s(run, "commitMessage").lines().next().unwrap_or("").to_string();
        writeln!(
            out,
            "{}",
            cap(&self.tr(
                &format!(
                    "{} {}: {}",
                    self.res.label(self.l),
                    self.res.agree(self.l, "publicado"),
                    term::line(&message)
                ),
                &format!("{} published: {}", self.res.label(self.l), term::line(&message)),
            ))
        )?;
        if let Some(url) = live.filter(|u| !u.is_empty()) {
            writeln!(out, "  url: {}", term::line(&url))?;
        }
        let preview = hosting::with_engine_port(s(run, "previewUrl"), ep);
        if !preview.is_empty() {
            writeln!(out, "  {}: {}", self.tr("vista previa", "preview"), term::line(&preview))?;
        }
        Ok(())
    }

    /// A run that ended without publishing: why, the engine's fix and the
    /// tail of the build log.
    fn ended(&self, run: Value) -> Problem {
        let label = self.res.label(self.l);
        let state = state_word(self.l, s(&run, "state"));
        let why = self.reason(&run).map(|r| format!(": {r}")).unwrap_or_default();
        let mut message = self.tr(
            &format!("el despliegue de {label} desde GitHub no se publicó (estado: {state}){why}"),
            &format!("the GitHub deployment of {label} was not published (state: {state}){why}"),
        );
        let mut fix = None;
        let dep = s(&run, "deploymentId");
        if !dep.is_empty()
            && let Ok(seg_dep) = seg(dep)
            && let Ok(Some(d)) = self.api.get_opt(&format!("{}/deployments/{seg_dep}", self.res.path))
        {
            let origin = url::Url::parse(self.api.endpoint().base()).map(|u| u.origin().ascii_serialization());
            fix = d
                .get("fix")
                .filter(|f| f.is_object())
                .and_then(|f| sanitize_fix(f, &origin.into_iter().collect::<Vec<_>>()));
            let tail = hosting::log_tail(s(&d, "buildLogs"), hosting::LOG_TAIL_LINES);
            if !tail.is_empty() {
                message.push_str(&self.tr("; últimas líneas del registro:\n", "; last lines of its log:\n"));
                message.push_str(&tail);
            }
        }
        if fix.is_none()
            && let Some(f) = run.get("reason").and_then(Value::as_str).and_then(github_fix)
        {
            fix = Some(fix_json(f, self.l, None));
        }
        let mut p = Problem::new(exit::RUNTIME, "github_deploy_failed", message);
        if let Some(f) = fix {
            p = p.fixed_by(f);
        }
        p.run = Some(Box::new(run));
        p
    }
}

/// A failure worth polling again: the network, a gateway or the engine
/// itself (`5xx`), or a rate limit the client already waited on.
fn transient(e: &ApiError) -> bool {
    (e.status == 0 && e.kind == "network_error") || e.status == 429 || e.status >= 500
}

fn or<'a>(v: &'a str, fallback: &'a str) -> &'a str {
    if v.is_empty() { fallback } else { v }
}

/// `abc1234 First line of the message` (40 characters at most).
fn commit_cell(r: &Value) -> String {
    let sha: String = s(r, "commitHash").chars().take(7).collect();
    let msg = s(r, "commitMessage").lines().next().unwrap_or("");
    let mut text = format!("{sha} {msg}").trim().to_string();
    if text.chars().count() > 40 {
        text = format!("{}…", text.chars().take(39).collect::<String>());
    }
    text
}

/// Rows as aligned columns (two spaces apart); every cell escaped.
fn table(rows: &[Vec<String>]) -> Vec<String> {
    let cells: Vec<Vec<String>> = rows.iter().map(|r| r.iter().map(|c| term::line(c)).collect()).collect();
    let cols = cells.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<usize> = (0..cols)
        .map(|i| cells.iter().filter_map(|r| r.get(i)).map(|c| c.chars().count()).max().unwrap_or(0))
        .collect();
    cells
        .iter()
        .map(|r| {
            let line: Vec<String> = r.iter().enumerate().map(|(i, c)| format!("{c:<w$}", w = widths[i])).collect();
            line.join("  ").trim_end().to_string()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roots_are_cleaned_and_joined() {
        assert_eq!(clean_root("./site/"), "site");
        assert_eq!(clean_root("."), "");
        assert_eq!(clean_root("apps\\web"), "apps/web");
        assert_eq!(join_root("packages", "web"), "packages/web");
        assert_eq!(join_root("", "./"), "");
        assert_eq!(join_root("apps/web", ""), "apps/web");
    }

    #[test]
    fn roots_outside_the_repository_are_refused() {
        for bad in ["..", "../x", "a/../../x", "/srv", "\\srv", "C:\\x", "c:x"] {
            assert_eq!(checked_root(bad), None, "{bad}");
        }
        assert_eq!(checked_root("./apps/web/").as_deref(), Some("apps/web"));
        assert_eq!(checked_root("..apps").as_deref(), Some("..apps"));
    }

    #[test]
    fn a_manifest_root_outside_the_repository_names_zarpa_json() {
        let args = GithubArgs {
            action: GithubAction::Connect {
                repo: Some("acme/web".into()),
                branch: None,
                root: None,
                previews: true,
                silent: false,
            },
            target: GithubTarget::Site(None),
            dir: std::env::temp_dir(),
            project: None,
            endpoint: None,
            json: false,
        };
        let res = Resource {
            function: false,
            id: "web".into(),
            path: "/sites/web".into(),
            manifest_root: Some("C:\\x".into()),
        };
        let p = plan(&args, &res, Locale::En).err().expect("refused");
        assert_eq!(p.code, exit::USAGE);
        assert!(p.message.contains("site.root") && p.message.contains("zarpa.json"), "{}", p.message);
        assert!(!p.message.contains("--root"), "{}", p.message);
    }

    #[test]
    fn repo_flag_takes_names_and_addresses() {
        assert_eq!(repo_flag("acme/web").as_deref(), Some("acme/web"));
        assert_eq!(repo_flag("https://github.com/acme/web.git").as_deref(), Some("acme/web"));
        assert_eq!(repo_flag("git@github.com:acme/web.git").as_deref(), Some("acme/web"));
        assert_eq!(repo_flag("acme"), None);
        assert_eq!(repo_flag("https://gitlab.com/acme/web"), None);
    }

    #[test]
    fn console_settings_address() {
        let api = crate::endpoint::Endpoint::parse("https://api.zarpa.run").unwrap();
        assert_eq!(settings_url(&api, None, "o1"), "https://zarpa.sh/console/o1/settings");
        let own = crate::endpoint::Endpoint::parse("https://api.example.com").unwrap();
        assert_eq!(settings_url(&own, None, "o1"), "https://example.com/console/o1/settings");
        assert_eq!(
            settings_url(&api, Some("https://console.example.com/console/"), "o1"),
            "https://console.example.com/console/o1/settings"
        );
        let local = crate::endpoint::Endpoint::parse("http://127.0.0.1:8796").unwrap();
        assert_eq!(settings_url(&local, None, "o 1"), "http://127.0.0.1:8796/console/o%201/settings");
    }
}
