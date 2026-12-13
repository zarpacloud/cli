//! Detection (`zarpa link`'s first step): one fixture folder per case in
//! `tests/fixtures/detect/`, the expected answers in `expected.json`.
//! `ZARPA_BLESS=1 cargo test --test detect` rewrites the golden; review the
//! diff before committing it.
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use zarpa_cli::detect::{self, DetectOpts, Detection, node};
use zarpa_cli::manifest::{self, Mode, SiteAdapter};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/detect")
}

fn run(case: &str) -> Detection {
    detect::detect(&fixtures().join(case), DetectOpts::default()).unwrap()
}

fn cases() -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(fixtures())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().unwrap().is_dir())
        .map(|e| e.file_name().into_string().unwrap())
        .collect();
    out.sort();
    out
}

fn fix_ids(d: &Detection) -> Vec<&str> {
    d.fixes.iter().map(|f| f.id.as_str()).collect()
}

#[test]
fn table_matches_golden() {
    let golden_path = fixtures().join("expected.json");
    let actual: BTreeMap<String, Value> =
        cases().iter().map(|c| (c.clone(), serde_json::to_value(run(c)).unwrap())).collect();
    if std::env::var("ZARPA_BLESS").is_ok_and(|v| v == "1") {
        let text = serde_json::to_string_pretty(&actual).unwrap() + "\n";
        std::fs::write(&golden_path, text).unwrap();
    }
    let golden: BTreeMap<String, Value> =
        serde_json::from_str(&std::fs::read_to_string(&golden_path).unwrap()).unwrap();
    assert_eq!(golden.keys().collect::<Vec<_>>(), actual.keys().collect::<Vec<_>>(), "fixture folders vs golden");
    for (case, want) in &golden {
        assert_eq!(&actual[case], want, "case {case}");
    }
    assert!(golden.len() >= 30, "{} cases", golden.len());
}

#[test]
fn every_plan_is_a_valid_manifest_site() {
    for case in cases() {
        let Some(plan) = run(&case).plan else { continue };
        let site = plan.to_site("web", "Web");
        let raw = json!({"schemaVersion": 2, "site": site});
        if let Err(e) = manifest::validate(&raw, Mode::Project) {
            panic!("{case}: {e:#?}\n{raw:#}");
        }
    }
}

#[test]
fn zarpa_json_site_wins_over_detection() {
    let d = run("zarpa-json-site");
    assert_eq!(d.source, "zarpa.json");
    let plan = d.plan.unwrap();
    assert_eq!((plan.framework.as_str(), plan.output.as_str()), ("vite", "./public"));
    assert!(d.fixes.is_empty(), "no Next.js fix for a declared site");
}

#[test]
fn monorepo_without_root_asks_with_candidates() {
    let d = run("monorepo");
    assert!(d.plan.is_none());
    assert_eq!(d.candidates, vec!["apps/docs".to_string(), "apps/web".to_string()], "packages/ui is no app");
    assert!(d.reason.contains("--root"));
    let web = detect::detect(&fixtures().join("monorepo"), DetectOpts { root: Some("apps/web".into()) }).unwrap();
    let plan = web.plan.unwrap();
    assert_eq!((plan.framework.as_str(), plan.adapter, plan.root.as_str()), ("nextjs", SiteAdapter::Ssr, "apps/web"));
    // The lockfile at the repository root decides the install.
    assert_eq!(plan.install, "npm ci");
    assert_eq!(plan.to_site("web", "Web").root.as_deref(), Some("apps/web"));
}

#[test]
#[cfg(unix)]
fn root_outside_or_through_symlink_refused() {
    let repo = fixtures().join("monorepo");
    for bad in ["../next16-none-ts", "/tmp", "apps/missing", ""] {
        assert!(detect::detect(&repo, DetectOpts { root: Some(bad.into()) }).is_err(), "{bad}");
    }
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("package.json"), r#"{"workspaces": ["apps/*"]}"#).unwrap();
    std::fs::create_dir(tmp.path().join("apps")).unwrap();
    std::os::unix::fs::symlink(fixtures().join("next16-none-ts"), tmp.path().join("apps/web")).unwrap();
    let e = detect::detect(tmp.path(), DetectOpts { root: Some("apps/web".into()) }).unwrap_err();
    assert!(e.to_string().contains("symbolic link"), "{e}");
    assert!(run_dir(tmp.path()).candidates.is_empty(), "a linked workspace is not listed");
}

