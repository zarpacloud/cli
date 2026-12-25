//! The `zarpa.json` contract: schema rules, semantic rules and `zarpa validate`.
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use zarpa_cli::commands::validate;
use zarpa_cli::exit;
use zarpa_cli::manifest::{self, AttrType, BUILTIN_ENV, Capability, Issue, Manifest, Mode, RUNTIME_SCOPES};

/// These tests check the version 1 template contract, so as templates.
fn validate(v: &Value) -> Result<Manifest, Vec<Issue>> {
    manifest::validate(v, Mode::Template)
}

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
    assert_eq!(m.template_id(), "acortador");
    assert_eq!(m.collections.len(), 2);
    assert_eq!(m.collections[0].attributes[0].kind, AttrType::String);
    assert!(m.requires(Capability::Functions));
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
            "SERVER_API_KEY",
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
    assert_eq!((m.app.as_ref().map(|a| a.port), m.functions[0].timeout), (Some(3000), Some(60)));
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
    let code = validate::run(path, Mode::Project, &mut out, &mut err);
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
fn site_build_runtime_and_app_kind() {
    let site =
        json!({"id": "web", "name": "Web", "framework": "node", "adapter": "ssr", "startCommand": "bun src/app.ts"});
    for rt in ["node-22", "bun-1.3", "bun-1.4", "bun-1.4-browser", "bun-1.5"] {
        let mut s = site.clone();
        s["buildRuntime"] = json!(rt);
        let m = validate(&with_site(s)).unwrap_or_else(|e| panic!("{rt}: {e:?}"));
        assert_eq!(m.site.unwrap().build_runtime.map(|r| r.as_str()), Some(rt));
    }
    let mut s = site.clone();
    s["buildRuntime"] = json!("bun-1.9");
    assert_issue(&with_site(s), "/site/buildRuntime", "");
    // A worker is a server app with its own start command.
    let mut s = site.clone();
    s["appKind"] = json!("worker");
    let m = validate(&with_site(s.clone())).unwrap();
    assert_eq!(m.site.unwrap().app_kind, Some(manifest::AppKind::Worker));
    s["appKind"] = json!("cron");
    assert_issue(&with_site(s), "/site/appKind", "");
    let worker = json!({"id": "web", "name": "Web", "framework": "vite", "appKind": "worker"});
    assert_issue(&with_site(worker), "/site/appKind", "needs \"adapter\": \"ssr\"");
    let web = json!({"id": "web", "name": "Web", "framework": "vite", "appKind": "web"});
    validate(&with_site(web)).unwrap();
}

#[test]
fn site_runtimes_match_function_runtimes() {
    let schema: Value = serde_json::from_str(zarpa_cli::manifest::SCHEMA).unwrap();
    let d = &schema["$defs"];
    for def in ["site", "siteV2"] {
        assert_eq!(d[def]["properties"]["buildRuntime"]["enum"], d["function"]["properties"]["runtime"]["enum"]);
    }
    assert_eq!(d["functionV2"]["properties"]["runtime"]["enum"], d["function"]["properties"]["runtime"]["enum"]);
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
    for ok in ["node-22", "bun-1.3", "bun-1.4", "bun-1.4-browser", "bun-1.5"] {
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

// ---- schema version 2 --------------------------------------------------------

fn manifest_fixture(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/manifest").join(rel)
}

fn load_v2(name: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(manifest_fixture(&format!("v2/{name}"))).unwrap()).unwrap()
}

fn project_issues(v: &Value) -> Vec<Issue> {
    manifest::validate(v, Mode::Project).expect_err("manifest should be invalid")
}

fn assert_project_issue(v: &Value, path: &str, needle: &str) {
    let all = project_issues(v);
    assert!(
        all.iter().any(|i| i.path == path && i.message.contains(needle)),
        "no issue at {path:?} mentioning {needle:?}; got {all:#?}"
    );
}

/// The minimal version 2 site with these variables.
fn site_with_vars(vars: Value) -> Value {
    let mut v = load_v2("minimal_site.json");
    v["site"]["variables"] = vars;
    v
}

/// Every value `raw` states is in `back` unchanged; `back` only adds keys
/// whose value is a default (`false`, `[]`, the default database).
fn states_the_same(raw: &Value, back: &Value, at: &str) -> Result<(), String> {
    match (raw, back) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in a {
                let w = b.get(k).ok_or(format!("{at}/{k} dropped"))?;
                states_the_same(v, w, &format!("{at}/{k}"))?;
            }
            for (k, w) in b.iter().filter(|(k, _)| !a.contains_key(*k)) {
                let default = *w == json!(false) || *w == json!([]) || *w == json!({"id": "main", "name": "Main"});
                if !default {
                    return Err(format!("{at}/{k} added with {w}"));
                }
            }
            Ok(())
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            a.iter().zip(b).enumerate().try_for_each(|(i, (x, y))| states_the_same(x, y, &format!("{at}/{i}")))
        }
        _ if raw == back => Ok(()),
        _ => Err(format!("{at}: {raw} became {back}")),
    }
}

