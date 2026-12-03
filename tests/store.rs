//! The saved-login store (`zarpa login`): the private file fallback, the
//! details in the user config, and which token a command uses. These tests
//! force the file store: they never touch the OS credential store.
use std::path::Path;
use zarpa_cli::auth::store::{self, Backend, Store};
use zarpa_cli::auth::{Meta, StoreKind};
use zarpa_cli::commands::CliEnv;
use zarpa_cli::endpoint::Endpoint;
use zarpa_cli::envfile::UserConfig;
use zarpa_cli::http::Secret;

fn token(c: &str) -> Secret {
    Secret::new(format!("zat_{}", c.repeat(48)))
}

fn meta(expires_at: &str) -> Meta {
    Meta {
        org_id: "acme".into(),
        org_name: Some("Acme".into()),
        token_id: "tok1".into(),
        expires_at: expires_at.into(),
        scopes: vec!["read".into(), "deploy".into()],
        project_ids: vec!["shop".into()],
        store: StoreKind::Keychain,
    }
}

fn in_days(days: i64) -> String {
    let at = time::OffsetDateTime::now_utc() + time::Duration::days(days);
    at.format(&time::format_description::well_known::Rfc3339).unwrap()
}

fn endpoint() -> Endpoint {
    Endpoint::parse("https://api.example.com").unwrap()
}

#[cfg(unix)]
fn mode(p: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

#[test]
#[cfg(unix)]
fn file_store_0600_in_0700_and_refuses_symlink_or_foreign_owner() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("zarpa");
    // An existing config folder others can read is made private.
    std::fs::create_dir(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let s = Store::detect(&dir, Some("file")).unwrap();
    s.put(&endpoint(), &token("a"), meta(&in_days(30))).unwrap();
    let file = dir.join(store::FILE);
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&file), 0o600);
    // The details are in config.json, the token is not.
    let config = std::fs::read_to_string(dir.join("config.json")).unwrap();
    assert!(!config.contains("zat_"), "{config}");
    let saved = UserConfig::read(&dir).unwrap().logins.remove("https://api.example.com").unwrap();
    assert_eq!(saved.store, StoreKind::File, "the store that holds it is recorded");
    let (t, m) = store::get(&dir, &endpoint()).unwrap().unwrap();
    assert_eq!(t, token("a"));
    assert_eq!(m.token_id, "tok1");

    // Readable by others (as a file copied or committed somewhere): refused.
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    let e = store::get(&dir, &endpoint()).unwrap_err();
    assert!(format!("{e:#}").contains("readable"), "{e:#}");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();

    // A symbolic link (to a token someone else chose): refused, never followed.
    let elsewhere = home.path().join("planted.json");
    std::fs::write(&elsewhere, format!("{{\"tokens\": {{\"https://api.example.com\": \"{}\"}}}}", token("b").expose()))
        .unwrap();
    std::fs::set_permissions(&elsewhere, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &file).unwrap();
    let e = store::get(&dir, &endpoint()).unwrap_err();
    assert!(format!("{e:#}").contains("symbolic link"), "{e:#}");
    // Writing replaces the link itself, never its target.
    s.put(&endpoint(), &token("c"), meta(&in_days(30))).unwrap_err();
    assert!(std::fs::read_to_string(&elsewhere).unwrap().contains(token("b").expose()));

    // Another user's file: refused.
    std::fs::remove_file(&file).unwrap();
    s.put(&endpoint(), &token("c"), meta(&in_days(30))).unwrap();
    let other = store::current_uid().wrapping_add(1);
    let e = store::check_private_file(&file, other).unwrap_err();
    assert!(format!("{e:#}").contains("another user"), "{e:#}");
    store::check_private_file(&file, store::current_uid()).unwrap();

    // A config folder that is a link is refused.
    let linked = home.path().join("linked");
    std::os::unix::fs::symlink(&dir, &linked).unwrap();
    let e = Store::detect(&linked, Some("file")).unwrap().put(&endpoint(), &token("d"), meta(&in_days(1)));
    assert!(format!("{:#}", e.unwrap_err()).contains("not a real folder"));
}

#[test]
fn store_override_env_forces_file() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("zarpa");
    let s = Store::detect(&dir, Some("file")).unwrap();
    assert_eq!(s.backend, Backend::File(dir.join(store::FILE)));
    assert_eq!(s.kind(), StoreKind::File);
    let e = Store::detect(&dir, Some("vault")).unwrap_err();
    assert!(e.to_string().contains("keychain or file"), "{e}");
}

