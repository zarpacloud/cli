//! The values of the variables `zarpa.json` declares (schema version 2).
//!
//! [`resolve`] compares the declared variables with the ones the engine
//! has (names and `secret` flags; a secret's value is never readable) and
//! decides what the CLI sets:
//!
//! - `generate`: a value the engine generates once ([`GenGroup`]); one
//!   that has it is never rotated on a later deploy. The legacy kinds also
//!   carry a local value in `to_set`, written only when the engine has no
//!   generate route (an older server).
//! - `from`: a value Zarpa knows (endpoint, project id, site URL, the app's
//!   publishable key, the app's own server key). Non-secret ones are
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
use crate::manifest::{Builtin, Gen, Manifest, Variable};
use std::collections::BTreeMap;

mod engine;
mod generate;
mod groups;
mod server_key;
pub use engine::{Written, approval_of, list, missing_message, write};
pub use generate::{GenAnswer, GenGroup, GenRequest, Generated, also_ref, generate_on_engine};
pub use groups::{declared, groups, root_of};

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
    /// Zarpa made the value it holds (`generated` in the engine's list).
    pub generated: bool,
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
    /// New generated groups, for the engine to generate.
    pub generate: Vec<GenGroup>,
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

    /// The approval an earlier deploy already asked for: an app key with
    /// `scopes` in this variable, still pending.
    fn pending_app_key(&mut self, _target: &Target, _name: &str, _scopes: &[String]) -> Option<String> {
        None
    }
}

/// A random value made by the CLI, for the legacy kinds only (32 bytes,
/// hex or base64url without padding); every other kind is made by the
/// engine alone.
pub fn generate(g: Gen) -> Option<Secret> {
    use base64::Engine as _;
    use rand::RngCore as _;
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    Some(Secret::new(match g {
        Gen::Hex32 => bytes.iter().map(|b| format!("{b:02x}")).collect::<String>(),
        Gen::Base64url32 => base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes),
        _ => return None,
    }))
}

/// A declared variable with its target.
type Member<'a> = (Target, &'a Variable);

/// Builtins whose value is made by a write on the engine (a created
/// publishable key): produced only when a variable is actually written, so
/// nothing is made and then lost.
fn deferred(b: Builtin) -> bool {
    b == Builtin::ClientKey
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
            if b == Builtin::ServerKey {
                server_key::plan(m, &members, &find, &mut r);
                continue;
            }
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
            // A new group: one value for every member in this run, made by
            // the engine (the local one is the fallback of the legacy kinds).
            if let Some(value) = generate(g).map(VarValue::Now) {
                for (t, v) in &members {
                    set(&mut r, t, v, value.clone());
                }
            }
            r.generate.push(GenGroup {
                kind: g,
                scopes: root.scopes.clone().unwrap_or_default(),
                members: members.iter().map(|(t, v)| (t.clone(), v.name.clone())).collect(),
                required: required.iter().map(|(t, v)| (t.clone(), v.name.clone())).collect(),
            });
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
