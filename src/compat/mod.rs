//! `zarpa doctor --compat`: what an app built on Appwrite, Supabase,
//! Firebase or PocketBase uses, file by file, whether Zarpa serves it, and
//! a migration plan. Read-only and local: nothing is executed, links are
//! not followed, dependencies and build outputs are skipped, at most 5 MB
//! is read.
pub mod matrix;
pub mod rules_appwrite;
pub mod rules_firebase;
pub mod rules_pocketbase;
pub mod rules_supabase;
pub mod scan;

use crate::detect::Pkg;
use matrix::Matrix;
use serde::Serialize;
use std::path::Path;

/// One use of another backend in the code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    /// `appwrite`, `supabase`, `firebase` or `pocketbase`.
    pub source: String,
    /// What is used (`databases.listDocuments`, `.rpc()`, `Firestore`).
    pub usage: String,
    pub file: String,
    pub line: usize,
    /// `supported`, `partial` or `unsupported`.
    pub status: String,
    /// What to do on Zarpa.
    pub zarpa: String,
    /// `low`, `medium` or `high`.
    pub effort: String,
}

/// A backend SDK in `package.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SdkVersion {
    pub source: String,
    pub package: String,
    pub version: String,
    /// The range Zarpa is tested with, when it names one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supported_range: Option<String>,
    /// `false` when the version is outside it.
    pub supported: bool,
}

/// Migration steps of one backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlanSteps {
    pub source: String,
    pub steps: Vec<String>,
}

/// The whole report (`--json` prints it as it is).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    /// `embedded` or `engine`: which matrix decided.
    pub matrix: String,
    pub sdks: Vec<SdkVersion>,
    pub findings: Vec<Finding>,
    pub plan: Vec<PlanSteps>,
    /// The scan stopped at its byte limit.
    pub truncated: bool,
}

/// One finding (helper for the rule modules).
pub(crate) fn finding(
    source: &str,
    usage: &str,
    file: &str,
    line: usize,
    status: &str,
    zarpa: &str,
    effort: &str,
) -> Finding {
    Finding {
        source: source.into(),
        usage: usage.into(),
        file: file.into(),
        line,
        status: status.into(),
        zarpa: zarpa.into(),
        effort: effort.into(),
    }
}

/// The lowest version a range allows (`^16.0.0` → 16.0.0).
pub(crate) fn min_version(range: &str) -> Option<(u64, u64, u64)> {
    let re = regex::Regex::new(r"(\d+)(?:\.(\d+))?(?:\.(\d+))?").ok()?;
    let c = re.captures(range)?;
    let n = |i: usize| c.get(i).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
    Some((n(1), n(2), n(3)))
}

/// Scans `dir` with `matrix`.
pub fn scan(dir: &Path, matrix: &Matrix) -> Report {
    let pkg = crate::detect::read_package_json(dir).unwrap_or_default();
    let files = scan::walk(dir);
    let mut r = Report {
        matrix: matrix.source.clone(),
        sdks: Vec::new(),
        findings: Vec::new(),
        plan: Vec::new(),
        truncated: files.truncated,
    };
    rules_appwrite::apply(&pkg, &files.files, matrix, &mut r);
    rules_supabase::apply(&pkg, &files.files, &mut r);
    rules_firebase::apply(&pkg, &files.files, &mut r);
    rules_pocketbase::apply(&pkg, &files.files, &mut r);
    r
}

/// Whether any of `deps` is in `package.json`.
pub(crate) fn uses(pkg: &Pkg, deps: &[&str]) -> bool {
    deps.iter().any(|d| pkg.has(d))
}

/// The report for a person: per backend, the SDKs, what is not served
/// (each with file:line), a count of what works as it is, and the plan.
pub fn render(r: &Report, out: &mut dyn std::io::Write) -> std::io::Result<()> {
    use crate::term::line;
    if r.findings.is_empty() && r.sdks.is_empty() {
        return writeln!(out, "no Appwrite, Supabase, Firebase or PocketBase use found");
    }
    for source in ["appwrite", "supabase", "firebase", "pocketbase"] {
        let mine: Vec<&Finding> = r.findings.iter().filter(|f| f.source == source).collect();
        if mine.is_empty() && !r.sdks.iter().any(|s| s.source == source) {
            continue;
        }
        writeln!(out, "{source}:")?;
        for s in r.sdks.iter().filter(|s| s.source == source) {
            let tested = s.supported_range.as_deref().map(|t| format!(" (tested with {t})")).unwrap_or_default();
            let ok = if s.supported { "ok" } else { "outside the tested range" };
            writeln!(out, "  {} {}: {ok}{tested}", line(&s.package), line(&s.version))?;
        }
        let supported = mine.iter().filter(|f| f.status == "supported").count();
        if supported > 0 {
            writeln!(out, "  {supported} use(s) work as they are")?;
        }
        for f in mine.iter().filter(|f| f.status != "supported") {
            writeln!(
                out,
                "  {} {}:{} {} - {}",
                if f.status == "unsupported" { "x" } else { "~" },
                line(&f.file),
                f.line,
                line(&f.usage),
                line(&f.zarpa)
            )?;
        }
        if let Some(p) = r.plan.iter().find(|p| p.source == source) {
            writeln!(out, "  plan:")?;
            for (i, s) in p.steps.iter().enumerate() {
                writeln!(out, "    {}. {}", i + 1, line(s))?;
            }
        }
    }
    if r.truncated {
        writeln!(out, "(the scan stopped at 5 MB; some files were not read)")?;
    }
    writeln!(out, "matrix: {}", r.matrix)
}
