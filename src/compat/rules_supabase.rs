//! Supabase: tables, RPC, auth, storage, realtime channels and edge
//! functions in the code, SQL migrations and row-level security policies.
//! Each maps to its Zarpa counterpart; none works unchanged.
use super::{PlanSteps, Report, finding, uses};
use crate::detect::Pkg;
use regex::Regex;
use std::sync::LazyLock;

/// Pattern, usage, status, Zarpa counterpart, effort.
type Rule = (Regex, &'static str, &'static str, &'static str, &'static str);

static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    [
        (r"storage\s*\.\s*from\s*\(", "storage.from()", "partial", "a Zarpa bucket with file permissions", "medium"),
        (r"\.rpc\s*\(", ".rpc()", "unsupported", "move the SQL function into a Zarpa function", "high"),
        (
            r"\.auth\s*\.",
            "auth",
            "partial",
            "Zarpa accounts (email and password, OAuth, anonymous) through the SDK",
            "medium",
        ),
        (r"\.channel\s*\(", ".channel()", "partial", "Zarpa realtime subscriptions or rooms", "medium"),
        (
            r"functions\s*\.\s*invoke\s*\(",
            "functions.invoke()",
            "partial",
            "a Zarpa function (functions.createExecution)",
            "medium",
        ),
    ]
    .into_iter()
    .map(|(re, u, s, z, e)| (Regex::new(re).expect("supabase regex"), u, s, z, e))
    .collect()
});
/// `.from('table')` that is not `storage.from(`.
static FROM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"\.from\s*\(\s*['"`]([A-Za-z0-9_.-]+)['"`]"#).expect("from regex"));
static POLICY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)create\s+policy").expect("policy regex"));

pub fn apply(pkg: &Pkg, files: &[(String, String)], r: &mut Report) {
    if !uses(pkg, &["@supabase/supabase-js", "@supabase/ssr"]) {
        return;
    }
    let (mut tables, mut policies) = (0, 0);
    for (path, text) in files {
        if path.ends_with(".sql") {
            if path.contains("supabase/migrations/") && !r.findings.iter().any(|f| f.usage == "SQL migrations") {
                r.findings.push(finding(
                    "supabase",
                    "SQL migrations",
                    path,
                    1,
                    "partial",
                    "declare the tables as collections in zarpa.json; SQL is not run",
                    "medium",
                ));
            }
            for (i, _) in text.lines().enumerate().filter(|(_, l)| POLICY.is_match(l)) {
                policies += 1;
                r.findings.push(finding(
                    "supabase",
                    "RLS policy",
                    path,
                    i + 1,
                    "partial",
                    "write it as collection and document permissions (checklist, not translated automatically)",
                    "medium",
                ));
            }
            continue;
        }
        for (i, line) in text.lines().enumerate() {
            for (re, usage, status, zarpa, effort) in RULES.iter() {
                if re.is_match(line) {
                    r.findings.push(finding("supabase", usage, path, i + 1, status, zarpa, effort));
                }
            }
            for c in FROM.captures_iter(line) {
                let before = &line[..c.get(0).map_or(0, |m| m.start())];
                if before.trim_end().ends_with("storage") {
                    continue;
                }
                tables += 1;
                r.findings.push(finding(
                    "supabase",
                    &format!(".from('{}')", &c[1]),
                    path,
                    i + 1,
                    "partial",
                    "a Zarpa collection; rewrite the query with the SDK's databases or tablesDB calls",
                    "medium",
                ));
            }
        }
    }
    let mut steps = vec![
        "Create a Zarpa project; declare each table as a collection in zarpa.json (zarpa deploy --schema)".to_string(),
        "Move users with their bcrypt password hashes so people keep signing in".to_string(),
    ];
    if tables > 0 {
        steps.push(format!("Rewrite the {tables} table query(ies) with the Appwrite SDK pointed at Zarpa"));
    }
    if policies > 0 {
        steps.push(format!("Turn the {policies} RLS policy(ies) into collection and document permissions"));
    }
    steps.push("Move RPC and edge functions into Zarpa functions, and channels into realtime subscriptions".into());
    r.plan.push(PlanSteps { source: "supabase".into(), steps });
}
