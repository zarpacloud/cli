//! Template sources, copies, `.env.local` and the local key scan.
use httpmock::prelude::*;
use std::path::{Path, PathBuf};
use zarpa_cli::commands::doctor::{key_findings, sort};
use zarpa_cli::envfile::{EnvEntry, read_env_local, write_env_local};
use zarpa_cli::localscan::{LocalFinding, scan_for_keys};
use zarpa_cli::source::{DEFAULT_SOURCE, Source, copy_template, extract_tar_gz, template_name_ok};

fn key(prefix: &str) -> String {
    // 48 varied characters: a placeholder like zk_xxxx… is not a key.
    format!("{prefix}_{}", "k3x9m2p7q4w8e1r5t6y0u3i8o2a7s4d9f1g6h0j5l8z2c7v4")
}

/// A `.tar.gz` with `entries` (path, body) written byte for byte: the
/// paths are put in the header raw, so `..` and absolute paths survive.
fn tar_gz(entries: &[(&str, &[u8])], links: &[(&str, &str)]) -> Vec<u8> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut b = tar::Builder::new(gz);
    for (path, body) in entries {
        let mut h = tar::Header::new_old();
        raw_name(&mut h, path);
        h.set_size(body.len() as u64);
        h.set_mode(0o644);
        h.set_entry_type(tar::EntryType::Regular);
        h.set_cksum();
        b.append(&h, *body).unwrap();
    }
    for (path, target) in links {
        let mut h = tar::Header::new_old();
        raw_name(&mut h, path);
        h.set_size(0);
        h.set_entry_type(tar::EntryType::Symlink);
        h.set_link_name(target).unwrap();
        h.set_cksum();
        b.append(&h, &[][..]).unwrap();
    }
    b.into_inner().unwrap().finish().unwrap()
}

fn raw_name(h: &mut tar::Header, path: &str) {
    let name = &mut h.as_old_mut().name;
    name.fill(0);
    name[..path.len()].copy_from_slice(path.as_bytes());
}

fn write(path: &Path, body: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}

fn files(dir: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(root, &p, out);
            } else {
                out.push(p.strip_prefix(root).unwrap().display().to_string());
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

// ---- names and sources -----------------------------------------------------

#[test]
fn template_name_rejects_traversal() {
    for n in ["../x", "a/b", "A", "-a", "..", "ab", "a-", "a_b", "a.b", &"a".repeat(41)] {
        assert!(!template_name_ok(n), "{n}");
    }
    for n in ["acortador", "abc", "a1-b2", &"a".repeat(40)] {
        assert!(template_name_ok(n), "{n}");
    }
}

#[test]
fn source_resolution_order() {
    assert_eq!(Source::resolve_with(Some("./t"), Some("https://x.example/t.tgz")), Source::Dir(PathBuf::from("./t")));
    assert_eq!(
        Source::resolve_with(None, Some("https://x.example/t.tgz")),
        Source::Tarball("https://x.example/t.tgz".into())
    );
    assert_eq!(Source::resolve_with(None, None), Source::Tarball(DEFAULT_SOURCE.into()));
    assert_eq!(Source::resolve_with(Some(" "), None), Source::Tarball(DEFAULT_SOURCE.into()));
}

// ---- archives --------------------------------------------------------------

#[test]
fn tarball_entries_outside_root_are_refused() {
    let base = tempfile::tempdir().unwrap();
    let dest = base.path().join("dest");
    for bad in ["../evil", "a/../../evil", "/tmp/zarpa-evil-abs"] {
        std::fs::create_dir_all(&dest).unwrap();
        let data = tar_gz(&[("ok.txt", b"ok"), (bad, b"pwned")], &[]);
        let err = extract_tar_gz(&data[..], &dest).unwrap_err().to_string();
        assert!(err.contains("unsafe path in template archive") && err.contains(bad), "{err}");
        assert!(!base.path().join("evil").exists());
        std::fs::remove_dir_all(&dest).unwrap();
    }
    assert!(!Path::new("/tmp/zarpa-evil-abs").exists());
}

#[test]
fn tarball_links_are_refused() {
    let dest = tempfile::tempdir().unwrap();
    let data = tar_gz(&[], &[("templates/x/secrets", "/home")]);
    let err = extract_tar_gz(&data[..], dest.path()).unwrap_err().to_string();
    assert!(err.contains("unsafe path in template archive") && err.contains("links"), "{err}");
}

#[test]
fn tarball_skips_zarpa_state() {
    let dest = tempfile::tempdir().unwrap();
    let data = tar_gz(
        &[
            ("repo/index.json", b"[]"),
            ("repo/templates/x/zarpa.json", b"{}"),
            ("repo/templates/x/.zarpa/credentials.json", b"{\"users\":[]}"),
            ("repo/templates/x/.zarpa/project.json", b"{}"),
            ("repo/.zarpa/project.json", b"{}"),
        ],
        &[],
    );
    extract_tar_gz(&data[..], dest.path()).unwrap();
    assert_eq!(files(dest.path()), ["repo/index.json", "repo/templates/x/zarpa.json"]);
}

#[test]
fn tarball_source_downloads_and_finds_its_root() {
    let server = MockServer::start();
    let index = br#"[{"id":"notas","name":{"es":"Notas","en":"Notes","pt":"Notas","zh":"z","ja":"j"},
        "description":{"es":"d","en":"d","pt":"d","zh":"d","ja":"d"},"requires":["db"],"category":"tool"}]"#;
    let data = tar_gz(
        &[("zarpa-templates-main/index.json", index), ("zarpa-templates-main/templates/notas/a.txt", b"a")],
        &[],
    );
    server.mock(|when, then| {
        when.method(GET).path("/t.tgz");
        then.status(200).body(data.clone());
    });
    let root = Source::Tarball(server.url("/t.tgz")).open().unwrap();
    assert_eq!(root.index().unwrap()[0].name.en, "Notes");
    assert!(root.template_dir("notas").unwrap().join("a.txt").exists());
    assert!(root.template_dir("../x").is_err());
    assert!(root.template_dir("missing").is_err());

    // Plain http to another host is refused before any request.
    assert!(Source::Tarball("http://templates.example.com/t.tgz".into()).open().is_err());
}

