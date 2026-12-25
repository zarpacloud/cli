//! `zarpa mcp`: a stdio MCP server for agents that launch local servers
//! (Claude Code, Codex, Cursor). It is a bridge: every message read from
//! stdin (newline-delimited JSON-RPC) is forwarded unchanged to the engine's
//! remote endpoint (`POST <endpoint>/v1/zarpa/mcp`) with the agent token, and
//! the answer is written to stdout. One implementation of every tool lives
//! on the server; the bridge adds two that need the local disk:
//!
//! - `deploy_dir`: deploys a function from a folder under the directory the
//!   bridge started in (no `..`, no absolute path, no symlink leading out).
//!   It never takes `.zarpa/` (credentials, state), `.env*`, `.git` or
//!   `node_modules`, and the key scan reads exactly the files it uploads:
//!   one key in any of them blocks the upload. The files become the
//!   server's `fn op=deploy`, inline.
//! - `doctor_local`: that key scan alone.
//! - `link_dir`: `zarpa link` for a folder under the start directory. It
//!   only plans (`--dry-run --json`: nothing is written) unless `apply` is
//!   true; applying needs `project` and a login the bridge already has. It
//!   never starts a browser login: without one it answers with the
//!   relogin fix, for a person to run `zarpa login` in a terminal.
//! - `compat_scan`: `zarpa doctor --compat` on a folder, as compact JSON
//!   within a byte budget. The matrix is the trusted engine's
//!   (`GET /v1/zarpa/compat`, fetched once per bridge) when it answers,
//!   else the one embedded in the CLI; `m` says which.
//!
//! Rules: the token comes from `ZARPA_TOKEN`, else from the saved login of
//! `zarpa login` (so agent configs carry no token), and is never written to
//! stdout or stderr; the endpoint is the one the user trusts (flag,
//! `ZARPA_ENDPOINT`, user config), never one a project file names; stdout
//! carries JSON-RPC messages only, one per line, and every log goes to
//! stderr.
use super::{CliEnv, trusted_endpoint};
use crate::endpoint::Endpoint;
use crate::exit;
use crate::fixhint::Fix;
use crate::http::{Http, Secret};
use crate::localscan;
use crate::pack;
use serde_json::{Map, Value, json};
use std::io::{BufRead, Write};
use std::path::{Component, Path, PathBuf};

/// Parsed `zarpa mcp` flags.
#[derive(Debug, Clone, Default)]
pub struct McpArgs {
    pub endpoint: Option<String>,
    /// The start directory (default: the current one): `deploy_dir` and
    /// `doctor_local` read only below it.
    pub dir: Option<PathBuf>,
}

/// Names of the local tools.
pub const DEPLOY_DIR: &str = "deploy_dir";
pub const DOCTOR_LOCAL: &str = "doctor_local";
pub const LINK_DIR: &str = "link_dir";
pub const COMPAT_SCAN: &str = "compat_scan";
/// The most `compat_scan` answers with (findings past it are counted only).
pub const COMPAT_BUDGET: usize = 12 * 1024;
/// The most `link_dir` answers with before it drops the patch diffs.
const LINK_BUDGET: usize = 32 * 1024;
/// Inline code the server takes (larger folders: `zarpa deploy --functions`).
const INLINE_LIMITS: pack::Limits =
    pack::Limits { max_files: 50, max_bytes: 256 * 1024, describe: "50 files or 256 KiB" };

