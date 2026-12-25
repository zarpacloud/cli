//! Fix hints the CLI raises itself: what to do next, for a person (`Fix:`
//! line) and for an agent (`{"error": {type, message, fix}}`). The shape
//! follows the engine's fix model (`id`, `kind`, `summary`, `command`), and
//! every id the CLI raises is in [`CATALOG`]: the ids the engine also
//! raises carry its exact English text, the rest are the CLI's own (a test
//! checks both against the engine's `contracts/fixes.json`).
use serde_json::{Value, json};

/// What kind of action a fix asks for (the engine's `FixKind` names).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixKind {
    Run,
    Relogin,
    EditFile,
    SetVariable,
    Console,
}

impl FixKind {
    pub fn as_str(self) -> &'static str {
        match self {
            FixKind::Run => "run",
            FixKind::Relogin => "relogin",
            FixKind::EditFile => "edit_file",
            FixKind::SetVariable => "set_variable",
            FixKind::Console => "console",
        }
    }
}

/// One catalog entry: a stable id, its kind and its summary in both languages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub id: &'static str,
    pub kind: FixKind,
    pub en: &'static str,
    pub es: &'static str,
}

const fn e(id: &'static str, kind: FixKind, en: &'static str, es: &'static str) -> Entry {
    Entry { id, kind, en, es }
}

/// Every fix id the CLI raises.
pub const CATALOG: &[Entry] = &[
    // Shared with the engine: same id, kind and English text.
    e(
        "project_not_linked",
        FixKind::Run,
        "This folder is not linked to a project: run zarpa link.",
        "Esta carpeta no está vinculada a un proyecto: ejecuta zarpa link.",
    ),
    e(
        "variables_missing",
        FixKind::SetVariable,
        "Set the required variables (zarpa env set NAME) and deploy again.",
        "Define las variables obligatorias (zarpa env set NOMBRE) y vuelve a desplegar.",
    ),
    e(
        "runtime_unsupported",
        FixKind::EditFile,
        "This runtime is not available here. Use node-22, bun-1.5, bun-1.4 or bun-1.4-browser (bun-1.3 still runs).",
        "Este runtime no está disponible aquí. Usa node-22, bun-1.5, bun-1.4 o bun-1.4-browser (bun-1.3 sigue disponible).",
    ),
    e(
        "start_command_missing",
        FixKind::EditFile,
        "A Node app needs a start command: add a start script to package.json or set startCommand in zarpa.json.",
        "Una app Node necesita un comando de inicio: añade el script start a package.json o define startCommand en zarpa.json.",
    ),
    e(
        "device_code_expired",
        FixKind::Relogin,
        "The sign-in code expired before it was approved: run zarpa login again.",
        "El código de inicio de sesión caducó antes de aprobarse: ejecuta zarpa login de nuevo.",
    ),
    e(
        "device_access_denied",
        FixKind::Relogin,
        "The sign-in was denied in the browser: run zarpa login again if that was a mistake.",
        "El inicio de sesión se rechazó en el navegador: ejecuta zarpa login de nuevo si fue un error.",
    ),
    e(
        "token_expired",
        FixKind::Relogin,
        "The login expired or was revoked: run zarpa login again.",
        "El inicio de sesión caducó o fue revocado: ejecuta zarpa login de nuevo.",
    ),
    // The CLI's own.
    e(
        "project_out_of_reach",
        FixKind::Relogin,
        "This login cannot reach that project: log in again for it.",
        "Este inicio de sesión no llega a ese proyecto: inicia sesión de nuevo para él.",
    ),
    e(
        "project_create_forbidden",
        FixKind::Console,
        "Creating a project needs the owner or admin role: ask one to create it, then link it.",
        "Crear un proyecto requiere el rol de propietario o administrador: pide a uno que lo cree y luego vincúlalo.",
    ),
    e(
        "choose_project",
        FixKind::Run,
        "Name the project to link (or create one with --new).",
        "Indica el proyecto que vas a vincular (o crea uno con --new).",
    ),
    e(
        "choose_root",
        FixKind::Run,
        "This folder holds several apps: name the app folder with --root.",
        "Esta carpeta contiene varias apps: indica la carpeta de la app con --root.",
    ),
    e(
        "nothing_to_deploy",
        FixKind::EditFile,
        "No app was found here: add a package.json or an index.html, or name the folder with --root.",
        "No se encontró ninguna app aquí: añade un package.json o un index.html, o indica la carpeta con --root.",
    ),
    e(
        "choose_site",
        FixKind::Run,
        "This project has several sites: name the one the domain is for with --site.",
        "Este proyecto tiene varios sitios: indica con --site a cuál va el dominio.",
    ),
    e(
        "site_missing",
        FixKind::Run,
        "This project has no site yet: publish one, then connect the domain.",
        "Este proyecto aún no tiene sitio: publica uno y luego conecta el dominio.",
    ),
    e(
        "domain_check_name",
        FixKind::Run,
        "Use a domain you own, such as app.example.com: not an IP address, a wildcard or a Zarpa address.",
        "Usa un dominio tuyo, como app.ejemplo.com: no una dirección IP, un comodín ni una dirección de Zarpa.",
    ),
    // The engine raises it too; the CLI raises it when no GitHub account
    // of the organization sees the repository, with the console page where
    // an owner or admin connects one (`Fix::with_url`).
    e(
        "github_app_not_installed",
        FixKind::Console,
        "Install the Zarpa app on the GitHub account that owns the repository, then connect again.",
        "Instala la app de Zarpa en la cuenta de GitHub dueña del repositorio y vuelve a conectar.",
    ),
    e(
        "domain_list",
        FixKind::Run,
        "See the domains this project has connected.",
        "Mira los dominios que este proyecto tiene conectados.",
    ),
];

