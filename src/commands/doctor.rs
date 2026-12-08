//! `zarpa doctor`: the engine's findings for the project plus a local scan
//! for keys in the repo and the browser bundle (`key_in_repo`, critical).
use super::{CliEnv, Failure, finish, project_target, runtime, usage};
use crate::console::{ConsoleApi, DoctorReport, Finding, Text};
use crate::exit;
use crate::locale::Locale;
use crate::localscan::{LocalFinding, MAX_SCANNED_FILES, scan};
use serde_json::json;
use std::io::{self, Write};
use std::path::PathBuf;

/// Severities that fail a deploy or a doctor run.
pub const BLOCKING: [&str; 2] = ["critical", "high"];
/// Findings that never block, whatever their severity: the organization's
/// usage (`traffic_near_limit`) is not fixed by the code being deployed,
/// and blocking would stop the deploy of a fix.
pub const NEVER_BLOCKING: [&str; 1] = ["traffic_near_limit"];

/// Whether `f` fails a deploy or a doctor run.
pub fn is_blocking(f: &Finding) -> bool {
    BLOCKING.contains(&f.severity.as_str()) && !NEVER_BLOCKING.contains(&f.id.as_str())
}

/// Parsed `zarpa doctor` flags.
#[derive(Debug, Clone)]
pub struct DoctorArgs {
    pub dir: PathBuf,
    pub project: Option<String>,
    pub endpoint: Option<String>,
    pub json: bool,
    /// `--compat`: scan the code for Appwrite, Supabase, Firebase and PocketBase use
    /// instead (local; no project or token needed).
    pub compat: bool,
}

fn rank(severity: &str) -> u8 {
    match severity {
        "critical" => 0,
        "high" => 1,
        "medium" => 2,
        "low" => 3,
        _ => 4,
    }
}

/// Findings worst first (critical → high → medium → low), then by key.
pub fn sort(findings: &mut [Finding]) {
    findings.sort_by(|a, b| (rank(&a.severity), &a.key).cmp(&(rank(&b.severity), &b.key)));
}

/// One critical finding per key the local scan found: `key_in_repo` for a
/// key in a file git or the browser can see, `key_in_public_env` for a key
/// in a `NEXT_PUBLIC_*` line of `.env*.local`. The key itself is never repeated.
pub fn key_findings(scan: &[LocalFinding]) -> Vec<Finding> {
    scan.iter()
        .map(|f| {
            let target = format!("{}:{}", f.path.display(), f.line);
            let (id, message, fix) = if f.public_env {
                (
                    "key_in_public_env",
                    Text {
                        es: format!(
                            "Una variable NEXT_PUBLIC_ en {target} guarda una llave de Zarpa: Next.js la envía a todos los navegadores."
                        ),
                        en: format!(
                            "A NEXT_PUBLIC_ variable in {target} holds a Zarpa key: Next.js sends it to every browser."
                        ),
                    },
                    Text {
                        es: "Quita el prefijo NEXT_PUBLIC_ (usa la llave solo en el servidor), revócala en la consola y crea otra.".into(),
                        en: "Drop the NEXT_PUBLIC_ prefix (use the key on the server only), revoke it in the console and create a new one.".into(),
                    },
                )
            } else {
                (
                    "key_in_repo",
                    Text {
                        es: format!(
                            "Hay una llave o token de Zarpa en {target}: cualquiera que lea el repositorio o el sitio puede usarlo."
                        ),
                        en: format!(
                            "A Zarpa key or token is in {target}: anyone who reads the repository or the site can use it."
                        ),
                    },
                    Text {
                        es: "Bórrala de ese archivo, revócala en la consola y crea otra; guarda las llaves solo en .env.local y úsalas solo en el servidor.".into(),
                        en: "Remove it from that file, revoke it in the console and create a new one; keep keys only in .env.local and use them on the server only.".into(),
                    },
                )
            };
            Finding {
                id: id.into(),
                key: format!("{id}:{target}"),
                severity: "critical".into(),
                target,
                message,
                fix,
            }
        })
        .collect()
}

/// Prints one block per finding, worst first, and returns how many are
/// blocking (`critical` or `high`, except [`NEVER_BLOCKING`]). Engine text echoes project data, so
/// every field is escaped.
pub fn render(report: &DoctorReport, locale: Locale, out: &mut dyn Write) -> io::Result<usize> {
    if report.findings.is_empty() {
        writeln!(out, "doctor: no findings")?;
        return Ok(0);
    }
    let mut findings = report.findings.clone();
    sort(&mut findings);
    let text = |t: &Text| crate::term::line(if locale.spanish() { &t.es } else { &t.en });
    for f in &findings {
        let (sev, target) = (crate::term::line(&f.severity), crate::term::line(&f.target));
        writeln!(out, "[{sev}] {target}: {}", text(&f.message))?;
        writeln!(out, "    fix: {}", text(&f.fix))?;
    }
    let blocking = findings.iter().filter(|f| is_blocking(f)).count();
    writeln!(out, "doctor: {} finding(s), {blocking} blocking", findings.len())?;
    Ok(blocking)
}

