//! The `zarpa.json` template contract.
//!
//! [`validate`] runs two passes. The JSON Schema in `schema/zarpa.schema.json`
//! (draft 2020-12, embedded at build time) checks shapes, types and ranges.
//! When the shape is right, the semantic pass checks what a schema cannot
//! express well: unique ids, index attributes, permission grammar, public
//! roles, personal data in public collections, required capabilities,
//! environment variables, runtime key scopes and template-relative paths.
//!
//! Every [`Issue`] carries a JSON Pointer into the manifest (`""` is the root)
//! so editors and agents can jump to the offending value.
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};
use std::collections::HashSet;
use std::fmt;
use std::path::{Component, Path};
use std::sync::LazyLock;

/// The manifest JSON Schema, also published for editors.
pub const SCHEMA: &str = include_str!("../schema/zarpa.schema.json");

/// Scopes a template's server key may hold: data and teams, never schema,
/// users, sessions or buckets. The engine grants an agent-minted key the
/// teams scopes only when asked (ruling P2-C2), and `zarpa init` asks only
/// for the scopes the manifest lists here.
pub const RUNTIME_SCOPES: [&str; 8] = [
    "documents.read",
    "documents.write",
    "rows.read",
    "rows.write",
    "files.read",
    "files.write",
    "teams.read",
    "teams.write",
];

/// Variables `zarpa init` writes itself; a template cannot redefine them.
pub const BUILTIN_ENV: [&str; 7] = [
    "NEXT_PUBLIC_ZARPA_ENDPOINT",
    "NEXT_PUBLIC_ZARPA_PROJECT",
    "NEXT_PUBLIC_ZARPA_DATABASE",
    "NEXT_PUBLIC_ZARPA_CLIENT_KEY",
    "ZARPA_API_KEY",
    "ZARPA_DEMO_EMAIL",
    "ZARPA_DEMO_PASSWORD",
];

/// Largest `size` a template may give a string attribute. Longer text belongs
/// in storage; the engine allows more, the contract keeps rows small.
pub const STRING_SIZE_MAX: i64 = 16_384;

/// Attribute-name fragments of personal data or secrets (same list as the
/// engine's `zarpa doctor`).
const PII_FRAGMENTS: [&str; 9] =
    ["email", "phone", "telefono", "cedula", "direccion", "address", "password", "token", "secret"];
/// Short fragments matched only as a whole word (`ruc` would otherwise flag
/// `structure`, `dni` would flag `midnight`).
const PII_WORDS: [&str; 2] = ["dni", "ruc"];
/// Roles that reach anyone, signed in or not.
const PUBLIC_ROLES: [&str; 2] = ["any", "guests"];
/// Env name parts that mean the value is a secret.
const SECRET_NAME_PARTS: [&str; 5] = ["SECRET", "TOKEN", "PASSWORD", "API_KEY", "PRIVATE"];
/// Env name parts that are never legitimate in a `NEXT_PUBLIC_` variable.
const PUBLIC_NEVER_PARTS: [&str; 3] = ["SECRET", "PASSWORD", "PRIVATE"];
/// Prefixes of real provider keys that must never ship in a template.
const KEY_PREFIXES: [&str; 5] = ["sk_live_", "sk_test_", "rk_live_", "rk_test_", "whsec_"];
/// Domains reserved for examples and tests (RFC 2606); seed users use only these.
const RESERVED_DOMAINS: [&str; 3] = ["example.com", "example.org", "example.net"];
const RESERVED_TLDS: [&str; 3] = [".test", ".example", ".invalid"];
/// System attributes an index may use besides the collection's own.
const SYSTEM_ATTRIBUTES: [&str; 3] = ["$id", "$createdAt", "$updatedAt"];

/// Role grammar from the contract. `{ID}` is the engine's custom-id rule
/// (alphanumeric first character). `users/unverified` is deliberately absent:
/// templates grant to verified or all users, never to unverified only.
const ROLE_GRAMMAR: &str = r#"(any|guests|users(/verified)?|user:{ID}(/verified)?|team:{ID}(/[A-Za-z0-9._-]{1,32})?|member:{ID}|label:[A-Za-z0-9]{1,36})"#;

const CUSTOM_ID: &str = "[A-Za-z0-9][A-Za-z0-9._-]{0,35}";
static ROLE: LazyLock<String> = LazyLock::new(|| ROLE_GRAMMAR.replace("{ID}", CUSTOM_ID));
static PERMISSION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r#"^(read|create|update|delete|write)\("{}"\)$"#, *ROLE)).expect("permission regex")
});
static ROLE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!("^{}$", *ROLE)).expect("role regex"));
static VALIDATOR: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
    let schema: Value = serde_json::from_str(SCHEMA).expect("embedded schema is JSON");
    jsonschema::draft202012::options().should_validate_formats(true).build(&schema).expect("embedded schema compiles")
});

/// One problem in a manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    /// JSON Pointer to the offending value; `""` is the whole document.
    pub path: String,
    pub message: String,
}

impl Issue {
    fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Issue { path: path.into(), message: message.into() }
    }
}

impl fmt::Display for Issue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let path = if self.path.is_empty() { "/" } else { &self.path };
        write!(f, "{path}: {}", self.message)
    }
}

/// Text in the five languages every template ships its name and description in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Localized {
    pub es: String,
    pub en: String,
    pub pt: String,
    pub zh: String,
    pub ja: String,
}

/// Help text for an environment variable (Spanish and English).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvDescription {
    pub es: String,
    pub en: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    Platform,
    Tool,
    Catalog,
    Web,
    Dashboard,
    Forms,
    Booking,
    Desktop,
    Automation,
    Game,
    Ai,
    Commerce,
}

/// An engine capability a template needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Capability {
    Db,
    Auth,
    Storage,
    Functions,
    Cron,
    Realtime,
    Rooms,
    Vectors,
    Mail,
    Sites,
}

