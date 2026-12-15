//! Library half of the `zarpa` CLI: the binary in `main.rs` only parses
//! arguments and dispatches here, so tests exercise production code.
pub mod agents;
pub mod apply;
pub mod auth;
pub mod capabilities;
pub mod commands;
pub mod compat;
pub mod console;
pub mod detect;
pub mod endpoint;
pub mod envfile;
pub mod fixes;
pub mod fixhint;
pub mod git;
pub mod http;
pub mod import;
pub mod interrupt;
pub mod locale;
pub mod localscan;
pub mod manifest;
pub mod mode;
pub mod pack;
pub mod project;
pub mod proof;
pub mod seed;
pub mod source;
pub mod subdomain;
pub mod term;
pub mod unpack;
pub mod usage;
pub mod vars;

/// Process exit codes, shared by every command.
pub mod exit {
    /// Success.
    pub const OK: i32 = 0;
    /// Runtime error (network, engine, IO) or blocking `doctor` findings.
    pub const RUNTIME: i32 = 1;
    /// Bad usage or an invalid manifest.
    pub const USAGE: i32 = 2;
    /// The engine lacks capabilities the template requires.
    pub const MISSING_CAPABILITIES: i32 = 3;
    /// Applying the schema would need a destructive change.
    pub const SCHEMA_CONFLICT: i32 = 4;
}