fn run_dir(dir: &Path) -> Detection {
    detect::detect(dir, DetectOpts::default()).unwrap()
}

#[test]
fn next_without_output_proposes_standalone_and_export_only_without_server_features() {
    let d = run("next16-none-ts");
    assert_eq!(d.plan.as_ref().unwrap().adapter, SiteAdapter::Ssr);
    assert_eq!(fix_ids(&d), ["next_standalone", "next_export"]);
    assert!(d.fixes[1].alternative && !d.fixes[0].alternative);
    assert_eq!(d.fixes[0].file, "next.config.ts");
    let d = run("next-none-cjs-server-features");
    assert_eq!(fix_ids(&d), ["next_standalone"]);
    assert!(d.reason.contains("app/api/hello/route.ts"), "{}", d.reason);
    assert_eq!(d.fixes[0].file, "next.config.cjs");
    let d = run("next15-standalone-mjs");
    assert!(d.fixes.is_empty());
    let plan = d.plan.unwrap();
    assert_eq!((plan.output.as_str(), plan.start.as_deref()), ("./.next/standalone", Some("node server.js")));
    assert!(plan.build.starts_with("corepack pnpm run build && "), "{}", plan.build);
}

#[test]
fn next_export_with_next_image_proposes_unoptimized() {
    let d = run("next14-export-js");
    let plan = d.plan.as_ref().unwrap();
    assert_eq!((plan.adapter, plan.output.as_str()), (SiteAdapter::Static, "./out"));
    assert_eq!(fix_ids(&d), ["next_images_unoptimized"]);
    // A commented-out `output: 'standalone'` does not count.
    assert!(d.reason.contains("export"));
    // Already unoptimized: no fix; distDir is the export folder.
    let d = run("next14-export-distdir");
    assert!(d.fixes.is_empty());
    assert_eq!(d.plan.unwrap().output, "./public-site");
}

#[test]
fn sveltekit_adapter_auto_proposes_adapter_node() {
    let d = run("sveltekit-auto");
    assert_eq!(fix_ids(&d), ["sveltekit_adapter_node"]);
    assert!(d.fixes[0].summary.contains("@sveltejs/adapter-auto"));
    let plan = d.plan.unwrap();
    assert_eq!((plan.adapter, plan.start.as_deref()), (SiteAdapter::Ssr, Some("node build/index.js")));
    let s = run("sveltekit-static").plan.unwrap();
    assert_eq!((s.output.as_str(), s.fallback.as_deref()), ("./site", Some("200.html")));
}

#[test]
fn astro_vercel_adapter_proposes_node_standalone() {
    let d = run("astro-vercel");
    assert_eq!(fix_ids(&d), ["astro_adapter_node"]);
    assert!(d.fixes[0].summary.contains("@astrojs/vercel") && d.fixes[0].summary.contains("standalone"));
    let plan = d.plan.unwrap();
    assert_eq!(plan.framework, "node");
    assert_eq!(plan.start.as_deref(), Some("node ./dist/server/entry.mjs"));
    assert_eq!(plan.static_dirs, Some(vec!["dist/client".to_string()]));
    assert!(run("astro-node").fixes.is_empty());
    assert_eq!(run("astro-static").plan.unwrap().adapter, SiteAdapter::Static);
}

#[test]
fn nuxt_ssr_maps_to_node_with_output_public_static_dir() {
    let plan = run("nuxt-ssr").plan.unwrap();
    assert_eq!((plan.framework.as_str(), plan.adapter, plan.output.as_str()), ("node", SiteAdapter::Ssr, "./"));
    assert_eq!(plan.start.as_deref(), Some("node .output/server/index.mjs"));
    assert_eq!(plan.static_dirs, Some(vec![".output/public".to_string()]));
    let s = run("nuxt-static").plan.unwrap();
    assert_eq!(
        (s.framework.as_str(), s.output.as_str(), s.build.as_str()),
        ("nuxt", "./.output/public", "npm run generate")
    );
}

#[test]
fn cra_output_is_build() {
    let plan = run("cra").plan.unwrap();
    assert_eq!((plan.framework.as_str(), plan.output.as_str()), ("react", "./build"));
    assert_eq!(plan.fallback.as_deref(), Some("index.html"));
}

