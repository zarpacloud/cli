//! The `zarpa.json` contract: schema rules, semantic rules and `zarpa validate`.
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use zarpa_cli::commands::validate;
use zarpa_cli::exit;
use zarpa_cli::manifest::{AttrType, BUILTIN_ENV, Capability, Issue, RUNTIME_SCOPES, validate};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/manifests").join(name)
}

fn load(name: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(fixture(name)).unwrap()).unwrap()
}

fn issues(v: &Value) -> Vec<Issue> {
    validate(v).expect_err("manifest should be invalid")
}

/// Some issue sits at exactly `path` and its message mentions `needle`.
fn assert_issue(v: &Value, path: &str, needle: &str) {
    let all = issues(v);
    assert!(
        all.iter().any(|i| i.path == path && i.message.contains(needle)),
        "no issue at {path:?} mentioning {needle:?}; got {all:#?}"
    );
}

/// The minimal manifest with one collection, ready to be bent by a test.
fn with_collection(collection: Value) -> Value {
    let mut v = load("valid_min.json");
    v["requires"] = json!(["db"]);
    v["collections"] = json!([collection]);
    v
}

fn links() -> Value {
    json!({
        "id": "links", "name": "Links", "documentSecurity": false,
        "permissions": [],
        "attributes": [{ "key": "slug", "type": "string", "required": true, "size": 64 }],
        "indexes": []
    })
}

// ---- fixtures --------------------------------------------------------------

#[test]
fn valid_full_fixture_passes() {
    let m = validate(&load("valid_full.json")).expect("valid_full.json is valid");
    assert_eq!(m.id, "acortador");
    assert_eq!(m.collections.len(), 2);
    assert_eq!(m.collections[0].attributes[0].kind, AttrType::String);
    assert!(m.requires.contains(&Capability::Functions));
    assert!(m.collections[1].public);
}

#[test]
fn valid_min_fixture_passes_with_defaults() {
    let m = validate(&load("valid_min.json")).expect("valid_min.json is valid");
    assert_eq!((m.database.id.as_str(), m.database.name.as_str()), ("main", "Main"));
    assert!(m.collections.is_empty() && m.buckets.is_empty() && m.functions.is_empty() && m.env.is_empty());
    assert!(m.server_key.is_none() && m.seed.is_none());
}

#[test]
fn constants_match_the_contract() {
    assert_eq!(
        RUNTIME_SCOPES,
        [
            "documents.read",
            "documents.write",
            "rows.read",
            "rows.write",
            "files.read",
            "files.write",
            "teams.read",
            "teams.write"
        ]
    );
    assert_eq!(
        BUILTIN_ENV,
        [
            "NEXT_PUBLIC_ZARPA_ENDPOINT",
            "NEXT_PUBLIC_ZARPA_PROJECT",
            "NEXT_PUBLIC_ZARPA_DATABASE",
            "NEXT_PUBLIC_ZARPA_CLIENT_KEY",
            "ZARPA_API_KEY",
            "ZARPA_DEMO_EMAIL",
            "ZARPA_DEMO_PASSWORD"
        ]
    );
}

// ---- schema rules ----------------------------------------------------------

#[test]
fn missing_locale_is_reported() {
    let mut v = load("valid_full.json");
    v["name"].as_object_mut().unwrap().remove("ja");
    assert_issue(&v, "/name", "ja");
}

#[test]
fn unknown_field_is_reported() {
    let mut v = load("valid_min.json");
    v["colour"] = json!("red");
    assert_issue(&v, "", "colour");
}

#[test]
fn bad_template_id_is_reported() {
    let mut v = load("valid_min.json");
    v["id"] = json!("Bad_Id");
    assert_issue(&v, "/id", "Bad_Id");
}

#[test]
fn unknown_capability_is_reported() {
    let mut v = load("valid_min.json");
    v["requires"] = json!(["db", "gpu"]);
    assert_issue(&v, "/requires/1", "gpu");
}

#[test]
fn bucket_over_five_gigabytes_is_reported() {
    let mut v = load("valid_full.json");
    v["buckets"][0]["maximumFileSize"] = json!(5_000_000_001u64);
    assert_issue(&v, "/buckets/0/maximumFileSize", "5000000000");
}

#[test]
fn function_timeout_is_bounded() {
    let mut v = load("valid_full.json");
    v["functions"][0]["timeout"] = json!(901);
    assert_issue(&v, "/functions/0/timeout", "900");
}

#[test]
fn seed_user_email_must_be_an_email() {
    let mut v = load("valid_full.json");
    v["seed"]["users"][0]["email"] = json!("not-an-email");
    assert_issue(&v, "/seed/users/0/email", "email");
}

#[test]
fn invalid_json_type_does_not_panic() {
    assert_issue(&json!([]), "", "object");
}

// ---- semantic rules --------------------------------------------------------

#[test]
fn public_role_without_public_flag_fails() {
    let mut c = links();
    c["permissions"] = json!(["read(\"any\")"]);
    assert_issue(&with_collection(c), "/collections/0/permissions", "public");
}

