//! The multiplayer blocks of `zarpa.json` (version 2): authoritative room
//! rules with a worker, matchmaking queues and leaderboards.
use serde_json::{Value, json};
use zarpa_cli::manifest::{self, Issue, Manifest, Mode, Runtime};

fn ok(v: &Value) -> Manifest {
    manifest::validate(v, Mode::Project).unwrap_or_else(|e| panic!("should be valid: {e:#?}"))
}

fn issues(v: &Value) -> Vec<Issue> {
    manifest::validate(v, Mode::Project).expect_err("manifest should be invalid")
}

/// Some issue sits at exactly `path` and its message mentions `needle`.
fn assert_issue(v: &Value, path: &str, needle: &str) {
    let all = issues(v);
    assert!(
        all.iter().any(|i| i.path == path && i.message.contains(needle)),
        "no issue at {path:?} mentioning {needle:?}; got {all:#?}"
    );
}

const USERS: [&str; 2] = ["read(\"users\")", "update(\"users\")"];

/// A full multiplayer manifest: a game room, a lobby, a queue, a board.
fn game() -> Value {
    json!({
        "schemaVersion": 2,
        "rooms": [
            {"id": "match-*", "worker": "rooms/match.ts", "permissions": USERS, "maxMembers": 4,
             "tickHz": 30, "sendHz": 15, "aoiRadius": 50, "memory": 1024, "ticketRequired": true,
             "inputSchema": {"move": {"fields": {"x": {"type": "number", "min": -500, "max": 500},
                                                 "y": {"type": "number"}},
                                      "move": {"x": "x", "y": "y", "maxSpeed": 8}},
                             "play": {"fields": {"card": {"type": "string", "maxLen": 16, "enum": ["giant"]}},
                                      "cooldownMs": 500}}},
            {"id": "lobby", "permissions": ["read(\"users\")"], "listed": true}
        ],
        "matchmaking": [{"id": "duel", "roomPrefix": "match-", "minPlayers": 2, "maxPlayers": 2,
                         "maxParty": 2, "skillWindow": 100, "skillWidenPerSecond": 10, "maxWaitSeconds": 30,
                         "timeoutSeconds": 120, "regions": ["eu", "us-east"], "skillLeaderboard": "elo",
                         "permissions": ["read(\"users\")"]}],
        "leaderboards": [{"id": "elo", "name": "Rating", "sort": "desc", "operator": "latest", "reset": "monthly",
                          "permissions": ["read(\"users\")"]}]
    })
}

#[test]
fn full_game_manifest_parses_with_worker_defaults() {
    let m = ok(&game());
    let workers = m.room_workers();
    assert_eq!(workers.len(), 1);
    let w = &workers[0];
    assert_eq!((w.function.as_str(), w.root.as_str(), w.entry.as_str()), ("room-match", "rooms", "match.ts"));
    // TypeScript on Bun by default (the design's default worker runtime).
    assert_eq!(w.runtime, Runtime::Bun13);
    assert_eq!(w.memory, Some(1024));
    assert_eq!(m.rooms[1].worker_function(), None);
    assert!(m.requires(manifest::Capability::Rooms) && m.requires(manifest::Capability::Functions));
    assert_eq!(m.matchmaking[0].skill_leaderboard.as_deref(), Some("elo"));
}

#[test]
fn derived_function_ids_fit_the_engine() {
    assert_eq!(manifest::default_function_id("match-*"), "room-match");
    assert_eq!(manifest::default_function_id("arena_"), "room-arena");
    let long = manifest::default_function_id(&format!("{}*", "a".repeat(35)));
    assert_eq!(long.len(), 36);
    assert!(long.starts_with("room-a"));
}

#[test]
fn worker_path_folder_and_shared_function() {
    let mut v = game();
    v["rooms"][0]["path"] = json!("game");
    v["rooms"][0]["worker"] = json!("game/rooms/match.ts");
    v["rooms"][0]["function"] = json!("arena");
    v["rooms"][0]["runtime"] = json!("node-22");
    v["rooms"][1] = json!({"id": "duel-*", "worker": "./game/rooms/match.ts", "path": "game/", "function": "arena",
                           "runtime": "node-22", "memory": 1024, "permissions": USERS});
    let m = ok(&v);
    let w = m.room_workers();
    assert_eq!(w.len(), 1, "rooms naming one function share one worker");
    assert_eq!((w[0].root.as_str(), w[0].entry.as_str()), ("game", "rooms/match.ts"));
    assert_eq!(w[0].rooms, ["match-*", "duel-*"]);
    assert_eq!(w[0].runtime, Runtime::Node22);
    // The same function with another worker is refused.
    v["rooms"][1]["memory"] = json!(2048);
    assert_issue(&v, "/rooms/1/function", "share the worker function \"arena\"");
}

