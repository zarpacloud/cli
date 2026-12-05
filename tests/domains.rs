//! `zarpa domains` against a mocked engine (shapes from the engine's
//! custom-domains contract).
use httpmock::prelude::*;
use httpmock::{Mock, MockServer};
use serde_json::{Value, json};
use std::path::PathBuf;
use zarpa_cli::commands::CliEnv;
use zarpa_cli::commands::domains::{self, DomainsAction, DomainsArgs, normalize_host};
use zarpa_cli::endpoint::Endpoint;
use zarpa_cli::envfile::ProjectFile;
use zarpa_cli::exit;
use zarpa_cli::http::Secret;
use zarpa_cli::locale::Locale;
use zarpa_cli::proof::Proofs;

struct World {
    _base: tempfile::TempDir,
    config: tempfile::TempDir,
    dir: PathBuf,
}

fn world(server: &MockServer) -> World {
    let base = tempfile::tempdir().unwrap();
    let config = tempfile::tempdir().unwrap();
    let dir = base.path().join("app");
    std::fs::create_dir(&dir).unwrap();
    ProjectFile { endpoint: server.base_url(), project_id: "shop".into(), org_id: "o".into(), pending: false }
        .write(&dir)
        .unwrap();
    Proofs::new(config.path()).record("shop", "o", &Endpoint::parse(&server.base_url()).unwrap(), &dir).unwrap();
    World { _base: base, config, dir }
}

impl World {
    fn args(&self, action: DomainsAction) -> DomainsArgs {
        DomainsArgs {
            action,
            dir: self.dir.clone(),
            project: None,
            endpoint: None,
            json: false,
            yes: false,
            interactive: false,
        }
    }

    fn run(&self, server: &MockServer, args: &DomainsArgs, stdin: &str) -> (i32, String, String) {
        let env = CliEnv {
            token: Ok(Secret::new(format!("zat_{}", "d1".repeat(24)))),
            token_endpoint: None,
            endpoint: Some(server.base_url()),
            config_dir: Some(self.config.path().to_path_buf()),
            locale: Locale::En,
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut input = std::io::Cursor::new(stdin.as_bytes().to_vec());
        let code = domains::run(args, env, &mut input, &mut out, &mut err);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }
}

/// Capabilities (with or without custom domains) and a session key with
/// the given scopes.
fn engine_with(server: &MockServer, with_domains: bool, scopes: &[&str]) {
    let mut caps = vec!["db", "auth", "storage", "sites"];
    if with_domains {
        caps.push("custom-domains");
    }
    let scopes: Vec<String> = scopes.iter().map(|s| (*s).to_string()).collect();
    server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/capabilities");
        then.status(200).json_body(json!({"version": "zarpa-0.1.0", "capabilities": caps}));
    });
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/projects/shop/session-key");
        then.status(201).json_body(json!({"keyId": "k", "secret": "zk_session", "scopes": scopes, "expiresAt": null}));
    });
}

fn engine(server: &MockServer) {
    engine_with(server, true, &["sites.read", "sites.write"]);
}

fn domain(host: &str, site: &str, status: &str, reason: &str, apex: bool) -> Value {
    let target = format!("{site}-k3j2ab.sites.zarpausercontent.com");
    let mut records =
        vec![json!({"type": "TXT", "name": format!("_zarpa-challenge.{host}"), "value": "zarpa-verify=9f8e"})];
    if apex {
        records.push(json!({"type": "A", "name": host, "value": "203.0.113.10"}));
        records.push(json!({"type": "AAAA", "name": host, "value": "2001:db8::10"}));
    } else {
        records.push(json!({"type": "CNAME", "name": host, "value": target}));
    }
    json!({
        "$id": format!("dom_{site}"), "$createdAt": "2026-12-04T10:00:00.000+00:00",
        "$updatedAt": "2026-12-04T10:00:00.000+00:00", "domain": host, "siteId": site, "apex": apex,
        "status": status, "reason": reason, "error": if reason.is_empty() { "" } else { "Engine sentence." },
        "target": target, "records": records,
        "verifiedAt": if status == "verified" { json!("2026-12-04T10:05:00.000+00:00") } else { Value::Null },
        "lastCheckAt": if status == "pending" && reason.is_empty() { Value::Null } else { json!("2026-12-04T10:05:00.000+00:00") },
        "url": format!("https://{host}")
    })
}