#[test]
fn guests_role_on_bucket_without_public_flag_fails() {
    let mut v = load("valid_full.json");
    v["buckets"][0]["permissions"] = json!(["read(\"guests\")"]);
    assert_issue(&v, "/buckets/0/permissions", "public");
}

#[test]
fn public_collection_with_pii_field_fails() {
    let mut c = links();
    c["public"] = json!(true);
    c["permissions"] = json!(["read(\"any\")"]);
    c["attributes"] = json!([{ "key": "email", "type": "email", "required": false }]);
    assert_issue(&with_collection(c), "/collections/0", "email");
}

#[test]
fn pii_words_match_whole_words_only() {
    let mut c = links();
    c["public"] = json!(true);
    c["attributes"] = json!([
        { "key": "structure", "type": "string", "required": false, "size": 10 },
        { "key": "midnight", "type": "boolean", "required": false }
    ]);
    assert!(validate(&with_collection(c.clone())).is_ok());
    c["attributes"] = json!([{ "key": "ownerRuc", "type": "string", "required": false, "size": 13 }]);
    assert_issue(&with_collection(c), "/collections/0", "ownerRuc");
}

#[test]
fn index_on_unknown_attribute_fails() {
    let mut c = links();
    c["indexes"] = json!([{ "key": "by_nope", "type": "key", "attributes": ["nope"] }]);
    assert_issue(&with_collection(c), "/collections/0/indexes/0", "nope");
}

#[test]
fn index_on_array_attribute_or_fulltext_on_number_fails() {
    let mut c = links();
    c["attributes"] = json!([
        { "key": "tags", "type": "string", "required": false, "array": true, "size": 10 },
        { "key": "n", "type": "integer", "required": false }
    ]);
    c["indexes"] = json!([
        { "key": "by_tags", "type": "key", "attributes": ["tags"] },
        { "key": "ft", "type": "fulltext", "attributes": ["n"] },
        { "key": "two", "type": "key", "attributes": ["n"], "orders": ["ASC", "DESC"] }
    ]);
    let v = with_collection(c);
    assert_issue(&v, "/collections/0/indexes/0", "array");
    assert_issue(&v, "/collections/0/indexes/1", "fulltext");
    assert_issue(&v, "/collections/0/indexes/2/orders", "orders");
}

#[test]
fn duplicate_ids_and_keys_are_reported() {
    let mut c = links();
    c["attributes"] = json!([
        { "key": "slug", "type": "string", "required": true, "size": 64 },
        { "key": "Slug", "type": "string", "required": true, "size": 64 }
    ]);
    let mut v = with_collection(c.clone());
    v["collections"] = json!([c.clone(), c]);
    assert_issue(&v, "/collections/0/attributes/1/key", "Slug");
    assert_issue(&v, "/collections/1/id", "links");

    let mut v = load("valid_full.json");
    let env0 = v["env"][0].clone();
    v["env"].as_array_mut().unwrap().push(env0);
    assert_issue(&v, "/env/2/name", "SHORT_DOMAIN");
}

#[test]
fn string_needs_size_and_enum_needs_elements() {
    let mut c = links();
    c["attributes"] = json!([
        { "key": "a", "type": "string", "required": false },
        { "key": "b", "type": "string", "required": false, "size": 16385 },
        { "key": "c", "type": "enum", "required": false }
    ]);
    let v = with_collection(c);
    assert_issue(&v, "/collections/0/attributes/0", "size");
    assert_issue(&v, "/collections/0/attributes/1", "16384");
    assert_issue(&v, "/collections/0/attributes/2", "elements");
}

#[test]
fn defaults_follow_engine_rules() {
    let mut c = links();
    c["attributes"] = json!([
        { "key": "a", "type": "string", "required": true, "size": 5, "default": "x" },
        { "key": "b", "type": "string", "required": false, "array": true, "size": 5, "default": "x" },
        { "key": "c", "type": "integer", "required": false, "default": "1" },
        { "key": "d", "type": "enum", "required": false, "elements": ["on"], "default": "off" },
        { "key": "e", "type": "string", "required": false, "size": 2, "default": "ñññ" },
        { "key": "f", "type": "integer", "required": false, "min": 5, "max": 1 }
    ]);
    let v = with_collection(c);
    assert_issue(&v, "/collections/0/attributes/0/default", "required");
    assert_issue(&v, "/collections/0/attributes/1/default", "array");
    assert_issue(&v, "/collections/0/attributes/2/default", "integer");
    assert_issue(&v, "/collections/0/attributes/3/default", "elements");
    assert_issue(&v, "/collections/0/attributes/4/default", "2");
    assert_issue(&v, "/collections/0/attributes/5", "min");
}

#[test]
fn bad_permission_syntax_fails() {
    let mut c = links();
    c["permissions"] = json!(["read(any)"]);
    assert_issue(&with_collection(c), "/collections/0/permissions/0", "read(any)");
}

