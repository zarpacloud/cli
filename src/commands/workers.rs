//! Room workers (`rooms[].worker`): each is deployed as a function, exactly
//! like the functions of `zarpa.json` (same packing, key scan, build and
//! activation; see [`super::functions`]). The engine's rooms supervisor
//! pins the function's active deployment and its bootstrap
//! (`/opt/zarpa/worker.mjs`, Node 22 or Bun) imports the entry, so the
//! function holds the game module and nothing calls it over HTTP.
//!
//! The uploaded folder is the rule's `path`, or the folder holding the
//! worker; a `package.json` there is installed by the engine's build like
//! any function's. TypeScript runs as it is: Bun natively, Node 22 by
//! stripping types (erasable syntax and `.ts` import paths).
use super::functions::Prepared;
use super::hosting;
use super::{Failure, usage};
use crate::manifest::{Function, Manifest, RoomWorker, memory_specification};
use serde_json::{Map, Value, json};
use std::path::Path;

/// Longest function name the engine keeps.
const NAME_MAX: usize = 128;

/// The function a worker is deployed as: no role may execute it (it is
/// not an HTTP function), no schedule or events.
pub fn function_of(w: &RoomWorker) -> Function {
    let mut name = format!("Room worker: {}", w.rooms.join(", "));
    if name.chars().count() > NAME_MAX {
        name = name.chars().take(NAME_MAX - 1).collect::<String>() + "…";
    }
    Function {
        id: w.function.clone(),
        name,
        path: w.root.clone(),
        runtime: w.runtime,
        entrypoint: w.entry.clone(),
        execute: Vec::new(),
        public: false,
        schedule: None,
        events: Vec::new(),
        timeout: None,
        commands: None,
        scopes: None,
        variables: Vec::new(),
    }
}

/// The settings a worker manages beyond a function's: its size.
pub fn extra_settings(w: &RoomWorker) -> Map<String, Value> {
    let mut m = Map::new();
    if let Some(spec) = w.memory.and_then(memory_specification) {
        m.insert("runtimeSpecification".into(), json!(spec));
    }
    m
}

/// Checks and packs every room worker; writes nothing.
pub(crate) fn prepare(m: &Manifest, dir: &Path) -> Result<Vec<Prepared>, Failure> {
    let mut out = Vec::new();
    for w in m.room_workers() {
        let what = format!("room worker {}", w.function);
        let root = crate::pack::inside(dir, &w.root).map_err(|e| usage(format!("{what}: folder {e}")))?;
        let packed = hosting::pack_folder(&what, &root)?;
        if !packed.paths.contains(&w.entry) {
            return Err(usage(format!(
                "{what}: worker {} is not a file in the uploaded folder {} (left out, or missing)",
                crate::term::line(&w.entry),
                crate::term::line(&w.root)
            )));
        }
        out.push(Prepared { f: function_of(&w), packed, extra: extra_settings(&w), worker: true });
    }
    Ok(out)
}
