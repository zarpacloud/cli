//! `zarpa videos`: the project's videos from the terminal.
//!
//! - `list`, `get <id>`: the videos and one line per rendition.
//! - `create <bucket>/<file> [--profiles 360p,720p] [--output cmaf]`: a video
//!   from a stored file, then one rendition per profile (queued; the engine
//!   encodes them in the background).
//! - `renditions <id> [--add 480p]`: queues more, then one compact line per rendition
//!   (`720p cmaf ready 4.2MB`, `1080p cmaf processing 37%`).
//! - `captions add <id> <file.vtt|.srt> --lang spa`: uploads the file to a
//!   bucket (the video's own by default), then creates the caption from it.
//! - `player <id>`: the hosted player's address; `--jwt` reads a JWT (hidden
//!   prompt or stdin, never an argument) and puts it in the fragment
//!   (`#jwt=`), which browsers never send to a server.
//! - `delete <id>`: asks first; `--yes` for scripts, exit 2 without it when
//!   nobody can answer.
//!
//! Profiles are never created here: agent keys cannot change profiles,
//! and a profile is a project-wide choice made in the console. A preset
//! name that the project lacks is answered with its exact numbers, so the
//! person can create it in the console.
use super::{CliEnv, Failure, finish, project_target, runtime, usage};
use crate::capabilities;
use crate::console::{ConsoleApi, seg};
use crate::exit;
use crate::http::{ApiError, Secret};
use crate::project::{KeySource, Method, ProjectApi};
use crate::term;
use rand::Rng;
use regex::Regex;
use serde_json::{Value, json};
use std::io::{BufRead, Read, Write};
use std::path::PathBuf;
use std::sync::LazyLock;

/// The capability an engine announces when it serves videos.
pub const CAPABILITY: &str = "videos";
/// Environment variable naming the hosted player's host (the engine's own
/// setting has the same name).
pub const PLAYER_HOST_ENV: &str = "ZARPA_VIDEO_PLAYER_HOST";
/// The largest caption file accepted (the engine's limit).
pub const MAX_CAPTION_BYTES: u64 = 2 * 1024 * 1024;
/// The largest JWT read for `player --jwt`.
const MAX_JWT_BYTES: u64 = 4096;
/// Rendition outputs the engine encodes.
pub const OUTPUTS: [&str; 3] = ["hls", "dash", "cmaf"];

/// A named rendition preset: size and bit rates (kbps).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Preset {
    pub name: &'static str,
    pub width: u32,
    pub height: u32,
    pub video_kbps: u32,
    pub audio_kbps: u32,
}

/// The six presets of the console, smallest first. 360p, 720p and 1080p are
/// the profiles every project starts with (same ids, same numbers).
pub const PRESETS: [Preset; 6] = [
    Preset { name: "360p", width: 640, height: 360, video_kbps: 800, audio_kbps: 96 },
    Preset { name: "480p", width: 854, height: 480, video_kbps: 1400, audio_kbps: 128 },
    Preset { name: "720p", width: 1280, height: 720, video_kbps: 2800, audio_kbps: 128 },
    Preset { name: "1080p", width: 1920, height: 1080, video_kbps: 5000, audio_kbps: 192 },
    Preset { name: "1440p", width: 2560, height: 1440, video_kbps: 8000, audio_kbps: 192 },
    Preset { name: "2160p", width: 3840, height: 2160, video_kbps: 14000, audio_kbps: 192 },
];

/// The preset called `name` (`720p`, `720P`).
pub fn preset(name: &str) -> Option<Preset> {
    PRESETS.iter().copied().find(|p| p.name.eq_ignore_ascii_case(name))
}

/// An Appwrite id: at most 36 of `a-z A-Z 0-9 . - _`, not starting with a
/// special character.
static UID_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,35}$").expect("uid regex"));
/// `start`: seconds, `1m30s`-style or `1:02:03` (the player's own forms).
static START_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:\d{1,6}|(?:\d{1,3}h)?(?:\d{1,4}m)?(?:\d{1,6}s)?|\d{1,4}:\d{2}(?::\d{2})?)$").expect("start regex")
});
static COLOR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:[0-9a-fA-F]{3}|[0-9a-fA-F]{6})$").expect("color regex"));
/// A host name with an optional port; no scheme, path or user.
static HOST_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)*(?::\d{1,5})?$")
        .expect("host regex")
});
/// A JWT: three base64url parts.
static JWT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+$").expect("jwt regex"));

