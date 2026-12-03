//! SvelteKit on Zarpa uses `@sveltejs/adapter-node`: the config's adapter
//! import is swapped and `package.json` lists the new adapter in place of
//! the old one (a dev dependency, as SvelteKit's templates do).
use super::{Edit, blank_comments, pkgjson};
use regex::Regex;
use std::sync::LazyLock;

/// The adapter-node range written into `package.json`.
pub const ADAPTER_NODE_RANGE: &str = "^5.2.0";
const NODE: &str = "@sveltejs/adapter-node";

static ADAPTER_IMPORT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(['"])(@sveltejs/adapter-(?:auto|vercel|netlify|cloudflare|cloudflare-workers))(['"])"#)
        .expect("regex")
});

pub fn adapter_node(file: &str, config: Option<&str>, pkg: Option<&str>) -> Vec<(String, Edit)> {
    let manual = |why: &str| {
        vec![(
            file.to_string(),
            Edit::Manual(format!(
                "{why}: install {NODE} as a dev dependency and in {file} write import adapter from '{NODE}'; with kit.adapter: adapter()"
            )),
        )]
    };
    let Some(src) = config else { return manual(&format!("{file} is missing")) };
    let code = blank_comments(src);
    let Some(c) = ADAPTER_IMPORT.captures(&code) else {
        if code.contains(NODE) {
            return vec![(file.to_string(), Edit::Noop)];
        }
        return manual(&format!("{file} imports no adapter zarpa can swap"));
    };
    let old = c[2].to_string();
    let m = c.get(0).expect("whole match");
    let new_config = format!("{}{q}{NODE}{q}{}", &src[..m.start()], &src[m.end()..], q = &c[1]);
    let mut out = vec![(file.to_string(), Edit::Content(new_config))];
    let pkg_edit = match pkg {
        None => Edit::Manual(format!("add {NODE} to devDependencies in package.json")),
        Some(p) if pkgjson::version(p, NODE).is_some() => Edit::Noop,
        Some(p) => match pkgjson::replace(p, &old, NODE, ADAPTER_NODE_RANGE)
            .or_else(|| pkgjson::add(p, "devDependencies", NODE, ADAPTER_NODE_RANGE))
        {
            Some(t) => Edit::Content(t),
            None => Edit::Manual(format!("replace {old} with {NODE} in package.json")),
        },
    };
    out.push(("package.json".into(), pkg_edit));
    out
}