fn list_domains<'a>(server: &'a MockServer, items: Vec<Value>) -> Mock<'a> {
    server.mock(move |when, then| {
        when.method(GET).path("/v1/domains").header("x-appwrite-key", "zk_session");
        then.status(200).json_body(json!({"total": items.len(), "domains": items}));
    })
}

fn list_sites<'a>(server: &'a MockServer, ids: &[&str]) -> Mock<'a> {
    let sites: Vec<Value> = ids.iter().map(|id| json!({"$id": id, "name": id})).collect();
    server.mock(move |when, then| {
        when.method(GET).path("/v1/sites");
        then.status(200).json_body(json!({"total": sites.len(), "sites": sites}));
    })
}

fn add(host: &str, site: Option<&str>) -> DomainsAction {
    DomainsAction::Add { host: host.into(), site: site.map(str::to_string) }
}

#[test]
fn hosts_are_normalized_before_any_request() {
    assert_eq!(normalize_host("  App.MiTienda.com ").unwrap(), "app.mitienda.com");
    assert_eq!(normalize_host("https://app.mitienda.com/").unwrap(), "app.mitienda.com");
    assert_eq!(normalize_host("http://app.mitienda.com:8080/tienda?x=1").unwrap(), "app.mitienda.com");
    assert_eq!(normalize_host("app.mitienda.com/precios").unwrap(), "app.mitienda.com");
    assert_eq!(normalize_host("mitienda.com.").unwrap(), "mitienda.com");
    // International names travel in their ASCII form, as the engine stores them.
    assert_eq!(normalize_host("tienda-ñandú.ec").unwrap(), "xn--tienda-and-z9a5i.ec");
    for bad in ["", "  ", "localhost", "*.mitienda.com", "192.168.1.10", "https://[2001:db8::1]/", "ftp://x.com"] {
        assert!(normalize_host(bad).is_err(), "{bad:?} was accepted");
    }

    // A refused host never reaches the engine, and says how to fix it.
    let server = MockServer::start();
    let any = server.mock(|_, then| {
        then.status(500);
    });
    let w = world(&server);
    let mut args = w.args(add("https://10.0.0.1/", Some("blog")));
    let (code, out, err) = w.run(&server, &args, "");
    assert_eq!(code, exit::USAGE, "{out}\n{err}");
    assert!(err.contains("IP address") && err.contains("Fix: "), "{err}");
    args.json = true;
    let (code, out, _) = w.run(&server, &args, "");
    assert_eq!(code, exit::USAGE);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["error"]["type"], "domain_invalid");
    assert_eq!(v["error"]["fix"]["id"], "domain_check_name");
    any.assert_calls(0);
}

