//! `zarpa videos` against a mocked engine.
use httpmock::prelude::*;
use httpmock::{Mock, MockServer};
use serde_json::{Value, json};
use std::path::PathBuf;
use zarpa_cli::commands::CliEnv;
use zarpa_cli::commands::videos::{self, PRESETS, PlayerOptions, VideosAction, VideosArgs, preset};
use zarpa_cli::endpoint::Endpoint;
use zarpa_cli::envfile::ProjectFile;
use zarpa_cli::exit;
use zarpa_cli::http::Secret;
use zarpa_cli::locale::Locale;
use zarpa_cli::proof::Proofs;

const JWT: &str = "eyJhbGciOiJIUzI1NiJ9.eyJ1c2VySWQiOiJ1MSJ9.c2lnbmF0dXJl";

struct World {
    _base: tempfile::TempDir,
    config: tempfile::TempDir,
    dir: PathBuf,
}

fn world(server: &MockServer) -> World {
    let base = tempfile::tempdir().unwrap();
    let config = tempfile::tempdir().unwrap();
    let dir = base.path().join("app");
    std::fs::create_dir(&dir).unwrap();
    ProjectFile { endpoint: server.base_url(), project_id: "shop".into(), org_id: "o".into(), pending: false }
        .write(&dir)
        .unwrap();
    Proofs::new(config.path()).record("shop", "o", &Endpoint::parse(&server.base_url()).unwrap(), &dir).unwrap();
    World { _base: base, config, dir }
}

impl World {
    fn args(&self, action: VideosAction) -> VideosArgs {
        VideosArgs {
            action,
            dir: self.dir.clone(),
            project: None,
            endpoint: None,
            json: false,
            yes: false,
            interactive: false,
            tty: false,
            player_host_env: None,
        }
    }

    fn run(&self, server: &MockServer, args: &VideosArgs, stdin: &str) -> (i32, String, String) {
        let env = CliEnv {
            token: Ok(Secret::new(format!("zat_{}", "v1".repeat(24)))),
            token_endpoint: None,
            endpoint: Some(server.base_url()),
            config_dir: Some(self.config.path().to_path_buf()),
            locale: Locale::En,
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut input = std::io::Cursor::new(stdin.as_bytes().to_vec());
        let code = videos::run(args, env, &mut input, &mut out, &mut err);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }
}

/// Capabilities (with or without videos) and the session key.
fn engine(server: &MockServer, with_videos: bool) {
    let mut caps = vec!["db", "auth", "storage", "sites"];
    if with_videos {
        caps.push("videos");
    }
    server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/capabilities");
        then.status(200).json_body(json!({"version": "zarpa-0.1.0", "capabilities": caps}));
    });
    server.mock(|when, then| {
        when.method(POST).path("/v1/zarpa/console/projects/shop/session-key");
        then.status(201).json_body(json!({"keyId": "k", "secret": "zk_session", "scopes": [], "expiresAt": null}));
    });
}

fn video(id: &str) -> Value {
    json!({"$id": id, "name": "Intro", "bucketId": "media", "fileId": "intro-mp4", "duration": 125440,
           "width": 1920, "height": 1080, "timelineStatus": "ready", "renditions": []})
}

fn rendition(profile: &str, status: &str, progress: u64, size: u64) -> Value {
    json!({"$id": format!("r-{profile}"), "videoId": "intro", "profileId": profile, "name": "x",
           "status": status, "progress": progress, "size": size, "output": "cmaf", "error": ""})
}

fn get_video<'a>(server: &'a MockServer, id: &str) -> Mock<'a> {
    let body = video(id);
    server.mock(move |when, then| {
        when.method(GET).path(format!("/v1/videos/{id}")).header("x-appwrite-key", "zk_session");
        then.status(200).json_body(body);
    })
}

