//! Next.js: `output: 'export'` is a static site (`out/`, or `distDir`),
//! `output: 'standalone'` a Node server (`.next/standalone`), and no
//! `output` the server by default, with a fix to add `standalone` and, when
//! the app uses no server feature, the cheaper `export` as an alternative.
use super::{Ctx, FixProposal, Found, string_prop};
use crate::manifest::{SITE_FRAMEWORKS, SiteAdapter};

/// Marks of code that needs the Next.js server (route handlers, server
/// actions, middleware, request-time data).
const SERVER_MARKS: [&str; 6] = [
    "\"use server\"",
    "'use server'",
    "getServerSideProps",
    "from 'next/headers'",
    "from \"next/headers\"",
    "NextResponse",
];

pub fn rule(ctx: &Ctx) -> Option<Found> {
    if !ctx.pkg.as_ref()?.has("next") {
        return None;
    }
    let config = ctx.config("next.config");
    let text = config.as_ref().map_or("", |(_, t)| t.as_str());
    let file = config
        .as_ref()
        .map(|(f, _)| f.clone())
        .or_else(|| ctx.config_name("next.config"))
        .unwrap_or_else(|| "next.config.mjs".to_string());
    match string_prop(text, "output").as_deref() {
        Some("export") => {
            let out = string_prop(text, "distDir").unwrap_or_else(|| "out".into());
            let plan = ctx.plan(
                "nextjs",
                SiteAdapter::Static,
                ctx.run("build"),
                &format!("./{}", out.trim_start_matches("./")),
            );
            let mut fixes = Vec::new();
            let unoptimized = super::bool_prop(text, "unoptimized") == Some(true);
            if !unoptimized && ctx.sources().iter().any(|(_, s)| s.contains("next/image")) {
                fixes.push(FixProposal {
                    id: "next_images_unoptimized".into(),
                    file: file.clone(),
                    summary: "next/image needs a server to optimize images; a static export needs images: { unoptimized: true }"
                        .into(),
                    alternative: false,
                });
            }
            Some(Found { plan, reason: format!("{file} sets output: 'export', a static site in {out}/"), fixes })
        }
        Some("standalone") => Some(Found {
            plan: ssr_plan(ctx),
            reason: format!("{file} sets output: 'standalone', a Node server"),
            fixes: Vec::new(),
        }),
        _ => {
            let mut fixes = vec![FixProposal {
                id: "next_standalone".into(),
                file: file.clone(),
                summary: "add output: 'standalone' so the build produces the server Zarpa runs".into(),
                alternative: false,
            }];
            let server = server_features(ctx);
            if server.is_none() {
                fixes.push(FixProposal {
                    id: "next_export".into(),
                    file: file.clone(),
                    summary:
                        "or add output: 'export': no server feature was found, so the app can be a cheaper static site"
                            .into(),
                    alternative: true,
                });
            }
            let why = match server {
                Some(f) => format!("Next.js without output runs a server ({f} needs it)"),
                None => "Next.js without output runs a server by default".into(),
            };
            Some(Found { plan: ssr_plan(ctx), reason: why, fixes })
        }
    }
}

/// The `nextjs` `ssr` preset with this folder's package manager.
fn ssr_plan(ctx: &Ctx) -> super::SitePlan {
    let preset =
        SITE_FRAMEWORKS.iter().find(|f| f.key == "nextjs").and_then(|f| f.ssr).expect("nextjs has an ssr preset");
    // The preset's build copies static files into the bundle after
    // `npm run build`; only the first command changes with the manager.
    let build = preset.build_command.replacen("npm run build", &ctx.run("build"), 1);
    let mut plan = ctx.plan("nextjs", SiteAdapter::Ssr, build, preset.output_directory);
    plan.start = Some(ctx.start_file(preset.start_command));
    plan
}

/// The first server feature the app uses, as a short description.
fn server_features(ctx: &Ctx) -> Option<String> {
    for mw in ["middleware.ts", "middleware.js", "src/middleware.ts", "src/middleware.js"] {
        if ctx.is_file(mw) {
            return Some(mw.into());
        }
    }
    for (path, text) in ctx.sources() {
        let name = path.rsplit('/').next().unwrap_or("");
        let in_app = path.starts_with("app/") || path.starts_with("src/app/");
        if in_app && name.starts_with("route.") {
            return Some(path);
        }
        if path.starts_with("pages/api/") || path.starts_with("src/pages/api/") {
            return Some(path);
        }
        if let Some(m) = SERVER_MARKS.iter().find(|m| text.contains(*m)) {
            return Some(format!("{} in {path}", m.trim_matches(['\'', '"'])));
        }
    }
    None
}
