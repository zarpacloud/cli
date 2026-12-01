//! `zarpa`: create and check Zarpa projects from templates.
use clap::{Parser, Subcommand};
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use zarpa_cli::commands::{CliEnv, deploy, doctor, init, mcp, templates, validate};
use zarpa_cli::locale::Locale;

#[derive(Parser)]
#[command(name = "zarpa", version, about = "Create and check Zarpa projects from templates")]
#[command(after_help = "The agent token is read from ZARPA_TOKEN, never from a flag.")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

/// Engine URL to trust with ZARPA_TOKEN (else ZARPA_ENDPOINT, ~/.config/zarpa/config.json,
/// or https://api.zarpa.run). A .zarpa/project.json naming another engine is refused.
const ENDPOINT_HELP: &str = "Engine URL trusted with ZARPA_TOKEN (else ZARPA_ENDPOINT, ~/.config/zarpa/config.json, \
                             or https://api.zarpa.run)";

#[derive(Subcommand)]
enum Command {
    /// Check a zarpa.json template manifest.
    Validate {
        /// Manifest to check.
        #[arg(default_value = validate::DEFAULT_PATH)]
        path: PathBuf,
    },
    /// List the available templates.
    Templates {
        /// Template folder or .tar.gz URL (else ZARPA_TEMPLATES_SOURCE, else the public repository).
        #[arg(long)]
        source: Option<String>,
        /// Print the index as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Create a project from a template: files, project, schema, demo data and .env.local.
    ///
    /// With --resume, run inside the folder an interrupted init left: it finishes every step
    /// after the project's creation (schema, seed, server key, .env.local, npm, doctor).
    Init {
        /// Template id (see zarpa templates).
        #[arg(long, required_unless_present = "resume")]
        template: Option<String>,
        /// Finish an init that stopped after creating the project (default --dir .).
        #[arg(long)]
        resume: bool,
        #[arg(long, help = ENDPOINT_HELP)]
        endpoint: Option<String>,
        /// Folder for the new app (default ./<template>; . with --resume); must be absent or empty.
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Template folder or .tar.gz URL (else ZARPA_TEMPLATES_SOURCE, else the public repository).
        #[arg(long)]
        source: Option<String>,
        /// Project id (default <template>-<6 random characters>). With --resume: resume this
        /// project on purpose (it must exist; resume never creates one).
        #[arg(long)]
        project_id: Option<String>,
        /// Skip npm install.
        #[arg(long)]
        no_install: bool,
    },
    /// Apply a template's schema to its project (additive only), then run the doctor.
    Deploy {
        /// Apply the collections, attributes, indexes and buckets of zarpa.json.
        #[arg(long)]
        schema: bool,
        /// Project folder with zarpa.json and .zarpa/project.json.
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        #[arg(long, help = ENDPOINT_HELP)]
        endpoint: Option<String>,
        /// Project id (overrides .zarpa/project.json). Also how you choose, once per folder, a
        /// project that zarpa init did not create there: only for a folder you created yourself,
        /// since this folder's zarpa.json is applied to it.
        #[arg(long)]
        project: Option<String>,
    },
    /// Check a project for security mistakes: engine findings and keys in the repo or bundle.
    Doctor {
        /// Project folder.
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Project id (overrides .zarpa/project.json). A one-off read: nothing is recorded.
        #[arg(long)]
        project: Option<String>,
        #[arg(long, help = ENDPOINT_HELP)]
        endpoint: Option<String>,
        /// Print {"findings": [...]} as JSON.
        #[arg(long)]
        json: bool,
    },
    /// MCP server over stdio for AI agents (Claude Code, Codex, Cursor): forwards every
    /// message to the engine's MCP endpoint with ZARPA_TOKEN and adds two local tools,
    /// deploy_dir and doctor_local, that read only below the directory it starts in.
    Mcp {
        #[arg(long, help = ENDPOINT_HELP)]
        endpoint: Option<String>,
        /// Start directory (default: the current one).
        #[arg(long)]
        dir: Option<PathBuf>,
    },
}

fn main() -> ExitCode {
    // clap exits with 2 on usage errors and 0 for --help / --version.
    let cli = Cli::parse();
    let (mut out, mut err) = (std::io::stdout().lock(), std::io::stderr().lock());
    let code = match cli.command {
        Command::Validate { path } => validate::run(&path, &mut out, &mut err),
        Command::Templates { source, json } => {
            templates::run(&templates::TemplatesArgs { source, json }, Locale::from_env(), &mut out, &mut err)
        }
        Command::Init { template, resume, endpoint, dir, source, project_id, no_install } => init::run(
            &init::InitArgs { template, endpoint, dir, source, project_id, no_install, resume },
            CliEnv::from_process(),
            &mut out,
            &mut err,
        ),
        Command::Deploy { schema, dir, endpoint, project } => deploy::run(
            &deploy::DeployArgs { schema, dir, endpoint, project },
            CliEnv::from_process(),
            &mut out,
            &mut err,
        ),
        Command::Mcp { endpoint, dir } => {
            let stdin = std::io::stdin();
            let mut input = stdin.lock();
            mcp::run(&mcp::McpArgs { endpoint, dir }, CliEnv::from_process(), &mut input, &mut out, &mut err)
        }
        Command::Doctor { dir, project, endpoint, json } => doctor::run(
            &doctor::DoctorArgs { dir, project, endpoint, json },
            CliEnv::from_process(),
            &mut out,
            &mut err,
        ),
    };
    let _ = out.flush();
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}
