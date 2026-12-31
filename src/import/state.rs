//! `.zarpa/import.json`: where an import stands, so `--resume` continues
//! without duplicates. It holds ids, cursors and counts only: never a key,
//! a password hash, an email or a document's content.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub const FILE: &str = "import.json";
/// Failures kept in the state (the rest are counted).
pub const MAX_FAILURES: usize = 200;

/// Counts of one part of the import (`documents/<db>/<collection>`, `users`, ...).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Count {
    /// Read from the source.
    pub read: u64,
    /// Created on Zarpa.
    pub imported: u64,
    /// Already on Zarpa (an earlier run).
    pub existed: u64,
    /// Copied again because the source changed it ([`State::ahead`]).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub updated: u64,
    pub failed: u64,
    /// Order-independent checksum of what was read (hex of a sum of the
    /// items' SHA-256 prefixes), comparable between runs and sources.
    pub checksum: String,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// One item that could not be imported: what and why (an error kind and
/// status, never the engine's message, which can quote personal data).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub item: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    /// The source: `<endpoint>#<project>`.
    pub source: String,
    /// The Zarpa project it goes into (`<endpoint>#<project>`); empty in the
    /// state of an older CLI.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target: String,
    /// Phases finished (`schema`, `users`, `teams`, `data`, `files`, `code`).
    pub done: BTreeSet<String>,
    /// Collections copied ahead of the rest (`--collections`): when their
    /// last copy began. The next run copies again what the source wrote since.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ahead: BTreeMap<String, String>,
    /// Last id imported per paged list.
    pub cursors: BTreeMap<String, String>,
    pub counts: BTreeMap<String, Count>,
    pub failures: Vec<Failure>,
    /// What the person must do by hand (policies and rules to express as
    /// permissions, mapped ids): not failures.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checklist: Vec<String>,
}

impl State {
    pub fn load(dir: &Path) -> anyhow::Result<Option<State>> {
        let path = dir.join(crate::envfile::ZARPA_DIR).join(FILE);
        match std::fs::read_to_string(&path) {
            Ok(t) => Ok(Some(
                serde_json::from_str(&t)
                    .map_err(|_| anyhow::anyhow!("{} is not an import state zarpa wrote", path.display()))?,
            )),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self, dir: &Path) -> anyhow::Result<()> {
        let mut text = serde_json::to_string_pretty(self)?;
        text.push('\n');
        crate::envfile::write_zarpa_file(dir, FILE, text.as_bytes(), 0o600)
    }

    /// Binds the state to the project it goes into. An import that already
    /// copied something into another project is refused: what is marked as
    /// done there would be skipped here.
    pub fn bind_target(&mut self, target: &str) -> Result<(), String> {
        let started = !self.counts.is_empty() || !self.done.is_empty();
        if started && !self.target.is_empty() && self.target != target {
            return Err(self.target.clone());
        }
        self.target = target.to_string();
        Ok(())
    }

    pub fn count(&mut self, key: &str) -> &mut Count {
        self.counts.entry(key.to_string()).or_default()
    }

    /// Drops the failures of items about to be tried again.
    pub fn retry(&mut self, item_prefix: &str) {
        self.failures.retain(|f| !f.item.starts_with(item_prefix));
    }

    /// [`Self::fail`] for what a person must see: it goes first, so neither
    /// the cap nor the report's length can hide it.
    pub fn fail_first(&mut self, item: impl Into<String>, reason: impl Into<String>) {
        self.failures.insert(0, Failure { item: item.into(), reason: reason.into() });
    }

    pub fn fail(&mut self, item: impl Into<String>, reason: impl Into<String>) {
        if self.failures.len() < MAX_FAILURES {
            self.failures.push(Failure { item: item.into(), reason: reason.into() });
        }
    }
}

/// Adds one item to a running order-independent checksum.
pub fn add_checksum(count: &mut Count, item: &[u8]) {
    use sha2::{Digest, Sha256};
    let h = Sha256::digest(item);
    let part = u64::from_be_bytes(h[..8].try_into().expect("8 bytes"));
    let cur = u64::from_str_radix(&count.checksum, 16).unwrap_or(0);
    count.checksum = format!("{:016x}", cur.wrapping_add(part));
}
