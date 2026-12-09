//! The device-code login (RFC 8628) against the engine's console routes:
//!
//! 1. `POST /v1/zarpa/console/device/code {client, clientVersion,
//!    clientHost, scopes, projectIds, days, intent, newProject?, folder?}`
//!    (the engine asks for `read, write, doctor, deploy` when `scopes` is
//!    left out; the CLI always sends them): `{device_code, user_code,
//!    verification_uri, verification_uri_complete, expires_in, interval}`.
//! 2. The person opens the verification page, checks that the code there is
//!    the one in their terminal, and approves (or lowers, or denies) the
//!    grant in the console.
//! 3. The CLI polls `POST /v1/zarpa/console/device/token {device_code}`
//!    every `interval` seconds: `400 device_authorization_pending` (wait),
//!    `400 device_slow_down` (wait 5 s longer from now on), `400
//!    device_code_expired` (also for an unknown code), `403
//!    device_access_denied`, or, once, the token `{token, tokenId,
//!    expiresAt, org: {id, name}, scopes, projectIds, project}` (`project`
//!    is `{id, endpoint}` for a one-project token, else `null`).
//!
//! The `device_code` is what the token is fetched with, so it is kept as a
//! [`Secret`] and never printed; the `user_code` is meant to be seen.
use super::{Meta, StoreKind};
use crate::endpoint::Endpoint;
use crate::http::{self, ApiError, Http, Secret};
use crate::term;
use serde_json::{Value, json};
use std::io::Write;
use std::time::Duration;

/// Client name the engine shows on the approval page.
pub const CLIENT: &str = "zarpa-cli";
/// Days a token lives when not asked otherwise (the console's default).
pub const DEFAULT_DAYS: u32 = 30;
/// Longest life of an agent token, in days.
pub const MAX_DAYS: u32 = 90;
/// Scopes an agent token may hold. `destructive` never: those operations
/// always wait for a person's approval.
pub const SCOPES: [&str; 4] = ["read", "write", "doctor", "deploy"];
/// Extra wait after `slow_down` (RFC 8628 §3.5).
pub const SLOW_DOWN_STEP: Duration = Duration::from_secs(5);
/// Poll interval when the engine names none (RFC 8628 §3.2).
pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(5);

/// Why the login is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intent {
    /// `zarpa login`.
    Login,
    /// `zarpa link`: the console offers this folder's project, or a new one.
    Link,
}

/// What the CLI asks the person to grant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub scopes: Vec<String>,
    /// The projects the token may reach. Empty: the person picks them on
    /// the approval page (it never preselects every project; only a person
    /// can tick "All projects" there).
    pub project_ids: Vec<String>,
    /// `link --new <name>`: a project the approval creates.
    pub new_project: Option<String>,
    pub days: u32,
    pub intent: Intent,
    /// The folder's name, shown on the approval page (display only).
    pub folder: Option<String>,
}

impl Default for Request {
    fn default() -> Request {
        Request {
            scopes: SCOPES.iter().map(|s| s.to_string()).collect(),
            project_ids: Vec::new(),
            new_project: None,
            days: DEFAULT_DAYS,
            intent: Intent::Login,
            folder: None,
        }
    }
}

impl Request {
    /// Checks scopes and days before anything is sent.
    pub fn check(&self) -> Result<(), String> {
        if self.scopes.is_empty() {
            return Err(format!("ask for at least one scope ({})", SCOPES.join(", ")));
        }
        for s in &self.scopes {
            if s == "destructive" {
                return Err("an agent token never holds destructive: those operations always wait for a person's \
                            approval in the console"
                    .into());
            }
            if !SCOPES.contains(&s.as_str()) {
                return Err(format!("unknown scope {}; use {}", term::line(s), SCOPES.join(", ")));
            }
        }
        if !(1..=MAX_DAYS).contains(&self.days) {
            return Err(format!("--days must be between 1 and {MAX_DAYS}"));
        }
        Ok(())
    }