/// The local tools, as `tools/list` shows them.
pub fn local_tools() -> Vec<Value> {
    vec![
        json!({
            "name": DEPLOY_DIR,
            "description": "Deploy a function from a folder under the start directory (keys are scanned first; max 50 files, 256 KiB).",
            "inputSchema": {"type": "object", "properties": {
                "project": {"type": "string"},
                "id": {"type": "string", "description": "function id"},
                "dir": {"type": "string", "description": "relative folder"},
                "runtime": {"type": "string", "description": "new function: node-22|bun-1.5|bun-1.4|bun-1.4-browser|bun-1.3"},
                "entry": {"type": "string"},
                "commands": {"type": "string"}
            }, "required": ["project", "id", "dir"]}
        }),
        json!({
            "name": DOCTOR_LOCAL,
            "description": "Scan the start directory for Zarpa keys in files git or the browser can see.",
            "inputSchema": {"type": "object", "properties": {"dir": {"type": "string", "description": "relative folder, default ."}}}
        }),
        json!({
            "name": LINK_DIR,
            "description": "Plan zarpa link for a folder under the start directory (detection, config fixes, files it would write). With apply=true and project, link it (needs a login; never opens one).",
            "inputSchema": {"type": "object", "properties": {
                "dir": {"type": "string", "description": "relative folder, default ."},
                "project": {"type": "string", "description": "project id, required with apply"},
                "apply": {"type": "boolean", "description": "write the files and link; default false (plan only)"}
            }}
        }),
        json!({
            "name": COMPAT_SCAN,
            "description": "Scan a folder for Appwrite, Supabase and Firebase use: SDK versions, what Zarpa does not serve as is (file:line) and the migration plan. Compact JSON.",
            "inputSchema": {"type": "object", "properties": {"dir": {"type": "string", "description": "relative folder, default ."}}}
        }),
    ]
}

/// One bridge: the engine, the token and what it learned from the client.
struct Bridge<'a> {
    http: Http,
    endpoint: Endpoint,
    token: Option<Secret>,
    /// The environment the bridge started with (`link_dir` runs `link` in it).
    env: CliEnv,
    start: PathBuf,
    /// The version a legacy client negotiated with `initialize`.
    legacy_version: Option<String>,
    /// The compatibility matrix, fetched on the first `compat_scan`.
    matrix: Option<crate::compat::matrix::Matrix>,
    err: &'a mut dyn Write,
}

/// Runs the bridge until stdin ends. Returns the exit code.
pub fn run(args: &McpArgs, env: CliEnv, input: &mut dyn BufRead, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let endpoint = match trusted_endpoint(args.endpoint.as_deref(), &env) {
        Ok(t) => t.endpoint,
        Err(super::Failure(code, m)) => {
            let _ = writeln!(err, "zarpa mcp: {}", crate::term::text(&m));
            return code;
        }
    };
    let start = match args.dir.clone().map_or_else(std::env::current_dir, Ok).and_then(|d| d.canonicalize()) {
        Ok(d) => d,
        Err(e) => {
            let _ = writeln!(err, "zarpa mcp: cannot open the start directory: {e}");
            return exit::USAGE;
        }
    };
    let token = match env.token_for(&endpoint) {
        Ok(t) => Some(t),
        Err(e) => {
            // Served anyway: every request gets this error, so the agent shows it.
            let _ = writeln!(err, "zarpa mcp: {e}");
            None
        }
    };
    let _ = writeln!(err, "zarpa mcp: bridging stdio to {}/v1/zarpa/mcp", endpoint.base());
    let mut b = Bridge { http: Http::new(), endpoint, token, env, start, legacy_version: None, matrix: None, err };
    let mut line = String::new();
    loop {
        line.clear();
        match input.read_line(&mut line) {
            Ok(0) => return exit::OK,
            Ok(_) => {}
            Err(e) => {
                let _ = writeln!(b.err, "zarpa mcp: stdin: {e}");
                return exit::RUNTIME;
            }
        }
        let raw = line.trim();
        if raw.is_empty() {
            continue;
        }
        if let Some(reply) = b.handle(raw) {
            // One message per line; nothing else ever reaches stdout.
            if writeln!(out, "{}", reply).and_then(|_| out.flush()).is_err() {
                return exit::RUNTIME;
            }
        }
    }
}