#[test]
fn permission_grammar_accepts_every_role_form() {
    let mut c = links();
    c["permissions"] = json!([
        "read(\"users\")",
        "read(\"users/verified\")",
        "update(\"user:abc123\")",
        "update(\"user:abc123/verified\")",
        "delete(\"team:t1\")",
        "delete(\"team:t1/owner\")",
        "write(\"member:m1\")",
        "create(\"label:vip\")"
    ]);
    assert!(validate(&with_collection(c.clone())).is_ok());
    for bad in [
        "read(\"label:no-dash\")",
        "admin(\"users\")",
        "read(\"user:\")",
        "read('users')",
        "read(\"team:.x\")",
        "read(\"user:-a\")",
        "read(\"users/unverified\")",
    ] {
        c["permissions"] = json!([bad]);
        assert_issue(&with_collection(c.clone()), "/collections/0/permissions/0", bad);
    }
}

#[test]
fn function_execute_roles_are_checked() {
    let mut v = load("valid_full.json");
    v["functions"][0]["execute"] = json!(["users", "read(\"users\")"]);
    assert_issue(&v, "/functions/0/execute/1", "read(\"users\")");
}

#[test]
fn functions_require_capability() {
    let mut v = load("valid_full.json");
    v["requires"] = json!(["db"]);
    assert_issue(&v, "/requires", "functions");
    assert_issue(&v, "/requires", "cron");
    assert_issue(&v, "/requires", "storage");
    assert_issue(&v, "/requires", "auth");
}

#[test]
fn collections_require_db() {
    let mut v = with_collection(links());
    v["requires"] = json!([]);
    assert_issue(&v, "/requires", "db");
}

#[test]
fn schedule_needs_five_fields() {
    let mut v = load("valid_full.json");
    v["functions"][0]["schedule"] = json!("every day");
    assert_issue(&v, "/functions/0/schedule", "5");
}

#[test]
fn secret_env_cannot_be_public() {
    let mut v = load("valid_min.json");
    v["env"] = json!([{
        "name": "NEXT_PUBLIC_STRIPE_SECRET", "secret": true, "required": true,
        "description": { "es": "x", "en": "x" }
    }]);
    assert_issue(&v, "/env/0", "NEXT_PUBLIC_");
}

#[test]
fn secret_env_cannot_ship_a_default() {
    let mut v = load("valid_full.json");
    v["env"][1]["default"] = json!("sk_live_123");
    assert_issue(&v, "/env/1/default", "secret");
}

#[test]
fn env_cannot_shadow_builtin() {
    let mut v = load("valid_min.json");
    v["env"] = json!([{
        "name": "ZARPA_API_KEY", "secret": true, "required": true,
        "description": { "es": "x", "en": "x" }
    }]);
    assert_issue(&v, "/env/0/name", "ZARPA_API_KEY");
}

#[test]
fn env_cannot_use_the_zarpa_namespace() {
    for (name, secret) in [("NEXT_PUBLIC_ZARPA_API_KEY", false), ("ZARPA_REGION", false), ("ZARPA_OTHER_KEY", true)] {
        let mut v = load("valid_min.json");
        v["env"] = json!([{
            "name": name, "secret": secret, "required": false,
            "description": { "es": "x", "en": "x" }
        }]);
        assert_issue(&v, "/env/0/name", "ZARPA_ / NEXT_PUBLIC_ZARPA_ prefix");
    }
    // Names that only contain ZARPA elsewhere stay valid.
    let mut v = load("valid_min.json");
    v["env"] = json!([{
        "name": "MY_ZARPA_REGION", "secret": false, "required": false,
        "description": { "es": "x", "en": "x" }
    }]);
    assert!(validate(&v).is_ok(), "{:?}", validate(&v).err());
}

#[test]
fn server_key_scopes_are_runtime_only() {
    let mut v = load("valid_full.json");
    v["serverKey"] = json!({ "scopes": ["collections.write"] });
    assert_issue(&v, "/serverKey/scopes/0", "collections.write");
}

#[test]
fn server_key_accepts_teams_scopes() {
    let mut v = load("valid_full.json");
    v["serverKey"] = json!({ "scopes": ["documents.read", "teams.write"] });
    assert!(validate(&v).is_ok(), "{:?}", validate(&v).err());
    for bad in ["users.read", "sessions.write", "buckets.read", "teams.delete"] {
        v["serverKey"] = json!({ "scopes": ["documents.read", bad] });
        assert_issue(&v, "/serverKey/scopes/1", bad);
    }
    // Teams are served by the auth capability.
    let mut no_auth = load("valid_min.json");
    no_auth["serverKey"] = json!({ "scopes": ["teams.read"] });
    assert_issue(&no_auth, "/requires", "teams scopes");
    no_auth["requires"] = json!(["auth"]);
    assert!(validate(&no_auth).is_ok(), "{:?}", validate(&no_auth).err());
}

