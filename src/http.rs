//! HTTP plumbing shared by the engine clients: secrets that never print,
//! the engine's error shape, and one blocking client that honors `429`.
use regex::Regex;
use reqwest::StatusCode;
use reqwest::blocking::{Client, RequestBuilder, Response};
use serde_json::Value;
use std::fmt;
use std::sync::LazyLock;
use std::time::Duration;

/// Attempts per request when the engine answers `429` with `Retry-After`.
pub const MAX_ATTEMPTS: u32 = 3;
/// Longest `Retry-After` honored between attempts.
pub const MAX_RETRY_AFTER: Duration = Duration::from_secs(10);
/// Wait before retrying a `429` that has no `Retry-After`.
pub const DEFAULT_RETRY_WAIT: Duration = Duration::from_secs(1);
/// Engine error type of the per-token runtime key limit: a `429`
/// that waiting never clears.
pub const AGENT_KEY_LIMIT: &str = "agent_key_limit_exceeded";
/// Whole-request timeout.
pub const TIMEOUT: Duration = Duration::from_secs(30);
/// `User-Agent` of every request.
pub const USER_AGENT: &str = concat!("zarpa-cli/", env!("CARGO_PKG_VERSION"));
/// Environment variable holding the agent token. The token is never a flag:
/// flags end up in shell history and process lists.
pub const TOKEN_ENV: &str = "ZARPA_TOKEN";

/// Agent token shape (`zat_` + 48 lowercase alphanumerics, as the engine mints them).
static TOKEN_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new("^zat_[a-z0-9]{48}$").expect("token regex"));

/// A token, key or password. `Debug` and `Display` print only its kind
/// (`zat_****`, `zk_****`, `****`), so it cannot leak through logs, error
/// chains or `{:?}` dumps; [`Secret::expose`] is the one way to read it.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Secret {
        Secret(value.into())
    }

    /// Reads and checks the agent token from `ZARPA_TOKEN`.
    pub fn token_from_env() -> anyhow::Result<Secret> {
        match std::env::var(TOKEN_ENV) {
            Ok(v) => Secret::token(&v),
            Err(_) => anyhow::bail!("{TOKEN_ENV} is not set; create an agent token in the Zarpa console and export it"),
        }
    }

    /// Checks an agent token's shape. The error never repeats the value.
    pub fn token(raw: &str) -> anyhow::Result<Secret> {
        let raw = raw.trim();
        if !TOKEN_RE.is_match(raw) {
            anyhow::bail!(
                "{TOKEN_ENV} is not an agent token (expected zat_ followed by 48 lowercase letters or digits)"
            );
        }
        Ok(Secret(raw.to_string()))
    }

    /// The raw value, for a request header or a file the user asked for.
    pub fn expose(&self) -> &str {
        &self.0
    }

    fn redacted(&self) -> &'static str {
        if self.0.starts_with("zat_") {
            "zat_****"
        } else if self.0.starts_with("zk_") {
            "zk_****"
        } else {
            "****"
        }
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.redacted())
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.redacted())
    }
}

/// An engine error (`{message, code, type, version}`), or a local one with
/// `status` 0 (network failure, unexpected answer, bad argument).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    pub status: u16,
    /// The engine's `type` (`collection_already_exists`, ...).
    pub kind: String,
    pub message: String,
    /// The engine's machine-readable fix (`{id, kind, summary, command?,
    /// file?, names?, url?, approvalId?, retryAfter?}`), when it sent one.
    pub fix: Option<Value>,
    /// The plan limit a `403 project_limit_exceeded` names (`{key, scope,
    /// unit, used, cap, reason, resetsAt?}`), when the engine sent one.
    pub limit: Option<Value>,
}

impl ApiError {
    pub fn local(kind: &str, message: impl Into<String>) -> ApiError {
        ApiError { status: 0, kind: kind.into(), message: message.into(), fix: None, limit: None }
    }

