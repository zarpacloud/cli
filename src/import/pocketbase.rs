//! Import from a running PocketBase (0.23 or newer) through its Web API,
//! as a superuser: `POCKETBASE_TOKEN`, or `POCKETBASE_ADMIN_EMAIL` with
//! `POCKETBASE_ADMIN_PASSWORD` (or a hidden prompt, or stdin); never an
//! argument.
//!
//! Phases, in order (`--only` picks some):
//! - `schema`: every base collection, and the profile fields of every auth
//!   collection, become collections of the `main` database with attributes
//!   mapped by type ([`plan_field`]) and their indexes; a collection with
//!   file fields gets a bucket of the same id. View collections are
//!   skipped. Zarpa serves no relationship attributes: a relation is kept
//!   as the plain id (or ids) of the related record.
//! - `users`: the records of every auth collection become Zarpa users with
//!   the same id, email, name and verification, labelled with their
//!   collection. A user whose id or email is already taken on Zarpa by
//!   someone else is reported, never counted as imported. Their bcrypt
//!   hashes are read directly ([`Direct`]): from the superuser SQL API
//!   (PocketBase 0.39+) or, with `--sqlite`, from a copy of PocketBase's
//!   `data.db` opened read-only and immutable, where a hash is used only
//!   when the copy's `updated` equals the live record's (a stale copy
//!   could bring back an old password). Otherwise users are created
//!   without a password and the report says they must reset it.
//! - `data`: records become documents keeping their id and dates; file
//!   fields hold the Zarpa file ids the `files` phase uploads under
//!   ([`file_id`], derived from the record and file name, so both phases
//!   agree without a second write). Hidden fields, which the API may leave
//!   out, are read directly too; without a direct read the report names
//!   the hidden fields whose values did not arrive. A profile document of
//!   an auth collection is written only when its user is on Zarpa.
//! - `files`: each record file is streamed to a temporary file and
//!   uploaded in 5 MiB chunks into the collection's bucket.
//!
//! API rules are not translated: the report lists each collection's rules
//! with a suggested Zarpa permission ([`suggest`], [`suggest_read`]) that
//! is never broader than the rule. Lists are read by id (`id > cursor`),
//! the cursor saved after each page, so `--resume` continues where a run
//! stopped. Nothing personal is printed or stored: ids, counts and error
//! kinds only (email literals in rules are redacted). Password hashes stay
//! in memory.
use super::state::{State, add_checksum};
use super::{tally, target_failure};
use crate::console::seg;
use crate::http::{ApiError, Http, Secret};
use crate::manifest::{AttrType, Attribute, Bucket, Collection, Database, Index, IndexType, Order, STRING_SIZE_MAX};
use crate::project::{Created, Method, ProjectApi};
use crate::term;
use anyhow::{Context, bail};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;
use std::sync::LazyLock;

/// The PocketBase server (`--url` wins).
pub const URL_ENV: &str = "POCKETBASE_URL";
/// A superuser token.
pub const TOKEN_ENV: &str = "POCKETBASE_TOKEN";
/// A superuser's email, with its password.
pub const EMAIL_ENV: &str = "POCKETBASE_ADMIN_EMAIL";
pub const PASSWORD_ENV: &str = "POCKETBASE_ADMIN_PASSWORD";
/// The database the collections go into.
pub const DATABASE_ID: &str = "main";
/// Records read per request (PocketBase allows up to 500).
pub const PAGE: usize = 200;
/// Largest file copied (larger ones are reported).
pub const MAX_FILE_BYTES: u64 = 512 * 1024 * 1024;
/// PocketBase's file size limit when a field sets none.
const DEFAULT_FILE_BYTES: u64 = 5 * 1024 * 1024;
/// Every phase, in order.
pub const PHASES: [&str; 4] = ["schema", "users", "data", "files"];
/// Fields of an auth collection that belong to the account, not the profile.
const AUTH_FIELDS: [&str; 6] = ["id", "password", "tokenKey", "email", "emailVisibility", "verified"];
/// Strings a text field holds when it sets no limit.
const URL_SIZE: i64 = 2048;
const EMAIL_SIZE: i64 = 320;
/// Ids of related records and files.
const ID_SIZE: i64 = 255;
/// The reason a user is not imported when its id or email is taken.
const TAKEN: &str = "its id or email is already used by another Zarpa user (an earlier sign-up, or the same email in \
                     another auth collection)";

static ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,35}$").expect("id regex"));
/// What may stand between quotes in a filter or SQL literal built here.
static SAFE_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{1,255}$").expect("safe id regex"));
static TABLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_]{1,255}$").expect("table regex"));
/// A file token in a URL a network error quotes.
static TOKEN_QS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"token=[^&)\s]*").expect("token regex"));
/// A quoted literal holding an `@` (an email) inside a rule.
static EMAIL_LITERAL: LazyLock<Regex> =
    // No whitespace or quote inside: a match never spans two literals.
    LazyLock::new(|| Regex::new(r#""[^"\s]*@[^"\s]*"|'[^'\s]*@[^'\s]*'"#).expect("email literal regex"));

/// The phases `--only` names (all when `None`), in dependency order.
pub fn phases(only: Option<&str>) -> Result<Vec<&'static str>, String> {
    let Some(list) = only else { return Ok(PHASES.to_vec()) };
    let mut out = Vec::new();
    for p in list.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let known = PHASES
            .iter()
            .find(|k| **k == p)
            .ok_or_else(|| format!("--only {}: use {}", term::line(p), PHASES.join(",")))?;
        if !out.contains(known) {
            out.push(*known);
        }
    }
    out.sort_by_key(|p| PHASES.iter().position(|k| k == p));
    Ok(out)
}

// ------------------------------------------------------------------ source

/// How the importer signs in to PocketBase.
pub enum Auth {
    Token(Secret),
    Password { email: String, password: Secret },
}

/// A PocketBase server, as a superuser.
pub struct Source {
    base: String,
    token: Secret,
    http: Http,
}

fn short(e: &ApiError) -> String {
    // PocketBase's messages are generic, but a record's validation errors
    // can quote data: only the status. A network error quotes the URL,
    // whose file token is a secret.
    if e.status == 0 {
        TOKEN_QS.replace_all(&e.message, "token=<redacted>").into_owned()
    } else {
        format!("PocketBase answered {}", e.status)
    }
}

fn src_err(what: &str) -> impl Fn(ApiError) -> anyhow::Error + '_ {
    move |e| anyhow::anyhow!("reading {what} from PocketBase: {}", short(&e))
}

impl Source {
    /// Signs in (`base` is `scheme://host[:port][/prefix]`).
    pub fn connect(base: &str, auth: Auth) -> anyhow::Result<Source> {
        let http = Http::new();
        let base = base.trim_end_matches('/').to_string();
        let token = match auth {
            Auth::Token(t) => t,
            Auth::Password { email, password } => {
                let rb = http
                    .client()
                    .post(format!("{base}/api/collections/_superusers/auth-with-password"))
                    .json(&json!({"identity": email, "password": password.expose()}));
                let v = match http.send(rb).and_then(crate::http::json) {
                    Ok(v) => v,
                    Err(e) if e.status == 404 => bail!(
                        "this PocketBase has no _superusers collection: zarpa imports from PocketBase 0.23 or newer \
                         (upgrade it first)"
                    ),
                    Err(e) if e.status == 0 => bail!("cannot reach PocketBase: {}", short(&e)),
                    Err(e) => bail!(
                        "PocketBase refused the superuser sign-in ({}): check {EMAIL_ENV} and the password",
                        e.status
                    ),
                };
                Secret::new(v.get("token").and_then(Value::as_str).context("PocketBase sent no token")?)
            }
        };
        Ok(Source { base, token, http })
    }

    fn send(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<&Value>,
    ) -> Result<reqwest::blocking::Response, ApiError> {
        let mut rb = self
            .http
            .client()
            .request(method, format!("{}{path}", self.base))
            .header(reqwest::header::AUTHORIZATION, self.token.expose());
        if !query.is_empty() {
            rb = rb.query(query);
        }
        if let Some(b) = body {
            rb = rb.json(b);
        }
        self.http.send(rb)
    }

    fn get(&self, path: &str, query: &[(&str, String)]) -> Result<Value, ApiError> {
        crate::http::json(self.send(Method::GET, path, query, None)?)
    }

    /// Every collection (system ones included; the plan skips them).
    pub fn collections(&self) -> anyhow::Result<Vec<PbCollection>> {
        let mut out = Vec::new();
        for page in 1..=1_000u32 {
            let v = self.get("/api/collections", &[("page", page.to_string()), ("perPage", "200".into())]).map_err(
                |e| match e.status {
                    401 | 403 => anyhow::anyhow!(
                        "PocketBase refused to list the collections ({}): the token must be a superuser's",
                        e.status
                    ),
                    _ => src_err("collections")(e),
                },
            )?;
            let items =
                v.get("items").and_then(Value::as_array).context("PocketBase's collection list has no items")?;
            for c in items {
                out.push(PbCollection::from_json(c)?);
            }
            let pages = v.get("totalPages").and_then(Value::as_u64).unwrap_or(1);
            if items.is_empty() || u64::from(page) >= pages {
                return Ok(out);
            }
        }
        bail!("PocketBase listed more than 1000 pages of collections")
    }

    /// Records of `coll` with an id after `after`, by id.
    pub fn records(&self, coll: &str, after: Option<&str>) -> anyhow::Result<Vec<Value>> {
        let mut query = vec![("perPage", PAGE.to_string()), ("sort", "id".into()), ("skipTotal", "1".into())];
        if let Some(a) = after {
            if !SAFE_ID.is_match(a) {
                bail!("record id {} cannot be used as a cursor", term::line(a));
            }
            query.push(("filter", format!("id>\"{a}\"")));
        }
        let v = self.get(&format!("/api/collections/{}/records", seg(coll)?), &query).map_err(src_err("records"))?;
        let items =
            v.get("items").and_then(Value::as_array).cloned().context("PocketBase's record list has no items")?;
        // A server that ignores the cursor would loop forever.
        if let (Some(a), Some(first)) = (after, items.first().and_then(|r| r.get("id")).and_then(Value::as_str))
            && first <= a
        {
            bail!("PocketBase answered records out of order (id {} after {})", term::line(first), term::line(a));
        }
        Ok(items)
    }