#[test]
fn create_from_bucket_file_with_profiles_queues_renditions() {
    let server = MockServer::start();
    engine(&server, true);
    let create = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/videos")
            .header("x-appwrite-project", "shop")
            .json_body(json!({"videoId": "intro", "bucketId": "media", "fileId": "intro-mp4", "name": "Intro"}));
        then.status(201).json_body(video("intro"));
    });
    let r360 = server.mock(|when, then| {
        when.method(POST).path("/v1/videos/intro/renditions").json_body(json!({"profileId": "360p", "output": "cmaf"}));
        then.status(202).json_body(rendition("360p", "waiting", 0, 0));
    });
    let r720 = server.mock(|when, then| {
        // A preset name in another case is still the preset's id.
        when.method(POST).path("/v1/videos/intro/renditions").json_body(json!({"profileId": "720p", "output": "cmaf"}));
        then.status(202).json_body(rendition("720p", "waiting", 0, 0));
    });
    let w = world(&server);
    let args = w.args(VideosAction::Create {
        source: "media/intro-mp4".into(),
        id: Some("intro".into()),
        name: Some("Intro".into()),
        profiles: vec!["360p".into(), "720P".into()],
        output: "cmaf".into(),
    });
    let (code, out, err) = w.run(&server, &args, "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    create.assert_calls(1);
    r360.assert_calls(1);
    r720.assert_calls(1);
    assert!(out.contains("video intro created from media/intro-mp4"), "{out}");
    assert!(out.contains("queued: 360p cmaf waiting 0%"), "{out}");
    assert!(out.contains("queued: 720p cmaf waiting 0%"), "{out}");
    // No money amount is ever printed.
    assert!(!out.contains('$') && !out.to_lowercase().contains("usd"), "{out}");

    // A bad source or output is refused before any request.
    let server = MockServer::start();
    let any = server.mock(|_, then| {
        then.status(500);
    });
    let w = world(&server);
    for (source, output) in [("media", "cmaf"), ("media/../x", "cmaf"), ("media/intro", "mp4")] {
        let args = w.args(VideosAction::Create {
            source: source.into(),
            id: None,
            name: None,
            profiles: vec![],
            output: output.into(),
        });
        let (code, _, err) = w.run(&server, &args, "");
        assert_eq!(code, exit::USAGE, "{source} {output}: {err}");
    }
    any.assert_calls(0);
}

#[test]
fn profiles_preset_names_map_to_exact_numbers() {
    // The three every project starts with carry the engine's default numbers.
    let n = |name: &str| {
        let p = preset(name).unwrap();
        (p.width, p.height, p.video_kbps, p.audio_kbps)
    };
    assert_eq!(n("360p"), (640, 360, 800, 96));
    assert_eq!(n("720p"), (1280, 720, 2800, 128));
    assert_eq!(n("1080p"), (1920, 1080, 5000, 192));
    assert_eq!(n("480p"), (854, 480, 1400, 128));
    assert_eq!(n("1440p"), (2560, 1440, 8000, 192));
    assert_eq!(n("2160P"), (3840, 2160, 14000, 192));
    assert!(preset("4k").is_none());
    // Every preset fits the engine's profile rules: even sides of 16-4320,
    // video 32-20000 kbps, audio 32-512 kbps.
    for p in PRESETS {
        assert!(p.width % 2 == 0 && p.height % 2 == 0 && (16..=4320).contains(&p.width), "{p:?}");
        assert!((32..=20_000).contains(&p.video_kbps) && (32..=512).contains(&p.audio_kbps), "{p:?}");
    }

    // A preset the project lacks is answered with its exact numbers.
    let server = MockServer::start();
    engine(&server, true);
    server.mock(|when, then| {
        when.method(POST).path("/v1/videos/intro/renditions");
        then.status(404).json_body(json!({"message": "Video profile not found", "code": 404,
            "type": "video_profile_not_found", "version": "x"}));
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/videos/intro/renditions");
        then.status(200).json_body(json!({"total": 0, "renditions": []}));
    });
    let w = world(&server);
    let args = w.args(VideosAction::Renditions { id: "intro".into(), add: vec!["480p".into()], output: "hls".into() });
    let (code, _, err) = w.run(&server, &args, "");
    assert_eq!(code, exit::RUNTIME);
    assert!(err.contains("no 480p profile"), "{err}");
    assert!(err.contains("854x480, video 1400 kbps, audio 128 kbps"), "{err}");
    assert!(err.contains("zarpa videos renditions intro --add 480p"), "{err}");
}

#[test]
fn renditions_print_one_compact_line_each() {
    let server = MockServer::start();
    engine(&server, true);
    server.mock(|when, then| {
        when.method(GET).path("/v1/videos/intro/renditions");
        then.status(200).json_body(json!({"total": 3, "renditions": [
            rendition("720p", "ready", 100, 4_200_000),
            rendition("1080p", "processing", 37, 0),
            {"profileId": "360p", "output": "hls", "status": "failed", "error": "source\nunreadable", "progress": 0}
        ]}));
    });
    let w = world(&server);
    let args = w.args(VideosAction::Renditions { id: "intro".into(), add: vec![], output: "cmaf".into() });
    let (code, out, err) = w.run(&server, &args, "");
    assert_eq!(code, exit::OK, "{err}");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "720p cmaf ready 4.2MB");
    assert_eq!(lines[1], "1080p cmaf processing 37%");
    // Engine text is escaped: no forged line.
    assert!(lines[2].starts_with("360p hls failed: source") && lines.len() == 3, "{out}");
}

