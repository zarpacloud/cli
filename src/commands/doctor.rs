//! Rendering of engine doctor findings (the `zarpa doctor` command itself
//! comes with Task 5; `zarpa deploy` already uses the renderer).
use crate::console::DoctorReport;
use std::io::{self, Write};

/// Severities that fail a deploy or a doctor run.
pub const BLOCKING: [&str; 2] = ["critical", "high"];

/// Prints one block per finding, worst first, and returns how many are
/// blocking (`critical` or `high`).
pub fn render(report: &DoctorReport, out: &mut dyn Write) -> io::Result<usize> {
    if report.findings.is_empty() {
        writeln!(out, "doctor: no findings")?;
        return Ok(0);
    }
    let rank = |s: &str| match s {
        "critical" => 0,
        "high" => 1,
        "medium" => 2,
        _ => 3,
    };
    let mut findings: Vec<_> = report.findings.iter().collect();
    findings.sort_by_key(|f| (rank(&f.severity), f.key.clone()));
    for f in &findings {
        // Engine text, which echoes project data (ids, names): escaped.
        let t = crate::term::line;
        writeln!(out, "[{}] {}: {}", t(&f.severity), t(&f.target), t(&f.message.en))?;
        writeln!(out, "    fix: {}", t(&f.fix.en))?;
    }
    let blocking = findings.iter().filter(|f| BLOCKING.contains(&f.severity.as_str())).count();
    writeln!(out, "doctor: {} finding(s), {blocking} blocking", findings.len())?;
    Ok(blocking)
}
