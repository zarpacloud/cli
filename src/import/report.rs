//! The import report: per part, what was read, created, already there and
//! failed, with the order-independent checksum, then the failures (ids and
//! error kinds only).
use super::state::State;
use crate::term;
use std::io::Write;

/// Failures printed (all are in the state file).
const SHOWN_FAILURES: usize = 20;

pub fn render(state: &State, out: &mut dyn Write) -> std::io::Result<()> {
    writeln!(out, "{:<40} {:>8} {:>9} {:>8} {:>7}  CHECKSUM", "PART", "READ", "IMPORTED", "EXISTED", "FAILED")?;
    for (k, c) in &state.counts {
        let line =
            format!("{:<40} {:>8} {:>9} {:>8} {:>7}  {}", k, c.read, c.imported, c.existed, c.failed, c.checksum);
        writeln!(out, "{}", term::line(&line))?;
    }
    for (k, c) in state.counts.iter().filter(|(_, c)| c.updated > 0) {
        writeln!(out, "{}: {} copied again, written at the source since the first copy", term::line(k), c.updated)?;
    }
    if !state.checklist.is_empty() {
        writeln!(out, "to do by hand:")?;
        for c in &state.checklist {
            writeln!(out, "  - {}", term::line(c))?;
        }
    }
    if !state.failures.is_empty() {
        writeln!(out, "not imported:")?;
        for f in state.failures.iter().take(SHOWN_FAILURES) {
            writeln!(out, "  {}: {}", term::line(&f.item), term::line(&f.reason))?;
        }
        if state.failures.len() > SHOWN_FAILURES {
            writeln!(out, "  … and {} more in .zarpa/import.json", state.failures.len() - SHOWN_FAILURES)?;
        }
    }
    Ok(())
}
