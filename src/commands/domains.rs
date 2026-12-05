//! `zarpa domains`: connect the customer's own domain (`mitienda.com`,
//! `app.mitienda.com`) to a site of the project.
//!
//! - `list [--site <id>]`: every domain of the project (or of one site) with
//!   its status, what is missing and when it was last checked.
//! - `add <host> [--site <id>]`: connects the domain (to the project's only
//!   site when `--site` is left out) and prints the DNS records to create.
//! - `verify <host>`: checks the DNS now. Exit 1 while the domain is not
//!   verified, with what is missing (in `--json` too: the object is printed
//!   and the exit code still says whether it is served).
//! - `remove <host> [--yes]`: disconnects it. A verified domain is live, so
//!   it asks first (`--yes` for scripts, exit 2 without it when nobody can
//!   answer); with an agent's token the engine may hold it for an owner's
//!   or admin's approval in the console.
//!
//! The host may be pasted as an address (`https://app.mitienda.com/`): only
//! its host name is kept, lowercased, with an international name in its
//! ASCII (`xn--`) form, which is how the engine stores it.
//!
//! With `--json`, success prints the engine's objects on stdout, and an
//! error prints `{"error": {type, message, fix?, limit?}}` on stdout.
use super::hosting::{self, s};
use super::{CliEnv, Failure, project_target};
use crate::capabilities;
use crate::console::{ConsoleApi, seg};
use crate::exit;
use crate::fixhint::Fix;
use crate::http::ApiError;
use crate::project::{KeySource, Method, ProjectApi};
use crate::term;
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::path::PathBuf;

/// The capability an engine announces when it serves custom domains.
pub const CAPABILITY: &str = "custom-domains";
/// The plan limit key of custom domains (per project).
pub const LIMIT_KEY: &str = "custom_domains";

/// What to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DomainsAction {
    List { site: Option<String> },
    Add { host: String, site: Option<String> },
    Verify { host: String, site: Option<String> },
    Remove { host: String, site: Option<String> },
}

/// Parsed flags.
#[derive(Debug, Clone)]
pub struct DomainsArgs {
    pub action: DomainsAction,
    pub dir: PathBuf,
    pub project: Option<String>,
    pub endpoint: Option<String>,
    pub json: bool,
    /// `remove --yes`.
    pub yes: bool,
    /// Someone can answer a question on the terminal (`remove`).
    pub interactive: bool,
}

/// A failure with what an agent needs to act on it: the error type, the
/// fix (the engine's, else the CLI's own) and the plan limit.
#[derive(Debug)]
struct Problem {
    code: i32,
    kind: String,
    message: String,
    /// The fix as JSON and as its `Fix:` line.
    fix: Option<Box<(Value, String)>>,
    limit: Option<Box<Value>>,
}

impl Problem {
    fn new(code: i32, kind: &str, message: impl Into<String>) -> Problem {
        Problem { code, kind: kind.into(), message: message.into(), fix: None, limit: None }
    }

    fn fixed_by(mut self, fix: &Fix) -> Problem {
        self.fix = Some(Box::new((fix.json(), fix.human())));
        self
    }
}

impl From<Failure> for Problem {
    fn from(Failure(code, message): Failure) -> Problem {
        Problem::new(code, "domains_failed", message)
    }
}

/// Runs `zarpa domains`. Exit codes: 0 ok, 1 runtime error or (`verify`) a
/// domain that is not verified yet, 2 usage (a bad host, no site or several
/// sites without `--site`, `remove` of a live domain without `--yes`), 3
/// the engine does not offer custom domains.
pub fn run(args: &DomainsArgs, env: CliEnv, input: &mut dyn BufRead, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    match domains(args, env, input, out, err) {
        Ok(code) => code,
        Err(p) => {
            // Nothing left to report to if the streams are closed.
            if args.json {
                let mut e = json!({"type": p.kind, "message": p.message});
                if let Some(fix) = &p.fix {
                    e["fix"] = fix.0.clone();
                }
                if let Some(limit) = &p.limit {
                    e["limit"] = (**limit).clone();
                }
                let _ = writeln!(out, "{}", json!({ "error": e }));
            } else {
                let _ = writeln!(err, "zarpa domains: {}", term::text(&p.message));
                if let Some(fix) = &p.fix {
                    let _ = writeln!(err, "{}", term::line(&fix.1));
                }
            }
            p.code
        }
    }
}

