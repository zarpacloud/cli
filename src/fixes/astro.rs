//! Astro server builds run with `@astrojs/node` in `standalone` mode: the
//! adapter import and call are swapped (or `mode` is set) and
//! `package.json` lists `@astrojs/node` in place of the old adapter.
use super::{Edit, blank_comments, pkgjson};
use regex::Regex;
use std::sync::LazyLock;

/// The `@astrojs/node` range written into `package.json`.
pub const ASTRO_NODE_RANGE: &str = "^9.0.0";
const NODE: &str = "@astrojs/node";

/// `import <ident> from '@astrojs/<other>[/serverless]'`.
static OTHER_IMPORT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"import\s+([A-Za-z_$][\w$]*)\s+from\s+['"](@astrojs/(?:vercel|netlify|cloudflare|deno))(?:/serverless)?['"]"#,
    )
    .expect("regex")
});
static NODE_IMPORT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"import\s+([A-Za-z_$][\w$]*)\s+from\s+['"]@astrojs/node['"]"#).expect("regex"));
static MODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"mode\s*:\s*['"](\w+)['"]"#).expect("regex"));

pub fn adapter_node(file: &str, config: Option<&str>, pkg: Option<&str>) -> Vec<(String, Edit)> {
    let manual = |why: &str| {
        vec![(
            file.to_string(),
            Edit::Manual(format!(
                "{why}: install {NODE} and in {file} use import node from '{NODE}'; with adapter: node({{ mode: 'standalone' }})"
            )),
        )]
    };
    let Some(src) = config else { return manual(&format!("{file} is missing")) };
    let code = blank_comments(src);
    let mut old_pkg = None;
    let new_src = if let Some(c) = NODE_IMPORT.captures(&code) {
        // Node already: only the mode.
        let ident = c[1].to_string();
        if let Some(m) = MODE.captures(&code) {
            if &m[1] == "standalone" {
                return vec![(file.to_string(), Edit::Noop)];
            }
            let r = m.get(1).expect("group");
            format!("{}standalone{}", &src[..r.start()], &src[r.end()..])
        } else {
            let call = Regex::new(&format!(r"\b{}\(\s*\)", regex::escape(&ident))).expect("regex");
            match call.find(&code) {
                Some(m) => format!("{}{ident}({{ mode: 'standalone' }}){}", &src[..m.start()], &src[m.end()..]),
                None => return manual(&format!("{file} calls {ident} in a way zarpa does not recognize")),
            }
        }
    } else if let Some(c) = OTHER_IMPORT.captures(&code) {
        let (ident, pkg_name) = (c[1].to_string(), c[2].to_string());
        let imp = c.get(0).expect("whole match");
        let call = Regex::new(&format!(r"\b{}\(([^()]*)\)", regex::escape(&ident))).expect("regex");
        let Some(cm) = call.find(&code[imp.end()..]) else {
            return manual(&format!("{file} uses {ident} in a way zarpa does not recognize"));
        };
        let (cs, ce) = (imp.end() + cm.start(), imp.end() + cm.end());
        old_pkg = Some(pkg_name);
        format!(
            "{}import node from '{NODE}'{}node({{ mode: 'standalone' }}){}",
            &src[..imp.start()],
            &src[imp.end()..cs],
            &src[ce..]
        )
    } else {
        return manual(&format!("{file} uses no adapter zarpa can swap"));
    };
    let mut out = vec![(file.to_string(), Edit::Content(new_src))];
    let pkg_edit = match pkg {
        None => Edit::Manual(format!("add {NODE} to dependencies in package.json")),
        Some(p) if pkgjson::version(p, NODE).is_some() => Edit::Noop,
        Some(p) => match old_pkg
            .as_deref()
            .and_then(|o| pkgjson::replace(p, o, NODE, ASTRO_NODE_RANGE))
            .or_else(|| pkgjson::add(p, "dependencies", NODE, ASTRO_NODE_RANGE))
        {
            Some(t) => Edit::Content(t),
            None => Edit::Manual(format!("add {NODE} to dependencies in package.json")),
        },
    };
    out.push(("package.json".into(), pkg_edit));
    out
}
