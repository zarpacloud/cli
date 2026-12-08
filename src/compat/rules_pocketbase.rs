//! PocketBase: the `pocketbase` JS SDK (`new PocketBase(`, record calls
//! on `pb.collection(…)`, auth, realtime, files, filter strings, expand)
//! and the server's `pb_hooks` and `pb_migrations`. Each maps to its
//! Zarpa counterpart through the Appwrite SDKs; filter strings get the
//! `Query` calls they become when they are simple enough to translate.
use super::{PlanSteps, Report, finding, uses};
use crate::detect::Pkg;
use regex::Regex;
use std::sync::LazyLock;

static NEW_CLIENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bnew\s+PocketBase\s*\(").expect("pb regex"));
/// `.collection(<name>).<method>(`.
static CALL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\.collection\s*\(\s*([^()]*?)\s*\)\s*\.\s*([A-Za-z0-9_]+)\s*\(").expect("collection regex")
});
/// `filter: '…'` (or "…") and `pb.filter('…'` (not `Array.filter` or jQuery's).
static FILTER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:\bfilter\s*:\s*|\bpb\s*\.\s*filter\s*\(\s*)(?:'([^']*)'|"([^"]*)"|`([^`]*)`)"#)
        .expect("filter regex")
});
static EXPAND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bexpand\s*:").expect("expand regex"));
static FILES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\.files\s*\.\s*(getURL|getUrl|getToken)\s*\(").expect("files regex"));
static AUTH_STORE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\.authStore\b").expect("authStore regex"));
static REALTIME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\.realtime\s*\.\s*subscribe\s*\(").expect("realtime regex"));
static SEND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bpb\s*\.\s*send\s*\(").expect("send regex"));

/// Usage, status, Zarpa counterpart and effort of a record or auth method.
fn method(name: &str, collection: &str) -> (&'static str, &'static str, &'static str) {
    match name {
        "getList" | "getFullList" | "getFirstListItem" => (
            "partial",
            "databases.listDocuments with Query.limit / Query.offset or Query.cursorAfter; the filter becomes Query calls",
            "medium",
        ),
        "getOne" => ("partial", "databases.getDocument", "low"),
        "create" if collection == "users" => {
            ("partial", "account.create to sign up (or databases.createDocument for profile fields)", "low")
        }
        "create" => ("partial", "databases.createDocument (ID.unique() or the id you choose)", "low"),
        "update" => ("partial", "databases.updateDocument", "low"),
        "delete" => ("partial", "databases.deleteDocument", "low"),
        "subscribe" | "unsubscribe" => (
            "partial",
            "client.subscribe('databases.main.collections.<collection>.documents') (Zarpa realtime)",
            "medium",
        ),
        "authWithPassword" => ("partial", "account.createEmailPasswordSession", "low"),
        "authWithOAuth2" | "authWithOAuth2Code" => {
            ("partial", "account.createOAuth2Session (Google, GitHub and Microsoft are served)", "medium")
        }
        "requestOTP" | "authWithOTP" => (
            "unsupported",
            "email one-time passwords are not served: sign in with email and password or OAuth2",
            "high",
        ),
        "requestPasswordReset" | "confirmPasswordReset" => {
            ("partial", "account.createRecovery / account.updateRecovery", "low")
        }
        "requestVerification" | "confirmVerification" => {
            ("partial", "account.createVerification / account.updateVerification", "low")
        }
        "requestEmailChange" | "confirmEmailChange" => ("partial", "account.updateEmail", "low"),
        "authRefresh" => ("partial", "account.get() (Zarpa sessions renew themselves)", "low"),
        "listAuthMethods" => ("partial", "the sign-in methods enabled in the Zarpa console", "low"),
        "impersonate" => ("unsupported", "impersonation is not served: act with a server key instead", "high"),
        _ => ("partial", "rewrite it with the Appwrite SDK pointed at Zarpa", "medium"),
    }
}

static CLAUSE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([A-Za-z_][A-Za-z0-9_]*)\s*(!=|>=|<=|!~|=|>|<|~)\s*(.+)$").expect("clause regex"));
static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-?\d+(\.\d+)?$").expect("number regex"));
static PARAM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\{:([A-Za-z_][A-Za-z0-9_]*)\}$").expect("param regex"));

/// One `field op value` clause as a `Query` call.
fn clause(c: &str) -> Option<String> {
    let caps = CLAUSE.captures(c.trim())?;
    let field = match &caps[1] {
        "id" => "$id",
        "created" => "$createdAt",
        "updated" => "$updatedAt",
        f => f,
    };
    let raw = caps[3].trim();
    let value = if (raw.starts_with('"') && raw.ends_with('"') || raw.starts_with('\'') && raw.ends_with('\''))
        && raw.len() >= 2
    {
        serde_json::to_string(&raw[1..raw.len() - 1]).ok()?
    } else if NUMBER.is_match(raw) || matches!(raw, "true" | "false" | "null") {
        raw.to_string()
    } else if let Some(p) = PARAM.captures(raw) {
        // `pb.filter('x = {:x}', {x})`: the bound variable.
        p[1].to_string()
    } else {
        // Another field, `@request`, `@now` or a macro: by hand.
        return None;
    };
    let f = serde_json::to_string(field).ok()?;
    Some(match (&caps[2], value.as_str()) {
        // PocketBase's `x = ""` means empty or missing, and the import
        // leaves empty values out: on Zarpa both are a missing value.
        ("=", "null" | "\"\"") => format!("Query.isNull({f})"),
        ("!=", "null" | "\"\"") => format!("Query.isNotNull({f})"),
        // `%` is a wildcard in PocketBase's `~`, a literal in contains.
        ("~" | "!~", v) if v.contains('%') => return None,
        ("=", v) => format!("Query.equal({f}, {v})"),
        ("!=", v) => format!("Query.notEqual({f}, {v})"),
        (">", v) => format!("Query.greaterThan({f}, {v})"),
        (">=", v) => format!("Query.greaterThanEqual({f}, {v})"),
        ("<", v) => format!("Query.lessThan({f}, {v})"),
        ("<=", v) => format!("Query.lessThanEqual({f}, {v})"),
        ("~", v) => format!("Query.contains({f}, {v})"),
        ("!~", v) => format!("Query.notContains({f}, {v})"),
        _ => return None,
    })
}

/// The `Query` calls a PocketBase filter becomes, joined for a queries
/// array, or `None` when it needs a person (parentheses, `?=` any-of
/// operators, nested fields, `@request`, macros, template expressions).
pub fn filter_to_queries(filter: &str) -> Option<String> {
    let f = filter.trim();
    // A field path (`a.b`), an any-of operator (`?=`) or `@request` fails
    // the clause pattern; parentheses and expressions are refused here.
    if f.is_empty() || f.contains(['(', ')']) || f.contains("${") || f.contains("//") {
        return None;
    }
    let groups: Vec<Vec<String>> = f
        .split("||")
        .map(|g| g.split("&&").map(clause).collect::<Option<Vec<String>>>())
        .collect::<Option<Vec<_>>>()?;
    if groups.len() == 1 {
        return Some(groups.into_iter().next()?.join(", "));
    }
    let parts: Vec<String> = groups
        .into_iter()
        .map(|g| if g.len() == 1 { g.join("") } else { format!("Query.and([{}])", g.join(", ")) })
        .collect();
    Some(format!("Query.or([{}])", parts.join(", ")))
}

pub fn apply(pkg: &Pkg, files: &[(String, String)], r: &mut Report) {
    let server_dir = |p: &str, d: &str| p.starts_with(&format!("{d}/")) || p.contains(&format!("/{d}/"));
    let server_side = files.iter().any(|(p, _)| server_dir(p, "pb_hooks") || server_dir(p, "pb_migrations"));
    if !uses(pkg, &["pocketbase"]) && !server_side {
        return;
    }
    let (mut calls, mut filters, mut expands, mut hooks, mut realtime) = (0, 0, 0, 0, 0);
    let mut migrations = false;
    let add = |r: &mut Report, usage: &str, path: &str, line: usize, status: &str, zarpa: &str, effort: &str| {
        r.findings.push(finding("pocketbase", usage, path, line, status, zarpa, effort));
    };
    // Only `pb_hooks` or `pb_migrations`, without the SDK: the app code is
    // not PocketBase's (a Firestore `.collection('x')` is not a record call).
    let sdk = uses(pkg, &["pocketbase"]);
    for (path, text) in files {
        if server_dir(path, "pb_hooks") {
            hooks += 1;
            add(
                r,
                "pb_hooks",
                path,
                1,
                "partial",
                "move each hook into a Zarpa function (database events or HTTP)",
                "high",
            );
            continue;
        }
        if server_dir(path, "pb_migrations") {
            if !migrations {
                migrations = true;
                add(
                    r,
                    "pb_migrations",
                    path,
                    1,
                    "partial",
                    "zarpa import pocketbase creates the collections from the running server; declare later changes in zarpa.json",
                    "medium",
                );
            }
            continue;
        }
        if !sdk {
            continue;
        }
        // `expand:` is a PocketBase option only where the file talks to it.
        let pb_file = text.contains("pocketbase") || text.contains(".collection(");
        let lines: Vec<&str> = text.lines().collect();
        for (i, line) in lines.iter().copied().enumerate() {
            let n = i + 1;
            // A chain broken after `.collection(…)` (Prettier) continues on the next line.
            let joined;
            let call_line = if line.contains(".collection(") && !CALL.is_match(line) && i + 1 < lines.len() {
                joined = format!("{line}{}", lines[i + 1].trim());
                joined.as_str()
            } else {
                line
            };
            if NEW_CLIENT.is_match(line) {
                add(
                    r,
                    "new PocketBase()",
                    path,
                    n,
                    "partial",
                    "new Client().setEndpoint(<Zarpa endpoint>).setProject(<project id>) with Databases, Account and Storage",
                    "low",
                );
            }
            for c in CALL.captures_iter(call_line) {
                calls += 1;
                let name = c[1].trim_matches(|ch| matches!(ch, '\'' | '"' | '`'));
                let shown = if c[1].starts_with(['\'', '"', '`']) { format!("'{name}'") } else { "…".into() };
                let usage = format!("collection({shown}).{}", &c[2]);
                if name == "_superusers" {
                    add(
                        r,
                        &usage,
                        path,
                        n,
                        "partial",
                        "server code with a zk_ key; there is no superuser sign-in",
                        "medium",
                    );
                    continue;
                }
                if matches!(&c[2], "subscribe" | "unsubscribe") {
                    realtime += 1;
                }
                let (status, zarpa, effort) = method(&c[2], name);
                add(r, &usage, path, n, status, zarpa, effort);
            }
            for c in FILTER.captures_iter(line) {
                filters += 1;
                let text = c.get(1).or_else(|| c.get(2)).or_else(|| c.get(3)).map_or("", |m| m.as_str());
                let zarpa = match filter_to_queries(text) {
                    Some(q) => format!("queries: [{q}]"),
                    None => "rewrite it as Query calls by hand (nested fields, any-of operators or @request do not translate)".into(),
                };
                let shown: String = text.chars().take(80).collect();
                add(r, &format!("filter '{shown}'"), path, n, "partial", &zarpa, "medium");
            }
            if pb_file && EXPAND.is_match(line) {
                expands += 1;
                add(
                    r,
                    "expand",
                    path,
                    n,
                    "partial",
                    "Zarpa has no relationship attributes: relations hold plain ids, read the related documents by id",
                    "medium",
                );
            }
            if let Some(c) = FILES.captures(line) {
                let zarpa = if &c[1] == "getToken" {
                    "file permissions or Zarpa signed file links"
                } else {
                    "storage.getFileView(bucket, fileId): the record's field holds the Zarpa file id after the import"
                };
                add(r, &format!("files.{}", &c[1]), path, n, "partial", zarpa, "low");
            }
            if AUTH_STORE.is_match(line) {
                add(r, "authStore", path, n, "partial", "account.get() and the SDK's own session", "medium");
            }
            if REALTIME.is_match(line) {
                realtime += 1;
                add(r, "realtime.subscribe", path, n, "partial", "client.subscribe on document channels", "medium");
            }
            if SEND.is_match(line) {
                add(r, "pb.send()", path, n, "partial", "a Zarpa function (functions.createExecution)", "high");
            }
        }
    }
    let mut steps = vec![
        "Move collections, records, users (with their bcrypt password hashes: PocketBase 0.39+ through its SQL API, or --sqlite pb_data/data.db) and files with zarpa import pocketbase --url <server>, after a --dry-run".to_string(),
    ];
    if calls > 0 {
        steps.push(format!(
            "Replace the PocketBase SDK: rewrite the {calls} collection call(s) with the Appwrite SDK pointed at Zarpa"
        ));
    }
    if filters > 0 {
        steps.push(format!("Turn the {filters} filter string(s) into Query arrays (each finding suggests them)"));
    }
    if expands > 0 {
        steps.push(format!(
            "Replace the {expands} expand(s): relations are plain ids, so read the related documents by id"
        ));
    }
    steps.push(
        "Express the API rules as collection and document permissions (the import lists each rule with a suggestion)"
            .into(),
    );
    if realtime > 0 {
        steps.push("Move realtime subscriptions to Zarpa document channels".into());
    }
    if hooks > 0 {
        steps.push(format!("Move the {hooks} pb_hooks file(s) into Zarpa functions"));
    }
    r.plan.push(PlanSteps { source: "pocketbase".into(), steps });
}

#[cfg(test)]
mod tests {
    use super::filter_to_queries;

    #[test]
    fn simple_filters_become_queries() {
        assert_eq!(
            filter_to_queries("published = true && author = \"u1\"").as_deref(),
            Some("Query.equal(\"published\", true), Query.equal(\"author\", \"u1\")")
        );
        assert_eq!(
            filter_to_queries("created >= '2024-01-01' && views > 10").as_deref(),
            Some("Query.greaterThanEqual(\"$createdAt\", \"2024-01-01\"), Query.greaterThan(\"views\", 10)")
        );
        assert_eq!(
            filter_to_queries("status = 'draft' || status = 'review' && owner != null").as_deref(),
            Some(
                "Query.or([Query.equal(\"status\", \"draft\"), Query.and([Query.equal(\"status\", \"review\"), Query.isNotNull(\"owner\")])])"
            )
        );
        assert_eq!(filter_to_queries("title ~ 'abc'").as_deref(), Some("Query.contains(\"title\", \"abc\")"));
        assert_eq!(filter_to_queries("slug = {:slug}").as_deref(), Some("Query.equal(\"slug\", slug)"));
        // Empty means missing: the import leaves empty values out.
        assert_eq!(filter_to_queries("parent = \"\"").as_deref(), Some("Query.isNull(\"parent\")"));
        assert_eq!(filter_to_queries("parent != ''").as_deref(), Some("Query.isNotNull(\"parent\")"));
    }

    #[test]
    fn complex_filters_need_a_person() {
        for f in [
            "(a = 1 || b = 2) && c = 3",
            "tags.slug ?= 'news'",
            "author = @request.auth.id",
            "author.name = 'x'",
            "a = b",
            "",
            "x = ${y}",
            "title ~ 'a%b'",
        ] {
            assert_eq!(filter_to_queries(f), None, "{f}");
        }
    }
}