#[test]
fn worker_paths_are_checked() {
    let cases = [
        (json!("../outside/match.ts"), "/rooms/0/worker", "inside the template folder"),
        (json!("/abs/match.ts"), "/rooms/0/worker", "inside the template folder"),
        (json!("rooms/match.py"), "/rooms/0/worker", ".ts, .mts, .js, .mjs or .cjs"),
        (json!("match.ts"), "/rooms/0/worker", "folder of its own"),
        (json!("node_modules/x/match.js"), "/rooms/0/worker", "node_modules"),
    ];
    for (worker, path, needle) in cases {
        let mut v = game();
        v["rooms"][0]["worker"] = worker;
        assert_issue(&v, path, needle);
    }
    let mut v = game();
    v["rooms"][0]["path"] = json!("other");
    assert_issue(&v, "/rooms/0/worker", "inside \"path\"");
}

#[test]
fn worker_settings_need_a_worker() {
    for (k, val) in [
        ("tickHz", json!(20)),
        ("sendHz", json!(10)),
        ("aoiRadius", json!(5)),
        ("inputSchema", json!({})),
        ("function", json!("f")),
        ("runtime", json!("bun-1.3")),
        ("memory", json!(512)),
        ("path", json!("rooms")),
    ] {
        let mut v = game();
        v["rooms"][1][k] = val;
        assert_issue(&v, &format!("/rooms/1/{k}"), "goes with \"worker\"");
    }
}

#[test]
fn rates_memory_and_unknown_keys_are_refused() {
    let schema_cases = [
        ("tickHz", json!(0), "/rooms/0/tickHz"),
        ("tickHz", json!(61), "/rooms/0/tickHz"),
        ("sendHz", json!(61), "/rooms/0/sendHz"),
        ("memory", json!(256), "/rooms/0/memory"),
        ("memory", json!(4096), "/rooms/0/memory"),
        ("aoiRadius", json!(0), "/rooms/0/aoiRadius"),
        ("runtime", json!("python-3"), "/rooms/0/runtime"),
        ("ticketRequired", json!("yes"), "/rooms/0/ticketRequired"),
    ];
    for (k, val, path) in schema_cases {
        let mut v = game();
        v["rooms"][0][k] = val;
        assert!(issues(&v).iter().any(|i| i.path == path), "{k}: no issue at {path}");
    }
    let mut v = game();
    v["rooms"][0]["authority"] = json!("worker");
    assert!(issues(&v).iter().any(|i| i.message.contains("authority")), "unknown keys are refused");
    // sendHz above tickHz, or above the default 20 when tickHz is left out.
    let mut v = game();
    v["rooms"][0]["sendHz"] = json!(40);
    assert_issue(&v, "/rooms/0/sendHz", "must not exceed tickHz");
    v["rooms"][0].as_object_mut().unwrap().remove("tickHz");
    v["rooms"][0]["sendHz"] = json!(21);
    assert_issue(&v, "/rooms/0/sendHz", "must not exceed tickHz");
}

