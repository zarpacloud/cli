//! Git as the CLI uses it: status checks, the GitHub repository, branch
//! and folder a folder sits in (`zarpa github connect`), and a first
//! repository for a folder that has none (`zarpa link`, `zarpa init`).
//! The first commit is made with the person's own configured identity (`user.name`,
//! `user.email`) and a plain message: never another author, never an
//! attribution line. Every call runs `git` without a shell, with
//! `-C <dir>` and no stdin.
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

mod ignore;

/// Message of the first commit.
pub const FIRST_COMMIT_MESSAGE: &str = "Initial commit";

/// Lines a first commit's `.gitignore` always holds: zarpa's state, local
/// secrets, credentials and dependencies (the names `crate::pack` never
/// uploads either).
pub const SECRET_IGNORED: [&str; 18] = [
    ".zarpa/",
    ".env",
    ".env.*",
    "!.env.example",
    "node_modules/",
    ".npmrc",
    ".pypirc",
    ".netrc",
    ".git-credentials",
    "*.pem",
    "*.key",
    "*.p12",
    "*.pfx",
    "id_rsa*",
    "id_ed25519*",
    ".aws/",
    ".ssh/",
    ".docker/config.json",
];

/// Largest staged file the first commit scans for keys.
const SCAN_MAX_BYTES: u64 = 2 * 1024 * 1024;

/// How git is run. The default is the person's own git configuration;
/// tests point `global_config` at a file of their own.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Git {
    /// Skip every git step (callers that must not touch git).
    pub off: bool,
    /// `GIT_CONFIG_GLOBAL` (and no system config) for every call.
    pub global_config: Option<PathBuf>,
}

/// What [`Git::init_and_commit`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitOutcome {
    /// A new repository with a first commit (its hash).
    Committed(String),
    /// A new repository without a commit: no `user.name`/`user.email`.
    NoIdentity,
    /// No `git` on this machine.
    GitMissing,
    /// The folder is already in a repository; nothing was touched.
    AlreadyRepo,
    /// Git is off for this run.
    Skipped,
    /// The commit failed (a hook, signing); the repository exists.
    CommitFailed(String),
}

impl Git {
    /// Git with this machine's configuration.
    pub fn system() -> Git {
        Git::default()
    }

    fn cmd(&self, dir: &Path) -> Command {
        let mut c = Command::new("git");
        c.arg("-C").arg(dir).stdin(Stdio::null());
        if let Some(cfg) = &self.global_config {
            c.env("GIT_CONFIG_GLOBAL", cfg).env("GIT_CONFIG_NOSYSTEM", "1");
        }
        c
    }

    fn out(&self, dir: &Path, args: &[&str]) -> Option<String> {
        let o = self.cmd(dir).args(args).stderr(Stdio::null()).output().ok()?;
        o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
    }

    /// Whether `git` runs at all.
    pub fn available(&self) -> bool {
        Command::new("git").arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok()
    }

    /// Whether `dir` is inside a git work tree.
    pub fn has_repo(&self, dir: &Path) -> bool {
        self.out(dir, &["rev-parse", "--is-inside-work-tree"]).is_some_and(|s| s == "true")
    }

    /// Whether `file` (relative to `dir`) has uncommitted changes. Outside a
    /// repository, or without git, nothing is dirty.
    pub fn is_dirty(&self, dir: &Path, file: &str) -> bool {
        self.has_repo(dir) && self.out(dir, &["status", "--porcelain", "--", file]).is_some_and(|s| !s.is_empty())
    }

    /// The configured identity, when both name and email are set.
    pub fn identity(&self, dir: &Path) -> Option<(String, String)> {
        let name = self.out(dir, &["config", "user.name"]).filter(|s| !s.is_empty())?;
        let email = self.out(dir, &["config", "user.email"]).filter(|s| !s.is_empty())?;
        Some((name, email))
    }

    /// A first repository in `dir` with everything not ignored committed as
    /// the person. A folder already in a repository is left alone.
    pub fn init_and_commit(&self, dir: &Path, message: &str) -> GitOutcome {
        if self.off {
            return GitOutcome::Skipped;
        }
        if !self.available() {
            return GitOutcome::GitMissing;
        }
        if self.has_repo(dir) {
            return GitOutcome::AlreadyRepo;
        }
        if self.out(dir, &["init", "-q"]).is_none() {
            return GitOutcome::CommitFailed("git init failed".into());
        }
        // Secrets and dependencies are ignored before anything is added.
        if let Err(e) = crate::envfile::ensure_gitignore(
            dir,
            &SECRET_IGNORED,
            "# Secrets, zarpa state and dependencies: never commit them.",
        ) {
            return GitOutcome::CommitFailed(format!("{e:#}"));
        }
        if self.identity(dir).is_none() {
            return GitOutcome::NoIdentity;
        }
        if self.out(dir, &["add", "-A"]).is_none() {
            return GitOutcome::CommitFailed("git add failed".into());
        }
        // A file that still looks like a secret (by name, or a key inside)
        // stops the commit: everything is unstaged and named.
        let suspects = self.staged_secrets(dir);
        if !suspects.is_empty() {
            let _ = self.out(dir, &["rm", "-r", "-q", "--cached", "--", "."]);
            let shown: Vec<String> = suspects.iter().take(5).map(|s| crate::term::line(s)).collect();
            return GitOutcome::CommitFailed(format!(
                "files that look like secrets would be committed ({}); nothing was committed: move them out or add \
                 them to .gitignore, then commit",
                shown.join(", ")
            ));
        }
        let commit = self.cmd(dir).args(["commit", "-q", "-m", message]).stdout(Stdio::null()).output();
        match commit {
            Ok(o) if o.status.success() => {
                GitOutcome::Committed(self.out(dir, &["rev-parse", "HEAD"]).unwrap_or_default())
            }
            Ok(o) => GitOutcome::CommitFailed(String::from_utf8_lossy(&o.stderr).trim().chars().take(300).collect()),
            Err(e) => GitOutcome::CommitFailed(e.to_string()),
        }
    }
}

