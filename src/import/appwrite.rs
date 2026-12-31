//! Import from an Appwrite project (Cloud or self-hosted) into a Zarpa
//! project, through both public APIs: the source with a key the person
//! provides, the target with the login's session key.
//!
//! Phases, in order (`--only` picks some): `schema` (databases,
//! collections with attributes, indexes and permissions, buckets),
//! `users` (with their password hashes, through the engine's hash import
//! routes, then labels, status, phone, verification and preferences),
//! `teams` (with confirmed memberships), `data` (documents by cursor, in
//! batches, keeping `$id`, `$permissions` and dates), `files` (keeping ids and
//! permissions), `code` (the active deployment of each function and site,
//! downloaded into `appwrite-code/` to deploy with zarpa). Sessions are not
//! copied: people sign in again.
//!
//! Every list is read page by page; after each page the state file
//! records the last id, so `--resume` continues where a run stopped and an
//! item already on Zarpa (`409`) counts as existing, never twice. Nothing
//! personal is printed or stored: ids, counts and error kinds only.
use super::state::{State, add_checksum};
pub use super::users::user_import;
use super::users::{HashPhones, user_extras};
use super::{data, tally, target_failure};
use crate::apply;
use crate::console::seg;
use crate::http::ApiError;
use crate::manifest::{Bucket, Collection, Database, SeedMember};
use crate::project::{Created, ProjectApi};
use crate::term;
use anyhow::Context;
use serde_json::{Value, json};
use std::io::Write;
use std::path::Path;

/// Items per page read from the source.
pub const PAGE: usize = 100;
/// Largest file copied (larger ones are reported).
pub const MAX_FILE_BYTES: u64 = 512 * 1024 * 1024;
/// Appwrite stops counting a list here: this total means "at least".
const APPWRITE_TOTAL_CAP: u64 = 5000;
/// Every phase, in order.
pub const PHASES: [&str; 6] = ["schema", "users", "teams", "data", "files", "code"];

/// The phases `--only` names (all when `None`).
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
    // Always in dependency order.
    out.sort_by_key(|p| PHASES.iter().position(|k| k == p));
    Ok(out)
}

/// A collection's id, attribute and index counts, and document total.
pub type CollectionCount = (String, usize, usize, u64);

/// What the source holds, for the dry run.
#[derive(Debug, Default)]
pub struct Inventory {
    /// `(database, [(collection, attributes, indexes, documents)])`.
    pub databases: Vec<(String, Vec<CollectionCount>)>,
    pub users: u64,
    pub teams: u64,
    /// `(bucket, files)`.
    pub buckets: Vec<(String, u64)>,
    pub functions: usize,
    pub sites: usize,
}

impl Inventory {
    /// Every `(database, collection)`.
    pub fn collections(&self) -> Vec<(&str, &str)> {
        self.databases.iter().flat_map(|(db, cols)| cols.iter().map(move |c| (db.as_str(), c.0.as_str()))).collect()
    }
}

pub(super) fn id(v: &Value) -> String {
    v.get("$id").and_then(Value::as_str).unwrap_or("").to_string()
}

pub(super) fn src_err(what: &str) -> impl Fn(ApiError) -> anyhow::Error + '_ {
    move |e| anyhow::anyhow!("reading {what} from the source: {e}")
}

pub fn inventory(src: &ProjectApi, phases: &[&str]) -> anyhow::Result<Inventory> {
    let mut inv = Inventory::default();
    let wants = |p: &str| phases.contains(&p);
    if wants("schema") || wants("data") {
        for db in src.list_all("/databases", "databases", "$id").map_err(src_err("databases"))? {
            let db_id = id(&db);
            let path = format!("/databases/{}/collections", seg(&db_id)?);
            let mut cols = Vec::new();
            for c in src.list_all(&path, "collections", "$id").map_err(src_err("collections"))? {
                let c_id = id(&c);
                let n = |k: &str| c.get(k).and_then(Value::as_array).map_or(0, Vec::len);
                let docs = src.total(&format!("{path}/{}/documents", seg(&c_id)?)).map_err(src_err("documents"))?;
                cols.push((c_id, n("attributes"), n("indexes"), docs));
            }
            inv.databases.push((db_id, cols));
        }
    }
    if wants("users") {
        inv.users = src.total("/users").map_err(src_err("users"))?;
    }
    if wants("teams") {
        inv.teams = src.total("/teams").map_err(src_err("teams"))?;
    }
    if wants("schema") || wants("files") {
        for b in src.list_all("/storage/buckets", "buckets", "$id").map_err(src_err("buckets"))? {
            let b_id = id(&b);
            let files = src.total(&format!("/storage/buckets/{}/files", seg(&b_id)?)).map_err(src_err("files"))?;
            inv.buckets.push((b_id, files));
        }
    }
    if wants("code") {
        inv.functions = src.list_all("/functions", "functions", "$id").map_err(src_err("functions"))?.len();
        inv.sites = src.list_all("/sites", "sites", "$id").map(|s| s.len()).unwrap_or(0);
    }
    Ok(inv)
}

