//! `zarpa keys create --name <name> --scopes a,b --env-file <file>
//! [--var SERVER_API_KEY] [--expires 90d]`: a project API key for local
//! development, minted by the console (`POST /projects/{id}/keys`) and
//! written only into the env file as `VAR=value`: never on screen, never
//! in `--json`, never on argv. The file keeps every other line, ends up
//! mode 0600, and is git-ignored in a repository (a tracked one is warned
//! about loudly). Without `--env-file` nothing is created.
use super::{CliEnv, Failure, finish, project_target, runtime, usage, vouch_explicit};
use crate::console::{ConsoleApi, seg};
use crate::exit;
use crate::git::Git;
use crate::http::Secret;
use crate::manifest::key_scopes;
use crate::term;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};

/// The variable the SDK's `readServerConfig` reads first.
pub const DEFAULT_VAR: &str = "SERVER_API_KEY";
/// Days a key lasts when `--expires` is not given (the engine's default).
pub const DEFAULT_DAYS: u32 = 90;
/// The longest `--expires` (the engine caps an agent token's keys lower).
pub const MAX_DAYS: u32 = 3650;

/// Parsed `zarpa keys create` flags.
#[derive(Debug, Clone, Default)]
pub struct KeysArgs {
    pub name: String,
    /// `a,b`.
    pub scopes: String,
    pub env_file: Option<PathBuf>,
    /// Default [`DEFAULT_VAR`].
    pub var: Option<String>,
    /// `Nd`; default [`DEFAULT_DAYS`].
    pub expires: Option<String>,
    pub dir: PathBuf,
    pub project: Option<String>,
    pub endpoint: Option<String>,
    pub json: bool,
    pub git: Git,
}

/// `90d` as days (1 to [`MAX_DAYS`]).
pub fn parse_expires(raw: &str) -> Result<u32, String> {
    let raw = raw.trim();
    if raw.eq_ignore_ascii_case("never") {
        return Err("keys made with zarpa always expire (agent tokens cannot mint keys that never expire); \
                    pass --expires <days>d, for example 90d"
            .into());
    }
    raw.strip_suffix('d')
        .and_then(|n| n.parse::<u32>().ok())
        .filter(|d| (1..=MAX_DAYS).contains(d))
        .ok_or_else(|| format!("--expires takes days, 1d to {MAX_DAYS}d (for example 90d)"))
}

/// First 8 hex characters of the SHA-256 of `value`: matches the
/// fingerprint the engine shows, never reveals the value.
pub fn fingerprint(value: &str) -> String {
    Sha256::digest(value.as_bytes()).iter().take(4).map(|b| format!("{b:02x}")).collect()
}

/// A variable name an env file and the SDK read; never a public one.
fn check_var(var: &str) -> Result<(), Failure> {
    let ok = !var.is_empty()
        && var.len() <= 255
        && !var.starts_with(|c: char| c.is_ascii_digit())
        && var.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !ok {
        return Err(usage(format!("--var {} is not a variable name (letters, digits and _)", term::line(var))));
    }
    if crate::envfile::PUBLIC_PREFIXES.iter().chain(&crate::manifest::PUBLIC_PREFIXES).any(|p| var.starts_with(p)) {
        return Err(usage(format!(
            "--var {var}: that prefix sends the value to the browser; a server key needs a private name such as \
             {DEFAULT_VAR}"
        )));
    }
    Ok(())
}

/// Runs the command.
pub fn run(args: &KeysArgs, env: CliEnv, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let result = create(args, env, out, err);
    finish("keys", result, err)
}

