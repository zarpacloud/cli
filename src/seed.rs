//! Demo data a template ships: seed users and documents.
//!
//! Documents live in `<documentsDir>/<collectionId>.json`, each a JSON array
//! of objects with a string `$id`, so a second run finds them (`409`) instead
//! of duplicating them. String values `@now` and `@now±<n>(d|h|m)` become a
//! timestamp relative to the moment of loading, so demo data never looks old.
use crate::http::Secret;
use crate::manifest::{Manifest, SeedUser};
use crate::project::{Created, ProjectApi};
use anyhow::{Context, bail};
use rand::Rng;
use regex::Regex;
use serde_json::Value;
use std::path::Path;
use std::sync::LazyLock;
use time::{Duration, OffsetDateTime, UtcOffset};

/// Length of a generated seed password (`[A-Za-z0-9]`).
pub const PASSWORD_LEN: usize = 20;

static NOW_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^@now(?:([+-])([0-9]{1,6})([dhm]))?$").expect("now regex"));

#[derive(Debug, Clone, PartialEq)]
pub struct SeedSet {
    pub users: Vec<SeedUser>,
    /// Collection id and document, in file order.
    pub documents: Vec<(String, Value)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeedReport {
    /// Users created now, with the password they got (shown once).
    pub users_created: Vec<(String /* email */, Secret /* password */)>,
    /// Emails of users that already existed: their password is unknown and
    /// was **not** changed, so it must never be shown as their login.
    pub users_existed: Vec<String>,
    pub docs_new: usize,
    pub docs_existed: usize,
}

/// Reads the manifest's seed users and the documents under `root`.
pub fn load_seed(root: &Path, m: &Manifest, now: OffsetDateTime) -> anyhow::Result<SeedSet> {
    let Some(seed) = &m.seed else { return Ok(SeedSet { users: vec![], documents: vec![] }) };
    let mut documents = Vec::new();
    if let Some(dir) = &seed.documents_dir {
        let root = root.canonicalize().with_context(|| format!("cannot open template folder {}", root.display()))?;
        let dir = root.join(dir);
        if !dir.exists() {
            bail!("seed folder {} does not exist", dir.display());
        }
        let dir = dir.canonicalize()?;
        // The manifest path is checked as relative; a symlink could still point out.
        if !dir.starts_with(&root) {
            bail!("seed folder {} is outside the template folder", dir.display());
        }
        check_no_stray_files(&dir, m)?;
        for c in &m.collections {
            let file = dir.join(format!("{}.json", c.id));
            if !file.exists() {
                continue;
            }
            let canonical = file.canonicalize()?;
            if !canonical.starts_with(&root) {
                bail!("seed file {} is outside the template folder", file.display());
            }
            let shown = file.display();
            let text = std::fs::read_to_string(&file).with_context(|| format!("cannot read {shown}"))?;
            let raw: Value = serde_json::from_str(&text).with_context(|| format!("{shown} is not valid JSON"))?;
            let Value::Array(items) = raw else { bail!("{shown} must hold a JSON array of documents") };
            for (i, mut doc) in items.into_iter().enumerate() {
                if !doc.is_object() {
                    bail!("{shown}[{i}] must be a JSON object");
                }
                match doc.get("$id") {
                    Some(Value::String(id)) if !id.is_empty() => {}
                    _ => bail!("{shown}[{i}] needs a string \"$id\" so a second run does not duplicate it"),
                }
                resolve_now(&mut doc, now);
                documents.push((c.id.clone(), doc));
            }
        }
    }
    Ok(SeedSet { users: seed.users.clone(), documents })
}

/// A `.json` file that names no declared collection is almost always a typo
/// that would silently skip data.
fn check_no_stray_files(dir: &Path, m: &Manifest) -> anyhow::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "json") {
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
            if !m.collections.iter().any(|c| c.id == stem) {
                bail!("seed file {} matches no collection in zarpa.json", path.display());
            }
        }
    }
    Ok(())
}

/// Replaces every string that is exactly `@now` or `@now±<n>(d|h|m)` with an
/// ISO-8601 UTC timestamp with milliseconds (`2026-11-27T12:00:00.000+00:00`).
pub fn resolve_now(v: &mut Value, now: OffsetDateTime) {
    match v {
        Value::String(s) => {
            if let Some(t) = now_token(s, now) {
                *s = t;
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|x| resolve_now(x, now)),
        Value::Object(map) => map.values_mut().for_each(|x| resolve_now(x, now)),
        _ => {}
    }
}

fn now_token(s: &str, now: OffsetDateTime) -> Option<String> {
    let caps = NOW_RE.captures(s)?;
    let mut at = now.to_offset(UtcOffset::UTC);
    if let (Some(sign), Some(n), Some(unit)) = (caps.get(1), caps.get(2), caps.get(3)) {
        let n: i64 = n.as_str().parse().ok()?;
        let delta = match unit.as_str() {
            "d" => Duration::days(n),
            "h" => Duration::hours(n),
            _ => Duration::minutes(n),
        };
        at = if sign.as_str() == "-" { at.checked_sub(delta)? } else { at.checked_add(delta)? };
    }
    Some(format_ms(at))
}

/// `YYYY-MM-DDTHH:MM:SS.mmm+00:00`, the engine's datetime form.
pub fn format_ms(t: OffsetDateTime) -> String {
    let t = t.to_offset(UtcOffset::UTC);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}+00:00",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute(),
        t.second(),
        t.millisecond()
    )
}

/// A fresh 20-character password from `[A-Za-z0-9]`.
pub fn generate_password() -> Secret {
    let s: String = rand::rng().sample_iter(rand::distr::Alphanumeric).take(PASSWORD_LEN).map(char::from).collect();
    Secret::new(s)
}

/// Creates the seed users (each with a new password) and documents. Items
/// that already exist are counted, never changed.
pub fn apply_seed(seed: &SeedSet, db: &str, api: &ProjectApi) -> anyhow::Result<SeedReport> {
    let mut report = SeedReport::default();
    for u in &seed.users {
        let password = generate_password();
        match api.create_user(u, &password).with_context(|| format!("creating seed user {}", u.email))? {
            Created::New => report.users_created.push((u.email.clone(), password)),
            Created::Existed => report.users_existed.push(u.email.clone()),
        }
    }
    for (coll, doc) in &seed.documents {
        let id = doc.get("$id").and_then(Value::as_str).unwrap_or_default();
        match api.create_document(db, coll, doc).with_context(|| format!("creating seed document {coll}/{id}"))? {
            Created::New => report.docs_new += 1,
            Created::Existed => report.docs_existed += 1,
        }
    }
    Ok(report)
}
