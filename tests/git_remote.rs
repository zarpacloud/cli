//! The GitHub repository, branch and folder `zarpa github connect` reads
//! from git: real repositories in temporary folders, git's own commands.
use std::path::Path;
use std::process::Command;
use zarpa_cli::git::{current_branch, github_repo_of, path_in_repo, remote_repo};

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok, "git {args:?} failed");
}

/// A new repository on branch `main` with `origin` at `remote`.
fn repo(remote: &str) -> tempfile::TempDir {
    let t = tempfile::tempdir().unwrap();
    git(t.path(), &["init", "-q", "-b", "main"]);
    git(t.path(), &["remote", "add", "origin", remote]);
    t
}

#[test]
fn parses_ssh_https_and_ssh_url_remotes() {
    for (raw, want) in [
        ("git@github.com:acme/web.git", "acme/web"),
        ("git@github.com:acme/web", "acme/web"),
        ("https://github.com/acme/web", "acme/web"),
        ("https://github.com/acme/web.git", "acme/web"),
        ("https://github.com/acme/web/", "acme/web"),
        ("https://www.github.com/acme/web.git", "acme/web"),
        ("ssh://git@github.com/acme/web", "acme/web"),
        ("ssh://git@github.com:22/acme/web.git", "acme/web"),
        ("HTTPS://GitHub.com/Acme/Web.git", "Acme/Web"),
        ("git://github.com/acme/web.git", "acme/web"),
    ] {
        assert_eq!(github_repo_of(raw).as_deref(), Some(want), "{raw}");
    }
    // Through git itself, each remote form.
    for raw in ["git@github.com:acme/web.git", "https://github.com/acme/web", "ssh://git@github.com/acme/web"] {
        let t = repo(raw);
        assert_eq!(remote_repo(t.path()).as_deref(), Some("acme/web"), "{raw}");
    }
}

#[test]
fn non_github_remote_is_none() {
    for raw in [
        "git@gitlab.com:acme/web.git",
        "https://gitlab.com/acme/web",
        "https://github.com.evil.example/acme/web",
        "https://evil.example/github.com/acme/web",
        "git@evil.example:github.com/acme/web",
        "https://github.com/acme",
        "https://github.com/acme/web/tree/main",
        "https://github.com/../web",
        "/srv/git/web.git",
        "",
    ] {
        assert_eq!(github_repo_of(raw), None, "{raw}");
    }
    let t = repo("https://gitlab.com/acme/web.git");
    assert_eq!(remote_repo(t.path()), None);
    // No repository at all, and a repository without origin.
    let bare = tempfile::tempdir().unwrap();
    assert_eq!(remote_repo(bare.path()), None);
    assert_eq!(current_branch(bare.path()), None);
    assert_eq!(path_in_repo(bare.path()), None);
    git(bare.path(), &["init", "-q", "-b", "main"]);
    assert_eq!(remote_repo(bare.path()), None);
}

#[test]
fn remote_with_embedded_credentials_is_parsed_and_never_printed() {
    let secret = "ghp_s3cr3tTOKENvalue";
    let raw = format!("https://bot:{secret}@github.com/acme/web.git");
    assert_eq!(github_repo_of(&raw).as_deref(), Some("acme/web"));
    let t = repo(&raw);
    let found = remote_repo(t.path()).unwrap();
    assert_eq!(found, "acme/web");
    assert!(!found.contains(secret));
    // The binary reading it says nothing of the remote either: a folder
    // with no project stops before any request, and its output never
    // carries the token.
    let out = Command::new(env!("CARGO_BIN_EXE_zarpa"))
        .args(["github", "connect", "--project", "p", "--dir"])
        .arg(t.path())
        .env("ZARPA_TOKEN", format!("zat_{}", "a1".repeat(24)))
        .env("ZARPA_ENDPOINT", "http://127.0.0.1:9")
        .env("XDG_CONFIG_HOME", t.path().join(".cfg"))
        .output()
        .unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(!text.contains(secret), "{text}");
    assert!(!text.contains("bot:"), "{text}");
}

#[test]
fn path_in_repo_of_a_subfolder() {
    let t = repo("git@github.com:acme/mono.git");
    let sub = t.path().join("apps").join("web");
    std::fs::create_dir_all(&sub).unwrap();
    assert_eq!(path_in_repo(t.path()).as_deref(), Some(""));
    assert_eq!(path_in_repo(&sub).as_deref(), Some("apps/web"));
    assert_eq!(current_branch(&sub).as_deref(), Some("main"));
    git(t.path(), &["checkout", "-q", "-b", "feat/login"]);
    assert_eq!(current_branch(&sub).as_deref(), Some("feat/login"));
    // A detached HEAD has no branch to name.
    git(t.path(), &["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-q", "--allow-empty", "-m", "x"]);
    git(t.path(), &["checkout", "-q", "--detach"]);
    assert_eq!(current_branch(&sub), None);
}
