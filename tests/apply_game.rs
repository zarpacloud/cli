//! Idempotent apply of room rules, leaderboards and matchmaking queues:
//! what the engine already holds is left alone, a difference is a partial
//! `PUT` without the id, and nothing is ever deleted.
use httpmock::prelude::*;
use httpmock::{Mock, MockServer};
use serde_json::{Value, json};
use zarpa_cli::apply;
use zarpa_cli::endpoint::Endpoint;
use zarpa_cli::http::Secret;
use zarpa_cli::manifest::{self, Manifest, Mode};
use zarpa_cli::project::{KeySource, ProjectApi};

const USERS: [&str; 2] = ["read(\"users\")", "update(\"users\")"];

fn api(server: &MockServer) -> ProjectApi {
    ProjectApi::new(Endpoint::parse(&server.base_url()).unwrap(), "shop", KeySource::Fixed(Secret::new("zk_test")))
}

fn manifest_of(v: Value) -> Manifest {
    manifest::validate(&v, Mode::Project).unwrap()
}

fn game() -> Manifest {
    manifest_of(json!({"schemaVersion": 2,
        "rooms": [{"id": "match-*", "worker": "rooms/match.ts", "permissions": USERS, "tickHz": 30, "aoiRadius": 50,
                   "inputSchema": {"move": {"fields": {"x": {"type": "number", "min": -5.5}}}}}],
        "matchmaking": [{"id": "duel", "roomPrefix": "match-", "minPlayers": 2, "maxPlayers": 2,
                         "regions": ["eu", "us"], "skillWindow": 100, "permissions": ["read(\"users\")"]}],
        "leaderboards": [{"id": "elo", "name": "Rating", "sort": "desc", "operator": "best", "reset": "weekly",
                          "permissions": ["read(\"users\")"]}]}))
}

fn answer<'a>(server: &'a MockServer, path: &'static str, body: Value) -> Mock<'a> {
    server.mock(|when, then| {
        when.method(GET).path(path);
        then.status(200).json_body(body);
    })
}

/// The engine's copies of [`game`], as its routes would answer them (with
/// defaults it fills in, other orders and `50.0` for `50`).
fn engine_copies(server: &MockServer) -> [Mock<'_>; 3] {
    [
        answer(
            server,
            "/v1/zarpa/rooms/match-%2A",
            json!({"$id": "match-*", "name": "match-*",
            "$permissions": ["update(\"users\")", "read(\"users\")"], "maxMembers": null, "stateWriters": "members",
            "graceSeconds": 30, "authority": "worker", "workerFunction": "room-match", "tickHz": 30, "sendHz": 20,
            "aoiRadius": 50.0, "inputSchema": {"move": {"fields": {"x": {"min": -5.5, "type": "number"}}}},
            "ticketRequired": false, "listed": false}),
        ),
        answer(
            server,
            "/v1/zarpa/leaderboards/elo",
            json!({"$id": "elo", "name": "Rating", "sort": "desc", "operator": "best", "reset": "weekly",
            "season": 2914, "seasonStartedAt": "2026-12-07T00:00:00.000+00:00", "$permissions": ["read(\"users\")"],
            "$createdAt": "2026-12-13T00:00:00.000+00:00", "$updatedAt": "2026-12-13T00:00:00.000+00:00"}),
        ),
        answer(
            server,
            "/v1/zarpa/matchmaking/queues/duel",
            json!({"$id": "duel", "$createdAt": "2026-12-13T00:00:00.000+00:00",
            "$updatedAt": "2026-12-13T00:00:00.000+00:00", "roomPrefix": "match-", "minPlayers": 2, "maxPlayers": 2, "teams": null, "regions": ["us", "eu"], "skillWindow": 100.0,
            "$permissions": ["read(\"users\")"]}),
        ),
    ]
}

fn writes(server: &MockServer) -> Mock<'_> {
    server.mock(|when, then| {
        when.is_true(|req| req.method_str() != "GET");
        then.status(500);
    })
}

