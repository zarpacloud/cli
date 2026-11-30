//! Additive schema apply: compare a manifest with what the project holds,
//! plan only creations and safe updates, and run that plan.
//!
//! Nothing is ever deleted or altered destructively. A remote item the
//! manifest does not mention is left alone (`untouched`); an attribute or
//! index whose definition differs is a `conflict` that blocks the whole plan,
//! because the only fix (drop and recreate) loses data and is the user's call.
use crate::http::ApiError;
use crate::manifest::{AttrType, Attribute, Bucket, Collection, Index, IndexType, Manifest, Order};
use crate::project::{Created, ProjectApi};
use anyhow::{Context, bail};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// A collection as the engine reports it.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteCollection {
    pub name: String,
    pub permissions: Vec<String>,
    pub document_security: bool,
    pub attributes: BTreeMap<String, Attribute>,
    pub indexes: BTreeMap<String, Index>,
}

/// A bucket as the engine reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteBucket {
    pub name: String,
    pub permissions: Vec<String>,
    pub file_security: bool,
    pub maximum_file_size: u64,
    pub allowed_file_extensions: Vec<String>,
}

/// What the project holds today.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteSchema {
    /// Whether the manifest's database exists.
    pub database: bool,
    pub collections: BTreeMap<String, RemoteCollection>,
    pub buckets: BTreeMap<String, RemoteBucket>,
}

/// One step of a plan. Ids only: the definitions are read from the manifest
/// when the step runs, so requests are always built from the validated
/// `Manifest`, never from raw JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    CreateDatabase,
    CreateCollection(String),
    UpdateCollection(String),
    /// Collection id, attribute key.
    CreateAttribute(String, String),
    /// Collection id, index key.
    CreateIndex(String, String),
    CreateBucket(String),
    UpdateBucket(String),
}

/// A difference only a destructive change could resolve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    /// `collection.attribute` or `collection.index`.
    pub target: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    pub ops: Vec<Op>,
    pub conflicts: Vec<Conflict>,
    /// Remote items the manifest does not declare: `collections/<id>`,
    /// `collections/<id>/attributes/<key>`, `collections/<id>/indexes/<key>`,
    /// `buckets/<id>`.
    pub untouched: Vec<String>,
}

impl fmt::Display for Op {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Op::CreateDatabase => write!(f, "create database"),
            Op::CreateCollection(c) => write!(f, "create collection {c}"),
            Op::UpdateCollection(c) => write!(f, "update collection {c}"),
            Op::CreateAttribute(c, a) => write!(f, "create attribute {c}.{a}"),
            Op::CreateIndex(c, i) => write!(f, "create index {c}.{i}"),
            Op::CreateBucket(b) => write!(f, "create bucket {b}"),
            Op::UpdateBucket(b) => write!(f, "update bucket {b}"),
        }
    }
}

// ------------------------------------------------------------------ snapshot

/// Reads the project's database, collections (with attributes and indexes)
/// and buckets.
pub fn snapshot(api: &ProjectApi, m: &Manifest) -> anyhow::Result<RemoteSchema> {
    let database = api.get_database(&m.database.id).context("reading the database")?.is_some();
    let mut collections = BTreeMap::new();
    if database {
        for raw in api.list_collections(&m.database.id).context("listing collections")? {
            let id = text(&raw, "$id")?;
            let c = remote_collection(&raw).with_context(|| format!("reading collection {id}"))?;
            collections.insert(id, c);
        }
    }
    let mut buckets = BTreeMap::new();
    for raw in api.list_buckets().context("listing buckets")? {
        let id = text(&raw, "$id")?;
        buckets.insert(id, remote_bucket(&raw)?);
    }
    Ok(RemoteSchema { database, collections, buckets })
}

fn text(v: &Value, k: &str) -> anyhow::Result<String> {
    v.get(k).and_then(Value::as_str).map(str::to_string).with_context(|| format!("the engine answer has no \"{k}\""))
}

fn flag(v: &Value, k: &str) -> bool {
    v.get(k).and_then(Value::as_bool).unwrap_or(false)
}

fn strings(v: &Value, k: &str) -> Vec<String> {
    v.get(k)
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default()
}

