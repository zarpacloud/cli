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
    let target = format!("{site}-k3j2ab.sites.onzarpa.com");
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
    DomainsAction::Add {
        hosts: vec![host.into()],
        file: None,
        site: site.map(str::to_string),
        strict: false,
        target: false,
    }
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
    for bad in
        ["", "  ", "localhost", "192.168.1.10", "https://[2001:db8::1]/", "ftp://x.com", "a.*.com", "*.com", "**.x.com"]
    {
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
    let (code, out, err) = w.run(&server, &w.args(DomainsAction::list_all()), "");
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
    let mut args =
        w.args(DomainsAction::List { site: Some("blog".into()), status: None, search: None, wildcard: false });
    let (code, out, _) = w.run(&server, &args, "");
    assert_eq!(code, exit::OK);
    assert!(out.contains("no custom domains yet"), "{out}");
    args.json = true;
    let (code, out, _) = w.run(&server, &args, "");
    assert_eq!(code, exit::OK);
    assert_eq!(
        serde_json::from_str::<Value>(out.trim()).unwrap(),
        json!({"total": 0, "domains": [], "nextCursor": null})
    );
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
    assert!(out.contains("CNAME") && out.contains("blog-k3j2ab.sites.onzarpa.com"), "{out}");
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
    d["records"][1] = json!({"type": "ALIAS", "name": "otra.com", "value": "blog-k3j2ab.sites.onzarpa.com"});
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
    assert!(out.contains("proof record (TXT, or a CNAME to its own target)"), "{out}");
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
    assert!(out.contains("proved with its own record (TXT or CNAME) that the domain is theirs"), "{out}");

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
    let (code, _, err) = w.run(&server, &w.args(DomainsAction::list_all()), "");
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
    // Clients review M3: the refusal names the scope the engine asks for.
    assert!(err.contains("lack domains.write"), "{err}");
    any.assert_calls(0);
}

