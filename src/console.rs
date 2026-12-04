//! The engine console API (`/v1/zarpa/console`) as an agent token sees it.
//!
//! The token goes in `Authorization: Bearer`. With that header the console
//! skips its CSRF check, so no `X-Zarpa-Console` header and never a cookie.
use crate::endpoint::{Endpoint, segment};
use crate::http::{self, ApiError, Http, Secret};
use reqwest::Method;
use reqwest::blocking::RequestBuilder;
use serde::Deserialize;
use serde_json::{Value, json};

/// Default lifetime of a runtime key minted by an agent token (engine rule).
pub const RUNTIME_KEY_DEFAULT_DAYS: u32 = 90;
/// Longest lifetime the engine accepts for an agent-minted runtime key.
pub const RUNTIME_KEY_MAX_DAYS: u32 = 365;

/// Who the token is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Me {
    pub org_id: String,
}

/// A project the console created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectInfo {
    pub id: String,
    pub org_id: String,
}

/// What adding a platform did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformOutcome {
    Added,
    /// It was there already.
    Exists,
    /// It waits for an owner or admin to approve it (this approval id).
    Approval(String),
}

/// A project in a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectSummary {
    pub id: String,
    pub name: String,
    pub org_id: String,
}

/// Spanish and English text of a doctor finding.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Text {
    pub es: String,
    pub en: String,
}

/// One doctor finding (the engine's shape).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Finding {
    /// The check; repeats across targets.
    pub id: String,
    /// `<id>:<target>`, unique and stable.
    pub key: String,
    /// `critical`, `high` or `medium`.
    pub severity: String,
    pub target: String,
    pub message: Text,
    pub fix: Text,
}

/// A publishable key (`zpk_`, engine gap 8). Public by design: it ships
/// in the app and only identifies it; it never authenticates anybody.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientKey {
    pub id: String,
    pub name: String,
    pub key: String,
    pub enabled: bool,
    /// Set when the key was rotated (it dies after its grace window).
    pub replaced: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DoctorReport {
    pub findings: Vec<Finding>,
}

/// Console client bound to one engine and one agent token.
#[derive(Debug, Clone)]
pub struct ConsoleApi {
    endpoint: Endpoint,
    token: Secret,
    http: Http,
}

impl ConsoleApi {
    pub fn new(endpoint: Endpoint, token: Secret) -> ConsoleApi {
        ConsoleApi { endpoint, token, http: Http::new() }
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.http
            .client()
            .request(method, self.endpoint.console(path))
            .bearer_auth(self.token.expose())
            .header(reqwest::header::ACCEPT, "application/json")
    }

    fn call(&self, method: Method, path: &str, body: Option<&Value>) -> Result<Value, ApiError> {
        let mut rb = self.request(method, path);
        if let Some(b) = body {
            rb = rb.json(b);
        }
        http::json(self.http.send(rb)?)
    }

    /// `GET <console path>`: the JSON answer.
    pub fn get(&self, path: &str) -> Result<Value, ApiError> {
        self.call(Method::GET, path, None)
    }

    /// `POST <console path>` with a JSON body: the JSON answer (a `202`
    /// that waits for approval carries `approvalId`).
    pub fn post(&self, path: &str, body: &Value) -> Result<Value, ApiError> {
        self.call(Method::POST, path, Some(body))
    }

    /// `GET /me`: the token's organization.
    pub fn me(&self) -> Result<Me, ApiError> {
        let v = self.call(Method::GET, "/me", None)?;
        if v.get("agentToken").is_none_or(Value::is_null) {
            return Err(ApiError::unexpected("the console did not recognize ZARPA_TOKEN as an agent token"));
        }
        Ok(Me { org_id: http::str_field(&v, "/agentToken/orgId")? })
    }

