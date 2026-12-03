//! The compatibility matrix: which Appwrite services and methods Zarpa
//! serves. Embedded (`compat.json`) for offline scans; the engine's own
//! (`GET /v1/zarpa/compat`, public) replaces it when reachable.
use crate::endpoint::Endpoint;
use crate::http::Http;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

/// The matrix shipped with this CLI.
pub const EMBEDDED: &str = include_str!("compat.json");

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Service {
    pub name: String,
    /// `full`, `partial` or `none`.
    pub status: String,
    #[serde(default)]
    pub notes: String,
    /// What to use instead, for a service Zarpa does not serve.
    #[serde(default)]
    pub zarpa: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Matrix {
    pub services: BTreeMap<String, Service>,
    /// `service.method` → `none` for methods not served.
    pub methods: BTreeMap<String, String>,
    /// SDK package → supported version range.
    pub sdks: BTreeMap<String, String>,
    /// `embedded` or `engine`.
    pub source: String,
}

#[derive(Deserialize)]
struct Raw {
    services: Vec<Service>,
    #[serde(default)]
    methods: BTreeMap<String, String>,
    #[serde(default)]
    sdks: BTreeMap<String, String>,
}

fn parse(v: Value, source: &str, fallback_methods: Option<&BTreeMap<String, String>>) -> Option<Matrix> {
    let raw: Raw = serde_json::from_value(v).ok()?;
    let mut methods = raw.methods;
    if methods.is_empty()
        && let Some(f) = fallback_methods
    {
        methods = f.clone();
    }
    Some(Matrix {
        services: raw.services.into_iter().map(|s| (s.name.clone(), s)).collect(),
        methods,
        sdks: raw.sdks,
        source: source.into(),
    })
}

impl Matrix {
    pub fn embedded() -> Matrix {
        parse(serde_json::from_str(EMBEDDED).expect("embedded matrix is JSON"), "embedded", None)
            .expect("embedded matrix parses")
    }

    /// The engine's matrix when it answers, else the embedded one.
    pub fn for_endpoint(endpoint: Option<&Endpoint>) -> Matrix {
        let embedded = Matrix::embedded();
        let Some(ep) = endpoint else { return embedded };
        let http = Http::new();
        let rb = http.client().get(format!("{}/v1/zarpa/compat", ep.base())).timeout(std::time::Duration::from_secs(5));
        match http.send(rb).and_then(crate::http::json) {
            Ok(v) => parse(v, "engine", Some(&embedded.methods)).unwrap_or(embedded),
            Err(_) => embedded,
        }
    }

    /// `supported`, `partial` or `unsupported` for one call.
    pub fn status_of(&self, service: &str, method: &str) -> &'static str {
        if self.methods.get(&format!("{service}.{method}")).is_some_and(|s| s == "none") {
            return "unsupported";
        }
        match self.services.get(service).map(|s| s.status.as_str()) {
            Some("none") => "unsupported",
            Some(_) => "supported",
            None => "partial",
        }
    }
}
