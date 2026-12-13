//! Multiplayer blocks of `zarpa.json` (version 2): `rooms[]` (room rules,
//! authoritative when they name a `worker`), `matchmaking[]` (queues) and
//! `leaderboards[]`. The types mirror the engine's REST bodies
//! (`/v1/zarpa/rooms`, `/v1/zarpa/matchmaking/queues`,
//! `/v1/zarpa/leaderboards`); the cross-field rules live in [`super::game_checks`].
use super::Runtime;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Who writes a room's shared state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StateWriters {
    Members,
    Server,
}

impl StateWriters {
    pub fn as_str(self) -> &'static str {
        match self {
            StateWriters::Members => "members",
            StateWriters::Server => "server",
        }
    }
}

/// A room rule (version 2, `rooms[]`), the body of `/v1/zarpa/rooms`. With
/// `worker` the rule is authoritative (`authority: "worker"`): the worker
/// file is deployed as a function and runs the game logic.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomRule {
    /// A room id, or a prefix pattern ending in `*`.
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Only `read("<role>")` and `update("<role>")`.
    pub permissions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_members: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grace_seconds: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_writers: Option<StateWriters>,
    /// The game module (relative to the project folder) the worker imports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<String>,
    /// The folder uploaded as the worker's code; default: the folder that
    /// holds `worker`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The function id the worker is deployed as; default `room-<id>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function: Option<String>,
    /// Default [`DEFAULT_WORKER_RUNTIME`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<Runtime>,
    /// Worker memory in MB ([`WORKER_MEMORY_SPECS`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tick_hz: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_hz: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aoi_radius: Option<f64>,
    /// Allowed client inputs, checked by the engine before the worker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_schema: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket_required: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listed: Option<bool>,
}

/// The engine's default tick rate (a `sendHz` must not exceed it when
/// `tickHz` is left out).
pub const DEFAULT_TICK_HZ: u32 = 20;

/// TypeScript runs as it is on Bun (the design's default worker runtime).
pub const DEFAULT_WORKER_RUNTIME: Runtime = Runtime::Bun13;

/// Worker memory sizes and the function specification that gives each.
/// The engine sizes a worker from its function's specification, whose
/// smallest is 512 MB, so 256 MB is not offered yet.
pub const WORKER_MEMORY_SPECS: [(u32, &str); 3] =
    [(512, "s-1vcpu-512mb"), (1024, "s-1vcpu-1gb"), (2048, "s-2vcpu-2gb")];

/// File types the worker bootstrap can import (Node 22 strips TypeScript
/// types; Bun runs it natively).
pub const WORKER_EXTENSIONS: [&str; 5] = [".ts", ".mts", ".js", ".mjs", ".cjs"];

impl RoomRule {
    /// The function the worker is deployed as, when the rule has one.
    pub fn worker_function(&self) -> Option<String> {
        self.worker.as_ref()?;
        Some(self.function.clone().unwrap_or_else(|| default_function_id(&self.id)))
    }
}

/// `room-<id>` without the pattern's `*` and trailing separators, cut to
/// the engine's 36-character ids (`match-*` → `room-match`).
pub fn default_function_id(room: &str) -> String {
    let trim = |s: &str| s.trim_end_matches(['*', '-', '.', '_']).to_string();
    let mut id = format!("room-{}", trim(room));
    id.truncate(36);
    trim(&id)
}

/// The function specification for `memory` MB.
pub fn memory_specification(memory: u32) -> Option<&'static str> {
    WORKER_MEMORY_SPECS.iter().find(|(mb, _)| *mb == memory).map(|(_, s)| *s)
}

/// One room worker to deploy: the function that one or more rules name.
#[derive(Debug, Clone, PartialEq)]
pub struct RoomWorker {
    pub function: String,
    /// The uploaded folder, relative to the project folder.
    pub root: String,
    /// The game module, relative to `root`.
    pub entry: String,
    pub runtime: Runtime,
    pub memory: Option<u32>,
    /// The rule ids it serves.
    pub rooms: Vec<String>,
}