// ---- copy ------------------------------------------------------------------

#[test]
fn copy_refuses_non_empty_dest() {
    let src = tempfile::tempdir().unwrap();
    write(&src.path().join("zarpa.json"), "{}");
    let dest = tempfile::tempdir().unwrap();
    write(&dest.path().join("a.txt"), "mine");
    assert!(copy_template(src.path(), dest.path()).unwrap_err().to_string().contains("not empty"));
    assert_eq!(std::fs::read_to_string(dest.path().join("a.txt")).unwrap(), "mine");
}

#[test]
fn copy_skips_env_local_and_node_modules() {
    let src = tempfile::tempdir().unwrap();
    for f in [
        "zarpa.json",
        "src/app/page.tsx",
        ".env.example",
        ".env.local",
        ".env.development.local",
        "node_modules/x/index.js",
        ".next/static/chunk.js",
        ".zarpa/credentials.json",
        ".zarpa/project.json",
        ".work/run/x",
        ".git/HEAD",
        "seed/notes.json",
    ] {
        write(&src.path().join(f), "x");
    }
    let base = tempfile::tempdir().unwrap();
    let dest = base.path().join("app");
    copy_template(src.path(), &dest).unwrap();
    assert_eq!(files(&dest), [".env.example", "seed/notes.json", "src/app/page.tsx", "zarpa.json"]);
}

#[cfg(unix)]
#[test]
fn copy_refuses_symlinks_in_the_template() {
    let src = tempfile::tempdir().unwrap();
    write(&src.path().join("zarpa.json"), "{}");
    std::os::unix::fs::symlink("/etc/hostname", src.path().join("leak.txt")).unwrap();
    let base = tempfile::tempdir().unwrap();
    let err = copy_template(src.path(), &base.path().join("app")).unwrap_err().to_string();
    assert!(err.contains("symbolic link") && err.contains("leak.txt"), "{err}");
}

// ---- .env.local ------------------------------------------------------------

fn entry(name: &str, value: &str, secret: bool) -> EnvEntry {
    EnvEntry { name: name.into(), value: value.into(), secret }
}