impl Capability {
    pub fn as_str(self) -> &'static str {
        match self {
            Capability::Db => "db",
            Capability::Auth => "auth",
            Capability::Storage => "storage",
            Capability::Functions => "functions",
            Capability::Cron => "cron",
            Capability::Realtime => "realtime",
            Capability::Rooms => "rooms",
            Capability::Vectors => "vectors",
            Capability::Mail => "mail",
            Capability::Sites => "sites",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Database {
    pub id: String,
    pub name: String,
}

impl Default for Database {
    fn default() -> Self {
        Database { id: "main".into(), name: "Main".into() }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Collection {
    pub id: String,
    pub name: String,
    /// Declares that roles `any`/`guests` reach this collection on purpose.
    #[serde(default)]
    pub public: bool,
    pub document_security: bool,
    pub permissions: Vec<String>,
    pub attributes: Vec<Attribute>,
    pub indexes: Vec<Index>,
}

/// Attribute kinds, as the engine names them (`/attributes/<kind>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AttrType {
    String,
    Integer,
    Float,
    Boolean,
    Datetime,
    Email,
    Url,
    Ip,
    Enum,
}

impl AttrType {
    pub fn as_str(self) -> &'static str {
        match self {
            AttrType::String => "string",
            AttrType::Integer => "integer",
            AttrType::Float => "float",
            AttrType::Boolean => "boolean",
            AttrType::Datetime => "datetime",
            AttrType::Email => "email",
            AttrType::Url => "url",
            AttrType::Ip => "ip",
            AttrType::Enum => "enum",
        }
    }

    /// Kinds stored as text: the only ones a fulltext index accepts.
    fn is_text(self) -> bool {
        matches!(self, AttrType::String | AttrType::Email | AttrType::Url | AttrType::Ip | AttrType::Enum)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Attribute {
    pub key: String,
    #[serde(rename = "type")]
    pub kind: AttrType,
    pub required: bool,
    #[serde(default)]
    pub array: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<Number>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub elements: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IndexType {
    Key,
    Unique,
    Fulltext,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Order {
    #[serde(rename = "ASC")]
    Asc,
    #[serde(rename = "DESC")]
    Desc,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Index {
    pub key: String,
    #[serde(rename = "type")]
    pub kind: IndexType,
    pub attributes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub orders: Vec<Order>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Bucket {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub public: bool,
    pub file_security: bool,
    pub permissions: Vec<String>,
    /// Bytes; the schema caps it at 5 GB.
    pub maximum_file_size: u64,
    pub allowed_file_extensions: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Runtime {
    #[serde(rename = "node-22")]
    Node22,
    #[serde(rename = "bun-1.3")]
    Bun13,
}

impl Runtime {
    /// The engine's runtime id (`GET /v1/functions/runtimes` `$id`).
    pub fn as_str(self) -> &'static str {
        match self {
            Runtime::Node22 => "node-22",
            Runtime::Bun13 => "bun-1.3",
        }
    }
}

/// A function the template ships under `functions/` (deployed from E1 on).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Function {
    pub id: String,
    pub name: String,
    /// Folder inside the template.
    pub path: String,
    pub runtime: Runtime,
    /// File inside `path` the runtime starts.
    pub entrypoint: String,
    /// Roles allowed to run it.
    pub execute: Vec<String>,
    /// Declares that roles `any`/`guests` may run it on purpose (webhooks).
    #[serde(default)]
    pub public: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<String>,
    /// Seconds (1-900).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<u32>,
    /// Build commands run before the code is packaged (`npm install`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commands: Option<String>,
}

/// Defaults of a framework's `ssr` adapter (an app with a server), mirror
/// of the engine's `zarpa_sites::frameworks::Ssr`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SiteSsr {
    pub install_command: &'static str,
    pub build_command: &'static str,
    /// The server bundle the engine runs (never served as files).
    pub output_directory: &'static str,
    /// Empty: the site must give one (`node`).
    pub start_command: &'static str,
}

/// Defaults of a site framework (mirror of the engine's
/// `zarpa_sites::frameworks`): install, build, output folder, SPA fallback,
/// and the adapters it supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SiteFramework {
    pub key: &'static str,
    pub install_command: &'static str,
    pub build_command: &'static str,
    pub output_directory: &'static str,
    pub fallback_file: &'static str,
    /// Whether the `static` adapter applies (every framework but `node`).
    pub static_adapter: bool,
    /// The `ssr` adapter, for the frameworks that run a server.
    pub ssr: Option<SiteSsr>,
}

const fn fw(key: &'static str, i: &'static str, b: &'static str, o: &'static str, f: &'static str) -> SiteFramework {
    SiteFramework {
        key,
        install_command: i,
        build_command: b,
        output_directory: o,
        fallback_file: f,
        static_adapter: true,
        ssr: None,
    }
}

/// Next.js `output: 'standalone'`: the build copies `.next/static` and
/// `public` into the bundle, as Next's deployment guide does.
const NEXT_SSR: SiteSsr = SiteSsr {
    install_command: "npm install",
    build_command: "npm run build && mkdir -p .next/standalone/.next && cp -r .next/static .next/standalone/.next/ \
                    && if [ -d public ]; then cp -r public .next/standalone/; fi",
    output_directory: "./.next/standalone",
    start_command: "node server.js",
};

/// SvelteKit with `@sveltejs/adapter-node`: dev dependencies pruned.
const SVELTEKIT_SSR: SiteSsr = SiteSsr {
    install_command: "npm install",
    build_command: "npm run build && npm prune --omit=dev",
    output_directory: "./",
    start_command: "node build/index.js",
};

/// Any Node server listening on `PORT`; its start command is its own.
/// Its static directories are the site's `staticDirectories` (the engine
/// gives a new app `public` when they are omitted).
const NODE_SSR: SiteSsr =
    SiteSsr { install_command: "npm install", build_command: "", output_directory: "./", start_command: "" };

/// Every framework a site may declare (the schema's enum), with the
/// engine's defaults. `other` builds nothing: its upload is served.
pub const SITE_FRAMEWORKS: [SiteFramework; 14] = [
    fw("other", "", "", "./", ""),
    fw("vite", "npm install", "npm run build", "./dist", "index.html"),
    fw("react", "npm install", "npm run build", "./dist", "index.html"),
    fw("vue", "npm install", "npm run build", "./dist", "index.html"),
    fw("astro", "npm install", "npm run build", "./dist", ""),
    SiteFramework { ssr: Some(SVELTEKIT_SSR), ..fw("sveltekit", "npm install", "npm run build", "./build", "") },
    fw("angular", "npm install", "npm run build", "./dist/angular/browser", "index.html"),
    fw("nuxt", "npm install", "npm run generate", "./.output/public", ""),
    SiteFramework { ssr: Some(NEXT_SSR), ..fw("nextjs", "npm install", "npm run build", "./out", "") },
    fw("analog", "npm install", "npm run build", "./dist/analog/public", ""),
    fw("remix", "npm install", "npm run build", "./build/client", ""),
    fw("tanstack-start", "npm install", "npm run build", "./dist/client", ""),
    fw("react-native", "npm install", "npx expo export --platform web", "./dist", "index.html"),
    SiteFramework { static_adapter: false, ssr: Some(NODE_SSR), ..fw("node", "", "", "./", "") },
];

/// Longest start command, in bytes (the engine's runner limit).
pub const START_COMMAND_MAX: usize = 4096;

/// Most static directories a `node` app declares (the engine's limit).
pub const MAX_STATIC_DIRECTORIES: usize = 8;
/// Longest static directory, in bytes (the engine's limit).
pub const STATIC_DIRECTORY_MAX: usize = 256;

/// Checks a `node` app's `staticDirectories` as the engine does
/// (`zarpa_sites::frameworks::check_static_directories`) and returns them
/// in their plain form (no `./`, no trailing `/`). Every file under them
/// is public, so each must be a plain relative path inside the bundle:
/// not its root (that holds the server), no `.`, `..` or empty segment,
/// no backslash or control character, never under `node_modules`, and no
/// directory inside another.
pub fn check_static_directories(dirs: &[String]) -> Result<Vec<String>, String> {
    if dirs.len() > MAX_STATIC_DIRECTORIES {
        return Err(format!("at most {MAX_STATIC_DIRECTORIES} directories"));
    }
    let mut out: Vec<String> = Vec::with_capacity(dirs.len());
    for raw in dirs {
        let d = raw.trim();
        let d = d.strip_prefix("./").unwrap_or(d).trim_end_matches('/');
        if d.is_empty() {
            return Err("the bundle's root cannot be a static directory (it holds the server)".into());
        }
        if d.len() > STATIC_DIRECTORY_MAX || d.starts_with('/') || d.contains('\\') || d.chars().any(char::is_control) {
            return Err(format!("{raw:?} must be a relative path inside the deployment"));
        }
        if d.split('/').any(|c| c.is_empty() || c == "." || c == "..") {
            return Err(format!("{raw:?} must be a plain relative path (no `.`, `..` or empty segment)"));
        }
        if d.split('/').any(|c| c == "node_modules") {
            return Err(format!("{raw:?} is under node_modules, which is never published"));
        }
        let inside = |a: &str, b: &str| a == b || a.starts_with(&format!("{b}/"));
        if let Some(o) = out.iter().find(|o| inside(d, o) || inside(o, d)) {
            return Err(format!("{raw:?} overlaps {o:?}"));
        }
        out.push(d.to_string());
    }
    Ok(out)
}

/// How a site is served: `static` files (the default), or `ssr`, an app
/// whose server the engine runs (`nextjs`, `sveltekit`, `node`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SiteAdapter {
    #[default]
    Static,
    Ssr,
}

impl SiteAdapter {
    pub fn as_str(self) -> &'static str {
        match self {
            SiteAdapter::Static => "static",
            SiteAdapter::Ssr => "ssr",
        }
    }
}

/// The site the project publishes (`zarpa deploy --site`): static files,
/// or an app with a server (`adapter: ssr`). Omitted commands and folders
/// take the framework's defaults; `""` means none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Site {
    pub id: String,
    pub name: String,
    pub framework: String,
    /// `static` when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter: Option<SiteAdapter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_command: Option<String>,
    /// Folder of the build (or of a prebuilt upload) that is served; with
    /// `ssr`, the server bundle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_directory: Option<String>,
    /// File served for unknown paths (single-page apps), e.g. `index.html`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_file: Option<String>,
    /// `ssr` only: the command that starts the server on `$PORT`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_command: Option<String>,
    /// `node` apps only: folders of the bundle served as files at the
    /// site's root, without the app. Omitted: the engine's default
    /// (`public` for a new app, the current list on update).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub static_directories: Option<Vec<String>>,
}

/// A site's settings with the framework defaults applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteSettings {
    pub adapter: SiteAdapter,
    pub install_command: String,
    pub build_command: String,
    pub output_directory: String,
    pub fallback_file: String,
    /// Empty for a static site.
    pub start_command: String,
    /// A `node` app's own static directories, in plain form; `None` leaves
    /// them to the engine.
    pub static_directories: Option<Vec<String>>,
}

impl Site {
    pub fn is_ssr(&self) -> bool {
        self.adapter == Some(SiteAdapter::Ssr)
    }