    /// The `Fix:` line for a person, from the engine's fix.
    pub fn fix_line(&self) -> Option<String> {
        let f = self.fix.as_ref()?;
        let summary = f.get("summary").and_then(Value::as_str).unwrap_or("");
        let detail = ["command", "url", "file"]
            .iter()
            .find_map(|k| f.get(*k).and_then(Value::as_str))
            .map(|d| format!(" ({d})"))
            .unwrap_or_default();
        let names = f
            .get("names")
            .and_then(Value::as_array)
            .map(|n| n.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))
            .filter(|n| !n.is_empty())
            .map(|n| format!(" [{n}]"))
            .unwrap_or_default();
        let id = f.get("id").and_then(Value::as_str).unwrap_or("fix");
        let text = if summary.is_empty() { id.to_string() } else { summary.to_string() };
        Some(crate::term::line(&format!("Fix: {text}{names}{detail}")))
    }

    pub(crate) fn network(e: &reqwest::Error) -> ApiError {
        let what = if e.is_timeout() { "timed out" } else { "failed" };
        // reqwest's message names the URL (no secrets: they travel in headers).
        ApiError::local("network_error", format!("request {what}: {e}"))
    }

    pub(crate) fn unexpected(message: impl Into<String>) -> ApiError {
        ApiError::local("unexpected_response", message)
    }

    /// Reads a non-success answer into the engine's error shape.
    pub(crate) fn from_response(resp: Response) -> ApiError {
        let url = resp.url().clone();
        let status = resp.status();
        let text = resp.text().unwrap_or_default();
        let body: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        let field = |k: &str| body.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
        let message = field("message").unwrap_or_else(|| {
            let snippet: String = text.chars().take(200).collect();
            if snippet.trim().is_empty() { status.canonical_reason().unwrap_or("error").to_string() } else { snippet }
        });
        let kind = field("type").unwrap_or_else(|| "unknown".into());
        let message = if kind == AGENT_KEY_LIMIT {
            format!(
                "this agent token already holds the maximum of 20 live runtime keys, and waiting will not free one: \
                 revoke old keys in the Zarpa console (the project's Keys page) or let them expire, then run again \
                 (engine: {message})"
            )
        } else {
            message
        };
        let fix = body.get("fix").and_then(|f| sanitize_fix(f, &fix_origins(&url)));
        let limit = body.get("limit").filter(|l| l.is_object()).cloned();
        ApiError { status: status.as_u16(), kind, message, fix, limit }
    }

    /// A `409 *_already_exists`: the resource is there from an earlier run.
    pub fn already_exists(&self) -> bool {
        self.status == 409 && self.kind.ends_with("_already_exists")
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.status == 0 {
            write!(f, "{} ({})", self.message, self.kind)
        } else {
            write!(f, "{} ({} {})", self.message, self.status, self.kind)
        }
    }
}

impl std::error::Error for ApiError {}

fn url_host(u: &reqwest::Url) -> Option<String> {
    u.host_str().map(|h| h.trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase())
}

/// `ZARPA_CONSOLE_URL`: the console the person trusts for fix links, when
/// it is not on the engine's own origin.
pub const CONSOLE_URL_ENV: &str = "ZARPA_CONSOLE_URL";

/// Origins a fix URL may point at: the engine that answered and the
/// console named in `ZARPA_CONSOLE_URL`.
fn fix_origins(answered: &reqwest::Url) -> Vec<String> {
    let mut out = vec![answered.origin().ascii_serialization()];
    if let Some(c) = std::env::var(CONSOLE_URL_ENV).ok().and_then(|c| reqwest::Url::parse(c.trim()).ok()) {
        out.push(c.origin().ascii_serialization());
    }
    out
}

/// Fix kinds the engine publishes.
const FIX_KINDS: [&str; 8] =
    ["run", "edit_file", "set_variable", "wait_approval", "console", "upgrade_plan", "retry_after", "relogin"];
static FIX_ID_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[a-z][a-z0-9_]{0,63}$").expect("fix id regex"));
/// A plain `zarpa` command: no shell syntax at all.
static FIX_COMMAND_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:(?:npx (?:-y )?)?zarpa|npx (?:-y )?@zarpa/cli)(?: [A-Za-z0-9_./:=,@+-]+)*$")
        .expect("fix command regex")
});
static FIX_FILE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_.@+-][A-Za-z0-9_./@+-]*$").expect("fix file regex"));
static FIX_NAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_.]{0,254}$").expect("fix name regex"));
static FIX_APPROVAL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._-]{1,64}$").expect("approval id regex"));

fn loopback(host: &str) -> bool {
    host == "localhost" || host.ends_with(".localhost") || host == "::1" || host.starts_with("127.")
}

/// A fix the engine sent, reduced to what is safe to show (a fix is data
/// from a server, and agents act on it):
/// - `id` snake_case, `kind` a published kind, `summary` text; else no fix;
/// - `url` only https (plain http only on this machine), no user info, and
///   an exact origin of `allowed` (the engine that answered, the console the
///   person named);
/// - `file` only a relative path inside the project (no `..`, no root, no
///   drive, no `~`);
/// - `command` only a plain `zarpa` / `npx @zarpa/cli` command, never shell syntax;
/// - `names` only variable or scope names; `approvalId` an id; `retryAfter`
///   at most a day.
///
/// Anything else is dropped (the fix keeps its summary).
pub fn sanitize_fix(fix: &Value, allowed: &[String]) -> Option<Value> {
    let f = fix.as_object()?;
    let text = |k: &str| f.get(k).and_then(Value::as_str);
    let id = text("id").filter(|s| FIX_ID_RE.is_match(s))?;
    let kind = text("kind").filter(|s| FIX_KINDS.contains(s))?;
    let summary: String = text("summary").filter(|s| !s.trim().is_empty())?.chars().take(500).collect();
    let mut out = serde_json::Map::new();
    out.insert("id".into(), Value::from(id));
    out.insert("kind".into(), Value::from(kind));
    out.insert("summary".into(), Value::from(summary));
    if let Some(c) = text("command").filter(|c| c.len() <= 200 && FIX_COMMAND_RE.is_match(c)) {
        out.insert("command".into(), Value::from(c));
    }
    if let Some(p) = text("file")
        .filter(|p| p.len() <= 255 && FIX_FILE_RE.is_match(p) && !p.split('/').any(|seg| seg == ".." || seg.is_empty()))
    {
        out.insert("file".into(), Value::from(p));
    }
    if let Some(u) = text("url").filter(|u| fix_url_ok(u, allowed)) {
        out.insert("url".into(), Value::from(u));
    }
    if let Some(names) = f.get("names").and_then(Value::as_array) {
        let ok: Vec<Value> = names
            .iter()
            .filter_map(Value::as_str)
            .filter(|n| FIX_NAME_RE.is_match(n))
            .take(50)
            .map(Value::from)
            .collect();
        if !ok.is_empty() {
            out.insert("names".into(), Value::Array(ok));
        }
    }
    if let Some(a) = text("approvalId").filter(|a| FIX_APPROVAL_RE.is_match(a)) {
        out.insert("approvalId".into(), Value::from(a));
    }
    if let Some(r) = f.get("retryAfter").and_then(Value::as_u64).filter(|r| *r <= 86_400) {
        out.insert("retryAfter".into(), Value::from(r));
    }
    Some(Value::Object(out))
}