#[test]
fn delete_asks_confirmation_without_yes_and_exit_2_non_interactive() {
    let server = MockServer::start();
    engine(&server, true);
    let delete = server.mock(|when, then| {
        when.method(DELETE).path("/v1/videos/intro");
        then.status(204);
    });
    let w = world(&server);

    // Nobody to ask and no --yes: exit 2, nothing deleted.
    let args = w.args(VideosAction::Delete { id: "intro".into() });
    let (code, _, err) = w.run(&server, &args, "y\n");
    assert_eq!(code, exit::USAGE, "{err}");
    assert!(err.contains("--yes"), "{err}");
    delete.assert_calls(0);

    // Asked, answered no: nothing deleted.
    let mut asked = w.args(VideosAction::Delete { id: "intro".into() });
    asked.interactive = true;
    let (code, out, err) = w.run(&server, &asked, "n\n");
    assert_eq!(code, exit::OK);
    assert!(err.contains("Delete video intro") && out.contains("nothing deleted"), "{out}\n{err}");
    delete.assert_calls(0);

    // Answered yes.
    let (code, out, _) = w.run(&server, &asked, "y\n");
    assert_eq!(code, exit::OK);
    assert!(out.contains("video intro deleted"), "{out}");
    delete.assert_calls(1);

    // --yes for scripts.
    let mut yes = w.args(VideosAction::Delete { id: "intro".into() });
    yes.yes = true;
    let (code, _, _) = w.run(&server, &yes, "");
    assert_eq!(code, exit::OK);
    delete.assert_calls(2);
}

#[test]
fn captions_add_uploads_then_creates() {
    let server = MockServer::start();
    engine(&server, true);
    let get = get_video(&server, "intro");
    let upload = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/storage/buckets/media/files")
            .body_includes("WEBVTT")
            .body_includes("name=\"fileId\"")
            .body_includes("filename=\"es.vtt\"");
        then.status(201).json_body(json!({"$id": "caption-x"}));
    });
    let create = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/videos/intro/captions")
            .json_body_includes(r#"{"bucketId": "media", "language": "spa", "name": "Español", "default": true}"#)
            .is_true(|req| {
                let v: Value = serde_json::from_slice(req.body().as_ref()).unwrap();
                v["fileId"].as_str().is_some_and(|f| f.starts_with("caption-"))
            });
        then.status(201).json_body(json!({"$id": "c1", "status": "processing"}));
    });
    let w = world(&server);
    let file = w.dir.join("es.vtt");
    std::fs::write(&file, "WEBVTT\n\n00:00.000 --> 00:01.000\nHola\n").unwrap();
    let args = w.args(VideosAction::CaptionsAdd {
        id: "intro".into(),
        file: file.clone(),
        lang: "spa".into(),
        name: Some("Español".into()),
        bucket: None,
        default: true,
    });
    let (code, out, err) = w.run(&server, &args, "");
    assert_eq!(code, exit::OK, "{out}\n{err}");
    get.assert_calls(1);
    upload.assert_calls(1);
    create.assert_calls(1);
    assert!(out.contains("caption c1 (vtt, spa) added to video intro"), "{out}");

    // Not a caption file: refused before any request.
    let other = w.dir.join("notes.txt");
    std::fs::write(&other, "x").unwrap();
    let args = w.args(VideosAction::CaptionsAdd {
        id: "intro".into(),
        file: other,
        lang: "spa".into(),
        name: None,
        bucket: Some("media".into()),
        default: false,
    });
    let (code, _, err) = w.run(&server, &args, "");
    assert_eq!(code, exit::USAGE, "{err}");
    get.assert_calls(1);
    upload.assert_calls(1);
    create.assert_calls(1);
}

