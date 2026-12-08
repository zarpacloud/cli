//! What the engine offers (`GET /v1/zarpa/capabilities`), checked before a
//! template that needs more is deployed.
use crate::endpoint::Endpoint;
use crate::http::{self, ApiError, Http};
use serde_json::Value;
use std::collections::BTreeSet;
use std::io::Write;

/// What an engine without the capabilities route serves (F1 engines).
pub const FALLBACK: [&str; 3] = ["db", "auth", "storage"];
/// Printed when the engine does not report capabilities.
pub const FALLBACK_WARNING: &str = "server does not report capabilities; assuming db, auth, storage";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capabilities {
    /// `zarpa-<semver>`; `None` when the engine did not say.
    pub version: Option<String>,
    pub features: BTreeSet<String>,
}

impl Capabilities {
    /// The assumed set of an engine that predates the capabilities route.
    pub fn fallback() -> Capabilities {
        Capabilities { version: None, features: FALLBACK.iter().map(|s| (*s).to_string()).collect() }
    }

    /// Entries of `requires` this engine lacks, in `requires` order.
    pub fn missing(&self, requires: &[String]) -> Vec<String> {
        requires.iter().filter(|r| !self.features.contains(*r)).cloned().collect()
    }
}

/// Fetches the engine's capabilities; warns on stderr when it falls back.
pub fn fetch(endpoint: &Endpoint) -> Result<Capabilities, ApiError> {
    fetch_with_warnings(endpoint, &mut std::io::stderr().lock())
}

/// [`fetch`], writing the fallback warning to `warn`. `404` and `501` mean
/// the route does not exist yet; any other failure is an error.
pub fn fetch_with_warnings(endpoint: &Endpoint, warn: &mut dyn Write) -> Result<Capabilities, ApiError> {
    let http = Http::new();
    let rb = http.client().get(endpoint.capabilities()).header(reqwest::header::ACCEPT, "application/json");
    let body = match http.send(rb) {
        Ok(resp) => http::json(resp)?,
        Err(e) if e.status == 404 || e.status == 501 => {
            // A warning that cannot be written is not worth failing the command.
            let _ = writeln!(warn, "warning: {FALLBACK_WARNING}");
            return Ok(Capabilities::fallback());
        }
        Err(e) => return Err(e),
    };
    let names = body
        .get("capabilities")
        .and_then(Value::as_array)
        .ok_or_else(|| ApiError::unexpected("the capabilities answer has no \"capabilities\" list"))?;
    let features = names.iter().filter_map(Value::as_str).map(str::to_string).collect();
    let version = body.get("version").and_then(Value::as_str).map(str::to_string);
    Ok(Capabilities { version, features })
}