#[test]
fn list_prints_a_table_and_json_prints_the_engine_object() {
    let server = MockServer::start();
    engine(&server);
    let items = vec![
        domain("app.mitienda.com", "blog", "verified", "", false),
        domain("mitienda.com", "blog", "pending", "txt_missing", true),
    ];
    let all = list_domains(&server, items);
    let w = world(&server);
    let (code, out, err) = w.run(&server, &w.args(DomainsAction::List { site: None }), "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    all.assert_calls(1);
    let lines: Vec<&str> = out.lines().collect();
    assert!(lines[0].starts_with("DOMAIN") && lines[0].contains("LAST CHECK"), "{out}");
    assert!(lines[1].contains("app.mitienda.com") && lines[1].contains("verified"), "{out}");
    assert!(lines[1].contains("https://app.mitienda.com") && lines[1].contains("2026-12-04 10:05 UTC"), "{out}");
    assert!(lines[2].contains("pending") && lines[2].contains("TXT record not found yet"), "{out}");

    // --site filters on the engine; --json prints its answer as it came.
    let server = MockServer::start();
    engine(&server);
    let one = server.mock(|when, then| {
        when.method(GET).path("/v1/domains").query_param("siteId", "blog");
        then.status(200).json_body(json!({"total": 0, "domains": []}));
    });
    let w = world(&server);
    let mut args = w.args(DomainsAction::List { site: Some("blog".into()) });
    let (code, out, _) = w.run(&server, &args, "");
    assert_eq!(code, exit::OK);
    assert!(out.contains("no custom domains yet"), "{out}");
    args.json = true;
    let (code, out, _) = w.run(&server, &args, "");
    assert_eq!(code, exit::OK);
    assert_eq!(serde_json::from_str::<Value>(out.trim()).unwrap(), json!({"total": 0, "domains": []}));
    one.assert_calls(2);
}

#[test]
fn add_with_site_prints_the_records_and_the_next_step() {
    let server = MockServer::start();
    engine(&server);
    let create = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/sites/blog/domains")
            .header("x-appwrite-project", "shop")
            .header("x-appwrite-key", "zk_session")
            .json_body(json!({"domain": "app.mitienda.com"}));
        then.status(201).json_body(domain("app.mitienda.com", "blog", "pending", "", false));
    });
    let w = world(&server);
    // A pasted address in capitals is the same host.
    let mut args = w.args(add("HTTPS://App.MiTienda.com/", Some("blog")));
    let (code, out, err) = w.run(&server, &args, "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("app.mitienda.com is connected to site blog"), "{out}");
    assert!(out.contains("_zarpa-challenge.app.mitienda.com") && out.contains("zarpa-verify=9f8e"), "{out}");
    assert!(out.contains("CNAME") && out.contains("blog-k3j2ab.sites.zarpausercontent.com"), "{out}");
    assert!(out.contains("This is a subdomain"), "{out}");
    assert!(out.contains("Next: zarpa domains verify app.mitienda.com"), "{out}");
    args.json = true;
    let (code, out, _) = w.run(&server, &args, "");
    assert_eq!(code, exit::OK);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["domain"], "app.mitienda.com");
    assert_eq!(v["records"].as_array().unwrap().len(), 2);
    create.assert_calls(2);

    // A root domain is told about A/AAAA records.
    let server = MockServer::start();
    engine(&server);
    server.mock(|when, then| {
        when.method(POST).path("/v1/sites/blog/domains");
        then.status(201).json_body(domain("mitienda.com", "blog", "pending", "", true));
    });
    let w = world(&server);
    let (code, out, _) = w.run(&server, &w.args(add("mitienda.com", Some("blog"))), "");
    assert_eq!(code, exit::OK);
    assert!(out.contains("This is a root domain") && out.contains("A/AAAA"), "{out}");
    assert!(out.contains("203.0.113.10") && out.contains("2001:db8::10"), "{out}");

    // A server that publishes no addresses asks a root domain for an ALIAS.
    let server = MockServer::start();
    engine(&server);
    let mut d = domain("otra.com", "blog", "pending", "", true);
    d["records"][1] = json!({"type": "ALIAS", "name": "otra.com", "value": "blog-k3j2ab.sites.zarpausercontent.com"});
    d["records"].as_array_mut().unwrap().truncate(2);
    server.mock(move |when, then| {
        when.method(POST).path("/v1/sites/blog/domains");
        then.status(201).json_body(d.clone());
    });
    let w = world(&server);
    let (code, out, _) = w.run(&server, &w.args(add("otra.com", Some("blog"))), "");
    assert_eq!(code, exit::OK);
    assert!(out.contains("This is a root domain") && out.contains("ALIAS, ANAME or flattened CNAME"), "{out}");
    assert!(out.contains("ALIAS") && !out.contains("A/AAAA"), "{out}");
}

#[test]
fn add_without_site_uses_the_only_site_or_asks_for_one() {
    // One site: it is the one.
    let server = MockServer::start();
    engine(&server);
    let sites = list_sites(&server, &["blog"]);
    let create = server.mock(|when, then| {
        when.method(POST).path("/v1/sites/blog/domains").json_body(json!({"domain": "app.mitienda.com"}));
        then.status(201).json_body(domain("app.mitienda.com", "blog", "pending", "", false));
    });
    let w = world(&server);
    let (code, out, err) = w.run(&server, &w.args(add("app.mitienda.com", None)), "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    sites.assert_calls(1);
    create.assert_calls(1);

    // No site: nothing is created, and the fix says to publish one.
    let server = MockServer::start();
    engine(&server);
    list_sites(&server, &[]);
    let create = server.mock(|when, then| {
        when.method(POST).path_includes("/domains");
        then.status(201);
    });
    let w = world(&server);
    let (code, out, err) = w.run(&server, &w.args(add("app.mitienda.com", None)), "");
    assert_eq!(code, exit::USAGE, "{out}\n{err}");
    assert!(err.contains("has no site yet") && err.contains("zarpa deploy --site"), "{err}");
    create.assert_calls(0);

    // Several sites: every id is named, and --site is the fix.
    let server = MockServer::start();
    engine(&server);
    list_sites(&server, &["blog", "shop-front"]);
    let create = server.mock(|when, then| {
        when.method(POST).path_includes("/domains");
        then.status(201);
    });
    let w = world(&server);
    let mut args = w.args(add("app.mitienda.com", None));
    let (code, _, err) = w.run(&server, &args, "");
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("2 sites (blog, shop-front)") && err.contains("--site"), "{err}");
    args.json = true;
    let (code, out, _) = w.run(&server, &args, "");
    assert_eq!(code, exit::USAGE);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["error"]["type"], "choose_site");
    assert_eq!(v["error"]["fix"]["id"], "choose_site");
    assert_eq!(v["error"]["fix"]["command"], "zarpa domains add app.mitienda.com --site blog");
    create.assert_calls(0);
}