    /// The `POST /device/code` body.
    pub fn body(&self, host: &str) -> Value {
        let mut b = json!({
            "client": CLIENT,
            "clientVersion": env!("CARGO_PKG_VERSION"),
            "clientHost": host,
            "scopes": self.scopes,
            "projectIds": self.project_ids,
            "days": self.days,
            "intent": match self.intent { Intent::Login => "login", Intent::Link => "link" },
        });
        if let Some(name) = &self.new_project {
            b["newProject"] = json!({ "name": name });
        }
        if let Some(f) = &self.folder {
            b["folder"] = json!(f);
        }
        b
    }
}

/// The engine's answer to the start of a login.
#[derive(Debug, Clone)]
pub struct Started {
    pub device_code: Secret,
    pub user_code: String,
    pub verification_uri: String,
    pub verification_uri_complete: Option<String>,
    pub expires_in: Duration,
    pub interval: Duration,
}

/// The token a login got, and its details.
#[derive(Debug, Clone)]
pub struct Granted {
    pub token: Secret,
    pub meta: Meta,
    /// The one project of a one-project token (a new project created by
    /// the approval included).
    pub project: Option<String>,
}

/// How a login ended without a token.
#[derive(Debug)]
pub enum LoginError {
    /// The code expired before anyone approved it.
    Expired,
    /// The person denied it.
    Denied,
    Api(ApiError),
}

impl std::fmt::Display for LoginError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoginError::Expired => f.write_str("the login code expired before it was approved"),
            LoginError::Denied => f.write_str("the login was denied in the console"),
            LoginError::Api(e) => write!(f, "{e}"),
        }
    }
}

/// Where a login writes and how it waits (tests pass a sleep that returns
/// at once).
pub struct Io<'a> {
    pub out: &'a mut dyn Write,
    pub err: &'a mut dyn Write,
    /// `--json`: one JSON line on `out` with the address and code, first.
    pub json: bool,
    pub sleep: &'a mut dyn FnMut(Duration),
}

/// A short label of this machine for the approval page: its host name,
/// letters, digits, `.`, `-` and `_` only, at most 64 characters.
pub fn host_label() -> String {
    let raw = hostname().unwrap_or_default();
    let clean: String =
        raw.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')).take(64).collect();
    if clean.is_empty() { "unknown".into() } else { clean }
}

#[cfg(unix)]
fn hostname() -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: the buffer is valid for its length; gethostname writes at
    // most that many bytes.
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
    if rc != 0 {
        return None;
    }
    let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
    String::from_utf8(buf[..end].to_vec()).ok()
}

#[cfg(not(unix))]
fn hostname() -> Option<String> {
    std::env::var("COMPUTERNAME").ok()
}

/// `POST /device/code`.
pub fn start(http: &Http, endpoint: &Endpoint, req: &Request, host: &str) -> Result<Started, ApiError> {
    let rb = http.client().post(endpoint.console("/device/code")).json(&req.body(host));
    let v = match http.send(rb) {
        Ok(resp) => http::json(resp)?,
        Err(e) if e.kind == "general_service_disabled" || e.status == 404 => {
            return Err(ApiError {
                message: format!(
                    "this engine does not offer browser login ({}); create an agent token in the console and set ZARPA_TOKEN",
                    e.message
                ),
                ..e
            });
        }
        Err(e) => return Err(e),
    };
    let secs = |k: &str| v.get(k).and_then(Value::as_u64);
    let user_code = http::str_field(&v, "/user_code")?;
    let verification_uri = http::str_field(&v, "/verification_uri")?;
    Ok(Started {
        device_code: Secret::new(http::str_field(&v, "/device_code")?),
        user_code,
        verification_uri,
        verification_uri_complete: v.get("verification_uri_complete").and_then(Value::as_str).map(str::to_string),
        expires_in: Duration::from_secs(secs("expires_in").unwrap_or(600)),
        interval: secs("interval").map_or(DEFAULT_INTERVAL, Duration::from_secs),
    })
}

