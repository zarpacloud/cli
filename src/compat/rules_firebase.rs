//! Firebase: Firestore, Auth, Storage, Cloud Functions calls and Firestore
//! security rules. Each maps to its Zarpa counterpart.
use super::{PlanSteps, Report, finding, uses};
use crate::detect::Pkg;
use regex::Regex;
use std::sync::LazyLock;

/// Pattern, usage, Zarpa counterpart, only in files importing Firestore.
type Rule = (Regex, &'static str, &'static str, bool);

static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    [
        (r"\bgetFirestore\s*\(", "Firestore", "a Zarpa database: collections with document permissions", false),
        (
            r"\b(collection|doc)\s*\(",
            "Firestore collection()/doc()",
            "databases.listDocuments / getDocument with queries",
            true,
        ),
        (r"\bonSnapshot\s*\(", "onSnapshot", "Zarpa realtime subscriptions", false),
        (r"\bgetAuth\s*\(", "Firebase Auth", "Zarpa accounts (email and password, OAuth, anonymous)", false),
        (r"\bgetStorage\s*\(", "Cloud Storage", "a Zarpa bucket with file permissions", false),
        (
            r"\bhttpsCallable\s*\(",
            "Cloud Functions (httpsCallable)",
            "a Zarpa function (functions.createExecution)",
            false,
        ),
    ]
    .into_iter()
    .map(|(re, u, z, fs)| (Regex::new(re).expect("firebase regex"), u, z, fs))
    .collect()
});

pub fn apply(pkg: &Pkg, files: &[(String, String)], r: &mut Report) {
    if !uses(pkg, &["firebase", "firebase-admin"]) {
        return;
    }
    let mut rules_file = false;
    for (path, text) in files {
        if path.ends_with("firestore.rules") {
            rules_file = true;
            r.findings.push(finding(
                "firebase",
                "Firestore security rules",
                path,
                1,
                "partial",
                "write them as collection and document permissions (checklist, not translated automatically)",
                "medium",
            ));
            continue;
        }
        let firestore_file = text.contains("firebase/firestore") || text.contains("firebase-admin/firestore");
        for (i, line) in text.lines().enumerate() {
            for (re, usage, zarpa, needs_firestore) in RULES.iter() {
                if (!needs_firestore || firestore_file) && re.is_match(line) {
                    r.findings.push(finding("firebase", usage, path, i + 1, "partial", zarpa, "medium"));
                }
            }
        }
    }
    let mut steps = vec![
        "Create a Zarpa project; model each Firestore collection as a collection in zarpa.json (nested data becomes attributes or its own collection)".to_string(),
        "Move users from a Firebase Auth export with their scrypt password hashes: zarpa import firebase --users users.json".to_string(),
        "Rewrite Firestore, Storage and Functions calls with the Appwrite SDK pointed at Zarpa".to_string(),
    ];
    if rules_file {
        steps.push("Turn firestore.rules into collection and document permissions".into());
    }
    r.plan.push(PlanSteps { source: "firebase".into(), steps });
}
