//! The `subdomain` of zarpa.json, applied by `zarpa deploy --site` after
//! the site is live at its default address. A declared label that differs
//! from the site's current one is chosen; an absent one leaves the site's
//! label alone (a label is never released implicitly).
use super::hosting::{self, s, with_engine_port};
use super::{Failure, usage};
use crate::console::seg;
use crate::exit;
use crate::manifest::Site;
use crate::project::{Method, ProjectApi};
use crate::subdomain::normalize_label;
use crate::term;
use serde_json::json;
use std::io::Write;

/// Brings the site's chosen label in line with its `subdomain`. A refused
/// label fails the deploy with the engine's message and fix (exit 1): the
/// code is live at the default address by then, so the failure says so.
/// A preview deploy never moves the label.
pub fn apply_declared(api: &ProjectApi, site: &Site, preview: bool, out: &mut dyn Write) -> Result<(), Failure> {
    let Some(declared) = &site.subdomain else { return Ok(()) };
    let what = format!("site {}", site.id);
    let io = |e: std::io::Error| Failure(exit::RUNTIME, e.to_string());
    if preview {
        writeln!(out, "{what}: subdomain not changed by a preview deploy").map_err(io)?;
        return Ok(());
    }
    let label =
        normalize_label(declared).map_err(|m| usage(format!("{what}: subdomain {}: {m}", term::line(declared))))?;
    let base = format!("/sites/{}/subdomain", seg(&site.id).map_err(|e| usage(e.message))?);
    let ep = api.endpoint();
    let cur = api.get_query(&base, &[]).map_err(|e| hosting::engine(&what, &e))?;
    if s(&cur, "label") == label {
        let url = with_engine_port(s(&cur, "url"), ep);
        writeln!(out, "{what}: subdomain {} unchanged: {}", term::line(&label), term::line(&url)).map_err(io)?;
        return Ok(());
    }
    let next = api.call(Method::PUT, &base, &json!({ "label": label })).map_err(|e| {
        hosting::engine(
            &format!("{what}: deployed at its default address, but subdomain {} was not set", term::line(&label)),
            &e,
        )
    })?;
    let url = with_engine_port(s(&next, "url"), ep);
    writeln!(out, "{what}: subdomain {} set: {}", term::line(&label), term::line(&url)).map_err(io)?;
    Ok(())
}