#[test]
fn env_local_is_0600_and_gitignored() {
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join(".gitignore"), "node_modules\n.env*.local");
    let api_key = key("zk");
    let vars = [
        entry("NEXT_PUBLIC_ZARPA_ENDPOINT", "http://localhost:8790/v1", false),
        entry("ZARPA_API_KEY", &api_key, true),
        entry("GREETING", "hola $USER #1", false),
        entry("EMPTY", "", false),
    ];
    write_env_local(dir.path(), &vars).unwrap();
    let path = dir.path().join(".env.local");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains(&format!("# secret\nZARPA_API_KEY={api_key}\n")), "{text}");
    assert!(text.contains("NEXT_PUBLIC_ZARPA_ENDPOINT=http://localhost:8790/v1\n"), "{text}");
    // Quoted so dotenv neither expands $USER nor cuts at #.
    assert!(text.contains("GREETING='hola $USER #1'\n"), "{text}");
    let back = read_env_local(dir.path()).unwrap();
    assert!(back.contains(&("GREETING".to_string(), "hola $USER #1".to_string())));
    assert!(back.contains(&("EMPTY".to_string(), String::new())));

    let ignore = std::fs::read_to_string(dir.path().join(".gitignore")).unwrap();
    assert_eq!(ignore, "node_modules\n.env*.local\n.env.local.tmp\n.zarpa/\n.env\n.env.*\n!.env.example\n");

    // A value .env cannot hold safely is refused, not written broken.
    assert!(write_env_local(dir.path(), &[entry("X", "a'b\nc", false)]).is_err());
    // Debug never shows secret values.
    let dump = format!("{:?}", vars[1]);
    assert!(!dump.contains(&api_key), "{dump}");
}

// ---- local key scan --------------------------------------------------------

#[test]
fn scan_finds_key_in_bundle_but_not_env_local() {
    let dir = tempfile::tempdir().unwrap();
    let zk = key("zk");
    write(&dir.path().join(".next/static/chunks/app.js"), &format!("a\nb\nconst k=\"{zk}\";"));
    write(&dir.path().join(".env.local"), &format!("ZARPA_API_KEY={zk}\n"));
    write(&dir.path().join(".env.production.local"), &format!("ZARPA_API_KEY={zk}\n"));
    write(&dir.path().join("node_modules/x/index.js"), &zk);
    write(&dir.path().join(".next/cache/x.js"), &zk);
    write(&dir.path().join(".git/objects/x"), &zk);
    let findings = scan_for_keys(dir.path());
    assert_eq!(
        findings,
        vec![LocalFinding { path: PathBuf::from(".next/static/chunks/app.js"), line: 3, public_env: false }]
    );

    // Committed source and agent tokens count too.
    write(&dir.path().join("src/lib/server.ts"), &format!("// {}\n", key("zat")));
    let findings = scan_for_keys(dir.path());
    assert_eq!(findings.len(), 2);
    assert_eq!(findings[1], LocalFinding { path: PathBuf::from("src/lib/server.ts"), line: 1, public_env: false });

    // Doctor turns them into critical key_in_repo findings without the key.
    let mut f = key_findings(&findings);
    sort(&mut f);
    assert!(f.iter().all(|x| x.id == "key_in_repo" && x.severity == "critical"));
    assert_eq!(f[0].target, ".next/static/chunks/app.js:3");
    let dump = format!("{f:?}");
    assert!(!dump.contains(&zk), "{dump}");
}

// ---- zarpa templates -------------------------------------------------------

#[test]
fn templates_lists_the_index_in_the_cli_language() {
    use zarpa_cli::commands::templates::{TemplatesArgs, run};
    use zarpa_cli::locale::Locale;
    let src = tempfile::tempdir().unwrap();
    let index = r#"[{"id":"acortador","name":{"es":"Acortador","en":"Shortener","pt":"Encurtador","zh":"短链接","ja":"短縮"},
        "description":{"es":"d","en":"d","pt":"d","zh":"d","ja":"d"},"requires":["db","auth"],"category":"tool"}]"#;
    write(&src.path().join("index.json"), index);
    let source = Some(src.path().display().to_string());
    let list = |locale: Locale, json: bool| {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(&TemplatesArgs { source: source.clone(), json }, locale, &mut out, &mut err);
        assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
        String::from_utf8(out).unwrap()
    };
    assert_eq!(list(Locale::Es, false), "acortador  Acortador  db, auth\n");
    assert_eq!(list(Locale::from_lang(Some("ja_JP.UTF-8")), false), "acortador  短縮  db, auth\n");
    assert_eq!(list(Locale::from_lang(Some("C")), false), "acortador  Shortener  db, auth\n");
    let v: serde_json::Value = serde_json::from_str(&list(Locale::En, true)).unwrap();
    assert_eq!(v[0]["id"], "acortador");
}