    /// How many records `coll` holds.
    pub fn total(&self, coll: &str) -> anyhow::Result<u64> {
        let v = self
            .get(&format!("/api/collections/{}/records", seg(coll)?), &[("perPage", "1".into())])
            .map_err(src_err("records"))?;
        Ok(v.get("totalItems").and_then(Value::as_u64).unwrap_or(0))
    }

    /// A read query through the superuser SQL API (PocketBase 0.39+).
    fn sql(&self, query: &str) -> Result<Value, ApiError> {
        crate::http::json(self.send(Method::POST, "/api/sql", &[], Some(&json!({"query": query})))?)
    }

    /// Streams a record file into an anonymous temporary file (removed when
    /// dropped): its handle and size. `Err` with a reason for a file larger
    /// than [`MAX_FILE_BYTES`] (refused before reading when the server says
    /// its size) or missing on the server.
    pub fn download(
        &self,
        coll_id: &str,
        record: &str,
        name: &str,
        protected: bool,
    ) -> anyhow::Result<Result<(std::fs::File, u64), String>> {
        use std::io::{Read as _, Seek as _};
        let too_large = || Ok(Err(format!("larger than {} MB", MAX_FILE_BYTES >> 20)));
        let mut query = Vec::new();
        if protected {
            let t = crate::http::json(
                self.send(Method::POST, "/api/files/token", &[], None).map_err(src_err("a file token"))?,
            )
            .map_err(src_err("a file token"))?;
            query.push(("token", t.get("token").and_then(Value::as_str).unwrap_or_default().to_string()));
        }
        let path = format!("/api/files/{}/{}/{}", seg(coll_id)?, seg(record)?, seg(name)?);
        let resp = match self.send(Method::GET, &path, &query, None) {
            Ok(r) => r,
            Err(e) if e.status == 404 => return Ok(Err("not found on PocketBase".into())),
            Err(e) => return Err(src_err("a file")(e)),
        };
        if resp.content_length().is_some_and(|n| n > MAX_FILE_BYTES) {
            return too_large();
        }
        let mut file = tempfile::tempfile().context("creating a temporary file")?;
        let n = std::io::copy(&mut resp.take(MAX_FILE_BYTES + 1), &mut file).map_err(|e| {
            anyhow::anyhow!("downloading a file: {}", TOKEN_QS.replace_all(&e.to_string(), "token=<redacted>"))
        })?;
        if n > MAX_FILE_BYTES {
            return too_large();
        }
        file.rewind()?;
        Ok(Ok((file, n)))
    }
}

// ------------------------------------------------------------- the schema

/// One field of a PocketBase collection (the options the import reads).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PbField {
    pub name: String,
    /// `text`, `number`, `bool`, `email`, `url`, `editor`, `date`,
    /// `autodate`, `select`, `json`, `file`, `relation`, `geoPoint`, `password`.
    pub kind: String,
    pub required: bool,
    /// Left out of API answers (it may be left out for superusers too).
    pub hidden: bool,
    pub max: i64,
    pub only_int: bool,
    pub max_select: u64,
    pub values: Vec<String>,
    /// Relation: the related collection's id.
    pub collection_id: String,
    /// File: served only with a file token.
    pub protected: bool,
    pub max_size: u64,
    /// Autodate: set on every update.
    pub on_update: bool,
}

impl PbField {
    pub fn from_json(v: &Value) -> PbField {
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
        let n = |k: &str| v.get(k).and_then(Value::as_f64).unwrap_or(0.0);
        let b = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
        PbField {
            name: s("name"),
            kind: s("type"),
            required: b("required"),
            hidden: b("hidden"),
            max: n("max") as i64,
            only_int: b("onlyInt"),
            max_select: n("maxSelect") as u64,
            values: v
                .get("values")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
            collection_id: s("collectionId"),
            protected: b("protected"),
            max_size: n("maxSize") as u64,
            on_update: b("onUpdate"),
        }
    }

    /// Several values (select, relation, file with `maxSelect` above 1).
    fn multi(&self) -> bool {
        self.max_select > 1
    }

    /// A value read directly from the database (SQL API or SQLite) in the
    /// shape the records API gives it.
    pub fn api_value(&self, v: Value) -> Value {
        let parsed = |s: &str| serde_json::from_str::<Value>(s).ok();
        match (self.kind.as_str(), v) {
            ("bool", Value::Number(n)) => json!(n.as_f64().is_some_and(|f| f != 0.0)),
            ("bool", Value::String(s)) => json!(matches!(s.as_str(), "1" | "true")),
            ("number", Value::String(s)) => s.parse::<f64>().map_or(Value::Null, |f| json!(f)),
            ("json" | "geoPoint", Value::String(s)) => parsed(&s).unwrap_or(Value::String(s)),
            ("select" | "relation" | "file", Value::String(s)) if self.multi() => {
                parsed(&s).filter(Value::is_array).unwrap_or(Value::String(s))
            }
            (_, v) => v,
        }
    }
}

/// A PocketBase collection.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PbCollection {
    pub id: String,
    pub name: String,
    /// `base`, `auth` or `view`.
    pub kind: String,
    pub system: bool,
    pub fields: Vec<PbField>,
    /// `CREATE [UNIQUE] INDEX …` statements.
    pub indexes: Vec<String>,
    /// The rules of [`RULES`] and, for auth collections, `authRule` and
    /// `manageRule`: `None` is locked (superusers only), `""` is everyone.
    pub rules: Vec<(&'static str, Option<String>)>,
    /// Auth: the fields people sign in with (`passwordAuth.identityFields`).
    pub identity_fields: Vec<String>,
}

/// The record rules and the permission each maps to.
pub const RULES: [(&str, &str); 5] = [
    ("listRule", "read"),
    ("viewRule", "read"),
    ("createRule", "create"),
    ("updateRule", "update"),
    ("deleteRule", "delete"),
];
const AUTH_RULES: [&str; 2] = ["authRule", "manageRule"];

impl PbCollection {
    pub fn from_json(v: &Value) -> anyhow::Result<PbCollection> {
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
        if v.get("fields").is_none() && v.get("schema").is_some() {
            bail!("this PocketBase is older than 0.23 (collections have a \"schema\"): upgrade it first, then import");
        }
        let strings = |p: &str| -> Vec<String> {
            v.pointer(p)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        };
        Ok(PbCollection {
            id: s("id"),
            name: s("name"),
            kind: s("type"),
            system: v.get("system").and_then(Value::as_bool).unwrap_or(false),
            fields: v.get("fields").and_then(Value::as_array).into_iter().flatten().map(PbField::from_json).collect(),
            indexes: strings("/indexes"),
            rules: RULES
                .iter()
                .map(|(r, _)| *r)
                .chain(AUTH_RULES)
                .map(|r| (r, v.get(r).and_then(Value::as_str).map(str::to_string)))
                .collect(),
            identity_fields: strings("/passwordAuth/identityFields"),
        })
    }

    pub fn is_auth(&self) -> bool {
        self.kind == "auth"
    }

    fn rule(&self, name: &str) -> Option<&str> {
        self.rules.iter().find(|(r, _)| *r == name).and_then(|(_, v)| v.as_deref())
    }

    /// An `updated` that changes on every write (a password change too):
    /// the only one a `--sqlite` copy can be checked against.
    fn has_updated(&self) -> bool {
        self.fields.iter().any(|f| f.name == "updated" && f.kind == "autodate" && f.on_update)
    }
}

/// What one field becomes.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    Attr(Attribute),
    /// `$createdAt` / `$updatedAt`.
    Date(&'static str),
    /// The account's (auth collections), or the record id.
    Account,
    /// Not imported, with the reason.
    Dropped(String),
}

/// A field's target and the note for the person, if any.
pub fn plan_field(
    f: &PbField,
    auth: bool,
    names: &BTreeMap<String, String>,
    collection: &str,
) -> (Target, Option<String>) {
    let at = |note: String| Some(format!("collection {collection}: field {}: {note}", f.name));
    if f.name == "id" || (auth && AUTH_FIELDS.contains(&f.name.as_str())) {
        return (Target::Account, None);
    }
    if f.kind == "autodate" && (f.name == "created" || f.name == "updated") {
        return (Target::Date(if f.name == "created" { "$createdAt" } else { "$updatedAt" }), None);
    }
    if !ID.is_match(&f.name) {
        let why = "its name is not a valid attribute key".to_string();
        return (Target::Dropped(why.clone()), at(why));
    }
    let attr = |kind: AttrType, size: Option<i64>, array: bool, required: bool| {
        Target::Attr(Attribute {
            key: f.name.clone(),
            kind,
            // A required attribute cannot be missing; a list never is.
            required: required && !array,
            array,
            size,
            default: None,
            min: None,
            max: None,
            elements: Vec::new(),
        })
    };
    let text = |limit: i64| if f.max > 0 { f.max.min(STRING_SIZE_MAX) } else { limit };
    let target = match f.kind.as_str() {
        "text" => attr(AttrType::String, Some(text(STRING_SIZE_MAX)), false, f.required),
        "email" => attr(AttrType::String, Some(EMAIL_SIZE), false, f.required),
        "url" => attr(AttrType::String, Some(URL_SIZE), false, f.required),
        "editor" => attr(AttrType::String, Some(STRING_SIZE_MAX), false, f.required),
        // PocketBase's required number is non-zero and required bool is
        // true: neither is "present", so neither is required on Zarpa.
        "number" => attr(if f.only_int { AttrType::Integer } else { AttrType::Float }, None, false, false),
        "bool" => attr(AttrType::Boolean, None, false, false),
        "date" | "autodate" => attr(AttrType::Datetime, None, false, f.required),
        "select" if !f.multi() && !f.values.is_empty() => {
            let mut t = attr(AttrType::Enum, None, false, f.required);
            if let Target::Attr(a) = &mut t {
                a.elements = f.values.clone();
            }
            t
        }
        "select" => {
            let size = f.values.iter().map(|v| v.chars().count() as i64).max().unwrap_or(0).clamp(1, 255);
            attr(AttrType::String, Some(if f.values.is_empty() { 255 } else { size }), f.multi(), f.required)
        }
        "json" | "geoPoint" => {
            let t = attr(AttrType::String, Some(STRING_SIZE_MAX), false, f.required);
            return (t, at("JSON kept as text: JSON.parse it in the code".into()));
        }
        "relation" => {
            let target = names.get(&f.collection_id).cloned().unwrap_or_else(|| f.collection_id.clone());
            let t = attr(AttrType::String, Some(ID_SIZE), f.multi(), f.required);
            let what = if f.multi() { "the plain ids" } else { "the plain id" };
            return (
                t,
                at(format!(
                    "relation to {target} kept as {what} (Zarpa has no relationship attributes): read the related \
                     document by id instead of expand"
                )),
            );
        }
        "file" => {
            let t = attr(AttrType::String, Some(ID_SIZE), f.multi(), f.required);
            let protected = if f.protected { "; the files were protected: set the bucket's permissions" } else { "" };
            return (
                t,
                at(format!(
                    "holds Zarpa file id(s) of bucket {collection} (storage.getFileView), not PocketBase file \
                     names{protected}"
                )),
            );
        }
        "password" => {
            let why = "a password field is not imported outside an auth collection".to_string();
            return (Target::Dropped(why.clone()), at(why));
        }
        other => {
            let why = format!("type {other} has no Zarpa attribute; not imported");
            return (Target::Dropped(why.clone()), at(why));
        }
    };
    (target, None)
}

