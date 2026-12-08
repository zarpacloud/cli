//! React Router (framework mode) and Remix: `ssr: false` (SPA mode) is a
//! static site in `build/client`; otherwise a Node server started with the
//! framework's own server package, with `build/client` served as files.
use super::{Ctx, FixProposal, Found, bool_prop};
use crate::manifest::SiteAdapter;

pub fn rule(ctx: &Ctx) -> Option<Found> {
    let p = ctx.pkg.as_ref()?;
    let rr = p.has("@react-router/dev");
    let remix = p.has("@remix-run/dev") || p.has("@remix-run/node") || p.has("@remix-run/react");
    if !rr && !remix {
        return None;
    }
    // SPA mode: `ssr: false` in react-router.config, or in the Remix
    // Vite plugin's options.
    let config = if rr { ctx.config("react-router.config") } else { ctx.config("vite.config") };
    let text = config.as_ref().map_or("", |(_, t)| t.as_str());
    if bool_prop(text, "ssr") == Some(false) {
        let mut plan = ctx.plan("remix", SiteAdapter::Static, ctx.run("build"), "./build/client");
        plan.fallback = Some("index.html".into());
        let file = config.map_or_else(|| "the config".into(), |(f, _)| f);
        return Some(Found {
            plan,
            reason: format!("{file} sets ssr: false: a static single-page app in build/client"),
            fixes: Vec::new(),
        });
    }
    // Remix before Vite (remix.config.js) builds into build/ and public/build.
    let classic = remix && ctx.first_file(&["remix.config.js", "remix.config.mjs", "remix.config.cjs"]).is_some();
    let (serve_pkg, start, statics, label) = if rr {
        ("@react-router/serve", "npx react-router-serve ./build/server/index.js", "build/client", "React Router")
    } else if classic {
        ("@remix-run/serve", "npx remix-serve ./build/index.js", "public", "Remix")
    } else {
        ("@remix-run/serve", "npx remix-serve ./build/server/index.js", "build/client", "Remix")
    };
    let mut fixes = Vec::new();
    if !p.has(serve_pkg) {
        fixes.push(FixProposal {
            id: "add_serve_package".into(),
            file: "package.json".into(),
            summary: format!("add {serve_pkg} to dependencies: it is the server that runs the build"),
            alternative: false,
        });
    }
    Some(Found {
        plan: ctx.node_plan(start, &[statics]),
        reason: format!("{label} renders on the server: a Node server with {statics} served as files"),
        fixes,
    })
}