fn remote_collection(raw: &Value) -> anyhow::Result<RemoteCollection> {
    let mut attributes = BTreeMap::new();
    for a in raw.get("attributes").and_then(Value::as_array).into_iter().flatten() {
        let attr = remote_attribute(a)?;
        attributes.insert(attr.key.clone(), attr);
    }
    let mut indexes = BTreeMap::new();
    for i in raw.get("indexes").and_then(Value::as_array).into_iter().flatten() {
        let ix = remote_index(i)?;
        indexes.insert(ix.key.clone(), ix);
    }
    Ok(RemoteCollection {
        name: text(raw, "name")?,
        permissions: strings(raw, "$permissions"),
        document_security: flag(raw, "documentSecurity"),
        attributes,
        indexes,
    })
}

/// The engine reports email/url/ip/enum as `type: "string"` plus `format`,
/// and float as `double`.
fn remote_attribute(a: &Value) -> anyhow::Result<Attribute> {
    let key = text(a, "key")?;
    let ty = text(a, "type")?;
    let format = a.get("format").and_then(Value::as_str).unwrap_or("");
    let kind = match (ty.as_str(), format) {
        ("string", "email") => AttrType::Email,
        ("string", "url") => AttrType::Url,
        ("string", "ip") => AttrType::Ip,
        ("string", "enum") => AttrType::Enum,
        ("string", _) => AttrType::String,
        ("integer", _) => AttrType::Integer,
        ("double" | "float", _) => AttrType::Float,
        ("boolean", _) => AttrType::Boolean,
        ("datetime", _) => AttrType::Datetime,
        (other, _) => bail!("attribute {key} has type {other}, which zarpa.json cannot declare"),
    };
    Ok(Attribute {
        key,
        kind,
        required: flag(a, "required"),
        array: flag(a, "array"),
        size: if kind == AttrType::String { a.get("size").and_then(Value::as_i64) } else { None },
        default: a.get("default").filter(|d| !d.is_null()).cloned(),
        min: a.get("min").and_then(|n| n.as_number()).cloned(),
        max: a.get("max").and_then(|n| n.as_number()).cloned(),
        elements: strings(a, "elements"),
    })
}

fn remote_index(i: &Value) -> anyhow::Result<Index> {
    let key = text(i, "key")?;
    let kind = match text(i, "type")?.as_str() {
        "key" => IndexType::Key,
        "unique" => IndexType::Unique,
        "fulltext" => IndexType::Fulltext,
        other => bail!("index {key} has type {other}, which zarpa.json cannot declare"),
    };
    let orders = strings(i, "orders")
        .iter()
        .map(|o| if o.eq_ignore_ascii_case("DESC") { Order::Desc } else { Order::Asc })
        .collect();
    Ok(Index { key, kind, attributes: strings(i, "attributes"), orders })
}

fn remote_bucket(raw: &Value) -> anyhow::Result<RemoteBucket> {
    Ok(RemoteBucket {
        name: text(raw, "name")?,
        permissions: strings(raw, "$permissions"),
        file_security: flag(raw, "fileSecurity"),
        maximum_file_size: raw.get("maximumFileSize").and_then(Value::as_u64).unwrap_or(0),
        allowed_file_extensions: strings(raw, "allowedFileExtensions"),
    })
}

// ---------------------------------------------------------------------- plan

/// Permissions as the engine stores them: `write(r)` becomes `update(r)` and
/// `delete(r)`, and order and duplicates do not matter.
pub fn permission_set(perms: &[String]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for p in perms {
        match p.strip_prefix("write(") {
            Some(role) => {
                out.insert(format!("update({role}"));
                out.insert(format!("delete({role}"));
            }
            None => {
                out.insert(p.clone());
            }
        }
    }
    out
}

/// Why a collection needs an update (empty: it matches).
pub fn collection_changes(c: &Collection, r: &RemoteCollection) -> Vec<&'static str> {
    let mut out = Vec::new();
    if c.name != r.name {
        out.push("name");
    }
    if permission_set(&c.permissions) != permission_set(&r.permissions) {
        out.push("permissions");
    }
    if c.document_security != r.document_security {
        out.push("documentSecurity");
    }
    out
}

fn extension_set(exts: &[String]) -> BTreeSet<String> {
    exts.iter().map(|e| e.trim_start_matches('.').to_ascii_lowercase()).collect()
}

