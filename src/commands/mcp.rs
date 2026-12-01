//! `zarpa mcp`: a stdio MCP server for agents that launch local servers
//! (Claude Code, Codex, Cursor). It is a bridge: every message read from
//! stdin (newline-delimited JSON-RPC) is forwarded unchanged to the engine's
//! remote endpoint (`POST <endpoint>/v1/zarpa/mcp`) with `ZARPA_TOKEN`, and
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
//!
//! Rules: the token comes only from `ZARPA_TOKEN` and is never written to
//! stdout or stderr; the endpoint is the one the user trusts (flag,
//! `ZARPA_ENDPOINT`, user config), never one a project file names; stdout
//! carries JSON-RPC messages only, one per line, and every log goes to
//! stderr.
use super::{CliEnv, trusted_endpoint};
use crate::endpoint::Endpoint;
use crate::exit;
use crate::http::{Http, Secret};
use crate::localscan;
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
/// Inline code the server takes (larger folders: a later `zarpa deploy`).
const MAX_FILES: usize = 50;
const MAX_BYTES: u64 = 256 * 1024;

/// The two local tools, as `tools/list` shows them.
pub fn local_tools() -> Vec<Value> {
    vec![
        json!({
            "name": DEPLOY_DIR,
            "description": "Deploy a function from a folder under the start directory (keys are scanned first; max 50 files, 256 KiB).",
            "inputSchema": {"type": "object", "properties": {
                "project": {"type": "string"},
                "id": {"type": "string", "description": "function id"},
                "dir": {"type": "string", "description": "relative folder"},
                "runtime": {"type": "string", "description": "new function: node-22|bun-1.3"},
                "entry": {"type": "string"},
                "commands": {"type": "string"}
            }, "required": ["project", "id", "dir"]}
        }),
        json!({
            "name": DOCTOR_LOCAL,
            "description": "Scan the start directory for Zarpa keys in files git or the browser can see.",
            "inputSchema": {"type": "object", "properties": {"dir": {"type": "string", "description": "relative folder, default ."}}}
        }),
    ]
}

/// One bridge: the engine, the token and what it learned from the client.
struct Bridge<'a> {
    http: Http,
    endpoint: Endpoint,
    token: Option<Secret>,
    start: PathBuf,
    /// The version a legacy client negotiated with `initialize`.
    legacy_version: Option<String>,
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
    let token = match env.token {
        Ok(t) => Some(t),
        Err(e) => {
            // Served anyway: every request gets this error, so the agent shows it.
            let _ = writeln!(err, "zarpa mcp: {e}");
            None
        }
    };
    let _ = writeln!(err, "zarpa mcp: bridging stdio to {}/v1/zarpa/mcp", endpoint.base());
    let mut b = Bridge { http: Http::new(), endpoint, token, start, legacy_version: None, err };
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
            if name == DEPLOY_DIR || name == DOCTOR_LOCAL {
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
                "ZARPA_TOKEN is not set (or is not an agent token): create one in the Zarpa console and export it."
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
            .flat_map(|(path, text)| {
                let lines = localscan::key_lines(text.as_str().unwrap_or_default().as_bytes());
                lines.into_iter().map(move |l| format!("{path}:{l}"))
            })
            .collect();
        if !found.is_empty() {
            return tool_error(
                id,
                modern,
                "key_in_files",
                &format!("Upload blocked: {} Zarpa key(s) in the files ({}).", found.len(), found[0]),
                "Remove the key from the files (keep it in .env.local or a function variable), then deploy again.",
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

/// The folder's files as `{path: text}`: never `.zarpa/` (credentials and
/// project state), `.env*`, `.git` or `node_modules`; no symlinks; text
/// only; at most 50 files and 256 KiB.
fn read_files(dir: &Path) -> Result<Map<String, Value>, String> {
    let mut out = Map::new();
    let mut total = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let mut entries: Vec<_> = std::fs::read_dir(&d).map_err(|e| e.to_string())?.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let name = e.file_name().to_string_lossy().to_string();
            if name == ".git" || name == "node_modules" || name == ".zarpa" || name.starts_with(".env") {
                continue;
            }
            let meta = std::fs::symlink_metadata(e.path()).map_err(|e| e.to_string())?;
            if meta.file_type().is_symlink() {
                return Err(format!("{name} is a symbolic link: deploy_dir uploads plain files only"));
            }
            if meta.is_dir() {
                stack.push(e.path());
                continue;
            }
            total += meta.len();
            if out.len() >= MAX_FILES || total > MAX_BYTES {
                return Err("The folder holds more than 50 files or 256 KiB.".into());
            }
            let rel = e.path().strip_prefix(dir).map_err(|e| e.to_string())?.to_string_lossy().replace('\\', "/");
            let text = std::fs::read_to_string(e.path()).map_err(|_| format!("{rel} is not a text file"))?;
            out.insert(rel, json!(text));
        }
    }
    if out.is_empty() {
        return Err("The folder has no files to deploy.".into());
    }
    Ok(out)
}
