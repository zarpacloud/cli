//! Reading and writing the engine's variables of a site or function.
use super::{EngineVar, Known, Target, ToSet, VarValue};
use crate::console::seg;
use crate::http::ApiError;
use crate::project::{Method, ProjectApi};
use serde_json::{Value, json};

/// The engine's variables of `t`; `None` when `t` does not exist.
pub fn list(api: &ProjectApi, t: &Target) -> Result<Option<Vec<EngineVar>>, ApiError> {
    let path = t.path()?;
    let parent = path.trim_end_matches("/variables").to_string();
    if api.get_opt(&parent)?.is_none() {
        return Ok(None);
    }
    let q = [("queries[]", json!({"method": "limit", "values": [1000]}).to_string())];
    let v = api.get_query(&path, &q)?;
    Ok(Some(
        v["variables"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|e| {
                let secret = e["secret"].as_bool().unwrap_or(true);
                EngineVar {
                    id: e["$id"].as_str().unwrap_or("").to_string(),
                    key: e["key"].as_str().unwrap_or("").to_string(),
                    secret,
                    value: (!secret).then(|| e["value"].as_str().unwrap_or("").to_string()),
                    generated: e.get("generated").is_some_and(Value::is_object),
                }
            })
            .collect(),
    ))
}

/// What writing a variable did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Written {
    Set,
    /// It already had this value.
    Unchanged,
    /// It waits for a person's approval (a function with sensitive scopes).
    Approval(String),
    /// A site address not written: the site does not exist yet. Nothing
    /// (an empty value least of all) is written until it does.
    NoSiteYet,
    /// A site address not written: the variable holds another host, which
    /// a person set (a custom domain); it is kept.
    KeptOwn,
}

/// Whether `current` is an address of the same site as `url` (the same
/// host, whatever its port or trailing slash): one Zarpa wrote, which a
/// fresher one replaces. Anything else was set by a person.
fn same_site(current: &str, url: &str) -> bool {
    match (url::Url::parse(current), url::Url::parse(url)) {
        (Ok(a), Ok(b)) => a.host_str().is_some() && a.host_str() == b.host_str(),
        _ => false,
    }
}

/// Writes one variable. `known` gives the site's address for
/// [`VarValue::SiteUrl`] and makes a [`VarValue::Deferred`] value now.
pub fn write(api: &ProjectApi, s: &ToSet, known: Option<&mut dyn Known>) -> Result<Written, ApiError> {
    let value = match &s.value {
        VarValue::Now(v) => v.expose().to_string(),
        VarValue::SiteUrl => {
            let Some(url) = known.as_deref().and_then(Known::site_url).filter(|u| !u.is_empty()) else {
                return Ok(Written::NoSiteYet);
            };
            // An empty value (an earlier deploy that could not know the
            // address) is filled in; a person's own address is kept.
            if let Some(cur) = s.current.as_deref().filter(|c| !c.is_empty())
                && !same_site(cur, url)
            {
                return Ok(Written::KeptOwn);
            }
            url.to_string()
        }
        VarValue::Deferred(b) => {
            let made = known
                .ok_or_else(|| ApiError::local("argument_invalid", "no source for this value"))?
                .value(*b)
                .map_err(|e| ApiError::local("value_unavailable", format!("{e:#}")))?;
            match made {
                VarValue::Now(v) => v.expose().to_string(),
                _ => return Err(ApiError::local("value_unavailable", "the value could not be made")),
            }
        }
    };
    if s.existing_id.is_some() && s.current.as_deref() == Some(value.as_str()) {
        return Ok(Written::Unchanged);
    }
    let path = s.target.path()?;
    let body = json!({"key": s.name, "value": value, "secret": s.secret});
    let answer = match &s.existing_id {
        Some(id) => api.call(Method::PUT, &format!("{path}/{}", seg(id)?), &body)?,
        None => api.call(Method::POST, &path, &body)?,
    };
    Ok(match approval_of(&answer) {
        Some(id) => Written::Approval(id),
        None => Written::Set,
    })
}

/// The `approvalId` of an engine answer that waits for a person.
pub fn approval_of(v: &Value) -> Option<String> {
    v.get("approvalId").and_then(Value::as_str).map(str::to_string)
}

/// The missing-variables failure text and its fix.
pub fn missing_message(missing: &[(Target, String)]) -> String {
    let names: Vec<String> = missing.iter().map(|(t, n)| format!("{n} ({})", t.label())).collect();
    let first = &missing[0];
    let fix = crate::fixhint::Fix::with(
        "variables_missing",
        "the value is typed or piped, never shown",
        Some(format!("zarpa env set {} {}", first.1, first.0.flag())),
    );
    format!("required variables have no value: {}. Nothing was uploaded.\n{}", names.join(", "), fix.line())
}