/// `valid_full.json` with one seed team holding the seed user.
fn with_team() -> Value {
    let mut v = load("valid_full.json");
    let user = v["seed"]["users"][0]["id"].clone();
    v["seed"]["teams"] = json!([{ "id": "acme", "name": "Acme", "members": [{ "userId": user, "roles": ["owner"] }] }]);
    v
}

#[test]
fn seed_teams_need_auth_and_known_users() {
    let v = with_team();
    let m = validate(&v).expect("a team of seed users is valid");
    let t = &m.seed.as_ref().unwrap().teams[0];
    assert_eq!((t.id.as_str(), t.members[0].roles.as_slice()), ("acme", &["owner".to_string()][..]));

    let mut no_auth = v.clone();
    let requires: Vec<Value> =
        no_auth["requires"].as_array().unwrap().iter().filter(|c| *c != "auth").cloned().collect();
    no_auth["requires"] = json!(requires);
    no_auth["seed"]["users"] = json!([]);
    assert_issue(&no_auth, "/requires", "seed teams are declared");

    let mut ghost = v.clone();
    ghost["seed"]["teams"][0]["members"][0]["userId"] = json!("ghost");
    assert_issue(&ghost, "/seed/teams/0/members/0/userId", "ghost");

    let mut twice = v.clone();
    let member = twice["seed"]["teams"][0]["members"][0].clone();
    twice["seed"]["teams"][0]["members"].as_array_mut().unwrap().push(member);
    assert_issue(&twice, "/seed/teams/0/members/1/userId", "twice");

    let mut dup = v.clone();
    let team = dup["seed"]["teams"][0].clone();
    let mut other = team.clone();
    other["id"] = json!("ACME");
    dup["seed"]["teams"] = json!([team, other]);
    assert_issue(&dup, "/seed/teams/1/id", "duplicate seed team id");
}

#[test]
fn seed_user_labels_follow_the_engine_rule() {
    let mut v = load("valid_full.json");
    v["seed"]["users"][0]["labels"] = json!(["admin", "vip2"]);
    let m = validate(&v).expect("labels are valid");
    assert_eq!(m.seed.unwrap().users[0].labels, ["admin", "vip2"]);
    for (bad, path) in [
        (json!(["has space"]), "/seed/users/0/labels/0"),
        (json!(["a-b"]), "/seed/users/0/labels/0"),
        (json!([""]), "/seed/users/0/labels/0"),
        (json!(["x".repeat(37)]), "/seed/users/0/labels/0"),
        (json!(["admin", "admin"]), "/seed/users/0/labels"),
        (json!((0..21).map(|i| format!("l{i}")).collect::<Vec<_>>()), "/seed/users/0/labels"),
        (json!("admin"), "/seed/users/0/labels"),
    ] {
        v["seed"]["users"][0]["labels"] = bad.clone();
        let all = issues(&v);
        assert!(all.iter().any(|i| i.path == path), "{bad}: {all:#?}");
    }
    v["seed"]["users"][0]["labels"] = json!((0..20).map(|i| format!("l{i}")).collect::<Vec<_>>());
    assert!(validate(&v).is_ok(), "20 labels");
}

#[test]
fn seed_team_shapes_are_bounded() {
    let cases: [(&str, Value); 7] = [
        ("/seed/teams/0/id", json!("-bad")),
        ("/seed/teams/0/name", json!("")),
        ("/seed/teams/0/members", json!([])),
        ("/seed/teams/0/members/0/roles", json!([])),
        ("/seed/teams/0/members/0/roles/0", json!("has space")),
        ("/seed/teams/0/members/0/roles/0", json!("r".repeat(33))),
        ("/seed/teams/0/members/0/userId", json!("x".repeat(37))),
    ];
    for (path, bad) in cases {
        let mut v = with_team();
        let mut target = &mut v;
        for part in path.trim_start_matches('/').split('/') {
            target = match part.parse::<usize>() {
                Ok(i) => &mut target[i],
                Err(_) => &mut target[part],
            };
        }
        *target = bad.clone();
        let all = issues(&v);
        assert!(all.iter().any(|i| i.path.starts_with(path)), "{path} = {bad}: {all:#?}");
    }
    let mut many = with_team();
    let member = many["seed"]["teams"][0]["members"][0].clone();
    many["seed"]["teams"][0]["members"][0]["roles"] = json!((0..11).map(|i| format!("r{i}")).collect::<Vec<_>>());
    assert!(!issues(&many).is_empty(), "11 roles");
    many["seed"]["teams"][0]["members"] = json!(vec![member; 51]);
    assert!(issues(&many).iter().any(|i| i.path == "/seed/teams/0/members"), "51 members");
    let mut extra = with_team();
    extra["seed"]["teams"][0]["members"][0]["email"] = json!("a@example.com");
    assert!(!issues(&extra).is_empty(), "unknown member field");
}

