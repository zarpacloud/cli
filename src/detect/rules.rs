//! The detector table: most specific first, the first match wins. Each
//! rule reads files only; the framework modules hold the bigger ones.
use super::{Ctx, Found, angular, astro, next, node, nuxt, remix, static_, sveltekit, vite};
use crate::manifest::SiteAdapter;

/// A detector: `Some` when it recognizes the folder.
pub type Rule = fn(&Ctx) -> Option<Found>;

/// Every detector, in order (design table §5.2, rows 2-21; row 0 and the
/// monorepo row run before, the refusal after).
pub const RULES: [(&str, Rule); 14] = [
    ("nextjs", next::rule),
    ("sveltekit", sveltekit::rule),
    ("nuxt", nuxt::rule),
    ("react_router", remix::rule),
    ("astro", astro::rule),
    ("tanstack_start", tanstack_start),
    ("angular", angular::rule),
    ("create_react_app", create_react_app),
    ("expo_web", expo_web),
    ("static_generator", static_generator),
    ("vite", vite::rule),
    ("node_server", node::rule),
    ("static_html", static_::html),
    ("package_static", static_::package_static),
];

/// TanStack Start: a Nitro-style Node server.
fn tanstack_start(ctx: &Ctx) -> Option<Found> {
    let p = ctx.pkg.as_ref()?;
    if !(p.has("@tanstack/react-start") || p.has("@tanstack/solid-start")) {
        return None;
    }
    Some(Found {
        plan: ctx.node_plan("node .output/server/index.mjs", &[".output/public"]),
        reason: "TanStack Start runs a Node server (.output/server) and serves .output/public as files".into(),
        fixes: Vec::new(),
    })
}

/// Create React App: static, its output is `build` (not the preset's `dist`).
fn create_react_app(ctx: &Ctx) -> Option<Found> {
    let p = ctx.pkg.as_ref()?;
    if !p.has("react-scripts") {
        return None;
    }
    let mut plan = ctx.plan("react", SiteAdapter::Static, ctx.run("build"), "./build");
    plan.fallback = Some("index.html".into());
    Some(Found { plan, reason: "react-scripts builds a static single-page app into build/".into(), fixes: Vec::new() })
}

/// Expo for the web: a static export.
fn expo_web(ctx: &Ctx) -> Option<Found> {
    let p = ctx.pkg.as_ref()?;
    if !(p.has("expo") && p.has("react-native-web")) {
        return None;
    }
    let mut plan = ctx.plan("react-native", SiteAdapter::Static, "npx expo export --platform web".into(), "./dist");
    plan.fallback = Some("index.html".into());
    Some(Found {
        plan,
        reason: "Expo with react-native-web exports a static web build into dist/".into(),
        fixes: Vec::new(),
    })
}

/// Static site generators: Docusaurus, Eleventy, VitePress.
fn static_generator(ctx: &Ctx) -> Option<Found> {
    let p = ctx.pkg.as_ref()?;
    let (name, output) = if p.has("@docusaurus/core") {
        ("Docusaurus", "./build".to_string())
    } else if p.has("@11ty/eleventy") {
        let out = ctx
            .config("eleventy.config")
            .or_else(|| ctx.read(".eleventy.js").map(|t| (".eleventy.js".into(), super::strip_comments(&t))))
            .and_then(|(_, t)| super::string_prop(&t, "output"))
            .unwrap_or_else(|| "_site".into());
        ("Eleventy", format!("./{}", out.trim_start_matches("./")))
    } else if p.has("vitepress") {
        // `vitepress build docs` builds into docs/.vitepress/dist.
        let src = p
            .script("build")
            .and_then(|b| b.split("vitepress build").nth(1))
            .and_then(|rest| rest.split_whitespace().next())
            .filter(|a| !a.starts_with('-'))
            .unwrap_or(".");
        let base = src.trim_start_matches("./").trim_end_matches('/');
        let out =
            if base.is_empty() || base == "." { ".vitepress/dist".into() } else { format!("{base}/.vitepress/dist") };
        ("VitePress", format!("./{out}"))
    } else {
        return None;
    };
    let build = if p.script("build").is_some() { ctx.run("build") } else { String::new() };
    let plan = ctx.plan("other", SiteAdapter::Static, build, &output);
    Some(Found {
        reason: format!("{name} builds a static site into {}", output.trim_start_matches("./")),
        plan,
        fixes: Vec::new(),
    })
}