fn fix_url_ok(raw: &str, allowed: &[String]) -> bool {
    let Ok(u) = reqwest::Url::parse(raw) else { return false };
    let Some(host) = url_host(&u) else { return false };
    if !u.username().is_empty() || u.password().is_some() || raw.len() > 2048 {
        return false;
    }
    let scheme_ok = match u.scheme() {
        "https" => true,
        "http" => loopback(&host),
        _ => false,
    };
    let origin = u.origin().ascii_serialization();
    scheme_ok && allowed.contains(&origin)
}

/// The blocking HTTP client every engine call goes through.
#[derive(Debug, Clone)]
pub struct Http {
    client: Client,
}

impl Default for Http {
    fn default() -> Self {
        Http::new()
    }
}

impl Http {
    pub fn new() -> Http {
        let client = Client::builder()
            .timeout(TIMEOUT)
            .user_agent(USER_AGENT)
            // Redirects are never followed: reqwest would forward custom
            // headers such as X-Appwrite-Key to wherever the answer points.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            // Only fails when the TLS backend cannot start: nothing to recover.
            .expect("HTTP client builds");
        Http { client }
    }

    pub fn client(&self) -> &Client {
        &self.client
    }

    /// Sends `rb`. A `429` is retried after `min(Retry-After, 10 s)` (1 s
    /// without the header), for at most [`MAX_ATTEMPTS`] attempts in all,
    /// unless it is `agent_key_limit_exceeded`: that limit never clears by
    /// waiting, so it is returned at once. Every other non-2xx answer is
    /// returned as an [`ApiError`].
    ///
    /// A `429` is retried for any method, POST included, because the engine
    /// only answers `429` before running the handler: the quota middleware
    /// rejects before routing, and the runtime key limit is checked before
    /// the insert (and never retried anyway). A retried create therefore never
    /// ran the first time. Network errors and timeouts are not retried: the
    /// request may have run.
    pub fn send(&self, rb: RequestBuilder) -> Result<Response, ApiError> {
        let mut next = rb;
        let mut attempt = 1;
        loop {
            // A body that cannot be cloned (a stream) gets a single attempt.
            let spare = if attempt < MAX_ATTEMPTS { next.try_clone() } else { None };
            let resp = next.send().map_err(|e| ApiError::network(&e))?;
            if resp.status().is_success() {
                return Ok(resp);
            }
            if resp.status() != StatusCode::TOO_MANY_REQUESTS {
                return Err(ApiError::from_response(resp));
            }
            let wait = retry_after(&resp);
            let err = ApiError::from_response(resp);
            match spare {
                Some(again) if err.kind != AGENT_KEY_LIMIT => {
                    std::thread::sleep(wait);
                    next = again;
                    attempt += 1;
                }
                _ => return Err(err),
            }
        }
    }
}

/// How long a `429` asks to wait: `Retry-After` seconds, capped; 1 s
/// without the header; the cap for the date form (never sent by the engine).
fn retry_after(resp: &Response) -> Duration {
    let Some(raw) = resp.headers().get(reqwest::header::RETRY_AFTER) else { return DEFAULT_RETRY_WAIT };
    let wait =
        raw.to_str().ok().and_then(|s| s.trim().parse::<u64>().ok()).map_or(MAX_RETRY_AFTER, Duration::from_secs);
    wait.min(MAX_RETRY_AFTER)
}

/// Reads a JSON answer.
pub(crate) fn json(resp: Response) -> Result<Value, ApiError> {
    let url = resp.url().path().to_string();
    resp.json::<Value>().map_err(|e| ApiError::unexpected(format!("{url} answered with invalid JSON: {e}")))
}

/// A string field of a JSON answer.
pub(crate) fn str_field(v: &Value, pointer: &str) -> Result<String, ApiError> {
    v.pointer(pointer)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| ApiError::unexpected(format!("the engine answer has no {pointer}")))
}
