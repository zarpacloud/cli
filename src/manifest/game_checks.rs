//! Semantic rules of `rooms[]`, `matchmaking[]` and `leaderboards[]` that the
//! JSON Schema cannot express: unique ids, permission grammar, worker paths
//! and function ids, `sendHz` up to `tickHz`, the input schema, queue sizes
//! and references between the blocks.
use super::game::{DEFAULT_TICK_HZ, RoomRule, WORKER_EXTENSIONS, default_function_id};
use super::{Issue, Manifest, ROLE, check_relative, input_schema};
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

static ROOM_PERMISSION_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r#"^(read|update)\("{}"\)$"#, *ROLE)).expect("room permission regex"));
static READ_ONLY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r#"^read\("{}"\)$"#, *ROLE)).expect("read permission regex"));

/// Room ids the engine reserves (WebSocket path segments).
const RESERVED_ROOM_IDS: [&str; 2] = ["ws", "worker"];

/// Settings of an authoritative room: only with `worker`.
const WORKER_ONLY: [&str; 8] =
    ["path", "function", "runtime", "memory", "tickHz", "sendHz", "aoiRadius", "inputSchema"];

pub(super) fn check(m: &Manifest, out: &mut Vec<Issue>) {
    check_rooms(m, out);
    check_queues(m, out);
    check_leaderboards(m, out);
}

fn worker_only_set(r: &RoomRule) -> Vec<&'static str> {
    let set = [
        r.path.is_some(),
        r.function.is_some(),
        r.runtime.is_some(),
        r.memory.is_some(),
        r.tick_hz.is_some(),
        r.send_hz.is_some(),
        r.aoi_radius.is_some(),
        r.input_schema.is_some(),
    ];
    WORKER_ONLY.iter().zip(set).filter(|(_, on)| *on).map(|(k, _)| *k).collect()
}

fn check_rooms(m: &Manifest, out: &mut Vec<Issue>) {
    let mut ids = HashSet::new();
    // Worker function id (lowercase) -> the first rule that names it.
    let mut workers: HashMap<String, (usize, &RoomRule)> = HashMap::new();
    let functions: HashSet<String> = m.functions.iter().map(|f| f.id.to_ascii_lowercase()).collect();
    for (ri, r) in m.rooms.iter().enumerate() {
        let at = format!("/rooms/{ri}");
        // Room ids are case-sensitive in the engine.
        if !ids.insert(r.id.as_str()) {
            out.push(Issue::new(format!("{at}/id"), format!("duplicate room rule \"{}\"", r.id)));
        }
        if RESERVED_ROOM_IDS.contains(&r.id.as_str()) {
            out.push(Issue::new(format!("{at}/id"), format!("\"{}\" is reserved (a rooms WebSocket path)", r.id)));
        }
        for (pi, p) in r.permissions.iter().enumerate() {
            if !ROOM_PERMISSION_RE.is_match(p) {
                out.push(Issue::new(
                    format!("{at}/permissions/{pi}"),
                    format!(
                        "invalid room permission {p}; a room rule takes only read(\"role\") (join, receive) and \
                         update(\"role\") (send, shared state)"
                    ),
                ));
            }
        }
        let Some(worker) = &r.worker else {
            for k in worker_only_set(r) {
                out.push(Issue::new(
                    format!("{at}/{k}"),
                    format!("\"{k}\" goes with \"worker\" (an authoritative room whose game logic runs in a worker)"),
                ));
            }
            continue;
        };
        check_worker(r, worker, &at, out);
        if let Some(s) = r.send_hz
            && s > r.tick_hz.unwrap_or(DEFAULT_TICK_HZ)
        {
            out.push(Issue::new(format!("{at}/sendHz"), "sendHz must not exceed tickHz (20 when left out)"));
        }
        if let Some(why) = r.input_schema.as_ref().and_then(input_schema::problem) {
            out.push(Issue::new(format!("{at}/inputSchema"), why));
        }
        let fid = r.function.clone().unwrap_or_else(|| default_function_id(&r.id));
        let fn_at = if r.function.is_some() { format!("{at}/function") } else { format!("{at}/id") };
        if functions.contains(&fid.to_ascii_lowercase()) {
            out.push(Issue::new(
                fn_at.clone(),
                format!(
                    "the worker's function id \"{fid}\" is already a function in functions[]; set \"function\" \
                     of this room to another id"
                ),
            ));
        }
        match workers.get(&fid.to_ascii_lowercase()) {
            Some((first, other)) if !same_worker(r, other) => out.push(Issue::new(
                fn_at,
                format!(
                    "rooms {first} and {ri} share the worker function \"{fid}\" but declare a different worker, \
                     path, runtime or memory; make them equal or give each its own \"function\""
                ),
            )),
            Some(_) => {}
            None => {
                workers.insert(fid.to_ascii_lowercase(), (ri, r));
            }
        }
    }
}