#[test]
fn rerun_changes_nothing() {
    let server = MockServer::start();
    let _copies = engine_copies(&server);
    let writes = writes(&server);
    let lines = apply::apply_multiplayer(&api(&server), &game()).unwrap();
    assert_eq!(
        lines,
        ["room rule match-*: unchanged", "leaderboard elo: unchanged", "matchmaking queue duel: unchanged"]
    );
    assert_eq!(writes.calls(), 0);
}

#[test]
fn differences_are_partial_puts_without_the_id() {
    let server = MockServer::start();
    let [mut rule, mut board, mut queue] = engine_copies(&server);
    rule.delete();
    board.delete();
    queue.delete();
    // A plain rule on the engine; another operator; a smaller queue.
    answer(
        &server,
        "/v1/zarpa/rooms/match-%2A",
        json!({"$id": "match-*", "name": "match-*",
        "$permissions": USERS, "authority": "none", "workerFunction": null, "tickHz": 20}),
    );
    answer(
        &server,
        "/v1/zarpa/leaderboards/elo",
        json!({"$id": "elo", "name": "Rating", "sort": "desc",
        "operator": "sum", "reset": "weekly", "$permissions": ["read(\"users\")"]}),
    );
    answer(
        &server,
        "/v1/zarpa/matchmaking/queues/duel",
        json!({"$id": "duel", "roomPrefix": "match-",
        "minPlayers": 1, "maxPlayers": 2, "regions": ["eu", "us"], "skillWindow": 100, "$permissions": ["read(\"users\")"]}),
    );
    let puts: Vec<Mock<'_>> = [
        ("/v1/zarpa/rooms/match-%2A", r#"{"authority": "worker", "workerFunction": "room-match", "tickHz": 30}"#),
        ("/v1/zarpa/leaderboards/elo", r#"{"operator": "best"}"#),
        ("/v1/zarpa/matchmaking/queues/duel", r#"{"minPlayers": 2}"#),
    ]
    .into_iter()
    .map(|(path, includes)| {
        server.mock(|when, then| {
            when.method(PUT).path(path).json_body_includes(includes).is_true(|req| {
                let body: Value = serde_json::from_slice(&req.body_vec()).unwrap_or_default();
                ["roomId", "leaderboardId", "queueId"].iter().all(|k| body.get(*k).is_none())
            });
            then.status(200).json_body(json!({}));
        })
    })
    .collect();
    let lines = apply::apply_multiplayer(&api(&server), &game()).unwrap();
    assert_eq!(lines, ["room rule match-*: updated", "leaderboard elo: updated", "matchmaking queue duel: updated"]);
    for p in &puts {
        p.assert_calls(1);
    }
}

#[test]
fn a_rule_made_plain_again_drops_its_worker() {
    let server = MockServer::start();
    let m = manifest_of(json!({"schemaVersion": 2, "rooms": [{"id": "lobby", "permissions": ["read(\"users\")"]}]}));
    answer(
        &server,
        "/v1/zarpa/rooms/lobby",
        json!({"$id": "lobby", "name": "lobby", "$permissions": ["read(\"users\")"],
        "authority": "worker", "workerFunction": "room-lobby"}),
    );
    let put = server.mock(|when, then| {
        when.method(PUT).path("/v1/zarpa/rooms/lobby").json_body(
            json!({"name": "lobby", "permissions": ["read(\"users\")"], "authority": "none", "workerFunction": null}),
        );
        then.status(200).json_body(json!({}));
    });
    assert_eq!(apply::apply_rooms(&api(&server), &m).unwrap(), ["room rule lobby: updated"]);
    put.assert();
}

#[test]
fn numbers_compare_by_value() {
    assert!(apply::same(&json!({"a": [1, 2.5]}), &json!({"a": [1.0, 2.5]})));
    assert!(!apply::same(&json!({"a": 1}), &json!({"a": 1, "b": 2})));
    assert!(!apply::same(&json!("1"), &json!(1)));
}