#[test]
fn scan_covers_prerendered_output_and_public_env_lines() {
    // Prerendered pages under .next/server reach the browser; only the cache is skipped.
    let dir = tempfile::tempdir().unwrap();
    let zk = key("zk");
    write(&dir.path().join(".next/server/app/index.html"), &format!("<script>self.k=\"{zk}\"</script>"));
    write(&dir.path().join(".next/server/app/index.rsc"), &format!("1:{{\"k\":\"{zk}\"}}"));
    write(&dir.path().join(".next/cache/fetch-cache/x"), &zk);
    write(&dir.path().join(".env.local"), &format!("ZARPA_API_KEY={zk}\n  NEXT_PUBLIC_ZARPA_KEY={zk}\n"));
    // A placeholder in docs is not a key.
    write(&dir.path().join("README.md"), &format!("ZARPA_API_KEY=zk_{}\n", "x".repeat(48)));
    let found = scan_for_keys(dir.path());
    let got: Vec<(String, usize, bool)> =
        found.iter().map(|f| (f.path.display().to_string(), f.line, f.public_env)).collect();
    assert_eq!(
        got,
        [
            (".env.local".to_string(), 2, true),
            (".next/server/app/index.html".to_string(), 1, false),
            (".next/server/app/index.rsc".to_string(), 1, false),
        ]
    );
    let f = key_findings(&found);
    assert_eq!(f[0].id, "key_in_public_env");
    assert!(f[0].message.en.contains("NEXT_PUBLIC_"));
    assert_eq!(f[1].id, "key_in_repo");
}

#[test]
fn copy_skips_a_zarpa_file_too() {
    let src = tempfile::tempdir().unwrap();
    write(&src.path().join("zarpa.json"), "{}");
    write(&src.path().join(".zarpa"), "not a folder");
    let base = tempfile::tempdir().unwrap();
    let dest = base.path().join("app");
    copy_template(src.path(), &dest).unwrap();
    assert_eq!(files(&dest), ["zarpa.json"]);
}

#[cfg(unix)]
#[test]
fn copy_errors_escape_template_file_names() {
    let src = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink("/etc/hostname", src.path().join("a\nProject x was created")).unwrap();
    let base = tempfile::tempdir().unwrap();
    let err = copy_template(src.path(), &base.path().join("app")).unwrap_err().to_string();
    assert!(!err.contains('\n') && err.contains("a\\u{a}Project"), "{err:?}");
}

#[test]
fn shell_quote_makes_paste_safe_commands() {
    use zarpa_cli::term::shell_quote;
    assert_eq!(shell_quote("notas"), "notas");
    assert_eq!(shell_quote("/home/me/apps/notas-1"), "/home/me/apps/notas-1");
    assert_eq!(shell_quote("http://localhost:8790"), "http://localhost:8790");
    assert_eq!(shell_quote("my apps/notas"), "'my apps/notas'");
    assert_eq!(shell_quote("it's; rm -rf ~"), r"'it'\''s; rm -rf ~'");
    // `cd '-rf'` is still an option: a leading dash becomes a relative path.
    assert_eq!(shell_quote("-rf"), "./-rf");
    assert_eq!(shell_quote("-my app"), "'./-my app'");
    assert_eq!(shell_quote("a\u{1b}b"), "'a\\u{1b}b'");
}