fn same_worker(a: &RoomRule, b: &RoomRule) -> bool {
    let norm = |s: &Option<String>| s.as_deref().map(|p| p.trim_start_matches("./").trim_end_matches('/').to_string());
    norm(&a.worker) == norm(&b.worker)
        && norm(&a.path) == norm(&b.path)
        && a.runtime == b.runtime
        && a.memory == b.memory
}

/// The worker file: relative, inside the project, a module type the
/// bootstrap imports, inside `path` (or a folder of its own).
fn check_worker(r: &RoomRule, worker: &str, at: &str, out: &mut Vec<Issue>) {
    let before = out.len();
    check_relative(worker, &format!("{at}/worker"), out);
    if let Some(p) = &r.path {
        check_relative(p, &format!("{at}/path"), out);
    }
    if out.len() > before {
        return;
    }
    if !WORKER_EXTENSIONS.iter().any(|e| worker.ends_with(e)) {
        out.push(Issue::new(format!("{at}/worker"), "worker must be a .ts, .mts, .js, .mjs or .cjs file"));
    }
    if worker.split('/').any(|c| c == "node_modules") {
        out.push(Issue::new(format!("{at}/worker"), "worker must not be inside node_modules"));
    }
    let worker = worker.trim_start_matches("./");
    match r.path.as_deref().map(|p| p.trim_start_matches("./").trim_end_matches('/')) {
        Some(p) if !worker.starts_with(&format!("{p}/")) => out.push(Issue::new(
            format!("{at}/worker"),
            "worker must be a file inside \"path\" (the folder uploaded as the worker's code)",
        )),
        None if !worker.contains('/') => out.push(Issue::new(
            format!("{at}/worker"),
            "put the worker in a folder of its own (such as rooms/match.ts), or set \"path\": the folder \
             is uploaded as the worker's code, never the whole project",
        )),
        _ => {}
    }
}

fn check_read_permissions(perms: &[String], what: &str, at: &str, out: &mut Vec<Issue>) {
    for (pi, p) in perms.iter().enumerate() {
        if !READ_ONLY_RE.is_match(p) {
            out.push(Issue::new(
                format!("{at}/permissions/{pi}"),
                format!("invalid {what} permission {p}; a {what} takes only read(\"role\")"),
            ));
        }
    }
}

fn check_queues(m: &Manifest, out: &mut Vec<Issue>) {
    let mut ids = HashSet::new();
    let boards: HashSet<&str> = m.leaderboards.iter().map(|b| b.id.as_str()).collect();
    for (qi, q) in m.matchmaking.iter().enumerate() {
        let at = format!("/matchmaking/{qi}");
        if !ids.insert(q.id.as_str()) {
            out.push(Issue::new(format!("{at}/id"), format!("duplicate matchmaking queue \"{}\"", q.id)));
        }
        // The engine's queue rules (`QueueConfig::parse`), with its defaults.
        if q.min_players() > q.max_players() {
            out.push(Issue::new(format!("{at}/minPlayers"), "minPlayers must not exceed maxPlayers (default 2)"));
        }
        if q.teams.is_some_and(|t| t == 1 || (t > 1 && q.max_players() % t != 0)) {
            out.push(Issue::new(format!("{at}/teams"), "teams must be 0, or at least 2 and divide maxPlayers"));
        }
        if q.max_party.is_some_and(|p| p > q.party_cap()) {
            out.push(Issue::new(
                format!("{at}/maxParty"),
                "maxParty must fit in one team (maxPlayers / teams, or maxPlayers without teams)",
            ));
        }
        let covered = m.rooms.iter().any(|r| r.id.strip_suffix('*').is_some_and(|p| q.room_prefix.starts_with(p)));
        if !covered {
            out.push(Issue::new(
                format!("{at}/roomPrefix"),
                format!(
                    "no room rule covers the matched rooms \"{}…\"; add a rule to rooms[] whose id is a pattern \
                     such as \"{}*\"",
                    q.room_prefix, q.room_prefix
                ),
            ));
        }
        if let Some(b) = &q.skill_leaderboard
            && !boards.contains(b.as_str())
        {
            out.push(Issue::new(
                format!("{at}/skillLeaderboard"),
                format!("skillLeaderboard \"{b}\" is not one of leaderboards[]"),
            ));
        }
        check_read_permissions(&q.permissions, "matchmaking queue", &at, out);
    }
}

fn check_leaderboards(m: &Manifest, out: &mut Vec<Issue>) {
    let mut ids = HashSet::new();
    for (bi, b) in m.leaderboards.iter().enumerate() {
        let at = format!("/leaderboards/{bi}");
        if !ids.insert(b.id.as_str()) {
            out.push(Issue::new(format!("{at}/id"), format!("duplicate leaderboard \"{}\"", b.id)));
        }
        check_read_permissions(&b.permissions, "leaderboard", &at, out);
    }
}
