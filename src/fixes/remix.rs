//! React Router and Remix servers run with their `serve` package: add it
//! to `dependencies` at the version of the framework's dev package.
use super::{Edit, pkgjson};

pub fn add_serve(pkg: Option<&str>) -> Edit {
    let Some(pkg) = pkg else { return Edit::Manual("package.json is missing".into()) };
    let (serve, dev) = if pkgjson::version(pkg, "@react-router/dev").is_some() {
        ("@react-router/serve", "@react-router/dev")
    } else {
        ("@remix-run/serve", "@remix-run/dev")
    };
    if pkgjson::version(pkg, serve).is_some() {
        return Edit::Noop;
    }
    let range = pkgjson::version(pkg, dev).unwrap_or_else(|| "latest".into());
    match pkgjson::add(pkg, "dependencies", serve, &range) {
        Some(out) => Edit::Content(out),
        None => Edit::Manual(format!("Add \"{serve}\": \"{range}\" to dependencies in package.json")),
    }
}
