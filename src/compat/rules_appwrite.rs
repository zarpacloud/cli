//! Appwrite: the SDK versions against the tested ranges, and every
//! `<service>.<method>(` call against the matrix. Zarpa speaks Appwrite's
//! API, so a served call works once the endpoint and project id point at
//! Zarpa.
use super::matrix::Matrix;
use super::{PlanSteps, Report, SdkVersion, finding, min_version, uses};
use crate::detect::Pkg;
use regex::Regex;
use std::sync::LazyLock;

const PACKAGES: [&str; 3] = ["appwrite", "node-appwrite", "react-native-appwrite"];

static CALL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(databases|tablesDB|tablesDb|account|storage|functions|messaging|avatars|locale|graphql|users|teams|sites)\.([a-zA-Z]+)\s*\(")
        .expect("call regex")
});
static CONSTRUCTOR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bnew\s+(Avatars|Locale|Graphql)\s*\(").expect("constructor regex"));

pub fn apply(pkg: &Pkg, files: &[(String, String)], m: &Matrix, r: &mut Report) {
    if !uses(pkg, &PACKAGES) {
        return;
    }
    for p in PACKAGES {
        let Some(range) = pkg.deps.get(p) else { continue };
        let supported_range = m.sdks.get(p).cloned();
        let ok = match (&supported_range, min_version(range)) {
            (Some(want), Some(v)) => crate::detect::node::admits(want, v) != Some(false),
            _ => true,
        };
        r.sdks.push(SdkVersion {
            source: "appwrite".into(),
            package: p.into(),
            version: range.clone(),
            supported_range: supported_range.clone(),
            supported: ok,
        });
        if !ok {
            r.findings.push(finding(
                "appwrite",
                &format!("{p}@{range}"),
                "package.json",
                1,
                "partial",
                &format!("Zarpa is tested with {p} {}; move to that version", supported_range.unwrap_or_default()),
                "medium",
            ));
        }
    }
    let mut unsupported = 0;
    for (path, text) in files {
        for (i, line) in text.lines().enumerate() {
            for c in CALL.captures_iter(line) {
                let service = if &c[1] == "tablesDb" { "tablesDB" } else { &c[1] };
                let usage = format!("{service}.{}", &c[2]);
                let status = m.status_of(service, &c[2]);
                let zarpa = match status {
                    "supported" => "works with the endpoint and project id set to Zarpa".to_string(),
                    _ => m
                        .services
                        .get(service)
                        .and_then(|s| s.zarpa.clone())
                        .unwrap_or_else(|| format!("{usage} is not served by Zarpa; rewrite this part")),
                };
                let effort = if status == "supported" { "low" } else { "high" };
                if status != "supported" {
                    unsupported += 1;
                }
                r.findings.push(finding("appwrite", &usage, path, i + 1, status, &zarpa, effort));
            }
            for c in CONSTRUCTOR.captures_iter(line) {
                let service = c[1].to_ascii_lowercase();
                let served = m.services.get(&service).is_some_and(|s| s.status != "none");
                let usage = format!("new {}()", &c[1]);
                if served {
                    r.findings.push(finding("appwrite", &usage, path, i + 1, "supported", "served by Zarpa", "low"));
                    continue;
                }
                let zarpa = m.services.get(&service).and_then(|s| s.zarpa.clone()).unwrap_or_default();
                unsupported += 1;
                r.findings.push(finding("appwrite", &usage, path, i + 1, "unsupported", &zarpa, "medium"));
            }
        }
    }
    let mut steps = vec![
        "Create a Zarpa project and point the SDK at it: the endpoint and project id (and keys) change, the code does not".into(),
        "Move the schema, users (with their password hashes), teams, documents and files with zarpa import appwrite --endpoint <url> --project <id> (it reports first, then copies)".into(),
    ];
    if unsupported > 0 {
        steps.push(format!("Rewrite the {unsupported} call(s) Zarpa does not serve (listed above)"));
    }
    steps.push("Check with zarpa doctor --compat again, then zarpa deploy".into());
    r.plan.push(PlanSteps { source: "appwrite".into(), steps });
}
