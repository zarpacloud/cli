//! `zarpa privacy`: your app users' privacy requests from the terminal.
//!
//! - `show`: the project's account deletion settings (grace period, recent
//!   sign-in, files, declared collections).
//! - `pending`: users who asked to delete their account and when it happens.
//! - `restore <userId>`: takes back a user's deletion request. Asks first on
//!   a terminal; `--yes` elsewhere.
//! - `erasures [--verify <userId>]`: the deletion records, or whether one
//!   user id was deleted (exit 1 when there is no record).
//! - `export <userId> -o file`: the user's data as JSON, every page, for a
//!   request that came by email. The file is created new (never overwritten)
//!   and readable only by you; `--json` prints it instead.
//!
//! There is no command that deletes accounts or organizations: a user
//! deletes their own account from the app, a person does it in the console.
//! Reading users' data needs a project key with `users.read` (`--key-env`):
//! an agent login's session key never reads it.
use super::keyed::{self, KeyedTarget, check_id, confirmed, mask};
use super::{CliEnv, Failure, finish, runtime, usage};
use crate::console::seg;
use crate::exit;
use crate::project::{Method, ProjectApi};
use crate::term;
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::path::PathBuf;

/// Export pages read at most (1 000 documents each).
const MAX_PAGES: usize = 1_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrivacyAction {
    Show,
    Pending,
    Restore { user: String },
    Erasures { verify: Option<String> },
    Export { user: String, output: Option<PathBuf> },
}

#[derive(Debug, Clone)]
pub struct PrivacyArgs {
    pub action: PrivacyAction,
    pub target: KeyedTarget,
    pub json: bool,
    /// `restore --yes`.
    pub yes: bool,
    /// Someone can answer a question on the terminal.
    pub interactive: bool,
}

pub fn run(
    args: &PrivacyArgs,
    env: CliEnv,
    var: &dyn Fn(&str) -> Option<String>,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let result = privacy(args, env, var, input, out, err);
    finish("privacy", result, err)
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

fn n(v: &Value, k: &str) -> u64 {
    v.get(k).and_then(Value::as_u64).unwrap_or(0)
}

fn print_json(out: &mut dyn Write, v: &Value) -> Result<i32, Failure> {
    writeln!(out, "{v}").map_err(runtime)?;
    Ok(exit::OK)
}

fn user_path(user: &str, tail: &str) -> Result<String, Failure> {
    Ok(format!("/zarpa/users/{}{tail}", seg(user).map_err(|e| usage(e.message))?))
}

/// Every page of a user's export joined: documents and files from all
/// pages, the rest from the first.
pub(crate) fn export_all(api: &ProjectApi, user: &str) -> Result<Value, Failure> {
    let path = user_path(user, "/export")?;
    let get = |cursor: Option<&str>| {
        let query: Vec<(&str, String)> = cursor.map(|c| ("cursor", c.to_string())).into_iter().collect();
        api.get_query(&path, &query)
            .map_err(|e| keyed::engine(&format!("exporting user {user}"), &e, Some("users.read")))
    };
    let mut all = get(None)?;
    let mut cursor = s(&all, "nextCursor").to_string();
    let mut seen = std::collections::HashSet::new();
    let mut pages = 1;
    while !cursor.is_empty() {
        if !seen.insert(cursor.clone()) || pages >= MAX_PAGES {
            return Err(runtime(format!("the export of user {} did not end after {pages} pages", term::line(user))));
        }
        let page = get(Some(&cursor))?;
        pages += 1;
        for k in ["documents", "files"] {
            let more = page.get(k).and_then(Value::as_array).cloned().unwrap_or_default();
            match all.get_mut(k).and_then(Value::as_array_mut) {
                Some(list) => list.extend(more),
                None => all[k] = json!(more),
            }
        }
        cursor = s(&page, "nextCursor").to_string();
    }
    all["nextCursor"] = Value::Null;
    Ok(all)
}

/// Writes `data` to a new file only its owner can read.
fn write_new(path: &PathBuf, data: &[u8]) -> Result<(), Failure> {
    let shown = term::line(&path.display().to_string());
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            usage(format!("{shown} already exists: choose another file (an export never overwrites one)"))
        } else {
            usage(format!("cannot create {shown}: {e}"))
        }
    })?;
    f.write_all(data).and_then(|_| f.flush()).map_err(|e| runtime(format!("cannot write {shown}: {e}")))
}

