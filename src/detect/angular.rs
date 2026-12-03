//! Angular: `angular.json` names the project and its output folder. The
//! application builder writes the browser files to `<outputPath>/browser`
//! (the older browser builder to `<outputPath>` itself); with
//! `@angular/ssr` and an `ssr` build option the app is a Node server.
use super::{Ctx, Found};
use crate::manifest::SiteAdapter;
use serde_json::Value;

pub fn rule(ctx: &Ctx) -> Option<Found> {
    let text = ctx.read("angular.json")?;
    let Ok(cfg) = serde_json::from_str::<Value>(&text) else {
        ctx.warn("angular_json_invalid", "angular.json is not valid JSON; its output folder is a guess");
        return Some(fallback(ctx));
    };
    let projects = cfg.get("projects").and_then(Value::as_object);
    let name = cfg
        .get("defaultProject")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            projects.and_then(|ps| {
                ps.iter()
                    .find(|(_, p)| p.get("projectType").and_then(Value::as_str) == Some("application"))
                    .map(|(k, _)| k.clone())
            })
        })
        .unwrap_or_else(|| "app".into());
    let build = projects.and_then(|ps| ps.get(&name)).and_then(|p| p.pointer("/architect/build"));
    let options = build.and_then(|b| b.get("options"));
    let builder = build.and_then(|b| b.get("builder")).and_then(Value::as_str).unwrap_or("");
    let output_path = match options.and_then(|o| o.get("outputPath")) {
        Some(Value::String(s)) => s.clone(),
        Some(o @ Value::Object(_)) => o.get("base").and_then(Value::as_str).unwrap_or("").to_string(),
        _ => format!("dist/{name}"),
    };
    let base = output_path.trim_start_matches("./").trim_end_matches('/').to_string();
    let browser_only = builder.ends_with(":browser");
    let browser = if browser_only { base.clone() } else { format!("{base}/browser") };
    let ssr = ctx.pkg().has("@angular/ssr")
        && options.is_some_and(|o| o.get("ssr").is_some_and(|s| !matches!(s, Value::Bool(false) | Value::Null)));
    if ssr {
        return Some(Found {
            plan: ctx.node_plan(&format!("node {base}/server/server.mjs"), &[browser.as_str()]),
            reason: format!(
                "angular.json builds {name} with server rendering: a Node server with {browser} served as files"
            ),
            fixes: Vec::new(),
        });
    }
    let mut plan = ctx.plan("angular", SiteAdapter::Static, ctx.run("build"), &format!("./{browser}"));
    plan.fallback = Some("index.html".into());
    Some(Found {
        plan,
        reason: format!("angular.json builds {name} as a static single-page app in {browser}"),
        fixes: Vec::new(),
    })
}

fn fallback(ctx: &Ctx) -> Found {
    let mut plan = ctx.plan("angular", SiteAdapter::Static, ctx.run("build"), "./dist/angular/browser");
    plan.fallback = Some("index.html".into());
    Found { plan, reason: "angular.json found: a static single-page app".into(), fixes: Vec::new() }
}
