//! `package.json` edits made as text, so the person's key order, spacing
//! and line endings stay as they are. Every result must still parse as
//! JSON, or the edit becomes a manual one.
use regex::Regex;
use serde_json::Value;

/// The dependency sections, in the order they are searched.
const SECTIONS: [&str; 3] = ["dependencies", "devDependencies", "peerDependencies"];

fn parses(text: &str) -> bool {
    serde_json::from_str::<Value>(text).is_ok_and(|v| v.is_object())
}

/// The version range of `name` in any dependency section.
pub fn version(text: &str, name: &str) -> Option<String> {
    let v: Value = serde_json::from_str(text).ok()?;
    SECTIONS.iter().find_map(|s| v.get(s)?.get(name)?.as_str().map(str::to_string))
}

/// Replaces the dependency `old` with `new@range` where it is listed.
pub fn replace(text: &str, old: &str, new: &str, range: &str) -> Option<String> {
    let re = Regex::new(&format!(r#""{}"(\s*:\s*)"[^"]*""#, regex::escape(old))).ok()?;
    let m = re.captures(text)?;
    let whole = m.get(0)?;
    let out = format!("{}\"{new}\"{}\"{range}\"{}", &text[..whole.start()], &m[1], &text[whole.end()..]);
    parses(&out).then_some(out)
}

/// Adds `name@range` to `section`, creating the section when missing.
/// `None` when the file is not a JSON object.
pub fn add(text: &str, section: &str, name: &str, range: &str) -> Option<String> {
    if !parses(text) {
        return None;
    }
    let re = Regex::new(&format!(r#""{}"\s*:\s*\{{"#, regex::escape(section))).ok()?;
    let out = match re.find(text) {
        Some(m) => super::insert_first_prop(text, m.end() - 1, &format!("\"{name}\": \"{range}\"")),
        None => {
            let brace = text.find('{')?;
            super::insert_first_prop(text, brace, &format!("\"{section}\": {{ \"{name}\": \"{range}\" }}"))
        }
    };
    parses(&out).then_some(out)
}
