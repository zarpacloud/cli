//! `zarpa github`: deploy a site (or a function) from a GitHub repository.
//!
//! - `status`: the link (repository, branch, folder) and the last runs.
//! - `connect [--repo owner/name] [--branch B] [--root DIR] [--no-previews]
//!   [--silent]`: links the site to the repository (defaults from `git`:
//!   the `origin` remote, the current branch and folder). Connecting the
//!   GitHub account itself is done once by a person in the console.
//! - `disconnect`: unlinks; what is published stays online.
//! - `deploy [--branch B] [--no-wait]`: deploys the tip of the branch now.
//!
//! The target is `--site ID` or `--function ID` (default: the site of
//! `zarpa.json`). The commands are declared here; the engine calls come with
//! the CLI lane (E2). Until then every subcommand says it is not available
//! and exits 3, like an engine without the `github-deploy` capability.
use super::CliEnv;
use crate::exit;
use std::io::Write;
use std::path::PathBuf;

/// The capability an engine announces when it deploys from GitHub.
pub const CAPABILITY: &str = "github-deploy";

/// What `zarpa github` acts on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GithubTarget {
    /// `--site ID`; `None`: the site of `zarpa.json`.
    Site(Option<String>),
    /// `--function ID`.
    Function(String),
}

/// What to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GithubAction {
    Status,
    Connect { repo: Option<String>, branch: Option<String>, root: Option<String>, previews: bool, silent: bool },
    Disconnect,
    Deploy { branch: Option<String>, wait: bool },
}

/// Parsed flags.
#[derive(Debug, Clone)]
pub struct GithubArgs {
    pub action: GithubAction,
    pub target: GithubTarget,
    pub dir: PathBuf,
    pub project: Option<String>,
    pub endpoint: Option<String>,
    pub json: bool,
}

/// Runs the command with what it reads from outside the project (`env`);
/// returns the exit code.
pub fn run(args: &GithubArgs, env: CliEnv, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let _ = env;
    let message = "deploying from GitHub is not available in this version of zarpa yet";
    // Nothing left to report to if the streams are closed. `--json` errors
    // go to stdout as `{"error": {...}}`, like `zarpa domains`.
    if args.json {
        let e = serde_json::json!({"error": {"type": "general_service_disabled", "message": message}});
        let _ = writeln!(out, "{e}");
    } else {
        let _ = writeln!(err, "zarpa github: {message}");
    }
    exit::MISSING_CAPABILITIES
}
