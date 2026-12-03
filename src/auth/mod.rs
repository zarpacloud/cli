//! Logging in without pasting a token: `zarpa login` runs the device-code
//! flow ([`device`]), keeps the agent token it gets in the OS credential
//! store or a private file ([`store`]), and records the login's details
//! (organization, token id, scopes, projects, expiry; never the token) in
//! the user config so `whoami` works offline and expiry is announced.
//!
//! Precedence: `ZARPA_TOKEN` (CI, scripts) beats a saved login, and a saved
//! login is only ever sent to the engine it was made for.
pub mod device;
pub mod store;

use crate::endpoint::Endpoint;
use crate::http::{self, ApiError, Http, Secret};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// Forces the credential store: `keychain` or `file`.
pub const STORE_ENV: &str = "ZARPA_CREDENTIALS_STORE";
/// A saved login with fewer days left gets a warning.
pub const WARN_DAYS: i64 = 7;

/// Where a saved token lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StoreKind {
    /// The OS credential store.
    Keychain,
    /// `credentials.json` in the user config folder (mode 0600).
    File,
}

impl StoreKind {
    pub fn as_str(self) -> &'static str {
        match self {
            StoreKind::Keychain => "keychain",
            StoreKind::File => "file",
        }
    }
}

/// A saved login's details. Not secret: no token, no key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Meta {
    pub org_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_name: Option<String>,
    pub token_id: String,
    /// RFC 3339.
    pub expires_at: String,
    pub scopes: Vec<String>,
    /// Empty: every project the member reaches.
    #[serde(default)]
    pub project_ids: Vec<String>,
    pub store: StoreKind,
}

/// How long a saved login has left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expiry {
    Valid,
    /// Fewer than [`WARN_DAYS`] days left (whole days, rounded down).
    Soon(i64),
    Expired,
    /// `expiresAt` does not parse: treated as valid, the engine decides.
    Unknown,
}

impl Meta {
    pub fn expiry(&self, now: OffsetDateTime) -> Expiry {
        let Ok(at) = OffsetDateTime::parse(&self.expires_at, &Rfc3339) else { return Expiry::Unknown };
        let left = at - now;
        if left <= time::Duration::ZERO {
            Expiry::Expired
        } else if left < time::Duration::days(WARN_DAYS) {
            Expiry::Soon(left.whole_days())
        } else {
            Expiry::Valid
        }
    }

    /// The one stderr line a login close to expiry gets.
    pub fn expiry_notice(&self, endpoint: &str, now: OffsetDateTime) -> Option<String> {
        match self.expiry(now) {
            Expiry::Soon(days) => Some(format!(
                "warning: your zarpa login for {endpoint} expires {} ({}); run zarpa login to renew it",
                if days == 0 {
                    "today".to_string()
                } else {
                    format!("in {days} day{}", if days == 1 { "" } else { "s" })
                },
                crate::term::line(&self.expires_at)
            )),
            _ => None,
        }
    }
}

/// What the engine says about the token itself (`GET /agent-tokens/self`).
#[derive(Debug, Clone, PartialEq)]
pub struct SelfInfo {
    pub id: String,
    pub name: Option<String>,
    pub org_id: String,
    pub org_name: Option<String>,
    pub scopes: Vec<String>,
    pub project_ids: Vec<String>,
    pub expires_at: Option<String>,
    /// The member the token acts as (name or email), when the engine says.
    pub owner: Option<String>,
    /// The member's organization role, read now (the token's ceiling).
    pub role: Option<String>,
    /// `device` (a `zarpa login`) or `console` (the tokens page).
    pub source: Option<String>,
}

fn strings(v: &Value, key: &str) -> Vec<String> {
    v.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect()
}

fn opt_str(v: &Value, pointer: &str) -> Option<String> {
    v.pointer(pointer).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string)
}

/// `GET /v1/zarpa/console/agent-tokens/self`: `{id, name, org: {id, name},
/// role, scopes, projectIds, createdAt, expiresAt, source, owner: {id,
/// name}}`. A revoked or expired token gets `401
/// general_unauthorized_scope`; a person's session `404`.
pub fn whoami(http: &Http, endpoint: &Endpoint, token: &Secret) -> Result<SelfInfo, ApiError> {
    let rb = http
        .client()
        .get(endpoint.console("/agent-tokens/self"))
        .bearer_auth(token.expose())
        .header(reqwest::header::ACCEPT, "application/json");
    let v = http::json(http.send(rb)?)?;
    let owner = match v.get("owner") {
        Some(Value::String(s)) => Some(s.clone()),
        Some(o @ Value::Object(_)) => {
            opt_str(o, "/name").or_else(|| opt_str(o, "/email")).or_else(|| opt_str(o, "/id"))
        }
        _ => None,
    };
    Ok(SelfInfo {
        id: http::str_field(&v, "/id")?,
        name: opt_str(&v, "/name"),
        org_id: opt_str(&v, "/org/id").or_else(|| opt_str(&v, "/orgId")).unwrap_or_default(),
        org_name: opt_str(&v, "/org/name"),
        scopes: strings(&v, "scopes"),
        project_ids: strings(&v, "projectIds"),
        expires_at: opt_str(&v, "/expiresAt"),
        owner,
        role: opt_str(&v, "/role"),
        source: opt_str(&v, "/source"),
    })
}

/// What revoking a token did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Revoked {
    /// The engine revoked it (and every key it minted).
    Now,
    /// The engine no longer accepts it (`401`): expired or already revoked.
    AlreadyInvalid,
}

/// `DELETE /v1/zarpa/console/agent-tokens/self` with `token`: the token
/// revokes itself and the keys it minted. A token can only narrow its own
/// power this way.
pub fn revoke_self(http: &Http, endpoint: &Endpoint, token: &Secret) -> Result<Revoked, ApiError> {
    let rb = http.client().delete(endpoint.console("/agent-tokens/self")).bearer_auth(token.expose());
    match http.send(rb) {
        Ok(_) => Ok(Revoked::Now),
        Err(e) if e.status == 401 => Ok(Revoked::AlreadyInvalid),
        Err(e) => Err(e),
    }
}
