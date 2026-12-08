//! The values of the variables `zarpa.json` declares (schema version 2).
//!
//! [`resolve`] compares the declared variables with the ones the engine
//! has (names and `secret` flags; a secret's value is never readable) and
//! decides what the CLI sets:
//!
//! - `generate`: a random value, set once. A variable that has one is never
//!   rotated on a later deploy.
//! - `from`: a value Zarpa knows (endpoint, project id, site URL, the app's
//!   publishable key, a server key minted for the app). Non-secret ones are
//!   kept in step; a secret one is set only when missing. A site URL is
//!   written once the site exists (never as an empty value), and one
//!   holding another host (a person's own domain) is kept.
//! - `sameAs`: one value shared by every variable of the group, chosen by
//!   the group's root variable.
//! - none: the person sets it (`zarpa env set NAME`); a non-secret
//!   `default` fills it in; a `required` one without a value is reported
//!   as missing, and `zarpa deploy` stops before uploading anything.
//!
//! Values travel only to the engine: never printed, never in `--json`,
//! never on argv, never in a file.
use crate::console::seg;
use crate::http::{ApiError, Secret};
use crate::manifest::{Builtin, Gen, Manifest, VarRef, Variable};
use crate::project::{Method, ProjectApi};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Where a variable lives.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Target {
    Site(String),
    Function(String),
}

impl Target {
    /// The engine route of its variables (below `/v1`).
    pub fn path(&self) -> Result<String, ApiError> {
        let seg = |s: &str| seg(s);
        Ok(match self {
            Target::Site(id) => format!("/sites/{}/variables", seg(id)?),
            Target::Function(id) => format!("/functions/{}/variables", seg(id)?),
        })
    }

    pub fn label(&self) -> String {
        match self {
            Target::Site(id) => format!("site {id}"),
            Target::Function(id) => format!("function {id}"),
        }
    }

    /// The `zarpa env` flag that names it.
    pub fn flag(&self) -> String {
        match self {
            Target::Site(id) => format!("--site {id}"),
            Target::Function(id) => format!("--function {id}"),
        }
    }
}

/// A variable as the engine lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineVar {
    pub id: String,
    pub key: String,
    pub secret: bool,
    /// Readable only for non-secret variables.
    pub value: Option<String>,
}

/// The engine's variables of every target that exists. A target missing
/// from the map does not exist (yet) and is left alone.
pub type EngineVars = BTreeMap<Target, Vec<EngineVar>>;

/// A value to set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VarValue {
    Now(Secret),
    /// The site's URL, known once the site exists.
    SiteUrl,
    /// Made when written (a minted server key, a publishable key).
    Deferred(Builtin),
}

/// One variable to write on the engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToSet {
    pub target: Target,
    pub name: String,
    pub value: VarValue,
    pub secret: bool,
    /// The engine variable to replace; `None` creates it.
    pub existing_id: Option<String>,
    /// Its current value, when it is not secret (a site URL known only at
    /// write time is compared with it).
    pub current: Option<String>,
}

/// What a deploy writes, what is missing, and what a person should know.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Resolution {
    pub to_set: Vec<ToSet>,
    /// Required variables without a value: `(target, name)`.
    pub missing: Vec<(Target, String)>,
    pub notes: Vec<String>,
}

/// Values Zarpa knows, produced when first needed (a server key is
/// minted only for a variable that lacks one).
pub trait Known {
    fn value(&mut self, b: Builtin) -> anyhow::Result<VarValue>;

    /// The site's address, for [`VarValue::SiteUrl`] (on a site variable
    /// and on a function's `sameAs` of one alike); `None` while the site
    /// does not exist.
    fn site_url(&self) -> Option<&str> {
        None
    }
}

/// Every declared variable with its target.
pub fn declared(m: &Manifest) -> Vec<(Target, &Variable)> {
    let mut out = Vec::new();
    if let Some(s) = &m.site {
        out.extend(s.variables.iter().map(|v| (Target::Site(s.id.clone()), v)));
    }
    for f in &m.functions {
        out.extend(f.variables.iter().map(|v| (Target::Function(f.id.clone()), v)));
    }
    out
}

/// The `(target, name)` a variable takes its value from (itself, or its
/// `sameAs`).
pub fn root_of(m: &Manifest, t: &Target, v: &Variable) -> (Target, String) {
    match v.same_as.as_deref().and_then(VarRef::parse) {
        Some(VarRef::Site(name)) => (Target::Site(m.site.as_ref().map(|s| s.id.clone()).unwrap_or_default()), name),
        Some(VarRef::Function { id, name }) => (Target::Function(id), name),
        None => (t.clone(), v.name.clone()),
    }
}

/// The groups of variables sharing one value, in declaration order: the
/// root first.
pub fn groups(m: &Manifest) -> Vec<Vec<(Target, &Variable)>> {
    let all = declared(m);
    let mut order: Vec<(Target, String)> = Vec::new();
    let mut by_root: BTreeMap<(Target, String), Vec<(Target, &Variable)>> = BTreeMap::new();
    for (t, v) in &all {
        let root = root_of(m, t, v);
        if !order.contains(&root) {
            order.push(root.clone());
        }
        let members = by_root.entry(root.clone()).or_default();
        if root == (t.clone(), v.name.clone()) {
            members.insert(0, (t.clone(), *v));
        } else {
            members.push((t.clone(), *v));
        }
    }
    order.into_iter().filter_map(|r| by_root.remove(&r)).collect()
}