/// The host name in `raw`: trimmed, lowercased, the host of a pasted
/// `http(s)` address, without a trailing dot, an international name in
/// its ASCII (`xn--`) form. IP addresses, single words and wildcards are
/// refused here; the engine checks the rest.
pub fn normalize_host(raw: &str) -> Result<String, String> {
    let text = raw.trim().to_lowercase();
    if text.is_empty() {
        return Err("name the domain, such as app.example.com".into());
    }
    if text.contains('*') {
        return Err(format!(
            "{} is a wildcard; connect each name on its own, such as app.example.com",
            term::line(&text)
        ));
    }
    let address = if text.contains("://") { text.clone() } else { format!("https://{text}") };
    let not_a_domain = || format!("{} is not a domain name, such as app.example.com", term::line(&text));
    let url = url::Url::parse(&address).map_err(|_| not_a_domain())?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(not_a_domain());
    }
    let host = match url.host() {
        Some(url::Host::Domain(d)) => d.trim_end_matches('.').to_string(),
        Some(url::Host::Ipv4(_) | url::Host::Ipv6(_)) => {
            return Err(format!(
                "{} is an IP address; connect a domain name that points to the site instead",
                term::line(&text)
            ));
        }
        None => return Err(not_a_domain()),
    };
    if !host.contains('.') {
        return Err(format!("{} is a single word; use the full domain, such as {host}.com", term::line(&host)));
    }
    Ok(host)
}

