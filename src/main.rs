//! `zarpa`: create and check Zarpa projects from templates.
use clap::{Parser, Subcommand};
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use zarpa_cli::commands::site::{SiteAction, SiteArgs};
use zarpa_cli::commands::subdomain::{SubdomainAction, SubdomainArgs};
use zarpa_cli::commands::{CliEnv, deploy, doctor, init, login, logout, mcp, site, templates, usage, validate, whoami};
use zarpa_cli::locale::Locale;
use zarpa_cli::manifest::Mode;

#[derive(Parser)]
#[command(name = "zarpa", version, about = "Create and check Zarpa projects from templates")]
#[command(after_help = "Log in once with zarpa login (a browser approval; the token is kept in the OS credential \
                         store, never printed). CI and scripts set ZARPA_TOKEN instead; a token is never a flag.")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

/// Engine URL to trust with the token (else ZARPA_ENDPOINT, ~/.config/zarpa/config.json,
/// or https://api.zarpa.run). A .zarpa/project.json naming another engine is refused.
const ENDPOINT_HELP: &str = "Engine URL trusted with the token (else ZARPA_ENDPOINT, ~/.config/zarpa/config.json, \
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
    /// Log in from a browser: approve this computer in the Zarpa console and the CLI keeps the token.
    ///
    /// Prints an address and a code (and opens the browser): check that the console shows the same
    /// code, then approve. The token is saved in the OS credential store (else ~/.config/zarpa,
    /// mode 0600; ZARPA_CREDENTIALS_STORE=keychain|file forces one) and never printed. Logging in
    /// makes the endpoint the trusted one and revokes your previous login there.
    Login {
        #[arg(long, help = ENDPOINT_HELP)]
        endpoint: Option<String>,
        /// Only print the address; do not open a browser.
        #[arg(long)]
        no_browser: bool,
        /// Scopes to ask for, comma-separated: read, write, doctor, deploy (default all four;
        /// you can lower them when approving).
        #[arg(long, value_delimiter = ',')]
        scopes: Vec<String>,
        /// Limit the token to this project (repeat for more). Default: this folder's linked
        /// project, else the projects you pick when approving.
        #[arg(long = "project")]
        projects: Vec<String>,
        /// Days the token lives (1-90, default 30).
        #[arg(long)]
        days: Option<u32>,
        /// Print the address and code as a JSON line first and the result as JSON last.
        #[arg(long)]
        json: bool,
    },
    /// Set up in one step: log in, give your coding agents the Zarpa skills and MCP server, and
    /// (optionally) link this folder to a project.
    ///
    /// Shows the login it finds (or starts the browser login of zarpa login, same scopes), the
    /// agents found on this computer (their command on PATH or their folder in your home) and the
    /// plan, then asks once. For each agent it writes what zarpa agents install writes in this
    /// folder; for Claude Code and Codex it also runs `claude mcp add --scope user zarpa -- npx -y
    /// @zarpa/cli mcp` and `codex mcp add zarpa -- npx -y @zarpa/cli mcp` when they are installed
    /// (else prints the command). No token goes into any file or command: the server reads your
    /// login. Running it again changes nothing.
    Setup {
        /// Claude Code (skills, .mcp.json, and `claude mcp add` for every folder).
        #[arg(long)]
        claude: bool,
        /// Codex (skills, AGENTS.md block, and `codex mcp add`).
        #[arg(long)]
        codex: bool,
        /// Cursor (skills, rule, .cursor/mcp.json).
        #[arg(long)]
        cursor: bool,
        /// VS Code (.vscode/mcp.json, AGENTS.md block).
        #[arg(long)]
        vscode: bool,
        /// Zed (.zed/settings.json, AGENTS.md block).
        #[arg(long)]
        zed: bool,
        /// Gemini CLI (.gemini/settings.json, GEMINI.md block).
        #[arg(long)]
        gemini: bool,
        /// Google Antigravity (skills, AGENTS.md block, .agents/mcp_config.json).
        #[arg(long)]
        antigravity: bool,
        /// Every agent above, found or not.
        #[arg(long)]
        all: bool,
        /// Do it all without asking (CI and agents); does not link unless --link.
        #[arg(long)]
        yes: bool,
        /// Print the plan; write nothing, run nothing (with --json: one JSON object).
        #[arg(long)]
        dry_run: bool,
        /// Log in again even when a saved login is valid.
        #[arg(long)]
        relogin: bool,
        /// Run zarpa link for this folder afterwards.
        #[arg(long, conflicts_with = "no_link")]
        link: bool,
        /// Never offer zarpa link.
        #[arg(long)]
        no_link: bool,
        /// Run even as root (the files it writes would belong to root).
        #[arg(long)]
        allow_root: bool,
        /// Do not open a browser for a login.
        #[arg(long)]
        no_browser: bool,
        #[arg(long, help = ENDPOINT_HELP)]
        endpoint: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Make any app folder a Zarpa project folder: detect the app, fix its config (with your
    /// consent), pick or create the project, write zarpa.json and start a git repository.
    ///
    /// Config fixes are shown as a diff and applied only when you answer y or pass --yes;
    /// --dry-run --json prints the plan and writes nothing. Without a login it starts one for
    /// this folder (the console asks which project, or creates the new one).
    Link {
        /// The app folder.
        #[arg(default_value = ".")]
        dir: PathBuf,
        /// Link this existing project.
        #[arg(long, conflicts_with = "new")]
        project: Option<String>,
        /// Create a project with this name (admin or owner role).
        #[arg(long)]
        new: Option<String>,
        /// The app's folder inside a monorepo (e.g. apps/web).
        #[arg(long)]
        root: Option<PathBuf>,
        /// Apply the config fixes without asking.
        #[arg(long)]
        yes: bool,
        /// Print the plan and the fixes; write nothing.
        #[arg(long)]
        dry_run: bool,
        /// Also edit files with uncommitted git changes.
        #[arg(long)]
        allow_dirty: bool,
        /// Do not open a browser for a login.
        #[arg(long)]
        no_browser: bool,
        #[arg(long, help = ENDPOINT_HELP)]
        endpoint: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// The variables of the site and functions: set (typed hidden or piped, never an argument),
    /// list (names only), pull (public values into .env.local), unset.
    Env {
        #[command(subcommand)]
        action: EnvCommand,
    },
    /// The project database's snapshots and restores (restore asks for the typed project id;
    /// with an agent token it waits for an owner's or admin's approval).
    Db {
        #[command(subcommand)]
        action: DbCommand,
    },
    /// Move a project from another backend into this folder's Zarpa project.
    Import {
        #[command(subcommand)]
        source: ImportCommand,
    },
    /// Functions: download a deployment's code.
    Fn {
        #[command(subcommand)]
        action: FnCommand,
    },
    /// Compare the project's schema with zarpa.json (diff, exit 1 on drift) or remove what
    /// zarpa.json lacks (prune; with an agent token each removal waits for approval).
    Schema {
        #[command(subcommand)]
        action: SchemaCommand,
    },
    /// Revoke the saved login on the engine (with the keys it minted) and forget it here.
    Logout {
        #[arg(long, help = ENDPOINT_HELP)]
        endpoint: Option<String>,
        /// Forget the login here even when the engine cannot be reached to revoke it.
        #[arg(long)]
        local: bool,
        #[arg(long)]
        json: bool,
    },
    /// Show which token the CLI uses: organization, scopes, projects and expiry.
    Whoami {
        #[arg(long, help = ENDPOINT_HELP)]
        endpoint: Option<String>,
        /// Only the saved details; do not ask the engine.
        #[arg(long)]
        offline: bool,
        #[arg(long)]
        json: bool,
    },
    /// The organization's usage this month against its plan limits (traffic, requests, users,
    /// storage, functions, realtime), the renewal date and what to do at a limit.
    ///
    /// Monthly limits belong to the organization: every project shares them. Other commands print
    /// one line when something is at 80 % or more (at most every 10 minutes;
    /// ZARPA_NO_USAGE_WARNING=1 turns it off).
    Usage {
        /// Organization id (default: the linked project's, else the token's).
        #[arg(long)]
        org: Option<String>,
        /// Show the usage of this project's organization.
        #[arg(long, conflicts_with = "org")]
        project: Option<String>,
        /// Project folder (its .zarpa/project.json names the organization).
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        #[arg(long, help = ENDPOINT_HELP)]
        endpoint: Option<String>,
        /// The engine's answer as JSON.
        #[arg(long)]
        json: bool,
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
        /// Apply the collections, attributes, indexes and buckets of zarpa.json, then its room rules,
        /// leaderboards, matchmaking queues and platforms (additive).
        #[arg(long)]
        schema: bool,
        /// Create or update the functions and room workers of zarpa.json, upload each folder, wait for the build.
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
        /// Scan the code for Appwrite, Supabase, Firebase and PocketBase use: what Zarpa serves, file by
        /// file, and a migration plan (local; no project needed).
        #[arg(long)]
        compat: bool,
    },
    /// Sites: list deployments, roll back, open the site.
    Site {
        #[command(subcommand)]
        action: SiteCommand,
    },
    /// Coding agents: install the Zarpa skills and MCP server for Claude Code, Codex, Cursor,
    /// VS Code, Zed, Gemini CLI or Google Antigravity in this project.
    Agents {
        #[command(subcommand)]
        action: AgentsCommand,
    },
    /// Custom domains: connect your own domain (mitienda.com, app.mitienda.com, *.tiendas.com)
    /// to a site, many at once from a file, see the DNS records to create, check them, follow
    /// what happens to them, remove a domain.
    Domains {
        #[command(subcommand)]
        action: DomainsCommand,
    },
    /// Messages (email, SMS, WhatsApp): list them, resend one, retry the failed ones, see why
    /// an address gets nothing, test an SMS or WhatsApp provider. Bodies are never printed.
    Messages {
        #[command(subcommand)]
        action: MessagesCommand,
    },
    /// Your app users' privacy requests: deletion settings, users waiting to be deleted,
    /// cancel a deletion, deletion records, export a user's data. Deleting accounts is done
    /// by the user in your app or by a person in the console.
    Privacy {
        #[command(subcommand)]
        action: PrivacyCommand,
    },
    /// Deploy from GitHub: link a site (or a function) to a repository so every push to its
    /// branch publishes it and every pull request gets a preview; see the link, deploy now,
    /// disconnect. Connecting the GitHub account is done once in the console.
    Github {
        #[command(subcommand)]
        action: GithubCommand,
    },
    /// Videos: create from a stored file, follow the renditions, add captions, print the
    /// player address, delete.
    Videos {
        #[command(subcommand)]
        action: VideosCommand,
    },
    /// MCP server over stdio for AI agents (Claude Code, Codex, Cursor): forwards every
    /// message to the engine's MCP endpoint with your login (or ZARPA_TOKEN) and adds two local tools,
    /// deploy_dir and doctor_local, that read only below the directory it starts in.
    Mcp {
        #[arg(long, help = ENDPOINT_HELP)]
        endpoint: Option<String>,
        /// Start directory (default: the current one).
        #[arg(long)]
        dir: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum AgentsCommand {
    /// Write the Zarpa skills, the AGENTS.md block, the Cursor rule and MCP entries (no token)
    /// into the project folder. Shows the plan and asks first; changed files get a backup.
    ///
    /// Without a client flag: Claude Code, Codex and Cursor, plus VS Code, Zed and Gemini CLI
    /// when their folder (.vscode, .zed, .gemini) exists, and Antigravity when
    /// .agents/mcp_config.json or .agent/ exists.
    Install {
        /// Claude Code: .claude/skills/zarpa* and .mcp.json.
        #[arg(long)]
        claude: bool,
        /// Codex: .agents/skills/zarpa* and the AGENTS.md block (prints its MCP command).
        #[arg(long)]
        codex: bool,
        /// Cursor: .agents/skills/zarpa*, .cursor/rules/zarpa.mdc, .cursor/mcp.json, AGENTS.md.
        #[arg(long)]
        cursor: bool,
        /// VS Code: .vscode/mcp.json and the AGENTS.md block.
        #[arg(long)]
        vscode: bool,
        /// Zed: .zed/settings.json and the AGENTS.md block.
        #[arg(long)]
        zed: bool,
        /// Gemini CLI: .gemini/settings.json and the GEMINI.md block.
        #[arg(long)]
        gemini: bool,
        /// Google Antigravity: .agents/skills/zarpa*, the AGENTS.md block and .agents/mcp_config.json.
        #[arg(long)]
        antigravity: bool,
        /// Every client above.
        #[arg(long)]
        all: bool,
        /// Project folder.
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Write without asking.
        #[arg(long)]
        yes: bool,
        /// Print the plan; write nothing.
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        json: bool,
    },
}

/// Flags every `zarpa domains` subcommand takes.
#[derive(clap::Args)]
struct DomainTarget {
    /// Project folder.
    #[arg(long, default_value = ".")]
    dir: PathBuf,
    /// Project id (overrides .zarpa/project.json).
    #[arg(long)]
    project: Option<String>,
    #[arg(long, help = ENDPOINT_HELP)]
    endpoint: Option<String>,
    /// The engine's answer as JSON (errors as {"error": {...}}).
    #[arg(long)]
    json: bool,
}

#[derive(Subcommand)]
enum DomainsCommand {
    /// The project's domains: status, what is missing, last DNS check. Lists every page.
    List {
        /// Only this site's domains.
        #[arg(long)]
        site: Option<String>,
        /// Only domains with this status.
        #[arg(long, value_parser = ["pending", "verified", "failed"])]
        status: Option<String>,
        /// Only domains whose name contains this text.
        #[arg(long)]
        search: Option<String>,
        /// Only wildcards (*.tiendas.com).
        #[arg(long)]
        wildcard: bool,
        #[command(flatten)]
        target: DomainTarget,
    },
    /// Connect domains to a site and print the DNS records to create. Several names (or
    /// --file) go 100 at a time with one line per name; exits 1 if any could not be connected.
    Add {
        /// The domains (app.mitienda.com; *.tiendas.com for every name one level under it; a
        /// pasted https:// address works too).
        #[arg(required_unless_present = "file")]
        domains: Vec<String>,
        /// A file with one domain per line (empty lines and lines starting with # are skipped).
        #[arg(long)]
        file: Option<PathBuf>,
        /// Site id (default: the project's only site).
        #[arg(long)]
        site: Option<String>,
        /// Only this domain's own record proves it, never your brand target: use it for a name
        /// that moves from one of your customers to another.
        #[arg(long)]
        strict: bool,
        /// Make it your brand target: your customers' domains on this site may then point to it
        /// with one CNAME record.
        #[arg(long)]
        target: bool,
        #[command(flatten)]
        common: DomainTarget,
    },
    /// Check the domain's DNS records now. Exits 1 while it is not verified.
    Verify {
        domain: String,
        /// Site id (default: the site the domain is connected to).
        #[arg(long)]
        site: Option<String>,
        #[command(flatten)]
        target: DomainTarget,
    },
    /// Disconnect a domain from its site. A live (verified) domain asks first.
    Remove {
        domain: String,
        /// Site id (default: the site the domain is connected to).
        #[arg(long)]
        site: Option<String>,
        /// Remove without asking.
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        target: DomainTarget,
    },
    /// What happened to the project's domains (connected, verified, failing, failed, removed),
    /// oldest first; kept for 30 days.
    Events {
        /// Only events after this one (the ID column, or nextAfter of --json).
        #[arg(long)]
        after: Option<String>,
        #[command(flatten)]
        target: DomainTarget,
    },
}

/// Flags every `zarpa github` subcommand takes.
#[derive(clap::Args)]
struct GithubTargetArgs {
    /// Site id (default: the site of zarpa.json).
    #[arg(long, conflicts_with = "function")]
    site: Option<String>,
    /// Function id (instead of a site).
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
    /// The engine's answer as JSON (errors as {"error": {...}}).
    #[arg(long)]
    json: bool,
}

#[derive(Subcommand)]
enum GithubCommand {
    /// The linked repository, branch and folder, and the last deployments from GitHub.
    Status {
        #[command(flatten)]
        target: GithubTargetArgs,
    },
    /// Link to a GitHub repository: every push to the branch deploys. Defaults come from git
    /// (the origin remote, the repository's default branch and the current folder).
    Connect {
        /// The repository as owner/name (default: the origin remote).
        #[arg(long)]
        repo: Option<String>,
        /// The production branch (default: the repository's default branch).
        #[arg(long)]
        branch: Option<String>,
        /// The folder inside the repository to deploy (default: the current folder).
        #[arg(long)]
        root: Option<String>,
        /// No preview deployment for pull requests.
        #[arg(long)]
        no_previews: bool,
        /// No comment on pull requests (the commit status still shows).
        #[arg(long)]
        silent: bool,
        #[command(flatten)]
        target: GithubTargetArgs,
    },
    /// Unlink the repository; what is published stays online.
    Disconnect {
        #[command(flatten)]
        target: GithubTargetArgs,
    },
    /// Deploy the tip of the branch now and wait for the result.
    Deploy {
        /// The branch (default: the linked production branch).
        #[arg(long)]
        branch: Option<String>,
        /// Return once the deployment is queued.
        #[arg(long)]
        no_wait: bool,
        #[command(flatten)]
        target: GithubTargetArgs,
    },
}

/// Flags every `zarpa videos` subcommand takes.
#[derive(clap::Args)]
struct VideoTarget {
    /// Project folder.
    #[arg(long, default_value = ".")]
    dir: PathBuf,
    /// Project id (overrides .zarpa/project.json).
    #[arg(long)]
    project: Option<String>,
    #[arg(long, help = ENDPOINT_HELP)]
    endpoint: Option<String>,
    /// The engine's answer as JSON.
    #[arg(long)]
    json: bool,
}

/// Flags every `zarpa messages` and `zarpa privacy` subcommand takes.
#[derive(clap::Args)]
struct KeyedFlags {
    /// Project folder.
    #[arg(long, default_value = ".")]
    dir: PathBuf,
    /// Project id (overrides .zarpa/project.json).
    #[arg(long)]
    project: Option<String>,
    #[arg(long, help = ENDPOINT_HELP)]
    endpoint: Option<String>,
    /// Name of an environment variable holding a project key (zk_…) to use instead of your
    /// login's session key. Reading users' data needs one with users.read.
    #[arg(long, value_name = "VARIABLE")]
    key_env: Option<String>,
    /// The engine's answer as JSON (message bodies always left out).
    #[arg(long)]
    json: bool,
}

#[derive(Subcommand)]
enum MessagesCommand {
    /// The project's messages, newest first: id, channel, status, date, recipients not reached.
    List {
        #[arg(long, value_parser = ["email", "sms", "whatsapp"])]
        channel: Option<String>,
        /// Only messages with this status (failed, sent, processing, scheduled).
        #[arg(long)]
        status: Option<String>,
        /// How many to show at most.
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[command(flatten)]
        target: KeyedFlags,
    },
    /// Send a message again as a new message linked to the original. Suppressed recipients
    /// are left out and listed. Counts toward today's sending limit.
    Resend {
        id: String,
        /// Who gets it: all recipients, or only those it did not reach (the default for a
        /// failed message).
        #[arg(long, value_parser = ["all", "failed"])]
        only: Option<String>,
        #[command(flatten)]
        target: KeyedFlags,
    },
    /// Retry failed messages, by id or by filter (100 at a time). One line per message;
    /// exits 1 if any was not retried. Asks first; --yes for scripts.
    Retry {
        /// Message ids, separated by commas.
        #[arg(long, value_delimiter = ',')]
        ids: Vec<String>,
        #[arg(long, value_parser = ["email", "sms", "whatsapp"])]
        channel: Option<String>,
        /// Only messages created after this date (2026-12-01 or an ISO time).
        #[arg(long)]
        since: Option<String>,
        /// Only messages created before this date.
        #[arg(long)]
        until: Option<String>,
        /// Retry without asking.
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        target: KeyedFlags,
    },
    /// Why an address or number gets no messages, since when, and what lifting it means.
    Why {
        address: String,
        #[arg(long, value_parser = ["email", "sms", "whatsapp"])]
        channel: Option<String>,
        #[command(flatten)]
        target: KeyedFlags,
    },
    /// Send one real message through an SMS or WhatsApp provider to check it works. Counts
    /// toward today's limit; 6 per minute.
    Test {
        provider: String,
        /// The number to send it to, in international format (+593991234567).
        #[arg(long)]
        to: String,
        #[command(flatten)]
        target: KeyedFlags,
    },
}

#[derive(Subcommand)]
enum PrivacyCommand {
    /// The project's account deletion settings.
    Show {
        #[command(flatten)]
        target: KeyedFlags,
    },
    /// Users who asked to delete their account, and when it happens (needs users.read).
    Pending {
        #[command(flatten)]
        target: KeyedFlags,
    },
    /// Cancel a user's deletion request so they keep their account (needs users.write).
    /// Asks first; --yes for scripts.
    Restore {
        user: String,
        /// Restore without asking.
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        target: KeyedFlags,
    },
    /// The deletion records (a hash of the id, when, how many rows), or with --verify
    /// whether one user id was deleted (exits 1 when there is no record). Needs users.read.
    Erasures {
        #[arg(long, value_name = "USER_ID")]
        verify: Option<String>,
        #[command(flatten)]
        target: KeyedFlags,
    },
    /// A user's data as JSON, every page (needs users.read), into a new file only you can
    /// read (-o). --json prints it instead.
    Export {
        user: String,
        #[arg(short, long)]
        output: Option<PathBuf>,
        #[command(flatten)]
        target: KeyedFlags,
    },
}

#[derive(Subcommand)]
enum VideosCommand {
    /// The project's videos.
    List {
        #[command(flatten)]
        target: VideoTarget,
    },
    /// One video: source, size, timeline and its renditions.
    Get {
        id: String,
        #[command(flatten)]
        target: VideoTarget,
    },
    /// A video from a file already in a bucket, then one rendition per profile.
    Create {
        /// <bucket>/<file>.
        source: String,
        /// Video id (default: a new unique id).
        #[arg(long)]
        id: Option<String>,
        #[arg(long)]
        name: Option<String>,
        /// Profiles to encode, comma-separated: 360p, 480p, 720p, 1080p, 1440p, 2160p or a
        /// profile id of the project.
        #[arg(long, value_delimiter = ',')]
        profiles: Vec<String>,
        /// Stream format: hls, dash or cmaf.
        #[arg(long, default_value = "cmaf")]
        output: String,
        #[command(flatten)]
        target: VideoTarget,
    },
    /// The video's renditions, one line each (status, progress or size).
    Renditions {
        id: String,
        /// Queue renditions of these profiles first (comma-separated).
        #[arg(long, value_delimiter = ',')]
        add: Vec<String>,
        /// Stream format of the added renditions: hls, dash or cmaf.
        #[arg(long, default_value = "cmaf")]
        output: String,
        #[command(flatten)]
        target: VideoTarget,
    },
    /// Captions of a video.
    Captions {
        #[command(subcommand)]
        action: CaptionsCommand,
    },
    /// Print the hosted player's address for a video.
    Player {
        id: String,
        /// Host of the hosted player (else ZARPA_VIDEO_PLAYER_HOST).
        #[arg(long)]
        player_host: Option<String>,
        /// Start at 90, 1m30s or 1:02:03.
        #[arg(long)]
        start: Option<String>,
        #[arg(long)]
        autoplay: bool,
        #[arg(long)]
        muted: bool,
        #[arg(long = "loop")]
        repeat: bool,
        /// Hide the player's controls.
        #[arg(long)]
        no_controls: bool,
        /// Accent colour, 3 or 6 hex digits (ff5a1f).
        #[arg(long)]
        color: Option<String>,
        /// Read a viewer's JWT (hidden prompt or stdin) for a private video and put it in the
        /// address's fragment, which browsers never send to a server.
        #[arg(long)]
        jwt: bool,
        #[command(flatten)]
        target: VideoTarget,
    },
    /// Delete a video with its renditions and captions (the source file stays).
    Delete {
        id: String,
        /// Delete without asking.
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        target: VideoTarget,
    },
}

#[derive(Subcommand)]
enum CaptionsCommand {
    /// Upload a .vtt or .srt file and add it to the video as a caption track.
    Add {
        id: String,
        file: PathBuf,
        /// Language code (spa, eng, por, ...).
        #[arg(long)]
        lang: String,
        /// Track name shown in players (default: the language).
        #[arg(long)]
        name: Option<String>,
        /// Bucket to upload the file to (default: the video's own bucket).
        #[arg(long)]
        bucket: Option<String>,
        /// Make it the default track.
        #[arg(long)]
        default: bool,
        #[command(flatten)]
        target: VideoTarget,
    },
}

/// Flags every `zarpa db` subcommand takes.
#[derive(clap::Args)]
struct DbTarget {
    /// Project folder.
    #[arg(long, default_value = ".")]
    dir: PathBuf,
    #[arg(long)]
    project: Option<String>,
    #[arg(long, help = ENDPOINT_HELP)]
    endpoint: Option<String>,
    #[arg(long)]
    json: bool,
}

#[derive(Subcommand)]
enum DbCommand {
    /// The project's snapshots: nightly, and the one taken before each approved destructive change.
    Snapshots {
        #[command(flatten)]
        target: DbTarget,
    },
    /// Restore the database from a snapshot (zarpa db snapshots lists them: the nightly ones
    /// and the one taken before each approved destructive change).
    Restore {
        #[command(subcommand)]
        sub: Option<RestoreCommand>,
        /// Snapshot id.
        #[arg(long)]
        snapshot: Option<String>,
        /// Refused: restoring to a moment is not available (restore a snapshot instead).
        #[arg(long, hide = true)]
        before: Option<String>,
        /// Refused: restoring to a moment is not available (restore a snapshot instead).
        #[arg(long, hide = true)]
        at: Option<String>,
        /// Skip typing the project id (scripts).
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        target: DbTarget,
    },
}

#[derive(Subcommand)]
enum RestoreCommand {
    /// A restore's state, pause and report (default: the newest).
    Status {
        restore: Option<String>,
        #[command(flatten)]
        target: DbTarget,
    },
    /// Cancel a restore that has not started yet (with an agent token it waits for approval).
    Cancel {
        restore: Option<String>,
        #[command(flatten)]
        target: DbTarget,
    },
    /// Swap the database back to how it was before a restore (within 7 days).
    Undo {
        restore: Option<String>,
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        target: DbTarget,
    },
}

#[derive(Subcommand)]
enum ImportCommand {
    /// From Appwrite (Cloud or self-hosted): schema, users with password hashes, teams, documents,
    /// files and code. The source key comes from APPWRITE_API_KEY, a hidden prompt or stdin.
    Appwrite {
        /// The Appwrite endpoint, e.g. https://cloud.appwrite.io/v1.
        #[arg(long)]
        endpoint: String,
        /// The Appwrite project id.
        #[arg(long)]
        project: String,
        /// Only these parts: schema,users,teams,data,files,code.
        #[arg(long)]
        only: Option<String>,
        /// Continue an import that stopped (nothing is copied twice).
        #[arg(long)]
        resume: bool,
        /// Only report what would be copied.
        #[arg(long)]
        dry_run: bool,
        /// Import after the report without asking.
        #[arg(long)]
        yes: bool,
        /// Refused: a key on the command line stays in shell history.
        #[arg(long, hide = true)]
        key: Option<String>,
        /// Project folder (the target is its linked Zarpa project).
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// The Zarpa project to import into (default: this folder's).
        #[arg(long)]
        target_project: Option<String>,
        /// The Zarpa engine (default: the one you trust).
        #[arg(long)]
        zarpa_endpoint: Option<String>,
    },
    /// From Supabase: users with their bcrypt hashes and the public tables, through a database
    /// URL from SUPABASE_DB_URL, a hidden prompt or stdin (read-only). RLS policies become a checklist.
    Supabase {
        /// Only these parts: users,tables.
        #[arg(long)]
        only: Option<String>,
        /// An extra CA certificate (PEM) for the database's TLS (Supabase's own CA).
        #[arg(long)]
        ca: Option<PathBuf>,
        #[arg(long)]
        resume: bool,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        yes: bool,
        /// Refused: a URL with its password on the command line stays in shell history.
        #[arg(long, hide = true)]
        db_url: Option<String>,
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        #[arg(long)]
        target_project: Option<String>,
        #[arg(long)]
        zarpa_endpoint: Option<String>,
    },
    /// From Firebase: users of an Auth export with their password hashes (the signer key from
    /// FIREBASE_HASH_KEY, a hidden prompt or stdin); Firestore rules become a checklist.
    Firebase {
        /// The Auth export: firebase auth:export users.json --format=json.
        #[arg(long)]
        users: PathBuf,
        /// firestore.rules, listed as permissions to set.
        #[arg(long)]
        rules: Option<PathBuf>,
        /// Password hash parameters: base64 salt separator (default Bw==).
        #[arg(long)]
        salt_separator: Option<String>,
        /// Password hash parameters: rounds (8).
        #[arg(long)]
        rounds: Option<u32>,
        /// Password hash parameters: memory cost (14).
        #[arg(long)]
        mem_cost: Option<u32>,
        #[arg(long)]
        resume: bool,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        yes: bool,
        /// Refused: the signer key is a secret.
        #[arg(long, hide = true)]
        signer_key: Option<String>,
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        #[arg(long)]
        target_project: Option<String>,
        #[arg(long)]
        zarpa_endpoint: Option<String>,
    },
    /// From PocketBase (0.23+): collections with their records, users with their bcrypt hashes,
    /// and files. Sign in with POCKETBASE_TOKEN, or POCKETBASE_ADMIN_EMAIL and
    /// POCKETBASE_ADMIN_PASSWORD (or the hidden prompt). API rules become a checklist.
    Pocketbase {
        /// The PocketBase server, e.g. http://127.0.0.1:8090 (default: POCKETBASE_URL).
        #[arg(long)]
        url: Option<String>,
        /// Only these parts: schema,users,data,files.
        #[arg(long)]
        only: Option<String>,
        /// PocketBase's pb_data/data.db, opened read-only, to keep the users' passwords when the
        /// server has no SQL API (before 0.39).
        #[arg(long)]
        sqlite: Option<PathBuf>,
        #[arg(long)]
        resume: bool,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        yes: bool,
        /// Refused: a token on the command line stays in shell history.
        #[arg(long, hide = true)]
        token: Option<String>,
        /// Refused: a password on the command line stays in shell history.
        #[arg(long, hide = true)]
        password: Option<String>,
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        #[arg(long)]
        target_project: Option<String>,
        #[arg(long)]
        zarpa_endpoint: Option<String>,
    },
}

#[derive(Subcommand)]
enum FnCommand {
    /// Download a function deployment's code (default: the active one) into a new folder.
    Download {
        /// Function id.
        id: String,
        #[arg(long)]
        deployment: Option<String>,
        /// New folder to unpack into (default ./<function>-<deployment>).
        #[arg(long)]
        out: Option<PathBuf>,
        /// Also keep the .tar.gz next to the folder.
        #[arg(long)]
        archive: bool,
        /// Project folder.
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        #[arg(long)]
        project: Option<String>,
        #[arg(long, help = ENDPOINT_HELP)]
        endpoint: Option<String>,
    },
}

/// Flags of `zarpa schema`.
#[derive(clap::Args)]
struct SchemaTarget {
    /// Project folder.
    #[arg(long, default_value = ".")]
    dir: PathBuf,
    #[arg(long)]
    project: Option<String>,
    #[arg(long, help = ENDPOINT_HELP)]
    endpoint: Option<String>,
    #[arg(long)]
    json: bool,
}

#[derive(Subcommand)]
enum SchemaCommand {
    /// What zarpa.json adds, what differs and what only the project has (exit 1 when they differ).
    Diff {
        #[command(flatten)]
        target: SchemaTarget,
    },
    /// Remove indexes, attributes, collections and buckets zarpa.json lacks (their data too).
    Prune {
        /// Remove without asking.
        #[arg(long)]
        yes: bool,
        /// Also remove collections or buckets when zarpa.json declares none of that kind.
        #[arg(long)]
        all_undeclared: bool,
        #[command(flatten)]
        target: SchemaTarget,
    },
}

/// Flags every `zarpa env` subcommand takes.
#[derive(clap::Args)]
struct EnvTarget {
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
enum EnvCommand {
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
        #[command(flatten)]
        target: EnvTarget,
    },
    /// Delete a variable.
    Unset {
        name: String,
        #[command(flatten)]
        target: EnvTarget,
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
    /// Download a deployment's code (default: the active one) into a new folder.
    Download {
        /// Deployment id.
        #[arg(long)]
        deployment: Option<String>,
        /// New folder to unpack into (default ./<site>-<deployment>).
        #[arg(long)]
        out: Option<PathBuf>,
        /// Also keep the .tar.gz next to the folder.
        #[arg(long)]
        archive: bool,
        #[command(flatten)]
        target: SiteTarget,
    },
    /// Keep the app always-on (beyond the plan's app compute: 512mb $9, 1gb $15, 2gb $27, 4gb $48 a month), or --off.
    AlwaysOn {
        /// Size to keep on: 512mb, 1gb, 2gb or 4gb.
        #[arg(long, value_parser = zarpa_cli::commands::site::parse_always_on_size, conflicts_with = "off", required_unless_present = "off")]
        size: Option<i32>,
        /// Let it sleep between visits again (stops the charge).
        #[arg(long)]
        off: bool,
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
    /// Show, choose, check or release the site's chosen label (<label>.onzarpa.com); its default address stays.
    Subdomain {
        /// Label to choose: 3-40 of a-z, 0-9 and hyphens (the first choice is free).
        #[arg(value_name = "LABEL", conflicts_with_all = ["release", "check"])]
        label: Option<String>,
        /// Give the chosen label up (it is held 30 days for the organization).
        #[arg(long, conflicts_with_all = ["label", "check"])]
        release: bool,
        /// Only check whether a label is free (exit 1 when it is not).
        #[arg(long, value_name = "LABEL", conflicts_with_all = ["label", "release"])]
        check: Option<String>,
        /// Print the engine's answer as JSON (errors too).
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        target: SiteTarget,
    },
}

fn main() -> ExitCode {
    // clap exits with 2 on usage errors and 0 for --help / --version.
    let cli = Cli::parse();
    let (mut out, mut err) = (std::io::stdout().lock(), std::io::stderr().lock());
    let warn = warns_after(&cli.command);
    let code = match cli.command {
        Command::Validate { path, template } => {
            let mode = if template { Mode::Template } else { Mode::Project };
            validate::run(&path, mode, &mut out, &mut err)
        }
        Command::Login { endpoint, no_browser, scopes, projects, days, json } => login::run(
            &login::LoginArgs {
                endpoint,
                no_browser,
                scopes,
                projects,
                days,
                json,
                store: std::env::var(zarpa_cli::auth::STORE_ENV).ok(),
                ..login::LoginArgs::default()
            },
            CliEnv::from_process(),
            &mut out,
            &mut err,
        ),
        Command::Setup {
            claude,
            codex,
            cursor,
            vscode,
            zed,
            gemini,
            antigravity,
            all,
            yes,
            dry_run,
            relogin,
            link,
            no_link,
            allow_root,
            no_browser,
            endpoint,
            json,
        } => {
            use std::io::IsTerminal;
            use zarpa_cli::agents::Client;
            use zarpa_cli::commands::setup::{self, SetupArgs, UserDirs};
            let named = [
                (claude, Client::Claude),
                (codex, Client::Codex),
                (cursor, Client::Cursor),
                (vscode, Client::Vscode),
                (zed, Client::Zed),
                (gemini, Client::Gemini),
                (antigravity, Client::Antigravity),
            ];
            let clients =
                if all { Client::ALL.to_vec() } else { named.iter().filter(|(on, _)| *on).map(|(_, c)| *c).collect() };
            let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
            let stdin = std::io::stdin();
            let args = SetupArgs {
                dir: PathBuf::from("."),
                clients,
                yes,
                dry_run,
                json,
                relogin,
                link: if link {
                    Some(true)
                } else if no_link {
                    Some(false)
                } else {
                    None
                },
                allow_root,
                as_root: setup::running_as_root(),
                endpoint,
                interactive: stdin.is_terminal() && !json,
                user: UserDirs {
                    home: var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }),
                    claude_config: var("CLAUDE_CONFIG_DIR"),
                    codex_home: var("CODEX_HOME"),
                    path: std::env::var_os("PATH"),
                },
                timeout: setup::REGISTER_TIMEOUT,
                login: login::LoginArgs {
                    no_browser,
                    store: std::env::var(zarpa_cli::auth::STORE_ENV).ok(),
                    ..login::LoginArgs::default()
                },
                git: zarpa_cli::git::Git::system(),
            };
            setup::run(&args, CliEnv::from_process(), &mut stdin.lock(), &mut out, &mut err)
        }
        Command::Link { dir, project, new, root, yes, dry_run, allow_dirty, no_browser, endpoint, json } => {
            use std::io::IsTerminal;
            let args = zarpa_cli::commands::link::LinkArgs {
                dir,
                project,
                new,
                root,
                yes,
                dry_run,
                json,
                allow_dirty,
                endpoint,
                interactive: std::io::stdin().is_terminal() && !json,
                login: login::LoginArgs {
                    no_browser,
                    store: std::env::var(zarpa_cli::auth::STORE_ENV).ok(),
                    ..login::LoginArgs::default()
                },
                git: zarpa_cli::git::Git::system(),
            };
            zarpa_cli::commands::link::run(&args, CliEnv::from_process(), &mut out, &mut err)
        }
        Command::Env { action } => {
            use std::io::IsTerminal;
            use zarpa_cli::commands::env::{self as envcmd, EnvAction, EnvArgs};
            let (action, t) = match action {
                EnvCommand::Set { name, value, target } => {
                    (EnvAction::Set { name, value_on_argv: value.is_some() }, target)
                }
                EnvCommand::List { target } => (EnvAction::List, target),
                EnvCommand::Pull { target } => (EnvAction::Pull, target),
                EnvCommand::Unset { name, target } => (EnvAction::Unset { name }, target),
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
            envcmd::run(&args, CliEnv::from_process(), &mut stdin.lock(), &mut out, &mut err)
        }
        Command::Db { action } => {
            use std::io::IsTerminal;
            use zarpa_cli::commands::db::{self, DbAction, DbArgs};
            let (action, yes, t) = match action {
                DbCommand::Snapshots { target } => (DbAction::Snapshots, false, target),
                DbCommand::Restore { sub: Some(RestoreCommand::Status { restore, target }), .. } => {
                    (DbAction::Status { restore }, false, target)
                }
                DbCommand::Restore { sub: Some(RestoreCommand::Undo { restore, yes, target }), .. } => {
                    (DbAction::Undo { restore }, yes, target)
                }
                DbCommand::Restore { sub: Some(RestoreCommand::Cancel { restore, target }), .. } => {
                    (DbAction::Cancel { restore }, false, target)
                }
                DbCommand::Restore { sub: None, snapshot, before, at, yes, target } => {
                    (DbAction::Restore { snapshot, before, at }, yes, target)
                }
            };
            let stdin = std::io::stdin();
            let args = DbArgs {
                action,
                dir: t.dir,
                project: t.project,
                endpoint: t.endpoint,
                json: t.json,
                yes,
                interactive: stdin.is_terminal() && !t.json,
                wait: zarpa_cli::commands::hosting::Wait {
                    interval: std::time::Duration::from_secs(3),
                    timeout: std::time::Duration::from_secs(60 * 60),
                },
            };
            db::run(&args, CliEnv::from_process(), &mut stdin.lock(), &mut out, &mut err)
        }
        Command::Import {
            source:
                ImportCommand::Appwrite {
                    endpoint,
                    project,
                    only,
                    resume,
                    dry_run,
                    yes,
                    key,
                    dir,
                    target_project,
                    zarpa_endpoint,
                },
        } => {
            use std::io::IsTerminal;
            let stdin = std::io::stdin();
            let args = zarpa_cli::commands::import::ImportArgs {
                endpoint,
                project,
                only,
                resume,
                dry_run,
                yes,
                dir,
                target_project,
                zarpa_endpoint,
                key_on_argv: key.is_some(),
                key_env: std::env::var(zarpa_cli::commands::import::KEY_ENV).ok(),
                tty: stdin.is_terminal(),
                ..zarpa_cli::commands::import::ImportArgs::default()
            };
            zarpa_cli::commands::import::run(&args, CliEnv::from_process(), &mut stdin.lock(), &mut out, &mut err)
        }
        Command::Import {
            source:
                ImportCommand::Supabase { only, ca, resume, dry_run, yes, db_url, dir, target_project, zarpa_endpoint },
        } => {
            use std::io::IsTerminal;
            use zarpa_cli::commands::import::{ImportArgs, Kind, run};
            let stdin = std::io::stdin();
            let args = ImportArgs {
                kind: Kind::Supabase,
                only,
                ca,
                resume,
                dry_run,
                yes,
                dir,
                target_project,
                zarpa_endpoint,
                key_on_argv: db_url.is_some(),
                key_env: std::env::var(zarpa_cli::import::supabase::URL_ENV).ok(),
                tty: stdin.is_terminal(),
                ..ImportArgs::default()
            };
            run(&args, CliEnv::from_process(), &mut stdin.lock(), &mut out, &mut err)
        }
        Command::Import {
            source:
                ImportCommand::Firebase {
                    users,
                    rules,
                    salt_separator,
                    rounds,
                    mem_cost,
                    resume,
                    dry_run,
                    yes,
                    signer_key,
                    dir,
                    target_project,
                    zarpa_endpoint,
                },
        } => {
            use std::io::IsTerminal;
            use zarpa_cli::commands::import::{ImportArgs, Kind, run};
            let stdin = std::io::stdin();
            let args = ImportArgs {
                kind: Kind::Firebase,
                users_file: Some(users),
                rules,
                salt_separator,
                rounds,
                mem_cost,
                resume,
                dry_run,
                yes,
                dir,
                target_project,
                zarpa_endpoint,
                key_on_argv: signer_key.is_some(),
                key_env: std::env::var(zarpa_cli::import::firebase::KEY_ENV).ok(),
                tty: stdin.is_terminal(),
                ..ImportArgs::default()
            };
            run(&args, CliEnv::from_process(), &mut stdin.lock(), &mut out, &mut err)
        }
        Command::Import {
            source:
                ImportCommand::Pocketbase {
                    url,
                    only,
                    sqlite,
                    resume,
                    dry_run,
                    yes,
                    token,
                    password,
                    dir,
                    target_project,
                    zarpa_endpoint,
                },
        } => {
            use std::io::IsTerminal;
            use zarpa_cli::commands::import::{ImportArgs, Kind, run};
            use zarpa_cli::import::pocketbase::{EMAIL_ENV, PASSWORD_ENV, TOKEN_ENV, URL_ENV};
            let stdin = std::io::stdin();
            let args = ImportArgs {
                kind: Kind::Pocketbase,
                pb_url: url.or_else(|| std::env::var(URL_ENV).ok()),
                sqlite,
                only,
                resume,
                dry_run,
                yes,
                dir,
                target_project,
                zarpa_endpoint,
                key_on_argv: token.is_some() || password.is_some(),
                key_env: std::env::var(PASSWORD_ENV).ok(),
                pb_token_env: std::env::var(TOKEN_ENV).ok(),
                pb_email_env: std::env::var(EMAIL_ENV).ok(),
                tty: stdin.is_terminal(),
                ..ImportArgs::default()
            };
            run(&args, CliEnv::from_process(), &mut stdin.lock(), &mut out, &mut err)
        }
        Command::Fn { action: FnCommand::Download { id, deployment, out: dest, archive, dir, project, endpoint } } => {
            let args = zarpa_cli::commands::download::DownloadArgs {
                kind: zarpa_cli::commands::download::Kind::Function(id),
                deployment,
                out: dest,
                archive,
                dir,
                project,
                endpoint,
            };
            zarpa_cli::commands::download::run(&args, CliEnv::from_process(), &mut out, &mut err)
        }
        Command::Schema { action } => {
            use std::io::IsTerminal;
            use zarpa_cli::commands::schema::{self, SchemaAction, SchemaArgs};
            let (action, yes, all_undeclared, t) = match action {
                SchemaCommand::Diff { target } => (SchemaAction::Diff, false, false, target),
                SchemaCommand::Prune { yes, all_undeclared, target } => {
                    (SchemaAction::Prune, yes, all_undeclared, target)
                }
            };
            let args = SchemaArgs {
                action,
                dir: t.dir,
                project: t.project,
                endpoint: t.endpoint,
                json: t.json,
                yes,
                all_undeclared,
                interactive: std::io::stdin().is_terminal() && !t.json,
            };
            schema::run(&args, CliEnv::from_process(), &mut out, &mut err)
        }
        Command::Logout { endpoint, local, json } => {
            logout::run(&logout::LogoutArgs { endpoint, local, json }, CliEnv::from_process(), &mut out, &mut err)
        }
        Command::Usage { org, project, dir, endpoint, json } => usage::run(
            &usage::UsageArgs { org, project, dir, endpoint, json },
            CliEnv::from_process(),
            &mut out,
            &mut err,
        ),
        Command::Whoami { endpoint, offline, json } => {
            whoami::run(&whoami::WhoamiArgs { endpoint, offline, json }, CliEnv::from_process(), &mut out, &mut err)
        }
        Command::Templates { source, json } => {
            templates::run(&templates::TemplatesArgs { source, json }, Locale::from_env(), &mut out, &mut err)
        }
        Command::Init { template, resume, endpoint, dir, source, project_id, no_install } => init::run(
            &init::InitArgs {
                template,
                endpoint,
                dir,
                source,
                project_id,
                no_install,
                resume,
                git: zarpa_cli::git::Git::system(),
            },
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
                    interactive: {
                        use std::io::IsTerminal;
                        std::io::stdin().is_terminal()
                    },
                },
                CliEnv::from_process(),
                &mut out,
                &mut err,
            )
        }
        Command::Site { action } => {
            let (action, t) = match action {
                SiteCommand::Subdomain { label, release, check, json, target } => {
                    let action = if release {
                        SubdomainAction::Release
                    } else if let Some(l) = check {
                        SubdomainAction::Check(l)
                    } else if let Some(l) = label {
                        SubdomainAction::Choose(l)
                    } else {
                        SubdomainAction::Show
                    };
                    let args = SubdomainArgs {
                        action,
                        site: target.site,
                        dir: target.dir,
                        endpoint: target.endpoint,
                        project: target.project,
                        json,
                    };
                    let code = zarpa_cli::commands::subdomain::run(&args, CliEnv::from_process(), &mut out, &mut err);
                    let _ = out.flush();
                    return ExitCode::from(u8::try_from(code).unwrap_or(1));
                }
                SiteCommand::List { target } => (SiteAction::List, target),
                SiteCommand::Rollback { to, target } => (SiteAction::Rollback { to }, target),
                SiteCommand::AlwaysOn { size, off, target } => {
                    (SiteAction::AlwaysOn { memory_mb: if off { None } else { size } }, target)
                }
                SiteCommand::Open { deployment, no_browser, target } => {
                    (SiteAction::Open { deployment, browser: !no_browser }, target)
                }
                SiteCommand::Download { deployment, out: dest, archive, target } => {
                    let args = zarpa_cli::commands::download::DownloadArgs {
                        kind: zarpa_cli::commands::download::Kind::Site(target.site),
                        deployment,
                        out: dest,
                        archive,
                        dir: target.dir,
                        project: target.project,
                        endpoint: target.endpoint,
                    };
                    let code = zarpa_cli::commands::download::run(&args, CliEnv::from_process(), &mut out, &mut err);
                    let _ = out.flush();
                    return ExitCode::from(u8::try_from(code).unwrap_or(1));
                }
            };
            let args = SiteArgs { action, site: t.site, dir: t.dir, endpoint: t.endpoint, project: t.project };
            site::run(&args, CliEnv::from_process(), &mut out, &mut err)
        }
        Command::Agents {
            action:
                AgentsCommand::Install {
                    claude,
                    codex,
                    cursor,
                    vscode,
                    zed,
                    gemini,
                    antigravity,
                    all,
                    dir,
                    yes,
                    dry_run,
                    json,
                },
        } => {
            use std::io::IsTerminal;
            use zarpa_cli::agents::Client;
            use zarpa_cli::commands::agents::{AgentsArgs, run};
            let named = [
                (claude, Client::Claude),
                (codex, Client::Codex),
                (cursor, Client::Cursor),
                (vscode, Client::Vscode),
                (zed, Client::Zed),
                (gemini, Client::Gemini),
                (antigravity, Client::Antigravity),
            ];
            let clients =
                if all { Client::ALL.to_vec() } else { named.iter().filter(|(on, _)| *on).map(|(_, c)| *c).collect() };
            let stdin = std::io::stdin();
            let args = AgentsArgs { clients, dir, yes, dry_run, json, interactive: stdin.is_terminal() && !json };
            run(&args, &mut stdin.lock(), &mut out, &mut err)
        }
        Command::Domains { action } => {
            use std::io::IsTerminal;
            use zarpa_cli::commands::domains::{self as dcmd, DomainsAction, DomainsArgs};
            let (action, yes, t) = match action {
                DomainsCommand::List { site, status, search, wildcard, target } => {
                    (DomainsAction::List { site, status, search, wildcard }, false, target)
                }
                DomainsCommand::Add { domains, file, site, strict, target, common } => {
                    (DomainsAction::Add { hosts: domains, file, site, strict, target }, false, common)
                }
                DomainsCommand::Events { after, target } => (DomainsAction::Events { after }, false, target),
                DomainsCommand::Verify { domain, site, target } => {
                    (DomainsAction::Verify { host: domain, site }, false, target)
                }
                DomainsCommand::Remove { domain, site, yes, target } => {
                    (DomainsAction::Remove { host: domain, site }, yes, target)
                }
            };
            let stdin = std::io::stdin();
            let args = DomainsArgs {
                action,
                dir: t.dir,
                project: t.project,
                endpoint: t.endpoint,
                json: t.json,
                yes,
                interactive: stdin.is_terminal() && !t.json,
            };
            dcmd::run(&args, CliEnv::from_process(), &mut stdin.lock(), &mut out, &mut err)
        }
        Command::Github { action } => {
            use zarpa_cli::commands::github::{self as gcmd, GithubAction, GithubArgs, GithubTarget};
            let (action, t) = match action {
                GithubCommand::Status { target } => (GithubAction::Status, target),
                GithubCommand::Connect { repo, branch, root, no_previews, silent, target } => {
                    (GithubAction::Connect { repo, branch, root, previews: !no_previews, silent }, target)
                }
                GithubCommand::Disconnect { target } => (GithubAction::Disconnect, target),
                GithubCommand::Deploy { branch, no_wait, target } => {
                    (GithubAction::Deploy { branch, wait: !no_wait }, target)
                }
            };
            let target = match t.function {
                Some(f) => GithubTarget::Function(f),
                None => GithubTarget::Site(t.site),
            };
            let args =
                GithubArgs { action, target, dir: t.dir, project: t.project, endpoint: t.endpoint, json: t.json };
            gcmd::run(&args, CliEnv::from_process(), &mut out, &mut err)
        }
        Command::Videos { action } => {
            use std::io::IsTerminal;
            use zarpa_cli::commands::videos::{self as vcmd, PlayerOptions, VideosAction, VideosArgs};
            let (action, yes, t) = match action {
                VideosCommand::List { target } => (VideosAction::List, false, target),
                VideosCommand::Get { id, target } => (VideosAction::Get { id }, false, target),
                VideosCommand::Create { source, id, name, profiles, output, target } => {
                    (VideosAction::Create { source, id, name, profiles, output }, false, target)
                }
                VideosCommand::Renditions { id, add, output, target } => {
                    (VideosAction::Renditions { id, add, output }, false, target)
                }
                VideosCommand::Captions {
                    action: CaptionsCommand::Add { id, file, lang, name, bucket, default, target },
                } => (VideosAction::CaptionsAdd { id, file, lang, name, bucket, default }, false, target),
                VideosCommand::Player {
                    id,
                    player_host,
                    start,
                    autoplay,
                    muted,
                    repeat,
                    no_controls,
                    color,
                    jwt,
                    target,
                } => {
                    let options = PlayerOptions { start, autoplay, muted, r#loop: repeat, no_controls, color, jwt };
                    (VideosAction::Player { id, options, player_host }, false, target)
                }
                VideosCommand::Delete { id, yes, target } => (VideosAction::Delete { id }, yes, target),
            };
            let stdin = std::io::stdin();
            let args = VideosArgs {
                action,
                dir: t.dir,
                project: t.project,
                endpoint: t.endpoint,
                json: t.json,
                yes,
                interactive: stdin.is_terminal() && !t.json,
                tty: stdin.is_terminal(),
                player_host_env: std::env::var(vcmd::PLAYER_HOST_ENV).ok(),
            };
            vcmd::run(&args, CliEnv::from_process(), &mut stdin.lock(), &mut out, &mut err)
        }
        Command::Messages { action } => {
            use std::io::IsTerminal;
            use zarpa_cli::commands::keyed::KeyedTarget;
            use zarpa_cli::commands::messages::{self as mcmd, MessagesAction, MessagesArgs};
            let (action, yes, t) = match action {
                MessagesCommand::List { channel, status, limit, target } => {
                    (MessagesAction::List { channel, status, limit }, false, target)
                }
                MessagesCommand::Resend { id, only, target } => (MessagesAction::Resend { id, only }, false, target),
                MessagesCommand::Retry { ids, channel, since, until, yes, target } => {
                    (MessagesAction::Retry { ids, channel, since, until }, yes, target)
                }
                MessagesCommand::Why { address, channel, target } => {
                    (MessagesAction::Why { address, channel }, false, target)
                }
                MessagesCommand::Test { provider, to, target } => {
                    (MessagesAction::Test { provider, to }, false, target)
                }
            };
            let stdin = std::io::stdin();
            let args = MessagesArgs {
                action,
                target: KeyedTarget { dir: t.dir, project: t.project, endpoint: t.endpoint, key_env: t.key_env },
                json: t.json,
                yes,
                interactive: stdin.is_terminal() && !t.json,
            };
            let var = |k: &str| std::env::var(k).ok();
            mcmd::run(&args, CliEnv::from_process(), &var, &mut stdin.lock(), &mut out, &mut err)
        }
        Command::Privacy { action } => {
            use std::io::IsTerminal;
            use zarpa_cli::commands::keyed::KeyedTarget;
            use zarpa_cli::commands::privacy::{self as pcmd, PrivacyAction, PrivacyArgs};
            let (action, yes, t) = match action {
                PrivacyCommand::Show { target } => (PrivacyAction::Show, false, target),
                PrivacyCommand::Pending { target } => (PrivacyAction::Pending, false, target),
                PrivacyCommand::Restore { user, yes, target } => (PrivacyAction::Restore { user }, yes, target),
                PrivacyCommand::Erasures { verify, target } => (PrivacyAction::Erasures { verify }, false, target),
                PrivacyCommand::Export { user, output, target } => {
                    (PrivacyAction::Export { user, output }, false, target)
                }
            };
            let stdin = std::io::stdin();
            let args = PrivacyArgs {
                action,
                target: KeyedTarget { dir: t.dir, project: t.project, endpoint: t.endpoint, key_env: t.key_env },
                json: t.json,
                yes,
                interactive: stdin.is_terminal() && !t.json,
            };
            let var = |k: &str| std::env::var(k).ok();
            pcmd::run(&args, CliEnv::from_process(), &var, &mut stdin.lock(), &mut out, &mut err)
        }
        Command::Mcp { endpoint, dir } => {
            let stdin = std::io::stdin();
            let mut input = stdin.lock();
            mcp::run(&mcp::McpArgs { endpoint, dir }, CliEnv::from_process(), &mut input, &mut out, &mut err)
        }
        Command::Doctor { dir, project, endpoint, json, compat } => doctor::run(
            &doctor::DoctorArgs { dir, project, endpoint, json, compat },
            CliEnv::from_process(),
            &mut out,
            &mut err,
        ),
    };
    let _ = out.flush();
    if let Some(endpoint) = warn {
        let var = |k: &str| std::env::var(k).ok();
        if !zarpa_cli::usage::disabled(&var) {
            // Read again without printing the login's expiry notice twice.
            let env = CliEnv::from_vars(&var, &mut std::io::sink());
            zarpa_cli::usage::after_command(&env, endpoint.as_deref(), time::OffsetDateTime::now_utc(), &mut err);
        }
    }
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

/// Commands that talk to the engine get the usage warning afterwards, with
/// the `--endpoint` they used (the check goes nowhere else, review E-I2);
/// `None` for the rest (offline commands, the MCP server, login and
/// logout, and `usage` itself).
fn warns_after(c: &Command) -> Option<Option<String>> {
    let e = |x: &Option<String>| Some(x.clone());
    match c {
        Command::Deploy { endpoint, .. }
        | Command::Doctor { endpoint, compat: false, .. }
        | Command::Link { endpoint, .. }
        | Command::Setup { endpoint, dry_run: false, .. }
        | Command::Init { endpoint, .. }
        | Command::Whoami { endpoint, offline: false, .. }
        | Command::Fn { action: FnCommand::Download { endpoint, .. } } => e(endpoint),
        Command::Site { action } => match action {
            SiteCommand::List { target }
            | SiteCommand::Rollback { target, .. }
            | SiteCommand::Download { target, .. }
            | SiteCommand::AlwaysOn { target, .. }
            | SiteCommand::Open { target, .. }
            | SiteCommand::Subdomain { target, .. } => e(&target.endpoint),
        },
        Command::Env { action } => match action {
            EnvCommand::Set { target, .. }
            | EnvCommand::List { target }
            | EnvCommand::Pull { target }
            | EnvCommand::Unset { target, .. } => e(&target.endpoint),
        },
        Command::Schema { action } => match action {
            SchemaCommand::Diff { target } | SchemaCommand::Prune { target, .. } => e(&target.endpoint),
        },
        Command::Domains { action } => match action {
            DomainsCommand::List { target, .. }
            | DomainsCommand::Add { common: target, .. }
            | DomainsCommand::Verify { target, .. }
            | DomainsCommand::Remove { target, .. }
            | DomainsCommand::Events { target, .. } => e(&target.endpoint),
        },
        Command::Github { action } => match action {
            GithubCommand::Status { target }
            | GithubCommand::Connect { target, .. }
            | GithubCommand::Disconnect { target }
            | GithubCommand::Deploy { target, .. } => e(&target.endpoint),
        },
        Command::Videos { action } => match action {
            VideosCommand::List { target }
            | VideosCommand::Get { target, .. }
            | VideosCommand::Create { target, .. }
            | VideosCommand::Renditions { target, .. }
            | VideosCommand::Captions { action: CaptionsCommand::Add { target, .. } }
            | VideosCommand::Player { target, .. }
            | VideosCommand::Delete { target, .. } => e(&target.endpoint),
        },
        Command::Messages { action } => match action {
            MessagesCommand::List { target, .. }
            | MessagesCommand::Resend { target, .. }
            | MessagesCommand::Retry { target, .. }
            | MessagesCommand::Why { target, .. }
            | MessagesCommand::Test { target, .. } => e(&target.endpoint),
        },
        Command::Privacy { action } => match action {
            PrivacyCommand::Show { target }
            | PrivacyCommand::Pending { target }
            | PrivacyCommand::Restore { target, .. }
            | PrivacyCommand::Erasures { target, .. }
            | PrivacyCommand::Export { target, .. } => e(&target.endpoint),
        },
        Command::Db { action } => match action {
            DbCommand::Snapshots { target }
            | DbCommand::Restore {
                sub:
                    Some(
                        RestoreCommand::Status { target, .. }
                        | RestoreCommand::Undo { target, .. }
                        | RestoreCommand::Cancel { target, .. },
                    ),
                ..
            }
            | DbCommand::Restore { sub: None, target, .. } => e(&target.endpoint),
        },
        _ => None,
    }
}
