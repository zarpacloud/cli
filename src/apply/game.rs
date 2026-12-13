//! Additive apply of the multiplayer blocks: room rules, matchmaking queues
//! and leaderboards. Each item is read first; a missing one is created, one
//! that differs in a declared setting is brought in line with a partial
//! `PUT`, and one only the engine has is never deleted. A setting
//! `zarpa.json` leaves out is not managed (the engine keeps its value).
use crate::manifest::{LeaderboardDecl, Manifest, QueueDecl, RoomRule, enum_str};
use crate::project::{Method, ProjectApi};
use anyhow::Context;
use serde_json::{Map, Value, json};

/// Room rule settings compared as they are (when declared).
const ROOM_SETTINGS: [&str; 10] = [
    "maxMembers",
    "stateWriters",
    "graceSeconds",
    "workerFunction",
    "tickHz",
    "sendHz",
    "aoiRadius",
    "inputSchema",
    "ticketRequired",
    "listed",
];

/// The engine's body of a room rule (`/v1/zarpa/rooms`).
pub fn room_body(r: &RoomRule) -> Value {
    let mut b = Map::new();
    b.insert("roomId".into(), json!(r.id));
    b.insert("name".into(), json!(r.name.clone().unwrap_or_else(|| r.id.clone())));
    b.insert("permissions".into(), json!(r.permissions));
    let mut put = |k: &str, v: Option<Value>| {
        if let Some(v) = v {
            b.insert(k.into(), v);
        }
    };
    put("maxMembers", r.max_members.map(|n| json!(n)));
    put("stateWriters", r.state_writers.map(|s| json!(s.as_str())));
    put("graceSeconds", r.grace_seconds.map(|g| json!(g)));
    if let Some(f) = r.worker_function() {
        put("authority", Some(json!("worker")));
        put("workerFunction", Some(json!(f)));
    }
    put("tickHz", r.tick_hz.map(|h| json!(h)));
    put("sendHz", r.send_hz.map(|h| json!(h)));
    put("aoiRadius", r.aoi_radius.map(|a| json!(a)));
    put("inputSchema", r.input_schema.clone());
    put("ticketRequired", r.ticket_required.map(|t| json!(t)));
    put("listed", r.listed.map(|l| json!(l)));
    Value::Object(b)
}

/// JSON equality where numbers compare by value (`50` equals `50.0`, as
/// the engine may store either).
pub fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same(x, y)),
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w)))
        }
        _ => a == b,
    }
}

/// The strings of `v[k]`, sorted (permissions and regions compare as sets).
fn sorted(v: &Value, k: &str) -> Vec<String> {
    let mut p: Vec<String> =
        v[k].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
    p.sort();
    p
}

/// The authority a rule body or engine rule names (`none` when absent).
fn authority(v: &Value) -> &str {
    v.get("authority").and_then(Value::as_str).unwrap_or("none")
}

/// Whether the engine's rule already says what the manifest's says.
pub fn room_matches(want: &Value, have: &Value) -> bool {
    sorted(want, "permissions") == sorted(have, "$permissions")
        && want["name"] == have["name"]
        && authority(want) == authority(have)
        && ROOM_SETTINGS.iter().all(|k| want.get(*k).is_none_or(|w| same(w, &have[*k])))
}

/// The partial update of a rule: the body without its id; a rule the
/// manifest made plain again drops its worker.
fn room_update(want: &Value, have: &Value) -> Value {
    let mut body = want.clone();
    if let Some(o) = body.as_object_mut() {
        o.remove("roomId");
        if authority(want) == "none" && authority(have) != "none" {
            o.insert("authority".into(), json!("none"));
            o.insert("workerFunction".into(), Value::Null);
        }
    }
    body
}

/// One engine item: what it is (for messages), its collection path, its
/// id and the body key that carries the id.
struct Item<'a> {
    what: &'a str,
    collection: &'a str,
    id: &'a str,
    id_key: &'a str,
}

/// Creates the item or brings it in line; returns what was done.
fn upsert(
    api: &ProjectApi,
    item: Item<'_>,
    want: Value,
    matches: impl Fn(&Value, &Value) -> bool,
    update: impl Fn(&Value, &Value) -> Value,
) -> anyhow::Result<&'static str> {
    let Item { what, collection, id, id_key } = item;
    let path = format!("{collection}/{}", crate::console::seg(id)?);
    Ok(match api.get_opt(&path).with_context(|| format!("reading {what} {id}"))? {
        None => {
            api.call(Method::POST, collection, &want).with_context(|| format!("creating {what} {id}"))?;
            "created"
        }
        Some(have) if matches(&want, &have) => "unchanged",
        Some(have) => {
            let mut body = update(&want, &have);
            if let Some(o) = body.as_object_mut() {
                o.remove(id_key);
            }
            api.call(Method::PUT, &path, &body).with_context(|| format!("updating {what} {id}"))?;
            "updated"
        }
    })
}

