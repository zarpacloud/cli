//! `zarpa`: create and check Zarpa projects from templates.
use clap::{Parser, Subcommand};
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use zarpa_cli::commands::site::{SiteAction, SiteArgs};
use zarpa_cli::commands::{CliEnv, deploy, doctor, init, mcp, site, templates, validate};
use zarpa_cli::locale::Locale;
use zarpa_cli::manifest::Mode;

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
    /// Check a zarpa.json manifest (a project's own file, or a template with --template).
    Validate {
        /// Manifest to check.
        #[arg(default_value = validate::DEFAULT_PATH)]
        path: PathBuf,
        /// Check it as a template: id, name, description, category, accent, requires and app are required.
        #[arg(long)]
        template: bool,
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
    /// Deploy to the project: the schema (additive only, then the doctor), the functions
    /// and/or the site (static or with a server) of zarpa.json. Needs a token with the deploy scope for code.
    Deploy {
        /// Apply the collections, attributes, indexes and buckets of zarpa.json.
        #[arg(long)]
        schema: bool,
        /// Create or update the functions of zarpa.json, upload each `path`, wait for the build.
        #[arg(long)]
        functions: bool,
        /// Publish the site of zarpa.json: the source, built by the engine, or --prebuilt.
        #[arg(long)]
        site: bool,
        /// With --site (static only): a finished build (inside the project folder) to upload as it is.
        #[arg(long, value_name = "DIR", requires = "site")]
        prebuilt: Option<PathBuf>,
        /// With --site: upload and build, but keep the active deployment (prints the preview host).
        #[arg(long, requires = "site")]
        preview: bool,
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
    /// Sites: list deployments, roll back, open the site.
    Site {
        #[command(subcommand)]
        action: SiteCommand,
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

/// Flags every `zarpa site` subcommand takes.
#[derive(clap::Args)]
struct SiteTarget {
    /// Site id (default: the site of zarpa.json).
    #[arg(long)]
    site: Option<String>,
    /// Project folder.
    #[arg(long, default_value = ".")]
    dir: PathBuf,
    /// Project id (overrides .zarpa/project.json).
    #[arg(long)]
    project: Option<String>,
    #[arg(long, help = ENDPOINT_HELP)]
    endpoint: Option<String>,
}

#[derive(Subcommand)]
enum SiteCommand {
    /// The site's address and its deployments, newest first.
    List {
        #[command(flatten)]
        target: SiteTarget,
    },
    /// Activate the previous ready deployment (or --to <id>); only a pointer moves.
    Rollback {
        /// Deployment to activate.
        #[arg(long)]
        to: Option<String>,
        #[command(flatten)]
        target: SiteTarget,
    },
    /// Print and open the site's address (or a deployment's preview address).
    Open {
        /// Open this deployment's preview host instead.
        #[arg(long)]
        deployment: Option<String>,
        /// Only print the address.
        #[arg(long)]
        no_browser: bool,
        #[command(flatten)]
        target: SiteTarget,
    },
}

fn main() -> ExitCode {
    // clap exits with 2 on usage errors and 0 for --help / --version.
    let cli = Cli::parse();
    let (mut out, mut err) = (std::io::stdout().lock(), std::io::stderr().lock());
    let code = match cli.command {
        Command::Validate { path, template } => {
            let mode = if template { Mode::Template } else { Mode::Project };
            validate::run(&path, mode, &mut out, &mut err)
        }
        Command::Templates { source, json } => {
            templates::run(&templates::TemplatesArgs { source, json }, Locale::from_env(), &mut out, &mut err)
        }
        Command::Init { template, resume, endpoint, dir, source, project_id, no_install } => init::run(
            &init::InitArgs { template, endpoint, dir, source, project_id, no_install, resume },
            CliEnv::from_process(),
            &mut out,
            &mut err,
        ),
        Command::Deploy { schema, functions, site, prebuilt, preview, dir, endpoint, project } => {
            // Ctrl-C or SIGTERM in the middle of a chunked upload cancels it first.
            zarpa_cli::interrupt::install();
            deploy::run(
                &deploy::DeployArgs {
                    schema,
                    functions,
                    site,
                    prebuilt,
                    preview,
                    dir,
                    endpoint,
                    project,
                    wait: Default::default(),
                },
                CliEnv::from_process(),
                &mut out,
                &mut err,
            )
        }
        Command::Site { action } => {
            let (action, t) = match action {
                SiteCommand::List { target } => (SiteAction::List, target),
                SiteCommand::Rollback { to, target } => (SiteAction::Rollback { to }, target),
                SiteCommand::Open { deployment, no_browser, target } => {
                    (SiteAction::Open { deployment, browser: !no_browser }, target)
                }
            };
            let args = SiteArgs { action, site: t.site, dir: t.dir, endpoint: t.endpoint, project: t.project };
            site::run(&args, CliEnv::from_process(), &mut out, &mut err)
        }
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
