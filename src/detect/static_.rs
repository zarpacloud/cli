//! Plain static folders, and the honest refusal for everything else.
use super::{Ctx, Found, Refusal};
use crate::manifest::SiteAdapter;

/// An `index.html` at the root and no `package.json`: served as it is.
pub fn html(ctx: &Ctx) -> Option<Found> {
    if ctx.pkg.is_some() || !ctx.is_file("index.html") {
        return None;
    }
    let plan = ctx.plan("other", SiteAdapter::Static, String::new(), "./");
    Some(Found {
        plan,
        reason: "index.html at the root and no package.json: the files are served as they are".into(),
        fixes: Vec::new(),
    })
}

/// A `package.json` no rule knows, with an `index.html` at the root: the
/// files are served; a build script whose output is unknown is a warning.
pub fn package_static(ctx: &Ctx) -> Option<Found> {
    let p = ctx.pkg.as_ref()?;
    if !ctx.is_file("index.html") {
        return None;
    }
    let build = if p.script("build").is_some() {
        ctx.warn(
            "build_output_unknown",
            "package.json has a build script but no known framework; the folder itself is served. Set site.outputDirectory in zarpa.json if the build writes elsewhere",
        );
        ctx.run("build")
    } else {
        String::new()
    };
    let plan = ctx.plan("other", SiteAdapter::Static, build, "./");
    Some(Found {
        plan,
        reason: "index.html at the root with no known framework: the files are served".into(),
        fixes: Vec::new(),
    })
}

/// Markers of apps in languages Zarpa sites do not run.
const OTHER_RUNTIMES: [(&str, &str); 9] = [
    ("requirements.txt", "a Python app"),
    ("pyproject.toml", "a Python app"),
    ("Pipfile", "a Python app"),
    ("go.mod", "a Go app"),
    ("Gemfile", "a Ruby app"),
    ("composer.json", "a PHP app"),
    ("Cargo.toml", "a Rust app"),
    ("pom.xml", "a Java app"),
    ("Dockerfile", "a container build"),
];

/// Why nothing matched, with what to do.
pub fn refusal(ctx: &Ctx) -> Refusal {
    if let Some((file, lang)) = OTHER_RUNTIMES.iter().find(|(f, _)| ctx.is_file(f)) {
        return Refusal {
            id: "runtime_unsupported".into(),
            message: format!(
                "{file} says this is {lang}. Zarpa sites run Node.js or Bun apps (or static files), and functions \
                 run node-22, bun-1.5, bun-1.4 or bun-1.4-browser, so this folder cannot be deployed as it is. Keep its API \
                 elsewhere and deploy a Node, Bun or static front end, or port the server code to a function"
            ),
        };
    }
    if ctx.pkg.is_some() {
        return Refusal {
            id: "start_command_missing".into(),
            message: "package.json names no framework Zarpa knows, no start script, no main file and no index.js: \
                      add a start script that listens on process.env.PORT, or an index.html for a static site"
                .into(),
        };
    }
    // A plain HTML site kept in a usual subfolder: name it instead of a dead end.
    if let Some(sub) = ["public", "site", "www", "web", "dist", "build", "docs"]
        .iter()
        .find(|d| ctx.is_file(&format!("{d}/index.html")) || ctx.is_file(&format!("{d}/package.json")))
    {
        return Refusal {
            id: "nothing_to_deploy".into(),
            message: format!(
                "no package.json and no index.html here, but {sub}/ has one: run `zarpa link --root {sub}` to deploy \
                 that folder"
            ),
        };
    }
    Refusal {
        id: "nothing_to_deploy".into(),
        message: "no package.json and no index.html: nothing here Zarpa can build or serve".into(),
    }
}