/// Zarpa's own split: the engine's API lives on `zarpa.run` (`api.zarpa.run`)
/// while its website and console live on `zarpa.sh` (`zarpa.sh/console`).
/// A fixed pair, so a hostile engine elsewhere gains nothing from it.
const ZARPA_API_DOMAIN: &str = "zarpa.run";
const ZARPA_CONSOLE_DOMAIN: &str = "zarpa.sh";

/// The registrable domain of the console that belongs to an engine on
/// `engine_domain`: `zarpa.sh` for Zarpa's own API on `zarpa.run`, the same
/// domain for any other engine (self-hosted consoles sit next to their API).
pub fn console_domain(engine_domain: &str) -> &str {
    if engine_domain == ZARPA_API_DOMAIN { ZARPA_CONSOLE_DOMAIN } else { engine_domain }
}

/// The registrable part of a host, as the last two labels (`zarpa.run`
/// for `api.zarpa.run`); an IP address is itself.
pub fn registrable(host: &str) -> String {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    if h.parse::<std::net::IpAddr>().is_ok() || h.starts_with('[') {
        return h;
    }
    let labels: Vec<&str> = h.split('.').collect();
    labels[labels.len().saturating_sub(2)..].join(".")
}

/// Checks the approval addresses the engine sent before they are printed
/// or opened: https (plain http only for an engine on this machine), the
/// same registrable domain as the engine or its console ([`console_domain`]:
/// the console of this engine, not a page elsewhere), and `verification_uri_complete` on the same origin as
/// `verification_uri`. A hostile engine could otherwise relay a real code of
/// someone else's login and have the person approve it.
pub fn check_verification(endpoint: &Endpoint, uri: &str, complete: Option<&str>) -> Result<(), String> {
    let u = url::Url::parse(uri).map_err(|_| "the engine sent an approval address that is not a URL".to_string())?;
    let host = u.host_str().unwrap_or("");
    let engine = url::Url::parse(endpoint.base()).ok();
    let engine_host = engine.as_ref().and_then(|e| e.host_str()).unwrap_or("");
    if !endpoint.is_loopback() {
        if u.scheme() != "https" {
            return Err(format!("the approval address on {} is not https; refusing it", crate::term::line(host)));
        }
        let (approval, engine_domain) = (registrable(host), registrable(engine_host));
        if approval != engine_domain && approval != console_domain(&engine_domain) {
            return Err(format!(
                "the approval address on {} is not on the domain of the engine {} you log in to; refusing it \
                 (only approve logins on your engine's own console)",
                crate::term::line(host),
                endpoint
            ));
        }
    } else if !matches!(u.scheme(), "http" | "https") {
        return Err(format!("the approval address {} is not http(s)", crate::term::line(uri)));
    }
    if let Some(c) = complete {
        let cu = url::Url::parse(c).map_err(|_| "the engine sent an approval address that is not a URL".to_string())?;
        if cu.origin() != u.origin() {
            // Hosts only: a refused address is never shown in full.
            return Err(format!(
                "the two approval addresses the engine sent point to different sites ({} and {}); refusing them",
                crate::term::line(host),
                crate::term::line(cu.host_str().unwrap_or(""))
            ));
        }
    }
    Ok(())
}

/// One poll's outcome.
enum Poll {
    Pending,
    SlowDown,
    Done(Box<Granted>),
}

fn poll(http: &Http, endpoint: &Endpoint, device_code: &Secret) -> Result<Poll, LoginError> {
    let body = json!({ "device_code": device_code.expose() });
    let rb = http.client().post(endpoint.console("/device/token")).json(&body);
    match http.send(rb) {
        Ok(resp) => grant(http::json(resp).map_err(LoginError::Api)?).map(|g| Poll::Done(Box::new(g))),
        // The engine's error types, and RFC 8628's names for the same.
        Err(e) => match e.kind.as_str() {
            "device_authorization_pending" | "authorization_pending" => Ok(Poll::Pending),
            "device_slow_down" | "slow_down" => Ok(Poll::SlowDown),
            // Rate limited even after the client's Retry-After waits: back
            // off like slow_down instead of giving up.
            _ if e.status == 429 => Ok(Poll::SlowDown),
            "device_code_expired" | "expired_token" => Err(LoginError::Expired),
            "device_access_denied" | "access_denied" => Err(LoginError::Denied),
            _ => Err(LoginError::Api(e)),
        },
    }
}