/// What the import does with one collection.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Plan {
    pub source: PbCollection,
    /// Fields and their targets, in order.
    pub fields: Vec<(PbField, Target)>,
    pub indexes: Vec<Index>,
    /// Notes and suggested permissions for the checklist.
    pub notes: Vec<String>,
    /// Why the collection is not imported (view or system collection,
    /// invalid id).
    pub skipped: Option<String>,
}

impl Plan {
    pub fn name(&self) -> &str {
        &self.source.name
    }

    pub fn attributes(&self) -> Vec<Attribute> {
        self.fields
            .iter()
            .filter_map(|(_, t)| match t {
                Target::Attr(a) => Some(a.clone()),
                _ => None,
            })
            .collect()
    }

    /// A database collection is created (base collections, and auth
    /// collections with profile fields).
    pub fn has_documents(&self) -> bool {
        self.skipped.is_none() && (!self.source.is_auth() || !self.attributes().is_empty())
    }

    pub fn file_fields(&self) -> Vec<&PbField> {
        self.attr_fields().into_iter().filter(|f| f.kind == "file").collect()
    }

    /// Imported fields the API may leave out.
    pub fn hidden_fields(&self) -> Vec<&PbField> {
        self.attr_fields().into_iter().filter(|f| f.hidden && TABLE.is_match(&f.name)).collect()
    }

    fn attr_fields(&self) -> Vec<&PbField> {
        self.fields.iter().filter(|(_, t)| matches!(t, Target::Attr(_))).map(|(f, _)| f).collect()
    }
}

/// The plan of every collection.
pub fn plan(collections: &[PbCollection]) -> Vec<Plan> {
    let names: BTreeMap<String, String> = collections.iter().map(|c| (c.id.clone(), c.name.clone())).collect();
    let mut labels: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for c in collections.iter().filter(|c| !c.system && c.is_auth()) {
        labels.entry(label(&c.name)).or_default().push(&c.name);
    }
    collections
        .iter()
        .filter(|c| !c.system)
        .map(|c| {
            let mut p = Plan { source: c.clone(), ..Plan::default() };
            if c.kind == "view" {
                p.skipped =
                    Some("a view collection: views are not imported (rebuild it as a query or a function)".into());
                p.notes.push(format!("collection {}: {}", c.name, p.skipped.as_deref().unwrap_or_default()));
                return p;
            }
            if !ID.is_match(&c.name) {
                p.skipped = Some("its name is not a valid collection id".into());
                return p;
            }
            for f in &c.fields {
                let (t, note) = plan_field(f, c.is_auth(), &names, &c.name);
                p.notes.extend(note);
                p.fields.push((f.clone(), t));
            }
            let attrs = p.attributes();
            for sql in &c.indexes {
                match index(sql, &attrs, c.is_auth()) {
                    Ok(Some((ix, note))) => {
                        p.indexes.push(ix);
                        p.notes.extend(note.map(|n| format!("collection {}: {n}", c.name)));
                    }
                    Ok(None) => {}
                    Err(why) => {
                        p.notes.push(format!("collection {}: index not imported ({why}): {}", c.name, short_sql(sql)))
                    }
                }
            }
            p.notes.extend(rule_lines(c));
            if c.is_auth() {
                let l = label(&c.name);
                let shared = labels.get(&l).filter(|n| n.len() > 1).map(|n| {
                    format!(
                        " (shared with {}: tell them apart by id)",
                        n.iter().filter(|x| **x != c.name).cloned().collect::<Vec<_>>().join(", ")
                    )
                });
                p.notes.push(format!(
                    "auth collection {}: imported users carry the label {l}{}; people who sign up later do not get \
                     it unless the code adds it (users.updateLabels with a server key)",
                    c.name,
                    shared.unwrap_or_default()
                ));
                let others: Vec<&str> =
                    c.identity_fields.iter().map(String::as_str).filter(|f| *f != "email").collect();
                if !others.is_empty() {
                    p.notes.push(format!(
                        "auth collection {}: people could sign in with {}; Zarpa signs in with the email, so tell \
                         them",
                        c.name,
                        others.join(", ")
                    ));
                }
            }
            p
        })
        .collect()
}

/// The checklist lines of a collection's rules.
fn rule_lines(c: &PbCollection) -> Vec<String> {
    let shown = |name: &str| {
        c.rule(name).map_or_else(|| "null (locked)".to_string(), |v| format!("\"{}\"", short_sql(&redact(v))))
    };
    let mut out = vec![format!(
        "collection {}: listRule {} and viewRule {} → {}",
        c.name,
        shown("listRule"),
        shown("viewRule"),
        suggest_read(c.rule("listRule"), c.rule("viewRule"))
    )];
    for (rule, perm) in &RULES[2..] {
        out.push(format!("collection {}: {rule} {} → {}", c.name, shown(rule), suggest(perm, c.rule(rule))));
    }
    if c.is_auth() {
        let auth = match c.rule("authRule") {
            Some("") => "nothing to set: Zarpa lets every active user sign in".to_string(),
            None => "sign-in was locked: block these users on Zarpa (users.updateStatus) if it must stay so".into(),
            Some(_) => "no direct equivalent: Zarpa has no sign-in rule; block the users who must not sign in \
                        (users.updateStatus) or check it in a function"
                .into(),
        };
        out.push(format!("collection {}: authRule {} → {auth}", c.name, shown("authRule")));
        let manage = match c.rule("manageRule") {
            None => "nothing to set: on Zarpa only server keys manage other accounts".to_string(),
            Some(_) => "no direct equivalent: people who managed other accounts need a function that acts with a \
                        server key after checking them"
                .into(),
        };
        out.push(format!("collection {}: manageRule {} → {manage}", c.name, shown("manageRule")));
    }
    out
}

/// A rule's email literals as `"<redacted>"`: the checklist goes into the
/// state file, which never holds an email.
fn redact(rule: &str) -> String {
    EMAIL_LITERAL.replace_all(rule, "\"<redacted>\"").into_owned()
}

fn short_sql(s: &str) -> String {
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > 200 { format!("{}…", one.chars().take(200).collect::<String>()) } else { one }
}

static INDEX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?is)^\s*CREATE\s+(UNIQUE\s+)?INDEX\s+(?:IF\s+NOT\s+EXISTS\s+)?[`"\[]?([A-Za-z0-9_]+)[`"\]]?\s+ON\s+[`"\[]?[A-Za-z0-9_]+[`"\]]?\s*\((.+)\)\s*;?\s*$"#,
    )
    .expect("index regex")
});
/// `… WHERE col != ''`: empty values are left out on Zarpa, so on that
/// same column it is a plain index.
static NOT_EMPTY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)^(.*\))\s*WHERE\s+[`"\[]?([A-Za-z0-9_]+)[`"\]]?\s*!=\s*''\s*;?\s*$"#).expect("where regex")
});
static WHERE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bWHERE\b").expect("where regex"));

/// The Zarpa index of a `CREATE [UNIQUE] INDEX` statement, with a note
/// when it differs. `Ok(None)` for an index on one account field (Zarpa
/// keeps accounts unique itself) or on the id.
pub fn index(sql: &str, attrs: &[Attribute], auth: bool) -> Result<Option<(Index, Option<String>)>, String> {
    let (sql, not_empty) = match NOT_EMPTY.captures(sql) {
        Some(c) => (c[1].to_string(), Some(c[2].to_string())),
        None if WHERE_RE.is_match(sql) => return Err("a partial index (WHERE)".into()),
        None => (sql.to_string(), None),
    };
    let c = INDEX_RE.captures(&sql).ok_or("not a plain CREATE INDEX")?;
    let unique = c.get(1).is_some();
    let cols: Vec<&str> = c[3].split(',').collect();
    let (mut keys, mut orders, mut nocase) = (Vec::new(), Vec::new(), false);
    for col in &cols {
        let mut words = col.split_whitespace();
        let name = words.next().unwrap_or_default().trim_matches(|ch| matches!(ch, '`' | '"' | '[' | ']'));
        let upper = col.to_ascii_uppercase();
        let desc = upper.split_whitespace().any(|w| w == "DESC");
        nocase |= upper.contains("NOCASE");
        if let Some(w) = &not_empty
            && (cols.len() > 1 || w != name)
        {
            return Err("a partial index (WHERE)".into());
        }
        if auth && AUTH_FIELDS.contains(&name) {
            if cols.len() == 1 {
                return Ok(None);
            }
            return Err(format!("it includes the account field {name}"));
        }
        let key = match name {
            "created" => "$createdAt".to_string(),
            "updated" => "$updatedAt".to_string(),
            "id" if cols.len() == 1 => return Ok(None),
            n if attrs.iter().any(|a| a.key == n) => n.to_string(),
            n if TABLE.is_match(n) => return Err(format!("field {n} is not imported")),
            _ => return Err("an expression index".into()),
        };
        keys.push(key);
        orders.push(if desc { Order::Desc } else { Order::Asc });
    }
    let name = &c[2];
    let key = if ID.is_match(name) {
        name.to_string()
    } else {
        use sha2::{Digest, Sha256};
        let h: String = Sha256::digest(name.as_bytes()).iter().take(8).map(|b| format!("{b:02x}")).collect();
        format!("ix_{h}")
    };
    let note = nocase.then(|| {
        format!("index {key} ignored case (COLLATE NOCASE) on PocketBase and is case-sensitive on Zarpa: store the values in one case")
    });
    Ok(Some((
        Index { key, kind: if unique { IndexType::Unique } else { IndexType::Key }, attributes: keys, orders },
        note,
    )))
}

