//! `zarpa deploy --functions`: creates or updates each function of
//! `zarpa.json` and each room worker (deployed as a function, see
//! [`super::workers`]), uploads its `path` (scanned for keys first), waits
//! for the build and makes it the active deployment.
//!
//! Everything that can be checked is checked before the first write: the
//! deploy scope of the token, the runtimes the engine serves, each folder
//! (inside the project, no links), its keys and its size.
use super::hosting::{self, Packed, Wait, s};
use super::{Failure, runtime, usage};
use crate::console::seg;
use crate::exit;
use crate::manifest::{Function, Manifest};
use crate::project::{Method, ProjectApi};
use crate::term;
use serde_json::{Map, Value, json};
use std::io::Write;
use std::path::Path;

/// One function ready to upload.
pub(crate) struct Prepared {
    pub(super) f: Function,
    pub(super) packed: Packed,
    /// Managed settings beyond [`managed`] (a worker's `runtimeSpecification`).
    pub(super) extra: Map<String, Value>,
    /// A room worker: named so in the output, and it has no URL.
    pub(super) worker: bool,
}

/// Checks and packs every function; writes nothing.
pub(crate) fn prepare(api: &ProjectApi, m: &Manifest, dir: &Path) -> Result<Vec<Prepared>, Failure> {
    if m.functions.is_empty() && !m.has_room_workers() {
        return Err(usage("zarpa.json declares no functions or room workers"));
    }
    hosting::require_scope(api, "functions.write")?;
    let served = api.get_query("/functions/runtimes", &[]).map_err(|e| hosting::engine("runtimes", &e))?;
    let served: Vec<String> = served["runtimes"]
        .as_array()
        .map(|a| a.iter().map(|r| s(r, "$id").to_string()).filter(|r| !r.is_empty()).collect())
        .unwrap_or_default();
    let wanted = m.functions.iter().map(|f| (format!("function {}", f.id), f.runtime, format!("function {}", f.id)));
    let workers = m
        .room_workers()
        .into_iter()
        .map(|w| (format!("room worker {}", w.function), w.runtime, format!("room {}", w.rooms[0])));
    for (what, runtime, owner) in wanted.chain(workers) {
        let rt = runtime.as_str();
        if !served.iter().any(|r| r == rt) {
            return Err(Failure(
                exit::USAGE,
                format!(
                    "{what}: this engine does not run {rt}; it runs {}. Fix: set \"runtime\" of {owner} \
                     in zarpa.json to one of them",
                    term::line(&served.join(", ")),
                ),
            ));
        }
    }
    let mut out = Vec::new();
    for f in &m.functions {
        let what = format!("function {}", f.id);
        let root = crate::pack::inside(dir, &f.path).map_err(|m| usage(format!("{what}: path {m}")))?;
        let entry = f.entrypoint.trim_start_matches("./");
        let packed = hosting::pack_folder(&what, &root)?;
        if !packed.paths.iter().any(|p| p == entry) {
            return Err(usage(format!("{what}: entrypoint {entry} is not a file in {}", f.path)));
        }
        out.push(Prepared { f: f.clone(), packed, extra: Map::new(), worker: false });
    }
    out.extend(super::workers::prepare(m, dir)?);
    Ok(out)
}

/// The settings zarpa.json manages, as the engine names them.
fn managed(f: &Function) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("name".into(), json!(f.name));
    m.insert("runtime".into(), json!(f.runtime.as_str()));
    m.insert("execute".into(), json!(f.execute));
    m.insert("events".into(), json!(f.events));
    m.insert("schedule".into(), json!(f.schedule.clone().unwrap_or_default()));
    m.insert("entrypoint".into(), json!(f.entrypoint));
    if let Some(t) = f.timeout {
        m.insert("timeout".into(), json!(t));
    }
    if let Some(c) = &f.commands {
        m.insert("commands".into(), json!(c));
    }
    // Schema version 2: the execution key's scopes are declared.
    if let Some(s) = &f.scopes {
        m.insert("scopes".into(), json!(s));
    }
    m
}