#[test]
fn player_prints_url_with_jwt_in_fragment_only_when_asked() {
    let server = MockServer::start();
    engine(&server, true);
    get_video(&server, "intro");
    let w = world(&server);
    let options = PlayerOptions {
        start: Some("1m30s".into()),
        autoplay: true,
        muted: true,
        no_controls: true,
        color: Some("#FF5A1F".into()),
        ..PlayerOptions::default()
    };
    let mut args = w.args(VideosAction::Player {
        id: "intro".into(),
        options: options.clone(),
        player_host: Some("player.example.app".into()),
    });
    // Without --jwt nothing is read and nothing goes in the fragment, even
    // with a JWT waiting on stdin.
    let (code, out, err) = w.run(&server, &args, JWT);
    assert_eq!(code, exit::OK, "{err}");
    assert_eq!(
        out.trim(),
        "https://player.example.app/player/intro?project=shop&start=1m30s&autoplay=1&muted=1&controls=0&color=ff5a1f"
    );
    assert!(!out.contains('#') && !out.contains(JWT));

    // With --jwt: from stdin, only after the '#'.
    args.action = VideosAction::Player {
        id: "intro".into(),
        options: PlayerOptions { jwt: true, ..options.clone() },
        player_host: None,
    };
    args.player_host_env = Some("player.example.app".into());
    let (code, out, err) = w.run(&server, &args, &format!("{JWT}\n"));
    assert_eq!(code, exit::OK, "{err}");
    let (before, fragment) = out.trim().split_once('#').unwrap();
    assert!(!before.contains(JWT) && !before.contains("jwt"), "{out}");
    assert_eq!(fragment, format!("jwt={JWT}"));
    assert!(!err.contains(JWT), "{err}");

    // Not a JWT: refused without repeating it.
    let (code, out, err) = w.run(&server, &args, "not-a-token\n");
    assert_eq!(code, exit::USAGE);
    assert!(out.is_empty() && !err.contains("not-a-token"), "{err}");

    // No player host known, or a URL instead of a host: refused before any request.
    let fresh = MockServer::start();
    let any = fresh.mock(|_, then| {
        then.status(500);
    });
    let w = world(&fresh);
    for host in [None, Some("https://player.example.app/x")] {
        let args = w.args(VideosAction::Player {
            id: "intro".into(),
            options: PlayerOptions::default(),
            player_host: host.map(str::to_string),
        });
        let (code, _, err) = w.run(&fresh, &args, "");
        assert_eq!(code, exit::USAGE, "{err}");
        assert!(err.contains("--player-host"), "{err}");
    }
    let bad = PlayerOptions { color: Some("red\"><script>".into()), ..PlayerOptions::default() };
    let args =
        w.args(VideosAction::Player { id: "intro".into(), options: bad, player_host: Some("p.example.app".into()) });
    assert_eq!(w.run(&fresh, &args, "").0, exit::USAGE);
    any.assert_calls(0);
}

#[test]
fn missing_capability_exit_3() {
    let server = MockServer::start();
    engine(&server, false);
    let list = server.mock(|when, then| {
        when.method(GET).path("/v1/videos");
        then.status(200).json_body(json!({"total": 0, "videos": []}));
    });
    let w = world(&server);
    let (code, _, err) = w.run(&server, &w.args(VideosAction::List), "");
    assert_eq!(code, exit::MISSING_CAPABILITIES, "{err}");
    assert!(err.contains("does not serve videos"), "{err}");
    list.assert_calls(0);
}

#[test]
fn list_and_json() {
    let server = MockServer::start();
    engine(&server, true);
    server.mock(|when, then| {
        when.method(GET).path("/v1/videos");
        then.status(200).json_body(json!({"total": 1, "videos": [
            {"$id": "intro", "name": "Intro", "duration": 125440,
             "renditions": [rendition("720p", "ready", 100, 1), rendition("1080p", "processing", 5, 0)]}
        ]}));
    });
    let w = world(&server);
    let (code, out, _) = w.run(&server, &w.args(VideosAction::List), "");
    assert_eq!(code, exit::OK);
    assert_eq!(out.trim(), "intro  Intro  2:05  1/2 renditions ready");
    let mut json = w.args(VideosAction::List);
    json.json = true;
    let (_, out, _) = w.run(&server, &json, "");
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["videos"][0]["$id"], "intro");
}

#[test]
fn doctor_prints_video_checks() {
    use zarpa_cli::commands::doctor::{DoctorArgs, run};
    let server = MockServer::start();
    let finding = |id: &str, sev: &str, target: &str, en: &str| {
        json!({"id": id, "key": format!("{id}:{target}"), "severity": sev, "target": target,
               "message": {"es": en, "en": en}, "fix": {"es": "f", "en": "f"}})
    };
    server.mock(move |when, then| {
        when.method(GET).path("/v1/zarpa/console/projects/shop/doctor");
        then.status(200).json_body(json!({"findings": [
            finding("video_public_source_private", "info", "intro", "public video from a private file"),
            finding("video_source_missing", "medium", "promo", "the source file is gone"),
            finding("video_profiles_upscale_only", "low", "profiles", "every profile upscales"),
            finding("video_encode_failed", "medium", "intro/r720", "an encode failed in the last 7 days"),
        ]}));
    });
    let w = world(&server);
    let env = CliEnv {
        token: Ok(Secret::new(format!("zat_{}", "v1".repeat(24)))),
        token_endpoint: None,
        endpoint: Some(server.base_url()),
        config_dir: Some(w.config.path().to_path_buf()),
        locale: Locale::En,
    };
    let args = DoctorArgs { dir: w.dir.clone(), project: None, endpoint: None, json: false, compat: false };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run(&args, env, &mut out, &mut err);
    let out = String::from_utf8(out).unwrap();
    // Video findings never block a deploy.
    assert_eq!(code, exit::OK, "{out}");
    for line in [
        "[medium] intro/r720: an encode failed in the last 7 days",
        "[medium] promo: the source file is gone",
        "[low] profiles: every profile upscales",
        "[info] intro: public video from a private file",
    ] {
        assert!(out.contains(line), "{line}\n{out}");
    }
    assert!(out.contains("doctor: 4 finding(s), 0 blocking"), "{out}");
}