#[test]
fn verify_exits_zero_only_once_verified() {
    let server = MockServer::start();
    engine(&server);
    list_domains(&server, vec![domain("app.mitienda.com", "blog", "pending", "", false)]);
    let check = server.mock(|when, then| {
        when.method(PATCH).path("/v1/sites/blog/domains/app.mitienda.com/verification");
        then.status(200).json_body(domain("app.mitienda.com", "blog", "verified", "", false));
    });
    let w = world(&server);
    let verify = DomainsAction::Verify { host: "https://app.mitienda.com".into(), site: None };
    let (code, out, err) = w.run(&server, &w.args(verify.clone()), "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("app.mitienda.com is verified") && out.contains("serves site blog"), "{out}");
    check.assert_calls(1);

    // Still missing the TXT record: what is missing, the records, exit 1.
    let server = MockServer::start();
    engine(&server);
    list_domains(&server, vec![domain("app.mitienda.com", "blog", "pending", "", false)]);
    server.mock(|when, then| {
        when.method(PATCH).path("/v1/sites/blog/domains/app.mitienda.com/verification");
        then.status(200).json_body(domain("app.mitienda.com", "blog", "pending", "txt_missing", false));
    });
    let w = world(&server);
    let mut args = w.args(verify.clone());
    let (code, out, _) = w.run(&server, &args, "");
    assert_eq!(code, exit::RUNTIME, "{out}");
    assert!(out.contains("is pending: the TXT record _zarpa-challenge.app.mitienda.com is not visible yet"), "{out}");
    assert!(out.contains("Records the domain needs") && out.contains("zarpa-verify=9f8e"), "{out}");
    assert!(out.contains("Zarpa keeps checking"), "{out}");
    // --json prints the object; the exit code still says it is not served.
    args.json = true;
    let (code, out, _) = w.run(&server, &args, "");
    assert_eq!(code, exit::RUNTIME);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!((v["status"].as_str(), v["reason"].as_str()), (Some("pending"), Some("txt_missing")));

    // Taken by another project: no records to create, exit 1.
    let server = MockServer::start();
    engine(&server);
    list_domains(&server, vec![domain("app.mitienda.com", "blog", "failed", "taken", false)]);
    server.mock(|when, then| {
        when.method(PATCH).path("/v1/sites/blog/domains/app.mitienda.com/verification");
        then.status(200).json_body(domain("app.mitienda.com", "blog", "failed", "taken", false));
    });
    let w = world(&server);
    let (code, out, _) = w.run(&server, &w.args(verify), "");
    assert_eq!(code, exit::RUNTIME);
    assert!(out.contains("is failed: another Zarpa account has this domain connected"), "{out}");
    // Proving it with this claim's own TXT is the way to take it over.
    assert!(out.contains("Records the domain needs") && out.contains("zarpa-verify=9f8e"), "{out}");

    // Moved to another account that proved ownership: told so, exit 1.
    let server = MockServer::start();
    engine(&server);
    list_domains(&server, vec![domain("app.mitienda.com", "blog", "failed", "claimed", false)]);
    server.mock(|when, then| {
        when.method(PATCH).path("/v1/sites/blog/domains/app.mitienda.com/verification");
        then.status(200).json_body(domain("app.mitienda.com", "blog", "failed", "claimed", false));
    });
    let w = world(&server);
    let verify = DomainsAction::Verify { host: "app.mitienda.com".into(), site: None };
    let (code, out, _) = w.run(&server, &w.args(verify), "");
    assert_eq!(code, exit::RUNTIME);
    assert!(out.contains("proved with its own TXT record that the domain is theirs"), "{out}");

    // A claim older than the current connection: told to add it again.
    let server = MockServer::start();
    engine(&server);
    list_domains(&server, vec![domain("app.mitienda.com", "blog", "failed", "claim_outdated", false)]);
    server.mock(|when, then| {
        when.method(PATCH).path("/v1/sites/blog/domains/app.mitienda.com/verification");
        then.status(200).json_body(domain("app.mitienda.com", "blog", "failed", "claim_outdated", false));
    });
    let w = world(&server);
    let verify = DomainsAction::Verify { host: "app.mitienda.com".into(), site: None };
    let (code, out, _) = w.run(&server, &w.args(verify), "");
    assert_eq!(code, exit::RUNTIME);
    assert!(out.contains("add it again to get a new TXT value"), "{out}");
}

#[test]
fn verify_or_remove_of_an_unknown_domain_says_so() {
    let server = MockServer::start();
    engine(&server);
    list_domains(&server, vec![domain("app.mitienda.com", "blog", "pending", "", false)]);
    let w = world(&server);
    let (code, _, err) = w.run(&server, &w.args(DomainsAction::Verify { host: "otro.com".into(), site: None }), "");
    assert_eq!(code, exit::RUNTIME);
    assert!(err.contains("otro.com is not connected to this project") && err.contains("zarpa domains list"), "{err}");
}

#[test]
fn remove_deletes_or_waits_for_approval() {
    // A pending domain is removed without asking.
    let server = MockServer::start();
    engine(&server);
    list_domains(&server, vec![domain("app.mitienda.com", "blog", "pending", "", false)]);
    let del = server.mock(|when, then| {
        when.method(DELETE).path("/v1/sites/blog/domains/app.mitienda.com");
        then.status(204);
    });
    let w = world(&server);
    let remove = DomainsAction::Remove { host: "app.mitienda.com".into(), site: None };
    let (code, out, err) = w.run(&server, &w.args(remove.clone()), "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(out.contains("app.mitienda.com removed from site blog"), "{out}");
    del.assert_calls(1);

    // A live one needs --yes when nobody can answer.
    let server = MockServer::start();
    engine(&server);
    list_domains(&server, vec![domain("app.mitienda.com", "blog", "verified", "", false)]);
    let del = server.mock(|when, then| {
        when.method(DELETE).path("/v1/sites/blog/domains/app.mitienda.com");
        then.status(202).json_body(json!({"message": "waits", "code": 202, "type": "approval_required",
                                          "version": "x", "approvalId": "apr_1"}));
    });
    let w = world(&server);
    let mut args = w.args(remove.clone());
    let (code, _, err) = w.run(&server, &args, "");
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("is live") && err.contains("--yes"), "{err}");
    del.assert_calls(0);

    // Answering no on a terminal removes nothing.
    args.interactive = true;
    let (code, out, _) = w.run(&server, &args, "n\n");
    assert_eq!(code, exit::OK);
    assert!(out.contains("nothing removed"), "{out}");
    del.assert_calls(0);

    // With --yes and an agent's token: an owner or admin approves it.
    args.interactive = false;
    args.yes = true;
    let (code, out, _) = w.run(&server, &args, "");
    assert_eq!(code, exit::OK, "{out}");
    assert!(out.contains("waits for an owner or admin to approve it in the console (approval apr_1)"), "{out}");
    args.json = true;
    let (code, out, _) = w.run(&server, &args, "");
    assert_eq!(code, exit::OK);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v, json!({"deleted": false, "domain": "app.mitienda.com", "siteId": "blog", "approvalId": "apr_1"}));
    del.assert_calls(2);
}

