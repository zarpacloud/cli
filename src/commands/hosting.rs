//! What `deploy --functions`, `deploy --site` and `zarpa site` share: the
//! deploy-scope check, packing a folder (scan first), waiting for a build,
//! and the engine errors worth a precise fix.
use super::{Failure, runtime, usage};
use crate::endpoint::Endpoint;
use crate::exit;
use crate::http::ApiError;
use crate::pack::{self, PackFile};
use crate::project::ProjectApi;
use crate::term;
use serde_json::Value;
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

/// How often and how long a deploy waits for a build.
#[derive(Debug, Clone, Copy)]
pub struct Wait {
    pub interval: Duration,
    pub timeout: Duration,
}

impl Default for Wait {
    /// Builds run at most 900 s once started; queueing comes on top.
    fn default() -> Wait {
        Wait { interval: Duration::from_secs(2), timeout: Duration::from_secs(20 * 60) }
    }
}

/// Build log lines printed when a build fails.
pub const LOG_TAIL_LINES: usize = 30;

/// Printed whenever the engine says the token may not deploy code.
pub const DEPLOY_SCOPE_FIX: &str = "an agent token deploys code (functions and sites) only with the \"deploy\" scope, \
     and only for a member who is a developer or above: create a token with the deploy scope in the Zarpa console \
     (Connect > Agents) and export it as ZARPA_TOKEN";

/// The engine error type of a key that lacks a scope.
const UNAUTHORIZED_SCOPE: &str = "general_unauthorized_scope";

/// Mints the session key and checks it holds `scope` (`functions.write` or
/// `sites.write`) before anything is packed or written. An engine that
/// does not list the scopes is trusted to refuse on its own.
pub(crate) fn require_scope(api: &ProjectApi, scope: &str) -> Result<(), Failure> {
    let scopes = api.session_scopes().map_err(runtime)?;
    if let Some(s) = scopes
        && !s.iter().any(|x| x == scope)
    {
        return Err(Failure(
            exit::USAGE,
            format!("this token's keys for the project lack {scope}: {DEPLOY_SCOPE_FIX}"),
        ));
    }
    Ok(())
}

/// An engine error during a deploy, with the deploy-scope fix when the
/// key lacked a scope.
pub(crate) fn engine(what: &str, e: &ApiError) -> Failure {
    if e.status == 401 && e.kind == UNAUTHORIZED_SCOPE {
        return Failure(
            exit::RUNTIME,
            format!(
                "{what}: {e}. Either the token lacks the deploy scope ({DEPLOY_SCOPE_FIX}), or the function holds \
                 scopes your role does not (ask an admin)"
            ),
        );
    }
    match e.fix_line() {
        Some(fix) => Failure(exit::RUNTIME, format!("{what}: {e}\n{fix}")),
        None => Failure(exit::RUNTIME, format!("{what}: {e}")),
    }
}

/// A packed folder: the archive and what went in.
pub(crate) struct Packed {
    pub archive: Vec<u8>,
    /// Paths inside the archive.
    pub paths: Vec<String>,
    pub bytes: u64,
    /// Secret files and folders left out.
    pub skipped: Vec<String>,
    /// Function folders (zarpa.json `functions[].path`) left out of a site
    /// served as uploaded: their code runs on the server, never as files.
    pub functions_out: Vec<String>,
    /// What the files weigh for traffic (sites served as uploaded).
    pub summary: Option<crate::localscan::BytesSummary>,
    /// The summary comes from the local build output, not the upload.
    pub summary_note: bool,
}

/// Reads `root` once ([`pack::collect`]), scans exactly those bytes for
/// keys and packs exactly those bytes. A key blocks the upload (exit 1)
/// before any request; the error names files and lines, never the key.
pub(crate) fn pack_folder(what: &str, root: &Path) -> Result<Packed, Failure> {
    let collected = pack::collect_report(root, pack::CODE_LIMITS).map_err(|m| usage(format!("{what}: {m}")))?;
    packed(what, root, collected)
}

/// [`pack_folder`] (or [`pack_public_folder`] when `public`) for site files
/// served as they are uploaded, with their traffic summary.
pub(crate) fn pack_served_folder(what: &str, root: &Path, public: bool) -> Result<Packed, Failure> {
    pack_served_folder_without(what, root, public, &[])
}