#[test]
fn express_listen_literal_port_proposes_env_port() {
    let d = run("express-port-literal");
    assert_eq!(fix_ids(&d), ["env_port"]);
    assert!(d.fixes[0].summary.contains("server.js:4") && d.fixes[0].summary.contains("process.env.PORT"));
    let plan = d.plan.unwrap();
    assert_eq!(
        (plan.start.as_deref(), plan.static_dirs.clone()),
        (Some("npm start"), Some(vec!["public".to_string()]))
    );
    // Reading PORT is enough; main is the start when there is no script.
    let d = run("fastify-main-env-port");
    assert!(d.fixes.is_empty());
    assert_eq!(d.plan.unwrap().start.as_deref(), Some("node src/app.js"));
    assert_eq!(run("nestjs").plan.unwrap().start.as_deref(), Some("node dist/main"));
    let d = run("node-plain-index");
    assert_eq!(d.plan.as_ref().unwrap().start.as_deref(), Some("node index.js"));
    assert_eq!(fix_ids(&d), ["env_port"]);
}

#[test]
fn python_folder_refused_with_honest_fix() {
    let d = run("python");
    assert!(d.plan.is_none());
    let r = d.refusal.unwrap();
    assert_eq!(r.id, "runtime_unsupported");
    assert!(r.message.contains("requirements.txt") && r.message.contains("Python") && r.message.contains("node-22"));
    assert_eq!(run("go").refusal.unwrap().id, "runtime_unsupported");
    let static_site = run("static-html").plan.unwrap();
    assert_eq!(
        (static_site.framework.as_str(), static_site.install.as_str(), static_site.output.as_str()),
        ("other", "", "./")
    );
}

#[test]
fn package_manager_from_packagemanager_field_then_lockfile() {
    // packageManager wins over a yarn.lock.
    let plan = run("engines-old-pm-field").plan.unwrap();
    assert_eq!(
        (plan.package_manager.as_str(), plan.install.as_str()),
        ("pnpm", "corepack pnpm install --frozen-lockfile")
    );
    assert_eq!(plan.start.as_deref(), Some("corepack pnpm run start"));
    let y = run("vite-react-yarn").plan.unwrap();
    assert_eq!((y.package_manager.as_str(), y.install.as_str()), ("yarn", "corepack yarn install --frozen-lockfile"));
    // bun.lock: a Bun app, built on the Bun runtime (which provides bun).
    let b = run("vite-vue-bun");
    let plan = b.plan.as_ref().unwrap();
    assert_eq!((plan.install.as_str(), plan.build_runtime.as_str()), ("bun install --frozen-lockfile", "bun-1.4"));
    assert!(b.warnings.is_empty(), "{:?}", b.warnings);
    assert_eq!(run("next14-export-js").plan.unwrap().install, "npm ci");
    assert_eq!(run("cra").plan.unwrap().install, "npm install");
}

#[test]
fn engines_node_incompatible_warns() {
    let d = run("engines-old-pm-field");
    assert!(d.warnings.iter().any(|w| w.id == "engines_node_incompatible" && w.message.contains(">=16 <20")));
    assert!(!run("cra").warnings.iter().any(|w| w.id == "engines_node_incompatible"));
    let v = (22, 12, 0);
    for (range, ok) in [
        (">=18", Some(true)),
        (">=16 <20", Some(false)),
        ("^20.1.0", Some(false)),
        ("^20 || ^22", Some(true)),
        ("22.x", Some(true)),
        ("~22.5", Some(false)),
        ("18 - 22", Some(true)),
        ("<=21", Some(false)),
        (">20", Some(true)),
        ("*", Some(true)),
        ("lts/*", None),
    ] {
        assert_eq!(node::admits(range, v), ok, "{range}");
    }
}

#[test]
fn env_scan_finds_process_env_import_meta_env_and_sveltekit_env_and_marks_public_prefixes() {
    let d = run("sveltekit-node-env");
    let vars: BTreeMap<&str, bool> = d.variables.iter().map(|v| (v.name.as_str(), v.secret)).collect();
    let want = [
        ("DATABASE_URL", true),
        ("MAIL_API_KEY", true),
        ("PUBLIC_SITE_URL", false),
        ("SESSION_SECRET", true),
        ("SMTP_PASSWORD", true),
        ("VITE_ANALYTICS_ID", false),
        ("WEBHOOK_TOKEN", true),
    ];
    assert_eq!(vars, want.into_iter().collect::<BTreeMap<_, _>>());
    let db = d.variables.iter().find(|v| v.name == "DATABASE_URL").unwrap();
    assert_eq!(db.seen_in, vec![".env.example:2".to_string(), "src/lib/server/db.ts:1".to_string()]);
    // MODE and PORT belong to the tools, never proposed.
    let next = run("next16-none-ts");
    assert_eq!(next.variables.len(), 1);
    assert!(!next.variables[0].secret, "NEXT_PUBLIC_ is public");
}

