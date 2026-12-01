//! Demo data a template ships: seed users, teams and documents.
//!
//! Documents live in `<documentsDir>/<collectionId>.json`, each a JSON array
//! of objects with a string `$id`, so a second run finds them (`409`) instead
//! of duplicating them. String values `@now` and `@now±<n>(d|h|m)` become a
//! timestamp relative to the moment of loading, so demo data never looks old;
//! `@today[±<n>d][@HH:MM]` lands on the UTC day grid instead (bookings at
//! 15:00 the day after tomorrow). A document may set `$createdAt` and
//! `$updatedAt` (tokens included): the engine lets the project key that
//! loads the seed keep them.
//!
//! Teams (`seed.teams`) are created after the users, then their
//! memberships; both tolerate an earlier run (`409` = already there).
use crate::envfile::Credentials;
use crate::http::Secret;
use crate::manifest::{self, Collection, Manifest, SeedTeam, SeedUser};
use crate::project::{Created, ProjectApi, SEED_DATES};
use anyhow::{Context, bail};
use rand::Rng;
use regex::Regex;
use serde_json::Value;
use std::path::Path;
use std::sync::LazyLock;
use time::{Duration, OffsetDateTime, UtcOffset};

/// Largest `@now` / `@today` offset: demo data a century away is a typo.
pub const MAX_NOW_OFFSET_DAYS: i64 = 36_600;
/// Length of a generated seed password (`[A-Za-z0-9]`).
pub const PASSWORD_LEN: usize = 20;

static NOW_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^@now(?:([+-])([0-9]{1,6})([dhm]))?$").expect("now regex"));
static TODAY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^@today(?:([+-])([0-9]{1,5})d)?(?:@([01][0-9]|2[0-3]):([0-5][0-9]))?$").expect("today regex")
});
/// Anything starting like a `@today` token must be one: `@today+1d@24:00`
/// left in place as text would load as a broken date.
const TODAY_PREFIX: &str = "@today";

#[derive(Debug, Clone, PartialEq)]
pub struct SeedSet {
    pub users: Vec<SeedUser>,
    /// Created after the users, in manifest order.
    pub teams: Vec<SeedTeam>,
    /// Collection id and document, in file order.
    pub documents: Vec<(String, Value)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeedReport {
    /// Users created now, with the password they got.
    pub users_created: Vec<(String /* email */, Secret /* password */)>,
    /// Users that already existed and that an earlier run of this folder
    /// created: `.zarpa/credentials.json` holds the confirmed password.
    pub users_known: Vec<(String, Secret)>,
    /// Users that already existed and whose recorded password was never
    /// confirmed (the earlier create's answer was lost): it may or may not
    /// be theirs, so it is not shown as their login.
    pub users_unconfirmed: Vec<String>,
    /// Emails of users that already existed with a password this folder does
    /// not know; it was **not** changed and must never be shown.
    pub users_existed: Vec<String>,
    pub teams_new: usize,
    pub teams_existed: usize,
    pub memberships_new: usize,
    /// Memberships that were already there; their roles were not changed.
    pub memberships_existed: usize,
    /// `(team id, user id)` memberships **not** added: the user already
    /// existed and this folder cannot vouch that it created that account
    /// (`users_existed` / `users_unconfirmed`). User ids are chosen at
    /// sign-up, so someone else may hold that id; seed roles such as
    /// `owner` must never go to them.
    pub memberships_skipped: Vec<(String, String)>,
    /// Seed users whose labels were set (replaced) this run.
    pub labels_set: usize,
    /// Seed users whose labels were left alone: an earlier run already set
    /// these same seed labels, and the owner may have changed them since.
    pub labels_unchanged: usize,
    /// Ids of seed users with labels that were **not** set, for the same
    /// reason as `memberships_skipped`: a label such as `admin` must never go
    /// to an account this folder did not create.
    pub labels_skipped: Vec<String>,
    pub docs_new: usize,
    pub docs_existed: usize,
}

/// Reads the manifest's seed users and the documents under `root`.
pub fn load_seed(root: &Path, m: &Manifest, now: OffsetDateTime) -> anyhow::Result<SeedSet> {
    let Some(seed) = &m.seed else { return Ok(SeedSet { users: vec![], teams: vec![], documents: vec![] }) };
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
            // symlink_metadata, not exists(): a dangling link must fail, not be skipped.
            match std::fs::symlink_metadata(&file) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e).with_context(|| format!("cannot read {}", file.display())),
                Ok(_) => {}
            }
            let canonical =
                file.canonicalize().with_context(|| format!("seed file {} is a broken link", file.display()))?;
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
                let id = match doc.get("$id") {
                    Some(Value::String(id)) if !id.is_empty() => id.clone(),
                    _ => bail!("{shown}[{i}] needs a string \"$id\" so a second run does not duplicate it"),
                };
                check_document_permissions(&doc, c, &format!("{shown}[{i}]"), &id)?;
                resolve_now(&mut doc, now).map_err(|v| {
                    anyhow::anyhow!(
                        "{shown}[{i}]: {v} is malformed or out of range; @now and @today offsets go up to \
                         {MAX_NOW_OFFSET_DAYS} days, @today times are HH:MM from 00:00 to 23:59"
                    )
                })?;
                check_seed_dates(&doc, &format!("{shown}[{i}]"))?;
                documents.push((c.id.clone(), doc));
            }
        }
    }
    Ok(SeedSet { users: seed.users.clone(), teams: seed.teams.clone(), documents })
}