/// Applies the manifest's room rules (additive). Returns one line per rule.
pub fn apply_rooms(api: &ProjectApi, m: &Manifest) -> anyhow::Result<Vec<String>> {
    let mut lines = Vec::new();
    for r in &m.rooms {
        let item = Item { what: "room rule", collection: "/zarpa/rooms", id: &r.id, id_key: "roomId" };
        let done = upsert(api, item, room_body(r), room_matches, room_update)?;
        lines.push(format!("room rule {}: {done}", r.id));
    }
    Ok(lines)
}

/// The engine's body of a matchmaking queue.
pub fn queue_body(q: &QueueDecl) -> Value {
    let mut b = Map::new();
    b.insert("queueId".into(), json!(q.id));
    b.insert("roomPrefix".into(), json!(q.room_prefix));
    b.insert("minPlayers".into(), json!(q.min_players));
    b.insert("maxPlayers".into(), json!(q.max_players));
    let mut put = |k: &str, v: Option<Value>| {
        if let Some(v) = v {
            b.insert(k.into(), v);
        }
    };
    put("teams", q.teams.map(|n| json!(n)));
    put("maxParty", q.max_party.map(|n| json!(n)));
    put("skillWindow", q.skill_window.map(|n| json!(n)));
    put("skillWidenPerSecond", q.skill_widen_per_second.map(|n| json!(n)));
    put("maxWaitSeconds", q.max_wait_seconds.map(|n| json!(n)));
    put("timeoutSeconds", q.timeout_seconds.map(|n| json!(n)));
    put("regions", q.regions.as_ref().map(|r| json!(r)));
    put("skillLeaderboard", q.skill_leaderboard.as_ref().map(|s| json!(s)));
    b.insert("permissions".into(), json!(q.permissions));
    Value::Object(b)
}

/// Whether the engine's queue already says what the manifest's says.
pub fn queue_matches(want: &Value, have: &Value) -> bool {
    sorted(want, "permissions") == sorted(have, "$permissions")
        && want.get("regions").is_none_or(|_| sorted(want, "regions") == sorted(have, "regions"))
        && want
            .as_object()
            .into_iter()
            .flatten()
            .all(|(k, w)| matches!(k.as_str(), "queueId" | "permissions" | "regions") || same(w, &have[k.as_str()]))
}

/// The engine's body of a leaderboard (its name defaults to its id).
pub fn leaderboard_body(b: &LeaderboardDecl) -> Value {
    json!({
        "leaderboardId": b.id,
        "name": b.name.clone().unwrap_or_else(|| b.id.clone()),
        "sort": enum_str(&b.sort),
        "operator": enum_str(&b.operator),
        "reset": enum_str(&b.reset),
        "permissions": b.permissions,
    })
}

/// Whether the engine's leaderboard already says what the manifest's says.
pub fn leaderboard_matches(want: &Value, have: &Value) -> bool {
    sorted(want, "permissions") == sorted(have, "$permissions")
        && ["name", "sort", "operator", "reset"].iter().all(|k| want[*k] == have[*k])
}

/// Applies the manifest's leaderboards (additive), before the queues that
/// take their skill from them.
pub fn apply_leaderboards(api: &ProjectApi, m: &Manifest) -> anyhow::Result<Vec<String>> {
    let mut lines = Vec::new();
    for b in &m.leaderboards {
        let item = Item { what: "leaderboard", collection: "/zarpa/leaderboards", id: &b.id, id_key: "leaderboardId" };
        let done = upsert(api, item, leaderboard_body(b), leaderboard_matches, keep)?;
        lines.push(format!("leaderboard {}: {done}", b.id));
    }
    Ok(lines)
}

/// Applies the manifest's matchmaking queues (additive).
pub fn apply_queues(api: &ProjectApi, m: &Manifest) -> anyhow::Result<Vec<String>> {
    let mut lines = Vec::new();
    for q in &m.matchmaking {
        let item =
            Item { what: "matchmaking queue", collection: "/zarpa/matchmaking/queues", id: &q.id, id_key: "queueId" };
        let done = upsert(api, item, queue_body(q), queue_matches, keep)?;
        lines.push(format!("matchmaking queue {}: {done}", q.id));
    }
    Ok(lines)
}

/// The update body is the declared body.
fn keep(want: &Value, _: &Value) -> Value {
    want.clone()
}

/// Room rules, then leaderboards, then queues (a queue names a leaderboard
/// and the rule that covers its rooms). One line per item.
pub fn apply_multiplayer(api: &ProjectApi, m: &Manifest) -> anyhow::Result<Vec<String>> {
    let mut lines = apply_rooms(api, m)?;
    lines.extend(apply_leaderboards(api, m)?);
    lines.extend(apply_queues(api, m)?);
    Ok(lines)
}