#[test]
fn the_plan_limit_is_explained_with_its_numbers_and_fix() {
    let server = MockServer::start();
    engine(&server);
    server.mock(|when, then| {
        when.method(POST).path("/v1/sites/blog/domains");
        then.status(403).json_body(json!({
            "message": "Your plan allows 1 custom domains per project.", "code": 403,
            "type": "project_limit_exceeded", "version": "x",
            "limit": {"key": "custom_domains", "scope": "project", "unit": "count", "used": 1, "cap": 1, "reason": "plan"},
            "fix": {"id": "limit_exceeded", "kind": "upgrade_plan", "summary": "Upgrade the plan or free room."}
        }));
    });
    let w = world(&server);
    let mut args = w.args(add("app.mitienda.com", Some("blog")));
    let (code, _, err) = w.run(&server, &args, "");
    assert_eq!(code, exit::RUNTIME);
    assert!(err.contains("uses 1 of the 1 custom domains its plan includes"), "{err}");
    assert!(err.contains("zarpa domains remove") && err.contains("Fix: Upgrade the plan or free room."), "{err}");
    args.json = true;
    let (code, out, _) = w.run(&server, &args, "");
    assert_eq!(code, exit::RUNTIME);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["error"]["type"], "project_limit_exceeded");
    assert_eq!(v["error"]["limit"]["cap"], 1);
    assert_eq!(v["error"]["fix"]["id"], "limit_exceeded");
}