#[test]
fn v1_fixtures_still_validate_byte_identical() {
    let dir = manifest_fixture("v1");
    let mut seen = 0;
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let before = std::fs::read(&path).unwrap();
        let raw: Value = serde_json::from_slice(&before).unwrap();
        let name = path.display();
        for mode in [Mode::Project, Mode::Template] {
            let m = manifest::validate(&raw, mode).unwrap_or_else(|e| panic!("{name} ({mode:?}): {e:#?}"));
            assert_eq!(m.schema_version(), 1);
            // Re-serialized, it states exactly what the file states, and it
            // validates again to the same manifest.
            let back = serde_json::to_value(&m).unwrap();
            states_the_same(&raw, &back, "").unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(manifest::validate(&back, mode).unwrap(), m, "{name}");
        }
        // Checking never rewrites the file.
        let (code, out, _) = run(&path);
        assert_eq!(code, exit::OK, "{name}: {out}");
        assert_eq!(std::fs::read(&path).unwrap(), before, "{name}");
        seen += 1;
    }
    assert!(seen >= 14, "only {seen} template manifests in {}", dir.display());
}

#[test]
fn v2_minimal_site_only_validates() {
    let m = manifest::validate(&load_v2("minimal_site.json"), Mode::Project).expect("a site alone is valid");
    assert_eq!(m.schema_version(), 2);
    assert_eq!(m.id, None);
    assert_eq!(m.template_id(), "");
    assert_eq!(m.requirements(), vec![Capability::Sites]);
    assert!(m.site_variables().is_empty() && m.rooms().is_empty() && m.platforms().is_empty());

    let full = manifest::validate(&load_v2("full.json"), Mode::Project).expect("the full v2 example is valid");
    assert_eq!(full.site_variables().len(), 6);
    assert_eq!(full.function_variables("digest").len(), 1);
    assert!(full.function_variables("nope").is_empty());
    assert_eq!(full.rooms()[0].id, "scene-*");
    assert_eq!(full.platforms().len(), 2);
    assert_eq!(full.site.as_ref().unwrap().root.as_deref(), Some("apps/web"));
    assert_eq!(full.functions[0].scopes.as_deref().map(<[String]>::len), Some(3));
    // Implied by what is declared when `requires` is left out.
    for cap in [Capability::Db, Capability::Functions, Capability::Rooms, Capability::Sites] {
        assert!(full.requires(cap), "{cap:?}");
    }
    assert!(!full.requires(Capability::Storage));
}