pub fn print_inventory(inv: &Inventory, phases: &[&str], out: &mut dyn Write) -> std::io::Result<()> {
    writeln!(out, "The import would copy ({}):", phases.join(", "))?;
    for (db, cols) in &inv.databases {
        writeln!(out, "  database {}: {} collection(s)", term::line(db), cols.len())?;
        for (c, a, i, d) in cols {
            let more = if *d == APPWRITE_TOTAL_CAP { " or more" } else { "" };
            writeln!(out, "    {}: {a} attribute(s), {i} index(es), {d}{more} document(s)", term::line(c))?;
        }
    }
    if phases.contains(&"users") {
        writeln!(out, "  {} user(s), with their password hashes (sessions are not copied)", inv.users)?;
    }
    if phases.contains(&"teams") {
        writeln!(out, "  {} team(s) with their members", inv.teams)?;
    }
    for (b, n) in &inv.buckets {
        writeln!(out, "  bucket {}: {n} file(s)", term::line(b))?;
    }
    if phases.contains(&"code") {
        writeln!(out, "  code of {} function(s) and {} site(s), into ./appwrite-code/", inv.functions, inv.sites)?;
    }
    Ok(())
}

/// Runs the phases, saving the state into `dir` after each page. With
/// `chosen`, the data phase copies those collections and stays unfinished.
pub fn run(
    src: &ProjectApi,
    dst: &ProjectApi,
    dir: &Path,
    state: &mut State,
    phases: &[&str],
    chosen: Option<&data::Chosen>,
    out: &mut dyn Write,
) -> anyhow::Result<()> {
    for phase in phases {
        if state.done.contains(*phase) {
            writeln!(out, "{phase}: done in an earlier run")?;
            continue;
        }
        match *phase {
            "schema" => schema(src, dst, state)?,
            "users" => users(src, dst, dir, state)?,
            "teams" => teams(src, dst, state)?,
            "data" => {
                if !data::copy(src, dst, dir, state, chosen)? {
                    // As below: whatever continues the phase checks access again.
                    state.done.remove("schema");
                    state.save(dir)?;
                    writeln!(out, "data: some changed documents were not written; --resume tries them again")?;
                    continue;
                }
            }
            "files" => files(src, dst, dir, state)?,
            "code" => code(src, dir, state)?,
            _ => {}
        }
        if *phase == "data" && chosen.is_some() {
            // The next run reads the schema again: collections added since,
            // and permissions changed since ([`data::same_access`]).
            state.done.remove("schema");
            state.save(dir)?;
            writeln!(out, "data: the chosen collections are copied; --resume brings their changes and the rest")?;
            continue;
        }
        state.done.insert((*phase).to_string());
        state.save(dir)?;
        writeln!(out, "{phase}: done")?;
    }
    Ok(())
}

