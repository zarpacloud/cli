//! Import from Firebase: users from an Auth export (`firebase
//! auth:export users.json --format=json`) with their modified-scrypt
//! hashes, and the Firestore security rules as a checklist. Firestore data
//! is not imported.
//!
//! The project's hash parameters come from the Firebase console
//! (Authentication → Users → Password hash parameters): the signer key is a
//! secret (`FIREBASE_HASH_KEY`, a hidden prompt or stdin; never an
//! argument); the salt separator, rounds and memory cost are flags. Zarpa
//! verifies Firebase's standard parameters (rounds 8, memory cost 14);
//! other values are refused before anything is copied.
use super::state::{State, add_checksum};
use super::tally;
use super::users::{HashPhones, phone};
use crate::http::Secret;
use crate::project::{Created, Method, ProjectApi};
use crate::term;
use anyhow::{Context, bail};
use serde_json::{Value, json};
use std::io::Write;
use std::path::Path;

/// Where the signer key may come from.
pub const KEY_ENV: &str = "FIREBASE_HASH_KEY";
/// The parameters Zarpa's verifier uses.
pub const ROUNDS: u32 = 8;
pub const MEM_COST: u32 = 14;
/// Largest export read.
pub const MAX_EXPORT_BYTES: u64 = 512 * 1024 * 1024;

/// The project-wide hash parameters.
#[derive(Debug, Clone)]
pub struct HashParams {
    pub signer_key: Secret,
    pub salt_separator: String,
    pub rounds: u32,
    pub mem_cost: u32,
}

impl HashParams {
    pub fn check(&self) -> Result<(), String> {
        if self.rounds != ROUNDS || self.mem_cost != MEM_COST {
            return Err(format!(
                "Zarpa verifies Firebase passwords with rounds {ROUNDS} and memory cost {MEM_COST} (Firebase's standard); \
                 this project uses rounds {} and memory cost {}, so its users could not sign in with their passwords",
                self.rounds, self.mem_cost
            ));
        }
        use base64::Engine as _;
        let b64 = base64::engine::general_purpose::STANDARD;
        if b64.decode(self.signer_key.expose()).is_err() || b64.decode(&self.salt_separator).is_err() {
            return Err("the signer key and the salt separator are base64 (as the Firebase console shows them)".into());
        }
        Ok(())
    }
}

/// The users of an export file.
pub fn read_export(path: &Path) -> anyhow::Result<Vec<Value>> {
    let meta = std::fs::symlink_metadata(path).with_context(|| format!("cannot read {}", path.display()))?;
    if !meta.is_file() || meta.len() > MAX_EXPORT_BYTES {
        bail!("{} is not an export file zarpa can read", path.display());
    }
    let v: Value = serde_json::from_slice(&std::fs::read(path)?)
        .map_err(|_| anyhow::anyhow!("{} is not a Firebase Auth JSON export", path.display()))?;
    v.get("users").and_then(Value::as_array).cloned().context("the export has no \"users\" list")
}

/// The engine route and body for one exported user.
pub fn user_import(u: &Value, p: &HashParams) -> (String, Value) {
    let text = |k: &str| u.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
    let mut body = json!({"userId": text("localId").unwrap_or_default()});
    if let Some(e) = text("email") {
        body["email"] = json!(e);
    }
    if let Some(n) = text("displayName") {
        body["name"] = json!(n.chars().take(128).collect::<String>());
    }
    if let Some(phone) = text("phoneNumber") {
        body["phone"] = json!(phone);
    }
    match (text("passwordHash"), text("salt")) {
        (Some(hash), Some(salt)) => {
            body["password"] = json!(hash);
            body["passwordSalt"] = json!(salt);
            body["passwordSaltSeparator"] = json!(p.salt_separator);
            body["passwordSignerKey"] = json!(p.signer_key.expose());
            ("/users/scrypt-modified".into(), body)
        }
        _ => ("/users".into(), body),
    }
}

pub fn run(
    users: &[Value],
    params: &HashParams,
    dst: &ProjectApi,
    dir: &Path,
    state: &mut State,
    out: &mut dyn Write,
) -> anyhow::Result<()> {
    if state.done.contains("users") {
        writeln!(out, "users: done in an earlier run")?;
        return Ok(());
    }
    let start: usize = state.cursors.get("users").and_then(|c| c.parse().ok()).unwrap_or(0);
    let hash_phones = HashPhones::default();
    for (i, u) in users.iter().enumerate().skip(start) {
        let uid = u.get("localId").and_then(Value::as_str).unwrap_or("").to_string();
        state.count("users").read += 1;
        add_checksum(state.count("users"), format!("{uid}|{}", u["createdAt"].as_str().unwrap_or("")).as_bytes());
        let (route, body) = user_import(u, params);
        let created = dst.create_at(&route, &body);
        let new = matches!(created, Ok(Created::New));
        if tally(state, "users", created, &format!("user {uid}"))? && new {
            let path = format!("/users/{}", crate::console::seg(&uid)?);
            let mut r = Ok(());
            if u.get("emailVerified") == Some(&Value::Bool(true)) {
                r = r.and(
                    dst.call(Method::PATCH, &format!("{path}/verification"), &json!({"emailVerification": true}))
                        .map(drop),
                );
            }
            if u.get("disabled") == Some(&Value::Bool(true)) {
                r = r.and(dst.call(Method::PATCH, &format!("{path}/status"), &json!({"status": false})).map(drop));
            }
            if let Err(e) = r {
                let reason = super::target_failure(&e)?;
                state.fail(format!("user {uid} (verification or status)"), reason);
            }
            let hashed = route != "/users";
            if body.get("phone").is_some()
                && let Err(e) = phone(dst, &path, hashed, false, &hash_phones)
            {
                state.fail(format!("user {uid} (phone)"), super::target_failure(&e)?);
            }
        }
        state.cursors.insert("users".into(), (i + 1).to_string());
        if (i + 1) % 100 == 0 {
            state.save(dir)?;
        }
    }
    state.done.insert("users".into());
    state.save(dir)?;
    writeln!(out, "users: done")?;
    Ok(())
}

/// Firestore security rules as checklist lines (each `match` and `allow`).
pub fn rules_checklist(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut path = String::new();
    for line in text.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("match ") {
            path = rest.trim_end_matches('{').trim().to_string();
        } else if line.starts_with("allow ") {
            out.push(format!(
                "{}: {}: express it as collection and document permissions",
                term::line(&path),
                term::line(line.trim_end_matches(';'))
            ));
        }
    }
    out
}
