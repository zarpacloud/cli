//! `zarpa site subdomain`: the site's chosen label on the engine's site
//! domain (`<label>.onzarpa.com`), next to its default address, which
//! always stays.
//!
//! - `zarpa site subdomain` prints the status: the chosen address, the
//!   default address, the renames left in the window and the
//!   organization's count.
//! - `zarpa site subdomain <label>` chooses the label. The first choice is
//!   free; later ones count against the site's renames. A label given up or
//!   renamed away is held for the organization for 30 days.
//! - `zarpa site subdomain --check <label>` says whether the label is free
//!   (exit 0) or not (exit 1).
//! - `zarpa site subdomain --release` gives the chosen label up.
//!
//! With `--json`, success prints the engine's object on stdout, and an
//! error prints `{"error": {type, message, fix?, limit?}}` on stdout.
//! Exit codes: 0 ok, 1 runtime error (or `--check` of a taken label),
//! 2 usage (a bad label, no site), 3 the engine does not host sites.
use super::hosting::{self, s, with_engine_port};
use super::{CliEnv, Failure, project_target, read_manifest, usage, vouch_explicit};
use crate::capabilities;
use crate::console::{ConsoleApi, seg};
use crate::endpoint::Endpoint;
use crate::exit;
use crate::http::ApiError;
use crate::manifest::Mode;
use crate::project::{KeySource, Method, ProjectApi};
use crate::subdomain::normalize_label;
use crate::term;
use serde_json::{Value, json};
use std::io::Write;
use std::path::PathBuf;

/// What `zarpa site subdomain` does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubdomainAction {
    /// The status of the site's chosen label.
    Show,
    /// Choose this label (already checked by the caller).
    Choose(String),
    /// Whether this label is free.
    Check(String),
    /// Give the chosen label up.
    Release,
}

/// Parsed flags.
#[derive(Debug, Clone)]
pub struct SubdomainArgs {
    pub action: SubdomainAction,
    /// Site id (default: the `site` of zarpa.json).
    pub site: Option<String>,
    pub dir: PathBuf,
    pub endpoint: Option<String>,
    pub project: Option<String>,
    pub json: bool,
}

/// A failure with what an agent needs to act on it.
#[derive(Debug)]
struct Problem {
    code: i32,
    kind: String,
    message: String,
    /// The fix as JSON and as its `Fix:` line.
    fix: Option<Box<(Value, String)>>,
    limit: Option<Box<Value>>,
}

impl From<Failure> for Problem {
    fn from(Failure(code, message): Failure) -> Problem {
        Problem { code, kind: "subdomain_failed".into(), message, fix: None, limit: None }
    }
}

impl From<ApiError> for Problem {
    fn from(e: ApiError) -> Problem {
        let fix = e.fix.clone().zip(e.fix_line()).map(Box::new);
        let limit = e.limit.clone().map(Box::new);
        Problem { code: exit::RUNTIME, kind: e.kind.clone(), message: e.message.clone(), fix, limit }
    }
}

/// Runs `zarpa site subdomain`.
pub fn run(args: &SubdomainArgs, env: CliEnv, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    match subdomain(args, env, out, err) {
        Ok(code) => code,
        Err(p) => report(args.json, p, out, err),
    }
}

fn report(json: bool, p: Problem, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    // Nothing left to report to if the streams are closed.
    if json {
        let mut e = json!({"type": p.kind, "message": p.message});
        if let Some(f) = &p.fix {
            e["fix"] = f.0.clone();
        }
        if let Some(limit) = &p.limit {
            e["limit"] = (**limit).clone();
        }
        let _ = writeln!(out, "{}", json!({ "error": e }));
    } else {
        let _ = writeln!(err, "zarpa site subdomain: {}", term::text(&p.message));
        if let Some(f) = &p.fix {
            let _ = writeln!(err, "{}", term::line(&f.1));
        }
    }
    p.code
}

