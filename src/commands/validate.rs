//! `zarpa validate [PATH]`: checks a `zarpa.json` against the template contract.
use crate::exit;
use crate::manifest::{self, Issue};
use std::io::{self, Write};
use std::path::Path;

/// Default manifest path when none is given.
pub const DEFAULT_PATH: &str = "zarpa.json";

/// Prints `path: message` per issue on `out`, a summary on `err`, and
/// returns the exit code: `OK`, or `USAGE` for a missing file or an invalid
/// manifest, or `RUNTIME` for any other read error.
pub fn run(path: &Path, out: &mut impl Write, err: &mut impl Write) -> i32 {
    match check(path, out, err) {
        Ok(code) => code,
        // Output itself failed (closed pipe): nothing left to report to.
        Err(_) => exit::RUNTIME,
    }
}

fn check(path: &Path, out: &mut impl Write, err: &mut impl Write) -> io::Result<i32> {
    let shown = path.display();
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            writeln!(err, "zarpa validate: cannot read {}: {e}", crate::term::line(&shown.to_string()))?;
            let code = if e.kind() == io::ErrorKind::NotFound { exit::USAGE } else { exit::RUNTIME };
            return Ok(code);
        }
    };
    let issues = match serde_json::from_str(&text) {
        Ok(raw) => match manifest::validate(&raw) {
            Ok(m) => {
                writeln!(out, "{shown}: template \"{}\" is valid", m.id)?;
                return Ok(exit::OK);
            }
            Err(issues) => issues,
        },
        Err(e) => vec![Issue { path: String::new(), message: format!("invalid JSON: {e}") }],
    };
    for issue in &issues {
        // Issues quote the manifest's own strings.
        writeln!(out, "{}", crate::term::line(&issue.to_string()))?;
    }
    let n = issues.len();
    writeln!(err, "{shown}: {n} issue{}", if n == 1 { "" } else { "s" })?;
    Ok(exit::USAGE)
}