/// Reads the token answer. The token is checked and wrapped at once; no
/// error here repeats it.
fn grant(v: Value) -> Result<Granted, LoginError> {
    let token = v
        .get("token")
        .and_then(Value::as_str)
        .and_then(|t| Secret::token(t).ok())
        .ok_or_else(|| LoginError::Api(ApiError::unexpected("the engine's answer holds no agent token")))?;
    let field = |p: &str| http::str_field(&v, p).map_err(LoginError::Api);
    let meta = Meta {
        org_id: field("/org/id")?,
        org_name: v.pointer("/org/name").and_then(Value::as_str).map(str::to_string),
        token_id: field("/tokenId")?,
        expires_at: field("/expiresAt")?,
        scopes: super::strings(&v, "scopes"),
        project_ids: super::strings(&v, "projectIds"),
        store: StoreKind::File,
    };
    let project = v.pointer("/project/id").and_then(Value::as_str).map(str::to_string);
    Ok(Granted { token, meta, project })
}

/// Runs the whole login: start, tell the person where to approve (and open
/// the browser when asked), then poll until approved, denied or expired.
/// The token is returned, never printed.
pub fn login(
    http: &Http,
    endpoint: &Endpoint,
    req: &Request,
    open_browser: bool,
    io: &mut Io<'_>,
) -> Result<Granted, LoginError> {
    let started = start(http, endpoint, req, &host_label()).map_err(LoginError::Api)?;
    check_verification(endpoint, &started.verification_uri, started.verification_uri_complete.as_deref())
        .map_err(|m| LoginError::Api(ApiError::local("verification_untrusted", m)))?;
    // Bounded waits whatever the engine says (an absurd interval or
    // lifetime would overflow or poll forever).
    let started = Started {
        interval: started.interval.clamp(Duration::from_secs(1), Duration::from_secs(60)),
        expires_in: started.expires_in.min(Duration::from_secs(30 * 60)),
        ..started
    };
    let page = started.verification_uri_complete.clone().unwrap_or_else(|| started.verification_uri.clone());
    // Engine strings reach the terminal escaped.
    let (code, uri) = (term::line(&started.user_code), term::line(&started.verification_uri));
    if io.json {
        let first = json!({
            "verificationUri": started.verification_uri,
            "verificationUriComplete": started.verification_uri_complete,
            "userCode": started.user_code,
            "expiresIn": started.expires_in.as_secs(),
        });
        let _ = writeln!(io.out, "{first}");
        let _ = io.out.flush();
    } else {
        let _ = writeln!(io.err, "To log in, open {uri}");
        let _ = writeln!(io.err, "and check that it shows this code: {code}");
        let _ = writeln!(io.err, "Approve it only if you started this login. Waiting for approval...");
    }
    let opened = open_browser
        && crate::commands::site::web_url(&page).is_some_and(|u| crate::commands::site::open_browser(&u).is_ok());
    if open_browser && !opened {
        let _ = writeln!(io.err, "(could not open a browser; open the address above yourself)");
    }
    let mut interval = started.interval.max(Duration::from_secs(1));
    let mut waited = Duration::ZERO;
    loop {
        if waited >= started.expires_in {
            return Err(LoginError::Expired);
        }
        (io.sleep)(interval);
        waited += interval;
        match poll(http, endpoint, &started.device_code)? {
            Poll::Pending => {}
            Poll::SlowDown => interval += SLOW_DOWN_STEP,
            Poll::Done(g) => return Ok(*g),
        }
    }
}
