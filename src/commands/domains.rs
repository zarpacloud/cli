//! `zarpa domains`: connect the customer's own domain (`mitienda.com`,
//! `app.mitienda.com`) to a site of the project.
//!
//! - `list [--site <id>] [--status s] [--search text] [--wildcard]`: every
//!   domain of the project (or of one site) with its status, what is
//!   missing and when it was last checked; it walks every page.
//! - `add <host>… [--file <path>] [--site <id>] [--strict] [--target]`:
//!   connects the domain (to the project's only site when `--site` is left
//!   out) and prints the DNS records to create. Several names, or a file
//!   with one per line, go in batches of 100 with one line per name.
//! - `events [--after <id>]`: what happened to the project's domains
//!   (connected, verified, failing, failed, removed), oldest first.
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
//! ASCII (`xn--`) form, which is how the engine stores it. A leading `*.`
//! names a wildcard (`*.tiendas.com`: every name one level below).
//!
//! With `--json`, success prints the engine's objects on stdout, and an
//! error prints `{"error": {type, message, fix?, limit?}}` on stdout.
use super::hosting::s;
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

/// The most names one bulk request carries (the engine's cap).
pub const BULK_CHUNK: usize = 100;
/// The largest `--file` read (about 200 000 names).
const MAX_FILE_BYTES: u64 = 10 << 20;
/// The page size `list` asks for (the engine's maximum).
const LIST_PAGE: usize = 500;
/// The page size `events` asks for (the engine's maximum).
const EVENTS_PAGE: usize = 200;

/// What to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DomainsAction {
    List {
        site: Option<String>,
        /// `pending`, `verified` or `failed`.
        status: Option<String>,
        /// Part of the name.
        search: Option<String>,
        /// Only wildcards.
        wildcard: bool,
    },
    /// One name is a single add; several names or a file go in batches.
    Add {
        hosts: Vec<String>,
        /// One name per line; empty lines and `#` comments are skipped.
        file: Option<PathBuf>,
        site: Option<String>,
        /// Brand targets never prove this name (a name that moves between
        /// the app's tenants).
        strict: bool,
        /// A brand target: the site's other names may CNAME to it.
        target: bool,
    },
    Verify {
        host: String,
        site: Option<String>,
    },
    Remove {
        host: String,
        site: Option<String>,
    },
    /// The project's domain events after `after` (a `$id` of the feed).
    Events {
        after: Option<String>,
    },
}

impl DomainsAction {
    /// `list` of every domain, no filter.
    pub fn list_all() -> DomainsAction {
        DomainsAction::List { site: None, status: None, search: None, wildcard: false }
    }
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

/// Runs `zarpa domains`. Exit codes: 0 ok, 1 runtime error, (`verify`) a
/// domain that is not verified yet or (`add` of several names) a name that
/// could not be connected, 2 usage (a bad host, no site or several sites
/// without `--site`, `remove` of a live domain without `--yes`), 3 the
/// engine does not offer custom domains.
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
/// its ASCII (`xn--`) form. A leading `*.` keeps a wildcard (`*.x.com`);
/// IP addresses, single words and any other `*` are refused here; the
/// engine checks the rest.
pub fn normalize_host(raw: &str) -> Result<String, String> {
    let text = raw.trim().to_lowercase();
    if text.is_empty() {
        return Err("name the domain, such as app.example.com".into());
    }
    if let Some(parent) = text.strip_prefix("*.") {
        if parent.contains('*') || parent.contains("://") || parent.contains('/') {
            return Err(format!(
                "{} is not a wildcard Zarpa can connect: write it as *.example.com (one level of names under \
                 example.com)",
                term::line(&text)
            ));
        }
        if !parent.trim_end_matches('.').contains('.') {
            return Err(format!(
                "{} covers a whole top-level domain; a wildcard goes under your own domain, such as *.example.com",
                term::line(&text)
            ));
        }
        return exact_host(parent).map(|h| format!("*.{h}"));
    }
    if text.contains('*') {
        return Err(format!(
            "{} has a * in the middle; a wildcard starts with *. (such as *.example.com) and covers one level of \
             names",
            term::line(&text)
        ));
    }
    exact_host(&text)
}

/// [`normalize_host`] of a name without `*`.
fn exact_host(text: &str) -> Result<String, String> {
    let address = if text.contains("://") { text.to_string() } else { format!("https://{text}") };
    let not_a_domain = || format!("{} is not a domain name, such as app.example.com", term::line(text));
    let url = url::Url::parse(&address).map_err(|_| not_a_domain())?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(not_a_domain());
    }
    let host = match url.host() {
        Some(url::Host::Domain(d)) => d.trim_end_matches('.').to_string(),
        Some(url::Host::Ipv4(_) | url::Host::Ipv6(_)) => {
            return Err(format!(
                "{} is an IP address; connect a domain name that points to the site instead",
                term::line(text)
            ));
        }
        None => return Err(not_a_domain()),
    };
    if !host.contains('.') {
        return Err(format!("{} is a single word; use the full domain, such as {host}.com", term::line(&host)));
    }
    Ok(host)
}