#[test]
fn v2_requires_metadata_only_in_template_mode() {
    let v = load_v2("minimal_site.json");
    assert!(manifest::validate(&v, Mode::Project).is_ok());
    let all = manifest::validate(&v, Mode::Template).expect_err("a template needs its metadata");
    for field in manifest::TEMPLATE_FIELDS {
        assert!(
            all.iter().any(|i| i.path.is_empty() && i.message.contains(&format!("\"{field}\""))),
            "{field}: {all:#?}"
        );
    }
    let template = load_v2("template.json");
    let m = manifest::validate(&template, Mode::Template).expect("a v2 template with metadata is valid");
    assert_eq!(m.template_id(), "blog");
    // Version 1 always needs the metadata, in both modes (its schema is frozen).
    let mut v1 = load("valid_min.json");
    v1.as_object_mut().unwrap().remove("accent");
    for mode in [Mode::Project, Mode::Template] {
        assert!(manifest::validate(&v1, mode).is_err(), "{mode:?}");
    }
    // A template's declared requires are still checked against its blocks.
    let mut missing = template.clone();
    missing["requires"] = json!(["db", "auth", "storage"]);
    let all = manifest::validate(&missing, Mode::Template).unwrap_err();
    assert!(all.iter().any(|i| i.path == "/requires" && i.message.contains("\"sites\"")), "{all:#?}");
}

#[test]
fn variable_secret_defaults_true_required_defaults_true() {
    let v = site_with_vars(json!([
        { "name": "STRIPE_KEY" },
        { "name": "PUBLIC_TITLE", "secret": false, "required": false, "default": "Shop" }
    ]));
    let m = manifest::validate(&v, Mode::Project).unwrap();
    let vars = m.site_variables();
    assert!(vars[0].is_secret() && vars[0].is_required());
    assert_eq!(vars[0].source(), None);
    assert!(!vars[1].is_secret() && !vars[1].is_required());
    // Omitted flags stay omitted when written back.
    let back = serde_json::to_value(vars[0].clone()).unwrap();
    assert_eq!(back, json!({ "name": "STRIPE_KEY" }));
    // A secret under a browser prefix is refused (the default is secret).
    for name in ["NEXT_PUBLIC_STRIPE", "PUBLIC_TOKEN_X", "VITE_KEY", "NUXT_PUBLIC_API"] {
        assert_project_issue(&site_with_vars(json!([{ "name": name }])), "/site/variables/0", "sent to the browser");
    }
}

#[test]
fn default_refused_on_secret_variable() {
    assert_project_issue(
        &site_with_vars(json!([{ "name": "API_SECRET", "default": "abc" }])),
        "/site/variables/0/default",
        "secret",
    );
    assert_project_issue(
        &site_with_vars(json!([{ "name": "API_SECRET", "secret": true, "default": "abc" }])),
        "/site/variables/0/default",
        "zarpa env set API_SECRET",
    );
    // A non-secret default is fine; one that looks like a real key is not.
    assert!(
        manifest::validate(
            &site_with_vars(json!([{ "name": "MODE", "secret": false, "default": "x" }])),
            Mode::Project
        )
        .is_ok()
    );
    assert_project_issue(
        &site_with_vars(json!([{ "name": "PAY", "secret": false, "default": "sk_live_123" }])),
        "/site/variables/0/default",
        "real key",
    );
}

#[test]
fn one_source_at_most() {
    let v = site_with_vars(json!([{ "name": "SESSION_SECRET", "generate": "hex32", "from": "serverKey" }]));
    assert_project_issue(&v, "/site/variables/0", "generate and from");
    let v = site_with_vars(json!([
        { "name": "A_SECRET", "generate": "hex32" },
        { "name": "B_SECRET", "from": "serverKey", "sameAs": "site:A_SECRET" }
    ]));
    assert_project_issue(&v, "/site/variables/1", "at most one source");
    // A default next to a source is a second source.
    let v = site_with_vars(json!([{ "name": "ENDPOINT", "secret": false, "from": "endpoint", "default": "x" }]));
    assert_project_issue(&v, "/site/variables/0/default", "cannot also have a default");
    // Generated values and the server key are always secret.
    assert_project_issue(
        &site_with_vars(json!([{ "name": "SALT", "secret": false, "generate": "hex32" }])),
        "/site/variables/0/secret",
        "always secret",
    );
    assert_project_issue(
        &site_with_vars(json!([{ "name": "KEY", "secret": false, "from": "serverKey" }])),
        "/site/variables/0/secret",
        "server key",
    );
    // NEXT_PUBLIC_ZARPA_ names only for values Zarpa knows.
    assert_project_issue(
        &site_with_vars(json!([{ "name": "NEXT_PUBLIC_ZARPA_THING", "secret": false }])),
        "/site/variables/0/name",
        "\"from\"",
    );
    let ok = site_with_vars(json!([{ "name": "NEXT_PUBLIC_ZARPA_ENDPOINT", "secret": false, "from": "endpoint" }]));
    assert!(manifest::validate(&ok, Mode::Project).is_ok());
}