#[test]
fn appwrite_supabase_firebase_sdks_detected() {
    let d = run("sdks");
    let found: Vec<(&str, &str)> = d.sdks.iter().map(|s| (s.family.as_str(), s.package.as_str())).collect();
    assert_eq!(
        found,
        [
            ("appwrite", "appwrite"),
            ("appwrite", "node-appwrite"),
            ("supabase", "@supabase/supabase-js"),
            ("firebase", "firebase")
        ]
    );
    assert_eq!(d.sdks[0].version, "16.0.0");
    assert!(run("cra").sdks.is_empty());
}

#[test]
#[cfg(unix)]
fn symlink_out_of_tree_ignored() {
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("leak.ts"), "const s = process.env.OUTSIDE_SECRET;\n").unwrap();
    std::fs::write(outside.path().join("next.config.js"), "module.exports = { output: 'export' };\n").unwrap();
    std::fs::create_dir(outside.path().join("lib")).unwrap();
    std::fs::write(outside.path().join("lib/a.ts"), "process.env.LINKED_DIR_SECRET\n").unwrap();
    let app = tempfile::tempdir().unwrap();
    std::fs::write(app.path().join("package.json"), r#"{"dependencies": {"next": "15.0.0"}}"#).unwrap();
    std::fs::create_dir(app.path().join("src")).unwrap();
    std::fs::write(app.path().join("src/ok.ts"), "const k = process.env.INSIDE_KEY;\n").unwrap();
    std::os::unix::fs::symlink(outside.path().join("leak.ts"), app.path().join("src/leak.ts")).unwrap();
    std::os::unix::fs::symlink(outside.path().join("lib"), app.path().join("src/lib")).unwrap();
    // A linked config is not read: no `output: 'export'` from outside.
    std::os::unix::fs::symlink(outside.path().join("next.config.js"), app.path().join("next.config.js")).unwrap();
    let d = run_dir(app.path());
    let names: Vec<&str> = d.variables.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(names, ["INSIDE_KEY"]);
    assert_eq!(d.plan.unwrap().adapter, SiteAdapter::Ssr);
    // A linked package.json is not read either.
    let linked = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("package.json"), r#"{"dependencies": {"next": "15.0.0"}}"#).unwrap();
    std::os::unix::fs::symlink(outside.path().join("package.json"), linked.path().join("package.json")).unwrap();
    let d = run_dir(linked.path());
    assert!(d.plan.is_none());
    assert!(d.warnings.iter().any(|w| w.id == "symlink_ignored"));
}

#[test]
fn huge_file_skipped() {
    let app = tempfile::tempdir().unwrap();
    std::fs::write(
        app.path().join("package.json"),
        r#"{"dependencies": {"vite": "5"}, "scripts": {"build": "vite build"}}"#,
    )
    .unwrap();
    std::fs::create_dir(app.path().join("src")).unwrap();
    let mut big = "const a = process.env.HUGE_SECRET;\n".to_string();
    big.push_str(&"x".repeat(usize::try_from(detect::MAX_FILE_BYTES).unwrap()));
    std::fs::write(app.path().join("src/big.js"), big).unwrap();
    std::fs::write(app.path().join("src/small.js"), "process.env.SMALL_KEY;\n").unwrap();
    let d = run_dir(app.path());
    let names: Vec<&str> = d.variables.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(names, ["SMALL_KEY"]);
    assert!(d.warnings.iter().any(|w| w.id == "huge_file_skipped" && w.message.contains("src/big.js")));
}

#[test]
fn comments_and_strings_are_told_apart() {
    let src = "const u = 'http://x.example.com'; // output: 'export'\n/* output: 'export' */\nexport default { output: 'standalone' };\n";
    let clean = detect::strip_comments(src);
    assert!(clean.contains("http://x.example.com"));
    assert_eq!(detect::string_prop(&clean, "output").as_deref(), Some("standalone"));
}