fn domains(
    args: &DomainsArgs,
    env: CliEnv,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<i32, Problem> {
    // A bad host is refused before any request.
    let host = match &args.action {
        DomainsAction::List { .. } => String::new(),
        DomainsAction::Add { host, .. } | DomainsAction::Verify { host, .. } | DomainsAction::Remove { host, .. } => {
            normalize_host(host).map_err(|m| {
                Problem::new(exit::USAGE, "domain_invalid", m).fixed_by(&Fix::of("domain_check_name", None))
            })?
        }
    };
    let target = project_target(&args.dir, args.endpoint.as_deref(), args.project.as_deref(), &env)?;
    let token = env.token_for(&target.endpoint).map_err(|e| super::usage(format!("{e:#}")))?;
    let caps = capabilities::fetch_with_warnings(&target.endpoint, err).map_err(super::runtime)?;
    if !caps.features.contains(CAPABILITY) {
        return Err(Problem::new(
            exit::MISSING_CAPABILITIES,
            "capability_missing",
            format!("the engine at {} does not offer custom domains yet", target.endpoint),
        ));
    }
    let console = ConsoleApi::new(target.endpoint.clone(), token);
    let api = ProjectApi::new(
        target.endpoint.clone(),
        target.project.clone(),
        KeySource::Session(console, target.project.clone()),
    );
    if !matches!(args.action, DomainsAction::List { .. }) {
        hosting::require_scope(&api, "sites.write")?;
    }
    let io = |e: std::io::Error| Problem::from(super::runtime(e));
    match &args.action {
        DomainsAction::List { site } => {
            let query: Vec<(&str, String)> = site.iter().map(|s| ("siteId", s.clone())).collect();
            let list = api.get_query("/domains", &query).map_err(|e| engine("listing domains", None, &e))?;
            if args.json {
                writeln!(out, "{list}").map_err(io)?;
                return Ok(exit::OK);
            }
            let items = list.get("domains").and_then(Value::as_array).cloned().unwrap_or_default();
            if items.is_empty() {
                writeln!(out, "no custom domains yet (connect one with zarpa domains add <domain>)").map_err(io)?;
                return Ok(exit::OK);
            }
            let mut rows = vec![["DOMAIN", "SITE", "STATUS", "DETAIL", "LAST CHECK"].map(String::from).to_vec()];
            for d in &items {
                rows.push(vec![
                    s(d, "domain").into(),
                    s(d, "siteId").into(),
                    s(d, "status").into(),
                    detail(d),
                    when(d.get("lastCheckAt")),
                ]);
            }
            for line in table(&rows) {
                writeln!(out, "{line}").map_err(io)?;
            }
        }
        DomainsAction::Add { site, .. } => {
            let site = match site {
                Some(s) => s.clone(),
                None => only_site(&api, &target.project, &host)?,
            };
            let path = format!("{}/domains", site_path(&site)?);
            let d = api
                .call(Method::POST, &path, &json!({"domain": host}))
                .map_err(|e| engine(&format!("connecting {host} to site {site}"), Some(&host), &e))?;
            if args.json {
                writeln!(out, "{d}").map_err(io)?;
                return Ok(exit::OK);
            }
            let shown = term::line(&or(s(&d, "domain"), &host));
            writeln!(out, "{shown} is connected to site {} and waits for its DNS records", term::line(&site))
                .map_err(io)?;
            writeln!(out).map_err(io)?;
            writeln!(out, "Create these records where the domain's DNS is managed (your registrar or DNS host):")
                .map_err(io)?;
            for line in records(&d) {
                writeln!(out, "  {line}").map_err(io)?;
            }
            writeln!(out).map_err(io)?;
            writeln!(out, "{}", apex_line(&d)).map_err(io)?;
            writeln!(
                out,
                "Next: zarpa domains verify {shown} once the records are in (Zarpa also checks every few minutes \
                 for 7 days). HTTPS is set up for you on the first visit."
            )
            .map_err(io)?;
        }
        DomainsAction::Verify { site, .. } => {
            let found = find(&api, &host, site.as_deref())?;
            let site = s(&found, "siteId").to_string();
            let path = format!("{}/domains/{}/verification", site_path(&site)?, seg_host(&host)?);
            let d = api
                .call(Method::PATCH, &path, &json!({}))
                .map_err(|e| engine(&format!("checking {host}"), Some(&host), &e))?;
            let verified = s(&d, "status") == "verified";
            let code = if verified { exit::OK } else { exit::RUNTIME };
            if args.json {
                writeln!(out, "{d}").map_err(io)?;
                return Ok(code);
            }
            let shown = term::line(&or(s(&d, "domain"), &host));
            if drifting(&d) {
                writeln!(
                    out,
                    "{shown} is verified but {}; it still serves site {} for now and is disconnected after a few more \
                     failed checks. The TXT record is not needed any more.",
                    explain(&d),
                    term::line(&site)
                )
                .map_err(io)?;
                return Ok(code);
            }
            if verified {
                writeln!(
                    out,
                    "{shown} is verified: {} now serves site {} (HTTPS is set up on the first visit)",
                    term::line(&or(s(&d, "url"), &format!("https://{host}"))),
                    term::line(&site)
                )
                .map_err(io)?;
                return Ok(code);
            }
            writeln!(out, "{shown} is {}: {}", term::line(&or(s(&d, "status"), "pending")), explain(&d)).map_err(io)?;
            if dropped(&d) {
                writeln!(
                    out,
                    "It was disconnected because it stopped pointing to the site. Zarpa checks it every hour for 7 days \
                     and it comes back by itself once it points back; the TXT record is not needed for that."
                )
                .map_err(io)?;
            }
            if needs_records(s(&d, "reason")) {
                writeln!(out, "Records the domain needs:").map_err(io)?;
                for line in records(&d) {
                    writeln!(out, "  {line}").map_err(io)?;
                }
            }
            if s(&d, "status") == "pending" {
                writeln!(
                    out,
                    "Zarpa keeps checking every few minutes; run zarpa domains verify {shown} to check again now."
                )
                .map_err(io)?;
            }
            return Ok(code);
        }
        DomainsAction::Remove { site, .. } => {
            let found = find(&api, &host, site.as_deref())?;
            let site = s(&found, "siteId").to_string();
            if s(&found, "status") == "verified" && !args.yes {
                if !args.interactive {
                    return Err(Problem::new(
                        exit::USAGE,
                        "confirmation_required",
                        format!(
                            "{host} is live: removing it stops serving site {} there. Pass --yes to confirm",
                            term::line(&site)
                        ),
                    ));
                }
                let q = format!("Remove {host}? Site {} stops answering on it.", term::line(&site));
                if !confirm(&q, input, err) {
                    writeln!(out, "nothing removed").map_err(io)?;
                    return Ok(exit::OK);
                }
            }
            let path = format!("{}/domains/{}", site_path(&site)?, seg_host(&host)?);
            let answer = api.delete_answer(&path).map_err(|e| engine(&format!("removing {host}"), Some(&host), &e))?;
            let approval = answer.as_ref().and_then(crate::vars::approval_of).filter(|a| !a.is_empty());
            if args.json {
                let v = json!({"deleted": approval.is_none(), "domain": host, "siteId": site, "approvalId": approval});
                writeln!(out, "{v}").map_err(io)?;
                return Ok(exit::OK);
            }
            match approval {
                Some(a) => writeln!(
                    out,
                    "removing {host} waits for an owner or admin to approve it in the console (approval {}); \
                     it keeps working until then",
                    term::line(&a)
                ),
                None => writeln!(out, "{host} removed from site {}", term::line(&site)),
            }
            .map_err(io)?;
        }
    }
    Ok(exit::OK)
}

/// `/sites/<id>`, the id encoded as one path segment.
fn site_path(site: &str) -> Result<String, Problem> {
    Ok(format!("/sites/{}", seg(site).map_err(|e| super::usage(e.message))?))
}

/// The host as one path segment.
fn seg_host(host: &str) -> Result<String, Problem> {
    Ok(seg(host).map_err(|e| super::usage(e.message))?)
}

fn or(v: &str, fallback: &str) -> String {
    if v.is_empty() { fallback.to_string() } else { v.to_string() }
}

/// The project's only site, for `add` without `--site`.
fn only_site(api: &ProjectApi, project: &str, host: &str) -> Result<String, Problem> {
    let sites = api.list_all("/sites", "sites", "$id").map_err(|e| engine("listing the sites", None, &e))?;
    let ids: Vec<String> = sites.iter().map(|x| s(x, "$id").to_string()).filter(|x| !x.is_empty()).collect();
    match ids.as_slice() {
        [only] => Ok(only.clone()),
        [] => Err(Problem::new(
            exit::USAGE,
            "site_missing",
            format!("project {} has no site yet: a domain shows a site, so publish one first", term::line(project)),
        )
        .fixed_by(&Fix::of("site_missing", Some("zarpa deploy --site".into())))),
        many => {
            let list: Vec<String> = many.iter().map(|x| term::line(x)).collect();
            Err(Problem::new(
                exit::USAGE,
                "choose_site",
                format!(
                    "project {} has {} sites ({}): name the one {host} is for with --site <id>",
                    term::line(project),
                    many.len(),
                    list.join(", ")
                ),
            )
            .fixed_by(&Fix::of("choose_site", Some(format!("zarpa domains add {host} --site {}", list[0])))))
        }
    }
}

/// The domain `host` of the project (of site `site` when given).
fn find(api: &ProjectApi, host: &str, site: Option<&str>) -> Result<Value, Problem> {
    let found = match site {
        Some(site) => {
            let path = format!("{}/domains/{}", site_path(site)?, seg_host(host)?);
            api.get_opt(&path).map_err(|e| engine(&format!("reading {host}"), Some(host), &e))?
        }
        None => {
            let list = api.get_query("/domains", &[]).map_err(|e| engine("listing domains", None, &e))?;
            list.get("domains")
                .and_then(Value::as_array)
                .and_then(|items| items.iter().find(|d| s(d, "domain") == host).cloned())
        }
    };
    found.filter(|d| !s(d, "siteId").is_empty()).ok_or_else(|| not_connected(host))
}

fn not_connected(host: &str) -> Problem {
    Problem::new(exit::RUNTIME, "domain_not_found", format!("{host} is not connected to this project"))
        .fixed_by(&Fix::of("domain_list", Some("zarpa domains list".into())))
}

/// An engine error as a [`Problem`]: the domain errors in plain words,
/// with the engine's fix when it sent one, else the CLI's own.
fn engine(what: &str, host: Option<&str>, e: &ApiError) -> Problem {
    let host = term::line(host.unwrap_or("the domain"));
    let mut p = match e.kind.as_str() {
        "domain_invalid" => {
            Problem::new(exit::USAGE, &e.kind, format!("{host} cannot be connected: {}", term::line(&e.message)))
                .fixed_by(&Fix::of("domain_check_name", None))
        }
        "domain_already_exists" => Problem::new(exit::RUNTIME, &e.kind, format!("{host} is already in this project"))
            .fixed_by(&Fix::of("domain_list", Some("zarpa domains list".into()))),
        "domain_not_found" => not_connected(&host),
        "site_not_found" => {
            Problem::new(exit::RUNTIME, &e.kind, format!("{what}: that site does not exist in this project"))
        }
        "general_service_disabled" => Problem::new(
            exit::MISSING_CAPABILITIES,
            &e.kind,
            format!("this server does not offer custom domains ({})", term::line(&e.message)),
        ),
        "project_limit_exceeded" if limit_key(e) == Some(LIMIT_KEY) => {
            let l = e.limit.as_ref();
            let num = |k: &str| l.and_then(|l| l.get(k)).and_then(Value::as_u64);
            let quota = match (num("used"), num("cap")) {
                (Some(used), Some(cap)) => format!("uses {used} of the {cap} custom domains its plan includes"),
                _ => "has all the custom domains its plan includes".into(),
            };
            Problem::new(
                exit::RUNTIME,
                &e.kind,
                format!(
                    "this project {quota}: remove one it no longer needs (zarpa domains remove <domain>) or upgrade \
                     the plan to connect {host}"
                ),
            )
        }
        "general_unauthorized_scope" if e.status == 401 => Problem::new(
            exit::USAGE,
            &e.kind,
            format!("{what}: {e}. Connecting domains needs it too: {}", hosting::DEPLOY_SCOPE_FIX),
        ),
        _ => Problem::new(exit::RUNTIME, &e.kind, format!("{what}: {e}")),
    };
    if let Some(fix) = &e.fix
        && let Some(line) = e.fix_line()
    {
        p.fix = Some(Box::new((fix.clone(), line)));
    }
    p.limit = e.limit.clone().map(Box::new);
    p
}

fn limit_key(e: &ApiError) -> Option<&str> {
    e.limit.as_ref()?.get("key")?.as_str()
}

/// Whether the DNS records are what is missing.
fn needs_records(reason: &str) -> bool {
    matches!(
        reason,
        "" | "txt_missing" | "txt_mismatch" | "target_missing" | "target_mismatch" | "expired" | "taken" | "claimed"
    )
}

/// The record of `kind` (`TXT`, `CNAME`, `ALIAS`) the domain asks for.
fn record<'a>(d: &'a Value, kind: &str) -> Option<&'a Value> {
    d.get("records")?.as_array()?.iter().find(|r| s(r, "type") == kind)
}