/// The `key_scan_incomplete` finding (medium): the scan stopped at its
/// file limit, so a clean result does not prove the folder is clean.
pub fn scan_limit_finding(max_files: usize) -> Finding {
    Finding {
        id: "key_scan_incomplete".into(),
        key: "key_scan_incomplete:.".into(),
        severity: "medium".into(),
        target: ".".into(),
        message: Text {
            es: format!(
                "La búsqueda de llaves se detuvo tras {max_files} archivos: puede haber llaves que no se revisaron."
            ),
            en: format!("The key scan stopped after {max_files} files: keys in the rest were not checked."),
        },
        fix: Text {
            es: "Ejecuta zarpa doctor en la carpeta del proyecto, no en una carpeta superior.".into(),
            en: "Run zarpa doctor in the project folder, not in a folder above it.".into(),
        },
    }
}

/// The engine's findings for `project` plus the local key scan of `dir`.
pub(crate) fn collect(console: &ConsoleApi, project: &str, dir: &std::path::Path) -> Result<DoctorReport, Failure> {
    let mut report = console.doctor(project).map_err(runtime)?;
    let local = scan(dir, MAX_SCANNED_FILES);
    report.findings.extend(key_findings(&local.findings));
    if local.truncated {
        report.findings.push(scan_limit_finding(MAX_SCANNED_FILES));
    }
    // The local build's traffic findings, unless the engine already reports
    // the same check on the deployed site.
    for f in local_traffic_findings(dir) {
        if !report.findings.iter().any(|e| e.id == f.id) {
            report.findings.push(f);
        }
    }
    sort(&mut report.findings);
    Ok(report)
}

/// Traffic findings of the site's local build output (`site_large_images`,
/// `video_served_as_file`, `site_sourcemaps_public`): never blocking. Empty
/// without a valid zarpa.json, a static site or a local build.
pub fn local_traffic_findings(dir: &std::path::Path) -> Vec<Finding> {
    let Ok(text) = std::fs::read_to_string(dir.join("zarpa.json")) else { return Vec::new() };
    let Ok(raw) = serde_json::from_str(&text) else { return Vec::new() };
    let Ok(m) = crate::manifest::validate(&raw, crate::manifest::Mode::Project) else { return Vec::new() };
    let Some(site) = m.site.as_ref().filter(|s| !s.is_ssr()) else { return Vec::new() };
    let set = site.settings();
    let out = site.output_directory.clone().unwrap_or(set.output_directory.clone());
    let root = if crate::pack::is_root(&out) {
        // The folder itself is served only when there is nothing to build.
        if !(set.install_command.trim().is_empty() && set.build_command.trim().is_empty()) {
            return Vec::new();
        }
        dir.to_path_buf()
    } else {
        match crate::pack::inside(dir, &out) {
            Ok(p) => p,
            Err(_) => return Vec::new(),
        }
    };
    let Some(summary) = crate::localscan::scan_served_folder(&root) else { return Vec::new() };
    let target = format!("local build {}", out.trim_start_matches("./"));
    crate::localscan::traffic_findings(&target, &summary)
        .into_iter()
        .map(|f| Finding {
            id: f.id.into(),
            key: format!("{}:{}", f.id, f.target),
            severity: f.severity.into(),
            target: f.target,
            message: Text { es: f.message.0, en: f.message.1 },
            fix: Text { es: f.fix.0, en: f.fix.1 },
        })
        .collect()
}

/// How many findings are critical or high.
pub fn blocking(report: &DoctorReport) -> usize {
    report.findings.iter().filter(|f| is_blocking(f)).count()
}

/// Runs the command. Exit 1 when any finding is critical or high.
pub fn run(args: &DoctorArgs, env: CliEnv, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let result = doctor(args, env, out);
    finish("doctor", result, err)
}

fn doctor(args: &DoctorArgs, env: CliEnv, out: &mut dyn Write) -> Result<i32, Failure> {
    if args.compat {
        // The engine's matrix when the trusted engine answers, else the embedded one.
        let endpoint = super::trusted_endpoint(args.endpoint.as_deref(), &env).ok().map(|t| t.endpoint);
        let matrix = crate::compat::matrix::Matrix::for_endpoint(endpoint.as_ref());
        let report = crate::compat::scan(&args.dir, &matrix);
        let io = |e: io::Error| runtime(e);
        if args.json {
            writeln!(out, "{}", serde_json::to_string(&report).map_err(runtime)?).map_err(io)?;
        } else {
            crate::compat::render(&report, out).map_err(io)?;
        }
        return Ok(exit::OK);
    }
    let target = project_target(&args.dir, args.endpoint.as_deref(), args.project.as_deref(), &env)?;
    let token = env.token_for(&target.endpoint).map_err(|e| usage(format!("{e:#}")))?;
    // Read-only: `--project` is a one-off read here and records nothing.
    let console = ConsoleApi::new(target.endpoint, token);
    let report = collect(&console, &target.project, &args.dir)?;
    let io = |e: io::Error| runtime(e);
    if args.json {
        let findings: Vec<_> = report
            .findings
            .iter()
            .map(|f| {
                json!({"id": f.id, "key": f.key, "severity": f.severity, "target": f.target,
                       "message": {"es": f.message.es, "en": f.message.en}, "fix": {"es": f.fix.es, "en": f.fix.en}})
            })
            .collect();
        writeln!(out, "{}", json!({ "findings": findings })).map_err(io)?;
    } else {
        render(&report, env.locale, out).map_err(io)?;
    }
    Ok(if blocking(&report) > 0 { exit::RUNTIME } else { exit::OK })
}