impl Git {
    /// Staged files that look like secrets: secret names, or a key inside.
    fn staged_secrets(&self, dir: &Path) -> Vec<String> {
        let Some(list) = self.out(dir, &["diff", "--cached", "--name-only", "-z"]) else { return Vec::new() };
        let mut out = Vec::new();
        for path in list.split('\0').filter(|p| !p.is_empty()) {
            // Example files document names, not values (their contents are scanned).
            let name = path.rsplit('/').next().unwrap_or(path);
            let example = matches!(name, ".env.example" | ".env.sample" | ".env.template");
            let secret_name = !example && crate::pack::secret_file(path, false);
            if secret_name || path.split('/').any(|c| crate::pack::secret_file(c, true)) {
                out.push(path.to_string());
                continue;
            }
            let full = dir.join(path);
            let small = std::fs::symlink_metadata(&full).is_ok_and(|m| m.is_file() && m.len() <= SCAN_MAX_BYTES);
            if small
                && let Ok(bytes) = std::fs::read(&full)
                && !crate::pack::hits_in(path, &bytes).is_empty()
            {
                out.push(path.to_string());
            }
        }
        out
    }
}

impl Git {
    /// The `owner/name` of the `origin` remote when it is on GitHub. The
    /// remote's URL is read and parsed here, never returned or printed: it
    /// may carry credentials (`https://user:token@github.com/...`).
    pub fn remote_repo(&self, dir: &Path) -> Option<String> {
        github_repo_of(&self.out(dir, &["remote", "get-url", "origin"])?)
    }

    /// The branch checked out in `dir`; `None` with a detached HEAD or
    /// outside a repository.
    pub fn current_branch(&self, dir: &Path) -> Option<String> {
        self.out(dir, &["symbolic-ref", "--quiet", "--short", "HEAD"]).filter(|b| !b.is_empty())
    }

    /// `dir` relative to the root of its repository (`apps/web`), `""` at
    /// the root; `None` outside a repository.
    pub fn path_in_repo(&self, dir: &Path) -> Option<String> {
        let prefix = self.out(dir, &["rev-parse", "--show-prefix"])?;
        Some(prefix.trim_end_matches('/').to_string())
    }
}

/// `owner/name` of a GitHub remote URL: `git@github.com:o/n(.git)`,
/// `https://github.com/o/n(.git)`, `ssh://git@github.com[:port]/o/n` (and
/// `git://`). Any other host, or a path that is not exactly owner and
/// name, is `None`. Credentials in the URL are dropped with the rest.
pub fn github_repo_of(remote: &str) -> Option<String> {
    let remote = remote.trim();
    let path = if remote.contains("://") {
        let u = url::Url::parse(remote).ok()?;
        if !matches!(u.scheme(), "https" | "http" | "ssh" | "git" | "git+ssh") {
            return None;
        }
        if !is_github_host(u.host_str()?) {
            return None;
        }
        u.path().to_string()
    } else {
        // scp-like `[user@]host:path`.
        let (head, path) = remote.split_once(':')?;
        let host = head.rsplit('@').next()?;
        if !is_github_host(host) {
            return None;
        }
        path.to_string()
    };
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let parts: Vec<&str> = path.split('/').collect();
    let [owner, name] = parts.as_slice() else { return None };
    let ok = |p: &str| {
        !p.is_empty()
            && p != "."
            && p != ".."
            && p.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    (ok(owner) && ok(name)).then(|| format!("{owner}/{name}"))
}

fn is_github_host(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    h == "github.com" || h == "www.github.com"
}

/// [`Git::remote_repo`] with this machine's configuration.
pub fn remote_repo(dir: &Path) -> Option<String> {
    Git::system().remote_repo(dir)
}

/// [`Git::current_branch`] with this machine's configuration.
pub fn current_branch(dir: &Path) -> Option<String> {
    Git::system().current_branch(dir)
}

/// [`Git::path_in_repo`] with this machine's configuration.
pub fn path_in_repo(dir: &Path) -> Option<String> {
    Git::system().path_in_repo(dir)
}

/// [`Git::is_dirty`] with this machine's configuration.
pub fn is_dirty(dir: &Path, file: &str) -> bool {
    Git::system().is_dirty(dir, file)
}

/// [`Git::has_repo`] with this machine's configuration.
pub fn has_repo(dir: &Path) -> bool {
    Git::system().has_repo(dir)
}

/// One line for a person about what the git step did.
pub fn describe(o: &GitOutcome) -> Option<String> {
    Some(match o {
        GitOutcome::Committed(h) => {
            format!("git: new repository, first commit {}", h.chars().take(12).collect::<String>())
        }
        GitOutcome::NoIdentity => {
            "git: new repository, nothing committed yet: set git config user.name and user.email, \
                                   then commit"
                .into()
        }
        GitOutcome::GitMissing => "git: not installed, so no repository was created".into(),
        GitOutcome::CommitFailed(e) => {
            format!("git: the first commit failed ({}); commit by hand", crate::term::line(e))
        }
        GitOutcome::AlreadyRepo | GitOutcome::Skipped => return None,
    })
}