/// [`pack_served_folder`] without the folders in `functions` (paths
/// relative to `root`, as zarpa.json names them): a static site whose
/// folder also holds the functions must not publish their source.
pub(crate) fn pack_served_folder_without(
    what: &str,
    root: &Path,
    public: bool,
    functions: &[String],
) -> Result<Packed, Failure> {
    let mut collected = if public {
        pack::collect_public(root, pack::CODE_LIMITS)
    } else {
        pack::collect_report(root, pack::CODE_LIMITS)
    }
    .map_err(|m| usage(format!("{what}: {m}")))?;
    let prefixes: Vec<String> = functions
        .iter()
        .map(|f| f.trim_start_matches("./").trim_end_matches('/').to_string())
        .filter(|f| !f.is_empty() && f != ".")
        .collect();
    let mut functions_out = Vec::new();
    collected.files.retain(|f| match prefixes.iter().find(|p| f.path == **p || f.path.starts_with(&format!("{p}/"))) {
        Some(p) => {
            let shown = format!("{p}/");
            if !functions_out.contains(&shown) {
                functions_out.push(shown);
            }
            false
        }
        None => true,
    });
    let summary =
        crate::localscan::bytes_summary(collected.files.iter().map(|f| (f.path.as_str(), f.bytes.as_slice())));
    let mut p = packed(what, root, collected)?;
    p.summary = Some(summary);
    p.functions_out = functions_out;
    Ok(p)
}

fn packed(what: &str, root: &Path, collected: pack::Collected) -> Result<Packed, Failure> {
    let files: Vec<PackFile> = collected.files;
    if files.is_empty() {
        return Err(usage(format!("{what}: {} has no files to upload", root.display())));
    }
    let hits = pack::key_hits(&files);
    if !hits.is_empty() {
        let shown: Vec<&str> = hits.iter().take(5).map(String::as_str).collect();
        return Err(runtime(format!(
            "{what}: upload blocked: {} secret(s) in the files to upload ({}): Zarpa keys, tokens of other \
             services or private keys. Keep them in .env.local or a function variable, never in code or build \
             output, then deploy again",
            hits.len(),
            shown.join(", ")
        )));
    }
    let archive = pack::tar_gz(&files).map_err(runtime)?;
    if archive.len() > pack::MAX_ARCHIVE_BYTES {
        return Err(runtime(format!(
            "{what}: the archive is {} bytes; the engine takes at most {} (leave build output and dependencies out)",
            archive.len(),
            pack::MAX_ARCHIVE_BYTES
        )));
    }
    let bytes = files.iter().map(|f| f.bytes.len() as u64).sum();
    Ok(Packed {
        paths: files.into_iter().map(|f| f.path).collect(),
        bytes,
        archive,
        skipped: collected.skipped,
        functions_out: Vec::new(),
        summary: None,
        summary_note: false,
    })
}

/// Prints which secret files were left out of an upload (never their contents).
pub(crate) fn print_skipped(what: &str, packed: &Packed, out: &mut dyn Write) -> Result<(), Failure> {
    if !packed.functions_out.is_empty() {
        let shown: Vec<String> = packed.functions_out.iter().map(|p| term::line(p)).collect();
        writeln!(out, "{what}: left out function code (it runs on the server): {}", shown.join(", "))
            .map_err(runtime)?;
    }
    if packed.skipped.is_empty() {
        return Ok(());
    }
    let shown: Vec<String> = packed.skipped.iter().take(8).map(|p| term::line(p)).collect();
    let more = if packed.skipped.len() > 8 { format!(" and {} more", packed.skipped.len() - 8) } else { String::new() };
    writeln!(out, "{what}: left out secret files: {}{more}", shown.join(", ")).map_err(runtime)
}

/// A deployment status a build never leaves.
pub fn finished(status: &str) -> bool {
    matches!(status, "ready" | "failed" | "canceled")
}

/// A string field of an engine object (`""` when absent).
pub(crate) fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

/// Polls the deployment at `path` until its build finishes, printing each
/// new status. `first` is the answer of the upload.
pub(crate) fn wait_build(
    api: &ProjectApi,
    path: &str,
    first: Value,
    wait: Wait,
    what: &str,
    out: &mut dyn Write,
) -> Result<Value, Failure> {
    let started = Instant::now();
    let mut dep = first;
    let mut shown = String::new();
    loop {
        let status = s(&dep, "status").to_string();
        if status != shown {
            writeln!(out, "{what}: {}", term::line(&status)).map_err(runtime)?;
            shown = status.clone();
        }
        if finished(&status) {
            return Ok(dep);
        }
        if started.elapsed() >= wait.timeout {
            return Err(runtime(format!(
                "{what}: still {} after {} s; the build goes on in the engine (check it with zarpa site list or the console)",
                term::line(&status),
                wait.timeout.as_secs()
            )));
        }
        std::thread::sleep(wait.interval);
        dep = api
            .get_opt(path)
            .map_err(|e| engine(what, &e))?
            .ok_or_else(|| runtime(format!("{what}: the deployment is gone")))?;
    }
}

