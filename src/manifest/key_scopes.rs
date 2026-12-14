//! The scopes a Zarpa project API key may hold, for `generate: "apikey"`
//! variables and `zarpa keys create`. A copy of the engine's
//! `zarpa_auth::keys::Scope` names, without `account` (a user scope that
//! no key holds) and without wildcards. The engine checks again: an agent
//! token mints only runtime scopes, and never more than the caller holds.

/// Every key scope the engine knows, in its order.
pub const KEY_SCOPES: [&str; 49] = [
    "databases.read",
    "databases.write",
    "collections.read",
    "collections.write",
    "tables.read",
    "tables.write",
    "columns.read",
    "columns.write",
    "attributes.read",
    "attributes.write",
    "indexes.read",
    "indexes.write",
    "documents.read",
    "documents.write",
    "rows.read",
    "rows.write",
    "users.read",
    "users.write",
    "users.status.read",
    "sessions.read",
    "sessions.write",
    "teams.read",
    "teams.write",
    "buckets.read",
    "buckets.write",
    "files.read",
    "files.write",
    "functions.read",
    "functions.write",
    "executions.read",
    "executions.write",
    "sites.read",
    "sites.write",
    "domains.read",
    "domains.write",
    "rooms.read",
    "rooms.write",
    "providers.read",
    "providers.write",
    "messages.read",
    "messages.write",
    "tokens.read",
    "tokens.write",
    "project.oauth2.read",
    "project.oauth2.write",
    "videos.read",
    "videos.write",
    "project.videos.profiles.read",
    "project.videos.profiles.write",
];

/// Why `scope` cannot be a key's scope; `None` when it can.
pub fn refusal(scope: &str) -> Option<String> {
    let shown = crate::term::line(scope);
    if scope == "account" {
        return Some("\"account\" is a user scope: no API key holds it".into());
    }
    if scope.contains('*') {
        return Some(format!("\"{shown}\": wildcards are not allowed; list each scope"));
    }
    (!KEY_SCOPES.contains(&scope)).then(|| format!("\"{shown}\" is not a project key scope Zarpa supports"))
}

/// Splits `a,b` (spaces allowed) and checks every scope: at least one,
/// no duplicates, each a key scope.
pub fn parse_list(raw: &str) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for s in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(why) = refusal(s) {
            return Err(why);
        }
        if !out.iter().any(|o| o == s) {
            out.push(s.to_string());
        }
    }
    if out.is_empty() {
        return Err("list at least one scope (for example documents.read,documents.write)".into());
    }
    Ok(out)
}
