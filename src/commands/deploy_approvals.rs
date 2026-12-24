//! App keys an earlier `zarpa deploy` asked for that still wait for a
//! person: deploying again before the decision reuses the request instead
//! of filling the approvals list with copies.
use crate::console::{ConsoleApi, seg};
use crate::vars::Target;
use serde_json::Value;

/// The approvals this login requested, newest first; empty when they cannot
/// be read (the deploy then just asks).
pub(crate) fn requested(console: &ConsoleApi) -> Vec<Value> {
    let read = || {
        let org = console.me()?.org_id;
        console.get(&format!("/orgs/{}/approvals", seg(&org)?))
    };
    match read() {
        Ok(Value::Array(list)) => list,
        _ => Vec::new(),
    }
}

/// The pending approval among `list` for an app key in `name` of `target`
/// with exactly `scopes`: one asked with other scopes is not the same.
pub(crate) fn app_key(list: &[Value], project: &str, target: &Target, name: &str, scopes: &[String]) -> Option<String> {
    let at = match target {
        Target::Site(id) => format!("sites/{id}/variables/{name}"),
        Target::Function(id) => format!("functions/{id}/variables/{name}"),
    };
    let mut want: Vec<&str> = scopes.iter().map(String::as_str).collect();
    want.sort_unstable();
    list.iter()
        .find(|a| {
            let request = &a["payload"]["request"];
            let mut asked: Vec<&str> =
                request["scopes"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            asked.sort_unstable();
            a["status"] == "pending"
                && a["action"] == "variable.generate"
                && a["projectId"] == project
                && a["environment"].is_null()
                && a["target"] == at.as_str()
                && request["kind"] == "apikey"
                && asked == want
        })
        .and_then(|a| a["id"].as_str().map(str::to_string))
}
