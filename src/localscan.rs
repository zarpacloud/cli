//! Finds Zarpa keys and agent tokens where they must never be: in build
//! output that reaches the browser and in any file git could commit.
//!
//! Scanned: every file, all of `.next` included (prerendered HTML and RSC
//! payloads under `.next/server/app` are served as they are), except
//! `.git`, `node_modules`, `.next/cache`, symbolic links and
//! the private `.zarpa/credentials.json`.
//! In `.env*.local`, where keys belong, only `NEXT_PUBLIC_*` lines count:
//! Next.js sends those to every browser. Findings name the file and line,
//! never the key.
use crate::source::is_env_local;
use regex::bytes::Regex;
use serde::Serialize;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// Project keys and agent tokens (engine formats: prefix + 48 `[a-z0-9]`).
static KEY_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new("(zk|zat)_([a-z0-9]{48})").expect("key regex"));
/// Files larger than this are not read (media, archives).
pub const MAX_SCANNED_BYTES: u64 = 32 * 1024 * 1024;
/// Most files one scan reads (a scan started in a home folder stops here).
pub const MAX_SCANNED_FILES: usize = 100_000;
/// A real key body has many distinct characters; `zk_xxxx…` placeholders
/// in docs have few and are not keys.
const MIN_DISTINCT: usize = 8;

/// A key found in a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LocalFinding {
    /// Relative to the scanned folder.
    pub path: PathBuf,
    /// 1-based.
    pub line: usize,
    /// In a `NEXT_PUBLIC_*` line of a `.env*.local` file.
    pub public_env: bool,
}

/// Every key or token under `dir`, in path order.
pub fn scan_for_keys(dir: &Path) -> Vec<LocalFinding> {
    scan(dir, MAX_SCANNED_FILES).findings
}

/// A scan's result: the findings, and whether it stopped at the file limit
/// (then a clean result proves nothing and doctor says so).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scan {
    pub findings: Vec<LocalFinding>,
    pub truncated: bool,
}

/// Scans at most `max_files` files under `dir`.
pub fn scan(dir: &Path, max_files: usize) -> Scan {
    let mut findings = Vec::new();
    let mut budget = max_files;
    let truncated = walk(dir, dir, &mut findings, &mut budget);
    findings.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
    Scan { findings, truncated }
}

/// `.zarpa/credentials.json` (and its temp file) holds the seed logins and
/// the server key on purpose, private (0600, owned by the user) and
/// git-ignored. A copy that is not private (force-committed, then checked
/// out 0644) is scanned like any file.
fn private_zarpa_file(rel: &Path, path: &Path) -> bool {
    let named = rel == Path::new(".zarpa/credentials.json") || rel == Path::new(".zarpa/credentials.json.tmp");
    named && crate::envfile::Credentials::is_private_file(path)
}

/// The 1-based lines of `bytes` that hold a real key or token, wherever
/// they are (no `.env*.local` exception): what `zarpa mcp`'s `deploy_dir`
/// checks in every file it is about to upload.
pub fn key_lines(bytes: &[u8]) -> Vec<usize> {
    KEY_RE
        .captures_iter(bytes)
        .filter_map(|caps| {
            let (m, body) = (caps.get(0)?, caps.get(2)?);
            real_key(body.as_bytes()).then(|| bytes[..m.start()].iter().filter(|b| **b == b'\n').count() + 1)
        })
        .collect()
}

/// Tokens and private keys of other services that must never ship in an
/// upload, each with the kind named in a finding.
static SECRET_RES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    [
        (r"npm_[A-Za-z0-9]{36}", "npm token"),
        (r"gh[pousr]_[A-Za-z0-9]{36}", "GitHub token"),
        (r"github_pat_[A-Za-z0-9_]{22,}", "GitHub token"),
        (r"(AKIA|ASIA)[0-9A-Z]{16}", "AWS access key"),
        (r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY( BLOCK)?-----", "private key"),
    ]
    .into_iter()
    .map(|(re, kind)| (Regex::new(&format!(r"(^|[^A-Za-z0-9_]){re}")).expect("secret regex"), kind))
    .collect()
});

