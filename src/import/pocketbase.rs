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
//!   collection. Their bcrypt hashes are read from the superuser SQL API
//!   (PocketBase 0.39+) or, with `--sqlite pb_data/data.db`, from
//!   PocketBase's SQLite file opened read-only. Without either, users are
//!   created without a password and must reset it: the report says so.
//! - `data`: records become documents keeping their id and dates; file
//!   fields hold the Zarpa file ids the `files` phase uploads under
//!   ([`file_id`], derived from the record and file name, so both phases
//!   agree without a second write).
//! - `files`: each record file is streamed to a temporary file and
//!   uploaded in 5 MiB chunks into the collection's bucket.
//!
//! API rules are not translated: the report lists each collection's rules
//! with a suggested Zarpa permission ([`suggest`]). Lists are read by id
//! (`id > cursor`), the cursor saved after each page, so `--resume`
//! continues where a run stopped; an item already on Zarpa counts as
//! existing. Nothing personal is printed or stored: ids, counts and error
//! kinds only. Password hashes stay in memory.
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
use std::collections::BTreeMap;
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

static ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,35}$").expect("id regex"));
/// What may stand between quotes in a filter or SQL literal built here.
static SAFE_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{1,255}$").expect("safe id regex"));
static TABLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_]{1,255}$").expect("table regex"));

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
    // can quote data: only the status.
    if e.status == 0 { e.message.clone() } else { format!("PocketBase answered {}", e.status) }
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
                    Err(e) if e.status == 0 => bail!("cannot reach PocketBase: {}", e.message),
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
    /// than [`MAX_FILE_BYTES`].
    pub fn download(
        &self,
        coll_id: &str,
        record: &str,
        name: &str,
        protected: bool,
    ) -> anyhow::Result<Result<(std::fs::File, u64), String>> {
        use std::io::{Read as _, Seek as _};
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
        let mut file = tempfile::tempfile().context("creating a temporary file")?;
        let n = std::io::copy(&mut resp.take(MAX_FILE_BYTES + 1), &mut file).context("downloading a file")?;
        if n > MAX_FILE_BYTES {
            return Ok(Err(format!("larger than {} MB", MAX_FILE_BYTES >> 20)));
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
    pub max: i64,
    pub only_int: bool,
    pub max_select: u64,
    pub values: Vec<String>,
    /// Relation: the related collection's id.
    pub collection_id: String,
    /// File: served only with a file token.
    pub protected: bool,
    pub max_size: u64,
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
        }
    }

    /// Several values (select, relation, file with `maxSelect` above 1).
    fn multi(&self) -> bool {
        self.max_select > 1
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
    /// `listRule`, `viewRule`, `createRule`, `updateRule`, `deleteRule`:
    /// `None` is locked (superusers only), `""` is everyone.
    pub rules: Vec<(&'static str, Option<String>)>,
}

/// The rules and the permission each maps to.
pub const RULES: [(&str, &str); 5] = [
    ("listRule", "read"),
    ("viewRule", "read"),
    ("createRule", "create"),
    ("updateRule", "update"),
    ("deleteRule", "delete"),
];

impl PbCollection {
    pub fn from_json(v: &Value) -> anyhow::Result<PbCollection> {
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
        if v.get("fields").is_none() && v.get("schema").is_some() {
            bail!("this PocketBase is older than 0.23 (collections have a \"schema\"): upgrade it first, then import");
        }
        Ok(PbCollection {
            id: s("id"),
            name: s("name"),
            kind: s("type"),
            system: v.get("system").and_then(Value::as_bool).unwrap_or(false),
            fields: v.get("fields").and_then(Value::as_array).into_iter().flatten().map(PbField::from_json).collect(),
            indexes: v
                .get("indexes")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
            rules: RULES.iter().map(|(r, _)| (*r, v.get(*r).and_then(Value::as_str).map(str::to_string))).collect(),
        })
    }

    pub fn is_auth(&self) -> bool {
        self.kind == "auth"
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
        self.fields.iter().filter(|(f, t)| f.kind == "file" && matches!(t, Target::Attr(_))).map(|(f, _)| f).collect()
    }
}

/// The plan of every collection.
pub fn plan(collections: &[PbCollection]) -> Vec<Plan> {
    let names: BTreeMap<String, String> = collections.iter().map(|c| (c.id.clone(), c.name.clone())).collect();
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
                    Ok(Some(ix)) => p.indexes.push(ix),
                    Ok(None) => {}
                    Err(why) => {
                        p.notes.push(format!("collection {}: index not imported ({why}): {}", c.name, short_sql(sql)))
                    }
                }
            }
            for (rule, perm) in RULES {
                let value = c.rules.iter().find(|(r, _)| *r == rule).and_then(|(_, v)| v.as_deref());
                let shown = value.map_or_else(|| "null (locked)".to_string(), |v| format!("\"{}\"", short_sql(v)));
                p.notes.push(format!("collection {}: {rule} {shown} → {}", c.name, suggest(perm, value)));
            }
            p
        })
        .collect()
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
static WHERE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bWHERE\b").expect("where regex"));