/// What creating or updating a function did.
pub(crate) enum Upsert {
    Done(&'static str),
    /// It waits for a person: the function holds or asks for a sensitive
    /// scope and the token is an agent's.
    Approval(String),
}

/// Settings zarpa.json does not manage, sent back as the function has
/// them: Appwrite's `PUT` resets an omitted one to its default.
const KEPT: [&str; 6] = ["enabled", "logging", "scopes", "deploymentRetention", "timeout", "commands"];

/// Creates the function, or updates it when a managed setting differs.
/// Returns what was done.
pub(crate) fn upsert(api: &ProjectApi, f: &Function, path: &str) -> Result<Upsert, Failure> {
    upsert_with(api, f, &Map::new(), &format!("function {}", f.id), path)
}

/// [`upsert`] with `extra` managed settings; `what` names it in errors.
fn upsert_with(
    api: &ProjectApi,
    f: &Function,
    extra: &Map<String, Value>,
    what: &str,
    path: &str,
) -> Result<Upsert, Failure> {
    let what = what.to_string();
    let mut want = managed(f);
    want.extend(extra.clone());
    let Some(cur) = api.get_opt(path).map_err(|e| hosting::engine(&what, &e))? else {
        let mut body = want;
        body.insert("functionId".into(), json!(f.id));
        body.insert("enabled".into(), json!(true));
        body.insert("logging".into(), json!(true));
        let a = api.call(Method::POST, "/functions", &Value::Object(body)).map_err(|e| hosting::engine(&what, &e))?;
        return Ok(crate::vars::approval_of(&a).map_or(Upsert::Done("created"), Upsert::Approval));
    };
    if want.iter().all(|(k, v)| cur.get(k) == Some(v)) {
        return Ok(Upsert::Done("unchanged"));
    }
    let mut body = want;
    for k in KEPT {
        if let Some(v) = cur.get(k)
            && !body.contains_key(k)
        {
            body.insert(k.into(), v.clone());
        }
    }
    let a = api.call(Method::PUT, path, &Value::Object(body)).map_err(|e| hosting::engine(&what, &e))?;
    Ok(crate::vars::approval_of(&a).map_or(Upsert::Done("updated"), Upsert::Approval))
}

/// Deploys the prepared functions in manifest order; stops at the first
/// failure.
pub(crate) fn deploy(
    api: &ProjectApi,
    project: &str,
    prepared: Vec<Prepared>,
    vars: &mut super::deploy_writes::VarWrites,
    known: &mut dyn crate::vars::Known,
    wait: Wait,
    out: &mut dyn Write,
) -> Result<(), Failure> {
    let io = |e: std::io::Error| runtime(e);
    let endpoint = api.endpoint();
    for Prepared { f, packed, extra, worker } in prepared {
        let what = format!("{} {}", if worker { "room worker" } else { "function" }, f.id);
        let path = format!("/functions/{}", seg(&f.id).map_err(runtime)?);
        let done = match upsert_with(api, &f, &extra, &what, &path)? {
            Upsert::Done(d) => d,
            Upsert::Approval(id) => {
                // Its code and variables wait too: the next function goes on.
                writeln!(
                    out,
                    "{what}: waits for an owner or admin to approve it (approval {}; it holds or asks for a sensitive \
                     scope). Run zarpa deploy --functions again once it is approved",
                    term::line(&id)
                )
                .map_err(io)?;
                continue;
            }
        };
        writeln!(out, "{what}: {done}").map_err(io)?;
        let target = crate::vars::Target::Function(f.id.clone());
        super::deploy_writes::write_vars(api, vars, &target, &mut *known, out)?;
        hosting::print_skipped(&what, &packed, out)?;
        let mut fields = vec![("entrypoint", f.entrypoint.clone()), ("activate", "true".to_string())];
        if let Some(c) = &f.commands {
            fields.push(("commands", c.clone()));
        }
        let dep = api
            .upload(&format!("{path}/deployments"), &fields, &packed.archive)
            .map_err(|e| hosting::engine(&what, &e))?;
        let id = s(&dep, "$id").to_string();
        writeln!(
            out,
            "{what}: uploaded {} file(s), {} bytes ({} compressed), deployment {}",
            packed.paths.len(),
            packed.bytes,
            packed.archive.len(),
            term::line(&id)
        )
        .map_err(io)?;
        let dep_path = format!("{path}/deployments/{}", seg(&id).map_err(runtime)?);
        let dep = hosting::wait_build(api, &dep_path, dep, wait, &format!("{what} build"), out)?;
        if s(&dep, "status") != "ready" {
            return Err(hosting::build_failed(&what, &dep));
        }
        let mut function = api.get_opt(&path).map_err(|e| hosting::engine(&what, &e))?.unwrap_or_default();
        if s(&function, "deploymentId") != id {
            // The build ended ready but not active (the function gained
            // scopes meanwhile, or the engine did not activate it).
            function = api
                .call(Method::PATCH, &format!("{path}/deployment"), &json!({"deploymentId": id}))
                .map_err(|e| hosting::engine(&format!("{what}: activating {id}"), &e))?;
        }
        writeln!(out, "{what}: ready, active deployment {}", term::line(&id)).map_err(io)?;
        // A worker is started by the engine for its rooms, never called.
        if !worker {
            writeln!(out, "  url: {}", term::line(&hosting::function_url(endpoint, project, &f.id, &function)))
                .map_err(io)?;
        }
    }
    Ok(())
}