/// The 1-based lines of `bytes` holding a token or private key of another
/// service (npm, GitHub, AWS, PEM private keys), with its kind. Code
/// uploads (`crate::pack`) block on them like on Zarpa keys.
pub fn secret_lines(bytes: &[u8]) -> Vec<(usize, &'static str)> {
    let mut out: Vec<(usize, &'static str)> = SECRET_RES
        .iter()
        .flat_map(|(re, kind)| {
            re.find_iter(bytes).map(move |m| (bytes[..m.end()].iter().filter(|b| **b == b'\n').count() + 1, *kind))
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

fn real_key(body: &[u8]) -> bool {
    body.iter().collect::<BTreeSet<_>>().len() >= MIN_DISTINCT
}

/// Returns `true` when the file budget ran out before the walk finished.
fn walk(root: &Path, dir: &Path, out: &mut Vec<LocalFinding>, budget: &mut usize) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else { return false };
    for entry in entries.flatten() {
        if *budget == 0 {
            return true;
        }
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let rel = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
        if meta.is_dir() {
            if name == ".git" || name == "node_modules" || rel == Path::new(".next/cache") {
                continue;
            }
            if walk(root, &path, out, budget) {
                return true;
            }
        } else if meta.is_file() && meta.len() <= MAX_SCANNED_BYTES && !private_zarpa_file(&rel, &path) {
            *budget -= 1;
            let Ok(bytes) = std::fs::read(&path) else { continue };
            let env_local = is_env_local(&name);
            for caps in KEY_RE.captures_iter(&bytes) {
                let (Some(m), Some(body)) = (caps.get(0), caps.get(2)) else { continue };
                if !real_key(body.as_bytes()) {
                    continue;
                }
                let line_start = bytes[..m.start()].iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
                // dotenv (and Next.js) accept an optional `export ` before the name.
                let line = bytes[line_start..].trim_ascii_start();
                let line = line
                    .strip_prefix(b"export")
                    .filter(|r| r.first().is_some_and(u8::is_ascii_whitespace))
                    .map_or(line, <[u8]>::trim_ascii_start);
                let public_env = env_local && line.starts_with(b"NEXT_PUBLIC_");
                if env_local && !public_env {
                    continue;
                }
                let line = bytes[..m.start()].iter().filter(|b| **b == b'\n').count() + 1;
                out.push(LocalFinding { path: rel.clone(), line, public_env });
            }
        }
    }
    false
}

// ---------------------------------------------------------------- traffic

/// Images larger than this are reported (`site_large_images`).
pub const LARGE_IMAGE_BYTES: u64 = 500 * 1000;
/// Files smaller than this are never compressed when served.
const COMPRESS_MIN_BYTES: usize = 1024;
/// How many of the largest files the summary lists.
pub const TOP_FILES: usize = 5;

/// What the files of a site weigh, for its traffic: what every visit can
/// download.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct BytesSummary {
    pub files: usize,
    /// Every file, as stored.
    pub total: u64,
    /// What they weigh on the wire: text compressed (gzip, as the engine
    /// serves it), everything else as it is.
    pub compressed: u64,
    /// The largest files, largest first.
    pub top: Vec<(String, u64)>,
    /// Raster images over 500 KB, largest first.
    pub large_images: Vec<(String, u64)>,
    /// Video files served as plain files, largest first.
    pub videos: Vec<(String, u64)>,
    /// Source maps published with the site.
    pub sourcemaps: Vec<(String, u64)>,
}

fn ext(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default()
}

/// Text the engine compresses when it serves it.
fn compressible(path: &str) -> bool {
    matches!(
        ext(path).as_str(),
        "html"
            | "htm"
            | "css"
            | "js"
            | "mjs"
            | "cjs"
            | "json"
            | "map"
            | "svg"
            | "xml"
            | "txt"
            | "md"
            | "csv"
            | "webmanifest"
            | "vtt"
            | "m3u8"
            | "mpd"
            | "wasm"
            | "ico"
    )
}

/// Raster images (formats a browser decodes; `svg` is text).
fn image(path: &str) -> bool {
    matches!(ext(path).as_str(), "png" | "jpg" | "jpeg" | "gif" | "bmp" | "tif" | "tiff" | "webp" | "avif" | "heic")
}

fn video(path: &str) -> bool {
    matches!(ext(path).as_str(), "mp4" | "m4v" | "mov" | "webm" | "mkv" | "avi" | "ogv" | "mpeg" | "mpg" | "3gp")
}

fn gzip_len(bytes: &[u8]) -> u64 {
    use std::io::Write as _;
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(6));
    if enc.write_all(bytes).is_err() {
        return bytes.len() as u64;
    }
    enc.finish().map(|v| v.len() as u64).unwrap_or(bytes.len() as u64)
}

/// Sums up the files a site serves (`(path, bytes)`).
pub fn bytes_summary<'a>(files: impl IntoIterator<Item = (&'a str, &'a [u8])>) -> BytesSummary {
    let mut s = BytesSummary::default();
    let mut all: Vec<(String, u64)> = Vec::new();
    for (path, bytes) in files {
        let size = bytes.len() as u64;
        s.files += 1;
        s.total += size;
        s.compressed +=
            if compressible(path) && bytes.len() >= COMPRESS_MIN_BYTES { gzip_len(bytes).min(size) } else { size };
        all.push((path.to_string(), size));
        if image(path) && size > LARGE_IMAGE_BYTES {
            s.large_images.push((path.to_string(), size));
        }
        if video(path) {
            s.videos.push((path.to_string(), size));
        }
        if ext(path) == "map" {
            s.sourcemaps.push((path.to_string(), size));
        }
    }
    let by_size = |v: &mut Vec<(String, u64)>| v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    by_size(&mut all);
    all.truncate(TOP_FILES);
    s.top = all;
    by_size(&mut s.large_images);
    by_size(&mut s.videos);
    s.sourcemaps.sort();
    s
}