/// Hosted player options (the player's query parameters).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlayerOptions {
    pub start: Option<String>,
    pub autoplay: bool,
    pub muted: bool,
    pub r#loop: bool,
    /// Hide the controls (they show by default).
    pub no_controls: bool,
    pub color: Option<String>,
    /// Read a JWT and put it in the fragment.
    pub jwt: bool,
}

/// What to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VideosAction {
    List,
    Get {
        id: String,
    },
    Create {
        /// `<bucket>/<file>`.
        source: String,
        id: Option<String>,
        name: Option<String>,
        profiles: Vec<String>,
        output: String,
    },
    /// The video's renditions; `add` queues more first.
    Renditions {
        id: String,
        add: Vec<String>,
        output: String,
    },
    CaptionsAdd {
        id: String,
        file: PathBuf,
        lang: String,
        name: Option<String>,
        bucket: Option<String>,
        default: bool,
    },
    Player {
        id: String,
        options: PlayerOptions,
        player_host: Option<String>,
    },
    Delete {
        id: String,
    },
}

/// Parsed flags.
#[derive(Debug, Clone)]
pub struct VideosArgs {
    pub action: VideosAction,
    pub dir: PathBuf,
    pub project: Option<String>,
    pub endpoint: Option<String>,
    pub json: bool,
    /// `delete --yes`.
    pub yes: bool,
    /// Someone can answer a question on the terminal (`delete`).
    pub interactive: bool,
    /// Stdin is a terminal: `player --jwt` prompts with the echo off.
    pub tty: bool,
    /// `ZARPA_VIDEO_PLAYER_HOST`.
    pub player_host_env: Option<String>,
}

pub fn run(args: &VideosArgs, env: CliEnv, input: &mut dyn BufRead, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let result = videos(args, env, input, out, err);
    finish("videos", result, err)
}

fn check_id(what: &str, id: &str) -> Result<(), Failure> {
    if UID_RE.is_match(id) {
        Ok(())
    } else {
        Err(usage(format!(
            "{what} {:?} is not an id: at most 36 letters, digits, '.', '-' or '_', starting with a letter or digit",
            term::line(id)
        )))
    }
}

/// An engine error with its `Fix:` line when the engine sent one.
fn engine(what: &str, e: &ApiError) -> Failure {
    match e.fix_line() {
        Some(fix) => Failure(exit::RUNTIME, format!("{what}: {e}\n{fix}")),
        None => Failure(exit::RUNTIME, format!("{what}: {e}")),
    }
}

/// Checks the flags that need no engine, before any request.
fn check_flags(args: &VideosArgs) -> Result<(), Failure> {
    match &args.action {
        VideosAction::List => Ok(()),
        VideosAction::Get { id } | VideosAction::Delete { id } => check_id("video", id),
        VideosAction::Renditions { id, add, output } => {
            check_id("video", id)?;
            check_profiles(add, output)
        }
        VideosAction::Create { source, id, profiles, output, .. } => {
            split_source(source)?;
            if let Some(id) = id {
                check_id("video", id)?;
            }
            check_profiles(profiles, output)
        }
        VideosAction::CaptionsAdd { id, file, lang, bucket, .. } => {
            check_id("video", id)?;
            if let Some(b) = bucket {
                check_id("bucket", b)?;
            }
            caption_kind(file)?;
            if lang.is_empty() || lang.len() > 8 || !lang.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                return Err(usage("--lang is a language code such as spa, eng or por"));
            }
            Ok(())
        }
        VideosAction::Player { id, options, player_host } => {
            check_id("video", id)?;
            player_host_of(player_host.as_deref(), args.player_host_env.as_deref())?;
            check_player_options(options)
        }
    }
}

fn check_profiles(profiles: &[String], output: &str) -> Result<(), Failure> {
    for p in profiles {
        check_id("profile", p)?;
    }
    if !OUTPUTS.contains(&output) {
        return Err(usage(format!("--output must be one of hls, dash, cmaf (not {:?})", term::line(output))));
    }
    Ok(())
}

