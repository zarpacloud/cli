//! Files `zarpa` writes into a project folder. `.zarpa/project.json` names
//! the engine and project a folder belongs to; it holds no secret, so it can
//! be committed.
use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Folder (inside the project) for files `zarpa` owns.
pub const ZARPA_DIR: &str = ".zarpa";
/// File name of [`ProjectFile`] inside [`ZARPA_DIR`].
pub const PROJECT_FILE: &str = "project.json";

/// `.zarpa/project.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectFile {
    pub endpoint: String,
    pub project_id: String,
    pub org_id: String,
}

impl ProjectFile {
    pub fn path(dir: &Path) -> PathBuf {
        dir.join(ZARPA_DIR).join(PROJECT_FILE)
    }

    /// Reads the file in `dir`; `None` when there is none.
    pub fn read(dir: &Path) -> anyhow::Result<Option<ProjectFile>> {
        let path = Self::path(dir);
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
        };
        let file =
            serde_json::from_str(&text).with_context(|| format!("{} is not a valid project file", path.display()))?;
        Ok(Some(file))
    }

    /// Writes the file in `dir` (creating `.zarpa/`), pretty-printed.
    pub fn write(&self, dir: &Path) -> anyhow::Result<()> {
        let path = Self::path(dir);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).with_context(|| format!("cannot create {}", parent.display()))?;
        }
        let mut text = serde_json::to_string_pretty(self)?;
        text.push('\n');
        std::fs::write(&path, text).with_context(|| format!("cannot write {}", path.display()))
    }
}