/// What a domain that is not verified is waiting for, for a person.
pub fn explain(d: &Value) -> String {
    let txt = record(d, "TXT");
    let txt_name = term::line(txt.map_or("the TXT record", |r| s(r, "name")));
    let target = term::line(s(d, "target"));
    // A root domain points with address records (or, when the server
    // publishes none, an ALIAS/ANAME), a subdomain with a CNAME.
    let (create, fix) = if record(d, "ALIAS").is_some() {
        (
            format!("create an ALIAS (or ANAME, flattened CNAME) record to {target}"),
            format!("its ALIAS/ANAME record must point to {target}, with any other A or AAAA record removed"),
        )
    } else if d.get("apex").and_then(Value::as_bool) == Some(true) {
        (
            format!("create the A and AAAA records below (or an ALIAS/ANAME record to {target})"),
            format!(
                "its A and AAAA records must be exactly the ones below, with any other A or AAAA record removed \
                 (or an ALIAS/ANAME record to {target})"
            ),
        )
    } else {
        (format!("create the CNAME record to {target}"), format!("its CNAME record must point to {target}"))
    };
    match s(d, "reason") {
        "txt_missing" => format!(
            "the TXT record {txt_name} is not visible yet. DNS changes can take from a few minutes to a few hours"
        ),
        "txt_mismatch" => format!(
            "the TXT record {txt_name} has another value; it must be exactly {}",
            term::line(txt.map_or("the value below", |r| s(r, "value")))
        ),
        "target_missing" => format!("the domain does not point to Zarpa yet: {create}"),
        "target_mismatch" => format!("the domain points somewhere else: {fix}"),
        "lookup_failed" => {
            "the DNS servers did not answer; this is usually temporary, try again in a few minutes".into()
        }
        "taken" => "another Zarpa account has this domain connected and its TXT record is still published; if the \
                    domain is yours, keep only your TXT record and verify again"
            .into(),
        "claim_outdated" => "another Zarpa project connected this domain after this claim was made; remove it \
                             (zarpa domains remove) and add it again to get a new TXT value, then publish that one"
            .into(),
        "claimed" => {
            "another Zarpa account proved with its own TXT record that the domain is theirs and connected it; \
                      if it is still yours, publish your TXT record again and verify"
                .into()
        }
        "expired" => {
            "the records did not show up within 7 days; create them, then run zarpa domains verify again".into()
        }
        "" => "waiting for the DNS records".into(),
        other => {
            let e = s(d, "error");
            term::line(if e.is_empty() { other } else { e })
        }
    }
}