fn subdomain(args: &SubdomainArgs, env: CliEnv, out: &mut dyn Write, err: &mut dyn Write) -> Result<i32, Problem> {
    // A label is checked before anything is sent.
    let label =
        match &args.action {
            SubdomainAction::Choose(l) | SubdomainAction::Check(l) => Some(normalize_label(l).map_err(|m| {
                Problem { code: exit::USAGE, kind: "domain_invalid".into(), message: m, fix: None, limit: None }
            })?),
            SubdomainAction::Show | SubdomainAction::Release => None,
        };
    let site_id = match &args.site {
        Some(id) => id.clone(),
        None => read_manifest(&args.dir.join("zarpa.json"), Mode::Project)?
            .site
            .map(|s| s.id)
            .ok_or_else(|| usage("zarpa.json declares no site; pass --site <id>"))?,
    };
    let target = project_target(&args.dir, args.endpoint.as_deref(), args.project.as_deref(), &env)?;
    let token = env.token_for(&target.endpoint).map_err(|e| usage(format!("{e:#}")))?;
    let caps = capabilities::fetch_with_warnings(&target.endpoint, err)?;
    if !caps.features.contains("sites") {
        return Err(Failure(
            exit::MISSING_CAPABILITIES,
            format!("the engine at {} does not host sites", target.endpoint),
        )
        .into());
    }
    let writes = matches!(args.action, SubdomainAction::Choose(_) | SubdomainAction::Release);
    let console = ConsoleApi::new(target.endpoint.clone(), token);
    if writes {
        vouch_explicit(&console, &target, &args.dir, env.config_dir.as_deref(), out, err)?;
    }
    let api = ProjectApi::new(
        target.endpoint.clone(),
        target.project.clone(),
        KeySource::Session(console, target.project.clone()),
    );
    if writes {
        hosting::require_scope(&api, "sites.write")?;
    }
    let base = format!("/sites/{}/subdomain", seg(&site_id).map_err(|e| usage(e.message))?);
    let mut answer = match (&args.action, &label) {
        (SubdomainAction::Choose(_), Some(l)) => api.call(Method::PUT, &base, &json!({ "label": l }))?,
        (SubdomainAction::Release, _) => api.delete_answer(&base)?.unwrap_or(Value::Null),
        (SubdomainAction::Check(_), Some(l)) => {
            api.get_query(&format!("{base}/availability"), &[("label", l.clone())])?
        }
        _ => api.get_query(&base, &[])?,
    };
    // A release answered without a body: read the status back.
    if answer.is_null() {
        answer = api.get_query(&base, &[])?;
    }
    let endpoint = &target.endpoint;
    let available = answer["available"].as_bool().unwrap_or(false);
    if args.json {
        writeln!(out, "{answer}").map_err(|e| Failure(exit::RUNTIME, e.to_string()))?;
    } else {
        write_human(&site_id, &args.action, &answer, endpoint, out)?;
    }
    Ok(match args.action {
        SubdomainAction::Check(_) if !available => exit::RUNTIME,
        _ => exit::OK,
    })
}

/// The human answer: the status lines, or what a check found.
fn write_human(
    site_id: &str,
    action: &SubdomainAction,
    v: &Value,
    endpoint: &Endpoint,
    out: &mut dyn Write,
) -> Result<(), Failure> {
    let io = |e: std::io::Error| Failure(exit::RUNTIME, e.to_string());
    if let SubdomainAction::Check(_) = action {
        let label = term::line(s(v, "label"));
        if v["available"].as_bool().unwrap_or(false) {
            writeln!(out, "{label}: available").map_err(io)?;
        } else {
            writeln!(out, "{label}: not available ({}): {}", term::line(s(v, "reason")), term::text(s(v, "message")))
                .map_err(io)?;
        }
        return Ok(());
    }
    let url = match v["url"].as_str() {
        Some(u) if !u.is_empty() => term::line(&with_engine_port(u, endpoint)),
        _ => "no chosen label".into(),
    };
    writeln!(out, "site {}: {url}", term::line(site_id)).map_err(io)?;
    let default = with_engine_port(s(v, "defaultUrl"), endpoint);
    writeln!(out, "  default: {}", term::line(&default)).map_err(io)?;
    let r = &v["renames"];
    let renames = match r["limit"].as_i64() {
        Some(limit) => format!(
            "{} of {limit} in {} days, {} left",
            r["used"].as_i64().unwrap_or(0),
            r["windowDays"].as_i64().unwrap_or(30),
            r["remaining"].as_i64().unwrap_or(0)
        ),
        None => format!("{} used, no limit", r["used"].as_i64().unwrap_or(0)),
    };
    writeln!(out, "  renames: {renames}").map_err(io)?;
    let org = &v["organization"];
    let orgs = match org["limit"].as_i64() {
        Some(limit) => format!("{} of {limit} labels", org["used"].as_i64().unwrap_or(0)),
        None => format!("{} labels, no limit", org["used"].as_i64().unwrap_or(0)),
    };
    writeln!(out, "  organization: {orgs}").map_err(io)?;
    if let Some(days) = v["holdDays"].as_i64() {
        writeln!(out, "  a label given up or renamed away is held {days} days").map_err(io)?;
    }
    Ok(())
}