/// The Zarpa index of a `CREATE [UNIQUE] INDEX` statement. `Ok(None)` for
/// an index on account fields (Zarpa keeps accounts unique itself).
pub fn index(sql: &str, attrs: &[Attribute], auth: bool) -> Result<Option<Index>, String> {
    if WHERE_RE.is_match(sql) {
        return Err("a partial index (WHERE)".into());
    }
    let c = INDEX_RE.captures(sql).ok_or("not a plain CREATE INDEX")?;
    let unique = c.get(1).is_some();
    let (mut keys, mut orders) = (Vec::new(), Vec::new());
    for col in c[3].split(',') {
        let mut words = col.split_whitespace();
        let name = words.next().unwrap_or_default().trim_matches(|ch| matches!(ch, '`' | '"' | '[' | ']'));
        let desc = col.to_ascii_uppercase().split_whitespace().any(|w| w == "DESC");
        if auth && AUTH_FIELDS.contains(&name) {
            return Ok(None);
        }
        let key = match name {
            "created" => "$createdAt".to_string(),
            "updated" => "$updatedAt".to_string(),
            "id" => return Ok(None),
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
    Ok(Some(Index { key, kind: if unique { IndexType::Unique } else { IndexType::Key }, attributes: keys, orders }))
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

/// The Zarpa permission that matches a PocketBase rule for `perm`
/// (`read`, `create`, `update`, `delete`), as advice: rules are never
/// applied automatically.
pub fn suggest(perm: &str, rule: Option<&str>) -> String {
    let Some(rule) = rule else {
        return format!("grant no {perm} permission: only server keys reach it");
    };
    let clauses: Vec<&str> = rule
        .split("&&")
        .map(str::trim)
        .map(|c| c.trim_start_matches('(').trim_end_matches(')').trim())
        .filter(|c| !c.is_empty())
        .collect();
    if rule.trim().is_empty() {
        return format!("{perm}(\"any\") (everyone, signed in or not)");
    }
    // `@request.auth.id != ""` adds nothing to an owner or collection check.
    let rest: Vec<&str> = clauses.iter().copied().filter(|c| !SIGNED_IN.is_match(c)).collect();
    match rest.as_slice() {
        [] => format!("{perm}(\"users\") (any signed-in user)"),
        [one] if AUTH_COLLECTION.is_match(one) => {
            let c = &AUTH_COLLECTION.captures(one).expect("matched")[1];
            format!("{perm}(\"label:{}\") (imported users carry their collection as a label)", label(c))
        }
        [one] if OWNER.is_match(one) => {
            let caps = OWNER.captures(one).expect("matched");
            let field = caps.get(1).or_else(|| caps.get(4)).map_or("", |m| m.as_str());
            let many = caps.get(2).or_else(|| caps.get(3)).is_some();
            if perm == "create" {
                return format!(
                    "create(\"users\") on the collection, and the code sets {field} to the signed-in user (a function \
                     can enforce it)"
                );
            }
            let each = if many { format!("each user in {field}") } else { format!("the user in {field}") };
            format!("turn on document security and give {perm}(\"user:<id>\") on each document to {each}")
        }
        _ => format!(
            "no direct equivalent: express it with teams, labels or document permissions, or check it in a function \
             ({perm})"
        ),
    }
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

// --------------------------------------------------------- password hashes

/// Where the users' bcrypt hashes come from.
pub enum Hashes {
    /// PocketBase's `data.db`, opened read-only.
    Sqlite(rusqlite::Connection),
    /// The superuser SQL API (PocketBase 0.39+).
    Api,
    /// None: users are created without a password (the reason).
    Unavailable(String),
}

impl Hashes {
    /// Opens `path` read-only (and `query_only`): nothing can be written.
    pub fn open_sqlite(path: &Path) -> anyhow::Result<Hashes> {
        use rusqlite::OpenFlags;
        let meta = std::fs::metadata(path).with_context(|| format!("cannot read {}", path.display()))?;
        if !meta.is_file() {
            bail!("{} is not a file (pass PocketBase's pb_data/data.db)", path.display());
        }
        let conn = rusqlite::Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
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
        Ok(Hashes::Sqlite(conn))
    }

    /// The SQL API when this PocketBase has it, else unavailable.
    pub fn probe(src: &Source) -> Hashes {
        match src.sql("SELECT 1") {
            Ok(_) => Hashes::Api,
            Err(e) => Hashes::Unavailable(format!(
                "PocketBase does not read password hashes through its API here ({}; its SQL API is in 0.39+): pass \
                 --sqlite pb_data/data.db to keep passwords",
                if e.status == 0 { e.kind } else { e.status.to_string() }
            )),
        }
    }

    pub fn describe(&self) -> String {
        match self {
            Hashes::Sqlite(_) => "with their bcrypt password hashes (from --sqlite, read-only)".into(),
            Hashes::Api => "with their bcrypt password hashes (through the superuser SQL API)".into(),
            Hashes::Unavailable(why) => format!("WITHOUT passwords: they must reset them ({why})"),
        }
    }

    /// Checks a `--sqlite` file holds these auth collections (the same
    /// PocketBase), before anything is copied.
    pub fn check(&self, auth: &[&PbCollection]) -> anyhow::Result<()> {
        let Hashes::Sqlite(conn) = self else { return Ok(()) };
        for c in auth {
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

    /// The hashes of `ids` in auth collection `coll` (ids not found, or
    /// unsafe to quote, are missing from the map).
    pub fn of(&self, src: &Source, coll: &str, ids: &[&str]) -> anyhow::Result<BTreeMap<String, String>> {
        let ids: Vec<&str> = ids.iter().copied().filter(|i| SAFE_ID.is_match(i)).collect();
        if ids.is_empty() || !TABLE.is_match(coll) {
            return Ok(BTreeMap::new());
        }
        let mut out = BTreeMap::new();
        match self {
            Hashes::Unavailable(_) => {}
            Hashes::Sqlite(conn) => {
                let marks = vec!["?"; ids.len()].join(",");
                let mut st = conn.prepare(&format!("SELECT id, password FROM \"{coll}\" WHERE id IN ({marks})"))?;
                let rows = st.query_map(rusqlite::params_from_iter(ids.iter()), |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
                })?;
                for row in rows {
                    if let (id, Some(h)) = row? {
                        out.insert(id, h);
                    }
                }
            }
            Hashes::Api => {
                // Ids and the table name were checked against strict patterns
                // above, so the literals cannot break out of their quotes.
                let list = ids.iter().map(|i| format!("'{i}'")).collect::<Vec<_>>().join(",");
                let v = src
                    .sql(&format!("SELECT id, password FROM \"{coll}\" WHERE id IN ({list})"))
                    .map_err(src_err("password hashes"))?;
                for row in v.get("rows").and_then(Value::as_array).into_iter().flatten() {
                    if let (Some(id), Some(h)) =
                        (row.get(0).and_then(Value::as_str), row.get(1).and_then(Value::as_str))
                    {
                        out.insert(id.to_string(), h.to_string());
                    }
                }
            }
        }
        Ok(out)
    }
}

/// A bcrypt hash the engine takes (`$2a$`/`$2b$`/`$2y$`, 60 characters).
fn bcrypt(h: &str) -> bool {
    h.len() == 60 && h.starts_with("$2")
}

// ----------------------------------------------------------- the dry run

/// What the source holds, for the dry run and the import.
pub struct Inventory {
    pub plans: Vec<Plan>,
    /// Records per collection name.
    pub totals: BTreeMap<String, u64>,
    pub hashes: Hashes,
}

pub fn inventory(src: &Source, phases: &[&str], sqlite: Option<Hashes>) -> anyhow::Result<Inventory> {
    let plans = plan(&src.collections()?);
    let mut totals = BTreeMap::new();
    for p in plans.iter().filter(|p| p.skipped.is_none()) {
        totals.insert(p.name().to_string(), src.total(p.name())?);
    }
    let hashes = match sqlite {
        Some(h) => h,
        None if phases.contains(&"users") => Hashes::probe(src),
        None => Hashes::Unavailable("the users phase is not run".into()),
    };
    let auth: Vec<&PbCollection> =
        plans.iter().filter(|p| p.skipped.is_none() && p.source.is_auth()).map(|p| &p.source).collect();
    hashes.check(&auth)?;
    Ok(Inventory { plans, totals, hashes })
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
            writeln!(out, "  auth collection {name}: {n} user(s), {}", term::line(&inv.hashes.describe()))?;
        }
        if p.has_documents() {
            writeln!(out, "  collection {name} → collection {name}: {n} document(s)")?;
            for (f, t) in &p.fields {
                let to = match t {
                    Target::Attr(a) => {
                        let list = if a.array { "[]" } else { "" };
                        format!("{}{list}", a.kind.as_str())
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
            "users" => users(src, dst, dir, state, &inv.plans, &inv.hashes)?,
            "data" => data(src, dst, dir, state, &inv.plans)?,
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
/// per record, saving the cursor after each page.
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

fn users(
    src: &Source,
    dst: &ProjectApi,
    dir: &Path,
    state: &mut State,
    plans: &[Plan],
    hashes: &Hashes,
) -> anyhow::Result<()> {
    for p in plans.iter().filter(|p| p.skipped.is_none() && p.source.is_auth()) {
        let coll = p.name();
        let key = format!("users/{coll}");
        let missing = format!("users/{coll} without password");
        let named = p.source.fields.iter().any(|f| f.name == "name" && f.kind == "text");
        let tag = label(coll);
        paged(src, dir, state, &key, coll, |state, page| {
            let ids: Vec<&str> = page.iter().filter_map(|r| r.get("id").and_then(Value::as_str)).collect();
            let found = hashes.of(src, coll, &ids)?;
            for r in page {
                let raw = r.get("id").and_then(Value::as_str).unwrap_or_default();
                let uid = map_id(raw);
                state.count(&key).read += 1;
                // Checksum of ids and dates only: no email, no hash.
                let created = r.get("created").and_then(Value::as_str).unwrap_or_default();
                add_checksum(state.count(&key), format!("{uid}|{created}").as_bytes());
                let text = |k: &str| r.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
                let mut body = json!({"userId": uid});
                if let Some(e) = text("email") {
                    body["email"] = json!(e);
                }
                if let Some(n) = text("name").filter(|_| named) {
                    body["name"] = json!(n.chars().take(128).collect::<String>());
                }
                let hash = found.get(raw).filter(|h| bcrypt(h));
                let route = match hash {
                    Some(h) => {
                        body["password"] = json!(h);
                        "/users/bcrypt"
                    }
                    None => "/users",
                };
                let result = dst.create_at(route, &body);
                let new = matches!(result, Ok(Created::New));
                if !tally(state, &key, result, &format!("user {uid}"))? || !new {
                    continue;
                }
                if hash.is_none() {
                    state.count(&missing).imported += 1;
                }
                let path = format!("/users/{}", seg(&uid)?);
                let mut extra = dst.call(Method::PUT, &format!("{path}/labels"), &json!({"labels": [tag]})).map(drop);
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
        let prefix = format!("auth collection {coll}: ");
        state.checklist.retain(|l| !l.starts_with(&prefix));
        if n > 0 {
            state.checklist.push(format!(
                "{prefix}{n} user(s) have no password on Zarpa and must reset it (account.createRecovery); run the \
                 import with --sqlite pb_data/data.db (or PocketBase 0.39+) to keep passwords"
            ));
        }
    }
    Ok(())
}

fn data(src: &Source, dst: &ProjectApi, dir: &Path, state: &mut State, plans: &[Plan]) -> anyhow::Result<()> {
    for p in plans.iter().filter(|p| p.has_documents()) {
        let key = format!("documents/{}", p.name());
        paged(src, dir, state, &key, p.name(), |state, page| {
            for r in page {
                let raw = r.get("id").and_then(Value::as_str).unwrap_or_default();
                state.count(&key).read += 1;
                add_checksum(state.count(&key), r.to_string().as_bytes());
                let item = format!("record {}/{}", p.name(), map_id(raw));
                match to_document(p, r) {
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
        let ix = index("CREATE UNIQUE INDEX `idx_slug` ON `posts` (`slug`)", &attrs, false).unwrap().unwrap();
        assert_eq!(
            (ix.key.as_str(), ix.kind, ix.attributes.clone()),
            ("idx_slug", IndexType::Unique, vec!["slug".into()])
        );
        let ix = index("CREATE INDEX idx_t ON posts (title DESC, created)", &attrs, false).unwrap().unwrap();
        assert_eq!((ix.kind, ix.attributes.clone()), (IndexType::Key, vec!["title".into(), "$createdAt".into()]));
        assert_eq!(ix.orders, vec![Order::Desc, Order::Asc]);
        assert!(index("CREATE UNIQUE INDEX `idx_tokenKey_x` ON `users` (`tokenKey`)", &attrs, true).unwrap().is_none());
        assert!(index("CREATE INDEX i ON posts (slug) WHERE slug != ''", &attrs, false).unwrap_err().contains("WHERE"));
        assert!(index("CREATE INDEX i ON posts (lower(slug))", &attrs, false).is_err());
        let long = index(&format!("CREATE INDEX {} ON posts (slug)", "i".repeat(50)), &attrs, false).unwrap().unwrap();
        assert!(long.key.starts_with("ix_") && long.key.len() <= 36);
    }

    #[test]
    fn rules_become_suggested_permissions() {
        assert!(suggest("read", None).contains("only server keys"));
        assert_eq!(suggest("read", Some("")), "read(\"any\") (everyone, signed in or not)");
        assert!(suggest("create", Some("@request.auth.id != \"\"")).starts_with("create(\"users\")"));
        let own = suggest("update", Some("@request.auth.id != '' && author = @request.auth.id"));
        assert!(
            own.contains("document security") && own.contains("update(\"user:<id>\")") && own.contains("author"),
            "{own}"
        );
        let many = suggest("read", Some("members.id ?= @request.auth.id"));
        assert!(many.contains("each user in members"), "{many}");
        assert!(suggest("create", Some("author = @request.auth.id")).contains("code sets author"));
        assert!(suggest("read", Some("@request.auth.collectionName = \"staff_users\"")).contains("label:staffusers"));
        assert!(suggest("delete", Some("@request.auth.role = \"admin\"")).starts_with("no direct equivalent"));
    }

    #[test]
    fn plan_lists_every_rule_and_skips_views_and_system() {
        let cols = [
            PbCollection::from_json(&json!({"id": "c1", "name": "posts", "type": "base",
                "fields": [{"name": "id", "type": "text"}, {"name": "title", "type": "text"}],
                "listRule": "", "viewRule": "", "createRule": "@request.auth.id != \"\"", "updateRule": null, "deleteRule": null}))
            .unwrap(),
            PbCollection::from_json(&json!({"id": "c2", "name": "stats", "type": "view", "fields": []})).unwrap(),
            PbCollection::from_json(&json!({"id": "c3", "name": "_superusers", "type": "auth", "system": true, "fields": []})).unwrap(),
        ];
        let plans = plan(&cols);
        assert_eq!(plans.len(), 2);
        let rules: Vec<&String> = plans[0].notes.iter().filter(|n| n.contains("Rule")).collect();
        assert_eq!(rules.len(), 5);
        assert!(rules[0].contains("listRule \"\" → read(\"any\")"), "{}", rules[0]);
        assert!(rules[3].contains("updateRule null (locked)"), "{}", rules[3]);
        assert!(plans[1].skipped.as_deref().unwrap().contains("view"));
        assert!(PbCollection::from_json(&json!({"name": "old", "schema": []})).is_err());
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
}