/// Why a bucket needs an update (empty: it matches).
pub fn bucket_changes(b: &Bucket, r: &RemoteBucket) -> Vec<&'static str> {
    let mut out = Vec::new();
    if b.name != r.name {
        out.push("name");
    }
    if permission_set(&b.permissions) != permission_set(&r.permissions) {
        out.push("permissions");
    }
    if b.file_security != r.file_security {
        out.push("fileSecurity");
    }
    if b.maximum_file_size != r.maximum_file_size {
        out.push("maximumFileSize");
    }
    if extension_set(&b.allowed_file_extensions) != extension_set(&r.allowed_file_extensions) {
        out.push("allowedFileExtensions");
    }
    out
}

/// What differs between a declared attribute and the existing one, in the
/// fields the engine cannot change in place.
fn attribute_conflict(want: &Attribute, have: &Attribute) -> Option<String> {
    if want.kind != have.kind {
        return Some(format!("type is {} in the project, {} in zarpa.json", have.kind.as_str(), want.kind.as_str()));
    }
    if want.kind == AttrType::String && want.size != have.size {
        let show = |s: Option<i64>| s.map_or_else(|| "none".into(), |n| n.to_string());
        return Some(format!("size is {} in the project, {} in zarpa.json", show(have.size), show(want.size)));
    }
    if want.required != have.required {
        return Some(format!("required is {} in the project, {} in zarpa.json", have.required, want.required));
    }
    if want.array != have.array {
        return Some(format!("array is {} in the project, {} in zarpa.json", have.array, want.array));
    }
    let set = |e: &[String]| e.iter().cloned().collect::<BTreeSet<_>>();
    if want.kind == AttrType::Enum && set(&want.elements) != set(&have.elements) {
        return Some(format!(
            "elements are [{}] in the project, [{}] in zarpa.json",
            have.elements.join(", "),
            want.elements.join(", ")
        ));
    }
    None
}

/// Orders padded to one per attribute; a missing order is ASC.
fn full_orders(ix: &Index) -> Vec<Order> {
    (0..ix.attributes.len()).map(|i| ix.orders.get(i).copied().unwrap_or(Order::Asc)).collect()
}

fn index_conflict(want: &Index, have: &Index) -> Option<String> {
    if want.kind != have.kind {
        return Some(
            format!("index type is {:?} in the project, {:?} in zarpa.json", have.kind, want.kind).to_lowercase(),
        );
    }
    if want.attributes != have.attributes {
        return Some(format!(
            "index attributes are [{}] in the project, [{}] in zarpa.json",
            have.attributes.join(", "),
            want.attributes.join(", ")
        ));
    }
    if full_orders(want) != full_orders(have) {
        return Some("index orders differ between the project and zarpa.json".into());
    }
    None
}

/// Plans the additive changes that bring `remote` to `m`. Pure.
///
/// Order: database, collections, attributes (manifest order), indexes,
/// buckets, so every index comes after the attributes it uses.
pub fn plan(m: &Manifest, remote: &RemoteSchema) -> Plan {
    let mut p = Plan::default();
    if !remote.database {
        p.ops.push(Op::CreateDatabase);
    }
    let mut attrs = Vec::new();
    let mut indexes = Vec::new();
    for c in &m.collections {
        let r = remote.collections.get(&c.id);
        match r {
            None => p.ops.push(Op::CreateCollection(c.id.clone())),
            Some(r) if !collection_changes(c, r).is_empty() => p.ops.push(Op::UpdateCollection(c.id.clone())),
            Some(_) => {}
        }
        for a in &c.attributes {
            match r.and_then(|r| r.attributes.get(&a.key)) {
                None => attrs.push(Op::CreateAttribute(c.id.clone(), a.key.clone())),
                Some(have) => {
                    if let Some(reason) = attribute_conflict(a, have) {
                        p.conflicts.push(Conflict { target: format!("{}.{}", c.id, a.key), reason });
                    }
                }
            }
        }
        for ix in &c.indexes {
            match r.and_then(|r| r.indexes.get(&ix.key)) {
                None => indexes.push(Op::CreateIndex(c.id.clone(), ix.key.clone())),
                Some(have) => {
                    if let Some(reason) = index_conflict(ix, have) {
                        p.conflicts.push(Conflict { target: format!("{}.{}", c.id, ix.key), reason });
                    }
                }
            }
        }
        if let Some(r) = r {
            for key in r.attributes.keys().filter(|k| !c.attributes.iter().any(|a| &&a.key == k)) {
                p.untouched.push(format!("collections/{}/attributes/{key}", c.id));
            }
            for key in r.indexes.keys().filter(|k| !c.indexes.iter().any(|i| &&i.key == k)) {
                p.untouched.push(format!("collections/{}/indexes/{key}", c.id));
            }
        }
    }
    p.ops.extend(attrs);
    p.ops.extend(indexes);
    for b in &m.buckets {
        match remote.buckets.get(&b.id) {
            None => p.ops.push(Op::CreateBucket(b.id.clone())),
            Some(r) if !bucket_changes(b, r).is_empty() => p.ops.push(Op::UpdateBucket(b.id.clone())),
            Some(_) => {}
        }
    }
    for id in remote.collections.keys().filter(|id| !m.collections.iter().any(|c| &&c.id == id)) {
        p.untouched.push(format!("collections/{id}"));
    }
    for id in remote.buckets.keys().filter(|id| !m.buckets.iter().any(|b| &&b.id == id)) {
        p.untouched.push(format!("buckets/{id}"));
    }
    p
}