static OWNER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^([A-Za-z0-9_]+)(?:\.id)?\s*(\?)?=\s*@request\.auth\.id$|^@request\.auth\.id\s*(\?)?=\s*([A-Za-z0-9_]+)(?:\.id)?$")
        .expect("owner regex")
});
static SIGNED_IN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^@request\.auth\.id\s*!=\s*(""|'')$"#).expect("signed-in regex"));
static AUTH_COLLECTION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^@request\.auth\.collectionName\s*=\s*["']([A-Za-z0-9_]+)["']$"#).expect("collection regex")
});

/// Who a PocketBase rule lets in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Access {
    /// `null`: superusers only.
    Locked,
    /// `""`: everyone.
    Any,
    /// `@request.auth.id != ""`.
    Users,
    /// `@request.auth.collectionName = "x"`.
    Label(String),
    /// `field = @request.auth.id` (or `?=` for several users).
    Owner { field: String, many: bool },
    /// Anything else.
    Custom,
}

impl Access {
    /// How wide it is: comparable only between different ranks.
    fn rank(&self) -> u8 {
        match self {
            Access::Locked => 0,
            Access::Label(_) | Access::Owner { .. } | Access::Custom => 1,
            Access::Users => 2,
            Access::Any => 3,
        }
    }
}

pub fn classify(rule: Option<&str>) -> Access {
    let Some(rule) = rule else { return Access::Locked };
    if rule.trim().is_empty() {
        return Access::Any;
    }
    let clauses: Vec<&str> = rule
        .split("&&")
        .map(str::trim)
        .map(|c| c.trim_start_matches('(').trim_end_matches(')').trim())
        .filter(|c| !c.is_empty())
        .collect();
    // `@request.auth.id != ""` adds nothing to an owner or collection check.
    let rest: Vec<&str> = clauses.iter().copied().filter(|c| !SIGNED_IN.is_match(c)).collect();
    match rest.as_slice() {
        [] => Access::Users,
        [one] if AUTH_COLLECTION.is_match(one) => {
            Access::Label(label(&AUTH_COLLECTION.captures(one).expect("matched")[1]))
        }
        [one] if OWNER.is_match(one) => {
            let caps = OWNER.captures(one).expect("matched");
            let field = caps.get(1).or_else(|| caps.get(4)).map_or("", |m| m.as_str()).to_string();
            Access::Owner { field, many: caps.get(2).or_else(|| caps.get(3)).is_some() }
        }
        _ => Access::Custom,
    }
}

fn suggest_access(perm: &str, a: &Access) -> String {
    match a {
        Access::Locked => format!("grant no {perm} permission: only server keys reach it"),
        Access::Any => format!("{perm}(\"any\") (everyone, signed in or not)"),
        Access::Users => format!("{perm}(\"users\") (any signed-in user)"),
        Access::Label(l) => format!("{perm}(\"label:{l}\") (imported users carry their collection as a label)"),
        Access::Owner { field, .. } if perm == "create" => format!(
            "no bare create(\"users\") (it would let anyone create records for anyone): create them through a \
             function that sets {field} to the caller and, with document security on, gives the creator \
             read(\"user:<id>\"), update(\"user:<id>\") and delete(\"user:<id>\") on the document"
        ),
        Access::Owner { field, many } => {
            let each = if *many { format!("each user in {field}") } else { format!("the user in {field}") };
            format!("turn on document security and give {perm}(\"user:<id>\") on each document to {each}")
        }
        Access::Custom => format!(
            "no direct equivalent: express it with teams, labels or document permissions, or check it in a function \
             ({perm})"
        ),
    }
}

/// The Zarpa permission that matches a PocketBase rule for `perm`
/// (`create`, `update`, `delete`), as advice: rules are never applied.
pub fn suggest(perm: &str, rule: Option<&str>) -> String {
    suggest_access(perm, &classify(rule))
}

/// Zarpa's `read` both lists and views, so it is suggested from both rules
/// and never wider than either: the narrower one when they differ, and no
/// suggestion when they cannot be compared.
pub fn suggest_read(list: Option<&str>, view: Option<&str>) -> String {
    let (l, v) = (classify(list), classify(view));
    if l == v {
        return suggest_access("read", &l);
    }
    let narrow = if l.rank() <= v.rank() { &l } else { &v };
    if l.rank() == v.rank() || *narrow == Access::Custom {
        return "no direct equivalent: listRule and viewRule differ and Zarpa's read also lists; use document \
                permissions or read through a function"
            .into();
    }
    format!(
        "{} (the narrower of listRule and viewRule: Zarpa's read also lists, so the wider one is not kept)",
        suggest_access("read", narrow)
    )
}

/// The label an auth collection's users carry (letters and digits, at most 36).
pub fn label(collection: &str) -> String {
    collection.chars().filter(char::is_ascii_alphanumeric).take(36).collect()
}

/// The Zarpa id of a PocketBase record id: itself when valid, else a
/// mapped id (the same mapping for the record and every relation to it).
pub fn map_id(raw: &str) -> String {
    super::supabase::document_id(raw).0
}

/// The Zarpa file id of a record file: derived from where it lives, so the
/// `data` and `files` phases agree and a rerun finds the same id.
pub fn file_id(collection: &str, record: &str, name: &str) -> String {
    use sha2::{Digest, Sha256};
    let h = Sha256::digest(format!("{collection}\n{record}\n{name}").as_bytes());
    let hex: String = h.iter().take(17).map(|b| format!("{b:02x}")).collect();
    format!("f{hex}")
}

/// PocketBase's `2024-01-02 10:00:00.000Z` as ISO 8601.
fn iso_date(s: &str) -> String {
    s.replacen(' ', "T", 1)
}

/// A record as a Zarpa document; `Err` with the reason it cannot be one
/// (the reason names fields, never values).
pub fn to_document(p: &Plan, record: &Value) -> Result<Value, String> {
    let raw_id = record.get("id").and_then(Value::as_str).ok_or("the record has no id")?;
    let mut doc = Map::new();
    doc.insert("$id".into(), json!(map_id(raw_id)));
    for (f, t) in &p.fields {
        let v = record.get(&f.name).unwrap_or(&Value::Null);
        match t {
            Target::Date(k) => {
                if let Some(s) = v.as_str().filter(|s| !s.is_empty()) {
                    doc.insert((*k).into(), json!(iso_date(s)));
                }
            }
            Target::Attr(a) => {
                let value = match (f.kind.as_str(), v) {
                    (_, Value::Null) => continue,
                    (_, Value::String(s)) if s.is_empty() => continue,
                    ("date" | "autodate", Value::String(s)) => json!(iso_date(s)),
                    ("json" | "geoPoint", v) => json!(v.to_string()),
                    ("relation", Value::String(s)) => json!(map_id(s)),
                    ("relation", Value::Array(ids)) => {
                        json!(ids.iter().filter_map(Value::as_str).map(map_id).collect::<Vec<_>>())
                    }
                    ("file", Value::String(s)) => json!(file_id(p.name(), raw_id, s)),
                    ("file", Value::Array(names)) => json!(
                        names
                            .iter()
                            .filter_map(Value::as_str)
                            .map(|n| file_id(p.name(), raw_id, n))
                            .collect::<Vec<_>>()
                    ),
                    // One value of a field that became a list, or the reverse.
                    (_, Value::String(s)) if a.array => json!([s]),
                    (_, Value::Array(items)) if !a.array => match items.first() {
                        Some(first) if items.len() == 1 => first.clone(),
                        None => continue,
                        Some(_) => return Err(format!("field {} holds several values", f.name)),
                    },
                    (_, v) => v.clone(),
                };
                if let (Some(size), Some(s)) = (a.size, value.as_str())
                    && s.chars().count() as i64 > size
                {
                    return Err(format!("field {} is longer than {size} characters", f.name));
                }
                doc.insert(a.key.clone(), value);
            }
            Target::Account | Target::Dropped(_) => {}
        }
    }
    Ok(Value::Object(doc))
}

// --------------------------------------------- what the API does not give

/// Where values the records API does not give (password hashes, hidden
/// fields) are read from.
pub enum Direct {
    /// A copy of PocketBase's `data.db`, opened read-only and immutable.
    Sqlite(rusqlite::Connection),
    /// The superuser SQL API (PocketBase 0.39+).
    Api,
    /// None: users are created without a password, hidden fields may not
    /// arrive (the reason).
    Unavailable(String),
}

/// One row read directly: its `updated` (empty when the collection has
/// none) and the columns asked for.
#[derive(Debug, Clone, Default)]
pub struct Row {
    pub updated: String,
    pub values: Map<String, Value>,
}

fn sql_value(v: rusqlite::types::ValueRef<'_>) -> Value {
    use rusqlite::types::ValueRef;
    match v {
        ValueRef::Integer(i) => json!(i),
        ValueRef::Real(f) => json!(f),
        ValueRef::Text(t) => json!(String::from_utf8_lossy(t)),
        ValueRef::Null | ValueRef::Blob(_) => Value::Null,
    }
}