#[test]
fn same_as_must_point_to_declared_variable() {
    let mut v = load_v2("full.json");
    v["functions"][0]["variables"][0]["sameAs"] = json!("site:NOPE");
    assert_project_issue(&v, "/functions/0/variables/0/sameAs", "does not name a declared variable");
    v["functions"][0]["variables"][0]["sameAs"] = json!("function:other:DIGEST_SECRET");
    assert_project_issue(&v, "/functions/0/variables/0/sameAs", "no function \"other\"");
    v["functions"][0]["variables"][0]["sameAs"] = json!("function:digest:DIGEST_SECRET");
    assert_project_issue(&v, "/functions/0/variables/0/sameAs", "itself");
    // One hop: the target holds its own value.
    v["functions"][0]["variables"][0]["sameAs"] = json!("site:DIGEST_SECRET");
    v["site"]["variables"][1] = json!({ "name": "DIGEST_SECRET", "sameAs": "site:SESSION_SECRET" });
    assert_project_issue(&v, "/functions/0/variables/0/sameAs", "itself sameAs");
    // A shared value is as secret on both sides.
    let mut v = load_v2("full.json");
    v["functions"][0]["variables"][0] = json!({ "name": "TITLE", "secret": false, "sameAs": "site:DIGEST_SECRET" });
    assert_project_issue(&v, "/functions/0/variables/0/sameAs", "both must be secret");
    // Malformed references are refused by the schema.
    let mut v = load_v2("full.json");
    v["functions"][0]["variables"][0]["sameAs"] = json!("DIGEST_SECRET");
    assert!(project_issues(&v).iter().any(|i| i.path == "/functions/0/variables/0/sameAs"));
    // Duplicate names in one list.
    let v = site_with_vars(json!([{ "name": "A_SECRET" }, { "name": "A_SECRET" }]));
    assert_project_issue(&v, "/site/variables/1/name", "duplicate variable");
}

#[test]
fn function_scopes_unknown_scope_refused() {
    let mut v = load_v2("full.json");
    v["functions"][0]["scopes"] = json!(["rows.read", "rows.everything"]);
    assert_project_issue(&v, "/functions/0/scopes/1", "rows.everything");
    // `account` is a user scope, never a key's.
    v["functions"][0]["scopes"] = json!(["account"]);
    assert_project_issue(&v, "/functions/0/scopes/0", "account");
    // The custom domain scopes (a function that registers a SaaS's tenants).
    v["functions"][0]["scopes"] = json!(["domains.read", "domains.write"]);
    assert!(manifest::validate(&v, Mode::Project).is_ok(), "{:#?}", manifest::validate(&v, Mode::Project).err());
    // Every engine key scope and its aliases are accepted.
    v["functions"][0]["scopes"] = json!(manifest::FUNCTION_SCOPES.to_vec());
    assert!(manifest::validate(&v, Mode::Project).is_ok(), "{:#?}", manifest::validate(&v, Mode::Project).err());
}

