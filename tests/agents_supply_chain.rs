//! Supply chain: the bare `zarpa` npm package is not ours, so nothing the
//! CLI installs for an agent may run it through npx, in shell text
//! (`npx zarpa`, `npx -y zarpa`, `npx --yes zarpa`) or in the JSON/array
//! form of an MCP config (the package after `-y`/`--yes`, after `npx`, or
//! first in `args`; the installed binary itself is fine). Scans every
//! embedded agent file and the MCP arguments the CLI writes.
use regex::Regex;
use zarpa_cli::agents::{self, CLAUDE_MCP_ARGS, CODEX_MCP_ADD, CODEX_MCP_ARGS, MCP_ARGS};

fn unscoped() -> Vec<Regex> {
    [
        r"npx\s+(?:(?:-y|--yes)\s+)?zarpa(?:[^\w@/-]|$)",
        r#"["'](?:-y|--yes)["']\s*,\s*["']zarpa["']"#,
        r#"["']npx["']\s*,\s*["']zarpa["']"#,
        r#"["']?args["']?\s*:\s*\[\s*["']zarpa["']"#,
    ]
    .iter()
    .map(|p| Regex::new(p).unwrap())
    .collect()
}

fn runs_unscoped(text: &str) -> bool {
    unscoped().iter().any(|re| re.is_match(text))
}

#[test]
fn the_scanner_catches_every_unscoped_form() {
    for bad in [
        "npx zarpa mcp",
        "npx -y zarpa",
        "npx --yes zarpa login",
        r#""args": ["-y", "zarpa", "mcp"]"#,
        "['-y', 'zarpa']",
        r#""args": ["zarpa", "mcp"]"#,
        "['npx', 'zarpa']",
    ] {
        assert!(runs_unscoped(bad), "missed: {bad}");
    }
    for good in [
        "npx @zarpa/cli mcp",
        r#""args": ["-y", "@zarpa/cli", "mcp"]"#,
        r#""zarpa": {"command": "npx"}"#,
        "npx zarpa-other",
        // The installed binary is fine.
        r#"["zarpa", "mcp"]"#,
        r#"{"command": "zarpa", "args": ["mcp"]}"#,
    ] {
        assert!(!runs_unscoped(good), "flagged: {good}");
    }
}

#[test]
fn embedded_agent_files_never_run_the_unscoped_package() {
    let files = agents::embedded();
    assert!(!files.is_empty());
    let bad: Vec<&str> = files
        .iter()
        .filter(|(_, bytes)| runs_unscoped(&String::from_utf8_lossy(bytes)))
        .map(|(path, _)| *path)
        .collect();
    assert!(bad.is_empty(), "these agent files run the unscoped npm package `zarpa`: {bad:?}");
}

#[test]
fn mcp_configs_run_the_scoped_cli() {
    assert_eq!(MCP_ARGS, ["-y", "@zarpa/cli", "mcp"]);
    let json = serde_json::json!({"command": "npx", "args": MCP_ARGS}).to_string();
    for text in [json, CODEX_MCP_ADD.to_string(), CODEX_MCP_ARGS.join(" "), CLAUDE_MCP_ARGS.join(" ")] {
        assert!(!runs_unscoped(&text), "{text}");
        assert!(text.contains("@zarpa/cli"), "{text}");
    }
}
