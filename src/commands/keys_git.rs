//! Keeping a file that holds a key out of git (`zarpa keys create`): in a
//! repository, the file is added to the `.gitignore` of its folder when
//! git does not ignore it yet (once: a line already there is not added
//! again), and a file git already tracks is warned about loudly, since its
//! old content may be in a commit.
use super::{Failure, runtime};
use crate::git::Git;
use crate::term;
use std::io::Write;
use std::path::Path;

/// What git knows about the env file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GitState {
    /// `None` outside a repository.
    pub ignored: Option<bool>,
    pub tracked: bool,
}

/// Git-ignores `file` in `folder` when needed; warnings go to `err`.
pub(crate) fn protect(git: &Git, folder: &Path, file: &str, err: &mut dyn Write) -> Result<GitState, Failure> {
    let io = |e: std::io::Error| runtime(e);
    let mut ignored = git.is_ignored(folder, file);
    if ignored == Some(false) {
        crate::envfile::ensure_gitignore(folder, &[file], "# Files with keys: never commit them.")
            .map_err(|e| runtime(format!("{e:#}")))?;
        ignored = git.is_ignored(folder, file);
        if ignored == Some(true) {
            writeln!(err, "{} added to {}", term::line(file), folder.join(".gitignore").display()).map_err(io)?;
        } else {
            writeln!(
                err,
                "WARNING: git still does not ignore {} (a rule in .gitignore undoes it): never commit it",
                term::line(file)
            )
            .map_err(io)?;
        }
    }
    let tracked = git.is_tracked(folder, file);
    if tracked {
        writeln!(
            err,
            "WARNING: {} is tracked by git, so the key may end up in a commit. Run git rm --cached {} and commit, \
             and if an earlier commit holds a key, revoke that key in the console",
            term::line(file),
            term::shell_quote(file)
        )
        .map_err(io)?;
    }
    Ok(GitState { ignored, tracked })
}