#[test]
fn template_paths_stay_inside_the_template() {
    let mut v = load("valid_full.json");
    v["functions"][0]["path"] = json!("../outside");
    v["functions"][0]["entrypoint"] = json!("/etc/passwd");
    v["seed"]["documentsDir"] = json!("seed/../../x");
    assert_issue(&v, "/functions/0/path", "inside");
    assert_issue(&v, "/functions/0/entrypoint", "inside");
    assert_issue(&v, "/seed/documentsDir", "inside");
}

// ---- permission contract and smaller checks --------------------------------

const PUBLIC_WRITE_NEEDLES: [&str; 3] = ["forbids public writes", "server route", "project key"];

#[test]
fn public_write_is_refused_even_when_public() {
    for action in ["create", "update", "delete", "write"] {
        for role in ["any", "guests"] {
            let perm = format!("{action}(\"{role}\")");
            let mut c = links();
            c["public"] = json!(true);
            c["permissions"] = json!(["read(\"any\")", perm]);
            let v = with_collection(c);
            for needle in PUBLIC_WRITE_NEEDLES {
                assert_issue(&v, "/collections/0/permissions/1", needle);
            }
            assert_issue(&v, "/collections/0/permissions/1", &perm);
        }
    }
}

#[test]
fn public_write_is_refused_without_public_flag_too() {
    let mut c = links();
    c["permissions"] = json!(["create(\"any\")"]);
    assert_issue(&with_collection(c), "/collections/0/permissions/0", "forbids public writes");
}

#[test]
fn bucket_cannot_allow_anonymous_upload() {
    for perm in ["create(\"any\")", "create(\"guests\")", "write(\"any\")", "update(\"guests\")", "delete(\"any\")"] {
        let mut v = load("valid_full.json");
        v["buckets"][0]["public"] = json!(true);
        v["buckets"][0]["permissions"] = json!(["read(\"any\")", perm]);
        for needle in PUBLIC_WRITE_NEEDLES {
            assert_issue(&v, "/buckets/0/permissions/1", needle);
        }
    }
}

#[test]
fn public_flag_still_unlocks_public_read() {
    let mut v = load("valid_full.json");
    v["buckets"][0]["public"] = json!(true);
    v["buckets"][0]["permissions"] = json!(["read(\"any\")", "create(\"users\")"]);
    assert!(validate(&v).is_ok(), "{:#?}", validate(&v).err());
}

#[test]
fn attribute_default_formats_are_checked() {
    let mut c = links();
    c["attributes"] = json!([
        { "key": "u", "type": "url", "required": false, "default": "nope" },
        { "key": "d", "type": "datetime", "required": false, "default": "yesterday" },
        { "key": "i", "type": "ip", "required": false, "default": "1.2.3" },
        { "key": "e", "type": "email", "required": false, "default": "no-at-sign" },
        { "key": "j", "type": "url", "required": false, "default": "javascript:alert(1)" }
    ]);
    let v = with_collection(c.clone());
    for (i, kind) in ["url", "datetime", "ip", "email", "url"].iter().enumerate() {
        assert_issue(&v, &format!("/collections/0/attributes/{i}/default"), kind);
    }
    c["attributes"] = json!([
        { "key": "u", "type": "url", "required": false, "default": "https://example.com/a" },
        { "key": "d", "type": "datetime", "required": false, "default": "2026-01-01T00:00:00Z" },
        { "key": "i", "type": "ip", "required": false, "default": "::1" },
        { "key": "e", "type": "email", "required": false, "default": "a@example.com" }
    ]);
    assert!(validate(&with_collection(c)).is_ok());
}

#[test]
fn datetime_defaults_accept_the_engine_forms() {
    for ok in [
        "2026-01-01",
        "2026-01-01 08:30:00",
        "2026-01-01T08:30:00",
        "2026-01-01 08:30:00.250",
        "2026-01-01T08:30:00+05:00",
    ] {
        let mut c = links();
        c["attributes"] = json!([{ "key": "d", "type": "datetime", "required": false, "default": ok }]);
        assert!(validate(&with_collection(c)).is_ok(), "{ok} should be accepted");
    }
    for bad in ["2026-13-01", "2026-01-01 25:00:00", "01/02/2026", "2026-01-01T08:30"] {
        let mut c = links();
        c["attributes"] = json!([{ "key": "d", "type": "datetime", "required": false, "default": bad }]);
        assert_issue(&with_collection(c), "/collections/0/attributes/0/default", "datetime");
    }
}

#[test]
fn fields_the_engine_would_drop_are_reported() {
    let mut c = links();
    c["attributes"] = json!([
        { "key": "u", "type": "url", "required": false, "size": 9999 },
        { "key": "s", "type": "string", "required": false, "size": 5, "elements": ["a"] },
        { "key": "b", "type": "boolean", "required": false, "min": 0, "max": 1 }
    ]);
    let v = with_collection(c);
    assert_issue(&v, "/collections/0/attributes/0/size", "string");
    assert_issue(&v, "/collections/0/attributes/1/elements", "enum");
    assert_issue(&v, "/collections/0/attributes/2/min", "integer");
    assert_issue(&v, "/collections/0/attributes/2/max", "integer");
}