#[test]
fn bun_apps_plan_bun_runtime_and_bun_starts() {
    let plan = |case: &str| run(case).plan.unwrap();
    // Elysia with bun.lock and no start script: `module` is the entry.
    let d = run("bun-elysia");
    assert!(d.reason.contains("a Bun server (elysia)"), "{}", d.reason);
    let p = d.plan.unwrap();
    assert_eq!((p.start.as_deref(), p.build_runtime.as_str()), (Some("bun src/index.ts"), "bun-1.4"));
    assert_eq!(p.to_site("web", "Web").build_runtime.map(|r| r.as_str()), Some("bun-1.4"));
    // SvelteKit: the engine's Bun build and start; a dev-only playwright is for tests.
    let p = plan("bun-sveltekit");
    assert_eq!(p.build, "bun run build && rm -rf node_modules && bun install --production");
    assert_eq!((p.start.as_deref(), p.build_runtime.as_str()), (Some("bun build/index.js"), "bun-1.4"));
    // Playwright in dependencies: the browser runtime, with how to launch it.
    let d = run("bun-playwright");
    assert_eq!(d.plan.as_ref().unwrap().build_runtime, "bun-1.4-browser");
    assert_eq!(d.plan.as_ref().unwrap().start.as_deref(), Some("bun run start"));
    let w = d.warnings.iter().find(|w| w.id == "browser_runtime").unwrap();
    assert!(w.message.contains("executablePath: process.env.ZARPA_CHROMIUM_PATH"), "{}", w.message);
    // engines.node says nothing about a Bun app; the image's browser path is no variable to set.
    assert!(!d.warnings.iter().any(|w| w.id == "engines_node_incompatible"));
    assert!(d.variables.is_empty(), "{:?}", d.variables);
    // Only the Bun API in the code: no lockfile, so a plain bun install; Puppeteer finds Chromium itself.
    let d = run("bun-serve-plain");
    let p = d.plan.as_ref().unwrap();
    assert_eq!((p.install.as_str(), p.start.as_deref()), ("bun install", Some("bun index.ts")));
    assert_eq!(p.build_runtime, "bun-1.4-browser");
    assert!(d.warnings.iter().any(|w| w.id == "browser_runtime" && w.message.contains("PUPPETEER_EXECUTABLE_PATH")));
    // Node apps stay on node-22.
    assert_eq!(plan("express-port-literal").build_runtime, "node-22");
    // A Node app with an npm lockfile that tests on Bun (@types/bun in
    // devDependencies) stays a Node app installed with npm ci.
    let p = plan("node-npm-bun-types");
    assert_eq!((p.install.as_str(), p.build_runtime.as_str()), ("npm ci", "node-22"));
    assert_eq!(plan("sveltekit-node-env").start.as_deref(), Some("node build/index.js"));
}

#[test]
fn node_app_with_a_browser_package_is_told_it_needs_bun() {
    let app = tempfile::tempdir().unwrap();
    std::fs::write(
        app.path().join("package.json"),
        r#"{"scripts": {"start": "node server.js"}, "dependencies": {"express": "4", "puppeteer": "24"}}"#,
    )
    .unwrap();
    std::fs::write(app.path().join("server.js"), "app.listen(process.env.PORT);\n").unwrap();
    let d = run_dir(app.path());
    assert_eq!(d.plan.unwrap().build_runtime, "node-22");
    let w = d.warnings.iter().find(|w| w.id == "browser_needs_bun").unwrap();
    assert!(w.message.contains("bun-1.4-browser"), "{}", w.message);
}

#[test]
fn declared_site_runtime_wins_and_new_site_runtime_is_detected() {
    let app = tempfile::tempdir().unwrap();
    std::fs::write(app.path().join("package.json"), r#"{"dependencies": {"elysia": "1"}}"#).unwrap();
    std::fs::write(app.path().join("index.ts"), "new Elysia().listen(process.env.PORT);\n").unwrap();
    assert_eq!(detect::build_runtime(app.path(), DetectOpts::default(), true).unwrap(), "bun-1.4");
    let site = r#"{"schemaVersion": 2, "site": {"id": "web", "name": "Web", "framework": "node", "adapter": "ssr",
        "startCommand": "bun index.ts", "buildRuntime": "bun-1.4-browser"}}"#;
    std::fs::write(app.path().join("zarpa.json"), site).unwrap();
    let d = run_dir(app.path());
    assert_eq!((d.source.as_str(), d.plan.unwrap().build_runtime.as_str()), ("zarpa.json", "bun-1.4-browser"));
}
