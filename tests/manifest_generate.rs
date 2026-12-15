//! zarpa.json `generate` kinds and `scopes` (schema version 2): every
//! kind of the engine's contract, the legacy `hex32`/`base64url32`
//! spellings kept byte for byte, and the key scope list.
use serde_json::{Value, json};
use std::path::Path;
use zarpa_cli::manifest::{self, Gen, Mode, key_scopes};

fn site_with_vars(vars: Value) -> Value {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/manifest/v2/minimal_site.json");
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap();
    v["site"]["variables"] = vars;
    v
}

fn issues(v: &Value) -> Vec<(String, String)> {
    match manifest::validate(v, Mode::Project) {
        Ok(_) => Vec::new(),
        Err(all) => all.into_iter().map(|i| (i.path, i.message)).collect(),
    }
}

fn assert_issue(v: &Value, path: &str, needle: &str) {
    let all = issues(v);
    assert!(all.iter().any(|(p, m)| p == path && m.contains(needle)), "no {needle:?} at {path}: {all:#?}");
}

#[test]
fn every_contract_kind_parses_and_writes_back_as_read() {
    let kinds = [
        ("hex32", Gen::Hex32),
        ("base64url32", Gen::Base64url32),
        ("hex:16", Gen::Hex(16)),
        ("hex:64", Gen::Hex(64)),
        ("base64url:48", Gen::Base64url(48)),
        ("uuid", Gen::Uuid),
        ("password:16", Gen::Password(16)),
        ("password:128", Gen::Password(128)),
        ("ed25519", Gen::Ed25519),
        ("rsa:2048", Gen::Rsa(2048)),
        ("rsa:3072", Gen::Rsa(3072)),
        ("rsa:4096", Gen::Rsa(4096)),
        ("apikey", Gen::ApiKey),
    ];
    for (raw, want) in kinds {
        assert_eq!(Gen::parse(raw), Some(want), "{raw}");
        assert_eq!(want.to_string(), raw, "written back exactly as read");
        assert_eq!(serde_json::to_value(want).unwrap(), json!(raw));
        assert_eq!(serde_json::from_value::<Gen>(json!(raw)).unwrap(), want);
    }
    // The engine gets the contract's names; the legacy ones are aliases.
    assert_eq!(Gen::Hex32.kind(), "hex:32");
    assert_eq!(Gen::Base64url32.kind(), "base64url:32");
    assert_eq!(Gen::Rsa(3072).kind(), "rsa:3072");
    assert!(Gen::Hex32.is_legacy() && Gen::Base64url32.is_legacy() && !Gen::Hex(32).is_legacy());
    assert!(Gen::Ed25519.is_keypair() && !Gen::Ed25519.shareable() && !Gen::ApiKey.shareable());
    assert!(Gen::Uuid.shareable() && Gen::Password(20).shareable());
}

#[test]
fn out_of_range_and_unknown_kinds_are_refused() {
    for bad in [
        "hex:15",
        "hex:65",
        "hex:032",
        "hex:",
        "base64url:8",
        "password:15",
        "password:129",
        "rsa:1024",
        "rsa:2047",
        "hex64",
        "HEX32",
        "uuid4",
        "apikey:1",
        "ed448",
        "",
    ] {
        assert_eq!(Gen::parse(bad), None, "{bad}");
        assert!(serde_json::from_value::<Gen>(json!(bad)).is_err(), "{bad}");
        let v = site_with_vars(json!([{ "name": "SOME_SECRET", "generate": bad }]));
        assert!(!issues(&v).is_empty(), "zarpa validate refuses generate {bad:?}");
    }
}

#[test]
fn new_kinds_validate_and_round_trip_through_the_manifest() {
    let vars = json!([
        { "name": "SESSION_SECRET", "generate": "hex:32" },
        { "name": "LEGACY_SECRET", "generate": "hex32" },
        { "name": "OLD_TOKEN_SALT", "generate": "base64url32" },
        { "name": "INVITE_SEED", "generate": "uuid" },
        { "name": "ADMIN_PASSWORD", "generate": "password:24" },
        { "name": "JWT_SIGNING", "generate": "ed25519" },
        { "name": "RSA_SIGNING", "generate": "rsa:3072" },
        { "name": "SERVER_API_KEY", "generate": "apikey", "scopes": ["documents.read", "rows.write"] }
    ]);
    let raw = site_with_vars(vars.clone());
    let m = manifest::validate(&raw, Mode::Project).unwrap_or_else(|e| panic!("{e:#?}"));
    let back = serde_json::to_value(&m.site.as_ref().unwrap().variables).unwrap();
    assert_eq!(back, vars, "every entry serializes as written");
}