/// The catalog entry of `id`.
pub fn entry(id: &str) -> Option<&'static Entry> {
    CATALOG.iter().find(|e| e.id == id)
}

/// One fix: a stable id, its kind, a one-line summary, the command and,
/// for a `console` fix, the page to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fix {
    pub id: &'static str,
    pub kind: FixKind,
    pub summary: String,
    pub command: Option<String>,
    /// The console page that fixes it (the engine's fix `url`); boxed so a
    /// fix inside an error stays small.
    pub url: Option<Box<str>>,
}

impl Fix {
    /// The catalog fix `id` (unknown ids become `run` with the id as text,
    /// which the catalog test rules out for every id the CLI raises).
    pub fn of(id: &'static str, command: Option<String>) -> Fix {
        match entry(id) {
            Some(e) => Fix { id: e.id, kind: e.kind, summary: e.en.into(), command, url: None },
            None => Fix { id, kind: FixKind::Run, summary: id.into(), command, url: None },
        }
    }

    /// The catalog fix `id` with a summary that names this case.
    pub fn with(id: &'static str, summary: impl Into<String>, command: Option<String>) -> Fix {
        Fix { summary: summary.into(), ..Fix::of(id, command) }
    }

    /// The catalog fix `id` in `spanish` or English (a command whose output
    /// follows the person's language).
    pub fn localized(id: &'static str, spanish: bool, command: Option<String>) -> Fix {
        match entry(id) {
            Some(e) if spanish => Fix::with(id, e.es, command),
            _ => Fix::of(id, command),
        }
    }

    /// The same fix with the page that fixes it.
    pub fn with_url(self, url: impl Into<String>) -> Fix {
        Fix { url: Some(url.into().into_boxed_str()), ..self }
    }

    /// `zarpa login` again (expired, denied or revoked login).
    pub fn relogin(id: &'static str, summary: impl Into<String>) -> Fix {
        Fix::with(id, summary, Some("zarpa login".into()))
    }

    /// The `Fix:` line under a human error.
    pub fn human(&self) -> String {
        match (&self.command, &self.url) {
            (Some(c), _) => format!("Fix: {} ({c})", self.summary),
            (None, Some(u)) => format!("Fix: {} {u}", self.summary),
            (None, None) => format!("Fix: {}", self.summary),
        }
    }

    /// The `Fix:` line with the id, for errors that are plain text only.
    pub fn line(&self) -> String {
        match (&self.command, &self.url) {
            (Some(c), _) => format!("Fix: {c} ({}; id {})", self.summary, self.id),
            (None, Some(u)) => format!("Fix: {} {u} (id {})", self.summary, self.id),
            (None, None) => format!("Fix: {} (id {})", self.summary, self.id),
        }
    }

    pub fn json(&self) -> Value {
        let mut v = json!({"id": self.id, "kind": self.kind.as_str(), "summary": self.summary});
        if let Some(c) = &self.command {
            v["command"] = json!(c);
        }
        if let Some(u) = &self.url {
            v["url"] = json!(u);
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