/// The DETAIL column of `list`: the address once verified, else what is
/// missing in a few words.
fn detail(d: &Value) -> String {
    if drifting(d) {
        return "stopped pointing to the site: fix its DNS before it is disconnected".into();
    }
    if s(d, "status") == "verified" {
        return s(d, "url").to_string();
    }
    if dropped(d) {
        return "disconnected: stopped pointing to the site (comes back once DNS is fixed)".into();
    }
    match s(d, "reason") {
        "txt_missing" => "TXT record not found yet".into(),
        "txt_mismatch" => "TXT record has another value".into(),
        "target_missing" => "does not point to Zarpa yet".into(),
        "target_mismatch" => "points somewhere else".into(),
        "lookup_failed" => "DNS did not answer, retrying".into(),
        "taken" => "connected by another account (its TXT is still published)".into(),
        "claimed" => "moved to another account that proved it owns the domain".into(),
        "claim_outdated" => "older than the current connection: remove and add it again".into(),
        "expired" => "records not found within 7 days".into(),
        "" => "waiting for DNS".into(),
        other => or(s(d, "error"), other),
    }
}

/// A verified domain that a re-check found pointing elsewhere: still
/// served, disconnected after a few more failed checks.
fn drifting(d: &Value) -> bool {
    s(d, "status") == "verified"
        && d.get("failures").and_then(Value::as_i64).unwrap_or(0) > 0
        && !matches!(s(d, "reason"), "" | "lookup_failed")
}

