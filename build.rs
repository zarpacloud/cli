//! Embeds the agent files of `src/agents/files/` (the knowledge build's
//! output, listed in its `PIN`) for `zarpa agents install`.
use std::fmt::Write as _;
use std::path::Path;

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/agents/files");
    println!("cargo:rerun-if-changed=src/agents/files");
    let pin = std::fs::read_to_string(root.join("PIN")).expect("src/agents/files/PIN (vendor the knowledge build)");
    let mut out = String::from("/// Embedded agent files, in PIN order.\nstatic FILES: &[(&str, &[u8])] = &[\n");
    for line in pin.lines().filter(|l| !l.trim().is_empty()) {
        let (_, path) = line.split_once("  ").expect("PIN line: <sha256>  <path>");
        assert!(
            !path.contains("..") && !path.starts_with('/') && !path.contains('"') && !path.contains('\\'),
            "unexpected PIN path {path}"
        );
        println!("cargo:rerun-if-changed=src/agents/files/{path}");
        writeln!(
            out,
            "    ({path:?}, include_bytes!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/src/agents/files/{path}\"))),"
        )
        .unwrap();
    }
    out.push_str("];\n");
    let dest = Path::new(&std::env::var("OUT_DIR").unwrap()).join("agents_files.rs");
    std::fs::write(dest, out).unwrap();
}
