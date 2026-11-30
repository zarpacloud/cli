//! The engine address the CLI talks to.
//!
//! The agent token and project keys travel in request headers, so the CLI
//! only speaks plain `http://` to the machine it runs on (`localhost`,
//! `127.0.0.0/8`, `::1`). Every other host needs `https://`, and the check
//! runs before any request is built.
use std::fmt;
use url::{Host, Position, Url};

/// The hosted engine.
pub const DEFAULT_ENDPOINT: &str = "https://api.zarpa.run";

/// A checked engine base URL: `scheme://host[:port][/prefix]`, without a
/// trailing `/` or `/v1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    base: String,
    loopback: bool,
}

impl Endpoint {
    /// Parses and normalizes an endpoint. Accepts the forms people paste
    /// (`https://host`, `https://host/`, `https://host/v1`, `.../v1/`).
    pub fn parse(raw: &str) -> Result<Endpoint, String> {
        let raw = raw.trim();
        let url = Url::parse(raw).map_err(|e| format!("invalid endpoint \"{raw}\": {e}"))?;
        let loopback = match url.host() {
            Some(Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            None => return Err(format!("invalid endpoint \"{raw}\": it has no host")),
        };
        match url.scheme() {
            "https" => {}
            "http" if loopback => {}
            "http" => {
                return Err(format!(
                    "refusing plain http:// to {}: the token would travel in cleartext; use https:// \
                     (http:// is only allowed for localhost, 127.0.0.0/8 and ::1)",
                    url.host_str().unwrap_or_default()
                ));
            }
            other => return Err(format!("invalid endpoint \"{raw}\": scheme {other} is not http or https")),
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err("the endpoint must not contain a user name or password".into());
        }
        if url.query().is_some() || url.fragment().is_some() {
            return Err(format!("invalid endpoint \"{raw}\": remove the query or fragment"));
        }
        let mut path = url.path().trim_end_matches('/');
        if let Some(p) = path.strip_suffix("/v1") {
            path = p.trim_end_matches('/');
        }
        Ok(Endpoint { base: format!("{}{path}", &url[..Position::BeforePath]), loopback })
    }

    /// `scheme://host[:port][/prefix]`.
    pub fn base(&self) -> &str {
        &self.base
    }

    /// `<base>/v1`, the Appwrite-compatible API root.
    pub fn v1(&self) -> String {
        format!("{}/v1", self.base)
    }

    /// A console route: `path` starts with `/` (`/me`, `/projects/x/doctor`).
    pub fn console(&self, path: &str) -> String {
        format!("{}/v1/zarpa/console{path}", self.base)
    }

    /// The public capabilities route.
    pub fn capabilities(&self) -> String {
        format!("{}/v1/zarpa/capabilities", self.base)
    }

    /// Whether the host is this machine (the only case plain http is allowed).
    pub fn is_loopback(&self) -> bool {
        self.loopback
    }
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.base)
    }
}

/// Percent-encodes one path segment (ids come from users and manifests).
/// Empty, `.` and `..` segments are refused: URL parsers resolve them, so
/// they would address another route.
pub fn segment(s: &str) -> Result<String, String> {
    if s.is_empty() || s == "." || s == ".." {
        return Err(format!("\"{s}\" is not a valid id"));
    }
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        // RFC 3986 unreserved characters pass; `%` itself is encoded, so a
        // literal `%2e%2e` id cannot turn into a dot segment either.
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    Ok(out)
}