    /// `GET /orgs/{org}/usage/now`: the organization's live usage this UTC
    /// month (engine golden `contracts/usage-now.json`; scope `read`; agent
    /// tokens never get amounts).
    pub fn usage_now(&self, org: &str) -> Result<Value, ApiError> {
        self.call(Method::GET, &format!("/orgs/{}/usage/now", seg(org)?), None)
    }

    /// `POST /orgs/{org}/projects {name, projectId}` (role admin+, scope `write`).
    pub fn create_project(&self, org: &str, id: &str, name: &str) -> Result<ProjectInfo, ApiError> {
        let path = format!("/orgs/{}/projects", seg(org)?);
        let v = self.call(Method::POST, &path, Some(&json!({"name": name, "projectId": id})))?;
        Ok(ProjectInfo { id: http::str_field(&v, "/id")?, org_id: http::str_field(&v, "/orgId")? })
    }

    /// `GET /projects/{id}`: the project, or `None` when the engine answers
    /// `404` (it does not exist, or the token cannot reach it).
    pub fn get_project(&self, id: &str) -> Result<Option<ProjectInfo>, ApiError> {
        match self.call(Method::GET, &format!("/projects/{}", seg(id)?), None) {
            Ok(v) => Ok(Some(ProjectInfo { id: http::str_field(&v, "/id")?, org_id: http::str_field(&v, "/orgId")? })),
            Err(e) if e.status == 404 => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// `POST /projects/{id}/platforms {kind: "web", name, hostname}`.
    pub fn add_web_platform(&self, project: &str, name: &str, hostname: &str) -> Result<PlatformOutcome, ApiError> {
        self.add_platform(project, "web", name, Some(hostname), None)
    }

    /// `POST /projects/{id}/platforms {kind, name, hostname?, key?}`. A
    /// platform that already exists (`409`) counts as done; an agent
    /// token's addition may wait for a person (`202` with `approvalId`).
    pub fn add_platform(
        &self,
        project: &str,
        kind: &str,
        name: &str,
        hostname: Option<&str>,
        key: Option<&str>,
    ) -> Result<PlatformOutcome, ApiError> {
        let path = format!("/projects/{}/platforms", seg(project)?);
        let mut body = json!({"kind": kind, "name": name});
        if let Some(h) = hostname {
            body["hostname"] = json!(h);
        }
        if let Some(k) = key {
            body["key"] = json!(k);
        }
        match self.call(Method::POST, &path, Some(&body)) {
            Ok(v) => Ok(match v.get("approvalId").and_then(Value::as_str) {
                Some(id) => PlatformOutcome::Approval(id.to_string()),
                None => PlatformOutcome::Added,
            }),
            Err(e) if e.already_exists() => Ok(PlatformOutcome::Exists),
            Err(e) => Err(e),
        }
    }

    /// `GET /orgs/{org}/projects`: the projects this token reaches.
    pub fn list_projects(&self, org: &str) -> Result<Vec<ProjectSummary>, ApiError> {
        let v = self.call(Method::GET, &format!("/orgs/{}/projects", seg(org)?), None)?;
        Ok(v.as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| {
                Some(ProjectSummary {
                    id: p.get("id")?.as_str()?.to_string(),
                    name: p.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                    org_id: p.get("orgId").and_then(Value::as_str).unwrap_or(org).to_string(),
                })
            })
            .collect())
    }

    /// `POST /projects/{id}/session-key`: a project key valid 15 minutes with
    /// the scopes of the token's role.
    pub fn session_key(&self, project: &str) -> Result<Secret, ApiError> {
        self.session_key_with_scopes(project).map(|(k, _)| k)
    }

    /// [`ConsoleApi::session_key`] and the scopes the engine gave it
    /// (`None` when the answer does not list them). An agent token's
    /// session key holds `functions.write` and `sites.write` only when the
    /// token has the `deploy` scope (ruling G-R7).
    pub fn session_key_with_scopes(&self, project: &str) -> Result<(Secret, Option<Vec<String>>), ApiError> {
        let v = self.call(Method::POST, &format!("/projects/{}/session-key", seg(project)?), None)?;
        let scopes = v
            .get("scopes")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect());
        Ok((Secret::new(http::str_field(&v, "/secret")?), scopes))
    }

