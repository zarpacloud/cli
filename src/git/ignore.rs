//! Whether git ignores or tracks a file, for files that hold secrets
//! (`zarpa keys create --env-file`). Paths go to git after `--`, never as
//! options, and no shell is involved.
use super::Git;
use std::path::Path;
use std::process::Stdio;

impl Git {
    /// `git check-ignore`: `Some(true)` when `file` (relative to `dir`) is
    /// ignored, `Some(false)` when it is not, `None` outside a repository
    /// or without git (or with git off).
    pub fn is_ignored(&self, dir: &Path, file: &str) -> Option<bool> {
        if self.off || !self.has_repo(dir) {
            return None;
        }
        let status = self
            .cmd(dir)
            .args(["check-ignore", "-q", "--no-index", "--", file])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .ok()?;
        match status.code() {
            Some(0) => Some(true),
            Some(1) => Some(false),
            _ => None,
        }
    }

    /// `git ls-files --error-unmatch`: whether `file` (relative to `dir`)
    /// is tracked, so its content may already be in a commit.
    pub fn is_tracked(&self, dir: &Path, file: &str) -> bool {
        !self.off && self.has_repo(dir) && self.out(dir, &["ls-files", "--error-unmatch", "--", file]).is_some()
    }
}
