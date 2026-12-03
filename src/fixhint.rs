//! Fix hints the CLI raises itself: what to do next, for a person (`Fix:`
//! line) and for an agent (`{"error": {type, message, fix}}`). The shape
//! follows the engine's fix model (`id`, `kind`, `summary`, `command`).
use serde_json::{Value, json};

/// What kind of action a fix asks for (the engine's `FixKind` names).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixKind {
    Run,
    Relogin,
}

impl FixKind {
    pub fn as_str(self) -> &'static str {
        match self {
            FixKind::Run => "run",
            FixKind::Relogin => "relogin",
        }
    }
}

/// One fix: a stable id, its kind, a one-line summary and the command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fix {
    pub id: &'static str,
    pub kind: FixKind,
    pub summary: String,
    pub command: Option<String>,
}

impl Fix {
    /// `zarpa login` again (expired, denied or revoked login).
    pub fn relogin(id: &'static str, summary: impl Into<String>) -> Fix {
        Fix { id, kind: FixKind::Relogin, summary: summary.into(), command: Some("zarpa login".into()) }
    }

    /// The `Fix:` line under a human error.
    pub fn human(&self) -> String {
        match &self.command {
            Some(c) => format!("Fix: {} ({c})", self.summary),
            None => format!("Fix: {}", self.summary),
        }
    }

    pub fn json(&self) -> Value {
        let mut v = json!({"id": self.id, "kind": self.kind.as_str(), "summary": self.summary});
        if let Some(c) = &self.command {
            v["command"] = json!(c);
        }
        v
    }
}

/// `{"error": {type, message, fix?}}`, the `--json` error shape.
pub fn error_json(kind: &str, message: &str, fix: Option<&Fix>) -> Value {
    let mut e = json!({"type": kind, "message": message});
    if let Some(f) = fix {
        e["fix"] = f.json();
    }
    json!({ "error": e })
}