/// A traffic finding of the local scan (the engine doctor's ids).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrafficFinding {
    pub id: &'static str,
    /// `medium` or `low`: never blocking.
    pub severity: &'static str,
    pub target: String,
    /// `(es, en)`.
    pub message: (String, String),
    pub fix: (String, String),
}

fn listed(v: &[(String, u64)]) -> String {
    let shown: Vec<String> =
        v.iter().take(3).map(|(p, n)| format!("{p} ({})", crate::usage::bytes(*n as i64))).collect();
    let more = if v.len() > 3 { format!(" +{}", v.len() - 3) } else { String::new() };
    format!("{}{more}", shown.join(", "))
}

/// The findings of a summary: large images, video served as files,
/// published source maps. `root` names the folder in the target.
pub fn traffic_findings(root: &str, s: &BytesSummary) -> Vec<TrafficFinding> {
    let mut out = Vec::new();
    if !s.large_images.is_empty() {
        let l = listed(&s.large_images);
        out.push(TrafficFinding {
            id: "site_large_images",
            severity: "medium",
            target: root.to_string(),
            message: (
                format!("{} imagen(es) de más de 500 KB en el sitio: {l}. Cada visita las descarga y gasta tráfico.", s.large_images.len()),
                format!("{} image(s) over 500 KB in the site: {l}. Every visit downloads them and spends traffic.", s.large_images.len()),
            ),
            fix: (
                "Redúcelas al tamaño en que se muestran y conviértelas a WebP o AVIF (calidad 75), o súbelas a un bucket y usa la vista previa con width y output=webp.".into(),
                "Resize them to the size they are shown at and convert them to WebP or AVIF (quality 75), or put them in a bucket and use the preview with width and output=webp.".into(),
            ),
        });
    }
    if !s.videos.is_empty() {
        let l = listed(&s.videos);
        out.push(TrafficFinding {
            id: "video_served_as_file",
            severity: "medium",
            target: root.to_string(),
            message: (
                format!("El sitio sirve video como archivo: {l}. Cada reproducción descarga el archivo entero en su calidad original."),
                format!("The site serves video as plain files: {l}. Every play downloads the whole file at its original quality."),
            ),
            fix: (
                "Sácalo del sitio: súbelo a un bucket, crea un video con la API de video y reprodúcelo por streaming (HLS), que envía solo la calidad que cabe en la pantalla.".into(),
                "Take it out of the site: upload it to a bucket, create a video with the video API and play it by streaming (HLS), which sends only the quality that fits the screen.".into(),
            ),
        });
    }
    if !s.sourcemaps.is_empty() {
        let l = listed(&s.sourcemaps);
        out.push(TrafficFinding {
            id: "site_sourcemaps_public",
            severity: "low",
            target: root.to_string(),
            message: (
                format!("El sitio publica {} source map(s): {l}. Muestran tu código fuente y pesan.", s.sourcemaps.len()),
                format!("The site publishes {} source map(s): {l}. They show your source code and add weight.", s.sourcemaps.len()),
            ),
            fix: (
                "Desactívalos en el build de producción (Vite: build.sourcemap false; Next.js: productionBrowserSourceMaps false) o súbelos solo a tu servicio de errores.".into(),
                "Turn them off in the production build (Vite: build.sourcemap false; Next.js: productionBrowserSourceMaps false) or upload them only to your error service.".into(),
            ),
        });
    }
    out
}

/// The summary as `deploy` prints it: total, on the wire, the largest
/// files, then one line per finding. Paths are escaped.
pub fn render_summary(what: &str, s: &BytesSummary, out: &mut dyn std::io::Write) -> std::io::Result<()> {
    use crate::usage::bytes;
    writeln!(
        out,
        "{what}: {} file(s), {} ({} compressed on the wire)",
        s.files,
        bytes(s.total as i64),
        bytes(s.compressed as i64)
    )?;
    let top: Vec<String> =
        s.top.iter().map(|(p, n)| format!("{} {}", crate::term::line(p), bytes(*n as i64))).collect();
    if !top.is_empty() {
        writeln!(out, "  largest: {}", top.join(", "))?;
    }
    for f in traffic_findings(what, s) {
        writeln!(out, "  [{}] {}", f.severity, crate::term::line(&f.message.1))?;
        writeln!(out, "    fix: {}", crate::term::line(&f.fix.1))?;
    }
    Ok(())
}

/// The summary of a local folder of served files (dotfiles, `node_modules`
/// and `zarpa.json` left out, as a static upload leaves them out); `None`
/// when it is missing, empty or too large to read.
pub fn scan_served_folder(root: &Path) -> Option<BytesSummary> {
    if !root.is_dir() {
        return None;
    }
    let collected = crate::pack::collect_public(root, crate::pack::CODE_LIMITS).ok()?;
    if collected.files.is_empty() {
        return None;
    }
    Some(bytes_summary(collected.files.iter().map(|f| (f.path.as_str(), f.bytes.as_slice()))))
}