/// A domain disconnected for not pointing to the site any more; Zarpa
/// re-checks it hourly for 7 days and it comes back by itself.
fn dropped(d: &Value) -> bool {
    s(d, "status") == "failed" && d.get("droppedAt").is_some_and(Value::is_string)
}

/// One line saying how the domain points to the site.
fn apex_line(d: &Value) -> String {
    let target = term::line(s(d, "target"));
    if record(d, "ALIAS").is_some() {
        format!(
            "This is a root domain: it points to {target} with an ALIAS, ANAME or flattened CNAME record (ask your DNS \
             provider which one it offers); the TXT record proves it is yours (needed only for this first check)."
        )
    } else if d.get("apex").and_then(Value::as_bool) == Some(true) {
        format!(
            "This is a root domain: it points to Zarpa with A/AAAA records (an ALIAS, ANAME or flattened CNAME to \
             {target} works too); the TXT record proves it is yours (needed only for this first check)."
        )
    } else {
        format!(
            "This is a subdomain: its CNAME points it to {target}; the TXT record proves the domain is yours (needed only for \
             this first check)."
        )
    }
}

/// The domain's DNS records as table lines.
fn records(d: &Value) -> Vec<String> {
    let mut rows = vec![["TYPE", "NAME", "VALUE"].map(String::from).to_vec()];
    for r in d.get("records").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]) {
        rows.push(vec![s(r, "type").into(), s(r, "name").into(), s(r, "value").into()]);
    }
    table(&rows)
}

/// Rows as aligned columns (two spaces apart); every cell escaped.
fn table(rows: &[Vec<String>]) -> Vec<String> {
    let cells: Vec<Vec<String>> = rows.iter().map(|r| r.iter().map(|c| term::line(c)).collect()).collect();
    let cols = cells.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<usize> = (0..cols)
        .map(|i| cells.iter().filter_map(|r| r.get(i)).map(|c| c.chars().count()).max().unwrap_or(0))
        .collect();
    cells
        .iter()
        .map(|r| {
            let line: Vec<String> = r.iter().enumerate().map(|(i, c)| format!("{c:<w$}", w = widths[i])).collect();
            line.join("  ").trim_end().to_string()
        })
        .collect()
}

/// `2026-12-04 10:00 UTC` from an ISO time; `never` when there is none.
fn when(v: Option<&Value>) -> String {
    use time::format_description::well_known::Rfc3339;
    let Some(raw) = v.and_then(Value::as_str).filter(|r| !r.is_empty()) else { return "never".into() };
    let Ok(t) = time::OffsetDateTime::parse(raw, &Rfc3339) else { return term::line(raw) };
    let t = t.to_offset(time::UtcOffset::UTC);
    let fmt = time::macros::format_description!("[year]-[month]-[day] [hour]:[minute] UTC");
    t.format(&fmt).unwrap_or_else(|_| term::line(raw))
}

/// `y` (or `yes`) on the next line of `input`.
fn confirm(question: &str, input: &mut dyn BufRead, err: &mut dyn Write) -> bool {
    let _ = write!(err, "{question} [y/N] ");
    let _ = err.flush();
    let mut line = String::new();
    input.read_line(&mut line).is_ok() && matches!(line.trim(), "y" | "Y" | "yes")
}
