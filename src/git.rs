//! Git as the CLI uses it: read-only status checks here; `zarpa link` and
//! `zarpa init` also create a repository with the person's own identity.
//! Every call runs `git` without a shell and with `-C <dir>`.
use std::path::Path;
use std::process::{Command, Stdio};

fn git(dir: &Path) -> Command {
    let mut c = Command::new("git");
    c.arg("-C").arg(dir).stdin(Stdio::null());
    c
}

/// Whether `dir` is inside a git work tree.
pub fn has_repo(dir: &Path) -> bool {
    git(dir)
        .args(["rev-parse", "--is-inside-work-tree"])
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|o| o.status.success() && o.stdout.starts_with(b"true"))
}

/// Whether `file` (relative to `dir`) has uncommitted changes. Outside a
/// repository, or without git, nothing is dirty.
pub fn is_dirty(dir: &Path, file: &str) -> bool {
    if !has_repo(dir) {
        return false;
    }
    git(dir)
        .args(["status", "--porcelain", "--", file])
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|o| o.status.success() && !o.stdout.trim_ascii().is_empty())
}