#[test]
fn input_schema_is_checked_like_the_engine() {
    let bad = [
        (json!({"move": {"fields": {"x": {"type": "float"}}}}), "type must be"),
        (json!({"move": {"fields": {"t": {"type": "number"}}}}), "not \"t\""),
        (json!({"move": {"fields": {"x": {"type": "number", "extra": 1}}}}), "unknown key"),
        (json!({"move": {"fields": {"x": {"type": "int", "min": 0.5}}}}), "integers"),
        (json!({"move": {"fields": {"s": {"type": "string", "maxLen": 5000}}}}), "maxLen"),
        (json!({"move": {"cooldownMs": -1}}), "cooldownMs"),
        (
            json!({"move": {"fields": {"x": {"type": "string"}, "y": {"type": "number"}},
                         "move": {"x": "x", "y": "y", "maxSpeed": 2}}}),
            "required number fields",
        ),
        (
            json!({"move": {"fields": {"x": {"type": "number"}, "y": {"type": "number"}},
                         "move": {"x": "x", "y": "y", "maxSpeed": 0}}}),
            "maxSpeed",
        ),
    ];
    for (schema, needle) in bad {
        let mut v = game();
        v["rooms"][0]["inputSchema"] = schema;
        assert_issue(&v, "/rooms/0/inputSchema", needle);
    }
    let mut v = game();
    let kinds: serde_json::Map<String, Value> = (0..33).map(|i| (format!("k{i}"), json!({}))).collect();
    v["rooms"][0]["inputSchema"] = Value::Object(kinds);
    assert_issue(&v, "/rooms/0/inputSchema", "at most 32");
}

#[test]
fn reserved_ids_and_function_clashes() {
    let mut v = game();
    v["rooms"][1]["id"] = json!("worker");
    assert_issue(&v, "/rooms/1/id", "reserved");
    let mut v = game();
    v["functions"] = json!([{"id": "room-match", "name": "X", "path": "fn", "runtime": "node-22",
                             "entrypoint": "index.js", "execute": []}]);
    assert_issue(&v, "/rooms/0/id", "already a function in functions[]");
}

#[test]
fn queues_are_checked() {
    let mut v = game();
    v["matchmaking"][0]["minPlayers"] = json!(3);
    assert_issue(&v, "/matchmaking/0/minPlayers", "must not exceed maxPlayers");
    let mut v = game();
    v["matchmaking"][0]["roomPrefix"] = json!("arena-");
    assert_issue(&v, "/matchmaking/0/roomPrefix", "no room rule covers");
    let mut v = game();
    v["matchmaking"][0]["roomPrefix"] = json!("match-duel-");
    ok(&v);
    let mut v = game();
    v["matchmaking"][0]["skillLeaderboard"] = json!("ghost");
    assert_issue(&v, "/matchmaking/0/skillLeaderboard", "not one of leaderboards[]");
    let mut v = game();
    v["matchmaking"][0]["permissions"] = json!(["update(\"users\")"]);
    assert_issue(&v, "/matchmaking/0/permissions/0", "only read(\"role\")");
    let mut v = game();
    v["matchmaking"][0]["teams"] = json!(4);
    assert_issue(&v, "/matchmaking/0/teams", "must not exceed maxPlayers");
    let mut v = game();
    let q = v["matchmaking"][0].clone();
    v["matchmaking"].as_array_mut().unwrap().push(q);
    assert_issue(&v, "/matchmaking/1/id", "duplicate");
    for (k, val) in [("roomPrefix", json!("x".repeat(25))), ("regions", json!(["EU"])), ("queueId", json!("d"))] {
        let mut v = game();
        v["matchmaking"][0][k] = val;
        assert!(!issues(&v).is_empty(), "{k} should be refused");
    }
}

#[test]
fn leaderboards_are_checked() {
    let mut v = game();
    v["leaderboards"][0]["sort"] = json!("up");
    assert!(issues(&v).iter().any(|i| i.path == "/leaderboards/0/sort"));
    let mut v = game();
    v["leaderboards"][0]["permissions"] = json!(["write(\"users\")"]);
    assert_issue(&v, "/leaderboards/0/permissions/0", "only read(\"role\")");
    let mut v = game();
    v["leaderboards"][0].as_object_mut().unwrap().remove("reset");
    assert!(!issues(&v).is_empty());
    let mut v = game();
    let b = v["leaderboards"][0].clone();
    v["leaderboards"].as_array_mut().unwrap().push(b);
    assert_issue(&v, "/leaderboards/1/id", "duplicate");
}

#[test]
fn version_one_and_requires_name_the_new_blocks() {
    let mut v = game();
    v["schemaVersion"] = json!(1);
    for p in ["/matchmaking", "/leaderboards"] {
        assert!(issues(&v).iter().any(|i| i.path == p && i.message.contains("schemaVersion")), "{p}");
    }
    let mut v = game();
    v["requires"] = json!(["functions"]);
    assert_issue(&v, "/requires", "matchmaking queues are declared");
    v["requires"] = json!(["rooms"]);
    assert_issue(&v, "/requires", "a room has a worker");
}