#[test]
fn rooms_permissions_only_read_and_update() {
    let mut v = load_v2("full.json");
    for (bad, path) in [
        ("create(\"users\")", "/rooms/0/permissions/0"),
        ("delete(\"users\")", "/rooms/0/permissions/0"),
        ("write(\"users\")", "/rooms/0/permissions/0"),
        ("read(\"nobody\")", "/rooms/0/permissions/0"),
    ] {
        v["rooms"][0]["permissions"] = json!([bad]);
        assert_project_issue(&v, path, "only read");
    }
    v["rooms"][0]["permissions"] = json!(["read(\"team:crew\")", "update(\"user:ana\")", "read(\"any\")"]);
    assert!(manifest::validate(&v, Mode::Project).is_ok());
    // Ids: a room id or a prefix pattern, never `ws`, never twice.
    v["rooms"] = json!([
        { "id": "ws", "permissions": [] },
        { "id": "lobby", "permissions": [] },
        { "id": "lobby", "permissions": [] }
    ]);
    assert_project_issue(&v, "/rooms/0/id", "reserved");
    assert_project_issue(&v, "/rooms/2/id", "duplicate");
    v["rooms"] = json!([{ "id": "a*b", "permissions": [] }]);
    assert!(project_issues(&v).iter().any(|i| i.path == "/rooms/0/id"));
    v["rooms"] = json!([{ "id": "lobby", "permissions": [], "graceSeconds": 121 }]);
    assert!(project_issues(&v).iter().any(|i| i.path == "/rooms/0/graceSeconds"));
}

#[test]
fn v1_file_with_variables_refused_with_bump_hint() {
    let mut v = load("valid_min.json");
    v["requires"] = json!(["sites", "rooms"]);
    v["site"] = json!({ "id": "web", "name": "Web", "framework": "vite", "variables": [{ "name": "A_SECRET" }] });
    v["rooms"] = json!([{ "id": "lobby", "permissions": [] }]);
    for mode in [Mode::Project, Mode::Template] {
        let all = manifest::validate(&v, mode).unwrap_err();
        for path in ["/site/variables", "/rooms"] {
            assert!(
                all.iter().any(|i| i.path == path && i.message.contains("\"schemaVersion\": 2")),
                "{path}: {all:#?}"
            );
        }
    }
    let mut v = load("valid_full.json");
    v["functions"][0]["scopes"] = json!(["rows.read"]);
    assert_issue(&v, "/functions/0/scopes", "\"schemaVersion\": 2");
    // A version this CLI does not know asks to update it.
    let mut v = load_v2("minimal_site.json");
    v["schemaVersion"] = json!(3);
    assert_project_issue(&v, "/schemaVersion", "update zarpa");
}

#[test]
fn server_key_accepts_users_status_read() {
    let mut v = load_v2("template.json");
    v["serverKey"] = json!({ "scopes": ["documents.read", "users.status.read"] });
    let m = manifest::validate(&v, Mode::Template).expect("users.status.read is a v2 server key scope");
    assert!(m.server_key.unwrap().scopes.contains(&"users.status.read".to_string()));
    // users.read stays refused, with the narrower scope suggested.
    v["serverKey"] = json!({ "scopes": ["users.read"] });
    assert_issue_mode(&v, Mode::Template, "/serverKey/scopes/0", "users.status.read is enough");
    // Version 1 is frozen.
    let mut v1 = load("valid_min.json");
    v1["requires"] = json!(["auth"]);
    v1["serverKey"] = json!({ "scopes": ["users.status.read"] });
    assert_issue(&v1, "/serverKey/scopes/0", "not allowed");
    // The scope needs auth when requires is declared.
    let mut v = load_v2("template.json");
    v["requires"] = json!(["db", "storage", "sites"]);
    v["serverKey"] = json!({ "scopes": ["users.status.read"] });
    assert_issue_mode(&v, Mode::Template, "/requires", "users.status.read");
}

fn assert_issue_mode(v: &Value, mode: Mode, path: &str, needle: &str) {
    let all = manifest::validate(v, mode).expect_err("manifest should be invalid");
    assert!(
        all.iter().any(|i| i.path == path && i.message.contains(needle)),
        "no issue at {path:?} mentioning {needle:?}; got {all:#?}"
    );
}

