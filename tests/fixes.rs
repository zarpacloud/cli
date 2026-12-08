//! Config fixes: patch planning on before/after fixtures, and the guards of
//! `apply` (changed files, dirty files, paths outside the folder, links).
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use zarpa_cli::detect::{self, DetectOpts};
use zarpa_cli::fixes::{self, AllowDirty, Edit, Patch};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// A copy of a detection fixture in a temp folder (fixes write).
fn copy_case(case: &str) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    copy_dir(&root().join("detect").join(case), tmp.path());
    tmp
}

fn copy_dir(from: &Path, to: &Path) {
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let dest = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            std::fs::create_dir_all(&dest).unwrap();
            copy_dir(&e.path(), &dest);
        } else {
            std::fs::copy(e.path(), dest).unwrap();
        }
    }
}

fn plan_dir(dir: &Path) -> Vec<Patch> {
    fixes::plan(&detect::detect(dir, DetectOpts::default()).unwrap(), dir)
}

fn content(e: Edit) -> String {
    match e {
        Edit::Content(c) => c,
        Edit::Noop => panic!("noop"),
        Edit::Manual(m) => panic!("manual: {m}"),
    }
}

fn read(dir: &Path, f: &str) -> String {
    std::fs::read_to_string(dir.join(f)).unwrap()
}

#[test]
fn next_standalone_inserted_in_each_known_shape() {
    let dir = root().join("fixes/next");
    let mut n = 0;
    for shape in
        ["const.before.ts", "export-default.before.mjs", "module-exports.before.js", "define-config.before.mjs"]
    {
        let before = std::fs::read_to_string(dir.join(shape)).unwrap();
        let want = std::fs::read_to_string(dir.join(shape.replace(".before.", ".after."))).unwrap();
        let got = content(fixes::next::set_output(Some(&before), shape, "standalone"));
        assert_eq!(got, want, "{shape}");
        assert!(fixes::balanced(&got), "{shape}");
        n += 1;
    }
    assert_eq!(n, 4);
    // No config at all: a new next.config.mjs.
    let new = content(fixes::next::set_output(None, "next.config.mjs", "export"));
    assert!(new.contains("output: 'export'") && fixes::balanced(&new));
    // The diff a person reads before consenting.
    let tmp = copy_case("next16-none-ts");
    let patches = plan_dir(tmp.path());
    let standalone = patches.iter().find(|p| p.fix == "next_standalone").unwrap();
    assert!(
        standalone.unified_diff.contains("--- a/next.config.ts\n+++ b/next.config.ts\n"),
        "{}",
        standalone.unified_diff
    );
    assert!(standalone.unified_diff.contains("+  output: 'standalone',\n"), "{}", standalone.unified_diff);
    assert!(patches.iter().any(|p| p.fix == "next_export" && p.alternative));
}

#[test]
fn already_set_is_noop() {
    assert!(matches!(
        fixes::next::set_output(Some("export default { output: 'standalone' };\n"), "f", "standalone"),
        Edit::Noop
    ));
    assert!(matches!(
        fixes::next::images_unoptimized(
            Some("export default { output: 'export', images: { unoptimized: true } };"),
            "f"
        ),
        Edit::Noop
    ));
    assert!(matches!(fixes::node_port::env_port(Some("app.listen(process.env.PORT || 3000)"), "f"), Edit::Noop));
    for case in ["next15-standalone-mjs", "sveltekit-node-env", "astro-node", "fastify-main-env-port", "cra"] {
        let tmp = copy_case(case);
        assert!(plan_dir(tmp.path()).is_empty(), "{case}");
    }
}

#[test]
fn unknown_shape_gives_manual_edit_not_patch() {
    let src = std::fs::read_to_string(root().join("fixes/next/unknown.before.mjs")).unwrap();
    match fixes::next::set_output(Some(&src), "next.config.mjs", "standalone") {
        Edit::Manual(m) => assert!(m.contains("output: 'standalone'") && m.contains("next.config.mjs"), "{m}"),
        _ => panic!("expected a manual edit"),
    }
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("package.json"), r#"{"dependencies": {"next": "15.0.0"}}"#).unwrap();
    std::fs::write(tmp.path().join("next.config.mjs"), &src).unwrap();
    let patches = plan_dir(tmp.path());
    let p = patches.iter().find(|p| p.fix == "next_standalone").unwrap();
    assert!(p.manual.is_some() && p.unified_diff.is_empty() && p.after.is_none());
    // apply writes nothing for manual edits.
    assert!(fixes::apply(tmp.path(), &patches, AllowDirty::No).unwrap().is_empty());
    assert_eq!(read(tmp.path(), "next.config.mjs"), src);
    // A different output already set: told, never overwritten.
    assert!(matches!(
        fixes::next::set_output(Some("export default { output: 'export' }"), "f", "standalone"),
        Edit::Manual(_)
    ));
}

