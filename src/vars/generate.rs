//! Values the engine generates (`POST /v1/{sites|functions}/{id}/variables/generate`):
//! the value is made and stored on the engine and never travels back. The
//! answer carries only its kind, length, fingerprint and dates, and only
//! those fields are read from it.
use super::Target;
use crate::http::ApiError;
use crate::manifest::Gen;
use crate::project::{Method, ProjectApi};
use serde_json::{Value, json};

/// A new group of generated variables: one value for every member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenGroup {
    pub kind: Gen,
    /// The key's scopes (`apikey` only).
    pub scopes: Vec<String>,
    /// `(target, name)`, the root first.
    pub members: Vec<(Target, String)>,
    /// The required members: missing while the value waits.
    pub required: Vec<(Target, String)>,
}

/// One generate request.
#[derive(Debug, Clone)]
pub struct GenRequest<'a> {
    pub target: &'a Target,
    pub key: &'a str,
    pub kind: Gen,
    /// Replace a value that exists (never from `zarpa deploy`).
    pub overwrite: bool,
    pub scopes: &'a [String],
    /// Keypairs: the public variable's name (default `<key>_PUBLIC`).
    pub public_key: Option<&'a str>,
    /// Other variables that get the same value.
    pub also: &'a [(Target, String)],
}

/// What the engine did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GenAnswer {
    Created(Generated),
    /// It waits for a person (`202 approval_required`).
    Approval {
        id: String,
        url: Option<String>,
    },
    /// The engine has no generate route (`404`/`405`: an older server).
    Unsupported,
}

/// A generated value as the engine describes it: never the value.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Generated {
    pub key: String,
    pub kind: String,
    pub length: u64,
    /// First 8 hex characters of the value's SHA-256; `None` when the
    /// engine sent anything else (never printed then).
    pub fingerprint: Option<String>,
    pub created_at: String,
    pub regenerated: bool,
    /// Keypairs: the public variable's name.
    pub public_key: Option<String>,
    /// `apikey`: the key's id and scopes.
    pub api_key: Option<(String, Vec<String>)>,
    /// The other variables that got the value: `(target, key)`.
    pub also: Vec<(String, String)>,
}

/// `site:<id>:<KEY>` or `function:<id>:<KEY>`, as `also` names a variable.
pub fn also_ref(t: &Target, name: &str) -> String {
    match t {
        Target::Site(id) => format!("site:{id}:{name}"),
        Target::Function(id) => format!("function:{id}:{name}"),
    }
}

/// Asks the engine to generate `r.key` on `r.target`.
pub fn generate_on_engine(api: &ProjectApi, r: &GenRequest) -> Result<GenAnswer, ApiError> {
    let path = format!("{}/generate", r.target.path()?);
    let mut body = json!({"key": r.key, "kind": r.kind.kind(), "overwrite": r.overwrite});
    if r.kind == Gen::ApiKey {
        body["scopes"] = json!(r.scopes);
    }
    if let Some(p) = r.public_key.filter(|_| r.kind.is_keypair()) {
        body["publicKey"] = json!(p);
    }
    if !r.also.is_empty() {
        body["also"] = json!(r.also.iter().map(|(t, n)| also_ref(t, n)).collect::<Vec<_>>());
    }
    let answer = match api.call(Method::POST, &path, &body) {
        Ok(a) => a,
        Err(e) if unsupported(&e) => return Ok(GenAnswer::Unsupported),
        Err(e) => return Err(e),
    };
    if let Some(id) = super::approval_of(&answer) {
        return Ok(GenAnswer::Approval { id, url: approval_url(api, &answer) });
    }
    Ok(GenAnswer::Created(parse(&answer)))
}

/// An older engine: no route (`405`, or a `404` that names no missing
/// site, function or variable).
fn unsupported(e: &ApiError) -> bool {
    e.status == 405 || (e.status == 404 && matches!(e.kind.as_str(), "unknown" | "general_route_not_found"))
}

/// The approval's console link, when the engine sent a safe one (same
/// origin as the engine).
fn approval_url(api: &ProjectApi, answer: &Value) -> Option<String> {
    let origin = url::Url::parse(api.endpoint().base()).ok()?.origin().ascii_serialization();
    let fix = crate::http::sanitize_fix(answer.get("fix")?, &[origin])?;
    fix.get("url").and_then(Value::as_str).map(str::to_string)
}

fn parse(v: &Value) -> Generated {
    let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let strings = |v: &Value| -> Vec<String> {
        v.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect()
    };
    let fp = s(v, "fingerprint");
    Generated {
        key: s(v, "key"),
        kind: s(v, "kind"),
        length: v.get("length").and_then(Value::as_u64).unwrap_or(0),
        fingerprint: (fp.len() == 8 && fp.bytes().all(|b| b.is_ascii_hexdigit())).then_some(fp),
        created_at: s(v, "createdAt"),
        regenerated: v.get("regenerated").and_then(Value::as_bool).unwrap_or(false),
        public_key: v.get("publicKey").map(|p| s(p, "key")).filter(|k| !k.is_empty()),
        api_key: v.get("apiKey").map(|k| (s(k, "id"), strings(&k["scopes"]))),
        also: v
            .get("also")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|a| (s(a, "target"), s(a, "key")))
            .collect(),
    }
}