/// The names of `--file`: one per line, blank lines and `#` comments
/// (whole-line or after the name) skipped, surrounding spaces trimmed.
pub fn names_in(text: &str) -> Vec<String> {
    text.lines()
        .map(|l| l.split('#').next().unwrap_or("").trim())
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

fn domains(
    args: &DomainsArgs,
    env: CliEnv,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<i32, Problem> {
    // A bad host (or a bad cursor) is refused before any request.
    let mut batch: Option<Vec<Name>> = None;
    let host = match &args.action {
        DomainsAction::List { .. } => String::new(),
        DomainsAction::Events { after } => {
            if let Some(a) = after
                && (a.is_empty() || !a.bytes().all(|b| b.is_ascii_digit()))
            {
                return Err(Problem::new(
                    exit::USAGE,
                    "argument_invalid",
                    format!("--after takes the $id of an event (a number), not {}", term::line(a)),
                ));
            }
            String::new()
        }
        DomainsAction::Add { hosts, file, .. } if file.is_some() || hosts.len() > 1 => {
            batch = Some(batch_names(hosts, file.as_deref())?);
            String::new()
        }
        DomainsAction::Add { hosts, .. } => one_host(hosts.first().map_or("", String::as_str))?,
        DomainsAction::Verify { host, .. } | DomainsAction::Remove { host, .. } => one_host(host)?,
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
    if !matches!(args.action, DomainsAction::List { .. } | DomainsAction::Events { .. }) {
        require_domains_write(&api)?;
    }
    let io = |e: std::io::Error| Problem::from(super::runtime(e));
    match &args.action {
        DomainsAction::List { site, status, search, wildcard } => {
            let mut query: Vec<(&str, String)> = Vec::new();
            for (k, v) in [("siteId", site), ("status", status), ("search", search)] {
                if let Some(v) = v {
                    query.push((k, v.clone()));
                }
            }
            if *wildcard {
                query.push(("wildcard", "true".into()));
            }
            let mut items = Vec::new();
            let total = walk(&api, &query, |d| {
                items.push(d.clone());
                false
            })?;
            if args.json {
                let v = json!({"total": total.max(items.len() as u64), "domains": items, "nextCursor": null});
                writeln!(out, "{v}").map_err(io)?;
                return Ok(exit::OK);
            }
            if items.is_empty() {
                let filtered = query.iter().any(|(k, _)| *k != "siteId");
                let line = if filtered {
                    "no domains match (zarpa domains list without filters shows them all)"
                } else {
                    "no custom domains yet (connect one with zarpa domains add <domain>)"
                };
                writeln!(out, "{line}").map_err(io)?;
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
            let n = items.len();
            writeln!(out, "{n} domain{}", if n == 1 { "" } else { "s" }).map_err(io)?;
        }
        DomainsAction::Add { site, strict, target: brand, hosts, file } => {
            let site = match site {
                Some(s) => s.clone(),
                None => {
                    let again = match (file, &batch) {
                        (Some(f), _) => format!("--file {}", term::shell_quote(&f.display().to_string())),
                        (None, Some(_)) => hosts.iter().map(|h| term::shell_quote(h)).collect::<Vec<_>>().join(" "),
                        (None, None) => host.clone(),
                    };
                    only_site(&api, &target.project, &again)?
                }
            };
            if let Some(names) = batch {
                return add_many(&api, &site, &names, *strict, *brand, args.json, out);
            }
            let path = format!("{}/domains", site_path(&site)?);
            let d = api
                .call(Method::POST, &path, &add_body(&host, *strict, *brand))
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
            for line in records(&d, "records") {
                writeln!(out, "  {line}").map_err(io)?;
            }
            writeln!(out).map_err(io)?;
            writeln!(out, "{}", how_line(&d)).map_err(io)?;
            if has(&d, "alternativeRecords") {
                writeln!(
                    out,
                    "If your DNS provider cannot publish that record as it is (it flattens or proxies CNAME records), \
                     create these instead:"
                )
                .map_err(io)?;
                for line in records(&d, "alternativeRecords") {
                    writeln!(out, "  {line}").map_err(io)?;
                }
            }
            let https = if s(&d, "tls") == "wildcard" {
                "HTTPS for every name under it is ready a few minutes after it is verified."
            } else {
                "HTTPS is set up for you on the first visit."
            };
            writeln!(
                out,
                "Next: zarpa domains verify {shown} once the records are in (Zarpa also checks every few minutes \
                 for 7 days). {https}"
            )
            .map_err(io)?;
        }
        DomainsAction::Events { after } => return events(&api, after.clone(), args.json, out),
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
                for line in records(&d, "records") {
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

/// The project's only site, for `add` without `--site`. `again` is what
/// follows `zarpa domains add` in the fix (the names or `--file <path>`).
fn only_site(api: &ProjectApi, project: &str, again: &str) -> Result<String, Problem> {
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
            let again = term::line(again);
            Err(Problem::new(
                exit::USAGE,
                "choose_site",
                format!(
                    "project {} has {} sites ({}): name the one {again} is for with --site <id>",
                    term::line(project),
                    many.len(),
                    list.join(", ")
                ),
            )
            .fixed_by(&Fix::of("choose_site", Some(format!("zarpa domains add {again} --site {}", list[0])))))
        }
    }
}

/// What a key needs to change custom domains: the engine takes
/// `domains.write` or the older `sites.write` (clients review M3).
pub const DOMAINS_WRITE: [&str; 2] = ["domains.write", "sites.write"];

/// How to get a key that may change domains.
pub const DOMAINS_SCOPE_FIX: &str = "changing custom domains needs domains.write: a console member who can deploy \
     (developer or above) has it; an agent token has it only with the \"deploy\" scope (create one in the Zarpa \
     console, Connect > Agents, and export it as ZARPA_TOKEN)";

/// Refuses before any change when the session key holds neither scope of
/// [`DOMAINS_WRITE`]; the refusal names `domains.write`, as the engine's
/// `401` does.
fn require_domains_write(api: &ProjectApi) -> Result<(), Problem> {
    let scopes = api.session_scopes().map_err(super::runtime)?;
    if let Some(have) = scopes
        && !have.iter().any(|x| DOMAINS_WRITE.contains(&x.as_str()))
    {
        return Err(Problem::new(
            exit::USAGE,
            "general_unauthorized_scope",
            format!("this token's keys for the project lack domains.write: {DOMAINS_SCOPE_FIX}"),
        ));
    }
    Ok(())
}

/// The domain `host` of the project (of site `site` when given).
fn find(api: &ProjectApi, host: &str, site: Option<&str>) -> Result<Value, Problem> {
    let found = match site {
        Some(site) => {
            let path = format!("{}/domains/{}", site_path(site)?, seg_host(host)?);
            api.get_opt(&path).map_err(|e| engine(&format!("reading {host}"), Some(host), &e))?
        }
        None => {
            // The engine's exact filter (any case, up to 253 characters;
            // `search` stops at 100 and matches longer names too).
            let mut hit = None;
            walk(api, &[("domain", host.to_string())], |d| {
                if s(d, "domain") == host {
                    hit = Some(d.clone());
                }
                hit.is_some()
            })?;
            hit
        }
    };
    found.filter(|d| !s(d, "siteId").is_empty()).ok_or_else(|| not_connected(host))
}

/// Calls `visit` with every domain of `GET /domains?<query>`, page after
/// page, until it returns `true` or the last page. Returns the engine's
/// `total` (of the first page).
fn walk(api: &ProjectApi, query: &[(&str, String)], mut visit: impl FnMut(&Value) -> bool) -> Result<u64, Problem> {
    let mut cursor: Option<String> = None;
    let mut total = None;
    loop {
        let mut q = query.to_vec();
        q.push(("limit", LIST_PAGE.to_string()));
        if let Some(c) = &cursor {
            q.push(("cursor", c.clone()));
        }
        let page = api.get_query("/domains", &q).map_err(|e| engine("listing domains", None, &e))?;
        total.get_or_insert(page.get("total").and_then(Value::as_u64).unwrap_or(0));
        let items = page.get("domains").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
        for d in items {
            if visit(d) {
                return Ok(total.unwrap_or(0));
            }
        }
        // An empty page or a cursor that does not move ends the walk (an
        // engine that does not page sends no cursor at all).
        match page.get("nextCursor").and_then(Value::as_str).filter(|c| !c.is_empty()) {
            Some(next) if !items.is_empty() && cursor.as_deref() != Some(next) => cursor = Some(next.to_string()),
            _ => return Ok(total.unwrap_or(0)),
        }
    }
}

/// A name of `add`, as written and as the engine stores it (or why it
/// cannot be connected).
type Name = (String, Result<String, String>);

/// A single name of `add`, `verify` or `remove`, normalized.
fn one_host(raw: &str) -> Result<String, Problem> {
    normalize_host(raw)
        .map_err(|m| Problem::new(exit::USAGE, "domain_invalid", m).fixed_by(&Fix::of("domain_check_name", None)))
}

/// The names of a batch `add`: the arguments, then the lines of `file`.
fn batch_names(hosts: &[String], file: Option<&std::path::Path>) -> Result<Vec<Name>, Problem> {
    let mut raw: Vec<String> = hosts.to_vec();
    if let Some(f) = file {
        let shown = term::line(&f.display().to_string());
        // A list of domains is small: a huge file is a mistake (a log, a dump), not names.
        if std::fs::metadata(f).is_ok_and(|m| m.len() > MAX_FILE_BYTES) {
            return Err(Problem::new(
                exit::USAGE,
                "file_too_large",
                format!("{shown} is over {} MB: a domain list has one name per line", MAX_FILE_BYTES >> 20),
            ));
        }
        let text = std::fs::read_to_string(f).map_err(|e| {
            Problem::new(
                exit::USAGE,
                "file_unreadable",
                format!("cannot read {}: {e}", term::line(&f.display().to_string())),
            )
        })?;
        raw.extend(names_in(&text));
    }
    if raw.is_empty() {
        return Err(Problem::new(
            exit::USAGE,
            "domain_missing",
            "no domain names to connect: write one per line (lines starting with # are skipped)",
        ));
    }
    Ok(raw.into_iter().map(|r| (r.clone(), normalize_host(&r))).collect())
}

/// The body of a single add; the flags only when set.
fn add_body(host: &str, strict: bool, brand: bool) -> Value {
    let mut body = json!({"domain": host});
    if strict {
        body["strict"] = json!(true);
    }
    if brand {
        body["isTarget"] = json!(true);
    }
    body
}

/// A result line the engine never saw (refused here, or not sent).
fn local_result(domain: &str, kind: &str, message: &str) -> Value {
    json!({"domain": domain, "result": if kind == "domain_invalid" { "invalid" } else { "error" }, "data": null,
           "error": {"type": kind, "message": message}})
}

/// `add` of several names: batches of [`BULK_CHUNK`], one result per name
/// in the order given. `created` and `exists` are fine (running the same
/// file again changes nothing); any other result exits 1.
fn add_many(
    api: &ProjectApi,
    site: &str,
    names: &[Name],
    strict: bool,
    brand: bool,
    as_json: bool,
    out: &mut dyn Write,
) -> Result<i32, Problem> {
    let io = |e: std::io::Error| Problem::from(super::runtime(e));
    let path = format!("{}/domains/bulk", site_path(site)?);
    let mut results: Vec<Value> = names
        .iter()
        .map(|(raw, r)| match r {
            Ok(_) => Value::Null,
            Err(m) => local_result(raw, "domain_invalid", m),
        })
        .collect();
    let todo: Vec<usize> = (0..names.len()).filter(|&i| names[i].1.is_ok()).collect();
    let mut sent = false;
    let mut broken: Option<String> = None;
    for chunk in todo.chunks(BULK_CHUNK) {
        let host = |i: usize| names[i].1.as_ref().map(String::as_str).unwrap_or_default().to_string();
        if let Some(why) = &broken {
            for &i in chunk {
                results[i] = local_result(&host(i), "not_sent", &format!("not sent: {why}"));
            }
            continue;
        }
        let items: Vec<Value> = chunk
            .iter()
            .map(|&i| {
                let h = host(i);
                if strict || brand { add_body(&h, strict, brand) } else { json!(h) }
            })
            .collect();
        match api.call(Method::POST, &path, &json!({ "domains": items })) {
            Ok(answer) => {
                sent = true;
                let got = answer.get("results").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
                for (k, &i) in chunk.iter().enumerate() {
                    results[i] = got.get(k).cloned().unwrap_or_else(|| {
                        local_result(&host(i), "general_server_error", "the engine sent no result for this name")
                    });
                }
            }
            // Nothing connected yet: the error (a missing scope, an
            // unknown site) is the whole answer, with its fix.
            Err(e) if !sent => return Err(engine(&format!("connecting domains to site {site}"), None, &e)),
            Err(e) => {
                let why = engine(&format!("connecting domains to site {site}"), None, &e).message;
                for &i in chunk {
                    results[i] = local_result(&host(i), &e.kind, &why);
                }
                broken = Some(why);
            }
        }
    }
    let count = |k: &str| results.iter().filter(|r| s(r, "result") == k).count();
    let (created, exists) = (count("created"), count("exists"));
    let failed = results.len() - created - exists;
    let code = if failed > 0 { exit::RUNTIME } else { exit::OK };
    if as_json {
        let v = json!({"total": results.len(), "created": created, "results": results});
        writeln!(out, "{v}").map_err(io)?;
        return Ok(code);
    }
    let mut rows = vec![["DOMAIN", "RESULT", "DETAIL"].map(String::from).to_vec()];
    for (r, (raw, _)) in results.iter().zip(names) {
        let detail = match s(r, "result") {
            "created" => r.get("data").map(record_summary).unwrap_or_default(),
            "exists" => "already in this project".to_string(),
            _ => r.get("error").map(|e| s(e, "message").to_string()).unwrap_or_default(),
        };
        rows.push(vec![or(s(r, "domain"), raw), s(r, "result").into(), detail]);
    }
    for line in table(&rows) {
        writeln!(out, "{line}").map_err(io)?;
    }
    writeln!(out, "{created} connected, {exists} already there, {failed} not connected").map_err(io)?;
    if created > 0 {
        writeln!(
            out,
            "Next: create each domain's DNS records where its DNS is managed. Zarpa checks them every few minutes \
             for 7 days; zarpa domains list --status pending shows what each one still needs."
        )
        .map_err(io)?;
    }
    Ok(code)
}

/// `TYPE name -> value` of each record to create, `; `-separated.
fn record_summary(d: &Value) -> String {
    let rs = d.get("records").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    rs.iter().map(|r| format!("{} {} -> {}", s(r, "type"), s(r, "name"), s(r, "value"))).collect::<Vec<_>>().join("; ")
}

/// `zarpa domains events`: every event after `after`, page after page.
/// `--json` prints `{"events", "nextAfter"}` with `nextAfter` the `$id` to
/// pass back as `--after` next time (the last one read, else `after`).
fn events(api: &ProjectApi, after: Option<String>, as_json: bool, out: &mut dyn Write) -> Result<i32, Problem> {
    let io = |e: std::io::Error| Problem::from(super::runtime(e));
    let mut cursor = after.clone();
    let mut all: Vec<Value> = Vec::new();
    loop {
        let mut q = vec![("limit", EVENTS_PAGE.to_string())];
        if let Some(a) = &cursor {
            q.push(("after", a.clone()));
        }
        let page = api.get_query("/domains/events", &q).map_err(|e| engine("reading domain events", None, &e))?;
        let items = page.get("events").and_then(Value::as_array).cloned().unwrap_or_default();
        let empty = items.is_empty();
        all.extend(items);
        match page.get("nextAfter").map(id_text).filter(|n| !n.is_empty()) {
            Some(next) if !empty && cursor.as_deref() != Some(next.as_str()) => cursor = Some(next),
            _ => break,
        }
    }
    let last = all.last().and_then(|e| e.get("$id")).map(id_text).filter(|n| !n.is_empty()).or(after.clone());
    if as_json {
        writeln!(out, "{}", json!({"events": all, "nextAfter": last})).map_err(io)?;
        return Ok(exit::OK);
    }
    if all.is_empty() {
        let line = match &after {
            Some(a) => format!("no domain events after {}", term::line(a)),
            None => "no domain events yet (they are kept for 30 days)".into(),
        };
        writeln!(out, "{line}").map_err(io)?;
        return Ok(exit::OK);
    }
    let mut rows = vec![["ID", "WHEN", "EVENT", "DOMAIN", "DETAIL"].map(String::from).to_vec()];
    for e in &all {
        let d = e.get("domain").cloned().unwrap_or(Value::Null);
        let kind = s(e, "type").strip_prefix("domain.").unwrap_or(s(e, "type")).to_string();
        rows.push(vec![
            e.get("$id").map(id_text).unwrap_or_default(),
            when(e.get("at")),
            kind.clone(),
            s(&d, "domain").into(),
            event_detail(&kind, e, &d),
        ]);
    }
    for line in table(&rows) {
        writeln!(out, "{line}").map_err(io)?;
    }
    if let Some(last) = last {
        writeln!(out, "Next: zarpa domains events --after {} shows only what happens after these", term::line(&last))
            .map_err(io)?;
    }
    Ok(exit::OK)
}

/// An event or cursor id as text (the feed sends strings; numbers work too).
fn id_text(v: &Value) -> String {
    match v {
        Value::String(t) => t.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/// The DETAIL column of `events`.
fn event_detail(kind: &str, e: &Value, d: &Value) -> String {
    let site = s(d, "siteId");
    let reason = or(s(e, "reason"), s(d, "reason"));
    match kind {
        "created" => format!("connected to site {site}, waiting for its DNS records"),
        "verified" => format!("serves site {site} at {}", or(s(d, "url"), &format!("https://{}", s(d, "domain")))),
        "failing" => format!("still served, but {}", reason_words(&reason).unwrap_or("its DNS check failed".into())),
        "failed" => reason_words(&reason).unwrap_or_else(|| "no longer served".into()),
        "removed" => format!("removed from site {site}"),
        _ => reason_words(&reason).unwrap_or_default(),
    }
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
        "general_unauthorized_scope" if e.status == 401 => {
            Problem::new(exit::USAGE, &e.kind, format!("{what}: {e}. {DOMAINS_SCOPE_FIX}"))
        }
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
        "" | "txt_missing"
            | "txt_mismatch"
            | "target_missing"
            | "target_mismatch"
            | "acme_missing"
            | "expired"
            | "taken"
            | "claimed"
    )
}

/// The record of `kind` (`TXT`, `CNAME`, `ALIAS`) the domain asks for.
fn record<'a>(d: &'a Value, kind: &str) -> Option<&'a Value> {
    d.get("records")?.as_array()?.iter().find(|r| s(r, "type") == kind)
}

/// Whether the domain is a wildcard (`*.x.com`).
fn wildcard(d: &Value) -> bool {
    d.get("wildcard").and_then(Value::as_bool) == Some(true) || s(d, "domain").starts_with("*.")
}

/// The record whose name is `_acme-challenge.<parent>` (a wildcard's
/// certificate record).
fn acme_record(d: &Value) -> Option<&Value> {
    d.get("records")?.as_array()?.iter().find(|r| s(r, "purpose") == "certificate")
}

/// What a domain that is not verified is waiting for, for a person.
pub fn explain(d: &Value) -> String {
    let txt = record(d, "TXT");
    let txt_name = term::line(txt.map_or("the TXT record", |r| s(r, "name")));
    let target = term::line(s(d, "target"));
    // A root domain points with address records (or, when the server
    // publishes none, an ALIAS/ANAME), a subdomain with a CNAME, a
    // wildcard with a CNAME on `*.<parent>`.
    let (create, fix) = if wildcard(d) {
        let name = term::line(s(d, "domain"));
        (
            format!("create the CNAME record {name} to {target}"),
            format!("its CNAME record {name} must point to {target}"),
        )
    } else if record(d, "ALIAS").is_some() {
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
        "acme_missing" => {
            let (name, value) = acme_record(d)
                .map_or(("the _acme-challenge record", "the value below"), |r| (s(r, "name"), s(r, "value")));
            format!(
                "the certificate record is missing: create the CNAME record {} to {}; it lets Zarpa issue one HTTPS \
                 certificate for every name under the wildcard",
                term::line(name),
                term::line(value)
            )
        }
        "lookup_failed" => {
            "the DNS servers did not answer; this is usually temporary, try again in a few minutes".into()
        }
        "taken" => "another Zarpa account has this domain connected and its proof record (TXT, or a CNAME to its own \
                    target) is still published; if the domain is yours, keep only the records Zarpa gave you and verify \
                    again"
            .into(),
        "claim_outdated" => "another Zarpa project connected this domain after this claim was made; remove it \
                             (zarpa domains remove) and add it again to get a new TXT value, then publish that one"
            .into(),
        "claimed" => {
            "another Zarpa account proved with its own record (TXT or CNAME) that the domain is theirs and \
                      connected it; if it is still yours, publish your records again and verify"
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

/// A reason in a few words (the DETAIL columns); `None` for an unknown one.
fn reason_words(reason: &str) -> Option<String> {
    Some(
        match reason {
            "txt_missing" => "TXT record not found yet",
            "txt_mismatch" => "TXT record has another value",
            "target_missing" => "does not point to Zarpa yet",
            "target_mismatch" => "points somewhere else",
            "acme_missing" => "certificate record (_acme-challenge) not found yet",
            "lookup_failed" => "DNS did not answer, retrying",
            "taken" => "connected by another account (its proof record is still published)",
            "claimed" => "moved to another account that proved it owns the domain",
            "claim_outdated" => "older than the current connection: remove and add it again",
            "expired" => "records not found within 7 days",
            "" => "waiting for DNS",
            _ => return None,
        }
        .to_string(),
    )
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
    reason_words(s(d, "reason")).unwrap_or_else(|| or(s(d, "error"), s(d, "reason")))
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
fn how_line(d: &Value) -> String {
    let target = term::line(s(d, "target"));
    let one = d.get("records").and_then(Value::as_array).is_some_and(|rs| rs.iter().any(|r| s(r, "purpose") == "both"));
    if wildcard(d) {
        let parent = term::line(s(d, "domain").trim_start_matches("*."));
        return format!(
            "This is a wildcard: every name one level under {parent} shows the site once it is verified, with no \
             record per name. The first record points those names to Zarpa and proves the domain is yours; the \
             second lets Zarpa issue one HTTPS certificate for all of them. A name connected on its own wins over \
             the wildcard."
        );
    }
    if one {
        return format!(
            "This is a subdomain: its one CNAME record to {target} proves the domain is yours and points it to the \
             site; keep it in place."
        );
    }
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

/// Whether `d[field]` is a non-empty array.
fn has(d: &Value, field: &str) -> bool {
    d.get(field).and_then(Value::as_array).is_some_and(|a| !a.is_empty())
}

/// The domain's DNS records (`records` or `alternativeRecords`) as table
/// lines.
fn records(d: &Value, field: &str) -> Vec<String> {
    let mut rows = vec![["TYPE", "NAME", "VALUE"].map(String::from).to_vec()];
    for r in d.get(field).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]) {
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