#[test]
fn sveltekit_adapter_swap_updates_import_and_package_json() {
    let tmp = copy_case("sveltekit-auto");
    let before_pkg = read(tmp.path(), "package.json");
    let patches = plan_dir(tmp.path());
    let files: Vec<&str> = patches.iter().map(|p| p.file.as_str()).collect();
    assert_eq!(files, ["svelte.config.js", "package.json"]);
    fixes::apply(tmp.path(), &patches, AllowDirty::No).unwrap();
    let cfg = read(tmp.path(), "svelte.config.js");
    assert!(cfg.contains("import adapter from '@sveltejs/adapter-node';") && !cfg.contains("adapter-auto"), "{cfg}");
    let pkg = read(tmp.path(), "package.json");
    let v: Value = serde_json::from_str(&pkg).unwrap();
    assert_eq!(v["devDependencies"]["@sveltejs/adapter-node"], "^5.2.0");
    assert!(v["devDependencies"].get("@sveltejs/adapter-auto").is_none());
    // Same lines, same order: only the adapter line changed.
    assert_eq!(pkg.lines().count(), before_pkg.lines().count());
    let d = detect::detect(tmp.path(), DetectOpts::default()).unwrap();
    assert!(d.fixes.is_empty(), "{:?}", d.fixes);
}

#[test]
fn astro_adapter_swap() {
    let tmp = copy_case("astro-vercel");
    let patches = plan_dir(tmp.path());
    fixes::apply(tmp.path(), &patches, AllowDirty::No).unwrap();
    let cfg = read(tmp.path(), "astro.config.mjs");
    assert!(cfg.contains("import node from '@astrojs/node'"), "{cfg}");
    assert!(cfg.contains("adapter: node({ mode: 'standalone' })"), "{cfg}");
    assert!(!cfg.contains("vercel"), "{cfg}");
    let v: Value = serde_json::from_str(&read(tmp.path(), "package.json")).unwrap();
    assert_eq!(v["dependencies"]["@astrojs/node"], "^9.0.0");
    assert!(v["dependencies"].get("@astrojs/vercel").is_none());
    assert!(detect::detect(tmp.path(), DetectOpts::default()).unwrap().fixes.is_empty());
    // @astrojs/node in middleware mode: only the mode changes.
    let src = "import node from '@astrojs/node';\nexport default { output: 'server', adapter: node({ mode: 'middleware' }) };\n";
    let out = fixes::astro::adapter_node("astro.config.mjs", Some(src), None);
    assert!(content(out.into_iter().next().unwrap().1).contains("mode: 'standalone'"));
}

#[test]
fn port_literal_replaced_with_env_fallback() {
    let tmp = copy_case("express-port-literal");
    let patches = plan_dir(tmp.path());
    assert_eq!(patches.len(), 1);
    fixes::apply(tmp.path(), &patches, AllowDirty::No).unwrap();
    assert!(read(tmp.path(), "server.js").contains("app.listen(process.env.PORT ?? 3000, () =>"));
    let out = content(fixes::node_port::env_port(Some("await app.listen({ port: 8080, host: '0.0.0.0' });"), "a.js"));
    assert_eq!(out, "await app.listen({ port: Number(process.env.PORT ?? 8080), host: '0.0.0.0' });");
    assert!(detect::detect(tmp.path(), DetectOpts::default()).unwrap().fixes.is_empty());
}

#[test]
fn apply_refuses_changed_file_since_plan() {
    let tmp = copy_case("next16-none-ts");
    let patches: Vec<Patch> = plan_dir(tmp.path()).into_iter().filter(|p| !p.alternative).collect();
    std::fs::write(tmp.path().join("next.config.ts"), "export default { reactStrictMode: false };\n").unwrap();
    let e = fixes::apply(tmp.path(), &patches, AllowDirty::No).unwrap_err();
    assert!(e.to_string().contains("changed since"), "{e}");
    assert_eq!(read(tmp.path(), "next.config.ts"), "export default { reactStrictMode: false };\n");
    // The recommended and the alternative fix together are refused.
    let both = plan_dir(tmp.path());
    assert!(fixes::apply(tmp.path(), &both, AllowDirty::No).unwrap_err().to_string().contains("two fixes"));
}

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com", "-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(ok.status.success(), "{}", String::from_utf8_lossy(&ok.stderr));
}