#[test]
fn public_function_needs_opt_in() {
    let mut v = load("valid_full.json");
    v["functions"][0]["execute"] = json!(["any"]);
    assert_issue(&v, "/functions/0/execute", "public");
    v["functions"][0]["public"] = json!(true);
    assert!(validate(&v).is_ok());
}

#[test]
fn secret_looking_env_must_be_secret() {
    let mut v = load("valid_full.json");
    v["env"][0] = json!({
        "name": "STRIPE_SECRET_KEY", "secret": false, "required": false, "default": "sk_live_abc",
        "description": { "es": "x", "en": "x" }
    });
    assert_issue(&v, "/env/0/secret", "STRIPE_SECRET_KEY");
    assert_issue(&v, "/env/0/default", "key");

    // Browser keys are public by design and keep their NEXT_PUBLIC_ name.
    v["env"][0] = json!({
        "name": "NEXT_PUBLIC_MAPS_API_KEY", "secret": false, "required": false,
        "description": { "es": "x", "en": "x" }
    });
    assert!(validate(&v).is_ok());
}

#[test]
fn next_public_secret_names_are_refused() {
    let mut v = load("valid_full.json");
    for name in ["NEXT_PUBLIC_STRIPE_SECRET_KEY", "NEXT_PUBLIC_DB_PASSWORD", "NEXT_PUBLIC_PRIVATE_KEY"] {
        v["env"][0] = json!({
            "name": name, "secret": false, "required": false,
            "description": { "es": "x", "en": "x" }
        });
        assert_issue(&v, "/env/0/name", "drop the NEXT_PUBLIC_ prefix");
    }
    // Clearly public names, and browser keys and tokens, stay allowed.
    for name in [
        "NEXT_PUBLIC_STRIPE_PUBLISHABLE_KEY",
        "NEXT_PUBLIC_VAPID_PUBLIC_KEY",
        "NEXT_PUBLIC_MAPS_API_KEY",
        "NEXT_PUBLIC_MAPBOX_TOKEN",
    ] {
        v["env"][0] = json!({
            "name": name, "secret": false, "required": false,
            "description": { "es": "x", "en": "x" }
        });
        assert!(validate(&v).is_ok(), "{name}: {:#?}", validate(&v).err());
    }
}

#[test]
fn seed_emails_use_reserved_domains() {
    let mut v = load("valid_full.json");
    v["seed"]["users"][0]["email"] = json!("someone@gmail.com");
    assert_issue(&v, "/seed/users/0/email", "example.com");
    for ok in ["a@example.org", "a@demo.test", "a@x.example"] {
        v["seed"]["users"][0]["email"] = json!(ok);
        assert!(validate(&v).is_ok(), "{ok}");
    }
}

#[test]
fn integral_floats_count_as_integers() {
    let mut v = load("valid_full.json");
    v["app"]["port"] = json!(3000.0);
    v["functions"][0]["timeout"] = json!(60.0);
    let m = validate(&v).expect("integral floats are integers");
    assert_eq!((m.app.port, m.functions[0].timeout), (3000, Some(60)));
}

#[test]
fn template_root_and_nul_paths_are_refused() {
    let mut v = load("valid_full.json");
    v["functions"][0]["path"] = json!(".");
    v["functions"][0]["entrypoint"] = json!("src/ma\u{0}in.js");
    assert_issue(&v, "/functions/0/path", "inside");
    assert_issue(&v, "/functions/0/entrypoint", "inside");
}

// ---- zarpa validate --------------------------------------------------------

fn run(path: &Path) -> (i32, String, String) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = validate::run(path, &mut out, &mut err);
    (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
}

#[test]
fn validate_command_accepts_valid_manifest() {
    let (code, out, _) = run(&fixture("valid_full.json"));
    assert_eq!(code, exit::OK);
    assert!(out.contains("acortador"), "{out}");
}

#[test]
fn validate_command_prints_path_and_message_per_issue() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("zarpa.json");
    let mut v = load("valid_full.json");
    v["serverKey"] = json!({ "scopes": ["collections.write"] });
    v["name"].as_object_mut().unwrap().remove("ja");
    std::fs::write(&path, serde_json::to_string(&v).unwrap()).unwrap();
    let (code, out, _) = run(&path);
    assert_eq!(code, exit::USAGE);
    assert!(out.lines().any(|l| l.starts_with("/name: ") && l.contains("ja")), "{out}");
}

#[test]
fn validate_command_reports_bad_json_and_missing_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("zarpa.json");
    std::fs::write(&path, "{ nope").unwrap();
    let (code, out, _) = run(&path);
    assert_eq!(code, exit::USAGE);
    assert!(out.contains("JSON"), "{out}");

    let (code, _, err) = run(&dir.path().join("missing.json"));
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("missing.json"), "{err}");
}