impl Direct {
    /// Opens `path` as `file:…?mode=ro&immutable=1` with `query_only`:
    /// nothing is written, no `-wal` or `-shm` file is created, and a live
    /// database's uncheckpointed changes are not seen (records whose
    /// `updated` differs then get no hash). Point it at a consistent copy
    /// (`sqlite3 data.db ".backup copy.db"`, a PocketBase backup) or the
    /// file of a stopped PocketBase.
    pub fn open_sqlite(path: &Path) -> anyhow::Result<Direct> {
        use rusqlite::OpenFlags;
        let meta = std::fs::metadata(path).with_context(|| format!("cannot read {}", path.display()))?;
        if !meta.is_file() {
            bail!("{} is not a file (pass a copy of PocketBase's pb_data/data.db)", path.display());
        }
        let abs = std::path::absolute(path)?;
        let mut uri = url::Url::from_file_path(&abs)
            .map_err(|()| anyhow::anyhow!("{} cannot be opened as a SQLite URI", path.display()))?;
        uri.set_query(Some("mode=ro&immutable=1"));
        let conn = rusqlite::Connection::open_with_flags(
            uri.as_str(),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .with_context(|| format!("cannot open {} as SQLite", path.display()))?;
        conn.execute_batch("PRAGMA query_only = 1;")?;
        let ok: i64 = conn
            .query_row("SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = '_collections'", [], |r| {
                r.get(0)
            })
            .with_context(|| format!("{} is not a SQLite database", path.display()))?;
        if ok == 0 {
            bail!("{} is not a PocketBase data.db (it has no _collections table)", path.display());
        }
        Ok(Direct::Sqlite(conn))
    }

    /// A warning when a non-empty `-wal` file sits beside `path`: it is a
    /// live (or uncleanly copied) database, whose recent changes the
    /// immutable open does not see, and which can be read torn while
    /// PocketBase writes.
    pub fn wal_warning(path: &Path) -> Option<String> {
        let mut wal = path.as_os_str().to_owned();
        wal.push("-wal");
        let n = std::fs::metadata(&wal).map_or(0, |m| m.len());
        (n > 0).then(|| {
            format!(
                "warning: {}-wal holds changes not in {}: this looks like a live database. Point --sqlite at a \
                 consistent copy (sqlite3 data.db \".backup copy.db\", or a PocketBase backup) or at a stopped \
                 PocketBase; users changed since then get no password",
                path.display(),
                path.display()
            )
        })
    }

    /// The SQL API when this PocketBase has it, else unavailable.
    pub fn probe(src: &Source) -> Direct {
        match src.sql("SELECT 1") {
            Ok(_) => Direct::Api,
            Err(e) => Direct::Unavailable(format!(
                "PocketBase does not answer its SQL API here ({}; it is in 0.39+): pass --sqlite with a copy of \
                 pb_data/data.db to keep passwords and hidden fields",
                if e.status == 0 { e.kind } else { e.status.to_string() }
            )),
        }
    }

    pub fn available(&self) -> bool {
        !matches!(self, Direct::Unavailable(_))
    }

    pub fn describe(&self) -> String {
        match self {
            Direct::Sqlite(_) => {
                "with their bcrypt password hashes from --sqlite (only where the copy is as new as the record)".into()
            }
            Direct::Api => "with their bcrypt password hashes (through the superuser SQL API)".into(),
            Direct::Unavailable(why) => format!("WITHOUT passwords: they must reset them ({why})"),
        }
    }

    /// Checks a `--sqlite` file holds these collections (the same
    /// PocketBase), before anything is copied.
    pub fn check(&self, collections: &[&PbCollection]) -> anyhow::Result<()> {
        let Direct::Sqlite(conn) = self else { return Ok(()) };
        for c in collections {
            let n: i64 = conn.query_row("SELECT count(*) FROM _collections WHERE id = ?1", [&c.id], |r| r.get(0))?;
            if n == 0 {
                bail!(
                    "the --sqlite file has no collection {} ({}): it is not this PocketBase's data.db",
                    term::line(&c.name),
                    term::line(&c.id)
                );
            }
        }
        Ok(())
    }

    /// `columns` of the records `ids` of `coll`, by id (ids not found, or
    /// unsafe to quote, are missing).
    pub fn rows(
        &self,
        src: &Source,
        coll: &PbCollection,
        columns: &[&str],
        ids: &[&str],
    ) -> anyhow::Result<BTreeMap<String, Row>> {
        let ids: Vec<&str> = ids.iter().copied().filter(|i| SAFE_ID.is_match(i)).collect();
        let columns: Vec<&str> = columns.iter().copied().filter(|c| TABLE.is_match(c)).collect();
        let mut out = BTreeMap::new();
        if ids.is_empty() || columns.is_empty() || !TABLE.is_match(&coll.name) {
            return Ok(out);
        }
        // The table, the columns and the ids were checked against strict
        // patterns above, so neither quoting can be broken out of.
        let updated = if coll.has_updated() { "\"updated\"" } else { "''" };
        let cols = columns.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(", ");
        let select = format!("SELECT id, {updated}, {cols} FROM \"{}\" WHERE id IN", coll.name);
        let mut push = |cells: Vec<Value>| {
            let mut it = cells.into_iter();
            let id = it.next().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
            let updated = it.next().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
            let values = columns.iter().map(|c| (c.to_string(), it.next().unwrap_or(Value::Null))).collect();
            out.insert(id, Row { updated, values });
        };
        match self {
            Direct::Unavailable(_) => {}
            Direct::Sqlite(conn) => {
                let marks = vec!["?"; ids.len()].join(",");
                let mut st = conn.prepare(&format!("{select} ({marks})"))?;
                let n = columns.len() + 2;
                let mut rows = st.query(rusqlite::params_from_iter(ids.iter()))?;
                while let Some(r) = rows.next()? {
                    push((0..n).map(|i| r.get_ref(i).map_or(Value::Null, sql_value)).collect());
                }
            }
            Direct::Api => {
                let list = ids.iter().map(|i| format!("'{i}'")).collect::<Vec<_>>().join(",");
                let v = src.sql(&format!("{select} ({list})")).map_err(src_err("fields through the SQL API"))?;
                for row in v.get("rows").and_then(Value::as_array).into_iter().flatten() {
                    push(row.as_array().cloned().unwrap_or_default());
                }
            }
        }
        Ok(out)
    }

    /// Whether a row read directly is the record the API gave: always for
    /// the live SQL API; for a `--sqlite` copy only when both carry the
    /// same, non-empty `updated` (an older copy could hold an old password).
    pub fn fresh(&self, row: &Row, api_updated: &str) -> bool {
        match self {
            Direct::Api => true,
            Direct::Sqlite(_) => !api_updated.is_empty() && row.updated.trim() == api_updated.trim(),
            Direct::Unavailable(_) => false,
        }
    }
}

/// A bcrypt hash the engine takes: `$2a$`/`$2b$`/`$2x$`/`$2y$`, 60
/// characters, cost 4 to 15.
pub fn bcrypt(h: &str) -> bool {
    let b = h.as_bytes();
    h.len() == 60
        && h.is_ascii()
        && matches!(&b[..4], b"$2a$" | b"$2b$" | b"$2x$" | b"$2y$")
        && b[6] == b'$'
        && h[4..6].parse::<u32>().is_ok_and(|c| (4..=15).contains(&c))
}

/// Whether Zarpa's user `uid` is the one being imported: it exists and,
/// when the record has an email, holds that email. `409` on create means
/// the id **or** the email is taken, so this tells them apart.
/// A record without an email matches only a Zarpa user without one. The
/// user is returned (its labels are merged, never replaced).
fn same_user(dst: &ProjectApi, uid: &str, email: Option<&str>) -> anyhow::Result<Result<Option<Value>, String>> {
    match dst.get_opt(&format!("/users/{}", seg(uid)?)) {
        Ok(Some(u)) => {
            let theirs = u.get("email").and_then(Value::as_str).filter(|z| !z.is_empty());
            let same = match (email, theirs) {
                (Some(e), Some(z)) => z.eq_ignore_ascii_case(e),
                (None, None) => true,
                _ => false,
            };
            Ok(Ok(same.then_some(u)))
        }
        Ok(None) => Ok(Ok(None)),
        Err(e) => Ok(Err(target_failure(&e)?)),
    }
}

/// `labels` with `tag` added, or `None` when it is already there.
pub fn merged_labels(labels: Option<&Value>, tag: &str) -> Option<Vec<String>> {
    let mut out: Vec<String> =
        labels.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
    if out.iter().any(|l| l == tag) {
        return None;
    }
    out.push(tag.to_string());
    Some(out)
}

// ----------------------------------------------------------- the dry run

/// What the source holds, for the dry run and the import.
pub struct Inventory {
    pub plans: Vec<Plan>,
    /// Records per collection name.
    pub totals: BTreeMap<String, u64>,
    pub direct: Direct,
    /// Emails held by users of more than one auth collection.
    pub shared_emails: usize,
}

pub fn inventory(src: &Source, phases: &[&str], sqlite: Option<Direct>) -> anyhow::Result<Inventory> {
    let mut plans = plan(&src.collections()?);
    let mut totals = BTreeMap::new();
    for p in plans.iter().filter(|p| p.skipped.is_none()) {
        totals.insert(p.name().to_string(), src.total(p.name())?);
    }
    let hidden = plans.iter().any(|p| p.has_documents() && !p.hidden_fields().is_empty());
    let direct = match sqlite {
        Some(d) => d,
        None if phases.contains(&"users") || (phases.contains(&"data") && hidden) => Direct::probe(src),
        None => Direct::Unavailable("not needed by the parts run".into()),
    };
    let live: Vec<&PbCollection> = plans.iter().filter(|p| p.skipped.is_none()).map(|p| &p.source).collect();
    direct.check(&live)?;
    if !direct.available() {
        for p in plans.iter_mut().filter(|p| p.has_documents()) {
            let names: Vec<String> = p.hidden_fields().iter().map(|f| f.name.clone()).collect();
            for n in names {
                p.notes.push(format!(
                    "collection {}: field {n} is hidden: if PocketBase leaves it out of its answers its values are \
                     not imported (the report says so); use PocketBase 0.39+ or --sqlite to read it",
                    p.name()
                ));
            }
        }
    }
    let auth: Vec<&Plan> = plans.iter().filter(|p| p.skipped.is_none() && p.source.is_auth()).collect();
    let mut shared_emails = 0;
    if phases.contains(&"users") && auth.len() > 1 {
        // In memory only, lowercased; never printed.
        let mut seen: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();
        for (i, p) in auth.iter().enumerate() {
            let mut after: Option<String> = None;
            loop {
                let page = src.records(p.name(), after.as_deref())?;
                for r in &page {
                    if let Some(e) = r.get("email").and_then(Value::as_str).filter(|e| !e.is_empty()) {
                        seen.entry(e.to_lowercase()).or_default().insert(i);
                    }
                }
                after = page.last().and_then(|r| r.get("id")).and_then(Value::as_str).map(str::to_string);
                if page.len() < PAGE {
                    break;
                }
            }
        }
        shared_emails = seen.values().filter(|s| s.len() > 1).count();
    }
    Ok(Inventory { plans, totals, direct, shared_emails })
}

pub fn print_inventory(inv: &Inventory, phases: &[&str], out: &mut dyn Write) -> std::io::Result<()> {
    writeln!(out, "The import would copy ({}):", phases.join(", "))?;
    for p in &inv.plans {
        let name = term::line(p.name());
        if let Some(why) = &p.skipped {
            writeln!(out, "  collection {name}: skipped ({})", term::line(why))?;
            continue;
        }
        let n = inv.totals.get(p.name()).copied().unwrap_or(0);
        if p.source.is_auth() {
            writeln!(out, "  auth collection {name}: {n} user(s), {}", term::line(&inv.direct.describe()))?;
        }
        if p.has_documents() {
            writeln!(out, "  collection {name} → collection {name}: {n} document(s)")?;
            for (f, t) in &p.fields {
                let to = match t {
                    Target::Attr(a) => {
                        let list = if a.array { "[]" } else { "" };
                        let hidden = match (f.hidden, inv.direct.available()) {
                            (false, _) => "",
                            (true, true) => " (hidden: read directly)",
                            (true, false) => " (hidden: may not arrive)",
                        };
                        format!("{}{list}{hidden}", a.kind.as_str())
                    }
                    Target::Date(k) => (*k).to_string(),
                    Target::Account => continue,
                    Target::Dropped(_) => "not imported".into(),
                };
                writeln!(out, "    {} ({}) → {to}", term::line(&f.name), term::line(&f.kind))?;
            }
            let unique = p.indexes.iter().filter(|i| i.kind == IndexType::Unique).count();
            if !p.indexes.is_empty() {
                writeln!(out, "    {} index(es), {unique} unique", p.indexes.len())?;
            }
            if !p.file_fields().is_empty() {
                writeln!(out, "    files → bucket {name}")?;
            }
        }
    }
    if inv.shared_emails > 0 {
        writeln!(
            out,
            "  {} email(s) belong to users of more than one auth collection: Zarpa has one account per email, so \
             only the first is imported and the others are reported",
            inv.shared_emails
        )?;
    }
    writeln!(out, "Stop writes to PocketBase while it runs: records created meanwhile can be missed.")?;
    let notes: Vec<&String> = inv.plans.iter().flat_map(|p| &p.notes).collect();
    if !notes.is_empty() {
        writeln!(out, "to do by hand after the import (API rules are not translated):")?;
        for n in notes {
            writeln!(out, "  - {}", term::line(n))?;
        }
    }
    Ok(())
}

// ------------------------------------------------------------- the import

/// Runs the phases, saving the state into `dir` after each page.
pub fn run(
    src: &Source,
    dst: &ProjectApi,
    dir: &Path,
    state: &mut State,
    phases: &[&str],
    inv: &Inventory,
    out: &mut dyn Write,
) -> anyhow::Result<()> {
    for phase in phases {
        if state.done.contains(*phase) {
            writeln!(out, "{phase}: done in an earlier run")?;
            continue;
        }
        match *phase {
            "schema" => schema(dst, state, &inv.plans)?,
            "users" => users(src, dst, dir, state, &inv.plans, &inv.direct)?,
            "data" => data(src, dst, dir, state, &inv.plans, &inv.direct)?,
            "files" => files(src, dst, dir, state, &inv.plans)?,
            _ => {}
        }
        state.done.insert((*phase).to_string());
        state.save(dir)?;
        writeln!(out, "{phase}: done")?;
    }
    for n in inv.plans.iter().flat_map(|p| &p.notes) {
        if !state.checklist.contains(n) {
            state.checklist.push(n.clone());
        }
    }
    Ok(())
}

fn schema(dst: &ProjectApi, state: &mut State, plans: &[Plan]) -> anyhow::Result<()> {
    tally(
        state,
        "databases",
        dst.create_database(&Database { id: DATABASE_ID.into(), name: "Main".into() }),
        "database main",
    )?;
    for p in plans {
        if let Some(why) = &p.skipped {
            if p.source.kind != "view" {
                state.fail(format!("collection {}", p.name()), why.clone());
            }
            continue;
        }
        if !p.has_documents() {
            continue;
        }
        let attrs = p.attributes();
        let c = Collection {
            id: p.name().to_string(),
            name: p.name().to_string(),
            public: false,
            // Only server keys reach it until permissions are set: the
            // checklist says what each rule allowed.
            document_security: false,
            permissions: Vec::new(),
            attributes: attrs.clone(),
            indexes: p.indexes.clone(),
        };
        let item = format!("collection {}", p.name());
        if !tally(state, "collections", dst.create_collection(DATABASE_ID, &c), &item)? {
            continue;
        }
        for a in &attrs {
            tally(state, "attributes", dst.create_attribute(DATABASE_ID, p.name(), a), &format!("{item}.{}", a.key))?;
        }
        for ix in &p.indexes {
            tally(state, "indexes", dst.create_index(DATABASE_ID, p.name(), ix), &format!("{item} index {}", ix.key))?;
        }
        let files = p.file_fields();
        if !files.is_empty() {
            let largest = files.iter().map(|f| if f.max_size > 0 { f.max_size } else { DEFAULT_FILE_BYTES }).max();
            let b = Bucket {
                id: p.name().to_string(),
                name: p.name().to_string(),
                public: false,
                file_security: false,
                permissions: Vec::new(),
                maximum_file_size: largest.unwrap_or(DEFAULT_FILE_BYTES).min(MAX_FILE_BYTES),
                allowed_file_extensions: Vec::new(),
            };
            tally(state, "buckets", dst.create_bucket(&b), &format!("bucket {}", p.name()))?;
        }
    }
    Ok(())
}

/// Reads `coll` page by page from the state's cursor `key`, calling `each`
/// per page, saving the cursor after each page.
fn paged(
    src: &Source,
    dir: &Path,
    state: &mut State,
    key: &str,
    coll: &str,
    mut each: impl FnMut(&mut State, &[Value]) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    loop {
        let after = state.cursors.get(key).cloned();
        let page = src.records(coll, after.as_deref())?;
        each(state, &page)?;
        if let Some(last) = page.last().and_then(|r| r.get("id")).and_then(Value::as_str) {
            state.cursors.insert(key.to_string(), last.to_string());
        }
        state.save(dir)?;
        if page.len() < PAGE {
            return Ok(());
        }
    }
}

fn ids_of(page: &[Value]) -> Vec<&str> {
    page.iter().filter_map(|r| r.get("id").and_then(Value::as_str)).collect()
}

fn text<'a>(r: &'a Value, k: &str) -> Option<&'a str> {
    r.get(k).and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn users(
    src: &Source,
    dst: &ProjectApi,
    dir: &Path,
    state: &mut State,
    plans: &[Plan],
    direct: &Direct,
) -> anyhow::Result<()> {
    for p in plans.iter().filter(|p| p.skipped.is_none() && p.source.is_auth()) {
        let coll = p.name();
        let key = format!("users/{coll}");
        let missing = format!("users/{coll} without password");
        let stale = format!("users/{coll} stale in --sqlite");
        let named = p.source.fields.iter().any(|f| f.name == "name" && f.kind == "text");
        let tag = label(coll);
        paged(src, dir, state, &key, coll, |state, page| {
            let rows = direct.rows(src, &p.source, &["password"], &ids_of(page))?;
            for r in page {
                let raw = r.get("id").and_then(Value::as_str).unwrap_or_default();
                let uid = map_id(raw);
                let item = format!("user {uid}");
                state.count(&key).read += 1;
                // Checksum of ids and dates only: no email, no hash.
                let created = r.get("created").and_then(Value::as_str).unwrap_or_default();
                add_checksum(state.count(&key), format!("{uid}|{created}").as_bytes());
                let email = text(r, "email");
                let row = rows.get(raw);
                let fresh = row.is_some_and(|row| direct.fresh(row, text(r, "updated").unwrap_or_default()));
                let is_stale = row.is_some() && !fresh;
                let hash = row
                    .filter(|_| fresh)
                    .and_then(|row| row.values.get("password"))
                    .and_then(Value::as_str)
                    .filter(|h| bcrypt(h));
                let mut body = json!({"userId": uid});
                if let Some(e) = email {
                    body["email"] = json!(e);
                }
                if let Some(n) = text(r, "name").filter(|_| named) {
                    body["name"] = json!(n.chars().take(128).collect::<String>());
                }
                // The hash route needs an email; without one, no password.
                let route = match hash.filter(|_| email.is_some()) {
                    Some(h) => {
                        body["password"] = json!(h);
                        "/users/bcrypt"
                    }
                    None => "/users",
                };
                // The user Zarpa already had (its labels are kept), or none.
                let (created, existing) = match dst.create_at(route, &body) {
                    Ok(Created::New) => {
                        state.count(&key).imported += 1;
                        (true, None)
                    }
                    Ok(Created::Existed) => match same_user(dst, &uid, email)? {
                        Ok(Some(u)) => {
                            state.count(&key).existed += 1;
                            (false, Some(u))
                        }
                        Ok(None) => {
                            state.count(&key).failed += 1;
                            state.fail(item, TAKEN);
                            continue;
                        }
                        Err(reason) => {
                            state.count(&key).failed += 1;
                            state.fail(item, reason);
                            continue;
                        }
                    },
                    Err(e) => {
                        let reason = target_failure(&e)?;
                        state.count(&key).failed += 1;
                        state.fail(item, reason);
                        continue;
                    }
                };
                if created && !route.ends_with("bcrypt") {
                    state.count(&missing).imported += 1;
                    if is_stale {
                        state.count(&stale).imported += 1;
                    }
                }
                // Label and verification again for an existing user too: a
                // run that stopped may have missed them. The label is added
                // to the user's labels, never replacing ones set on Zarpa.
                let path = format!("/users/{}", seg(&uid)?);
                let mut extra = match merged_labels(existing.as_ref().and_then(|u| u.get("labels")), &tag) {
                    Some(labels) => {
                        dst.call(Method::PUT, &format!("{path}/labels"), &json!({"labels": labels})).map(drop)
                    }
                    None => Ok(()),
                };
                if r.get("verified") == Some(&Value::Bool(true)) {
                    extra = extra.and_then(|()| {
                        dst.call(Method::PATCH, &format!("{path}/verification"), &json!({"emailVerification": true}))
                            .map(drop)
                    });
                }
                if let Err(e) = extra {
                    let reason = target_failure(&e)?;
                    state.fail(format!("user {uid} (label or verification)"), reason);
                }
            }
            Ok(())
        })?;
        let n = state.counts.get(&missing).map_or(0, |c| c.imported);
        let old = state.counts.get(&stale).map_or(0, |c| c.imported);
        let prefix = format!("auth collection {coll}: ");
        state.checklist.retain(|l| !(l.starts_with(&prefix) && l.contains("must reset")));
        if n > 0 {
            let why = if old > 0 {
                format!(
                    " ({old} because the --sqlite copy is older than the record: stale backup, reset needed; use a \
                     fresh copy to keep them)"
                )
            } else {
                String::new()
            };
            state.checklist.push(format!(
                "{prefix}{n} user(s) have no password on Zarpa and must reset it (account.createRecovery){why}; \
                 PocketBase 0.39+ or --sqlite with a current copy of pb_data/data.db keeps passwords"
            ));
        }
    }
    Ok(())
}

