//! Additive schema apply: compare a manifest with what the project holds,
//! plan only creations and safe updates, and run that plan.
//!
//! Nothing is ever deleted or altered destructively. A remote item the
//! manifest does not mention is left alone (`untouched`); an attribute or
//! index whose definition differs is a `conflict` that blocks the whole plan,
//! because the only fix (drop and recreate) loses data and is the user's call.
//! Settings deploy does not manage (a collection someone disabled, a bucket's
//! antivirus) are read and sent back unchanged on update, and a
//! default/min/max that differs is reported as a warning, never applied.
use crate::http::ApiError;
use crate::manifest::{self, AttrType, Attribute, Bucket, Collection, Index, IndexType, Manifest, Order};
use crate::project::{Created, ProjectApi};
use anyhow::{Context, bail};
use serde_json::{Map, Number, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Collection settings `zarpa.json` does not declare; kept on update.
pub const COLLECTION_KEPT: [&str; 2] = ["enabled", "description"];
/// Bucket settings `zarpa.json` does not declare; kept on update. The
/// engine resets `antivirus` and `transformations` to `true` and `enabled`
/// to `true` when an update omits them.
pub const BUCKET_KEPT: [&str; 7] =
    ["enabled", "description", "antivirus", "transformations", "compression", "encryption", "stripMetadata"];

/// A collection as the engine reports it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteCollection {
    pub name: String,
    pub permissions: Vec<String>,
    pub document_security: bool,
    pub attributes: BTreeMap<String, Attribute>,
    pub indexes: BTreeMap<String, Index>,
    /// Items that exist but cannot be compared or used: a kind `zarpa.json`
    /// cannot declare, or a status other than `available`. Key
    /// `attributes/<key>` or `indexes/<key>`, value the reason.
    pub unusable: BTreeMap<String, String>,
    /// [`COLLECTION_KEPT`] settings as reported, sent back on update.
    pub kept: Map<String, Value>,
}

impl RemoteCollection {
    /// Whether the collection is enabled (the engine default when unreported).
    pub fn enabled(&self) -> bool {
        self.kept.get("enabled").and_then(Value::as_bool).unwrap_or(true)
    }
}

/// A bucket as the engine reports it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteBucket {
    pub name: String,
    pub permissions: Vec<String>,
    pub file_security: bool,
    pub maximum_file_size: u64,
    pub allowed_file_extensions: Vec<String>,
    /// [`BUCKET_KEPT`] settings as reported (enabled, antivirus,
    /// transformations, ...), sent back on update.
    pub kept: Map<String, Value>,
}