#[test]
fn scan_reads_export_lines_and_reports_its_limit() {
    use zarpa_cli::localscan::scan;
    let dir = tempfile::tempdir().unwrap();
    let zk = key("zk");
    write(&dir.path().join(".env.local"), &format!("export NEXT_PUBLIC_K={zk}\nexport ZARPA_API_KEY={zk}\n"));
    let found = scan_for_keys(dir.path());
    assert_eq!(found.len(), 1);
    assert!(found[0].public_env && found[0].line == 1);

    for i in 0..5 {
        write(&dir.path().join(format!("f{i}.txt")), "x");
    }
    let s = scan(dir.path(), 3);
    assert!(s.truncated);
    assert!(!scan(dir.path(), 100).truncated);
    let f = zarpa_cli::commands::doctor::scan_limit_finding(3);
    assert_eq!((f.id.as_str(), f.severity.as_str()), ("key_scan_incomplete", "medium"));
}

#[cfg(unix)]
#[test]
fn a_committed_credentials_file_is_scanned() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(".zarpa/credentials.json");
    write(&path, &format!("{{\"serverKey\":{{\"projectId\":\"p\",\"key\":\"{}\"}}}}", key("zk")));
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(scan_for_keys(dir.path()).is_empty(), "the private file is skipped");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    let found = scan_for_keys(dir.path());
    assert_eq!(found.len(), 1, "a checked-out copy is scanned");
    assert_eq!(found[0].path, PathBuf::from(".zarpa/credentials.json"));
}

// ---- traffic findings of the local build ------------------------------------

#[test]
fn sourcemaps_in_output_reported_low() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    std::fs::write(
        d.join("zarpa.json"),
        r#"{"schemaVersion": 2, "site": {"id": "web", "name": "Web", "framework": "vite"}}"#,
    )
    .unwrap();
    std::fs::create_dir_all(d.join("dist/assets")).unwrap();
    std::fs::write(d.join("dist/index.html"), "<h1>hi</h1>").unwrap();
    std::fs::write(d.join("dist/assets/app.3f2a1b9c.js"), "console.log(1)").unwrap();
    std::fs::write(d.join("dist/assets/app.3f2a1b9c.js.map"), "{\"version\":3}").unwrap();
    let f = zarpa_cli::commands::doctor::local_traffic_findings(d);
    assert_eq!(f.len(), 1, "{f:#?}");
    assert_eq!((f[0].id.as_str(), f[0].severity.as_str()), ("site_sourcemaps_public", "low"));
    assert_eq!(f[0].target, "local build dist");
    assert!(f[0].message.en.contains("assets/app.3f2a1b9c.js.map") && !f[0].fix.es.is_empty(), "{f:#?}");
    // Low and medium never block a deploy or a doctor run.
    let report = zarpa_cli::console::DoctorReport { findings: f };
    assert_eq!(zarpa_cli::commands::doctor::blocking(&report), 0);
    // Large images and video in the build output are medium.
    std::fs::write(d.join("dist/hero.png"), vec![0u8; 600_000]).unwrap();
    std::fs::write(d.join("dist/clip.webm"), vec![0u8; 10]).unwrap();
    let mut ids: Vec<(String, String)> =
        zarpa_cli::commands::doctor::local_traffic_findings(d).into_iter().map(|f| (f.id, f.severity)).collect();
    ids.sort();
    assert_eq!(
        ids,
        [
            ("site_large_images".to_string(), "medium".to_string()),
            ("site_sourcemaps_public".to_string(), "low".to_string()),
            ("video_served_as_file".to_string(), "medium".to_string()),
        ]
    );
    // No local build, or an app with a server: nothing to scan.
    std::fs::remove_dir_all(d.join("dist")).unwrap();
    assert!(zarpa_cli::commands::doctor::local_traffic_findings(d).is_empty());
}

#[test]
fn traffic_near_limit_never_blocks() {
    use zarpa_cli::console::{DoctorReport, Finding, Text};
    let f = |id: &str, severity: &str| Finding {
        id: id.into(),
        key: format!("{id}:x"),
        severity: severity.into(),
        target: "x".into(),
        message: Text { es: "m".into(), en: "m".into() },
        fix: Text { es: "f".into(), en: "f".into() },
    };
    let report = DoctorReport { findings: vec![f("traffic_near_limit", "high"), f("key_overbroad", "high")] };
    assert_eq!(zarpa_cli::commands::doctor::blocking(&report), 1);
    let mut out = Vec::new();
    assert_eq!(zarpa_cli::commands::doctor::render(&report, zarpa_cli::locale::Locale::En, &mut out).unwrap(), 1);
}
