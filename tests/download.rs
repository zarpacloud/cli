//! `zarpa site download` / `zarpa fn download` and the safe unpacker.
use httpmock::prelude::*;
use httpmock::{Mock, MockServer};
use serde_json::json;
use std::path::{Path, PathBuf};
use zarpa_cli::commands::CliEnv;
use zarpa_cli::commands::download::{self, DownloadArgs, Kind};
use zarpa_cli::endpoint::Endpoint;
use zarpa_cli::envfile::ProjectFile;
use zarpa_cli::exit;
use zarpa_cli::http::Secret;
use zarpa_cli::locale::Locale;
use zarpa_cli::proof::Proofs;
use zarpa_cli::unpack::unpack_tar_gz;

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

/// Writes the name as it is (the tar crate refuses `..` on purpose).
fn raw_name(h: &mut tar::Header, path: &str) {
    let name = &mut h.as_old_mut().name;
    name[..path.len()].copy_from_slice(path.as_bytes());
}

struct World {
    base: tempfile::TempDir,
    config: tempfile::TempDir,
    dir: PathBuf,
}

fn world(server: &MockServer) -> World {
    let base = tempfile::tempdir().unwrap();
    let config = tempfile::tempdir().unwrap();
    let dir = base.path().join("app");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(
        dir.join("zarpa.json"),
        r#"{"schemaVersion": 2, "site": {"id": "web", "name": "Web", "framework": "vite"}}"#,
    )
    .unwrap();
    ProjectFile { endpoint: server.base_url(), project_id: "shop".into(), org_id: "o".into(), pending: false }
        .write(&dir)
        .unwrap();
    Proofs::new(config.path()).record("shop", "o", &Endpoint::parse(&server.base_url()).unwrap(), &dir).unwrap();
    World { base, config, dir }
}

impl World {
    fn run(&self, server: &MockServer, a: DownloadArgs) -> (i32, String, String) {
        let env = CliEnv {
            token: Ok(Secret::new(format!("zat_{}", "f8".repeat(24)))),
            token_endpoint: None,
            endpoint: Some(server.base_url()),
            config_dir: Some(self.config.path().to_path_buf()),
            locale: Locale::En,
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = download::run(&a, env, &mut out, &mut err);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    fn args(&self, kind: Kind, out: &str) -> DownloadArgs {
        DownloadArgs {
            kind,
            deployment: None,
            out: Some(self.base.path().join(out)),
            archive: false,
            dir: self.dir.clone(),
            project: None,
            endpoint: None,
        }
    }
}

fn engine<'a>(server: &'a MockServer, base: &str, archive: Vec<u8>) -> Mock<'a> {
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/projects/shop/session-key");
        then.status(201).json_body(json!({"keyId": "k", "secret": "zk_session", "scopes": [], "expiresAt": null}));
    });
    server.mock(|when, then| {
        when.method(GET).path(base.to_string());
        then.status(200).json_body(json!({"$id": "x", "deploymentId": "d42"}));
    });
    server.mock(|when, then| {
        when.method(GET).path(format!("{base}/deployments/d42/download")).query_param("type", "source");
        then.status(200).header("content-type", "application/gzip").body(archive);
    })
}

fn files(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            if e.file_type().unwrap().is_dir() {
                stack.push(e.path());
            } else {
                out.push(e.path().strip_prefix(dir).unwrap().display().to_string());
            }
        }
    }
    out.sort();
    out
}

#[test]
fn download_active_deployment_into_new_folder() {
    let server = MockServer::start();
    let archive = tar_gz(&[("index.html", b"<h1>hi</h1>"), ("src/main.js", b"1")], &[]);
    let get = engine(&server, "/v1/sites/web", archive);
    let w = world(&server);
    let (code, out, err) = w.run(&server, w.args(Kind::Site(None), "copy"));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    get.assert();
    assert_eq!(files(&w.base.path().join("copy")), ["index.html", "src/main.js"]);
    assert!(out.contains("deployment d42 (2 files)"), "{out}");
    // Functions too.
    let server = MockServer::start();
    engine(&server, "/v1/functions/digest", tar_gz(&[("index.js", b"export default 1")], &[]));
    let w = world(&server);
    let (code, _, err) = w.run(&server, w.args(Kind::Function("digest".into()), "fn"));
    assert_eq!(code, exit::OK, "{err}");
    assert_eq!(files(&w.base.path().join("fn")), ["index.js"]);
}

#[test]
fn download_refuses_existing_folder() {
    let server = MockServer::start();
    let get = engine(&server, "/v1/sites/web", tar_gz(&[("a", b"1")], &[]));
    let w = world(&server);
    std::fs::create_dir(w.base.path().join("taken")).unwrap();
    std::fs::write(w.base.path().join("taken/mine.txt"), "mine").unwrap();
    let (code, _, err) = w.run(&server, w.args(Kind::Site(None), "taken"));
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("already exists"), "{err}");
    assert_eq!(get.calls(), 0);
    assert_eq!(files(&w.base.path().join("taken")), ["mine.txt"]);
}

#[test]
fn unpack_refuses_absolute_dotdot_and_links_out() {
    let base = tempfile::tempdir().unwrap();
    for (entries, links, needle) in [
        (vec![("ok.txt", &b"ok"[..]), ("../escape.txt", &b"x"[..])], vec![], "../escape.txt"),
        (vec![("/tmp/zarpa-download-abs.txt", &b"x"[..])], vec![], "/tmp/zarpa-download-abs.txt"),
        (vec![], vec![("link", "/etc/passwd")], "links"),
    ] {
        let dest = base.path().join("dest");
        std::fs::create_dir(&dest).unwrap();
        let err = unpack_tar_gz(&tar_gz(&entries, &links)[..], &dest, "downloaded archive").unwrap_err().to_string();
        assert!(err.contains("unsafe path in downloaded archive") && err.contains(needle), "{err}");
        std::fs::remove_dir_all(&dest).unwrap();
    }
    assert!(!base.path().join("escape.txt").exists());
    assert!(!Path::new("/tmp/zarpa-download-abs.txt").exists());
    // Through the command: the new folder is removed, nothing is kept.
    let server = MockServer::start();
    engine(&server, "/v1/sites/web", tar_gz(&[("ok.txt", b"ok")], &[("evil", "/home")]));
    let w = world(&server);
    let (code, _, err) = w.run(&server, w.args(Kind::Site(None), "bad"));
    assert_eq!(code, exit::RUNTIME);
    assert!(err.contains("nothing was kept"), "{err}");
    assert!(!w.base.path().join("bad").exists());
}

#[test]
fn archive_flag_keeps_tar_gz() {
    let server = MockServer::start();
    let archive = tar_gz(&[("index.html", b"hi")], &[]);
    engine(&server, "/v1/sites/web", archive.clone());
    let w = world(&server);
    let mut a = w.args(Kind::Site(None), "kept");
    a.archive = true;
    a.deployment = Some("d42".into());
    let (code, out, err) = w.run(&server, a);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert_eq!(std::fs::read(w.base.path().join("kept.tar.gz")).unwrap(), archive);
    assert_eq!(files(&w.base.path().join("kept")), ["index.html"]);
    assert!(out.contains("archive kept"), "{out}");
}
