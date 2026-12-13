//! Matchmaking queues in `zarpa.json` follow the engine's queue parser
//! (`QueueConfig::parse`): its defaults, team and party rules and ranges.
use serde_json::{Value, json};
use zarpa_cli::manifest::{self, Issue, Manifest, Mode};

fn ok(v: &Value) -> Manifest {
    manifest::validate(v, Mode::Project).unwrap_or_else(|e| panic!("should be valid: {e:#?}"))
}

fn issues(v: &Value) -> Vec<Issue> {
    manifest::validate(v, Mode::Project).expect_err("manifest should be invalid")
}

fn assert_issue(v: &Value, path: &str, needle: &str) {
    let all = issues(v);
    assert!(
        all.iter().any(|i| i.path == path && i.message.contains(needle)),
        "no issue at {path:?} mentioning {needle:?}; got {all:#?}"
    );
}

/// A room rule covering `match-…` and one queue with only what it needs.
fn game() -> Value {
    json!({"schemaVersion": 2,
        "rooms": [{"id": "match-*", "permissions": ["read(\"users\")"]}],
        "matchmaking": [{"id": "duel", "roomPrefix": "match-", "permissions": ["read(\"users\")"]}]})
}

/// The engine's `QueueConfig::parse` rules and defaults.
#[test]
fn queues_follow_the_engine_parser() {
    let base = game;
    // maxPlayers defaults to 2, minPlayers to maxPlayers.
    let m = ok(&base());
    assert_eq!((m.matchmaking[0].min_players(), m.matchmaking[0].max_players()), (2, 2));
    let mut v = base();
    v["matchmaking"][0]["minPlayers"] = json!(3);
    assert_issue(&v, "/matchmaking/0/minPlayers", "must not exceed maxPlayers");
    // Teams: 0, or at least 2 dividing maxPlayers; a party fits in one team.
    let mut v = base();
    v["matchmaking"][0]["maxPlayers"] = json!(6);
    for teams in [0, 2, 3, 6] {
        v["matchmaking"][0]["teams"] = json!(teams);
        ok(&v);
    }
    for teams in [1, 4] {
        v["matchmaking"][0]["teams"] = json!(teams);
        assert_issue(&v, "/matchmaking/0/teams", "divide maxPlayers");
    }
    v["matchmaking"][0]["teams"] = json!(3);
    v["matchmaking"][0]["maxParty"] = json!(2);
    ok(&v);
    v["matchmaking"][0]["maxParty"] = json!(3);
    assert_issue(&v, "/matchmaking/0/maxParty", "fit in one team");
    v["matchmaking"][0].as_object_mut().unwrap().remove("teams");
    ok(&v);
    v["matchmaking"][0]["maxParty"] = json!(7);
    assert_issue(&v, "/matchmaking/0/maxParty", "fit in one team");
    // Ranges the schema holds.
    let regions: Vec<String> = (0..17).map(|i| format!("r{i}")).collect();
    for (k, val) in [
        ("maxPlayers", json!(101)),
        ("timeoutSeconds", json!(4)),
        ("maxWaitSeconds", json!(3601)),
        ("skillWindow", json!(2e9)),
        ("skillWidenPerSecond", json!(-1)),
        ("regions", json!(regions)),
        ("regions", json!(["x".repeat(33)])),
    ] {
        let mut v = base();
        v["matchmaking"][0][k] = val;
        assert!(issues(&v).iter().any(|i| i.path.starts_with(&format!("/matchmaking/0/{k}"))), "{k}");
    }
    let mut v = base();
    v["matchmaking"][0]["regions"] = json!(["EU-West", "sa_east.1"]);
    v["matchmaking"][0]["timeoutSeconds"] = json!(5);
    ok(&v);
}
