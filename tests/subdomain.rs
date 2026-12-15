//! The chosen site label: the shape check, zarpa.json's `subdomain` field,
//! and the deploy step that applies it against a mocked engine.
use httpmock::prelude::*;
use serde_json::{Value, json};
use zarpa_cli::commands::subdomain_apply::apply_declared;
use zarpa_cli::endpoint::Endpoint;
use zarpa_cli::exit;
use zarpa_cli::http::Secret;
use zarpa_cli::manifest::{self, Mode};
use zarpa_cli::project::{KeySource, ProjectApi};
use zarpa_cli::subdomain::normalize_label;

fn manifest_with(subdomain: Value) -> Value {
    let mut v: Value = serde_json::from_str(include_str!("fixtures/manifests/valid_min.json")).unwrap();
    v["requires"] = json!(["sites"]);
    let mut site = json!({"id": "web", "name": "Web", "framework": "vite"});
    if !subdomain.is_null() {
        site["subdomain"] = subdomain;
    }
    v["site"] = site;
    v
}

#[test]
fn the_field_is_optional_and_a_good_label_is_kept() {
    let m = manifest::validate(&manifest_with(Value::Null), Mode::Project).expect("no subdomain is valid");
    assert_eq!(m.site.unwrap().subdomain, None, "omitted: the site keeps its label");
    let m = manifest::validate(&manifest_with(json!("mi-tiendita")), Mode::Project).expect("valid label");
    assert_eq!(m.site.unwrap().subdomain.as_deref(), Some("mi-tiendita"));
}

#[test]
fn a_bad_label_is_an_issue_on_the_field() {
    for bad in ["ab", "-tienda", "tienda-", "ti--enda", "shop-k3j7xq", "tienda_1"] {
        let issues =
            manifest::validate(&manifest_with(json!(bad)), Mode::Project).expect_err(&format!("{bad} must be refused"));
        assert!(issues.iter().any(|i| i.to_string().contains("/site/subdomain")), "{bad}: {issues:?}");
    }
}

#[test]
fn labels_are_folded_and_checked_like_the_engine() {
    assert_eq!(normalize_label("Mi-Tiendita").as_deref(), Ok("mi-tiendita"));
    assert!(normalize_label("shop-k3j7xq").is_err(), "the default host shape is refused");
    assert!(normalize_label("ñandú").is_err(), "ASCII only");
    assert!(normalize_label(&"a".repeat(41)).is_err());
}

fn api(server: &MockServer) -> ProjectApi {
    let endpoint = Endpoint::parse(&server.base_url()).unwrap();
    ProjectApi::new(endpoint, "shop", KeySource::Fixed(Secret::new("zk_test".to_string())))
}

fn site(subdomain: &str) -> zarpa_cli::manifest::Site {
    let m = manifest::validate(&manifest_with(json!(subdomain)), Mode::Project).unwrap();
    m.site.unwrap()
}

fn status(label: Value) -> Value {
    json!({
        "siteId": "web", "label": label, "host": null, "url": "https://mi-tiendita.onzarpa.com",
        "defaultHost": "web-k3j7xq.onzarpa.com", "defaultUrl": "https://web-k3j7xq.onzarpa.com",
        "renames": {"limit": 2, "used": 0, "remaining": 2, "windowDays": 30, "resetsAt": null},
        "organization": {"used": 1, "limit": 5}, "holdDays": 30
    })
}

#[test]
fn deploy_chooses_a_label_that_differs_from_the_current_one() {
    let server = MockServer::start();
    let get = server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web/subdomain");
        then.status(200).json_body(status(Value::Null));
    });
    let put = server.mock(|when, then| {
        when.method(PUT).path("/v1/sites/web/subdomain").json_body(json!({"label": "mi-tiendita"}));
        then.status(200).json_body(status(json!("mi-tiendita")));
    });
    let mut out = Vec::new();
    apply_declared(&api(&server), &site("Mi-Tiendita"), false, &mut out).expect("applied");
    get.assert();
    put.assert();
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("subdomain mi-tiendita set: https://mi-tiendita.onzarpa.com"), "{text}");
}

#[test]
fn deploy_leaves_an_unchanged_label_alone() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web/subdomain");
        then.status(200).json_body(status(json!("mi-tiendita")));
    });
    let put = server.mock(|when, then| {
        when.method(PUT).path("/v1/sites/web/subdomain");
        then.status(200).json_body(status(json!("mi-tiendita")));
    });
    let mut out = Vec::new();
    apply_declared(&api(&server), &site("mi-tiendita"), false, &mut out).expect("unchanged");
    put.assert_calls(0);
    assert!(String::from_utf8(out).unwrap().contains("unchanged"));
}

#[test]
fn deploy_without_a_declared_label_never_releases_it() {
    let server = MockServer::start();
    let any = server.mock(|_, then| {
        then.status(200);
    });
    let m = manifest::validate(&manifest_with(Value::Null), Mode::Project).unwrap();
    let mut out = Vec::new();
    apply_declared(&api(&server), &m.site.unwrap(), false, &mut out).expect("nothing to apply");
    any.assert_calls(0);
    assert!(out.is_empty());
}

#[test]
fn a_preview_deploy_never_moves_the_label() {
    let server = MockServer::start();
    let any = server.mock(|_, then| {
        then.status(200);
    });
    let mut out = Vec::new();
    apply_declared(&api(&server), &site("mi-tiendita"), true, &mut out).expect("preview");
    any.assert_calls(0);
    assert!(String::from_utf8(out).unwrap().contains("not changed by a preview"));
}

#[test]
fn a_refused_label_fails_after_the_site_is_live() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET).path("/v1/sites/web/subdomain");
        then.status(200).json_body(status(Value::Null));
    });
    server.mock(|when, then| {
        when.method(PUT).path("/v1/sites/web/subdomain");
        then.status(409).json_body(json!({"type": "domain_already_exists", "message": "taken"}));
    });
    let mut out = Vec::new();
    let failure = apply_declared(&api(&server), &site("mi-tiendita"), false, &mut out).expect_err("refused");
    assert_eq!(failure.0, exit::RUNTIME);
    assert!(failure.1.contains("deployed at its default address"), "{}", failure.1);
}
