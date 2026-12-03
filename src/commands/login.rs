//! `zarpa login [--endpoint] [--no-browser] [--scopes …] [--project <id>]…
//! [--days N] [--json]`: a browser approval instead of a pasted token.
//!
//! The CLI starts a device-code login, prints the address and the code
//! (and opens the browser unless `--no-browser`), and waits while the
//! person checks the code and approves in the console. The agent token it
//! receives is saved in the OS credential store (else a private file), the
//! endpoint becomes the trusted one, and the previous login for that engine
//! is revoked. The token is never printed, not even with `--json`, where
//! the first line is `{"verificationUri", "userCode", "expiresIn"}` (so an
//! agent can relay it) and the last one the result.
use super::{CliEnv, Failure, runtime, trusted_endpoint, usage};
use crate::auth::device::{self, Intent, LoginError, Request};
use crate::auth::store::{self, Store};
use crate::auth::{self, Revoked};
use crate::envfile::UserConfig;
use crate::exit;
use crate::fixhint::{self, Fix};
use crate::http::Http;
use crate::term;
use serde_json::json;
use std::io::Write;
use std::time::Duration;

/// Parsed `zarpa login` flags.
#[derive(Debug, Clone)]
pub struct LoginArgs {
    pub endpoint: Option<String>,
    pub no_browser: bool,
    /// Empty: `read, write, doctor, deploy` (the person may lower them).
    pub scopes: Vec<String>,
    /// Empty: this folder's linked project, else a narrow request where the
    /// person picks the projects on the approval page.
    pub projects: Vec<String>,
    /// Ask for every project the member reaches (explicit, never implied).
    pub all_projects: bool,
    /// The folder whose linked project a narrow login asks for.
    pub dir: std::path::PathBuf,
    pub days: Option<u32>,
    pub json: bool,
    /// `ZARPA_CREDENTIALS_STORE`.
    pub store: Option<String>,
    /// How the CLI waits between polls (tests return at once).
    pub sleep: fn(Duration),
}

impl Default for LoginArgs {
    fn default() -> LoginArgs {
        LoginArgs {
            endpoint: None,
            no_browser: false,
            scopes: Vec::new(),
            projects: Vec::new(),
            all_projects: false,
            dir: std::path::PathBuf::from("."),
            days: None,
            json: false,
            store: None,
            sleep: std::thread::sleep,
        }
    }
}

pub fn run(args: &LoginArgs, env: CliEnv, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    match login(args, &env, out, err) {
        Ok(code) => code,
        Err((Failure(code, message), fix)) => {
            if args.json {
                let kind = fix.as_ref().map_or("login_failed", |f| f.id);
                let _ = writeln!(out, "{}", fixhint::error_json(kind, &message, fix.as_ref()));
            } else {
                let _ = writeln!(err, "zarpa login: {}", term::text(&message));
                if let Some(f) = fix {
                    let _ = writeln!(err, "{}", f.human());
                }
            }
            code
        }
    }
}

type Outcome = Result<i32, (Failure, Option<Fix>)>;

fn plain(f: Failure) -> (Failure, Option<Fix>) {
    (f, None)
}

fn login(args: &LoginArgs, env: &CliEnv, out: &mut dyn Write, err: &mut dyn Write) -> Outcome {
    let endpoint = trusted_endpoint(args.endpoint.as_deref(), env).map_err(plain)?.endpoint;
    let config_dir = env.config_dir.clone().ok_or_else(|| {
        plain(usage("cannot find your user config folder, where zarpa keeps your login; set HOME or XDG_CONFIG_HOME"))
    })?;
    let mut req = Request {
        intent: Intent::Login,
        project_ids: args.projects.clone(),
        all_projects: args.all_projects,
        ..Request::default()
    };
    if req.project_ids.is_empty() && !req.all_projects {
        // Narrow by default: the project this folder is linked to, when the
        // user's own proof vouches for it on this engine.
        if let Some(p) = linked_project(&args.dir, &endpoint, env) {
            req.project_ids = vec![p];
        }
    }
    if !args.scopes.is_empty() {
        req.scopes = args.scopes.iter().flat_map(|s| s.split(',')).map(|s| s.trim().to_string()).collect();
        req.scopes.retain(|s| !s.is_empty());
        req.scopes.dedup();
    }
    if let Some(d) = args.days {
        req.days = d;
    }
    req.check().map_err(|m| plain(usage(m)))?;
    let saved = device_login(&endpoint, &config_dir, &req, args, out, err)?;
    let (granted, target, old_revoked) = (saved.granted, saved.store, saved.previous_revoked);

    let m = &granted.meta;
    if args.json {
        let result = json!({
            "ok": true,
            "endpoint": endpoint.base(),
            "org": {"id": m.org_id, "name": m.org_name},
            "tokenId": m.token_id,
            "scopes": m.scopes,
            "projectIds": m.project_ids,
            "expiresAt": m.expires_at,
            "store": target.kind().as_str(),
            "previousRevoked": old_revoked,
        });
        writeln!(out, "{result}").map_err(|e| plain(runtime(e)))?;
    } else {
        let org = m
            .org_name
            .as_deref()
            .map_or_else(|| term::line(&m.org_id), |n| format!("{} ({})", term::line(n), term::line(&m.org_id)));
        let projects = if m.project_ids.is_empty() {
            "every project you reach".to_string()
        } else {
            m.project_ids.iter().map(|p| term::line(p)).collect::<Vec<_>>().join(", ")
        };
        let lines = [
            format!("Logged in to {org} on {endpoint}."),
            format!("Token {} · scopes {} · projects: {projects}", term::line(&m.token_id), m.scopes.join(", ")),
            format!("Expires {}. Saved in {}.", term::line(&m.expires_at), target.describe()),
        ];
        for l in lines {
            writeln!(out, "{l}").map_err(|e| plain(runtime(e)))?;
        }
        if old_revoked == Some(true) {
            let _ = writeln!(out, "Your previous login on this engine was revoked.");
        }
    }
    if env.token.is_ok() && env.token_endpoint.is_none() {
        let _ = writeln!(
            err,
            "note: ZARPA_TOKEN is set in this shell and is used before this login; unset it to use the login"
        );
    }
    Ok(exit::OK)
}