fn data(
    src: &Source,
    dst: &ProjectApi,
    dir: &Path,
    state: &mut State,
    plans: &[Plan],
    direct: &Direct,
) -> anyhow::Result<()> {
    for p in plans.iter().filter(|p| p.has_documents()) {
        let key = format!("documents/{}", p.name());
        let hidden = p.hidden_fields();
        let columns: Vec<&str> = hidden.iter().map(|f| f.name.as_str()).collect();
        let mut not_arrived: BTreeSet<String> = BTreeSet::new();
        paged(src, dir, state, &key, p.name(), |state, page| {
            let rows = if columns.is_empty() {
                BTreeMap::new()
            } else {
                direct.rows(src, &p.source, &columns, &ids_of(page))?
            };
            for r in page {
                let raw = r.get("id").and_then(Value::as_str).unwrap_or_default();
                let uid = map_id(raw);
                state.count(&key).read += 1;
                add_checksum(state.count(&key), r.to_string().as_bytes());
                let item = format!("record {}/{uid}", p.name());
                let mut record = r.clone();
                match rows.get(raw) {
                    Some(row) if direct.fresh(row, text(r, "updated").unwrap_or_default()) => {
                        for f in &hidden {
                            let v = row.values.get(&f.name).cloned().unwrap_or(Value::Null);
                            record[f.name.as_str()] = f.api_value(v);
                        }
                    }
                    Some(_) => state.fail(
                        format!("{item} (hidden fields)"),
                        "the --sqlite copy is older than the record: its hidden fields were not imported",
                    ),
                    None => {
                        not_arrived.extend(hidden.iter().filter(|f| r.get(&f.name).is_none()).map(|f| f.name.clone()))
                    }
                }
                // A profile document only for a user Zarpa has.
                if p.source.is_auth() {
                    match same_user(dst, &uid, text(r, "email"))? {
                        Ok(Some(_)) => {}
                        Ok(None) => {
                            state.count(&key).failed += 1;
                            state.fail(item, "no Zarpa user with this id and email (see the users part)");
                            continue;
                        }
                        Err(reason) => {
                            state.count(&key).failed += 1;
                            state.fail(item, reason);
                            continue;
                        }
                    }
                }
                match to_document(p, &record) {
                    Ok(doc) => {
                        tally(state, &key, dst.create_document(DATABASE_ID, p.name(), &doc), &item)?;
                    }
                    Err(why) => {
                        state.count(&key).failed += 1;
                        state.fail(item, why);
                    }
                }
            }
            Ok(())
        })?;
        if !not_arrived.is_empty() {
            let line = format!(
                "collection {}: hidden field(s) {} were not in PocketBase's answers, so their values were not \
                 imported: run the data part again with PocketBase 0.39+ or --sqlite",
                p.name(),
                not_arrived.into_iter().collect::<Vec<_>>().join(", ")
            );
            if !state.checklist.contains(&line) {
                state.checklist.push(line);
            }
        }
    }
    Ok(())
}

