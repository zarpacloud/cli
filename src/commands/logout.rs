//! `zarpa logout [--endpoint] [--local] [--json]`: revokes the saved login
//! on the engine (the token and every key it minted), then forgets it on
//! this machine. When the engine cannot be reached the login is kept, so
//! the revocation can be retried; `--local` forgets it anyway (then revoke
//! it on the console's Tokens page).
use super::{CliEnv, Failure, runtime, trusted_endpoint, usage};
use crate::auth::{self, Revoked, store};
use crate::exit;
use crate::http::Http;
use crate::term;
use serde_json::json;
use std::io::Write;

/// Parsed `zarpa logout` flags.
#[derive(Debug, Clone, Default)]
pub struct LogoutArgs {
    pub endpoint: Option<String>,
    /// Forget the login here even when the engine cannot revoke it.
    pub local: bool,
    pub json: bool,
}

pub fn run(args: &LogoutArgs, env: CliEnv, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    super::finish("logout", logout(args, &env, out, err), err)
}

fn logout(args: &LogoutArgs, env: &CliEnv, out: &mut dyn Write, err: &mut dyn Write) -> Result<i32, Failure> {
    let endpoint = trusted_endpoint(args.endpoint.as_deref(), env)?.endpoint;
    let config_dir = env.config_dir.clone().ok_or_else(|| usage("cannot find your user config folder"))?;
    let saved = store::get(&config_dir, &endpoint).map_err(|e| runtime(format!("{e:#}")))?;
    let Some((token, meta)) = saved else {
        let msg = format!("no saved login for {endpoint}");
        if args.json {
            writeln!(out, "{}", json!({"ok": true, "endpoint": endpoint.base(), "loggedOut": false}))
                .map_err(runtime)?;
        } else {
            writeln!(out, "{msg}; nothing to do").map_err(runtime)?;
        }
        return Ok(exit::OK);
    };
    let revoked = match auth::revoke_self(&Http::new(), &endpoint, &token) {
        Ok(r) => Some(r),
        Err(e) if args.local => {
            let _ = writeln!(
                err,
                "warning: the engine did not revoke token {} ({e}); revoke it on the console's Tokens page",
                term::line(&meta.token_id)
            );
            None
        }
        Err(e) => {
            return Err(runtime(format!(
                "could not revoke token {} on {endpoint}: {e}. Your login is kept so you can run zarpa logout again; \
                 zarpa logout --local forgets it here only (then revoke it on the console's Tokens page)",
                term::line(&meta.token_id)
            )));
        }
    };
    store::delete(&config_dir, &endpoint).map_err(|e| runtime(format!("{e:#}")))?;
    if args.json {
        let state = match revoked {
            Some(Revoked::Now) => "revoked",
            Some(Revoked::AlreadyInvalid) => "already_invalid",
            None => "not_revoked",
        };
        let v = json!({"ok": true, "endpoint": endpoint.base(), "loggedOut": true, "tokenId": meta.token_id, "revocation": state});
        writeln!(out, "{v}").map_err(runtime)?;
    } else {
        let what = match revoked {
            Some(Revoked::Now) => "revoked on the engine, with the keys it minted,",
            Some(Revoked::AlreadyInvalid) => "already expired or revoked on the engine, and",
            None => "NOT revoked on the engine, but",
        };
        writeln!(
            out,
            "Logged out of {endpoint}: token {} {what} removed from this machine.",
            term::line(&meta.token_id)
        )
        .map_err(runtime)?;
    }
    if env.token_endpoint.is_none() && env.token.is_ok() {
        let _ = writeln!(err, "note: ZARPA_TOKEN is still set in this shell");
    }
    Ok(exit::OK)
}