/// The project `.zarpa/project.json` names in `dir`, when it is for
/// `endpoint` and the user's proof (outside the folder) vouches for it.
fn linked_project(dir: &std::path::Path, endpoint: &crate::endpoint::Endpoint, env: &CliEnv) -> Option<String> {
    let file = crate::envfile::ProjectFile::read(dir).ok()??;
    if file.pending || crate::endpoint::Endpoint::parse(&file.endpoint).ok().as_ref() != Some(endpoint) {
        return None;
    }
    let proofs = crate::proof::Proofs::new(env.config_dir.as_deref()?);
    proofs.vouches(&file.project_id, &file.org_id, endpoint, dir).ok()?.then_some(file.project_id)
}

/// A login done and saved, for `login` and `link`.
pub(crate) struct Saved {
    pub granted: device::Granted,
    pub store: Store,
    /// `Some(true)` when an earlier login on this engine was revoked.
    pub previous_revoked: Option<bool>,
}

/// Runs the device login for `req` and saves its token (store chosen as
/// `args.store` says), trusts the endpoint, and revokes the previous login
/// on that engine. The token is never printed.
pub(crate) fn device_login(
    endpoint: &crate::endpoint::Endpoint,
    config_dir: &std::path::Path,
    req: &Request,
    args: &LoginArgs,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<Saved, (Failure, Option<Fix>)> {
    let endpoint = endpoint.clone();
    let config_dir = config_dir.to_path_buf();
    // Chosen before the person approves: a store that cannot work fails now.
    let target = Store::detect(&config_dir, args.store.as_deref()).map_err(|e| plain(usage(format!("{e:#}"))))?;
    let previous = store::get(&config_dir, &endpoint).ok().flatten();

    let http = Http::new();
    let mut sleep = args.sleep;
    let mut io = device::Io { out: &mut *out, err: &mut *err, json: args.json, sleep: &mut sleep };
    let granted = device::login(&http, &endpoint, req, !args.no_browser, &mut io).map_err(|e| match e {
        LoginError::Expired => (
            Failure(exit::RUNTIME, e.to_string()),
            Some(Fix::relogin("device_code_expired", "start the login again and approve it within 10 minutes")),
        ),
        LoginError::Denied => (
            Failure(exit::RUNTIME, e.to_string()),
            Some(Fix::relogin("device_access_denied", "start the login again if the denial was a mistake")),
        ),
        LoginError::Api(a) => (runtime(format!("{a}")), None),
    })?;

    target.put(&endpoint, &granted.token, granted.meta.clone()).map_err(|e| {
        // The new token is not saved: revoke it rather than leave it live.
        let _ = auth::revoke_self(&http, &endpoint, &granted.token);
        plain(runtime(format!("{e:#}")))
    })?;
    // Logging in to an engine is the explicit act that makes it trusted.
    let mut config = UserConfig::read(&config_dir).map_err(|e| plain(runtime(format!("{e:#}"))))?;
    if config.endpoint.as_deref() != Some(endpoint.base()) {
        config.endpoint = Some(endpoint.base().to_string());
        config.write(&config_dir).map_err(|e| plain(runtime(format!("{e:#}"))))?;
    }
    // One token per engine: the previous login is revoked on the engine.
    let mut old_revoked = None;
    if let Some((old, old_meta)) = previous.filter(|(old, _)| *old != granted.token) {
        let r = auth::revoke_self(&http, &endpoint, &old);
        if let Err(e) = &r {
            let _ = writeln!(
                err,
                "warning: could not revoke your previous login (token {}): {e}; revoke it on the console's Tokens page",
                term::line(&old_meta.token_id)
            );
        }
        old_revoked = Some(r.is_ok_and(|r| matches!(r, Revoked::Now | Revoked::AlreadyInvalid)));
    }

    Ok(Saved { granted, store: target, previous_revoked: old_revoked })
}
