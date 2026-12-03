//! `zarpa whoami [--endpoint] [--offline] [--json]`: which token the CLI
//! uses and what it may do. Online it asks the engine
//! (`GET /agent-tokens/self`); offline, or when the engine cannot be
//! reached, it shows the saved login's details. Never the token itself.
use super::{CliEnv, Failure, runtime, trusted_endpoint, usage};
use crate::auth::{self, Meta, SelfInfo, store};
use crate::exit;
use crate::http::{Http, Secret};
use crate::term;
use serde_json::{Value, json};
use std::io::Write;

/// Parsed `zarpa whoami` flags.
#[derive(Debug, Clone, Default)]
pub struct WhoamiArgs {
    pub endpoint: Option<String>,
    /// Only the saved details; no request.
    pub offline: bool,
    pub json: bool,
}

pub fn run(args: &WhoamiArgs, env: CliEnv, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    super::finish("whoami", whoami(args, &env, out, err), err)
}

/// Where the token came from.
fn source_of(env: &CliEnv, meta: Option<&Meta>) -> &'static str {
    match meta {
        Some(m) => m.store.as_str(),
        None if env.token_endpoint.is_none() => "env",
        None => "unknown",
    }
}

fn whoami(args: &WhoamiArgs, env: &CliEnv, out: &mut dyn Write, err: &mut dyn Write) -> Result<i32, Failure> {
    let endpoint = trusted_endpoint(args.endpoint.as_deref(), env)?.endpoint;
    // ZARPA_TOKEN first, as every command; else this engine's saved login.
    let (token, meta): (Secret, Option<Meta>) = match (&env.token, env.token_endpoint.is_none()) {
        (Ok(t), true) => (t.clone(), None),
        _ => {
            let dir = env.config_dir.as_deref().ok_or_else(|| usage(super::NOT_LOGGED_IN))?;
            match store::get(dir, &endpoint).map_err(|e| runtime(format!("{e:#}")))? {
                Some((t, m)) => (t, Some(m)),
                None => return Err(Failure(exit::RUNTIME, format!("{} (engine {endpoint})", super::NOT_LOGGED_IN))),
            }
        }
    };
    let now = time::OffsetDateTime::now_utc();
    if let Some(n) = meta.as_ref().and_then(|m| m.expiry_notice(endpoint.base(), now)) {
        let _ = writeln!(err, "{n}");
    }
    let source = source_of(env, meta.as_ref());
    let online = if args.offline {
        None
    } else {
        match auth::whoami(&Http::new(), &endpoint, &token) {
            Ok(info) => Some(info),
            Err(e) if e.status == 401 || e.status == 403 => {
                return Err(Failure(
                    exit::RUNTIME,
                    format!(
                        "the engine no longer accepts this token ({e}); it expired or was revoked: run zarpa login"
                    ),
                ));
            }
            Err(e) if meta.is_some() => {
                let _ = writeln!(err, "warning: cannot reach {endpoint} ({e}); showing the saved details");
                None
            }
            Err(e) => return Err(runtime(e)),
        }
    };
    if args.json {
        let login = match (&online, &meta) {
            (Some(i), _) => self_json(i),
            (None, Some(m)) => meta_json(m),
            (None, None) => Value::Null,
        };
        let v = json!({"endpoint": endpoint.base(), "source": source, "online": online.is_some(), "login": login});
        writeln!(out, "{v}").map_err(runtime)?;
        return Ok(exit::OK);
    }
    let from = match source {
        "env" => "ZARPA_TOKEN".to_string(),
        "keychain" => "your login (OS credential store)".into(),
        _ => "your login (credentials file)".into(),
    };
    let lines = match (&online, &meta) {
        (Some(i), _) => vec![
            format!("{endpoint} · token {} ({from})", term::line(&i.id)),
            format!(
                "Organization {}{}",
                term::line(i.org_name.as_deref().unwrap_or(&i.org_id)),
                i.owner.as_deref().map(|o| format!(" · acting as {}", term::line(o))).unwrap_or_default()
                    + &i.role.as_deref().map(|r| format!(" ({})", term::line(r))).unwrap_or_default()
            ),
            format!("Scopes {} · projects: {}", i.scopes.join(", "), projects(&i.project_ids)),
            format!("Expires {}", term::line(i.expires_at.as_deref().unwrap_or("never"))),
        ],
        (None, Some(m)) => vec![
            format!("{endpoint} · token {} ({from}; saved details, not checked online)", term::line(&m.token_id)),
            format!("Organization {}", term::line(m.org_name.as_deref().unwrap_or(&m.org_id))),
            format!("Scopes {} · projects: {}", m.scopes.join(", "), projects(&m.project_ids)),
            format!("Expires {}", term::line(&m.expires_at)),
        ],
        (None, None) => vec![format!("{endpoint} · {from} (not checked online)")],
    };
    for l in lines {
        writeln!(out, "{l}").map_err(runtime)?;
    }
    Ok(exit::OK)
}

fn projects(ids: &[String]) -> String {
    if ids.is_empty() {
        "all you reach".into()
    } else {
        ids.iter().map(|p| term::line(p)).collect::<Vec<_>>().join(", ")
    }
}

fn self_json(i: &SelfInfo) -> Value {
    json!({
        "tokenId": i.id, "name": i.name, "org": {"id": i.org_id, "name": i.org_name},
        "scopes": i.scopes, "projectIds": i.project_ids, "expiresAt": i.expires_at, "owner": i.owner,
        "role": i.role, "source": i.source,
    })
}

fn meta_json(m: &Meta) -> Value {
    json!({
        "tokenId": m.token_id, "org": {"id": m.org_id, "name": m.org_name},
        "scopes": m.scopes, "projectIds": m.project_ids, "expiresAt": m.expires_at,
    })
}