    /// `POST /projects/{id}/keys`: a runtime key for the app's server
    /// (scopes within documents/rows/files read/write, plus teams read/write
    /// only when the manifest's `serverKey.scopes` declares them; 1-365 days). The
    /// engine binds it to this token: revoking the token deletes it, and a
    /// token holds at most 20 live runtime keys (`429 agent_key_limit_exceeded`).
    pub fn create_runtime_key(
        &self,
        project: &str,
        name: &str,
        scopes: &[String],
        days: u32,
    ) -> Result<Secret, ApiError> {
        if !(1..=RUNTIME_KEY_MAX_DAYS).contains(&days) {
            return Err(ApiError::local(
                "argument_invalid",
                format!("a runtime key lasts 1 to {RUNTIME_KEY_MAX_DAYS} days, not {days}"),
            ));
        }
        let path = format!("/projects/{}/keys", seg(project)?);
        let v =
            self.call(Method::POST, &path, Some(&json!({"name": name, "scopes": scopes, "expiresInDays": days})))?;
        Ok(Secret::new(http::str_field(&v, "/secret")?))
    }

    /// `GET /projects/{id}/client-keys`: the project's publishable keys, or
    /// `None` when the engine has no such route (`404`, an engine from
    /// before gap 8; the project itself was just reached).
    pub fn client_keys(&self, project: &str) -> Result<Option<Vec<ClientKey>>, ApiError> {
        let v = match self.call(Method::GET, &format!("/projects/{}/client-keys", seg(project)?), None) {
            Ok(v) => v,
            Err(e) if e.status == 404 => return Ok(None),
            Err(e) => return Err(e),
        };
        let items = v.as_array().ok_or_else(|| ApiError::unexpected("client-keys answer is not a list"))?;
        items.iter().map(client_key_of).collect::<Result<Vec<_>, _>>().map(Some)
    }

    /// `POST /projects/{id}/client-keys {name}` (developer+, scope `write`).
    pub fn create_client_key(&self, project: &str, name: &str) -> Result<ClientKey, ApiError> {
        let path = format!("/projects/{}/client-keys", seg(project)?);
        client_key_of(&self.call(Method::POST, &path, Some(&json!({"name": name})))?)
    }

    /// `PATCH /projects/{id} {requireClientKey}` (admin+): guest and user
    /// requests then need a publishable key.
    pub fn require_client_key(&self, project: &str, on: bool) -> Result<(), ApiError> {
        self.call(Method::PATCH, &format!("/projects/{}", seg(project)?), Some(&json!({"requireClientKey": on})))
            .map(|_| ())
    }

    /// `GET /projects/{id}/doctor`: every finding for the project.
    pub fn doctor(&self, project: &str) -> Result<DoctorReport, ApiError> {
        let v = self.call(Method::GET, &format!("/projects/{}/doctor", seg(project)?), None)?;
        serde_json::from_value(v).map_err(|e| ApiError::unexpected(format!("doctor answer: {e}")))
    }
}

fn client_key_of(v: &Value) -> Result<ClientKey, ApiError> {
    let key = http::str_field(v, "/key")?;
    // Only a publishable key may ever land in a public variable.
    if !key.starts_with("zpk_") {
        return Err(ApiError::unexpected("the engine answered a client key that is not a publishable (zpk_) key"));
    }
    Ok(ClientKey {
        id: http::str_field(v, "/id")?,
        name: http::str_field(v, "/name")?,
        key,
        enabled: v["enabled"].as_bool().unwrap_or(false),
        replaced: v.get("replacedBy").is_some_and(|r| !r.is_null()),
    })
}

pub(crate) fn seg(s: &str) -> Result<String, ApiError> {
    segment(s).map_err(|m| ApiError::local("argument_invalid", m))
}