#[test]
fn apply_refuses_dirty_file_without_allow_dirty() {
    let tmp = copy_case("express-port-literal");
    git(tmp.path(), &["init", "-q"]);
    git(tmp.path(), &["add", "-A"]);
    git(tmp.path(), &["commit", "-q", "-m", "base"]);
    let clean = plan_dir(tmp.path());
    // A person's uncommitted edit in the file the fix touches.
    let edited = read(tmp.path(), "server.js") + "// my work in progress\n";
    std::fs::write(tmp.path().join("server.js"), &edited).unwrap();
    let patches = plan_dir(tmp.path());
    assert_ne!(clean[0].before_sha256, patches[0].before_sha256);
    let e = fixes::apply(tmp.path(), &patches, AllowDirty::No).unwrap_err();
    assert!(e.to_string().contains("--allow-dirty"), "{e}");
    assert_eq!(read(tmp.path(), "server.js"), edited);
    fixes::apply(tmp.path(), &patches, AllowDirty::Yes).unwrap();
    let after = read(tmp.path(), "server.js");
    assert!(after.contains("process.env.PORT") && after.contains("my work in progress"));
}

#[test]
#[cfg(unix)]
fn apply_never_writes_outside_dir_or_through_symlink() {
    let tmp = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let mk = |file: &str| Patch {
        fix: "x".into(),
        alternative: false,
        file: file.into(),
        before_sha256: None,
        unified_diff: String::new(),
        manual: None,
        after: Some("pwned\n".into()),
    };
    for bad in ["../escape.js", "/etc/zarpa-test", "node_modules/next/index.js", "a/../../b.js"] {
        assert!(fixes::apply(tmp.path(), &[mk(bad)], AllowDirty::Yes).is_err(), "{bad}");
    }
    // A linked file or folder is never written through.
    std::fs::write(outside.path().join("victim.js"), "safe\n").unwrap();
    std::os::unix::fs::symlink(outside.path().join("victim.js"), tmp.path().join("next.config.js")).unwrap();
    std::os::unix::fs::symlink(outside.path(), tmp.path().join("linked")).unwrap();
    let mut through = mk("next.config.js");
    through.before_sha256 = Some(fixes::sha256_hex(b"safe\n"));
    assert!(fixes::apply(tmp.path(), &[through], AllowDirty::Yes).is_err());
    assert!(fixes::apply(tmp.path(), &[mk("linked/new.js")], AllowDirty::Yes).is_err());
    assert_eq!(std::fs::read_to_string(outside.path().join("victim.js")).unwrap(), "safe\n");
    assert!(!outside.path().join("new.js").exists());
    // Detection's plan never proposes a linked config either.
    std::fs::write(tmp.path().join("package.json"), r#"{"dependencies": {"next": "15.0.0"}}"#).unwrap();
    for p in plan_dir(tmp.path()) {
        assert!(fixes::apply(tmp.path(), &[p], AllowDirty::Yes).is_err());
    }
    assert_eq!(std::fs::read_to_string(outside.path().join("victim.js")).unwrap(), "safe\n");
}

#[test]
fn patched_configs_still_parse() {
    let mut patched = 0;
    for e in std::fs::read_dir(root().join("detect")).unwrap() {
        let e = e.unwrap();
        if !e.file_type().unwrap().is_dir() {
            continue;
        }
        let tmp = tempfile::tempdir().unwrap();
        copy_dir(&e.path(), tmp.path());
        for p in plan_dir(tmp.path()) {
            let Some(after) = &p.after else { continue };
            assert!(fixes::balanced(after), "{:?} {}:\n{after}", e.file_name(), p.file);
            if p.file.ends_with(".json") {
                serde_json::from_str::<Value>(after).unwrap();
            }
            patched += 1;
        }
    }
    assert!(patched >= 8, "{patched}");
    assert!(!fixes::balanced("export default { output: 'standalone' "));
    assert!(!fixes::balanced("const a = 'unterminated;\n"));
    assert!(fixes::balanced("const u = `a ${b} c`; // {\n/* ( */ x()"));
}