fn create(args: &KeysArgs, env: CliEnv, out: &mut dyn Write, err: &mut dyn Write) -> Result<i32, Failure> {
    let io = |e: std::io::Error| runtime(e);
    let var = args.var.clone().unwrap_or_else(|| DEFAULT_VAR.to_string());
    let Some(env_file) = &args.env_file else {
        return Err(usage(format!(
            "zarpa keys create never prints a key: pass --env-file (for example --env-file .env.local) and it is \
             written there as {var}=…, mode 0600, git-ignored"
        )));
    };
    check_var(&var)?;
    let name = args.name.trim();
    if name.is_empty() || name.chars().count() > 128 {
        return Err(usage("--name takes 1 to 128 characters"));
    }
    let scopes = key_scopes::parse_list(&args.scopes).map_err(usage)?;
    let days = args.expires.as_deref().map_or(Ok(DEFAULT_DAYS), parse_expires).map_err(usage)?;
    let (folder, file) = split_env_file(&args.dir, env_file)?;

    let target = project_target(&args.dir, args.endpoint.as_deref(), args.project.as_deref(), &env)?;
    let token = env.token_for(&target.endpoint).map_err(|e| usage(format!("{e:#}")))?;
    let console = ConsoleApi::new(target.endpoint.clone(), token);
    vouch_explicit(&console, &target, &args.dir, env.config_dir.as_deref(), out, err)?;
    let path = format!("/projects/{}/keys", seg(&target.project).map_err(runtime)?);
    let answer = console
        .post(&path, &json!({"name": name, "scopes": scopes, "expiresInDays": days}))
        .map_err(|e| super::hosting::engine("keys create", &e))?;
    let item = answer.get("item").cloned().unwrap_or(Value::Null);
    let id = item["id"].as_str().unwrap_or("").to_string();
    let Some(secret) = answer.get("secret").and_then(Value::as_str).map(Secret::new) else {
        return Err(Failure(exit::RUNTIME, "the engine answered without the key; nothing was written".into()));
    };

    let tightened = looser_than_0600(&folder.join(&file));
    if let Err(e) = crate::envfile::merge_env_file(&folder, &file, &[(var.clone(), secret.expose().to_string())]) {
        return Err(Failure(
            exit::RUNTIME,
            format!(
                "key {} was created but could not be written ({e:#}); it was never shown: revoke it in the console \
                 (the project's Keys page) and run again",
                term::line(&id)
            ),
        ));
    }
    let fp = fingerprint(secret.expose());
    drop(secret);
    let git = super::keys_git::protect(&args.git, &folder, &file, err)?;
    let summary = json!({
        "ok": true, "id": id, "name": item["name"].as_str().unwrap_or(name),
        "scopes": item.get("scopes").filter(|s| s.is_array()).cloned().unwrap_or(json!(scopes)),
        "expiresAt": item["expiresAt"], "fingerprint": fp, "envFile": folder.join(&file).display().to_string(),
        "var": var, "tightened": tightened, "gitignored": git.ignored, "tracked": git.tracked,
    });
    if args.json {
        writeln!(out, "{summary}").map_err(io)?;
        return Ok(exit::OK);
    }
    let scopes: Vec<&str> = summary["scopes"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let expires = summary["expiresAt"].as_str().map_or_else(|| format!("in {days} days"), str::to_string);
    let lines = [
        format!(
            "key {} created: scopes {}, expires {}, fingerprint {fp}",
            summary["name"].as_str().unwrap_or(""),
            scopes.join(", "),
            expires
        ),
        format!("{var} written to {} (mode 0600); the key is never shown", summary["envFile"].as_str().unwrap_or("")),
    ];
    for l in lines {
        writeln!(out, "{}", term::line(&l)).map_err(io)?;
    }
    if tightened {
        writeln!(out, "{} was readable by others: its mode is 0600 now", term::line(&file)).map_err(io)?;
    }
    Ok(exit::OK)
}

/// The env file's folder (which must exist) and file name; a relative
/// path is inside the project folder.
fn split_env_file(dir: &Path, raw: &Path) -> Result<(PathBuf, String), Failure> {
    let path = if raw.is_absolute() { raw.to_path_buf() } else { dir.join(raw) };
    let file = path
        .file_name()
        .and_then(|f| f.to_str())
        .filter(|f| !f.is_empty() && *f != "." && *f != "..")
        .ok_or_else(|| usage(format!("--env-file {} names no file", raw.display())))?
        .to_string();
    let folder = path.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
    let folder = if folder.as_os_str().is_empty() { PathBuf::from(".") } else { folder };
    if !folder.is_dir() {
        return Err(usage(format!("the folder of --env-file {} does not exist", raw.display())));
    }
    Ok((folder, file))
}

/// Whether `path` exists and others than its owner may read or write it.
fn looser_than_0600(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o177 != 0)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        false
    }
}