fn privacy(
    args: &PrivacyArgs,
    env: CliEnv,
    var: &dyn Fn(&str) -> Option<String>,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<i32, Failure> {
    // Everything that needs no engine is checked before any request.
    match &args.action {
        PrivacyAction::Restore { user } | PrivacyAction::Export { user, .. } => check_id("user", user)?,
        PrivacyAction::Erasures { verify: Some(user) } => check_id("user", user)?,
        _ => {}
    }
    // A user's data is personal: it goes to a file, or to stdout only when asked for as JSON.
    if let PrivacyAction::Export { output: None, .. } = &args.action
        && !args.json
    {
        return Err(usage(
            "the export holds the user's personal data: write it to a file with -o <file> (or pass --json to print it)",
        ));
    }
    if let PrivacyAction::Export { output: Some(path), .. } = &args.action
        && path.exists()
    {
        return Err(usage(format!(
            "{} already exists: choose another file (an export never overwrites one)",
            term::line(&path.display().to_string())
        )));
    }
    if let PrivacyAction::Restore { user } = &args.action {
        let go = confirmed(
            args.yes,
            args.interactive,
            &format!("Keep the account of user {} and cancel its deletion?", term::line(user)),
            "restoring an account cancels the user's own deletion request: pass --yes to confirm",
            input,
            err,
        )?;
        if !go {
            writeln!(out, "nothing changed").map_err(runtime)?;
            return Ok(exit::OK);
        }
    }
    let (api, console) = keyed::project_api(&args.target, &env, var)?;
    let io = |e: std::io::Error| runtime(e);
    match &args.action {
        PrivacyAction::Show => {
            let path = format!("/projects/{}/privacy", seg(api.project_id()).map_err(|e| usage(e.message))?);
            let v = console.get(&path).map_err(|e| keyed::engine("reading the privacy settings", &e, None))?;
            if args.json {
                return print_json(out, &v);
            }
            let on = v.get("selfDelete").and_then(Value::as_bool).unwrap_or(false);
            writeln!(out, "users can delete their own account: {}", if on { "yes" } else { "no" }).map_err(io)?;
            writeln!(out, "days to change their mind: {}", n(&v, "graceDays")).map_err(io)?;
            writeln!(out, "a sign-in newer than {} minutes (or the password) is asked first", n(&v, "reauthMinutes"))
                .map_err(io)?;
            let files = v.get("eraseFiles").and_then(Value::as_bool).unwrap_or(false);
            writeln!(out, "files they uploaded are deleted: {}", if files { "yes" } else { "no" }).map_err(io)?;
            let cols = v.get("collections").and_then(Value::as_array).cloned().unwrap_or_default();
            if cols.is_empty() {
                writeln!(out, "no collections declared: documents stay (declare them in the console)").map_err(io)?;
            }
            for c in &cols {
                let mode = if s(c, "mode") == "anonymize" { "anonymized" } else { "deleted" };
                writeln!(
                    out,
                    "  {}/{}: documents whose {} is the user are {mode}",
                    term::line(s(c, "databaseId")),
                    term::line(s(c, "collectionId")),
                    term::line(s(c, "ownerAttribute"))
                )
                .map_err(io)?;
            }
            Ok(exit::OK)
        }
        PrivacyAction::Pending => {
            let v = api
                .get_query("/zarpa/users/pending-deletion", &[])
                .map_err(|e| keyed::engine("listing pending deletions", &e, Some("users.read")))?;
            if args.json {
                return print_json(out, &v);
            }
            let users = v.get("users").and_then(Value::as_array).cloned().unwrap_or_default();
            if users.is_empty() {
                writeln!(out, "no users are waiting to be deleted").map_err(io)?;
            }
            for u in &users {
                writeln!(
                    out,
                    "{}  {}  asked {}  deleted after {}",
                    term::line(s(u, "$id")),
                    mask(s(u, "email")),
                    term::line(s(u, "deletionRequestedAt")),
                    term::line(s(u, "deleteAfter"))
                )
                .map_err(io)?;
            }
            Ok(exit::OK)
        }
        PrivacyAction::Restore { user } => {
            api.call_answer(Method::POST, &user_path(user, "/restore")?, &json!({}))
                .map_err(|e| keyed::engine(&format!("restoring user {user}"), &e, Some("users.write")))?;
            if args.json {
                return print_json(out, &json!({"restored": user}));
            }
            writeln!(
                out,
                "user {} keeps the account: the deletion was cancelled and they can sign in again",
                term::line(user)
            )
            .map_err(io)?;
            Ok(exit::OK)
        }
        PrivacyAction::Erasures { verify: Some(user) } => {
            let v = api
                .get_query("/zarpa/users/erasures/verify", &[("userId", user.clone())])
                .map_err(|e| keyed::engine("checking the deletion record", &e, Some("users.read")))?;
            let erased = v.get("erased").and_then(Value::as_bool) == Some(true);
            if args.json {
                print_json(out, &v)?;
            } else if erased {
                writeln!(out, "user {} was deleted on {}", term::line(user), term::line(s(&v, "erasedAt")))
                    .map_err(io)?;
            } else {
                writeln!(out, "no deletion record for user {}", term::line(user)).map_err(io)?;
            }
            Ok(if erased { exit::OK } else { exit::RUNTIME })
        }
        PrivacyAction::Erasures { verify: None } => {
            let v = api
                .get_query("/zarpa/users/erasures", &[])
                .map_err(|e| keyed::engine("listing deletion records", &e, Some("users.read")))?;
            if args.json {
                return print_json(out, &v);
            }
            let list = v.get("erasures").and_then(Value::as_array).cloned().unwrap_or_default();
            if list.is_empty() {
                writeln!(out, "no deletion records").map_err(io)?;
            }
            for e in &list {
                let sum = e.get("summary").cloned().unwrap_or(Value::Null);
                let docs: u64 = sum
                    .get("documents")
                    .and_then(Value::as_object)
                    .map(|m| m.values().map(|c| n(c, "deleted") + n(c, "anonymized")).sum())
                    .unwrap_or(0);
                let hash: String = s(e, "userHash").chars().take(12).collect();
                writeln!(
                    out,
                    "{}  {}  {}  sessions {}, files {}, documents {docs}, messages {}",
                    term::line(s(e, "erasedAt")),
                    term::line(s(e, "origin")),
                    term::line(&hash),
                    n(&sum, "sessions"),
                    n(&sum, "files"),
                    n(&sum, "messages")
                )
                .map_err(io)?;
            }
            Ok(exit::OK)
        }
        PrivacyAction::Export { user, output } => {
            let all = export_all(&api, user)?;
            let text = serde_json::to_vec_pretty(&all).map_err(runtime)?;
            match output {
                None => {
                    out.write_all(&text).and_then(|_| writeln!(out)).map_err(io)?;
                }
                Some(path) => {
                    write_new(path, &text)?;
                    let count = |k: &str| all.get(k).and_then(Value::as_array).map_or(0, Vec::len);
                    writeln!(
                        out,
                        "wrote the data of user {} to {} ({} documents, {} files listed)",
                        term::line(user),
                        term::line(&path.display().to_string()),
                        count("documents"),
                        count("files")
                    )
                    .map_err(io)?;
                }
            }
            Ok(exit::OK)
        }
    }
}