/// The worker of a rule (its function, folder, entry, runtime and memory);
/// `None` for a plain rule or a path the validation refuses.
pub fn worker_of(r: &RoomRule) -> Option<RoomWorker> {
    let worker = r.worker.as_deref()?.trim_start_matches("./");
    let root = match r.path.as_deref() {
        Some(p) => p.trim_start_matches("./").trim_end_matches('/').to_string(),
        None => worker.rsplit_once('/').map(|(dir, _)| dir.to_string())?,
    };
    let entry = worker.strip_prefix(&format!("{root}/"))?.to_string();
    Some(RoomWorker {
        function: r.worker_function()?,
        root,
        entry,
        runtime: r.runtime.unwrap_or(DEFAULT_WORKER_RUNTIME),
        memory: r.memory,
        rooms: vec![r.id.clone()],
    })
}

/// The room workers to deploy, one per function id, in manifest order.
pub fn room_workers(rooms: &[RoomRule]) -> Vec<RoomWorker> {
    let mut out: Vec<RoomWorker> = Vec::new();
    for w in rooms.iter().filter_map(worker_of) {
        match out.iter_mut().find(|o| o.function == w.function) {
            Some(o) => o.rooms.extend(w.rooms),
            None => out.push(w),
        }
    }
    out
}

/// A matchmaking queue (version 2, `matchmaking[]`), the body of
/// `/v1/zarpa/matchmaking/queues` (`id` is its `queueId`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QueueDecl {
    pub id: String,
    /// Matched rooms are `<roomPrefix><12 hex>`; a `rooms[]` pattern covers them.
    pub room_prefix: String,
    /// Default: `maxPlayers`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_players: Option<u32>,
    /// Default [`DEFAULT_MAX_PLAYERS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_players: Option<u32>,
    /// `0` (none) or at least 2, dividing `maxPlayers`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub teams: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_party: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_window: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_widen_per_second: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_wait_seconds: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub regions: Option<Vec<String>>,
    /// The leaderboard whose current-season score is the player's skill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_leaderboard: Option<String>,
    /// Only `read("<role>")`: who may join the queue.
    pub permissions: Vec<String>,
}

/// The engine's `maxPlayers` when a queue leaves it out.
pub const DEFAULT_MAX_PLAYERS: u32 = 2;

impl QueueDecl {
    /// `maxPlayers` as the engine applies it.
    pub fn max_players(&self) -> u32 {
        self.max_players.unwrap_or(DEFAULT_MAX_PLAYERS)
    }

    /// `minPlayers` as the engine applies it.
    pub fn min_players(&self) -> u32 {
        self.min_players.unwrap_or_else(|| self.max_players())
    }

    /// The largest party: one team's seats, or the whole match without teams.
    pub fn party_cap(&self) -> u32 {
        match self.teams {
            Some(t) if t > 1 => self.max_players() / t,
            _ => self.max_players(),
        }
    }
}

/// How scores rank.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BoardSort {
    Desc,
    Asc,
}

/// How a new score combines with the stored one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BoardOperator {
    Best,
    Latest,
    Sum,
}

/// When a new season starts (UTC).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BoardReset {
    Never,
    Daily,
    Weekly,
    Monthly,
}

/// A leaderboard (version 2, `leaderboards[]`), the body of
/// `/v1/zarpa/leaderboards` (`id` is its `leaderboardId`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LeaderboardDecl {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub sort: BoardSort,
    pub operator: BoardOperator,
    pub reset: BoardReset,
    /// Only `read("<role>")`: who may read the scores.
    pub permissions: Vec<String>,
}

/// The engine's name of a lowercase enum value (`"desc"`, `"best"`, ...).
pub fn enum_str<T: Serialize>(v: &T) -> String {
    serde_json::to_value(v).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}