#[test]
fn domain_errors_are_explained() {
    let cases = [
        (400, "domain_invalid", exit::USAGE, "cannot be connected"),
        (409, "domain_already_exists", exit::RUNTIME, "is already in this project"),
        (404, "domain_not_found", exit::RUNTIME, "is not connected to this project"),
        (403, "general_service_disabled", exit::MISSING_CAPABILITIES, "does not offer custom domains"),
    ];
    for (status, kind, code_want, says) in cases {
        let server = MockServer::start();
        engine(&server);
        server.mock(|when, then| {
            when.method(POST).path("/v1/sites/blog/domains");
            then.status(status).json_body(json!({"message": "No.", "code": status, "type": kind, "version": "x"}));
        });
        let w = world(&server);
        let (code, _, err) = w.run(&server, &w.args(add("app.mitienda.com", Some("blog"))), "");
        assert_eq!(code, code_want, "{kind}: {err}");
        assert!(err.contains(says), "{kind}: {err}");
    }
}

#[test]
fn engines_without_custom_domains_or_tokens_without_write_stop_early() {
    let server = MockServer::start();
    engine_with(&server, false, &["sites.read", "sites.write"]);
    let any = server.mock(|when, then| {
        when.path_includes("domains");
        then.status(500);
    });
    let w = world(&server);
    let (code, _, err) = w.run(&server, &w.args(DomainsAction::List { site: None }), "");
    assert_eq!(code, exit::MISSING_CAPABILITIES, "{err}");
    assert!(err.contains("does not offer custom domains"), "{err}");
    any.assert_calls(0);

    let server = MockServer::start();
    engine_with(&server, true, &["sites.read"]);
    let any = server.mock(|when, then| {
        when.path_includes("domains");
        then.status(500);
    });
    let w = world(&server);
    let (code, _, err) = w.run(&server, &w.args(add("app.mitienda.com", Some("blog"))), "");
    assert_eq!(code, exit::USAGE, "{err}");
    assert!(err.contains("sites.write"), "{err}");
    any.assert_calls(0);
}

#[test]
fn domains_that_stopped_pointing_are_explained() {
    // Verified, but a re-check found it pointing elsewhere: exit 0, a warning.
    let server = MockServer::start();
    engine(&server);
    let mut drifting = domain("app.mitienda.com", "blog", "verified", "target_mismatch", false);
    drifting["failures"] = json!(1);
    list_domains(&server, vec![drifting.clone()]);
    server.mock(move |when, then| {
        when.method(PATCH).path("/v1/sites/blog/domains/app.mitienda.com/verification");
        then.status(200).json_body(drifting.clone());
    });
    let w = world(&server);
    let verify = DomainsAction::Verify { host: "app.mitienda.com".into(), site: None };
    let (code, out, _) = w.run(&server, &w.args(verify.clone()), "");
    assert_eq!(code, exit::OK, "{out}");
    assert!(out.contains("is verified but the domain points somewhere else"), "{out}");
    assert!(out.contains("TXT record is not needed any more"), "{out}");
    let (_, out, _) = w.run(&server, &w.args(DomainsAction::List { site: None }), "");
    assert!(out.contains("stopped pointing to the site"), "{out}");

    // Disconnected for it: exit 1, comes back by itself.
    let server = MockServer::start();
    engine(&server);
    let mut dropped = domain("app.mitienda.com", "blog", "failed", "target_missing", false);
    dropped["failures"] = json!(3);
    dropped["droppedAt"] = json!("2026-12-04T11:00:00.000+00:00");
    list_domains(&server, vec![dropped.clone()]);
    server.mock(move |when, then| {
        when.method(PATCH).path("/v1/sites/blog/domains/app.mitienda.com/verification");
        then.status(200).json_body(dropped.clone());
    });
    let w = world(&server);
    let (code, out, _) = w.run(&server, &w.args(verify), "");
    assert_eq!(code, exit::RUNTIME, "{out}");
    assert!(out.contains("comes back by itself once it points back"), "{out}");
    let (_, out, _) = w.run(&server, &w.args(DomainsAction::List { site: None }), "");
    assert!(out.contains("disconnected"), "{out}");
}