#[test]
fn platforms_need_their_identifier() {
    let mut v = load_v2("minimal_site.json");
    v["platforms"] = json!([
        { "type": "web" },
        { "type": "ios", "hostname": "x.example.com" },
        { "type": "web", "hostname": "https://shop.example.com/" },
        { "type": "web", "hostname": "*.example.com" },
        { "type": "web", "hostname": "*.EXAMPLE.com" }
    ]);
    assert_project_issue(&v, "/platforms/0", "needs \"hostname\"");
    assert_project_issue(&v, "/platforms/1", "needs \"key\"");
    assert_project_issue(&v, "/platforms/1/hostname", "has no \"hostname\"");
    assert_project_issue(&v, "/platforms/2/hostname", "without scheme");
    assert_project_issue(&v, "/platforms/4", "duplicate");
}

#[test]
fn site_root_stays_inside_the_repository() {
    for bad in ["../web", "/srv/web", "apps/../../x", "node_modules/app"] {
        let mut v = load_v2("minimal_site.json");
        v["site"]["root"] = json!(bad);
        assert_project_issue(&v, "/site/root", "inside the repository");
    }
}

#[test]
fn validate_command_template_flag() {
    let path = manifest_fixture("v2/minimal_site.json");
    let (code, out, _) = run(&path);
    assert_eq!(code, exit::OK);
    assert!(out.contains("valid (schemaVersion 2)"), "{out}");
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = validate::run(&path, Mode::Template, &mut out, &mut err);
    assert_eq!(code, exit::USAGE);
    assert!(String::from_utf8(out).unwrap().contains("a template needs \"id\""));
}

// ---- reserved variable keys (engine `vars::validate_key`) -------------------

#[test]
fn engine_var_key_rule_lists_every_reserved_case() {
    use manifest::engine_var_key_refusal as refusal;
    // Reserved prefixes, in any case.
    for key in [
        "APPWRITE_X",
        "appwrite_x",
        "Appwrite_Function_Id",
        "ZARPA_API_KEY",
        "zarpa_api_key",
        "Zarpa_Region",
        "ZARPA_",
        "OPEN_RUNTIMES_SECRET",
        "open_runtimes_secret",
        "Open_Runtimes_Entrypoint",
    ] {
        assert!(refusal(key).is_some_and(|w| w.contains("prefix")), "{key}");
    }
    // Reserved names, in any case.
    for key in [
        "NODE_OPTIONS",
        "node_options",
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "NO_PROXY",
        "no_proxy",
        "ALL_PROXY",
        "all_proxy",
        "NODE_USE_ENV_PROXY",
        "Node_Use_Env_Proxy",
    ] {
        assert!(refusal(key).is_some_and(|w| w.contains("reserved")), "{key}");
    }
    // The key shape.
    for key in ["", "1ABC", "A-B", "A B", "Ñ", &"A".repeat(256)] {
        assert!(refusal(key).is_some_and(|w| w.contains("255")), "{key:?}");
    }
    // Accepted: the replacements, and names that only contain a reserved word.
    for key in [
        "SERVER_API_KEY",
        "_PRIVATE",
        "a",
        "NEXT_PUBLIC_ZARPA_ENDPOINT",
        "PUBLIC_ZARPA_ENDPOINT",
        "MY_ZARPA_KEY",
        "NODE_ENV",
        "NODE_OPTIONS_X",
        "HTTP_PROXY_URL",
        "APPWRITE",
        "OPEN_RUNTIMES",
        &"A".repeat(255),
    ] {
        assert_eq!(refusal(key), None, "{key}");
    }
}