#[test]
fn scopes_go_with_apikey_only_and_are_key_scopes() {
    assert_issue(
        &site_with_vars(json!([{ "name": "SERVER_API_KEY", "generate": "apikey" }])),
        "/site/variables/0",
        "list its \"scopes\"",
    );
    assert_issue(
        &site_with_vars(json!([{ "name": "SESSION_SECRET", "generate": "hex:32", "scopes": ["documents.read"] }])),
        "/site/variables/0/scopes",
        "only go with",
    );
    assert_issue(
        &site_with_vars(json!([{ "name": "STRIPE_KEY", "scopes": ["documents.read"] }])),
        "/site/variables/0/scopes",
        "only go with",
    );
    for (bad, needle) in
        [("account", "user scope"), ("documents.*", "wildcards"), ("users.everything", "not a project key")]
    {
        let v =
            site_with_vars(json!([{ "name": "SERVER_API_KEY", "generate": "apikey", "scopes": ["rows.read", bad] }]));
        assert_issue(&v, "/site/variables/0/scopes/1", needle);
    }
    // An empty list is refused by the schema.
    let v = site_with_vars(json!([{ "name": "SERVER_API_KEY", "generate": "apikey", "scopes": [] }]));
    assert!(!issues(&v).is_empty());
}

#[test]
fn generated_values_stay_secret_and_keypairs_or_keys_are_not_shared() {
    assert_issue(
        &site_with_vars(json!([{ "name": "INVITE_SEED", "secret": false, "generate": "uuid" }])),
        "/site/variables/0/secret",
        "always secret",
    );
    let v = site_with_vars(json!([
        { "name": "JWT_SIGNING", "generate": "ed25519" },
        { "name": "OTHER_SIGNING", "sameAs": "site:JWT_SIGNING" }
    ]));
    assert_issue(&v, "/site/variables/1/sameAs", "cannot be shared");
    // A shareable kind may be shared.
    let v = site_with_vars(json!([
        { "name": "SHARED_SECRET", "generate": "password:32" },
        { "name": "OTHER_SECRET", "sameAs": "site:SHARED_SECRET" }
    ]));
    assert_eq!(issues(&v), Vec::<(String, String)>::new());
    // Unknown fields are still refused.
    let v = site_with_vars(json!([{ "name": "SESSION_SECRET", "generate": "hex:32", "rotate": true }]));
    assert!(!issues(&v).is_empty());
}

#[test]
fn key_scopes_mirror_the_engine_without_account_or_wildcards() {
    assert_eq!(key_scopes::KEY_SCOPES.len(), 49);
    assert!(!key_scopes::KEY_SCOPES.contains(&"account"));
    assert!(key_scopes::KEY_SCOPES.iter().all(|s| !s.contains('*') && s.contains('.')));
    for s in ["documents.read", "rows.write", "users.status.read", "videos.write", "project.videos.profiles.read"] {
        assert!(key_scopes::KEY_SCOPES.contains(&s), "{s}");
    }
    let mut sorted = key_scopes::KEY_SCOPES.to_vec();
    sorted.dedup();
    assert_eq!(sorted.len(), 49, "no duplicates");
    assert_eq!(
        key_scopes::parse_list(" documents.read, rows.read,documents.read ").unwrap(),
        ["documents.read", "rows.read"]
    );
    assert!(key_scopes::parse_list("").unwrap_err().contains("at least one"));
    assert!(key_scopes::parse_list("documents.read,account").unwrap_err().contains("user scope"));
    assert!(key_scopes::parse_list("*").unwrap_err().contains("wildcards"));
}

#[test]
fn published_schema_lists_every_kind() {
    let schema: Value = serde_json::from_str(manifest::SCHEMA).unwrap();
    let var = &schema["$defs"]["variable"]["properties"];
    let pattern = var["generate"]["pattern"].as_str().unwrap();
    let re = regex::Regex::new(pattern).unwrap();
    for ok in [
        "hex32",
        "base64url32",
        "hex:16",
        "hex:64",
        "base64url:33",
        "uuid",
        "password:99",
        "password:128",
        "rsa:4096",
        "ed25519",
        "apikey",
    ] {
        assert!(re.is_match(ok), "{ok}");
    }
    for bad in ["hex:15", "hex:65", "password:129", "password:15", "rsa:1024", "hex64"] {
        assert!(!re.is_match(bad), "{bad}");
    }
    assert_eq!(var["scopes"]["type"], "array");
}