impl RemoteBucket {
    fn kept_flag(&self, k: &str) -> bool {
        self.kept.get(k).and_then(Value::as_bool).unwrap_or(true)
    }
    pub fn enabled(&self) -> bool {
        self.kept_flag("enabled")
    }
    pub fn antivirus(&self) -> bool {
        self.kept_flag("antivirus")
    }
    pub fn transformations(&self) -> bool {
        self.kept_flag("transformations")
    }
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

/// A difference on one item: a blocking conflict, or a drift warning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    /// `collection.attribute` or `collection.index`.
    pub target: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    pub ops: Vec<Op>,
    /// Differences only a destructive change could resolve; they block.
    pub conflicts: Vec<Conflict>,
    /// Default/min/max drift: shown, never applied, never blocking.
    pub warnings: Vec<Conflict>,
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

fn kept(raw: &Value, keys: &[&str]) -> Map<String, Value> {
    keys.iter().filter_map(|k| raw.get(*k).map(|v| ((*k).to_string(), v.clone()))).collect()
}

/// `Some(reason)` when an item's `status` is reported and is not `available`.
fn not_available(v: &Value) -> Option<String> {
    match v.get("status").and_then(Value::as_str) {
        None | Some("available") => None,
        Some(s) => Some(format!("is {s} in the project, not available")),
    }
}

pub fn remote_collection(raw: &Value) -> anyhow::Result<RemoteCollection> {
    let mut c = RemoteCollection {
        name: text(raw, "name")?,
        permissions: strings(raw, "$permissions"),
        document_security: flag(raw, "documentSecurity"),
        kept: kept(raw, &COLLECTION_KEPT),
        ..RemoteCollection::default()
    };
    for a in raw.get("attributes").and_then(Value::as_array).into_iter().flatten() {
        let key = text(a, "key")?;
        match remote_attribute(a).and_then(|attr| not_available(a).map_or(Ok(attr), Err)) {
            Ok(attr) => {
                c.attributes.insert(key, attr);
            }
            Err(reason) => {
                c.unusable.insert(format!("attributes/{key}"), reason);
            }
        }
    }
    for i in raw.get("indexes").and_then(Value::as_array).into_iter().flatten() {
        let key = text(i, "key")?;
        match remote_index(i).and_then(|ix| not_available(i).map_or(Ok(ix), Err)) {
            Ok(ix) => {
                c.indexes.insert(key, ix);
            }
            Err(reason) => {
                c.unusable.insert(format!("indexes/{key}"), reason);
            }
        }
    }
    Ok(c)
}

/// The engine reports email/url/ip/enum as `type: "string"` plus `format`,
/// and float as `double`. A kind `zarpa.json` cannot declare is an `Err`
/// with the reason, recorded as unusable rather than failing the snapshot.
fn remote_attribute(a: &Value) -> Result<Attribute, String> {
    let key = a.get("key").and_then(Value::as_str).unwrap_or_default().to_string();
    let ty = a.get("type").and_then(Value::as_str).unwrap_or_default();
    let format = a.get("format").and_then(Value::as_str).unwrap_or("");
    let kind = match (ty, format) {
        ("string", "email") => AttrType::Email,
        ("string", "url") => AttrType::Url,
        ("string", "ip") => AttrType::Ip,
        ("string", "enum") => AttrType::Enum,
        ("string", _) => AttrType::String,
        ("integer", _) => AttrType::Integer,
        ("double" | "float", _) => AttrType::Float,
        ("boolean", _) => AttrType::Boolean,
        ("datetime", _) => AttrType::Datetime,
        (other, _) => return Err(format!("has type {other} in the project, which zarpa.json cannot declare")),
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

fn remote_index(i: &Value) -> Result<Index, String> {
    let key = i.get("key").and_then(Value::as_str).unwrap_or_default().to_string();
    let kind = match i.get("type").and_then(Value::as_str).unwrap_or_default() {
        "key" => IndexType::Key,
        "unique" => IndexType::Unique,
        "fulltext" => IndexType::Fulltext,
        other => return Err(format!("has index type {other} in the project, which zarpa.json cannot declare")),
    };
    let orders = strings(i, "orders")
        .iter()
        .map(|o| if o.eq_ignore_ascii_case("DESC") { Order::Desc } else { Order::Asc })
        .collect();
    Ok(Index { key, kind, attributes: strings(i, "attributes"), orders })
}

pub fn remote_bucket(raw: &Value) -> anyhow::Result<RemoteBucket> {
    Ok(RemoteBucket {
        name: text(raw, "name")?,
        permissions: strings(raw, "$permissions"),
        file_security: flag(raw, "fileSecurity"),
        maximum_file_size: raw.get("maximumFileSize").and_then(Value::as_u64).unwrap_or(0),
        allowed_file_extensions: strings(raw, "allowedFileExtensions"),
        kept: kept(raw, &BUCKET_KEPT),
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

/// `-removed +added` between the project's permissions and the manifest's.
pub fn permission_diff(want: &[String], have: &[String]) -> String {
    let (want, have) = (permission_set(want), permission_set(have));
    let removed = have.difference(&want).map(|p| format!("-{p}"));
    let added = want.difference(&have).map(|p| format!("+{p}"));
    removed.chain(added).collect::<Vec<_>>().join(" ")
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

/// Two defaults are the same value for `kind`: numbers numerically (`5` is
/// `5.0`), datetimes as instants (`2026-01-01` is `2026-01-01T00:00:00Z`),
/// `null` as no default.
fn same_default(kind: AttrType, a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a.filter(|v| !v.is_null()), b.filter(|v| !v.is_null())) {
        (None, None) => true,
        (Some(x), Some(y)) => match kind {
            AttrType::Integer | AttrType::Float => match (x.as_f64(), y.as_f64()) {
                (Some(p), Some(q)) => p == q,
                _ => x == y,
            },
            AttrType::Datetime => {
                let t = |v: &Value| v.as_str().and_then(manifest::parse_engine_datetime);
                match (t(x), t(y)) {
                    (Some(p), Some(q)) => p == q,
                    _ => x == y,
                }
            }
            _ => x == y,
        },
        _ => false,
    }
}

/// A bound as a number, with the engine's type-wide defaults (reported when
/// none was set) read as "no bound".
fn bound(kind: AttrType, n: Option<&Number>, is_min: bool) -> Option<f64> {
    let n = n?;
    match kind {
        AttrType::Integer => {
            let unset = if is_min { i64::MIN } else { i64::MAX };
            if n.as_i64() == Some(unset) { None } else { n.as_f64() }
        }
        AttrType::Float => {
            let unset = if is_min { -f64::MAX } else { f64::MAX };
            n.as_f64().filter(|v| *v != unset)
        }
        _ => None,
    }
}

/// Default/min/max differences, reported, never applied.
fn attribute_drift(want: &Attribute, have: &Attribute) -> Vec<String> {
    let mut out = Vec::new();
    let show = |v: Option<&Value>| v.filter(|v| !v.is_null()).map_or_else(|| "none".to_string(), Value::to_string);
    if !same_default(want.kind, want.default.as_ref(), have.default.as_ref()) {
        out.push(format!(
            "default is {} in the project, {} in zarpa.json",
            show(have.default.as_ref()),
            show(want.default.as_ref())
        ));
    }
    for (name, is_min, w, h) in [("min", true, &want.min, &have.min), ("max", false, &want.max, &have.max)] {
        let (w, h) = (bound(want.kind, w.as_ref(), is_min), bound(want.kind, h.as_ref(), is_min));
        if w != h {
            let s = |b: Option<f64>| b.map_or_else(|| "none".to_string(), |v| v.to_string());
            out.push(format!("{name} is {} in the project, {} in zarpa.json", s(h), s(w)));
        }
    }
    out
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
        let target = |key: &str| format!("{}.{key}", c.id);
        for a in &c.attributes {
            if let Some(reason) = r.and_then(|r| r.unusable.get(&format!("attributes/{}", a.key))) {
                p.conflicts.push(Conflict { target: target(&a.key), reason: reason.clone() });
                continue;
            }
            match r.and_then(|r| r.attributes.get(&a.key)) {
                None => attrs.push(Op::CreateAttribute(c.id.clone(), a.key.clone())),
                Some(have) => match attribute_conflict(a, have) {
                    Some(reason) => p.conflicts.push(Conflict { target: target(&a.key), reason }),
                    None => p.warnings.extend(
                        attribute_drift(a, have).into_iter().map(|reason| Conflict { target: target(&a.key), reason }),
                    ),
                },
            }
        }
        for ix in &c.indexes {
            if let Some(reason) = r.and_then(|r| r.unusable.get(&format!("indexes/{}", ix.key))) {
                p.conflicts.push(Conflict { target: target(&ix.key), reason: reason.clone() });
                continue;
            }
            match r.and_then(|r| r.indexes.get(&ix.key)) {
                None => indexes.push(Op::CreateIndex(c.id.clone(), ix.key.clone())),
                Some(have) => {
                    if let Some(reason) = index_conflict(ix, have) {
                        p.conflicts.push(Conflict { target: target(&ix.key), reason });
                    }
                }
            }
        }
        if let Some(r) = r {
            let declared_attr = |k: &str| c.attributes.iter().any(|a| a.key == k);
            let declared_index = |k: &str| c.indexes.iter().any(|i| i.key == k);
            let mut extra: Vec<String> = r
                .attributes
                .keys()
                .filter(|k| !declared_attr(k))
                .map(|k| format!("attributes/{k}"))
                .chain(r.indexes.keys().filter(|k| !declared_index(k)).map(|k| format!("indexes/{k}")))
                .chain(
                    r.unusable
                        .keys()
                        .filter(|k| match k.split_once('/') {
                            Some(("attributes", key)) => !declared_attr(key),
                            Some(("indexes", key)) => !declared_index(key),
                            _ => true,
                        })
                        .cloned(),
                )
                .collect();
            extra.sort_by_key(|k| (!k.starts_with("attributes/"), k.clone()));
            p.untouched.extend(extra.into_iter().map(|k| format!("collections/{}/{k}", c.id)));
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

/// Change list for an update line; permissions show the roles removed and added.
fn change_list(changes: &[&str], want: &[String], have: &[String]) -> String {
    changes
        .iter()
        .map(|c| {
            if *c == "permissions" { format!("permissions {}", permission_diff(want, have)) } else { (*c).to_string() }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The plan as printed by `zarpa deploy`: `+` create, `~` update (with the
/// fields that change), `!` conflict, `?` drift warning, `=` untouched.
pub fn render(p: &Plan, m: &Manifest, remote: &RemoteSchema) -> Vec<String> {
    let mut out = Vec::new();
    for op in &p.ops {
        let line = match op {
            Op::UpdateCollection(id) => {
                let why = match (m.collections.iter().find(|c| &c.id == id), remote.collections.get(id)) {
                    (Some(c), Some(r)) => change_list(&collection_changes(c, r), &c.permissions, &r.permissions),
                    _ => String::new(),
                };
                format!("~ update collection {id} ({why})")
            }
            Op::UpdateBucket(id) => {
                let why = match (m.buckets.iter().find(|b| &b.id == id), remote.buckets.get(id)) {
                    (Some(b), Some(r)) => change_list(&bucket_changes(b, r), &b.permissions, &r.permissions),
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
    for w in &p.warnings {
        out.push(format!("? {}: {} (not applied: additive deploy)", w.target, w.reason));
    }
    for u in &p.untouched {
        out.push(format!("= untouched {u}"));
    }
    out
}

// ------------------------------------------------------------------- execute

/// Runs `plan` in order and returns how many steps ran. Refuses a plan with
/// conflicts. A step the engine reports as already done (`409`, e.g. from a
/// concurrent run) counts as run. Updates send back the unmanaged settings
/// `remote` holds. On failure the error says how many steps
/// ran; a new run resumes, since the next snapshot sees them.
pub fn execute(plan: &Plan, m: &Manifest, remote: &RemoteSchema, api: &ProjectApi) -> anyhow::Result<usize> {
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
    let none = Map::new();
    for (done, op) in plan.ops.iter().enumerate() {
        let result: Result<(), ApiError> = match op {
            Op::CreateDatabase => api.create_database(&m.database).map(ignore),
            Op::CreateCollection(id) => {
                api.create_collection(db, collection(id).ok_or_else(|| missing("collection", id))?).map(ignore)
            }
            Op::UpdateCollection(id) => {
                let kept = remote.collections.get(id).map_or(&none, |r| &r.kept);
                api.update_collection(db, collection(id).ok_or_else(|| missing("collection", id))?, kept)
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
            Op::UpdateBucket(id) => {
                let kept = remote.buckets.get(id).map_or(&none, |r| &r.kept);
                api.update_bucket(bucket(id).ok_or_else(|| missing("bucket", id))?, kept)
            }
        };
        result.with_context(|| {
            format!(
                "{op} failed after {done} of {} change(s) were applied (they are kept; run the command again to resume)",
                plan.ops.len()
            )
        })?;
    }
    Ok(plan.ops.len())
}

fn ignore(_: Created) {}

// ------------------------------------------------------------------ rooms

/// The engine's body of a room rule (`/v1/zarpa/rooms`).
fn room_body(r: &crate::manifest::RoomRule) -> Value {
    let mut b =
        json!({"roomId": r.id, "name": r.name.clone().unwrap_or_else(|| r.id.clone()), "permissions": r.permissions});
    if let Some(n) = r.max_members {
        b["maxMembers"] = json!(n);
    }
    if let Some(s) = r.state_writers {
        b["stateWriters"] = json!(match s {
            crate::manifest::StateWriters::Members => "members",
            crate::manifest::StateWriters::Server => "server",
        });
    }
    if let Some(g) = r.grace_seconds {
        b["graceSeconds"] = json!(g);
    }
    b
}

/// Whether the engine's rule already says what the manifest's says.
fn room_matches(want: &Value, have: &Value) -> bool {
    let perms = |v: &Value, k: &str| {
        let mut p: Vec<String> =
            v[k].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
        p.sort();
        p
    };
    perms(want, "permissions") == perms(have, "$permissions")
        && want["name"] == have["name"]
        && ["maxMembers", "stateWriters", "graceSeconds"].iter().all(|k| want.get(*k).is_none_or(|w| *w == have[*k]))
}

/// Applies the manifest's room rules: a missing rule is created and one
/// that differs is brought in line; a rule only the engine has is never
/// deleted (additive, like the schema). Returns one line per rule.
pub fn apply_rooms(api: &ProjectApi, m: &Manifest) -> anyhow::Result<Vec<String>> {
    let mut lines = Vec::new();
    for r in &m.rooms {
        let path = format!("/zarpa/rooms/{}", crate::console::seg(&r.id)?);
        let want = room_body(r);
        let done = match api.get_opt(&path).with_context(|| format!("reading room rule {}", r.id))? {
            None => {
                api.call(crate::project::Method::POST, "/zarpa/rooms", &want)
                    .with_context(|| format!("creating room rule {}", r.id))?;
                "created"
            }
            Some(have) if room_matches(&want, &have) => "unchanged",
            Some(_) => {
                let mut body = want.clone();
                if let Some(o) = body.as_object_mut() {
                    o.remove("roomId");
                }
                api.call(crate::project::Method::PUT, &path, &body)
                    .with_context(|| format!("updating room rule {}", r.id))?;
                "updated"
            }
        };
        lines.push(format!("room rule {}: {done}", r.id));
    }
    Ok(lines)
}