/// `$createdAt` / `$updatedAt`, once tokens are resolved, must be dates the
/// engine reads; anything else would fail the load halfway.
fn check_seed_dates(doc: &Value, at: &str) -> anyhow::Result<()> {
    for key in SEED_DATES {
        match doc.get(key) {
            None => {}
            Some(Value::String(s)) if manifest::parse_engine_datetime(s).is_some() => {}
            Some(other) => bail!("{at}: \"{key}\" must be a date (ISO 8601, @now or @today), not {other}"),
        }
    }
    Ok(())
}

/// Seed `$permissions` follow the same contract as the manifest's (grammar
/// and public-access rules): no `any`/`guests` writes, and `read("any")` only in a
/// `public` collection. The engine accepts any permission from a key, so
/// this is the only place they are checked.
fn check_document_permissions(doc: &Value, c: &Collection, at: &str, id: &str) -> anyhow::Result<()> {
    let Some(raw) = doc.get("$permissions") else { return Ok(()) };
    let perms: Vec<String> = match raw.as_array() {
        Some(items) if items.iter().all(Value::is_string) => {
            items.iter().filter_map(Value::as_str).map(str::to_string).collect()
        }
        _ => bail!("{at}: \"$permissions\" must be an array of strings"),
    };
    let issues = manifest::permission_issues(&perms, c.public, "collection", &c.id, at);
    if let Some(first) = issues.first() {
        let all: Vec<String> = issues.iter().map(|i| i.message.clone()).collect();
        bail!("{} (document {id}, permissions {}): {}", first.path, perms.join(", "), all.join("; "));
    }
    Ok(())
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

/// Replaces every string that is exactly `@now` or `@now±<n>(d|h|m)`, or a
/// `@today[±<n>d][@HH:MM]` token, with an ISO-8601 UTC timestamp with
/// milliseconds (`2026-11-27T12:00:00.000+00:00`). `@today` is UTC midnight
/// of the day of `now`, moved by whole days, plus the time when given. A
/// token out of range, or a string starting with `@today` that is not a
/// valid token, is an `Err` with that string, never left in place as data.
pub fn resolve_now(v: &mut Value, now: OffsetDateTime) -> Result<(), String> {
    match v {
        Value::String(s) => match now_token(s, now) {
            None => Ok(()),
            Some(Ok(t)) => {
                *s = t;
                Ok(())
            }
            Some(Err(())) => Err(s.clone()),
        },
        Value::Array(items) => items.iter_mut().try_for_each(|x| resolve_now(x, now)),
        Value::Object(map) => map.values_mut().try_for_each(|x| resolve_now(x, now)),
        _ => Ok(()),
    }
}

/// `None`: not a token. `Some(Err)`: a token out of range.
fn now_token(s: &str, now: OffsetDateTime) -> Option<Result<String, ()>> {
    if s.starts_with(TODAY_PREFIX) {
        return Some(today_token(s, now));
    }
    let caps = NOW_RE.captures(s)?;
    let mut at = now.to_offset(UtcOffset::UTC);
    if let (Some(sign), Some(n), Some(unit)) = (caps.get(1), caps.get(2), caps.get(3)) {
        let Ok(n) = n.as_str().parse::<i64>() else { return Some(Err(())) };
        let delta = match unit.as_str() {
            "d" => Duration::days(n),
            "h" => Duration::hours(n),
            _ => Duration::minutes(n),
        };
        if delta > Duration::days(MAX_NOW_OFFSET_DAYS) {
            return Some(Err(()));
        }
        let moved = if sign.as_str() == "-" { at.checked_sub(delta) } else { at.checked_add(delta) };
        match moved {
            Some(t) => at = t,
            None => return Some(Err(())),
        }
    }
    Some(Ok(format_ms(at)))
}

/// A string starting with `@today`: `Ok` with the date, `Err` when it is not
/// a valid token or lands out of range.
fn today_token(s: &str, now: OffsetDateTime) -> Result<String, ()> {
    let caps = TODAY_RE.captures(s).ok_or(())?;
    let mut day = now.to_offset(UtcOffset::UTC).date();
    if let (Some(sign), Some(n)) = (caps.get(1), caps.get(2)) {
        let n: i64 = n.as_str().parse().map_err(drop)?;
        if n > MAX_NOW_OFFSET_DAYS {
            return Err(());
        }
        let delta = Duration::days(n);
        day = if sign.as_str() == "-" { day.checked_sub(delta) } else { day.checked_add(delta) }.ok_or(())?;
    }
    let (hour, minute) = match (caps.get(3), caps.get(4)) {
        (Some(h), Some(m)) => (h.as_str().parse().map_err(drop)?, m.as_str().parse().map_err(drop)?),
        _ => (0, 0),
    };
    let time = time::Time::from_hms(hour, minute, 0).map_err(drop)?;
    Ok(format_ms(day.with_time(time).assume_utc()))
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

/// Creates the seed users, sets their labels, then creates the teams and
/// their memberships, then the documents. Items that already exist are
/// counted, never changed (labels are set again: the same set).
///
/// Passwords survive any failure: each one is written to `creds`
/// (`.zarpa/credentials.json`, 0600, git-ignored) **before** its user is
/// created and marked confirmed once the engine answers `201`. A re-run
/// reuses a recorded password instead of generating a new one, so a run that
/// failed halfway resumes with the same logins.
pub fn apply_seed(seed: &SeedSet, db: &str, api: &ProjectApi, creds: &mut Credentials) -> anyhow::Result<SeedReport> {
    let mut report = SeedReport::default();
    // Seed user ids whose account this folder created (now or in an earlier run).
    let mut vouched: Vec<&str> = Vec::new();
    for u in &seed.users {
        let stored = creds.get(&u.email);
        let password = match &stored {
            Some(s) => s.password.clone(),
            None => {
                let p = generate_password();
                creds.set(&u.email, &p, false).context("recording the seed password before creating the user")?;
                p
            }
        };
        match api.create_user(u, &password).with_context(|| format!("creating seed user {}", u.email))? {
            Created::New => {
                creds.set(&u.email, &password, true)?;
                report.users_created.push((u.email.clone(), password));
                vouched.push(&u.id);
            }
            Created::Existed => match stored {
                Some(s) if s.confirmed => {
                    report.users_known.push((u.email.clone(), password));
                    vouched.push(&u.id);
                }
                Some(_) => report.users_unconfirmed.push(u.email.clone()),
                None => report.users_existed.push(u.email.clone()),
            },
        }
    }
    // Labels replace the user's whole set. They are set when the user is new
    // or the seed's labels differ from the ones zarpa last recorded setting;
    // otherwise a resume would put back labels the owner removed.
    for u in seed.users.iter().filter(|u| !u.labels.is_empty()) {
        if !vouched.contains(&u.id.as_str()) {
            report.labels_skipped.push(u.id.clone());
            continue;
        }
        let sorted = |l: &[String]| {
            let mut v = l.to_vec();
            v.sort();
            v
        };
        let created_now = report.users_created.iter().any(|(email, _)| *email == u.email);
        if !created_now && creds.applied_labels(&u.email).is_some_and(|done| sorted(&done) == sorted(&u.labels)) {
            report.labels_unchanged += 1;
            continue;
        }
        api.set_user_labels(&u.id, &u.labels)
            .with_context(|| format!("setting the labels of seed user {}", u.email))?;
        creds.set_applied_labels(&u.email, &u.labels)?;
        report.labels_set += 1;
    }
    for t in &seed.teams {
        match api.create_team(t).with_context(|| format!("creating seed team {}", t.id))? {
            Created::New => report.teams_new += 1,
            Created::Existed => report.teams_existed += 1,
        }
        for m in &t.members {
            if !vouched.contains(&m.user_id.as_str()) {
                report.memberships_skipped.push((t.id.clone(), m.user_id.clone()));
                continue;
            }
            let what = || format!("adding seed user {} to team {}", m.user_id, t.id);
            match api.create_membership(&t.id, m).with_context(what)? {
                Created::New => report.memberships_new += 1,
                Created::Existed => report.memberships_existed += 1,
            }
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
