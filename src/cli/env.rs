//! `zarpa env` arguments and dispatch to `zarpa_cli::commands::env`.
use crate::ENDPOINT_HELP;
use clap::Subcommand;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use zarpa_cli::commands::CliEnv;
use zarpa_cli::commands::env::{self as envcmd, EnvAction, EnvArgs};
use zarpa_cli::commands::env_generate::GenerateOpts;

/// Flags every `zarpa env` subcommand takes.
#[derive(clap::Args)]
pub struct EnvTarget {
    /// The site's variable (default: where zarpa.json declares it, else the site).
    #[arg(long, conflicts_with = "function")]
    site: Option<String>,
    /// The function's variable.
    #[arg(long)]
    function: Option<String>,
    /// Project folder.
    #[arg(long, default_value = ".")]
    dir: PathBuf,
    /// Project id (overrides .zarpa/project.json).
    #[arg(long)]
    project: Option<String>,
    #[arg(long, help = ENDPOINT_HELP)]
    endpoint: Option<String>,
    /// Names and states as JSON (never values).
    #[arg(long)]
    json: bool,
}

#[derive(Subcommand)]
pub enum EnvCommand {
    /// Set a variable: type the value at the hidden prompt, or pipe it on stdin.
    Set {
        name: String,
        /// Refused: a value on the command line stays in shell history.
        #[arg(hide = true)]
        value: Option<String>,
        #[command(flatten)]
        target: EnvTarget,
    },
    /// Names, set or missing, secret or public, and where each value comes from.
    List {
        #[command(flatten)]
        target: EnvTarget,
    },
    /// Write the site's public (non-secret) values into .env.local.
    Pull {
        /// Also write ZARPA_ENDPOINT and ZARPA_PROJECT_ID (and the SDK's NEXT_PUBLIC_ZARPA_ENDPOINT and
        /// NEXT_PUBLIC_ZARPA_PROJECT); none of them is secret.
        #[arg(long)]
        with_project: bool,
        #[command(flatten)]
        target: EnvTarget,
    },
    /// Delete a variable.
    Unset {
        name: String,
        #[command(flatten)]
        target: EnvTarget,
    },
    /// Make a secret value on the server; it is never shown (only kind, length and fingerprint).
    Generate {
        name: String,
        /// hex:<N>, base64url:<N>, uuid, password:<N>, ed25519, rsa:<BITS> or apikey (hex32 and base64url32 too);
        /// default: the variable's "generate" in zarpa.json.
        #[arg(long)]
        kind: Option<String>,
        /// The key's scopes, comma-separated (apikey only, required there).
        #[arg(long)]
        scopes: Option<String>,
        /// Keypairs: the variable for the public key (default NAME_PUBLIC).
        #[arg(long)]
        public_name: Option<String>,
        /// Replace an existing value (asks you to type the name; an agent's request waits for approval).
        #[arg(long)]
        overwrite: bool,
        /// Confirm --overwrite without typing the name (required without a terminal).
        #[arg(long, requires = "overwrite")]
        yes: bool,
        #[command(flatten)]
        target: EnvTarget,
    },
}

impl EnvCommand {
    /// The `--endpoint` this run uses.
    pub fn endpoint(&self) -> &Option<String> {
        match self {
            EnvCommand::Set { target, .. }
            | EnvCommand::List { target }
            | EnvCommand::Pull { target, .. }
            | EnvCommand::Unset { target, .. }
            | EnvCommand::Generate { target, .. } => &target.endpoint,
        }
    }
}

/// Runs `zarpa env`.
pub fn run(action: EnvCommand, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let (action, t) = match action {
        EnvCommand::Set { name, value, target } => (EnvAction::Set { name, value_on_argv: value.is_some() }, target),
        EnvCommand::List { target } => (EnvAction::List, target),
        EnvCommand::Pull { with_project: false, target } => (EnvAction::Pull, target),
        EnvCommand::Pull { with_project: true, target } => (EnvAction::PullWithProject, target),
        EnvCommand::Unset { name, target } => (EnvAction::Unset { name }, target),
        EnvCommand::Generate { name, kind, scopes, public_name, overwrite, yes, target } => {
            (EnvAction::Generate(GenerateOpts { name, kind, scopes, public_name, overwrite, yes }), target)
        }
    };
    let stdin = std::io::stdin();
    let tty = stdin.is_terminal();
    let args = EnvArgs {
        action,
        site: t.site,
        function: t.function,
        dir: t.dir,
        project: t.project,
        endpoint: t.endpoint,
        json: t.json,
        tty,
    };
    envcmd::run(&args, CliEnv::from_process(), &mut stdin.lock(), out, err)
}