/// Clients review M3: a key with domains.write alone (no sites.*) may
/// change domains; the engine's 401 is explained with the domains fix.
#[test]
fn domains_write_alone_is_enough_to_connect() {
    let server = MockServer::start();
    engine_with(&server, true, &["domains.read", "domains.write"]);
    let added = server.mock(|when, then| {
        when.method(POST).path("/v1/sites/blog/domains");
        then.status(201).json_body(domain("app.mitienda.com", "blog", "pending", "", false));
    });
    let w = world(&server);
    let (code, out, err) = w.run(&server, &w.args(add("app.mitienda.com", Some("blog"))), "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    added.assert_calls(1);

    let server = MockServer::start();
    engine_with(&server, true, &["domains.write"]);
    server.mock(|when, then| {
        when.method(POST).path("/v1/sites/blog/domains");
        then.status(401).json_body(
            json!({"message": "The key lacks domains.write.", "code": 401, "type": "general_unauthorized_scope", "version": "x"}),
        );
    });
    let w = world(&server);
    let (code, _, err) = w.run(&server, &w.args(add("app.mitienda.com", Some("blog"))), "");
    assert_eq!(code, exit::USAGE, "{err}");
    assert!(err.contains("changing custom domains needs domains.write"), "{err}");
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
    let (_, out, _) = w.run(&server, &w.args(DomainsAction::list_all()), "");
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
    let (_, out, _) = w.run(&server, &w.args(DomainsAction::list_all()), "");
    assert!(out.contains("disconnected"), "{out}");
}

/// The engine's answer to a bulk add where every name was created.
fn bulk_created(hosts: &[String]) -> Value {
    let results: Vec<Value> = hosts
        .iter()
        .map(|h| json!({"domain": h, "result": "created", "data": domain(h, "blog", "pending", "", false), "error": null}))
        .collect();
    json!({"total": hosts.len(), "created": hosts.len(), "results": results})
}

#[test]
fn add_file_posts_bulk_in_chunks_of_100() {
    let server = MockServer::start();
    engine(&server);
    let hosts: Vec<String> = (0..230).map(|i| format!("s{i:03}.tiendas.com")).collect();
    // Three batches: 100, 100 and 30 names, each told apart by its first name.
    let mocks: Vec<Mock> = [(0usize, 100usize), (100, 200), (200, 230)]
        .into_iter()
        .map(|(a, b)| {
            let first = format!("\"{}\"", hosts[a]);
            let chunk = hosts[a..b].to_vec();
            let body = bulk_created(&chunk);
            server.mock(move |when, then| {
                when.method(POST)
                    .path("/v1/sites/blog/domains/bulk")
                    .header("x-appwrite-key", "zk_session")
                    .body_includes(first);
                then.status(200).json_body(body);
            })
        })
        .collect();
    let w = world(&server);
    // Comments, blank lines and spaces around names are skipped.
    let mut text = String::from("# Merti stores\n\n");
    for (i, h) in hosts.iter().enumerate() {
        text.push_str(&format!("  {}{}\n", h.to_uppercase(), if i % 50 == 0 { "   # old store" } else { "" }));
    }
    let file = w.dir.join("dominios.txt");
    std::fs::write(&file, text).unwrap();
    let action = DomainsAction::Add {
        hosts: vec![],
        file: Some(file.clone()),
        site: Some("blog".into()),
        strict: false,
        target: false,
    };
    let (code, out, err) = w.run(&server, &w.args(action.clone()), "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    for m in &mocks {
        m.assert_calls(1);
    }
    // One line per name, in the order given, plus the header and the summary.
    let lines: Vec<&str> = out.lines().collect();
    assert!(lines[0].starts_with("DOMAIN") && lines[0].contains("RESULT"), "{out}");
    assert!(lines[1].starts_with("s000.tiendas.com") && lines[1].contains("created"), "{out}");
    assert!(lines[1].contains("CNAME s000.tiendas.com -> blog-k3j2ab.sites.onzarpa.com"), "{out}");
    assert!(lines[230].starts_with("s229.tiendas.com"), "{out}");
    assert!(out.contains("230 connected, 0 already there, 0 not connected"), "{out}");
    assert!(out.contains("zarpa domains list --status pending"), "{out}");

    // Every batch carries only names (strings) when no flag is set, at most 100.
    let server = MockServer::start();
    engine(&server);
    let ten: Vec<String> = (0..10).map(|i| format!("t{i}.tiendas.com")).collect();
    let flagged = server.mock(|when, then| {
        when.method(POST).path("/v1/sites/blog/domains/bulk").json_body(json!({"domains": [
            {"domain": "a.tiendas.com", "strict": true}, {"domain": "b.tiendas.com", "strict": true}
        ]}));
        then.status(200).json_body(bulk_created(&["a.tiendas.com".into(), "b.tiendas.com".into()]));
    });
    let plain = server.mock(move |when, then| {
        when.method(POST).path("/v1/sites/blog/domains/bulk").json_body(json!({"domains": ten.clone()}));
        then.status(200).json_body(bulk_created(&ten));
    });
    let w = world(&server);
    let names: Vec<String> = (0..10).map(|i| format!("t{i}.tiendas.com")).collect();
    let action =
        DomainsAction::Add { hosts: names, file: None, site: Some("blog".into()), strict: false, target: false };
    let (code, out, _) = w.run(&server, &w.args(action), "");
    assert_eq!(code, exit::OK, "{out}");
    plain.assert_calls(1);
    let action = DomainsAction::Add {
        hosts: vec!["a.tiendas.com".into(), "b.tiendas.com".into()],
        file: None,
        site: Some("blog".into()),
        strict: true,
        target: false,
    };
    let (code, out, _) = w.run(&server, &w.args(action), "");
    assert_eq!(code, exit::OK, "{out}");
    flagged.assert_calls(1);

    // A file with no names is a usage error, before any request.
    let empty = w.dir.join("vacio.txt");
    std::fs::write(&empty, "# nothing yet\n\n").unwrap();
    let action = DomainsAction::Add {
        hosts: vec![],
        file: Some(empty),
        site: Some("blog".into()),
        strict: false,
        target: false,
    };
    let (code, _, err) = w.run(&server, &w.args(action), "");
    assert_eq!(code, exit::USAGE, "{err}");
    assert!(err.contains("no domain names"), "{err}");
}

#[test]
fn add_prints_one_line_per_result_and_exits_1_on_failure() {
    let server = MockServer::start();
    engine(&server);
    let ok = domain("a.tiendas.com", "blog", "pending", "", false);
    let bulk = server.mock(move |when, then| {
        // The name refused here never reaches the engine.
        when.method(POST).path("/v1/sites/blog/domains/bulk").json_body(json!({"domains": [
            "a.tiendas.com", "b.tiendas.com", "c.tiendas.com", "d.tiendas.com"
        ]}));
        then.status(200).json_body(json!({"total": 4, "created": 1, "results": [
            {"domain": "a.tiendas.com", "result": "created", "data": ok, "error": null},
            {"domain": "b.tiendas.com", "result": "exists", "data": null,
             "error": {"type": "domain_already_exists", "message": "Already connected."}},
            {"domain": "c.tiendas.com", "result": "limit", "data": null,
             "error": {"type": "project_limit_exceeded", "message": "Your plan allows 1 custom domains per project."}},
            {"domain": "d.tiendas.com", "result": "error", "data": null,
             "error": {"type": "general_rate_limit_exceeded", "message": "Too many domains added this hour."}}
        ]}));
    });
    let w = world(&server);
    let hosts = ["a.tiendas.com", "https://10.0.0.1/", "b.tiendas.com", "c.tiendas.com", "d.tiendas.com"];
    let action = DomainsAction::Add {
        hosts: hosts.iter().map(|h| h.to_string()).collect(),
        file: None,
        site: Some("blog".into()),
        strict: false,
        target: false,
    };
    let mut args = w.args(action);
    let (code, out, err) = w.run(&server, &args, "");
    assert_eq!(code, exit::RUNTIME, "{out}\n{err}");
    let lines: Vec<&str> = out.lines().collect();
    assert!(lines[1].starts_with("a.tiendas.com") && lines[1].contains("created"), "{out}");
    assert!(
        lines[2].starts_with("https://10.0.0.1/") && lines[2].contains("invalid") && lines[2].contains("IP address"),
        "{out}"
    );
    assert!(
        lines[3].starts_with("b.tiendas.com")
            && lines[3].contains("exists")
            && lines[3].contains("already in this project"),
        "{out}"
    );
    assert!(lines[4].contains("limit") && lines[4].contains("Your plan allows 1"), "{out}");
    assert!(lines[5].contains("error") && lines[5].contains("Too many domains"), "{out}");
    assert!(out.contains("1 connected, 1 already there, 3 not connected"), "{out}");

    // --json: every result in order, the same exit code.
    args.json = true;
    let (code, out, _) = w.run(&server, &args, "");
    assert_eq!(code, exit::RUNTIME);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!((v["total"].as_u64(), v["created"].as_u64()), (Some(5), Some(1)));
    let kinds: Vec<&str> = v["results"].as_array().unwrap().iter().map(|r| r["result"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["created", "invalid", "exists", "limit", "error"]);
    assert_eq!(v["results"][1]["error"]["type"], "domain_invalid");
    bulk.assert_calls(2);

    // Created and already there only: exit 0 (running the same file twice is fine).
    let server = MockServer::start();
    engine(&server);
    server.mock(|when, then| {
        when.method(POST).path("/v1/sites/blog/domains/bulk");
        then.status(200).json_body(json!({"total": 2, "created": 0, "results": [
            {"domain": "a.tiendas.com", "result": "exists", "data": null, "error": {"type": "domain_already_exists", "message": "x"}},
            {"domain": "b.tiendas.com", "result": "exists", "data": null, "error": {"type": "domain_already_exists", "message": "x"}}
        ]}));
    });
    let w = world(&server);
    let action = DomainsAction::Add {
        hosts: vec!["a.tiendas.com".into(), "b.tiendas.com".into()],
        file: None,
        site: Some("blog".into()),
        strict: false,
        target: false,
    };
    let (code, out, _) = w.run(&server, &w.args(action.clone()), "");
    assert_eq!(code, exit::OK, "{out}");

    // A first batch the engine refuses as a whole is the error, with its fix.
    let server = MockServer::start();
    engine(&server);
    server.mock(|when, then| {
        when.method(POST).path("/v1/sites/blog/domains/bulk");
        then.status(404)
            .json_body(json!({"message": "No site.", "code": 404, "type": "site_not_found", "version": "x"}));
    });
    let w = world(&server);
    let (code, _, err) = w.run(&server, &w.args(action), "");
    assert_eq!(code, exit::RUNTIME, "{err}");
    assert!(err.contains("that site does not exist in this project"), "{err}");
}

#[test]
fn add_of_several_names_without_site_names_them_in_the_fix() {
    let server = MockServer::start();
    engine(&server);
    list_sites(&server, &["blog", "shop-front"]);
    let w = world(&server);
    let file = w.dir.join("mis dominios.txt");
    std::fs::write(&file, "a.tiendas.com\n").unwrap();
    let mut args = w.args(DomainsAction::Add {
        hosts: vec![],
        file: Some(file.clone()),
        site: None,
        strict: false,
        target: false,
    });
    args.json = true;
    let (code, out, _) = w.run(&server, &args, "");
    assert_eq!(code, exit::USAGE);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    // The path is quoted so the command works when pasted.
    assert_eq!(v["error"]["fix"]["command"], format!("zarpa domains add --file '{}' --site blog", file.display()));

    // A file far too big for a list of names is refused before any request.
    let big = w.dir.join("big.txt");
    std::fs::File::create(&big).unwrap().set_len(11 << 20).unwrap();
    let args = w.args(DomainsAction::Add {
        hosts: vec![],
        file: Some(big),
        site: Some("blog".into()),
        strict: false,
        target: false,
    });
    let (code, _, err) = w.run(&server, &args, "");
    assert_eq!(code, exit::USAGE, "{err}");
    assert!(err.contains("over 10 MB"), "{err}");
}

#[test]
fn single_add_sends_strict_and_target_flags() {
    let server = MockServer::start();
    engine(&server);
    let create = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/sites/blog/domains")
            .json_body(json!({"domain": "sites.merti.app", "strict": true, "isTarget": true}));
        then.status(201).json_body(domain("sites.merti.app", "blog", "pending", "", false));
    });
    let w = world(&server);
    let action = DomainsAction::Add {
        hosts: vec!["sites.merti.app".into()],
        file: None,
        site: Some("blog".into()),
        strict: true,
        target: true,
    };
    let (code, out, err) = w.run(&server, &w.args(action), "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    create.assert_calls(1);
}

#[test]
fn list_walks_pages_and_filters() {
    let server = MockServer::start();
    engine(&server);
    let first: Vec<Value> =
        (0..2).map(|i| domain(&format!("p{i}.tiendas.com"), "blog", "pending", "", false)).collect();
    let second = vec![domain("p2.tiendas.com", "blog", "pending", "", false)];
    let page1 = server.mock(move |when, then| {
        when.method(GET)
            .path("/v1/domains")
            .query_param("status", "pending")
            .query_param("search", "tiendas")
            .query_param("wildcard", "true")
            .query_param("siteId", "blog")
            .query_param("limit", "500")
            .query_param_missing("cursor");
        then.status(200).json_body(json!({"total": 3, "domains": first, "nextCursor": "dom_p1"}));
    });
    let page2 = server.mock(move |when, then| {
        when.method(GET).path("/v1/domains").query_param("status", "pending").query_param("cursor", "dom_p1");
        then.status(200).json_body(json!({"total": 3, "domains": second, "nextCursor": null}));
    });
    let w = world(&server);
    let action = DomainsAction::List {
        site: Some("blog".into()),
        status: Some("pending".into()),
        search: Some("tiendas".into()),
        wildcard: true,
    };
    let mut args = w.args(action);
    let (code, out, err) = w.run(&server, &args, "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    page1.assert_calls(1);
    page2.assert_calls(1);
    for h in ["p0.tiendas.com", "p1.tiendas.com", "p2.tiendas.com"] {
        assert!(out.contains(h), "{out}");
    }
    assert!(out.contains("3 domains"), "{out}");
    args.json = true;
    let (code, out, _) = w.run(&server, &args, "");
    assert_eq!(code, exit::OK);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["total"], 3);
    assert_eq!(v["domains"].as_array().unwrap().len(), 3);
    assert_eq!(v["nextCursor"], Value::Null);

    // A filter that matches nothing says so.
    let server = MockServer::start();
    engine(&server);
    server.mock(|when, then| {
        when.method(GET).path("/v1/domains");
        then.status(200).json_body(json!({"total": 0, "domains": [], "nextCursor": null}));
    });
    let w = world(&server);
    let action = DomainsAction::List { site: None, status: Some("failed".into()), search: None, wildcard: false };
    let (code, out, _) = w.run(&server, &w.args(action), "");
    assert_eq!(code, exit::OK);
    assert!(out.contains("no domains match"), "{out}");
}

/// Clients review M2: verify and remove find a domain by the engine's
/// exact `domain=` filter (one page, any length up to 253), never `search`
/// (100 characters at most, and it matches longer names too).
#[test]
fn verify_and_remove_find_the_domain_by_its_exact_name() {
    let server = MockServer::start();
    engine(&server);
    let long = format!("{}.{}.shop.com", "a".repeat(63), "b".repeat(63));
    let exact = vec![domain(&long, "front", "pending", "", false)];
    let lookup = {
        let long = long.clone();
        server.mock(move |when, then| {
            when.method(GET).path("/v1/domains").query_param("domain", &long).query_param_missing("search");
            then.status(200).json_body(json!({"total": 1, "domains": exact, "nextCursor": null}));
        })
    };
    let check = {
        let path = format!("/v1/sites/front/domains/{long}/verification");
        let body = domain(&long, "front", "verified", "", false);
        server.mock(move |when, then| {
            when.method(PATCH).path(path);
            then.status(200).json_body(body);
        })
    };
    let gone = {
        let path = format!("/v1/sites/front/domains/{long}");
        server.mock(move |when, then| {
            when.method(DELETE).path(path);
            then.status(204);
        })
    };
    let w = world(&server);
    let (code, out, err) = w.run(&server, &w.args(DomainsAction::Verify { host: long.clone(), site: None }), "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    check.assert_calls(1);
    let (code, out, err) = w.run(&server, &w.args(DomainsAction::Remove { host: long.clone(), site: None }), "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    gone.assert_calls(1);
    lookup.assert_calls(2);
    // Not connected: the exact filter finds nothing, nothing is changed.
    let none = MockServer::start();
    engine(&none);
    none.mock(|when, then| {
        when.method(GET).path("/v1/domains").query_param("domain", "nope.shop.com");
        then.status(200).json_body(json!({"total": 0, "domains": [], "nextCursor": null}));
    });
    let w = world(&none);
    let (code, _, err) = w.run(&none, &w.args(DomainsAction::Verify { host: "nope.shop.com".into(), site: None }), "");
    assert_ne!(code, exit::OK, "{err}");
}

#[test]
fn events_prints_from_cursor() {
    let server = MockServer::start();
    // Reading events needs only sites.read.
    engine_with(&server, true, &["sites.read"]);
    let ev = |id: &str, kind: &str, host: &str, status: &str, reason: &str| {
        let mut d = domain(host, "blog", status, reason, false);
        d.as_object_mut().unwrap().remove("records");
        json!({"$id": id, "type": format!("domain.{kind}"), "at": "2026-12-07T10:00:00.000+00:00", "reason": reason, "domain": d})
    };
    let p1 = vec![
        ev("41", "created", "a.tiendas.com", "pending", ""),
        ev("42", "verified", "a.tiendas.com", "verified", ""),
    ];
    let p2 = vec![ev("43", "failing", "b.tiendas.com", "verified", "target_mismatch")];
    let first = server.mock(move |when, then| {
        when.method(GET).path("/v1/domains/events").query_param("after", "40").query_param("limit", "200");
        then.status(200).json_body(json!({"events": p1, "nextAfter": "42"}));
    });
    let second = server.mock(move |when, then| {
        when.method(GET).path("/v1/domains/events").query_param("after", "42");
        then.status(200).json_body(json!({"events": p2, "nextAfter": null}));
    });
    let w = world(&server);
    let mut args = w.args(DomainsAction::Events { after: Some("40".into()) });
    let (code, out, err) = w.run(&server, &args, "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    first.assert_calls(1);
    second.assert_calls(1);
    let lines: Vec<&str> = out.lines().collect();
    assert!(lines[0].starts_with("ID") && lines[0].contains("EVENT"), "{out}");
    assert!(
        lines[1].starts_with("41") && lines[1].contains("created") && lines[1].contains("2026-12-07 10:00 UTC"),
        "{out}"
    );
    assert!(lines[2].contains("verified") && lines[2].contains("serves site blog at https://a.tiendas.com"), "{out}");
    assert!(lines[3].contains("failing") && lines[3].contains("still served, but points somewhere else"), "{out}");
    assert!(out.contains("zarpa domains events --after 43"), "{out}");

    // --json: the events and the id to pass back next time.
    args.json = true;
    let (code, out, _) = w.run(&server, &args, "");
    assert_eq!(code, exit::OK);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["events"].as_array().unwrap().len(), 3);
    assert_eq!(v["nextAfter"], "43");

    // Nothing new: said so, and --json keeps the cursor it was given.
    let server = MockServer::start();
    engine_with(&server, true, &["sites.read"]);
    server.mock(|when, then| {
        when.method(GET).path("/v1/domains/events");
        then.status(200).json_body(json!({"events": [], "nextAfter": null}));
    });
    let w = world(&server);
    let mut args = w.args(DomainsAction::Events { after: Some("43".into()) });
    let (code, out, _) = w.run(&server, &args, "");
    assert_eq!(code, exit::OK);
    assert!(out.contains("no domain events after 43"), "{out}");
    args.json = true;
    let (_, out, _) = w.run(&server, &args, "");
    assert_eq!(serde_json::from_str::<Value>(out.trim()).unwrap(), json!({"events": [], "nextAfter": "43"}));

    // A cursor that is not an event id is refused before any request.
    let server = MockServer::start();
    let any = server.mock(|_, then| {
        then.status(500);
    });
    let w = world(&server);
    let (code, _, err) = w.run(&server, &w.args(DomainsAction::Events { after: Some("abc".into()) }), "");
    assert_eq!(code, exit::USAGE, "{err}");
    any.assert_calls(0);
}

#[test]
fn wildcard_host_is_accepted() {
    assert_eq!(normalize_host("*.Tiendas.Merti.Store").unwrap(), "*.tiendas.merti.store");
    assert_eq!(normalize_host(" *.merti.store. ").unwrap(), "*.merti.store");
    assert!(normalize_host("*.com").unwrap_err().contains("whole top-level domain"));
    assert!(normalize_host("shop.*.com").unwrap_err().contains("starts with *."));

    let server = MockServer::start();
    engine(&server);
    let mut d = domain("*.merti.store", "blog", "pending", "", false);
    d["wildcard"] = json!(true);
    d["tls"] = json!("wildcard");
    d["target"] = json!("9f8e.edge.zarpa.run");
    d["records"] = json!([
        {"type": "CNAME", "name": "*.merti.store", "value": "9f8e.edge.zarpa.run", "purpose": "both"},
        {"type": "CNAME", "name": "_acme-challenge.merti.store", "value": "9f8e.acme.zarpa.run", "purpose": "certificate"}
    ]);
    let body = d.clone();
    let create = server.mock(move |when, then| {
        when.method(POST).path("/v1/sites/blog/domains").json_body(json!({"domain": "*.merti.store"}));
        then.status(201).json_body(body);
    });
    // Reading a wildcard by name puts it in the path as %2A.
    let mut failed = d.clone();
    failed["reason"] = json!("acme_missing");
    let check = server.mock(move |when, then| {
        when.method(PATCH).path("/v1/sites/blog/domains/%2A.merti.store/verification");
        then.status(200).json_body(failed);
    });
    let w = world(&server);
    let (code, out, err) = w.run(&server, &w.args(add("*.merti.store", Some("blog"))), "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    create.assert_calls(1);
    assert!(out.contains("This is a wildcard") && out.contains("one HTTPS certificate"), "{out}");
    assert!(out.contains("_acme-challenge.merti.store") && out.contains("9f8e.acme.zarpa.run"), "{out}");
    assert!(out.contains("a few minutes after it is verified"), "{out}");

    let verify = DomainsAction::Verify { host: "*.merti.store".into(), site: Some("blog".into()) };
    server.mock(move |when, then| {
        when.method(GET).path("/v1/sites/blog/domains/%2A.merti.store");
        then.status(200).json_body(d);
    });
    let (code, out, _) = w.run(&server, &w.args(verify), "");
    assert_eq!(code, exit::RUNTIME, "{out}");
    check.assert_calls(1);
    assert!(out.contains("the certificate record is missing"), "{out}");
    assert!(out.contains("CNAME record _acme-challenge.merti.store to 9f8e.acme.zarpa.run"), "{out}");
}

#[test]
fn explain_one_record() {
    // One CNAME both proves and points; the TXT route is the alternative.
    let mut d = domain("tienda.cliente.com", "blog", "pending", "", false);
    d["target"] = json!("9f8e.edge.zarpa.run");
    d["records"] =
        json!([{"type": "CNAME", "name": "tienda.cliente.com", "value": "9f8e.edge.zarpa.run", "purpose": "both"}]);
    d["alternativeRecords"] = json!([
        {"type": "TXT", "name": "_zarpa-challenge.tienda.cliente.com", "value": "zarpa-verify=9f8e", "purpose": "ownership"},
        {"type": "CNAME", "name": "tienda.cliente.com", "value": "blog-k3j2ab.sites.onzarpa.com", "purpose": "routing"}
    ]);
    let mut missing = d.clone();
    missing["reason"] = json!("target_missing");
    assert_eq!(
        domains::explain(&missing),
        "the domain does not point to Zarpa yet: create the CNAME record to 9f8e.edge.zarpa.run"
    );

    let server = MockServer::start();
    engine(&server);
    server.mock(move |when, then| {
        when.method(POST).path("/v1/sites/blog/domains");
        then.status(201).json_body(d);
    });
    let w = world(&server);
    let (code, out, _) = w.run(&server, &w.args(add("tienda.cliente.com", Some("blog"))), "");
    assert_eq!(code, exit::OK, "{out}");
    assert!(out.contains("its one CNAME record to 9f8e.edge.zarpa.run proves the domain is yours"), "{out}");
    assert!(out.contains("If your DNS provider cannot publish that record"), "{out}");
    assert!(
        out.contains("_zarpa-challenge.tienda.cliente.com") && out.contains("blog-k3j2ab.sites.onzarpa.com"),
        "{out}"
    );
    assert!(out.contains("HTTPS is set up for you on the first visit"), "{out}");
}