#[test]
fn binary_exit_codes() {
    let bin = env!("CARGO_BIN_EXE_zarpa");
    let status = |args: &[&str]| std::process::Command::new(bin).args(args).output().unwrap().status.code();
    assert_eq!(status(&["validate", fixture("valid_min.json").to_str().unwrap()]), Some(exit::OK));
    assert_eq!(status(&["validate", fixture("nope.json").to_str().unwrap()]), Some(exit::USAGE));
    assert_eq!(status(&["--bogus"]), Some(exit::USAGE));
    // No project here: a usage error, before any network call.
    assert_eq!(status(&["doctor", "--dir", fixture("").to_str().unwrap()]), Some(exit::USAGE));
}

// ---- functions and site (C2, C3) -------------------------------------------

fn with_site(site: Value) -> Value {
    let mut v = load("valid_min.json");
    v["requires"] = json!(["sites"]);
    v["site"] = site;
    v
}

#[test]
fn manifest_schema_accepts_site() {
    let m = validate(&with_site(json!({"id": "web", "name": "Web", "framework": "vite"}))).expect("minimal site");
    let site = m.site.expect("site");
    let set = site.settings();
    assert_eq!(
        (
            set.install_command.as_str(),
            set.build_command.as_str(),
            set.output_directory.as_str(),
            set.fallback_file.as_str()
        ),
        ("npm install", "npm run build", "./dist", "index.html"),
        "omitted settings take the framework's defaults"
    );
    let full = json!({
        "id": "web", "name": "Web", "framework": "astro", "installCommand": "npm ci", "buildCommand": "",
        "outputDirectory": "./", "fallbackFile": "404.html"
    });
    let set = validate(&with_site(full)).expect("full site").site.unwrap().settings();
    assert_eq!((set.install_command.as_str(), set.build_command.as_str()), ("npm ci", ""), "\"\" means none");
    assert_eq!(set.output_directory, "./");

    let mut v = with_site(json!({"id": "web", "name": "Web", "framework": "gatsby"}));
    assert_issue(&v, "/site/framework", "");
    v["site"] = json!({"id": "web", "name": "Web", "framework": "vite", "server": true});
    assert_issue(&v, "/site", "server");
    for bad in ["../dist", "/srv/www", "dist/../../x", "C:\\dist"] {
        let v = with_site(json!({"id": "web", "name": "Web", "framework": "vite", "outputDirectory": bad}));
        assert_issue(&v, "/site/outputDirectory", "inside");
    }
    let mut v = with_site(json!({"id": "web", "name": "Web", "framework": "vite"}));
    v["requires"] = json!([]);
    assert_issue(&v, "/requires", "\"sites\"");
}

/// H8: an app with a server (`adapter: ssr`) follows the engine's rules
/// and takes its adapter's defaults.
#[test]
fn site_server_apps() {
    use zarpa_cli::manifest::SiteAdapter;
    let site = |extra: Value| {
        let mut s = json!({"id": "web", "name": "Web"});
        for (k, x) in extra.as_object().unwrap() {
            s[k] = x.clone();
        }
        with_site(s)
    };
    let set =
        validate(&site(json!({"framework": "nextjs", "adapter": "ssr"}))).expect("nextjs ssr").site.unwrap().settings();
    assert_eq!(set.adapter, SiteAdapter::Ssr);
    assert_eq!((set.start_command.as_str(), set.output_directory.as_str()), ("node server.js", "./.next/standalone"));
    assert_eq!(set.install_command, "npm install");
    assert!(set.build_command.starts_with("npm run build && mkdir -p .next/standalone/.next"), "{}", set.build_command);
    assert!(set.build_command.contains(".next/standalone/.next/ && if [ -d public ]"), "{}", set.build_command);

    let set = validate(&site(json!({"framework": "sveltekit", "adapter": "ssr"}))).unwrap().site.unwrap().settings();
    assert_eq!(
        (set.start_command.as_str(), set.output_directory.as_str(), set.build_command.as_str()),
        ("node build/index.js", "./", "npm run build && npm prune --omit=dev")
    );
    let set = validate(&site(json!({"framework": "node", "adapter": "ssr", "startCommand": "node app.js"})))
        .expect("node with a start command")
        .site
        .unwrap()
        .settings();
    assert_eq!(
        (set.install_command.as_str(), set.build_command.as_str(), set.output_directory.as_str()),
        ("npm install", "", "./")
    );
    assert_eq!(set.start_command, "node app.js");

    // Without an adapter, a site behaves exactly as before.
    let set = validate(&site(json!({"framework": "sveltekit"}))).unwrap().site.unwrap().settings();
    assert_eq!(
        (set.adapter, set.output_directory.as_str(), set.start_command.as_str()),
        (SiteAdapter::Static, "./build", "")
    );
    validate(&site(json!({"framework": "vite", "adapter": "static"}))).expect("explicit static");

    assert_issue(&site(json!({"framework": "node", "adapter": "ssr"})), "/site/startCommand", "needs a startCommand");
    assert_issue(&site(json!({"framework": "node"})), "/site/adapter", "runs a server");
    assert_issue(&site(json!({"framework": "node", "startCommand": "node app.js"})), "/site/adapter", "runs a server");
    assert_issue(
        &site(json!({"framework": "nextjs", "adapter": "static", "startCommand": "node server.js"})),
        "/site/startCommand",
        "needs \"adapter\": \"ssr\"",
    );
    assert_issue(&site(json!({"framework": "nextjs", "startCommand": "node server.js"})), "/site/startCommand", "ssr");
    assert_issue(&site(json!({"framework": "vite", "adapter": "ssr"})), "/site/adapter", "sveltekit, nextjs, node");
    assert_issue(&site(json!({"framework": "nextjs", "adapter": "edge"})), "/site/adapter", "");
    assert_issue(&site(json!({"framework": "node", "adapter": "ssr", "startCommand": ""})), "/site/startCommand", "");
    for bad in ["   ", "node a.js\nrm -rf /"] {
        let v = site(json!({"framework": "node", "adapter": "ssr", "startCommand": bad}));
        assert_issue(&v, "/site/startCommand", "one line");
    }
    let long = "x".repeat(4097);
    assert_issue(&site(json!({"framework": "node", "adapter": "ssr", "startCommand": long})), "/site/startCommand", "");
}