/// The plan as printed by `zarpa deploy`: `+` create, `~` update (with the
/// fields that change), `!` conflict, `=` untouched.
pub fn render(p: &Plan, m: &Manifest, remote: &RemoteSchema) -> Vec<String> {
    let mut out = Vec::new();
    for op in &p.ops {
        let line = match op {
            Op::UpdateCollection(id) => {
                let why = match (m.collections.iter().find(|c| &c.id == id), remote.collections.get(id)) {
                    (Some(c), Some(r)) => collection_changes(c, r).join(", "),
                    _ => String::new(),
                };
                format!("~ update collection {id} ({why})")
            }
            Op::UpdateBucket(id) => {
                let why = match (m.buckets.iter().find(|b| &b.id == id), remote.buckets.get(id)) {
                    (Some(b), Some(r)) => bucket_changes(b, r).join(", "),
                    _ => String::new(),
                };
                format!("~ update bucket {id} ({why})")
            }
            Op::CreateDatabase => format!("+ create database {}", m.database.id),
            other => format!("+ {other}"),
        };
        out.push(line);
    }
    for c in &p.conflicts {
        out.push(format!("! conflict {}: {}", c.target, c.reason));
    }
    for u in &p.untouched {
        out.push(format!("= untouched {u}"));
    }
    out
}

// ------------------------------------------------------------------- execute

/// Runs `plan` in order and returns how many steps ran. Refuses a plan with
/// conflicts. A step the engine reports as already done (`409`, e.g. from a
/// concurrent run) counts as run.
pub fn execute(plan: &Plan, m: &Manifest, api: &ProjectApi) -> anyhow::Result<usize> {
    if !plan.conflicts.is_empty() {
        bail!(
            "the plan has {} conflict(s); resolve them in the project or in zarpa.json before applying",
            plan.conflicts.len()
        );
    }
    let db = m.database.id.as_str();
    let collection = |id: &str| m.collections.iter().find(|c| c.id == id);
    let bucket = |id: &str| m.buckets.iter().find(|b| b.id == id);
    let missing =
        |what: &str, id: &str| anyhow::anyhow!("the plan names {what} {id}, which zarpa.json does not declare");
    for op in &plan.ops {
        let done: Result<(), ApiError> = match op {
            Op::CreateDatabase => api.create_database(&m.database).map(ignore),
            Op::CreateCollection(id) => {
                api.create_collection(db, collection(id).ok_or_else(|| missing("collection", id))?).map(ignore)
            }
            Op::UpdateCollection(id) => {
                api.update_collection(db, collection(id).ok_or_else(|| missing("collection", id))?)
            }
            Op::CreateAttribute(cid, key) => {
                let c = collection(cid).ok_or_else(|| missing("collection", cid))?;
                let a = c.attributes.iter().find(|a| &a.key == key).ok_or_else(|| missing("attribute", key))?;
                api.create_attribute(db, cid, a).map(ignore)
            }
            Op::CreateIndex(cid, key) => {
                let c = collection(cid).ok_or_else(|| missing("collection", cid))?;
                let ix = c.indexes.iter().find(|i| &i.key == key).ok_or_else(|| missing("index", key))?;
                api.create_index(db, cid, ix).map(ignore)
            }
            Op::CreateBucket(id) => api.create_bucket(bucket(id).ok_or_else(|| missing("bucket", id))?).map(ignore),
            Op::UpdateBucket(id) => api.update_bucket(bucket(id).ok_or_else(|| missing("bucket", id))?),
        };
        done.with_context(|| format!("{op} failed"))?;
    }
    Ok(plan.ops.len())
}

fn ignore(_: Created) {}