fn rpc_error(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// A tool result with `text`.
fn tool_text(id: &Value, modern: bool, text: String, is_error: bool) -> Value {
    let mut result = json!({"content": [{"type": "text", "text": text}]});
    if is_error {
        result["isError"] = json!(true);
    }
    if modern {
        result["resultType"] = json!("complete");
    }
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

/// A tool error with a catalog fix: `{err, msg, fix, fixId}`.
fn tool_fix(id: &Value, modern: bool, err: &str, msg: &str, fix: &Fix) -> Value {
    let text = json!({"err": err, "msg": msg, "fix": fix.human(), "fixId": fix.id}).to_string();
    tool_text(id, modern, text, true)
}

/// A tool error result, `{err, msg, fix}` like the server's.
fn tool_error(id: &Value, modern: bool, err: &str, msg: &str, fix: &str) -> Value {
    let text = json!({"err": err, "msg": msg, "fix": fix}).to_string();
    let mut result = json!({"content": [{"type": "text", "text": text}], "isError": true});
    if modern {
        result["resultType"] = json!("complete");
    }
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

/// The `Mcp-Name` header value: plain ASCII as is, anything else in the
/// `=?base64?…?=` form.
fn header_name(v: &str) -> String {
    let plain = !v.is_empty()
        && v.bytes().all(|c| (0x20..0x7f).contains(&c))
        && v.trim() == v
        && !(v.starts_with("=?base64?") && v.ends_with("?="));
    if plain {
        return v.to_string();
    }
    use base64::Engine;
    format!("=?base64?{}?=", base64::engine::general_purpose::STANDARD.encode(v.as_bytes()))
}

impl Bridge<'_> {
    /// Answers one message (`None` for a notification).
    fn handle(&mut self, raw: &str) -> Option<Value> {
        let msg: Value = match serde_json::from_str(raw) {
            Ok(Value::Object(m)) => Value::Object(m),
            _ => return Some(rpc_error(&Value::Null, -32700, "Parse error: send one JSON-RPC object per line.")),
        };
        let id = msg.get("id").cloned();
        let method = msg["method"].as_str().unwrap_or("").to_string();
        if method == "tools/call" {
            let name = msg["params"]["name"].as_str().unwrap_or("");
            if [DEPLOY_DIR, DOCTOR_LOCAL, LINK_DIR, COMPAT_SCAN].contains(&name) {
                let id = id.unwrap_or(Value::Null);
                return Some(self.local_tool(&id, name, &msg));
            }
        }
        let answer = self.forward(raw, &msg);
        let id = id?;
        let mut answer = answer.unwrap_or_else(|m| rpc_error(&id, -32603, &m));
        if method == "tools/list"
            && let Some(tools) = answer["result"]["tools"].as_array_mut()
        {
            tools.extend(local_tools());
        }
        if method == "initialize" {
            self.legacy_version = answer["result"]["protocolVersion"].as_str().map(str::to_string);
        }
        Some(answer)
    }

    /// Sends `raw` unchanged to the engine; the JSON answer (`Null` for an
    /// accepted notification).
    fn forward(&mut self, raw: &str, msg: &Value) -> Result<Value, String> {
        let Some(token) = &self.token else {
            return Err(
                "Not logged in: run zarpa login in a terminal (or set ZARPA_TOKEN to an agent token), then restart \
                 this MCP server."
                    .into(),
            );
        };
        let method = msg["method"].as_str().unwrap_or("");
        let params = &msg["params"];
        let mut req = self
            .http
            .client()
            .post(format!("{}/v1/zarpa/mcp", self.endpoint.base()))
            .header("Authorization", format!("Bearer {}", token.expose()))
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .body(raw.to_string());
        if !method.is_empty() {
            req = req.header("Mcp-Method", header_name(method));
        }
        let version = params["_meta"]["io.modelcontextprotocol/protocolVersion"]
            .as_str()
            .map(str::to_string)
            .or_else(|| (method != "initialize").then(|| self.legacy_version.clone()).flatten());
        if let Some(v) = version {
            req = req.header("MCP-Protocol-Version", v);
        }
        let named = match method {
            "tools/call" | "prompts/get" => params["name"].as_str(),
            "resources/read" => params["uri"].as_str(),
            _ => None,
        };
        if let Some(n) = named {
            req = req.header("Mcp-Name", header_name(n));
        }
        let resp = req.send().map_err(|e| {
            let _ = writeln!(self.err, "zarpa mcp: cannot reach {}: {}", self.endpoint.base(), e.without_url());
            format!("Cannot reach the Zarpa engine at {}.", self.endpoint.base())
        })?;
        let status = resp.status().as_u16();
        let text = resp.text().unwrap_or_default();
        if text.trim().is_empty() {
            return if (200..300).contains(&status) {
                Ok(Value::Null)
            } else {
                Err(format!("The engine answered HTTP {status}."))
            };
        }
        match serde_json::from_str::<Value>(&text) {
            Ok(v) if v.is_object() => Ok(v),
            _ => Err(format!("The engine answered HTTP {status} without a JSON-RPC message.")),
        }
    }

    fn local_tool(&mut self, id: &Value, name: &str, msg: &Value) -> Value {
        let params = &msg["params"];
        let modern = params["_meta"]["io.modelcontextprotocol/protocolVersion"].is_string();
        let args = params["arguments"].as_object().cloned().unwrap_or_default();
        let dir = match self.inside(args.get("dir").and_then(Value::as_str).unwrap_or(".")) {
            Ok(d) => d,
            Err(m) => {
                return tool_error(
                    id,
                    modern,
                    "invalid_arg",
                    &m,
                    "Give a folder below the directory zarpa mcp started in.",
                );
            }
        };
        if name == LINK_DIR {
            return self.link_dir(id, modern, &dir, &args);
        }
        if name == COMPAT_SCAN {
            let endpoint = &self.endpoint;
            let matrix = self.matrix.get_or_insert_with(|| crate::compat::matrix::Matrix::for_endpoint(Some(endpoint)));
            let report = crate::compat::scan(&dir, matrix);
            return tool_text(id, modern, compact_report(&report, COMPAT_BUDGET), false);
        }
        if name == DOCTOR_LOCAL {
            let scan = localscan::scan(&dir, localscan::MAX_SCANNED_FILES);
            let findings: Vec<Value> = scan
                .findings
                .iter()
                .map(|f| json!({"path": f.path.display().to_string(), "line": f.line, "publicEnv": f.public_env}))
                .collect();
            let text = json!({"n": findings.len(), "f": findings, "truncated": scan.truncated}).to_string();
            let mut result = json!({"content": [{"type": "text", "text": text}]});
            if modern {
                result["resultType"] = json!("complete");
            }
            return json!({"jsonrpc": "2.0", "id": id, "result": result});
        }
        let files = match read_files(&dir) {
            Ok(f) => f,
            Err(m) => return tool_error(id, modern, "invalid_arg", &m, "Deploy a smaller folder of text files."),
        };
        // The scan reads exactly the files about to be uploaded, so the
        // two can never disagree on what leaves this machine.
        let found: Vec<String> = files
            .iter()
            .flat_map(|(path, text)| pack::hits_in(path, text.as_str().unwrap_or_default().as_bytes()))
            .collect();
        if !found.is_empty() {
            return tool_error(
                id,
                modern,
                "key_in_files",
                &format!("Upload blocked: {} secret(s) in the files ({}).", found.len(), found[0]),
                "Remove the secret from the files (keep it in .env.local or a function variable), then deploy again.",
            );
        }
        let mut a = Map::new();
        a.insert("op".into(), json!("deploy"));
        for k in ["project", "id", "runtime", "entry", "commands"] {
            if let Some(v) = args.get(k).filter(|v| v.is_string()) {
                a.insert(k.into(), v.clone());
            }
        }
        a.insert("files".into(), Value::Object(files));
        let mut call =
            json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": "fn", "arguments": a}});
        if modern {
            call["params"]["_meta"] = params["_meta"].clone();
        }
        let raw = call.to_string();
        self.forward(&raw, &call).unwrap_or_else(|m| rpc_error(id, -32603, &m))
    }

    /// `link_dir`: the link plan, or (with `apply`) the link itself.
    fn link_dir(&mut self, id: &Value, modern: bool, dir: &Path, args: &Map<String, Value>) -> Value {
        let apply = args.get("apply").and_then(Value::as_bool).unwrap_or(false);
        let project = args.get("project").and_then(Value::as_str).map(str::to_string);
        if apply {
            if project.is_none() {
                return tool_error(id, modern, "invalid_arg", "apply needs project", "Pass the project id to link.");
            }
            // Never a browser login from here: a person logs in in a terminal.
            if self.token.is_none() {
                let fix = Fix::of("token_expired", Some("zarpa login".into()));
                return tool_fix(id, modern, "not_logged_in", "Linking needs a login; this MCP server has none.", &fix);
            }
        }
        let link_args = super::link::LinkArgs {
            dir: dir.to_path_buf(),
            project,
            yes: apply,
            dry_run: !apply,
            json: true,
            endpoint: Some(self.endpoint.base().to_string()),
            interactive: false,
            login: super::login::LoginArgs { no_browser: true, ..Default::default() },
            ..Default::default()
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = super::link::run(&link_args, self.env.duplicate(), &mut out, &mut err);
        let line = String::from_utf8_lossy(&out).lines().rev().find(|l| l.starts_with('{')).unwrap_or("").to_string();
        let Ok(mut v) = serde_json::from_str::<Value>(&line) else {
            let msg = String::from_utf8_lossy(&err).lines().next().unwrap_or("zarpa link failed").to_string();
            return tool_error(id, modern, "link_failed", &crate::term::line(&msg), "Run zarpa link in a terminal.");
        };
        if v.to_string().len() > LINK_BUDGET
            && let Some(patches) = v["patches"].as_array_mut()
        {
            for p in patches.iter_mut().filter_map(Value::as_object_mut) {
                p.remove("unifiedDiff");
            }
            v["diffsOmitted"] = json!(true);
        }
        tool_text(id, modern, v.to_string(), code != exit::OK)
    }

    /// `rel` below the start directory: no absolute path, no `..`, and its
    /// real path (symlinks resolved) still inside.
    fn inside(&self, rel: &str) -> Result<PathBuf, String> {
        let p = Path::new(rel);
        if p.is_absolute()
            || p.components().any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
        {
            return Err(format!("{:?} must be a relative folder without ..", crate::term::line(rel)));
        }
        let real =
            self.start.join(p).canonicalize().map_err(|_| format!("{:?} does not exist", crate::term::line(rel)))?;
        if !real.starts_with(&self.start) || !real.is_dir() {
            return Err(format!("{:?} is not a folder inside the start directory", crate::term::line(rel)));
        }
        Ok(real)
    }
}

/// `report` as compact JSON of at most `budget` bytes: the SDKs, what
/// Zarpa does not serve as is (`[source, usage, file:line, status,
/// effort]`), a count of what works, the plan; findings past the budget
/// are counted in `more`.
pub fn compact_report(report: &crate::compat::Report, budget: usize) -> String {
    let sdks: Vec<Value> = report.sdks.iter().map(|s| json!([s.source, s.package, s.version, s.supported])).collect();
    let plan: Map<String, Value> = report.plan.iter().map(|p| (p.source.clone(), json!(p.steps))).collect();
    let ok = report.findings.iter().filter(|f| f.status == "supported").count();
    let all: Vec<Value> = report
        .findings
        .iter()
        .filter(|f| f.status != "supported")
        .map(|f| json!([f.source, f.usage, format!("{}:{}", f.file, f.line), f.status, f.effort]))
        .collect();
    let shape = |f: &[Value], plan: &Map<String, Value>, more: usize| {
        let mut v = json!({"m": report.matrix, "sdk": sdks, "ok": ok, "f": f, "plan": plan, "trunc": report.truncated});
        if more > 0 {
            v["more"] = json!(more);
        }
        v.to_string()
    };
    // Room for `,"more":N` and the empty list's brackets.
    let base = shape(&[], &plan, 0).len() + 24;
    let mut used = base;
    let mut kept = 0;
    for f in &all {
        let n = f.to_string().len() + 1;
        if used + n > budget {
            break;
        }
        used += n;
        kept += 1;
    }
    let text = shape(&all[..kept], &plan, all.len() - kept);
    if text.len() <= budget {
        return text;
    }
    // Too big even without findings: a plan this long is cut to its sources.
    let sources: Map<String, Value> = plan.keys().map(|k| (k.clone(), json!([]))).collect();
    let text = shape(&[], &sources, all.len());
    if text.len() <= budget {
        return text;
    }
    json!({"ok": ok, "more": all.len(), "trunc": true}).to_string()
}

/// The folder's files as `{path: text}`, read by [`pack::collect`] (so
/// never `.zarpa/`, `.env*`, `.git` or `node_modules`, no symlinks): text
/// only, at most 50 files and 256 KiB.
fn read_files(dir: &Path) -> Result<Map<String, Value>, String> {
    let files = pack::collect(dir, INLINE_LIMITS)?;
    if files.is_empty() {
        return Err("The folder has no files to deploy.".into());
    }
    let mut out = Map::new();
    for f in files {
        let text = String::from_utf8(f.bytes).map_err(|_| format!("{} is not a text file", f.path))?;
        out.insert(f.path, json!(text));
    }
    Ok(out)
}