fn schema(src: &ProjectApi, dst: &ProjectApi, state: &mut State) -> anyhow::Result<()> {
    for db in src.list_all("/databases", "databases", "$id").map_err(src_err("databases"))? {
        let db_id = id(&db);
        let name = db.get("name").and_then(Value::as_str).unwrap_or(&db_id).to_string();
        tally(
            state,
            "databases",
            dst.create_database(&Database { id: db_id.clone(), name }),
            &format!("database {db_id}"),
        )?;
        let path = format!("/databases/{}/collections", seg(&db_id)?);
        for raw in src.list_all(&path, "collections", "$id").map_err(src_err("collections"))? {
            let c_id = id(&raw);
            let rc = apply::remote_collection(&raw).with_context(|| format!("reading collection {c_id}"))?;
            for (what, why) in &rc.unusable {
                state.fail(format!("collection {c_id}: {what}"), why.clone());
            }
            let c = Collection {
                id: c_id.clone(),
                name: rc.name.clone(),
                public: false,
                document_security: rc.document_security,
                permissions: rc.permissions.clone(),
                attributes: rc.attributes.values().cloned().collect(),
                indexes: rc.indexes.values().cloned().collect(),
            };
            let item = format!("collection {db_id}/{c_id}");
            if !tally(state, "collections", dst.create_collection(&db_id, &c), &item)? {
                continue;
            }
            let access = (c.permissions.clone(), c.document_security);
            data::same_access(dst, state, &item, &format!("{path}/{}", seg(&c_id)?), access, |raw| {
                apply::remote_collection(raw).map(|r| (r.permissions, r.document_security))
            })?;
            for a in &c.attributes {
                tally(state, "attributes", dst.create_attribute(&db_id, &c_id, a), &format!("{item}.{}", a.key))?;
            }
            for ix in &c.indexes {
                tally(state, "indexes", dst.create_index(&db_id, &c_id, ix), &format!("{item} index {}", ix.key))?;
            }
        }
    }
    for raw in src.list_all("/storage/buckets", "buckets", "$id").map_err(src_err("buckets"))? {
        let b_id = id(&raw);
        let rb = apply::remote_bucket(&raw)?;
        let b = Bucket {
            id: b_id.clone(),
            name: rb.name,
            public: false,
            file_security: rb.file_security,
            permissions: rb.permissions,
            maximum_file_size: rb.maximum_file_size,
            allowed_file_extensions: rb.allowed_file_extensions,
        };
        let item = format!("bucket {b_id}");
        if tally(state, "buckets", dst.create_bucket(&b), &item)? {
            let (path, access) = (format!("/storage/buckets/{}", seg(&b_id)?), (b.permissions, b.file_security));
            data::same_access(dst, state, &item, &path, access, |raw| {
                apply::remote_bucket(raw).map(|r| (r.permissions, r.file_security))
            })?;
        }
    }
    Ok(())
}

/// Reads `path` page by page from the state's cursor `key`, giving each page
/// to `each` (which moves the cursor) and saving the state after it.
pub(super) fn pages(
    src: &ProjectApi,
    dir: &Path,
    state: &mut State,
    key: &str,
    path: &str,
    field: &str,
    mut each: impl FnMut(&mut State, &[Value]) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    loop {
        let after = state.cursors.get(key).cloned();
        let page = src.page(path, field, after.as_deref(), PAGE).map_err(src_err(field))?;
        each(state, &page)?;
        state.save(dir)?;
        if page.len() < PAGE {
            return Ok(());
        }
    }
}

/// [`pages`], calling `each` per item.
fn paged(
    src: &ProjectApi,
    dir: &Path,
    state: &mut State,
    key: &str,
    path: &str,
    field: &str,
    mut each: impl FnMut(&mut State, &Value) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    pages(src, dir, state, key, path, field, |state, page| {
        for item in page {
            state.count(key).read += 1;
            each(state, item)?;
            state.cursors.insert(key.to_string(), id(item));
        }
        Ok(())
    })
}

fn users(src: &ProjectApi, dst: &ProjectApi, dir: &Path, state: &mut State) -> anyhow::Result<()> {
    let hash_phones = HashPhones::default();
    paged(src, dir, state, "users", "/users", "users", |state, u| {
        let uid = id(u);
        // Checksum of ids and registration only: no email, no hash.
        add_checksum(state.count("users"), format!("{uid}|{}", u["registration"].as_str().unwrap_or("")).as_bytes());
        let (route, body) = match user_import(u) {
            Ok(r) => r,
            Err(reason) => {
                state.count("users").failed += 1;
                state.fail(format!("user {uid}"), reason);
                return Ok(());
            }
        };
        let created = dst.create_at(&route, &body);
        let new = matches!(created, Ok(Created::New));
        if tally(state, "users", created, &format!("user {uid}"))? && new {
            for (part, e) in user_extras(dst, u, &hash_phones) {
                let reason = target_failure(&e)?;
                state.fail(format!("user {uid}: {part}"), reason);
            }
        }
        Ok(())
    })
}

