//! `zarpa usage [--org <id>] [--project <id>] [--json]`: the organization's
//! monthly usage against its limits, with the renewal date, and what to do
//! about a resource that stopped. It informs: the exit code is 0 even when
//! something stopped (1 only when the engine cannot be asked).
use super::{CliEnv, Failure, finish, runtime, trusted_endpoint, usage as usage_error};
use crate::console::ConsoleApi;
use crate::envfile::ProjectFile;
use crate::exit;
use crate::term;
use crate::usage::{self, Usage};
use std::io::Write;
use std::path::PathBuf;

/// Parsed `zarpa usage` flags.
#[derive(Debug, Clone, Default)]
pub struct UsageArgs {
    /// Organization id (default: the linked project's, else the token's).
    pub org: Option<String>,
    /// A project id: its organization's usage (monthly limits are per organization).
    pub project: Option<String>,
    /// Folder whose `.zarpa/project.json` names the organization.
    pub dir: PathBuf,
    pub endpoint: Option<String>,
    /// The engine's answer as it is.
    pub json: bool,
}

pub fn run(args: &UsageArgs, env: CliEnv, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    finish("usage", usage_cmd(args, &env, out), err)
}

fn usage_cmd(args: &UsageArgs, env: &CliEnv, out: &mut dyn Write) -> Result<i32, Failure> {
    let trusted = trusted_endpoint(args.endpoint.as_deref(), env)?;
    let endpoint = trusted.endpoint;
    let token = env.token_for(&endpoint).map_err(|e| usage_error(format!("{e:#}")))?;
    let console = ConsoleApi::new(endpoint.clone(), token);
    // Read-only: the organization only selects what to show; the engine
    // checks that the token belongs to it.
    let file = ProjectFile::read(&args.dir)
        .ok()
        .flatten()
        .filter(|f| crate::endpoint::Endpoint::parse(&f.endpoint).ok().as_ref() == Some(&endpoint));
    let org = match (&args.org, &args.project, file) {
        (Some(o), _, _) => o.clone(),
        (None, Some(p), _) => {
            console
                .get_project(p)
                .map_err(runtime)?
                .ok_or_else(|| {
                    runtime(format!("project {} does not exist (or this token cannot reach it)", term::line(p)))
                })?
                .org_id
        }
        (None, None, Some(f)) => f.org_id,
        (None, None, None) => console.me().map_err(runtime)?.org_id,
    };
    let body = console.usage_now(&org).map_err(runtime)?;
    let io = |e: std::io::Error| runtime(e);
    if args.json {
        writeln!(out, "{body}").map_err(io)?;
    }
    let u = Usage::parse(&body).ok_or_else(|| runtime("the engine's usage answer has an unknown shape"))?;
    usage::remember(env, &endpoint, &org, &u, time::OffsetDateTime::now_utc());
    if !args.json {
        usage::render(&org, &u, out).map_err(io)?;
    }
    Ok(exit::OK)
}
