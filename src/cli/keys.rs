//! `zarpa keys` arguments and dispatch to `zarpa_cli::commands::keys`.
use crate::ENDPOINT_HELP;
use clap::Subcommand;
use std::io::Write;
use std::path::PathBuf;
use zarpa_cli::commands::CliEnv;
use zarpa_cli::commands::keys::{self, KeysArgs};

#[derive(Subcommand)]
pub enum KeysCommand {
    /// Create a project API key and write it into an env file, never on screen.
    Create {
        /// The key's name.
        #[arg(long)]
        name: String,
        /// Comma-separated scopes (the fewest the app needs).
        #[arg(long)]
        scopes: String,
        /// The file to write the key into (mode 0600, added to .gitignore); required: the key is never printed.
        #[arg(long)]
        env_file: Option<PathBuf>,
        /// The variable name.
        #[arg(long, default_value = keys::DEFAULT_VAR)]
        var: String,
        /// Lifetime in days, such as 90d (default 90d).
        #[arg(long)]
        expires: Option<String>,
        /// Project folder.
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Project id (overrides .zarpa/project.json).
        #[arg(long)]
        project: Option<String>,
        #[arg(long, help = ENDPOINT_HELP)]
        endpoint: Option<String>,
        /// Name, scopes, expiry and fingerprint as JSON (never the key).
        #[arg(long)]
        json: bool,
    },
}

impl KeysCommand {
    /// The `--endpoint` this run uses.
    pub fn endpoint(&self) -> &Option<String> {
        match self {
            KeysCommand::Create { endpoint, .. } => endpoint,
        }
    }
}

/// Runs `zarpa keys`.
pub fn run(action: KeysCommand, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    match action {
        KeysCommand::Create { name, scopes, env_file, var, expires, dir, project, endpoint, json } => {
            let args = KeysArgs {
                name,
                scopes,
                env_file,
                var: Some(var),
                expires,
                dir,
                project,
                endpoint,
                json,
                git: zarpa_cli::git::Git::system(),
            };
            keys::run(&args, CliEnv::from_process(), out, err)
        }
    }
}