fn teams(src: &ProjectApi, dst: &ProjectApi, state: &mut State) -> anyhow::Result<()> {
    for t in src.list_all("/teams", "teams", "$id").map_err(src_err("teams"))? {
        let t_id = id(&t);
        let name = t.get("name").and_then(Value::as_str).unwrap_or(&t_id).to_string();
        state.count("teams").read += 1;
        if !tally(
            state,
            "teams",
            dst.create_at("/teams", &json!({"teamId": t_id, "name": name})),
            &format!("team {t_id}"),
        )? {
            continue;
        }
        let path = format!("/teams/{}/memberships", seg(&t_id)?);
        for m in src.list_all(&path, "memberships", "$id").map_err(src_err("memberships"))? {
            if m.get("confirm") == Some(&Value::Bool(false)) {
                continue;
            }
            let member = SeedMember {
                user_id: m["userId"].as_str().unwrap_or("").to_string(),
                roles: m["roles"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect(),
            };
            let item = format!("team {t_id} member {}", member.user_id);
            tally(state, "memberships", dst.create_membership(&t_id, &member), &item)?;
        }
    }
    Ok(())
}

fn files(src: &ProjectApi, dst: &ProjectApi, dir: &Path, state: &mut State) -> anyhow::Result<()> {
    for b in src.list_all("/storage/buckets", "buckets", "$id").map_err(src_err("buckets"))? {
        let b_id = id(&b);
        let key = format!("files/{b_id}");
        let path = format!("/storage/buckets/{}/files", seg(&b_id)?);
        paged(src, dir, state, &key, &path, "files", |state, f| {
            let f_id = id(f);
            let item = format!("file {b_id}/{f_id}");
            add_checksum(state.count(&key), format!("{f_id}|{}", f["signature"].as_str().unwrap_or("")).as_bytes());
            if f["sizeOriginal"].as_u64().is_some_and(|n| n > MAX_FILE_BYTES) {
                state.count(&key).failed += 1;
                state.fail(item, format!("larger than {} MB", MAX_FILE_BYTES >> 20));
                return Ok(());
            }
            let bytes = src
                .get_bytes(&format!("{path}/{}/download", seg(&f_id)?), &[], MAX_FILE_BYTES)
                .map_err(src_err("a file"))?;
            let perms: Vec<String> = f["$permissions"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
            let name = f["name"].as_str().unwrap_or("");
            tally(state, &key, dst.upload_file(&b_id, &f_id, name, &bytes, &perms), &item)?;
            Ok(())
        })?;
    }
    Ok(())
}

fn code(src: &ProjectApi, dir: &Path, state: &mut State) -> anyhow::Result<()> {
    for (kind, list) in [("functions", "/functions"), ("sites", "/sites")] {
        let items = match src.list_all(list, kind, "$id") {
            Ok(i) => i,
            Err(e) if kind == "sites" && e.status == 404 => continue,
            Err(e) => return Err(src_err(kind)(e)),
        };
        for it in items {
            let it_id = id(&it);
            let dep = it["deploymentId"].as_str().unwrap_or("");
            let item = format!("{} {it_id}", kind.trim_end_matches('s'));
            state.count(kind).read += 1;
            if dep.is_empty() {
                state.fail(item, "no active deployment");
                continue;
            }
            let dest = dir.join("appwrite-code").join(kind).join(&it_id);
            if dest.exists() {
                state.count(kind).existed += 1;
                continue;
            }
            let path = format!("{list}/{}/deployments/{}/download", seg(&it_id)?, seg(dep)?);
            let bytes = src
                .get_bytes(&path, &[("type", "source".to_string())], crate::commands::download::MAX_DOWNLOAD_BYTES)
                .map_err(src_err("deployment code"))?;
            std::fs::create_dir_all(&dest)?;
            match crate::unpack::unpack_tar_gz(&bytes[..], &dest, "downloaded archive") {
                Ok(()) => state.count(kind).imported += 1,
                Err(e) => {
                    let _ = std::fs::remove_dir_all(&dest);
                    state.count(kind).failed += 1;
                    state.fail(item, format!("{e:#}"));
                }
            }
        }
    }
    Ok(())
}