fn files(src: &Source, dst: &ProjectApi, dir: &Path, state: &mut State, plans: &[Plan]) -> anyhow::Result<()> {
    for p in plans.iter().filter(|p| p.has_documents() && !p.file_fields().is_empty()) {
        let key = format!("files/{}", p.name());
        let fields = p.file_fields();
        paged(src, dir, state, &key, p.name(), |state, page| {
            for r in page {
                let raw = r.get("id").and_then(Value::as_str).unwrap_or_default();
                for f in &fields {
                    let names: Vec<&str> = match r.get(&f.name) {
                        Some(Value::String(s)) if !s.is_empty() => vec![s.as_str()],
                        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).collect(),
                        _ => Vec::new(),
                    };
                    for name in names {
                        let fid = file_id(p.name(), raw, name);
                        let item = format!("file {}/{fid}", p.name());
                        state.count(&key).read += 1;
                        add_checksum(state.count(&key), fid.as_bytes());
                        let (mut file, size) = match src.download(&p.source.id, raw, name, f.protected)? {
                            Ok(d) => d,
                            Err(why) => {
                                state.count(&key).failed += 1;
                                state.fail(item, why);
                                continue;
                            }
                        };
                        tally(state, &key, dst.upload_file_from(p.name(), &fid, name, &mut file, size, &[]), &item)?;
                    }
                }
            }
            Ok(())
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(v: Value) -> PbField {
        PbField::from_json(&v)
    }

    fn attr_of(v: Value) -> Attribute {
        let names = BTreeMap::from([("pbc_users".to_string(), "users".to_string())]);
        match plan_field(&field(v), false, &names, "posts").0 {
            Target::Attr(a) => a,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn field_types_map_to_attributes() {
        let a = attr_of(json!({"name": "title", "type": "text", "max": 120, "required": true}));
        assert_eq!((a.kind, a.size, a.required, a.array), (AttrType::String, Some(120), true, false));
        assert_eq!(attr_of(json!({"name": "body", "type": "text"})).size, Some(STRING_SIZE_MAX));
        for t in ["email", "url", "editor"] {
            assert_eq!(attr_of(json!({"name": "x", "type": t})).kind, AttrType::String, "{t}");
        }
        assert_eq!(attr_of(json!({"name": "n", "type": "number", "onlyInt": true})).kind, AttrType::Integer);
        let price = attr_of(json!({"name": "n", "type": "number", "required": true}));
        assert_eq!((price.kind, price.required), (AttrType::Float, false), "a required number may be 0");
        assert!(!attr_of(json!({"name": "b", "type": "bool", "required": true})).required);
        assert_eq!(attr_of(json!({"name": "d", "type": "date"})).kind, AttrType::Datetime);
        let one = attr_of(json!({"name": "s", "type": "select", "maxSelect": 1, "values": ["draft", "live"]}));
        assert_eq!((one.kind, one.elements.clone()), (AttrType::Enum, vec!["draft".into(), "live".into()]));
        let many = attr_of(json!({"name": "tags", "type": "select", "maxSelect": 3, "values": ["a", "bbb"]}));
        assert_eq!((many.kind, many.array, many.size), (AttrType::String, true, Some(3)));
        let j = attr_of(json!({"name": "meta", "type": "json"}));
        assert_eq!((j.kind, j.size), (AttrType::String, Some(STRING_SIZE_MAX)));
        let rel = attr_of(json!({"name": "author", "type": "relation", "maxSelect": 1, "collectionId": "pbc_users"}));
        assert_eq!((rel.kind, rel.array), (AttrType::String, false));
        let rels = attr_of(json!({"name": "likes", "type": "relation", "maxSelect": 99, "collectionId": "pbc_users"}));
        assert!(rels.array && !rels.required);
        let file = attr_of(json!({"name": "cover", "type": "file", "maxSelect": 1}));
        assert_eq!((file.kind, file.array), (AttrType::String, false));
    }

    #[test]
    fn notes_for_relations_json_files_and_dropped_types() {
        let names = BTreeMap::from([("pbc_users".to_string(), "users".to_string())]);
        let note = |v: Value| plan_field(&field(v), false, &names, "posts").1.unwrap_or_default();
        let rel = note(json!({"name": "author", "type": "relation", "collectionId": "pbc_users"}));
        assert!(rel.contains("relation to users") && rel.contains("plain id"), "{rel}");
        assert!(note(json!({"name": "meta", "type": "json"})).contains("JSON.parse"));
        let f = note(json!({"name": "doc", "type": "file", "protected": true}));
        assert!(f.contains("bucket posts") && f.contains("protected"), "{f}");
        let (t, n) = plan_field(&field(json!({"name": "x", "type": "vector"})), false, &names, "posts");
        assert!(matches!(t, Target::Dropped(_)) && n.unwrap().contains("vector"));
        // Account fields of auth collections and the dates.
        let (t, _) = plan_field(&field(json!({"name": "email", "type": "email"})), true, &names, "users");
        assert_eq!(t, Target::Account);
        let (t, _) = plan_field(&field(json!({"name": "created", "type": "autodate"})), false, &names, "posts");
        assert_eq!(t, Target::Date("$createdAt"));
    }

    #[test]
    fn indexes_parse_unique_and_skip_what_zarpa_keeps() {
        let attrs =
            [attr_of(json!({"name": "slug", "type": "text"})), attr_of(json!({"name": "title", "type": "text"}))];
        let ix = |sql: &str, auth: bool| index(sql, &attrs, auth);
        let (u, note) = ix("CREATE UNIQUE INDEX `idx_slug` ON `posts` (`slug`)", false).unwrap().unwrap();
        assert_eq!(
            (u.key.as_str(), u.kind, u.attributes.clone()),
            ("idx_slug", IndexType::Unique, vec!["slug".into()])
        );
        assert!(note.is_none());
        let (k, _) = ix("CREATE INDEX idx_t ON posts (title DESC, created)", false).unwrap().unwrap();
        assert_eq!((k.kind, k.attributes.clone()), (IndexType::Key, vec!["title".into(), "$createdAt".into()]));
        assert_eq!(k.orders, vec![Order::Desc, Order::Asc]);
        // Account fields: one alone is Zarpa's; in a composite index it is reported.
        assert!(ix("CREATE UNIQUE INDEX `idx_tokenKey_x` ON `users` (`tokenKey`)", true).unwrap().is_none());
        assert!(
            ix("CREATE UNIQUE INDEX `idx_email` ON `users` (`email`) WHERE `email` != ''", true).unwrap().is_none()
        );
        assert!(ix("CREATE UNIQUE INDEX i ON users (email, slug)", true).unwrap_err().contains("account field email"));
        // `WHERE col != ''` on its own column is a plain index on Zarpa; other WHEREs are partial.
        let (w, _) = ix("CREATE UNIQUE INDEX i ON posts (slug) WHERE slug != ''", false).unwrap().unwrap();
        assert_eq!((w.kind, w.attributes.clone()), (IndexType::Unique, vec!["slug".into()]));
        assert!(ix("CREATE INDEX i ON posts (slug) WHERE title != ''", false).unwrap_err().contains("WHERE"));
        assert!(ix("CREATE INDEX i ON posts (slug) WHERE slug > 'a'", false).unwrap_err().contains("WHERE"));
        assert!(ix("CREATE INDEX i ON posts (lower(slug))", false).is_err());
        let (_, nocase) = ix("CREATE UNIQUE INDEX n ON posts (slug COLLATE NOCASE)", false).unwrap().unwrap();
        assert!(nocase.unwrap().contains("case-sensitive"));
        let (long, _) = ix(&format!("CREATE INDEX {} ON posts (slug)", "i".repeat(50)), false).unwrap().unwrap();
        assert!(long.key.starts_with("ix_") && long.key.len() <= 36);
    }

    #[test]
    fn rules_become_suggested_permissions_never_broader() {
        assert!(suggest("update", None).contains("only server keys"));
        assert_eq!(suggest("delete", Some("")), "delete(\"any\") (everyone, signed in or not)");
        assert!(suggest("create", Some("@request.auth.id != \"\"")).starts_with("create(\"users\")"));
        let own = suggest("update", Some("@request.auth.id != '' && author = @request.auth.id"));
        assert!(
            own.contains("document security") && own.contains("update(\"user:<id>\")") && own.contains("author"),
            "{own}"
        );
        // An owner-scoped create never becomes a bare create("users").
        let create = suggest("create", Some("author = @request.auth.id"));
        assert!(create.starts_with("no bare create(\"users\")") && create.contains("function"), "{create}");
        assert!(create.contains("read(\"user:<id>\")"), "{create}");
        assert!(suggest("delete", Some("@request.auth.collectionName = \"staff_users\"")).contains("label:staffusers"));
        assert!(suggest("delete", Some("@request.auth.role = \"admin\"")).starts_with("no direct equivalent"));
        // read comes from both rules.
        assert_eq!(suggest_read(Some(""), Some("")), "read(\"any\") (everyone, signed in or not)");
        let narrower = suggest_read(None, Some(""));
        assert!(narrower.starts_with("grant no read permission") && narrower.contains("narrower"), "{narrower}");
        let owner = suggest_read(Some("author = @request.auth.id"), Some(""));
        assert!(owner.contains("user:<id>") && owner.contains("narrower"), "{owner}");
        let many = suggest_read(Some("members.id ?= @request.auth.id"), Some("members.id ?= @request.auth.id"));
        assert!(many.contains("each user in members"), "{many}");
        assert!(
            suggest_read(Some("author = @request.auth.id"), Some("@request.auth.role = 'x'"))
                .starts_with("no direct equivalent")
        );
        assert!(suggest_read(Some("@request.auth.role = 'x'"), Some("")).starts_with("no direct equivalent"));
    }

    #[test]
    fn plan_lists_rules_auth_rules_and_labels_and_skips_views_and_system() {
        let cols = [
            PbCollection::from_json(&json!({"id": "c1", "name": "posts", "type": "base",
                "fields": [{"name": "id", "type": "text"}, {"name": "title", "type": "text"}],
                "listRule": "", "viewRule": "", "createRule": "@request.auth.email = \"boss@x.com\"", "updateRule": null, "deleteRule": null}))
            .unwrap(),
            PbCollection::from_json(&json!({"id": "c2", "name": "stats", "type": "view", "fields": []})).unwrap(),
            PbCollection::from_json(&json!({"id": "c3", "name": "_superusers", "type": "auth", "system": true, "fields": []})).unwrap(),
            PbCollection::from_json(&json!({"id": "c4", "name": "staff_a", "type": "auth", "fields": [],
                "authRule": "verified = true", "manageRule": null, "passwordAuth": {"identityFields": ["email", "username"]}}))
            .unwrap(),
            PbCollection::from_json(&json!({"id": "c5", "name": "staffa", "type": "auth", "fields": [], "authRule": ""})).unwrap(),
        ];
        let plans = plan(&cols);
        assert_eq!(plans.len(), 4);
        let rules: Vec<&String> = plans[0].notes.iter().filter(|n| n.contains("Rule")).collect();
        assert_eq!(rules.len(), 4, "{rules:?}");
        assert!(rules[0].contains("listRule \"\" and viewRule \"\" → read(\"any\")"), "{}", rules[0]);
        assert!(rules[1].contains("\"<redacted>\"") && !rules[1].contains("boss@x.com"), "{}", rules[1]);
        assert!(rules[2].contains("updateRule null (locked)"), "{}", rules[2]);
        assert!(plans[1].skipped.as_deref().unwrap().contains("view"));
        let staff = &plans[2].notes;
        assert!(staff.iter().any(|n| n.contains("authRule \"verified = true\" → no direct equivalent")), "{staff:?}");
        assert!(staff.iter().any(|n| n.contains("manageRule null (locked) → nothing to set")), "{staff:?}");
        assert!(staff.iter().any(|n| n.contains("label staffa (shared with staffa")), "{staff:?}");
        assert!(staff.iter().any(|n| n.contains("sign in with username")), "{staff:?}");
        assert!(PbCollection::from_json(&json!({"name": "old", "schema": []})).is_err());
        // A literal before an @request reference is not swallowed.
        assert_eq!(
            redact("status = \"published\" && @request.auth.id != \"\" && a = 'x@y.z'"),
            "status = \"published\" && @request.auth.id != \"\" && a = \"<redacted>\""
        );
    }

    #[test]
    fn records_become_documents() {
        let c = PbCollection::from_json(&json!({"id": "c1", "name": "posts", "type": "base", "fields": [
            {"name": "id", "type": "text"}, {"name": "title", "type": "text"},
            {"name": "when", "type": "date"}, {"name": "meta", "type": "json"},
            {"name": "author", "type": "relation", "maxSelect": 1, "collectionId": "u"},
            {"name": "cover", "type": "file", "maxSelect": 1}, {"name": "pics", "type": "file", "maxSelect": 5},
            {"name": "created", "type": "autodate"}]}))
        .unwrap();
        let p = &plan(&[c])[0];
        let d = to_document(
            p,
            &json!({"id": "abc123", "title": "", "when": "2024-01-02 10:00:00.000Z",
            "meta": {"a": 1}, "author": "u1", "cover": "c_x.png", "pics": ["a.png", "b.png"],
            "created": "2024-01-01 00:00:00.000Z"}),
        )
        .unwrap();
        assert_eq!(d["$id"], "abc123");
        assert!(d.get("title").is_none(), "empty text is left out");
        assert_eq!(d["when"], "2024-01-02T10:00:00.000Z");
        assert_eq!(d["$createdAt"], "2024-01-01T00:00:00.000Z");
        assert_eq!(d["meta"], "{\"a\":1}");
        assert_eq!(d["author"], "u1");
        assert_eq!(d["cover"], json!(file_id("posts", "abc123", "c_x.png")));
        assert_eq!(d["pics"].as_array().unwrap().len(), 2);
        assert_ne!(file_id("posts", "abc123", "a.png"), file_id("posts", "abc123", "b.png"));
        assert!(file_id("posts", "x", "y").len() <= 36);
    }

    #[test]
    fn only_an_updated_set_on_every_write_checks_a_copy() {
        let c = |f: Value| PbCollection::from_json(&json!({"name": "users", "type": "auth", "fields": [f]})).unwrap();
        assert!(c(json!({"name": "updated", "type": "autodate", "onUpdate": true})).has_updated());
        assert!(!c(json!({"name": "updated", "type": "autodate", "onUpdate": false})).has_updated());
        assert!(!c(json!({"name": "updated", "type": "text"})).has_updated());
    }

    #[test]
    fn labels_are_added_never_replaced() {
        assert_eq!(merged_labels(Some(&json!(["vip"])), "users"), Some(vec!["vip".to_string(), "users".to_string()]));
        assert_eq!(merged_labels(Some(&json!(["users", "vip"])), "users"), None);
        assert_eq!(merged_labels(None, "users"), Some(vec!["users".to_string()]));
    }

    #[test]
    fn bcrypt_costs_the_engine_takes() {
        let h = |cost: &str| format!("$2a${cost}${}", "a".repeat(53));
        assert!(bcrypt(&h("10")) && bcrypt(&h("04")) && bcrypt(&h("15")));
        assert!(!bcrypt(&h("16")) && !bcrypt(&h("03")) && !bcrypt("$argon2id$x") && !bcrypt(""));
    }

    #[test]
    fn direct_values_take_the_api_shape() {
        let f = |v: Value| PbField::from_json(&v);
        assert_eq!(f(json!({"type": "bool"})).api_value(json!(1)), json!(true));
        assert_eq!(f(json!({"type": "bool"})).api_value(json!(0)), json!(false));
        assert_eq!(f(json!({"type": "json"})).api_value(json!("{\"a\":1}")), json!({"a": 1}));
        assert_eq!(f(json!({"type": "select", "maxSelect": 3})).api_value(json!("[\"a\",\"b\"]")), json!(["a", "b"]));
        assert_eq!(f(json!({"type": "text"})).api_value(json!("x")), json!("x"));
        assert_eq!(f(json!({"type": "number"})).api_value(json!("2.5")), json!(2.5));
    }

    #[test]
    fn network_errors_never_show_a_file_token() {
        let e = ApiError::local(
            "network_error",
            "request failed: error for url (http://h/api/files/a/b/c.png?token=abc.def)",
        );
        let s = short(&e);
        assert!(!s.contains("abc.def") && s.contains("token=<redacted>"), "{s}");
    }
}
