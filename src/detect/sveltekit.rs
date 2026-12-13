//! SvelteKit: the adapter decides. `adapter-static` is a static site
//! (`build/`, or its `pages` option), `adapter-node` a Node server, and the
//! adapters for other hosts (`auto`, `vercel`, `netlify`, `cloudflare`)
//! become `adapter-node` through a fix. A Bun app builds and starts with
//! bun (`bun build/index.js`).
use super::{Ctx, FixProposal, Found, imports, string_prop};
use crate::manifest::{SITE_FRAMEWORKS, SiteAdapter};

/// Adapters for other hosts, swapped for `@sveltejs/adapter-node`.
const OTHER_HOSTS: [&str; 5] = [
    "@sveltejs/adapter-auto",
    "@sveltejs/adapter-vercel",
    "@sveltejs/adapter-netlify",
    "@sveltejs/adapter-cloudflare",
    "@sveltejs/adapter-cloudflare-workers",
];

/// The build of a SvelteKit Bun app (the engine's `bun-*` default).
const BUN_BUILD: &str = "bun run build && rm -rf node_modules && bun install --production";

pub fn rule(ctx: &Ctx) -> Option<Found> {
    let p = ctx.pkg.as_ref()?;
    if !p.has("@sveltejs/kit") {
        return None;
    }
    let config = ctx.config("svelte.config");
    let text = config.as_ref().map_or("", |(_, t)| t.as_str());
    let file = config.as_ref().map_or_else(|| "svelte.config.js".to_string(), |(f, _)| f.clone());
    // The adapter the config imports wins over what is merely installed.
    let uses = |a: &str| if config.is_some() { imports(text, a) } else { p.has(a) };
    if uses("@sveltejs/adapter-static") {
        let pages = string_prop(text, "pages").unwrap_or_else(|| "build".into());
        let mut plan = ctx.plan(
            "sveltekit",
            SiteAdapter::Static,
            ctx.run("build"),
            &format!("./{}", pages.trim_start_matches("./")),
        );
        plan.fallback = string_prop(text, "fallback");
        return Some(Found {
            plan,
            reason: format!("{file} uses adapter-static: a static site in {pages}/"),
            fixes: Vec::new(),
        });
    }
    if uses("@sveltejs/adapter-node") {
        return Some(Found {
            plan: ssr_plan(ctx),
            reason: format!("{file} uses adapter-node: a {} server", if ctx.bun { "Bun" } else { "Node" }),
            fixes: Vec::new(),
        });
    }
    let other = OTHER_HOSTS.iter().find(|a| uses(a)).copied();
    let summary = match other {
        Some(a) => {
            format!("{a} builds for another host; switch to @sveltejs/adapter-node (dev dependency and {file} import)")
        }
        None => format!("no adapter found; add @sveltejs/adapter-node (dev dependency and {file} import)"),
    };
    Some(Found {
        plan: ssr_plan(ctx),
        reason: format!(
            "SvelteKit with {}: it runs as a Node server once it uses adapter-node",
            other.unwrap_or("no adapter")
        ),
        fixes: vec![FixProposal { id: "sveltekit_adapter_node".into(), file, summary, alternative: false }],
    })
}

fn ssr_plan(ctx: &Ctx) -> super::SitePlan {
    let preset =
        SITE_FRAMEWORKS.iter().find(|f| f.key == "sveltekit").and_then(|f| f.ssr).expect("sveltekit has an ssr preset");
    let build = match ctx.pm {
        super::pm::PackageManager::Npm | super::pm::PackageManager::NpmCi => preset.build_command.to_string(),
        // The engine's default on a Bun runtime: dev deps dropped.
        _ if ctx.bun => BUN_BUILD.to_string(),
        // Other managers prune their own way; the bundle keeps dev deps.
        _ => ctx.run("build"),
    };
    let mut plan = ctx.plan("sveltekit", SiteAdapter::Ssr, build, preset.output_directory);
    plan.start = Some(ctx.start_file(preset.start_command));
    plan
}