/// The last `n` lines of a build log, escaped for the terminal.
pub fn log_tail(logs: &str, n: usize) -> String {
    let lines: Vec<&str> = logs.lines().collect();
    let start = lines.len().saturating_sub(n);
    lines[start..].iter().map(|l| format!("  | {}", term::line(l))).collect::<Vec<_>>().join("\n")
}

/// A failed or canceled build: exit 1 with the log tail.
pub(crate) fn build_failed(what: &str, dep: &Value) -> Failure {
    let tail = log_tail(s(dep, "buildLogs"), LOG_TAIL_LINES);
    let tail = if tail.is_empty() { "  (no build log)".to_string() } else { tail };
    Failure(exit::RUNTIME, format!("{what}: build {}; last lines of its log:\n{tail}", term::line(s(dep, "status"))))
}

/// The function's public URL: its own host when the engine has one, else
/// the path route.
pub fn function_url(endpoint: &Endpoint, project: &str, id: &str, function: &Value) -> String {
    match s(function, "zarpaDomain") {
        "" => format!("{}/v1/zarpa/fn/{project}/{id}", endpoint.base()),
        host => {
            let scheme = if endpoint.base().starts_with("http://") { "http" } else { "https" };
            with_engine_port(&format!("{scheme}://{host}/"), endpoint)
        }
    }
}

/// A host address the engine gave (a site or function host) with the
/// engine's own port. A dev engine serves those hosts on its port (for
/// example `http://web-x.sites.localhost:8796`) but names them without
/// one. Only an `http(s)` address with no port of its own and the
/// endpoint's scheme gets it; anything else is returned as given.
pub fn with_engine_port(raw: &str, endpoint: &Endpoint) -> String {
    let (Ok(mut u), Ok(e)) = (url::Url::parse(raw), url::Url::parse(endpoint.base())) else {
        return raw.to_string();
    };
    // `port()` is `None` for a scheme's default port.
    match e.port() {
        Some(p) if u.port().is_none() && u.scheme() == e.scheme() && u.set_port(Some(p)).is_ok() => {
            // `Url` writes a bare origin with a `/` path; an address given
            // without one stays without (`SITE_URL`, `ORIGIN` are origins).
            let mut with_port = u.to_string();
            if !raw.ends_with('/') && with_port.ends_with('/') {
                with_port.pop();
            }
            with_port
        }
        _ => raw.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::{pack_served_folder_without, with_engine_port};
    use crate::endpoint::Endpoint;

    #[test]
    fn a_static_site_never_publishes_its_function_folders() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("index.html"), "<h1>hi</h1>").unwrap();
        std::fs::create_dir_all(root.join("functions/hola")).unwrap();
        std::fs::write(root.join("functions/hola/index.js"), "export default () => {}").unwrap();
        std::fs::write(root.join("functions-guide.html"), "<p>not a function folder</p>").unwrap();
        let Ok(p) =
            pack_served_folder_without("site web", root, true, &["functions/hola".into(), "./elsewhere/".into()])
        else {
            panic!("packing failed");
        };
        assert_eq!(p.paths, vec!["functions-guide.html".to_string(), "index.html".to_string()]);
        assert_eq!(p.functions_out, vec!["functions/hola/".to_string()]);
    }

    #[test]
    fn engine_port_keeps_the_address_shape() {
        let dev = Endpoint::parse("http://localhost:8795").unwrap();
        assert_eq!(with_engine_port("http://x.sites.localhost", &dev), "http://x.sites.localhost:8795");
        assert_eq!(with_engine_port("http://x.sites.localhost/", &dev), "http://x.sites.localhost:8795/");
        assert_eq!(with_engine_port("http://x.sites.localhost/a/b", &dev), "http://x.sites.localhost:8795/a/b");
        // A host with its own port, another scheme, or a default-port engine: as given.
        assert_eq!(with_engine_port("http://x.sites.localhost:9999", &dev), "http://x.sites.localhost:9999");
        assert_eq!(with_engine_port("https://x.sites.test", &dev), "https://x.sites.test");
        let prod = Endpoint::parse("https://api.zarpa.test").unwrap();
        assert_eq!(with_engine_port("https://x.sites.test", &prod), "https://x.sites.test");
    }
}
