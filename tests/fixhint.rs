//! The fix ids the CLI raises: each is in its catalog, and the ids the
//! engine also raises keep the engine's kind and English text.
use serde_json::Value;
use std::path::Path;
use zarpa_cli::fixhint::{self, CATALOG, Fix, FixKind};

fn engine() -> Vec<Value> {
    let raw = std::fs::read_to_string("tests/fixtures/engine/fixes.json").unwrap();
    serde_json::from_str(&raw).unwrap()
}

/// Every string literal in `src/` that is used as a fix id: the first
/// argument of `Fix::of`/`Fix::with`/`Fix::relogin`/`with_fix`, and the
/// refusal ids `detect` gives `link`.
fn raised_ids() -> Vec<String> {
    // `with_fix(code, message, "id", ...)`: the id is the first argument
    // that is a bare snake_case literal on its own line.
    let re = regex::Regex::new(
        r#"Fix::(?:of|with|relogin|localized)\(\s*"([a-z_]+)"|with_fix\((?s:.*?)\n\s*"([a-z_]+)",\s*\n"#,
    )
    .unwrap();
    let refusal = regex::Regex::new(r#"Refusal \{\s*id: "([a-z_]+)""#).unwrap();
    let mut ids = Vec::new();
    let mut stack = vec![Path::new("src").to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") && !path.ends_with("fixhint.rs") {
                let text = std::fs::read_to_string(&path).unwrap();
                for c in re.captures_iter(&text).chain(refusal.captures_iter(&text)) {
                    ids.extend(c.get(1).or(c.get(2)).map(|m| m.as_str().to_string()));
                }
            }
        }
    }
    ids.sort();
    ids.dedup();
    ids
}

#[test]
fn every_cli_raised_fix_id_exists_in_engine_golden_or_local_catalog() {
    let raised = raised_ids();
    // The scan must see the ids this lane added, or it proves nothing.
    for must in [
        "project_not_linked",
        "variables_missing",
        "project_out_of_reach",
        "project_create_forbidden",
        "choose_project",
        "choose_root",
        "runtime_unsupported",
        "device_code_expired",
        "device_access_denied",
        "choose_site",
        "site_missing",
        "domain_check_name",
        "domain_list",
        "github_app_not_installed",
    ] {
        assert!(raised.iter().any(|r| r == must), "{must} not found in src/: {raised:?}");
        assert!(fixhint::entry(must).is_some(), "{must} missing from the catalog");
    }
    for id in &raised {
        assert!(fixhint::entry(id).is_some(), "fix id {id} is raised but not in the CLI catalog");
    }
    // Shared ids: the engine's kind and English text, exactly.
    let engine = engine();
    for e in CATALOG {
        if let Some(g) = engine.iter().find(|g| g["id"] == e.id) {
            assert_eq!(g["kind"], e.kind.as_str(), "{}", e.id);
            assert_eq!(g["summary"]["en"], e.en, "{}", e.id);
            assert_eq!(g["summary"]["es"], e.es, "{}", e.id);
        }
        assert!(!e.en.is_empty() && !e.es.is_empty(), "{}", e.id);
    }
    // Ids are unique.
    let mut ids: Vec<&str> = CATALOG.iter().map(|e| e.id).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), CATALOG.len());
}

#[test]
fn json_error_shape() {
    let fix = Fix::of("project_not_linked", Some("zarpa link".into()));
    let v = fixhint::error_json("project_not_linked", "not linked", Some(&fix));
    assert_eq!(v["error"]["type"], "project_not_linked");
    assert_eq!(v["error"]["message"], "not linked");
    assert_eq!(v["error"]["fix"]["id"], "project_not_linked");
    assert_eq!(v["error"]["fix"]["kind"], "run");
    assert_eq!(v["error"]["fix"]["command"], "zarpa link");
    assert_eq!(v["error"]["fix"]["summary"], "This folder is not linked to a project: run zarpa link.");
    assert_eq!(fix.human(), "Fix: This folder is not linked to a project: run zarpa link. (zarpa link)");
    // No fix: no key.
    let bare = fixhint::error_json("link_failed", "x", None);
    assert!(bare["error"].get("fix").is_none());
    // A forbidden project creation points at the console.
    assert_eq!(Fix::of("project_create_forbidden", None).kind, FixKind::Console);
    assert_eq!(Fix::of("variables_missing", None).json()["kind"], "set_variable");
    // A console fix carries its page: in the JSON and on the human line.
    let fix = Fix::localized("github_app_not_installed", true, None).with_url("https://zarpa.run/console/o/settings");
    assert_eq!(fix.json()["url"], "https://zarpa.run/console/o/settings");
    assert_eq!(fix.json()["kind"], "console");
    assert!(fix.summary.starts_with("Instala la app de Zarpa"), "{}", fix.summary);
    assert!(fix.human().ends_with(" https://zarpa.run/console/o/settings"), "{}", fix.human());
    assert!(
        fix.line().contains("https://zarpa.run/console/o/settings (id github_app_not_installed)"),
        "{}",
        fix.line()
    );
    assert!(Fix::of("project_not_linked", None).json().get("url").is_none());
}