/// Queues one rendition per profile (a preset name in any case is its id).
fn queue(api: &ProjectApi, video: &str, profiles: &[String], output: &str) -> Result<Vec<Value>, Failure> {
    let path = format!("/videos/{}/renditions", seg(video).map_err(|e| usage(e.message))?);
    let mut queued = Vec::new();
    for p in profiles {
        let profile = preset(p).map_or(p.clone(), |x| x.name.to_string());
        let r = api
            .call(Method::POST, &path, &json!({"profileId": profile, "output": output}))
            .map_err(|e| rendition_error(video, &profile, &e))?;
        queued.push(r);
    }
    Ok(queued)
}

/// `<bucket>/<file>` as its two ids.
fn split_source(source: &str) -> Result<(String, String), Failure> {
    let (bucket, file) =
        source.split_once('/').ok_or_else(|| usage(format!("{:?} is not <bucket>/<file>", term::line(source))))?;
    check_id("bucket", bucket)?;
    check_id("file", file)?;
    Ok((bucket.to_string(), file.to_string()))
}

/// `vtt` or `srt`, from the file's extension.
fn caption_kind(file: &std::path::Path) -> Result<&'static str, Failure> {
    match file.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("vtt") => Ok("vtt"),
        Some("srt") => Ok("srt"),
        _ => Err(usage(format!(
            "{}: captions are WebVTT (.vtt) or SubRip (.srt) files",
            term::line(&file.display().to_string())
        ))),
    }
}

/// The player host: `--player-host`, else `ZARPA_VIDEO_PLAYER_HOST`.
fn player_host_of(flag: Option<&str>, env: Option<&str>) -> Result<String, Failure> {
    let raw = flag.or(env).map(str::trim).filter(|h| !h.is_empty()).ok_or_else(|| {
        usage(format!(
            "the hosted player's host is not known here: pass --player-host <host> or set {PLAYER_HOST_ENV} \
             (the console's video page shows the player address)"
        ))
    })?;
    let host = raw.to_ascii_lowercase();
    if !HOST_RE.is_match(&host) {
        return Err(usage(format!(
            "--player-host {:?} is not a host name (no https://, no path): e.g. player.example.com",
            term::line(raw)
        )));
    }
    Ok(host)
}

fn check_player_options(o: &PlayerOptions) -> Result<(), Failure> {
    if let Some(s) = &o.start
        && (s.is_empty() || !START_RE.is_match(s))
    {
        return Err(usage("--start is seconds (90), minutes and seconds (1m30s) or a clock time (1:02:03)"));
    }
    if let Some(c) = &o.color
        && !COLOR_RE.is_match(c.trim_start_matches('#'))
    {
        return Err(usage("--color is 3 or 6 hex digits, such as ff5a1f"));
    }
    Ok(())
}

