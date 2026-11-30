//! `zarpa templates`: lists the templates of the source.
use super::{Failure, finish, runtime, runtime_chain};
use crate::exit;
use crate::locale::Locale;
use crate::source::Source;
use crate::term;
use std::io::Write;

/// Parsed `zarpa templates` flags.
#[derive(Debug, Clone)]
pub struct TemplatesArgs {
    pub source: Option<String>,
    pub json: bool,
}

/// Prints `id  name  requires` per template (name in `locale`), or the
/// index as JSON.
pub fn run(args: &TemplatesArgs, locale: Locale, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let result = list(args, locale, out);
    finish("templates", result, err)
}

fn list(args: &TemplatesArgs, locale: Locale, out: &mut dyn Write) -> Result<i32, Failure> {
    let root = Source::resolve(args.source.as_deref()).open().map_err(|e| runtime_chain(&e))?;
    let index = root.index().map_err(|e| runtime_chain(&e))?;
    let io = |e: std::io::Error| runtime(e);
    if args.json {
        writeln!(out, "{}", serde_json::to_string_pretty(&index).map_err(runtime)?).map_err(io)?;
        return Ok(exit::OK);
    }
    // Index text comes from the source: escaped before it reaches the terminal.
    let rows: Vec<(String, String, String)> = index
        .iter()
        .map(|t| (term::line(&t.id), term::line(locale.pick(&t.name)), term::line(&t.requires.join(", "))))
        .collect();
    let w_id = rows.iter().map(|r| r.0.chars().count()).max().unwrap_or(0);
    let w_name = rows.iter().map(|r| r.1.chars().count()).max().unwrap_or(0);
    for (id, name, requires) in &rows {
        writeln!(out, "{id:<w_id$}  {name:<w_name$}  {requires}").map_err(io)?;
    }
    if rows.is_empty() {
        writeln!(out, "no templates in this source").map_err(io)?;
    }
    Ok(exit::OK)
}
