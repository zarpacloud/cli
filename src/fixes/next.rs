//! `next.config.*`: set `output` (`standalone` or `export`) and
//! `images.unoptimized`.
use super::blank_comments;
use super::{Edit, insert_first_prop};
use crate::detect::{bool_prop, string_prop};
use regex::Regex;
use std::sync::LazyLock;

/// Where the config object opens, in the shapes Next.js projects use:
/// `const nextConfig[: NextConfig] = {`, `export default {`,
/// `module.exports = {`, `defineConfig({`.
static OPENING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?m)(?:^\s*(?:const|let|var)\s+nextConfig\s*(?::\s*[A-Za-z_.<>]+\s*)?=\s*\{|^\s*export\s+default\s+\{|^\s*module\.exports\s*=\s*\{|defineConfig\(\s*\{)",
    )
    .expect("opening regex")
});

/// Byte offset of the config object's `{`.
fn opening(src: &str) -> Option<usize> {
    let m = OPENING.find(src)?;
    Some(m.end() - 1)
}

fn manual(file: &str, what: &str) -> Edit {
    Edit::Manual(format!("In {file}, add {what} to the object the file exports (zarpa did not recognize its shape)"))
}

/// Sets `output: '<value>'`. No config file: a new `next.config.mjs`.
pub fn set_output(src: Option<&str>, file: &str, value: &str) -> Edit {
    let Some(src) = src else {
        return Edit::Content(format!(
            "/** @type {{import('next').NextConfig}} */\nexport default {{\n  output: '{value}',\n}};\n"
        ));
    };
    let code = blank_comments(src);
    match string_prop(&code, "output").as_deref() {
        Some(v) if v == value => return Edit::Noop,
        Some(other) => {
            return Edit::Manual(format!("In {file}, change output: '{other}' to output: '{value}'"));
        }
        None => {}
    }
    // Offsets in `code` (comments blanked) are offsets in `src`.
    match opening(&code) {
        Some(at) => Edit::Content(insert_first_prop(src, at, &format!("output: '{value}'"))),
        None => manual(file, &format!("output: '{value}'")),
    }
}

/// Sets `images: { unoptimized: true }` (inside an existing `images`).
pub fn images_unoptimized(src: Option<&str>, file: &str) -> Edit {
    let Some(src) = src else { return manual(file, "images: { unoptimized: true }") };
    let code = blank_comments(src);
    if bool_prop(&code, "unoptimized") == Some(true) {
        return Edit::Noop;
    }
    static IMAGES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bimages\s*:\s*\{").expect("images regex"));
    if let Some(m) = IMAGES.find(&code) {
        return Edit::Content(insert_first_prop(src, m.end() - 1, "unoptimized: true"));
    }
    match opening(&code) {
        Some(at) => Edit::Content(insert_first_prop(src, at, "images: { unoptimized: true }")),
        None => manual(file, "images: { unoptimized: true }"),
    }
}
