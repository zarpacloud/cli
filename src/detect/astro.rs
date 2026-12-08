//! Astro: static unless `output` is `server` (or the older `hybrid`). A
//! server build runs with `@astrojs/node` in `standalone` mode; another
//! adapter (or `middleware` mode) gets a fix to switch.
use super::{Ctx, FixProposal, Found, imports, string_prop};
use crate::manifest::SiteAdapter;

pub fn rule(ctx: &Ctx) -> Option<Found> {
    let p = ctx.pkg.as_ref()?;
    if !p.has("astro") {
        return None;
    }
    let config = ctx.config("astro.config");
    let text = config.as_ref().map_or("", |(_, t)| t.as_str());
    let file = config.as_ref().map_or_else(|| "astro.config.mjs".to_string(), |(f, _)| f.clone());
    let output = string_prop(text, "output");
    if !matches!(output.as_deref(), Some("server" | "hybrid")) {
        let out = string_prop(text, "outDir").unwrap_or_else(|| "dist".into());
        let out = out.trim_start_matches("./").trim_end_matches('/').to_string();
        let plan = ctx.plan("astro", SiteAdapter::Static, ctx.run("build"), &format!("./{out}"));
        return Some(Found {
            plan,
            reason: format!("Astro without server output: a static site in {out}/"),
            fixes: Vec::new(),
        });
    }
    let node = imports(text, "@astrojs/node");
    let standalone = string_prop(text, "mode").as_deref() == Some("standalone");
    let mut fixes = Vec::new();
    if !node || !standalone {
        let other = ["@astrojs/vercel", "@astrojs/netlify", "@astrojs/cloudflare", "@astrojs/deno"]
            .into_iter()
            .find(|a| imports(text, a) || imports(text, &format!("{a}/serverless")));
        let summary = match (node, other) {
            (true, _) => "set mode: 'standalone' on @astrojs/node so the build includes its own server".to_string(),
            (false, Some(a)) => format!("{a} builds for another host; switch to @astrojs/node with mode: 'standalone'"),
            (false, None) => "add the @astrojs/node adapter with mode: 'standalone'".to_string(),
        };
        fixes.push(FixProposal { id: "astro_adapter_node".into(), file: file.clone(), summary, alternative: false });
    }
    Some(Found {
        plan: ctx.node_plan("node ./dist/server/entry.mjs", &["dist/client"]),
        reason: format!(
            "{file} sets output: '{}': a Node server with dist/client served as files",
            output.unwrap_or_default()
        ),
        fixes,
    })
}
