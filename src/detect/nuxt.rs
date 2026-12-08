//! Nuxt: static when it says so (`ssr: false`, Nitro preset `static`, or a
//! build that runs `nuxi generate`), served from `.output/public`;
//! otherwise Nitro's default Node server, run as a `node` app.
use super::{Ctx, Found, bool_prop, string_prop};
use crate::manifest::SiteAdapter;

pub fn rule(ctx: &Ctx) -> Option<Found> {
    let p = ctx.pkg.as_ref()?;
    if !p.has("nuxt") {
        return None;
    }
    let config = ctx.config("nuxt.config");
    let text = config.as_ref().map_or("", |(_, t)| t.as_str());
    let generate_build = p.script("build").is_some_and(|b| b.contains("generate"));
    let why = if bool_prop(text, "ssr") == Some(false) {
        Some("ssr: false")
    } else if string_prop(text, "preset").as_deref() == Some("static") {
        Some("the static Nitro preset")
    } else if generate_build {
        Some("a build that runs nuxi generate")
    } else {
        None
    };
    if let Some(why) = why {
        let build = if generate_build {
            ctx.run("build")
        } else if p.script("generate").is_some() {
            ctx.run("generate")
        } else {
            "npx nuxi generate".into()
        };
        let plan = ctx.plan("nuxt", SiteAdapter::Static, build, "./.output/public");
        return Some(Found {
            plan,
            reason: format!("Nuxt with {why}: a static site in .output/public"),
            fixes: Vec::new(),
        });
    }
    Some(Found {
        plan: ctx.node_plan("node .output/server/index.mjs", &[".output/public"]),
        reason: "Nuxt renders on a Node server (Nitro's default preset) and serves .output/public as files".into(),
        fixes: Vec::new(),
    })
}