/// H8b: `staticDirectories` only for a node app, checked as the engine does.
#[test]
fn site_static_directories() {
    let node = |dirs: Value| {
        with_site(json!({"id": "web", "name": "Web", "framework": "node", "adapter": "ssr",
                         "startCommand": "node app.js", "staticDirectories": dirs}))
    };
    let set = validate(&node(json!(["./public/", "assets/img"]))).expect("valid dirs").site.unwrap().settings();
    assert_eq!(set.static_directories, Some(vec!["public".to_string(), "assets/img".to_string()]), "plain form");
    let set = validate(&node(json!([]))).expect("none: everything through the app").site.unwrap().settings();
    assert_eq!(set.static_directories, Some(vec![]));
    // Omitted: left to the engine (`public` for a new app).
    let mut v = node(json!([]));
    v["site"].as_object_mut().unwrap().remove("staticDirectories");
    assert_eq!(validate(&v).unwrap().site.unwrap().settings().static_directories, None);

    for (bad, needle) in [
        (json!(["./"]), "root"),
        (json!(["."]), "plain relative path"),
        (json!(["../secrets"]), "plain relative path"),
        (json!(["public/../.."]), "plain relative path"),
        (json!(["/srv/public"]), "relative path inside"),
        (json!(["pub\\lic"]), "relative path inside"),
        (json!(["node_modules/pkg/dist"]), "node_modules"),
        (json!(["public", "public/img"]), "overlaps"),
        (json!(["a", "b", "c", "d", "e", "f", "g", "h", "i"]), ""),
    ] {
        assert_issue(&node(bad.clone()), "/site/staticDirectories", needle);
    }
    for fw in [
        json!({"framework": "nextjs", "adapter": "ssr"}),
        json!({"framework": "sveltekit", "adapter": "ssr"}),
        json!({"framework": "vite"}),
    ] {
        let mut s = json!({"id": "web", "name": "Web", "staticDirectories": ["public"]});
        for (k, x) in fw.as_object().unwrap() {
            s[k] = x.clone();
        }
        assert_issue(&with_site(s), "/site/staticDirectories", "only a node app");
    }
}

#[test]
fn site_frameworks_match_the_schema() {
    let schema: Value = serde_json::from_str(zarpa_cli::manifest::SCHEMA).unwrap();
    let listed: Vec<&str> = schema["$defs"]["site"]["properties"]["framework"]["enum"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    let known: Vec<&str> = zarpa_cli::manifest::SITE_FRAMEWORKS.iter().map(|f| f.key).collect();
    assert_eq!(listed, known);
}

#[test]
fn function_runtimes_are_the_engines() {
    let mut v = load("valid_min.json");
    v["requires"] = json!(["functions"]);
    let f = |rt: &str| json!([{"id": "f", "name": "F", "path": "fn", "runtime": rt, "entrypoint": "index.js", "execute": []}]);
    for ok in ["node-22", "bun-1.3"] {
        v["functions"] = f(ok);
        validate(&v).unwrap_or_else(|e| panic!("{ok}: {e:?}"));
    }
    for old in ["bun-1", "python-3.12"] {
        v["functions"] = f(old);
        assert_issue(&v, "/functions/0/runtime", "");
    }
    v["functions"] = f("node-22");
    v["functions"][0]["commands"] = json!("npm ci");
    assert_eq!(validate(&v).unwrap().functions[0].commands.as_deref(), Some("npm ci"));
}

#[test]
fn app_framework_accepts_static_and_server_stacks() {
    let mut v = load("valid_full.json");
    for ok in ["nextjs", "tauri", "vite", "astro", "sveltekit", "node"] {
        v["app"]["framework"] = json!(ok);
        assert!(validate(&v).is_ok(), "{ok}");
    }
    v["app"]["framework"] = json!("rails");
    assert!(validate(&v).is_err());
}