/// A random value: 32 bytes, hex or base64url without padding.
pub fn generate(g: Gen) -> Secret {
    use base64::Engine as _;
    use rand::RngCore as _;
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    Secret::new(match g {
        Gen::Hex32 => bytes.iter().map(|b| format!("{b:02x}")).collect::<String>(),
        Gen::Base64url32 => base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes),
    })
}

/// A declared variable with its target.
type Member<'a> = (Target, &'a Variable);

/// Builtins whose value is made by a write on the engine (a minted server
/// key, a created publishable key): produced only when a variable is
/// actually written, so nothing is minted and then lost.
fn deferred(b: Builtin) -> bool {
    matches!(b, Builtin::ServerKey | Builtin::ClientKey)
}

/// See the module docs. `engine` holds the targets that exist (or are
/// being deployed now); a declared target missing from it does not exist
/// yet.
pub fn resolve(m: &Manifest, engine: &EngineVars, known: &mut dyn Known) -> anyhow::Result<Resolution> {
    let mut r = Resolution::default();
    let find = |t: &Target, name: &str| engine.get(t).and_then(|vs| vs.iter().find(|e| e.key == name));
    for group in groups(m) {
        let Some((_, root)) = group.first().cloned() else { continue };
        let (members, absent): (Vec<Member>, Vec<Member>) =
            group.into_iter().partition(|(t, _)| engine.contains_key(t));
        if members.is_empty() {
            continue;
        }
        let missing: Vec<&(Target, &Variable)> = members.iter().filter(|(t, v)| find(t, &v.name).is_none()).collect();
        let set = |r: &mut Resolution, t: &Target, v: &Variable, value: VarValue| {
            r.to_set.push(ToSet {
                target: t.clone(),
                name: v.name.clone(),
                value,
                secret: v.is_secret(),
                existing_id: find(t, &v.name).map(|e| e.id.clone()),
                current: find(t, &v.name).and_then(|e| e.value.clone()),
            });
        };
        let label = |list: &[&(Target, &Variable)]| {
            list.iter().map(|(t, v)| format!("{} ({})", v.name, t.label())).collect::<Vec<_>>().join(", ")
        };
        if let Some(b) = root.from {
            // Values Zarpa knows: public ones are kept in step; secrets and
            // values made by a write are only filled in.
            if deferred(b) {
                for (t, v) in &missing {
                    set(&mut r, t, v, VarValue::Deferred(b));
                }
                continue;
            }
            let value = if missing.is_empty() && root.is_secret() { None } else { Some(known.value(b)?) };
            for (t, v) in &members {
                let Some(value) = &value else { break };
                let cur = find(t, &v.name);
                let stale = match (cur, value) {
                    (None, _) => true,
                    (Some(e), VarValue::Now(s)) => !v.is_secret() && e.value.as_deref() != Some(s.expose()),
                    (Some(_), VarValue::SiteUrl) => !v.is_secret(),
                    (Some(_), VarValue::Deferred(_)) => false,
                };
                if stale {
                    set(&mut r, t, v, value.clone());
                }
            }
            continue;
        }
        if missing.is_empty() {
            continue;
        }
        if let Some(g) = root.generate {
            let required: Vec<&(Target, &Variable)> =
                missing.iter().copied().filter(|(_, v)| v.is_required()).collect();
            if missing.len() < members.len() {
                // The group has a value already: never generate another
                // (that would overwrite a secret apps rely on). The new
                // members are missing until the person sets one value for
                // every member.
                r.missing.extend(required.iter().map(|(t, v)| (t.clone(), v.name.clone())));
                r.notes.push(format!(
                    "{} share a generated value that is already set elsewhere and cannot be read back; run zarpa env \
                     set {} to give all of them one new value (apps using the old one must accept the change)",
                    label(&missing),
                    root.name
                ));
                continue;
            }
            if !absent.is_empty() {
                // A member's site or function does not exist yet: one value
                // for all of them needs them deployed together.
                r.missing.extend(required.iter().map(|(t, v)| (t.clone(), v.name.clone())));
                let others: Vec<String> = absent.iter().map(|(t, _)| t.label()).collect();
                r.notes.push(format!(
                    "{} shares one generated value with {}, which does not exist yet: deploy them together \
                     (zarpa deploy --site --functions) so every member gets the same value",
                    root.name,
                    others.join(", ")
                ));
                continue;
            }
            // A new group: one value, written to every member in this run.
            let value = VarValue::Now(generate(g));
            for (t, v) in &members {
                set(&mut r, t, v, value.clone());
            }
            continue;
        }
        if let Some(d) = root.default.as_ref().filter(|_| !root.is_secret()) {
            for (t, v) in &missing {
                set(&mut r, t, v, VarValue::Now(Secret::new(d.clone())));
            }
            continue;
        }
        // Set by the person: a readable (non-secret) value is copied to the
        // members that lack it; otherwise required ones are missing.
        let readable = members.iter().find_map(|(t, v)| find(t, &v.name).and_then(|e| e.value.clone()));
        for (t, v) in &missing {
            match &readable {
                Some(val) if !v.is_secret() => set(&mut r, t, v, VarValue::Now(Secret::new(val.clone()))),
                _ if v.is_required() => r.missing.push((t.clone(), v.name.clone())),
                _ => {}
            }
        }
    }
    Ok(r)
}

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
