//! Vite apps (React, Vue, Svelte, Solid, Preact): a static single-page app
//! in `build.outDir` when the config states it literally, else `dist`.
use super::{Ctx, Found, string_prop};
use crate::manifest::SiteAdapter;

pub fn rule(ctx: &Ctx) -> Option<Found> {
    let p = ctx.pkg.as_ref()?;
    if !p.has("vite") {
        return None;
    }
    let config = ctx.config("vite.config");
    let builds_with_vite = p.script("build").is_some_and(|b| b.contains("vite build"));
    if !builds_with_vite && config.is_none() {
        return None;
    }
    let text = config.as_ref().map_or("", |(_, t)| t.as_str());
    let out = string_prop(text, "outDir").unwrap_or_else(|| "dist".into());
    let out = out.trim_start_matches("./").trim_end_matches('/').to_string();
    let framework = if p.has("react") || p.has("react-dom") {
        "react"
    } else if p.has("vue") {
        "vue"
    } else {
        "vite"
    };
    let build = if p.script("build").is_some() { ctx.run("build") } else { "npx vite build".into() };
    let mut plan = ctx.plan(framework, SiteAdapter::Static, build, &format!("./{out}"));
    plan.fallback = Some("index.html".into());
    Some(Found { plan, reason: format!("Vite builds a static single-page app into {out}/"), fixes: Vec::new() })
}