#[test]
fn reserved_variable_keys_fail_validation_with_a_rename_hint() {
    // A value Zarpa knows does not make a reserved key deployable.
    let v = site_with_vars(json!([{ "name": "ZARPA_API_KEY", "from": "serverKey" }]));
    assert_project_issue(&v, "/site/variables/0/name", "the engine refuses it");
    assert_project_issue(&v, "/site/variables/0/name", "SERVER_API_KEY");
    let v = site_with_vars(json!([{ "name": "APPWRITE_REGION", "secret": false, "default": "eu" }]));
    assert_project_issue(&v, "/site/variables/0/name", "for example to REGION");
    // A site may set NODE_OPTIONS (its builds' heap), public and only --max-old-space-size.
    let ok =
        site_with_vars(json!([{ "name": "NODE_OPTIONS", "secret": false, "default": "--max-old-space-size=512" }]));
    assert!(manifest::validate(&ok, Mode::Project).is_ok());
    let v = site_with_vars(json!([{ "name": "NODE_OPTIONS", "secret": false, "default": "--require ./hook.js" }]));
    assert_project_issue(&v, "/site/variables/0", "--max-old-space-size=<MB>");
    let v =
        site_with_vars(json!([{ "name": "NODE_OPTIONS", "secret": false, "default": "--max-old-space-size=8192" }]));
    assert_project_issue(&v, "/site/variables/0", "from 256 to 4096");
    let v = site_with_vars(json!([{ "name": "NODE_OPTIONS" }]));
    assert_project_issue(&v, "/site/variables/0", "never get secret variables");
    // Function variables follow the same rule.
    let mut v = load_v2("full.json");
    v["functions"][0]["variables"][0] = json!({ "name": "OPEN_RUNTIMES_HOST", "secret": false, "default": "x" });
    assert_project_issue(&v, "/functions/0/variables/0/name", "OPEN_RUNTIMES_");
    v["functions"][0]["variables"][0] =
        json!({ "name": "NODE_OPTIONS", "secret": false, "default": "--max-old-space-size=512" });
    assert_project_issue(&v, "/functions/0/variables/0/name", "pick another name");
    // The replacement is accepted.
    let ok = site_with_vars(json!([{ "name": "SERVER_API_KEY", "from": "serverKey" }]));
    assert!(manifest::validate(&ok, Mode::Project).is_ok());
}

// ---- traffic settings (version 2) -------------------------------------------

#[test]
fn zarpa_json_traffic_block_validates() {
    let mut v = load_v2("minimal_site.json");
    v["traffic"] = json!({
        "publicReferrers": "platforms",
        "allowedOrigins": ["https://shop.example.com", "https://cdn.example.com:8443"],
        "allowEmptyReferer": false,
        "clientShare": 2.5
    });
    let m = manifest::validate(&v, Mode::Project).expect("valid traffic block");
    assert_eq!(m.traffic.unwrap().allowed_origins.len(), 2);
    v["traffic"] = json!({"publicReferrers": "any", "clientShare": "off"});
    assert!(manifest::validate(&v, Mode::Project).is_ok());
    // Shapes the schema refuses.
    for (bad, at) in [
        (json!({"publicReferrers": "none"}), "/traffic/publicReferrers"),
        (
            json!({"publicReferrers": "platforms", "allowedOrigins": ["http://shop.example.com"]}),
            "/traffic/allowedOrigins/0",
        ),
        (
            json!({"publicReferrers": "platforms", "allowedOrigins": ["https://shop.example.com/path"]}),
            "/traffic/allowedOrigins/0",
        ),
        (json!({"clientShare": 20}), "/traffic/clientShare"),
        (json!({"clientShare": 0.1}), "/traffic/clientShare"),
        (json!({"cache": true}), "/traffic"),
    ] {
        v["traffic"] = bad.clone();
        let issues = project_issues(&v);
        assert!(issues.iter().any(|i| i.path == at), "{bad}: {issues:#?}");
    }
    let origins = (0..51).map(|i| format!("https://s{i}.example.com")).collect::<Vec<_>>();
    v["traffic"] = json!({"publicReferrers": "platforms", "allowedOrigins": origins});
    assert!(project_issues(&v).iter().any(|i| i.path == "/traffic/allowedOrigins"));
    // Origins only matter with platforms.
    v["traffic"] = json!({"allowedOrigins": ["https://shop.example.com"]});
    assert_project_issue(&v, "/traffic/allowedOrigins", "applies only with");
    // A version 1 file never takes it.
    let mut v1 = load_v2("minimal_site.json");
    v1["schemaVersion"] = json!(1);
    v1["traffic"] = json!({"publicReferrers": "any"});
    assert!(manifest::validate(&v1, Mode::Project).is_err());
}