#[test]
fn delete_forgets_token_and_details_and_keeps_other_engines() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("zarpa");
    let s = Store::detect(&dir, Some("file")).unwrap();
    let other = Endpoint::parse("https://other.example.com").unwrap();
    s.put(&endpoint(), &token("a"), meta(&in_days(30))).unwrap();
    s.put(&other, &token("b"), meta(&in_days(30))).unwrap();
    store::delete(&dir, &endpoint()).unwrap();
    assert!(store::get(&dir, &endpoint()).unwrap().is_none());
    assert_eq!(store::get(&dir, &other).unwrap().unwrap().0, token("b"));
    store::delete(&dir, &other).unwrap();
    assert!(!dir.join(store::FILE).exists(), "an empty credentials file is removed");
    assert!(UserConfig::read(&dir).unwrap().logins.is_empty());
    // Nothing saved is fine.
    store::delete(&dir, &other).unwrap();
}

/// The variables of one process: `XDG_CONFIG_HOME` is `home`.
fn vars<'a>(home: &'a Path, extra: &'a [(&'a str, String)]) -> impl Fn(&str) -> Option<String> + 'a {
    move |k: &str| {
        if k == "XDG_CONFIG_HOME" {
            return Some(home.display().to_string());
        }
        extra.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone())
    }
}

#[test]
fn env_token_beats_store() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("zarpa");
    Store::detect(&dir, Some("file")).unwrap().put(&endpoint(), &token("a"), meta(&in_days(30))).unwrap();
    let endpoint_var = [("ZARPA_ENDPOINT", "https://api.example.com".to_string())];
    let env = CliEnv::from_vars(&vars(home.path(), &endpoint_var), &mut Vec::new());
    assert_eq!(env.token.as_ref().unwrap(), &token("a"));
    assert_eq!(env.token_endpoint.as_deref(), Some("https://api.example.com"));

    let with_env = [endpoint_var[0].clone(), ("ZARPA_TOKEN", token("e").expose().to_string())];
    let env = CliEnv::from_vars(&vars(home.path(), &with_env), &mut Vec::new());
    assert_eq!(env.token.as_ref().unwrap(), &token("e"));
    assert_eq!(env.token_endpoint, None);
    // ZARPA_TOKEN goes wherever the user points it.
    env.token_for(&Endpoint::parse("https://other.example.com").unwrap()).unwrap();
}

#[test]
fn saved_login_is_never_sent_to_another_engine() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("zarpa");
    Store::detect(&dir, Some("file")).unwrap().put(&endpoint(), &token("a"), meta(&in_days(30))).unwrap();
    let env =
        CliEnv::from_vars(&vars(home.path(), &[("ZARPA_ENDPOINT", "https://api.example.com".into())]), &mut Vec::new());
    assert_eq!(env.token_for(&endpoint()).unwrap(), token("a"));
    let e = env.token_for(&Endpoint::parse("https://evil.example.com").unwrap()).unwrap_err();
    assert!(e.to_string().contains("zarpa login --endpoint https://evil.example.com"), "{e}");
    // No login for the engine the user trusts: not logged in.
    let env =
        CliEnv::from_vars(&vars(home.path(), &[("ZARPA_ENDPOINT", "https://x.example.com".into())]), &mut Vec::new());
    assert!(env.token.unwrap_err().to_string().contains("zarpa login"));
}

#[test]
fn expiry_warning_under_7_days() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("zarpa");
    let s = Store::detect(&dir, Some("file")).unwrap();
    let ev = [("ZARPA_ENDPOINT", "https://api.example.com".to_string())];

    s.put(&endpoint(), &token("a"), meta(&in_days(30))).unwrap();
    let mut err = Vec::new();
    assert!(CliEnv::from_vars(&vars(home.path(), &ev), &mut err).token.is_ok());
    assert!(err.is_empty(), "no warning a month ahead");

    s.put(&endpoint(), &token("a"), meta(&(in_days(3)))).unwrap();
    let mut err = Vec::new();
    assert!(CliEnv::from_vars(&vars(home.path(), &ev), &mut err).token.is_ok());
    let err = String::from_utf8(err).unwrap();
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(err.contains("expires in 2 days") || err.contains("expires in 3 days"), "{err}");

    s.put(&endpoint(), &token("a"), meta(&in_days(-1))).unwrap();
    let env = CliEnv::from_vars(&vars(home.path(), &ev), &mut Vec::new());
    let e = env.token.unwrap_err().to_string();
    assert!(e.contains("expired") && e.contains("zarpa login"), "{e}");
}
