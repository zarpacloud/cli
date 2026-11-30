//! `zarpa`: create and check Zarpa projects from templates.
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;
use zarpa_cli::commands::validate;
use zarpa_cli::exit;

#[derive(Parser)]
#[command(name = "zarpa", version, about = "Create and check Zarpa projects from templates")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check a zarpa.json template manifest.
    Validate {
        /// Manifest to check.
        #[arg(default_value = validate::DEFAULT_PATH)]
        path: PathBuf,
    },
    /// List the available templates.
    Templates,
    /// Create a project from a template.
    Init,
    /// Apply a template's schema to its project.
    Deploy,
    /// Check a project for common security mistakes.
    Doctor,
}

fn main() -> ExitCode {
    // clap exits with 2 on usage errors and 0 for --help / --version.
    let cli = Cli::parse();
    let code = match cli.command {
        Command::Validate { path } => {
            validate::run(&path, &mut std::io::stdout().lock(), &mut std::io::stderr().lock())
        }
        Command::Templates => not_yet("templates"),
        Command::Init => not_yet("init"),
        Command::Deploy => not_yet("deploy"),
        Command::Doctor => not_yet("doctor"),
    };
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

fn not_yet(command: &str) -> i32 {
    eprintln!("zarpa {command}: not implemented yet");
    exit::RUNTIME
}