/// The hosted player's address. The JWT, when given, goes only in the
/// fragment: browsers never send it to a server and the player removes it
/// from the address bar at once.
pub fn player_url(host: &str, project: &str, video: &str, o: &PlayerOptions, jwt: Option<&Secret>) -> String {
    let enc = |s: &str| url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>();
    let mut url = format!(
        "https://{host}/player/{}?project={}",
        crate::endpoint::segment(video).unwrap_or_default(),
        enc(project)
    );
    if let Some(s) = &o.start {
        url.push_str(&format!("&start={}", enc(s)));
    }
    for (on, name) in [(o.autoplay, "autoplay"), (o.muted, "muted"), (o.r#loop, "loop")] {
        if on {
            url.push_str(&format!("&{name}=1"));
        }
    }
    if o.no_controls {
        url.push_str("&controls=0");
    }
    if let Some(c) = &o.color {
        url.push_str(&format!("&color={}", c.trim_start_matches('#').to_ascii_lowercase()));
    }
    if let Some(j) = jwt {
        url.push_str(&format!("#jwt={}", enc(j.expose())));
    }
    url
}

/// Reads the JWT for `player --jwt`: a hidden prompt on a terminal, else
/// stdin. Never an argument (shell history, process lists).
fn read_jwt(args: &VideosArgs, input: &mut dyn BufRead, err: &mut dyn Write) -> Result<Secret, Failure> {
    let raw = if args.tty {
        let _ = err.flush();
        rpassword::prompt_password("JWT of the viewer (typing is hidden): ")
            .map_err(|e| usage(format!("cannot read the JWT from the terminal ({e}); pipe it on stdin instead")))?
    } else {
        let mut buf = Vec::new();
        input
            .take(MAX_JWT_BYTES + 1)
            .read_to_end(&mut buf)
            .map_err(|e| usage(format!("cannot read the JWT from stdin: {e}")))?;
        if buf.len() as u64 > MAX_JWT_BYTES {
            return Err(usage("the JWT is too long"));
        }
        String::from_utf8(buf).map_err(|_| usage("the JWT is not text"))?
    };
    let jwt = raw.trim();
    if !JWT_RE.is_match(jwt) {
        // The value is never repeated.
        return Err(usage(
            "that is not a JWT (three base64url parts joined by dots): create one for the viewer with account.createJWT()",
        ));
    }
    Ok(Secret::new(jwt))
}

/// `y` (or `yes`) on the next line of `input`.
fn confirm(question: &str, input: &mut dyn BufRead, err: &mut dyn Write) -> bool {
    let _ = write!(err, "{question} [y/N] ");
    let _ = err.flush();
    let mut line = String::new();
    input.read_line(&mut line).is_ok() && matches!(line.trim(), "y" | "Y" | "yes")
}

/// `12.3MB`-style sizes (decimal units).
pub fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if n < 1000 {
        return format!("{n}B");
    }
    let mut v = n as f64 / 1000.0;
    let mut i = 0;
    while v >= 1000.0 && i < UNITS.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    format!("{v:.1}{}", UNITS[i])
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

/// One compact line per rendition: `720p cmaf ready 4.2MB`,
/// `1080p cmaf processing 37%`, `480p hls failed: <error>`.
pub fn rendition_line(r: &Value) -> String {
    let profile = match s(r, "profileId") {
        "" => s(r, "name"),
        p => p,
    };
    let status = s(r, "status");
    let tail = match status {
        "ready" => human_bytes(r.get("size").and_then(Value::as_u64).unwrap_or(0)),
        "failed" => term::line(s(r, "error")),
        _ => format!("{}%", r.get("progress").and_then(Value::as_u64).unwrap_or(0)),
    };
    let sep = if status == "failed" { ": " } else { " " };
    term::line(&format!("{profile} {} {status}{sep}{tail}", s(r, "output")))
}

/// `1:02:03` or `2:05` from milliseconds.
fn duration(ms: u64) -> String {
    let t = ms / 1000;
    let (h, m, sec) = (t / 3600, (t / 60) % 60, t % 60);
    if h > 0 { format!("{h}:{m:02}:{sec:02}") } else { format!("{m}:{sec:02}") }
}

/// A random id for an uploaded caption file.
fn caption_file_id() -> String {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::rng();
    let tail: String = (0..16).map(|_| char::from(CHARS[rng.random_range(0..CHARS.len())])).collect();
    format!("caption-{tail}")
}

fn print_json(out: &mut dyn Write, v: &Value) -> Result<(), Failure> {
    writeln!(out, "{v}").map_err(runtime)
}

fn videos(
    args: &VideosArgs,
    env: CliEnv,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<i32, Failure> {
    // Everything that needs no engine is checked before any request.
    check_flags(args)?;
    let target = project_target(&args.dir, args.endpoint.as_deref(), args.project.as_deref(), &env)?;
    let token = env.token_for(&target.endpoint).map_err(|e| usage(format!("{e:#}")))?;
    let caps = capabilities::fetch_with_warnings(&target.endpoint, err).map_err(runtime)?;
    if !caps.features.contains(CAPABILITY) {
        return Err(Failure(
            exit::MISSING_CAPABILITIES,
            format!("the engine at {} does not serve videos", target.endpoint),
        ));
    }
    let console = ConsoleApi::new(target.endpoint.clone(), token);
    let api = ProjectApi::new(
        target.endpoint.clone(),
        target.project.clone(),
        KeySource::Session(console, target.project.clone()),
    );
    let io = |e: std::io::Error| runtime(e);
    let video_path =
        |id: &str| -> Result<String, Failure> { Ok(format!("/videos/{}", seg(id).map_err(|e| usage(e.message))?)) };
    match &args.action {
        VideosAction::List => {
            let list = api.get_query("/videos", &[]).map_err(|e| engine("listing videos", &e))?;
            if args.json {
                return print_json(out, &list).map(|_| exit::OK);
            }
            let items = list.get("videos").and_then(Value::as_array).cloned().unwrap_or_default();
            if items.is_empty() {
                writeln!(out, "no videos (create one with zarpa videos create <bucket>/<file>)").map_err(io)?;
            }
            for v in &items {
                let rs = v.get("renditions").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
                let ready = rs.iter().filter(|r| s(r, "status") == "ready").count();
                writeln!(
                    out,
                    "{}  {}  {}  {ready}/{} renditions ready",
                    term::line(s(v, "$id")),
                    term::line(s(v, "name")),
                    duration(v.get("duration").and_then(Value::as_u64).unwrap_or(0)),
                    rs.len()
                )
                .map_err(io)?;
            }
        }
        VideosAction::Get { id } => {
            let v = api
                .get_opt(&video_path(id)?)
                .map_err(|e| engine(&format!("video {id}"), &e))?
                .ok_or_else(|| runtime(format!("video {} does not exist (or you may not read it)", term::line(id))))?;
            if args.json {
                return print_json(out, &v).map(|_| exit::OK);
            }
            writeln!(out, "video {} ({})", term::line(s(&v, "$id")), term::line(s(&v, "name"))).map_err(io)?;
            writeln!(out, "  source: {}/{}", term::line(s(&v, "bucketId")), term::line(s(&v, "fileId"))).map_err(io)?;
            let (w, h) = (
                v.get("width").and_then(Value::as_u64).unwrap_or(0),
                v.get("height").and_then(Value::as_u64).unwrap_or(0),
            );
            if w > 0 {
                writeln!(out, "  {w}x{h}, {}", duration(v.get("duration").and_then(Value::as_u64).unwrap_or(0)))
                    .map_err(io)?;
            }
            writeln!(out, "  timeline: {}", term::line(s(&v, "timelineStatus"))).map_err(io)?;
            for r in v.get("renditions").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]) {
                writeln!(out, "  {}", rendition_line(r)).map_err(io)?;
            }
        }
        VideosAction::Renditions { id, add, output } => {
            for r in queue(&api, id, add, output)? {
                if !args.json {
                    writeln!(out, "queued: {}", rendition_line(&r)).map_err(io)?;
                }
            }
            let list = api
                .get_query(&format!("{}/renditions", video_path(id)?), &[])
                .map_err(|e| engine(&format!("video {id}"), &e))?;
            if args.json {
                return print_json(out, &list).map(|_| exit::OK);
            }
            let items = list.get("renditions").and_then(Value::as_array).cloned().unwrap_or_default();
            if items.is_empty() {
                writeln!(out, "no renditions (add some with zarpa videos create … --profiles 720p)").map_err(io)?;
            }
            for r in &items {
                writeln!(out, "{}", rendition_line(r)).map_err(io)?;
            }
        }
        VideosAction::Create { source, id, name, profiles, output } => {
            let (bucket, file) = split_source(source)?;
            let mut body = json!({"videoId": id.as_deref().unwrap_or("unique()"), "bucketId": bucket, "fileId": file});
            if let Some(n) = name {
                body["name"] = json!(n);
            }
            let video = api.call(Method::POST, "/videos", &body).map_err(|e| engine("creating the video", &e))?;
            let vid = s(&video, "$id").to_string();
            if vid.is_empty() {
                return Err(runtime("the engine answered without the video's id"));
            }
            let renditions = queue(&api, &vid, profiles, output).map_err(|Failure(code, m)| {
                Failure(code, format!("video {} was created, but {m}", term::line(&vid)))
            })?;
            if args.json {
                return print_json(out, &json!({"video": video, "renditions": renditions})).map(|_| exit::OK);
            }
            writeln!(out, "video {} created from {}/{}", term::line(&vid), term::line(&bucket), term::line(&file))
                .map_err(io)?;
            for r in &renditions {
                writeln!(out, "  queued: {}", rendition_line(r)).map_err(io)?;
            }
            writeln!(out, "  follow the encoding with zarpa videos renditions {}", term::line(&vid)).map_err(io)?;
        }
        VideosAction::CaptionsAdd { id, file, lang, name, bucket, default } => {
            let kind = caption_kind(file)?;
            let shown = term::line(&file.display().to_string());
            let meta = std::fs::metadata(file).map_err(|e| usage(format!("cannot read {shown}: {e}")))?;
            if meta.len() > MAX_CAPTION_BYTES {
                return Err(usage(format!(
                    "{shown} is larger than {} MB, the caption limit",
                    MAX_CAPTION_BYTES / 1024 / 1024
                )));
            }
            let bytes = std::fs::read(file).map_err(|e| usage(format!("cannot read {shown}: {e}")))?;
            if std::str::from_utf8(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes)).is_err() {
                return Err(usage(format!("{shown} is not UTF-8 text")));
            }
            let bucket = match bucket {
                Some(b) => b.clone(),
                None => {
                    let v = api
                        .get_opt(&video_path(id)?)
                        .map_err(|e| engine(&format!("video {id}"), &e))?
                        .ok_or_else(|| runtime(format!("video {} does not exist", term::line(id))))?;
                    s(&v, "bucketId").to_string()
                }
            };
            let file_name = file.file_name().and_then(|n| n.to_str()).unwrap_or("captions").to_string();
            let file_id = caption_file_id();
            api.upload_file(&bucket, &file_id, &file_name, &bytes, &[])
                .map_err(|e| engine(&format!("uploading {shown} to bucket {bucket}"), &e))?;
            let caption_name = name.clone().unwrap_or_else(|| lang.clone());
            let caption = api
                .call(
                    Method::POST,
                    &format!("{}/captions", video_path(id)?),
                    &json!({"bucketId": bucket, "fileId": file_id, "name": caption_name, "language": lang,
                            "default": default}),
                )
                .map_err(|e| engine(&format!("adding the caption to video {id}"), &e))?;
            if args.json {
                return print_json(out, &caption).map(|_| exit::OK);
            }
            writeln!(
                out,
                "caption {} ({kind}, {}) added to video {}: {}",
                term::line(s(&caption, "$id")),
                term::line(lang),
                term::line(id),
                term::line(s(&caption, "status"))
            )
            .map_err(io)?;
        }
        VideosAction::Player { id, options, player_host } => {
            let host = player_host_of(player_host.as_deref(), args.player_host_env.as_deref())?;
            // The video must exist and be readable with this project's keys.
            api.get_opt(&video_path(id)?)
                .map_err(|e| engine(&format!("video {id}"), &e))?
                .ok_or_else(|| runtime(format!("video {} does not exist", term::line(id))))?;
            let jwt = if options.jwt { Some(read_jwt(args, input, err)?) } else { None };
            let url = player_url(&host, &target.project, id, options, jwt.as_ref());
            if args.json {
                return print_json(out, &json!({"url": url})).map(|_| exit::OK);
            }
            writeln!(out, "{}", term::line(&url)).map_err(io)?;
            if jwt.is_some() {
                let _ = writeln!(err, "note: the address holds the viewer's JWT; share it only with that viewer");
            }
        }
        VideosAction::Delete { id } => {
            if !args.yes {
                if !args.interactive {
                    return Err(usage(format!(
                        "deleting video {} removes its renditions and captions: pass --yes to confirm",
                        term::line(id)
                    )));
                }
                let q = format!(
                    "Delete video {} with its renditions and captions? (the source file stays)",
                    term::line(id)
                );
                if !confirm(&q, input, err) {
                    writeln!(out, "nothing deleted").map_err(io)?;
                    return Ok(exit::OK);
                }
            }
            let answer =
                api.delete_answer(&video_path(id)?).map_err(|e| engine(&format!("deleting video {id}"), &e))?;
            let approval = answer.as_ref().map(|a| s(a, "approvalId").to_string()).filter(|a| !a.is_empty());
            if args.json {
                return print_json(out, &json!({"deleted": approval.is_none(), "approvalId": approval}))
                    .map(|_| exit::OK);
            }
            match approval {
                Some(a) => writeln!(
                    out,
                    "deleting video {} waits for a person's approval in the console (approval {})",
                    term::line(id),
                    term::line(&a)
                ),
                None => writeln!(out, "video {} deleted", term::line(id)),
            }
            .map_err(io)?;
        }
    }
    Ok(exit::OK)
}

/// A refused rendition, with the preset's exact numbers when the project
/// lacks that profile.
fn rendition_error(video: &str, profile: &str, e: &ApiError) -> Failure {
    let what = format!("video {video}: rendition {profile}");
    if e.status == 404
        && e.kind == "video_profile_not_found"
        && let Some(p) = preset(profile)
    {
        return Failure(
            exit::RUNTIME,
            format!(
                "{what}: this project has no {} profile. Create it in the console (Videos > Profiles) with \
                 {}x{}, video {} kbps, audio {} kbps, codec h264; then run zarpa videos renditions {video} --add {}",
                p.name, p.width, p.height, p.video_kbps, p.audio_kbps, p.name
            ),
        );
    }
    engine(&what, e)
}