    /// The framework's entry (`other` for an unknown key; the schema
    /// refuses those).
    fn framework_entry(&self) -> SiteFramework {
        SITE_FRAMEWORKS.iter().find(|f| f.key == self.framework).copied().unwrap_or(SITE_FRAMEWORKS[0])
    }

    pub fn settings(&self) -> SiteSettings {
        let d = self.framework_entry();
        let pick = |v: &Option<String>, def: &str| v.clone().unwrap_or_else(|| def.to_string());
        // An ssr site takes its adapter's defaults; validation guarantees
        // the framework has one.
        let (install, build, output, start) = match d.ssr.filter(|_| self.is_ssr()) {
            Some(s) => (s.install_command, s.build_command, s.output_directory, s.start_command),
            None => (d.install_command, d.build_command, d.output_directory, ""),
        };
        let start_command = if self.is_ssr() { pick(&self.start_command, start) } else { String::new() };
        SiteSettings {
            adapter: self.adapter.unwrap_or_default(),
            install_command: pick(&self.install_command, install),
            build_command: pick(&self.build_command, build),
            output_directory: pick(&self.output_directory, output),
            fallback_file: pick(&self.fallback_file, d.fallback_file),
            start_command,
            // Validation refuses an invalid list; it is sent as given then.
            static_directories: self
                .static_directories
                .as_ref()
                .map(|v| check_static_directories(v).unwrap_or_else(|_| v.clone())),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerKey {
    pub scopes: Vec<String>,
}

/// The app's publishable key (engine gap 8). `zarpa init` always makes one
/// when the engine offers them; `required` also turns the project's
/// `requireClientKey` on, once the app has its key.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientKeyDecl {
    #[serde(default)]
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvVar {
    pub name: String,
    pub secret: bool,
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    pub description: EnvDescription,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedUser {
    pub id: String,
    pub name: String,
    pub email: String,
    /// Engine labels (`label:<name>` roles) `zarpa init` sets with the
    /// project key; users can never set their own (ruling P2-C11).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
}

/// A seed user's place in a seed team.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SeedMember {
    /// One of `seed.users[].id`.
    pub user_id: String,
    pub roles: Vec<String>,
}

/// A team `zarpa init` creates after the seed users, with their memberships
/// (confirmed at once: they are created with the project key).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedTeam {
    pub id: String,
    pub name: String,
    pub members: Vec<SeedMember>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Seed {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub users: Vec<SeedUser>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub teams: Vec<SeedTeam>,
    /// Folder inside the template with the documents to load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub documents_dir: Option<String>,
}

/// The framework of the app the template runs locally (`app.port`).
/// Informational for now: the published framework lives in `site.framework`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Framework {
    Nextjs,
    Tauri,
    Vite,
    Astro,
    Sveltekit,
    Node,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct App {
    pub framework: Framework,
    pub port: u16,
}

/// A validated `zarpa.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    /// Editor hint (`$schema`); ignored by the CLI.
    #[serde(rename = "$schema", default, skip_serializing_if = "Option::is_none")]
    pub json_schema: Option<String>,
    pub schema_version: u32,
    pub id: String,
    pub name: Localized,
    pub description: Localized,
    pub category: Category,
    pub accent: String,
    pub requires: Vec<Capability>,
    #[serde(default)]
    pub database: Database,
    #[serde(default)]
    pub collections: Vec<Collection>,
    #[serde(default)]
    pub buckets: Vec<Bucket>,
    #[serde(default)]
    pub functions: Vec<Function>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site: Option<Site>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_key: Option<ServerKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_key: Option<ClientKeyDecl>,
    #[serde(default)]
    pub env: Vec<EnvVar>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<Seed>,
    pub app: App,
}

impl Manifest {
    pub fn requires(&self, cap: Capability) -> bool {
        self.requires.contains(&cap)
    }
}

/// Validates a parsed `zarpa.json`: schema first, then the semantic rules.
/// Semantic rules only run on a manifest whose shape is already right.
pub fn validate(raw: &Value) -> Result<Manifest, Vec<Issue>> {
    let schema_issues: Vec<Issue> =
        VALIDATOR.iter_errors(raw).map(|e| Issue::new(e.instance_path().to_string(), e.to_string())).collect();
    if !schema_issues.is_empty() {
        return Err(schema_issues);
    }
    // The schema mirrors these types, so this only fails on a contract bug;
    // it is still reported as an issue, never a panic.
    let manifest: Manifest = serde_json::from_value(integral_floats_to_ints(raw))
        .map_err(|e| vec![Issue::new("", format!("manifest does not match the contract types: {e}"))])?;
    let issues = semantic_issues(&manifest);
    if issues.is_empty() { Ok(manifest) } else { Err(issues) }
}

/// JSON Schema counts `3000.0` as an integer but serde does not; rewrite
/// integral floats as integers so such values deserialize instead of failing
/// with a root-level type error.
fn integral_floats_to_ints(v: &Value) -> Value {
    match v {
        Value::Number(n) if n.is_f64() => match n.as_f64() {
            #[allow(clippy::cast_possible_truncation)]
            Some(f) if f.fract() == 0.0 && f.abs() < 9.0e15 => Value::from(f as i64),
            _ => v.clone(),
        },
        Value::Array(items) => Value::Array(items.iter().map(integral_floats_to_ints).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(k, x)| (k.clone(), integral_floats_to_ints(x))).collect()),
        _ => v.clone(),
    }
}

fn semantic_issues(m: &Manifest) -> Vec<Issue> {
    let mut out = Vec::new();
    check_collections(m, &mut out);
    check_buckets(m, &mut out);
    check_functions(m, &mut out);
    check_site(m, &mut out);
    check_requires(m, &mut out);
    check_env(m, &mut out);
    check_server_key(m, &mut out);
    check_seed(m, &mut out);
    out
}

/// Records `id` and reports it at `path` when an earlier entry used it.
/// Ids and keys compare case-insensitively, like the engine's catalog.
fn unique(seen: &mut HashSet<String>, what: &str, id: &str, path: String, out: &mut Vec<Issue>) {
    if !seen.insert(id.to_ascii_lowercase()) {
        out.push(Issue::new(path, format!("duplicate {what} \"{id}\"")));
    }
}

fn check_collections(m: &Manifest, out: &mut Vec<Issue>) {
    let mut ids = HashSet::new();
    for (ci, c) in m.collections.iter().enumerate() {
        let at = format!("/collections/{ci}");
        unique(&mut ids, "collection id", &c.id, format!("{at}/id"), out);
        check_permissions(&c.permissions, c.public, "collection", &c.id, &at, out);

        let mut keys = HashSet::new();
        for (ai, a) in c.attributes.iter().enumerate() {
            let a_at = format!("{at}/attributes/{ai}");
            unique(&mut keys, "attribute key", &a.key, format!("{a_at}/key"), out);
            check_attribute(a, &a_at, out);
        }

        let mut index_keys = HashSet::new();
        for (ii, ix) in c.indexes.iter().enumerate() {
            let i_at = format!("{at}/indexes/{ii}");
            unique(&mut index_keys, "index key", &ix.key, format!("{i_at}/key"), out);
            check_index(c, ix, &i_at, out);
        }

        if c.public {
            for a in c.attributes.iter().filter(|a| is_pii(&a.key)) {
                out.push(Issue::new(
                    at.clone(),
                    format!(
                        "public collection \"{}\" has attribute \"{}\", which looks like personal data or a secret; \
                         keep it in a private collection",
                        c.id, a.key
                    ),
                ));
            }
        }
    }
}

fn check_attribute(a: &Attribute, at: &str, out: &mut Vec<Issue>) {
    match a.kind {
        AttrType::String => match a.size {
            None => {
                out.push(Issue::new(at, format!("string attribute \"{}\" needs \"size\" (1-{STRING_SIZE_MAX})", a.key)))
            }
            Some(s) if !(1..=STRING_SIZE_MAX).contains(&s) => out.push(Issue::new(
                at,
                format!("string attribute \"{}\" has size {s}; it must be between 1 and {STRING_SIZE_MAX}", a.key),
            )),
            Some(_) => {}
        },
        AttrType::Enum if a.elements.is_empty() => {
            out.push(Issue::new(at, format!("enum attribute \"{}\" needs \"elements\"", a.key)));
        }
        AttrType::Integer => {
            for (name, bound) in [("min", &a.min), ("max", &a.max)] {
                if bound.as_ref().is_some_and(|n| n.as_i64().is_none()) {
                    out.push(Issue::new(
                        format!("{at}/{name}"),
                        format!("\"{name}\" of integer attribute \"{}\" must be an integer", a.key),
                    ));
                }
            }
        }
        _ => {}
    }
    // The engine silently drops these on other kinds; say so instead.
    let numeric = matches!(a.kind, AttrType::Integer | AttrType::Float);
    for (field, set, applies, kinds) in [
        ("size", a.size.is_some(), a.kind == AttrType::String, "string"),
        ("elements", !a.elements.is_empty(), a.kind == AttrType::Enum, "enum"),
        ("min", a.min.is_some(), numeric, "integer and float"),
        ("max", a.max.is_some(), numeric, "integer and float"),
    ] {
        if set && !applies {
            out.push(Issue::new(format!("{at}/{field}"), format!("\"{field}\" only applies to {kinds} attributes")));
        }
    }
    let (min, max) = (a.min.as_ref().and_then(Number::as_f64), a.max.as_ref().and_then(Number::as_f64));
    if let (Some(lo), Some(hi)) = (min, max)
        && lo > hi
    {
        out.push(Issue::new(at, format!("attribute \"{}\" has min {lo} greater than max {hi}", a.key)));
    }

    // The engine treats a null default as no default.
    let Some(default) = a.default.as_ref().filter(|d| !d.is_null()) else { return };
    let d_at = format!("{at}/default");
    if a.required {
        out.push(Issue::new(d_at, "a required attribute cannot have a default"));
        return;
    }
    if a.array {
        out.push(Issue::new(d_at, "an array attribute cannot have a default"));
        return;
    }
    let type_ok = match a.kind {
        AttrType::Integer => default.as_i64().is_some(),
        AttrType::Float => default.is_number(),
        AttrType::Boolean => default.is_boolean(),
        _ => default.is_string(),
    };
    if !type_ok {
        out.push(Issue::new(d_at, format!("default must be a valid {}", a.kind.as_str())));
        return;
    }
    if let Some(n) = default.as_f64()
        && (min.is_some_and(|lo| n < lo) || max.is_some_and(|hi| n > hi))
    {
        out.push(Issue::new(&d_at, format!("default {n} is outside min/max")));
    }
    if let Some(s) = default.as_str() {
        if !format_ok(a.kind, s) {
            out.push(Issue::new(d_at, format!("default \"{s}\" is not a valid {}", a.kind.as_str())));
        } else if a.kind == AttrType::Enum && !a.elements.iter().any(|e| e == s) {
            out.push(Issue::new(d_at, format!("default \"{s}\" is not one of the enum elements")));
        } else if let Some(size) = a.size.filter(|_| a.kind == AttrType::String)
            && i64::try_from(s.chars().count()).unwrap_or(i64::MAX) > size
        {
            out.push(Issue::new(d_at, format!("default is longer than size {size}")));
        }
    }
}

/// Value formats the engine enforces on the formatted string kinds.
fn format_ok(kind: AttrType, s: &str) -> bool {
    match kind {
        AttrType::Datetime => is_engine_datetime(s),
        AttrType::Ip => s.parse::<std::net::IpAddr>().is_ok(),
        AttrType::Url => url::Url::parse(s).is_ok_and(|u| matches!(u.scheme(), "http" | "https")),
        AttrType::Email => s.split_once('@').is_some_and(|(local, domain)| {
            !local.is_empty() && domain.contains('.') && !domain.contains('@') && !s.contains(char::is_whitespace)
        }),
        _ => true,
    }
}

/// The engine's datetime forms (`zarpa-db` `parse_datetime`): RFC 3339, or as
/// UTC `YYYY-MM-DD` and `YYYY-MM-DD( |T)HH:MM:SS[.fff]`.
pub fn parse_engine_datetime(s: &str) -> Option<time::OffsetDateTime> {
    use time::macros::format_description;
    if let Ok(t) = time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339) {
        return Some(t);
    }
    let s = s.replacen(' ', "T", 1);
    let full = format_description!("[year]-[month]-[day]T[hour]:[minute]:[second][optional [.[subsecond]]]");
    if let Ok(t) = time::PrimitiveDateTime::parse(&s, full) {
        return Some(t.assume_utc());
    }
    time::Date::parse(&s, format_description!("[year]-[month]-[day]")).ok().map(|d| d.midnight().assume_utc())
}

fn is_engine_datetime(s: &str) -> bool {
    parse_engine_datetime(s).is_some()
}

fn check_index(c: &Collection, ix: &Index, at: &str, out: &mut Vec<Issue>) {
    for name in &ix.attributes {
        if SYSTEM_ATTRIBUTES.contains(&name.as_str()) {
            if ix.kind == IndexType::Fulltext && name != "$id" {
                out.push(Issue::new(
                    at,
                    format!("fulltext index \"{}\" needs text attributes; \"{name}\" is a datetime", ix.key),
                ));
            }
            continue;
        }
        match c.attributes.iter().find(|a| &a.key == name) {
            None => out.push(Issue::new(
                at,
                format!(
                    "index \"{}\" uses attribute \"{name}\", which collection \"{}\" does not define",
                    ix.key, c.id
                ),
            )),
            Some(a) if a.array => {
                out.push(Issue::new(
                    at,
                    format!("index \"{}\" uses array attribute \"{name}\"; arrays cannot be indexed", ix.key),
                ));
            }
            Some(a) if ix.kind == IndexType::Fulltext && !a.kind.is_text() => out.push(Issue::new(
                at,
                format!("fulltext index \"{}\" needs text attributes; \"{name}\" is {}", ix.key, a.kind.as_str()),
            )),
            Some(_) => {}
        }
    }
    if ix.orders.len() > ix.attributes.len() {
        out.push(Issue::new(format!("{at}/orders"), format!("index \"{}\" has more orders than attributes", ix.key)));
    }
}

/// Issues with a permission list under the contract's rules (grammar and
/// public access), reported at `at`: for seed documents, which the manifest
/// validator never sees.
pub fn permission_issues(perms: &[String], public: bool, what: &str, id: &str, at: &str) -> Vec<Issue> {
    let mut out = Vec::new();
    check_permissions(perms, public, what, id, at, &mut out);
    out
}

/// Permission syntax and public access: the contract forbids
/// public writes outright; `public: true` only unlocks public reads.
fn check_permissions(perms: &[String], public: bool, what: &str, id: &str, at: &str, out: &mut Vec<Issue>) {
    let mut public_role = None;
    for (pi, p) in perms.iter().enumerate() {
        let Some(caps) = PERMISSION_RE.captures(p) else {
            out.push(Issue::new(
                format!("{at}/permissions/{pi}"),
                format!("invalid permission {p}; expected action(\"role\"), such as read(\"users\") or write(\"team:editors/owner\")"),
            ));
            continue;
        };
        let action = caps.get(1).map_or("", |a| a.as_str());
        let role = caps.get(2).map_or("", |r| r.as_str());
        if !PUBLIC_ROLES.contains(&role) {
            continue;
        }
        if action != "read" {
            out.push(Issue::new(
                format!("{at}/permissions/{pi}"),
                format!(
                    "{p}: the contract forbids public writes, so role \"{role}\" cannot {action} in {what} \"{id}\", \
                     even with \"public\": true (it only unlocks read(\"any\")). Write through a server route \
                     that uses the project key (ZARPA_API_KEY) and validates the input, or grant {action} to \"users\""
                ),
            ));
            continue;
        }
        public_role.get_or_insert_with(|| role.to_string());
    }
    if let Some(role) = public_role.filter(|_| !public) {
        out.push(Issue::new(
            format!("{at}/permissions"),
            format!("role \"{role}\" lets anyone read without signing in; set \"public\": true on this {what} if that is intended"),
        ));
    }
}

fn check_buckets(m: &Manifest, out: &mut Vec<Issue>) {
    let mut ids = HashSet::new();
    for (bi, b) in m.buckets.iter().enumerate() {
        let at = format!("/buckets/{bi}");
        unique(&mut ids, "bucket id", &b.id, format!("{at}/id"), out);
        check_permissions(&b.permissions, b.public, "bucket", &b.id, &at, out);
    }
}

fn check_functions(m: &Manifest, out: &mut Vec<Issue>) {
    let mut ids = HashSet::new();
    for (fi, f) in m.functions.iter().enumerate() {
        let at = format!("/functions/{fi}");
        unique(&mut ids, "function id", &f.id, format!("{at}/id"), out);
        check_relative(&f.path, &format!("{at}/path"), out);
        check_relative(&f.entrypoint, &format!("{at}/entrypoint"), out);
        if let Some(role) = f.execute.iter().find(|r| PUBLIC_ROLES.contains(&r.as_str()))
            && !f.public
        {
            out.push(Issue::new(
                format!("{at}/execute"),
                format!("role \"{role}\" lets anyone run this function without signing in; set \"public\": true on it if that is intended"),
            ));
        }
        for (ri, role) in f.execute.iter().enumerate() {
            if !ROLE_RE.is_match(role) {
                out.push(Issue::new(
                    format!("{at}/execute/{ri}"),
                    format!("invalid role {role}; expected a role such as users, any or team:editors"),
                ));
            }
        }
        if let Some(s) = &f.schedule
            && s.split_whitespace().count() != 5
        {
            out.push(Issue::new(
                format!("{at}/schedule"),
                format!("schedule \"{s}\" must be a cron expression with 5 fields"),
            ));
        }
    }
}

fn check_site(m: &Manifest, out: &mut Vec<Issue>) {
    let Some(s) = &m.site else { return };
    check_site_adapter(s, out);
    check_site_static_directories(s, out);
    for (field, v) in [("outputDirectory", &s.output_directory), ("fallbackFile", &s.fallback_file)] {
        if let Some(p) = v
            && !inside_or_root(p)
        {
            out.push(Issue::new(
                format!("/site/{field}"),
                format!("path \"{p}\" must be relative and stay inside the site's files"),
            ));
        }
    }
}

/// The adapter rules of the engine: `ssr` only for the frameworks with a
/// server, `node` only with `ssr`, a start command only with `ssr` and
/// required when the framework has no default one.
fn check_site_adapter(s: &Site, out: &mut Vec<Issue>) {
    let d = s.framework_entry();
    if s.is_ssr() {
        if d.ssr.is_none() {
            let with: Vec<&str> = SITE_FRAMEWORKS.iter().filter(|f| f.ssr.is_some()).map(|f| f.key).collect();
            out.push(Issue::new(
                "/site/adapter",
                format!("adapter \"ssr\" (an app with a server) is for the {} frameworks", with.join(", ")),
            ));
            return;
        }
    } else {
        if !d.static_adapter {
            out.push(Issue::new(
                "/site/adapter",
                format!("framework {} runs a server: set \"adapter\": \"ssr\" and a startCommand", d.key),
            ));
        }
        if s.start_command.is_some() {
            out.push(Issue::new("/site/startCommand", "a startCommand needs \"adapter\": \"ssr\""));
        }
        return;
    }
    let start = s.settings().start_command;
    if s.start_command.is_none() && start.is_empty() {
        out.push(Issue::new(
            "/site/startCommand",
            format!("framework {} needs a startCommand (the command that starts your server on $PORT)", d.key),
        ));
    } else if start.trim().is_empty() || start.len() > START_COMMAND_MAX || start.bytes().any(|b| b.is_ascii_control())
    {
        out.push(Issue::new(
            "/site/startCommand",
            format!("startCommand must be 1-{START_COMMAND_MAX} bytes on one line without control characters"),
        ));
    }
}

/// `staticDirectories`: only a `node` app (`adapter: ssr`) declares its
/// own; Next.js and SvelteKit have fixed ones. An empty list is allowed
/// anywhere, as the engine does.
fn check_site_static_directories(s: &Site, out: &mut Vec<Issue>) {
    let Some(dirs) = &s.static_directories else { return };
    let at = "/site/staticDirectories";
    if !(s.is_ssr() && s.framework == "node") {
        if !dirs.is_empty() {
            out.push(Issue::new(at, "only a node app (\"adapter\": \"ssr\") declares staticDirectories"));
        }
        return;
    }
    if let Err(e) = check_static_directories(dirs) {
        out.push(Issue::new(at, e));
    }
}

/// A path the engine takes for a site folder or file: relative, no `..`,
/// no backslash, drive or control character; `./` (the root) is allowed.
fn inside_or_root(p: &str) -> bool {
    !p.starts_with('/')
        && !p.contains(['\\', ':'])
        && !p.chars().any(char::is_control)
        && Path::new(p).components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

/// Each declared resource needs the capability that serves it.
fn check_requires(m: &Manifest, out: &mut Vec<Issue>) {
    let needs = [
        (!m.collections.is_empty(), Capability::Db, "collections are declared"),
        (!m.buckets.is_empty(), Capability::Storage, "buckets are declared"),
        (!m.functions.is_empty(), Capability::Functions, "functions are declared"),
        (m.functions.iter().any(|f| f.schedule.is_some()), Capability::Cron, "a function has a schedule"),
        (m.site.is_some(), Capability::Sites, "a site is declared"),
        (m.seed.as_ref().is_some_and(|s| !s.users.is_empty()), Capability::Auth, "seed users are declared"),
        (m.seed.as_ref().is_some_and(|s| !s.teams.is_empty()), Capability::Auth, "seed teams are declared"),
        (
            m.server_key.as_ref().is_some_and(|k| k.scopes.iter().any(|s| s.starts_with("teams."))),
            Capability::Auth,
            "the server key asks for teams scopes",
        ),
    ];
    for (declared, cap, why) in needs {
        if declared && !m.requires(cap) {
            out.push(Issue::new("/requires", format!("{why} but \"{}\" is not in requires", cap.as_str())));
        }
    }
}

/// Names in zarpa's own namespace (`ZARPA_*`, `NEXT_PUBLIC_ZARPA_*`).
fn is_zarpa_name(name: &str) -> bool {
    name.starts_with("ZARPA_") || name.starts_with("NEXT_PUBLIC_ZARPA_")
}

fn check_env(m: &Manifest, out: &mut Vec<Issue>) {
    let mut names = HashSet::new();
    for (ei, e) in m.env.iter().enumerate() {
        let at = format!("/env/{ei}");
        unique(&mut names, "variable", &e.name, format!("{at}/name"), out);
        if BUILTIN_ENV.contains(&e.name.as_str()) {
            out.push(Issue::new(
                format!("{at}/name"),
                format!("{} is written by zarpa init; pick another name", e.name),
            ));
        } else if is_zarpa_name(&e.name) {
            // The SDK reads these prefixes as its own settings: an app
            // variable there could shadow or break one (an empty
            // NEXT_PUBLIC_ZARPA_API_KEY makes the server config throw).
            out.push(Issue::new(
                format!("{at}/name"),
                format!(
                    "{} uses the ZARPA_ / NEXT_PUBLIC_ZARPA_ prefix, which belongs to zarpa; pick another name",
                    e.name
                ),
            ));
        }
        if e.secret && e.name.starts_with("NEXT_PUBLIC_") {
            out.push(Issue::new(
                at.clone(),
                format!(
                    "secret variable {} must not start with NEXT_PUBLIC_, which Next.js sends to the browser",
                    e.name
                ),
            ));
        }
        // NEXT_PUBLIC_ values reach the browser by design (a maps key, a
        // publishable token), so only names that can never be public there
        // are refused; the generic name rule below skips them.
        if !e.secret && is_public_secret_name(&e.name) {
            out.push(Issue::new(
                format!("{at}/name"),
                format!(
                    "{} looks like a secret, but Next.js sends every NEXT_PUBLIC_ value to the browser; \
                     drop the NEXT_PUBLIC_ prefix and set \"secret\": true",
                    e.name
                ),
            ));
        }
        if !e.secret
            && !e.name.starts_with("NEXT_PUBLIC_")
            && SECRET_NAME_PARTS.iter().any(|part| e.name.contains(part))
        {
            out.push(Issue::new(
                format!("{at}/secret"),
                format!("{} looks like a secret; set \"secret\": true", e.name),
            ));
        }
        if !e.secret && e.default.as_deref().is_some_and(|d| KEY_PREFIXES.iter().any(|k| d.starts_with(k))) {
            out.push(Issue::new(
                format!("{at}/default"),
                format!("the default of {} looks like a real key; never ship keys in a template", e.name),
            ));
        }
        // A default in a public template repo is a published secret.
        if e.secret && e.default.is_some() {
            out.push(Issue::new(
                format!("{at}/default"),
                format!("secret variable {} cannot ship a default value", e.name),
            ));
        }
    }
}

/// A `NEXT_PUBLIC_` name with a part that is never legitimate in the browser
/// (`SECRET`, `PASSWORD`, `PRIVATE`), unless it says it is public on purpose
/// (`PUBLISHABLE`, `..._PUBLIC_KEY`). `TOKEN` and `API_KEY` stay allowed:
/// browser maps keys and publishable tokens use them.
fn is_public_secret_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("NEXT_PUBLIC_") else { return false };
    let clearly_public = rest.contains("PUBLISHABLE") || rest.ends_with("PUBLIC_KEY");
    !clearly_public && PUBLIC_NEVER_PARTS.iter().any(|part| rest.contains(part))
}

fn check_server_key(m: &Manifest, out: &mut Vec<Issue>) {
    let Some(key) = &m.server_key else { return };
    for (si, scope) in key.scopes.iter().enumerate() {
        if !RUNTIME_SCOPES.contains(&scope.as_str()) {
            out.push(Issue::new(
                format!("/serverKey/scopes/{si}"),
                format!("scope {scope} is not allowed for a server key; use only {}", RUNTIME_SCOPES.join(", ")),
            ));
        }
    }
}

fn check_seed(m: &Manifest, out: &mut Vec<Issue>) {
    let Some(seed) = &m.seed else { return };
    let (mut ids, mut emails) = (HashSet::new(), HashSet::new());
    for (ui, u) in seed.users.iter().enumerate() {
        let at = format!("/seed/users/{ui}");
        unique(&mut ids, "seed user id", &u.id, format!("{at}/id"), out);
        unique(&mut emails, "seed user email", &u.email, format!("{at}/email"), out);
        let domain = u.email.rsplit('@').next().unwrap_or("").to_ascii_lowercase();
        if !RESERVED_DOMAINS.contains(&domain.as_str()) && !RESERVED_TLDS.iter().any(|t| domain.ends_with(t)) {
            out.push(Issue::new(
                format!("{at}/email"),
                format!(
                    "seed email {} must use a reserved domain such as example.com; templates never ship real addresses",
                    u.email
                ),
            ));
        }
    }
    let mut team_ids = HashSet::new();
    for (ti, t) in seed.teams.iter().enumerate() {
        let at = format!("/seed/teams/{ti}");
        unique(&mut team_ids, "seed team id", &t.id, format!("{at}/id"), out);
        let mut members = HashSet::new();
        for (mi, member) in t.members.iter().enumerate() {
            let m_at = format!("{at}/members/{mi}/userId");
            // Case-sensitive, like the engine's user ids.
            if !seed.users.iter().any(|u| u.id == member.user_id) {
                out.push(Issue::new(
                    m_at.clone(),
                    format!(
                        "team \"{}\" member \"{}\" is not one of seed.users; teams can only hold seed users",
                        t.id, member.user_id
                    ),
                ));
            }
            // A second entry would be skipped as "already a member" and its
            // roles silently lost.
            if !members.insert(member.user_id.as_str()) {
                out.push(Issue::new(m_at, format!("user \"{}\" is listed twice in team \"{}\"", member.user_id, t.id)));
            }
        }
    }
    if let Some(dir) = &seed.documents_dir {
        check_relative(dir, "/seed/documentsDir", out);
    }
}

/// Template paths must stay inside the template folder: relative, no `..`,
/// no Windows separators, drive prefixes or NUL, and never the folder itself
/// (`.` would make a function's deploy root the whole template).
fn check_relative(p: &str, at: &str, out: &mut Vec<Issue>) {
    let components: Vec<Component> = Path::new(p).components().collect();
    let escapes = p.contains(['\\', ':', '\0'])
        || components.iter().any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
        || !components.iter().any(|c| matches!(c, Component::Normal(_)));
    if escapes {
        out.push(Issue::new(at, format!("path \"{p}\" must be relative and stay inside the template folder")));
    }
}

/// Attribute names that look like personal data or secrets. Long fragments
/// match anywhere; short ones only as a whole word, where words split on
/// non-alphanumerics and on lower-to-upper camelCase steps.
pub fn is_pii(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if PII_FRAGMENTS.iter().any(|f| lower.contains(f)) {
        return true;
    }
    let mut words = vec![String::new()];
    let mut prev_lower = false;
    for c in name.chars() {
        if !c.is_ascii_alphanumeric() {
            words.push(String::new());
            prev_lower = false;
            continue;
        }
        if c.is_ascii_uppercase() && prev_lower {
            words.push(String::new());
        }
        prev_lower = c.is_ascii_lowercase() || c.is_ascii_digit();
        if let Some(w) = words.last_mut() {
            w.push(c.to_ascii_lowercase());
        }
    }
    words.iter().any(|w| PII_WORDS.contains(&w.as_str()))
}
