//! ACP client for hive seats: one agent subprocess per seat, JSON-RPC over
//! stdio, hand-rolled on tokio.

mod env;
mod log;
mod permission;
mod redact;
mod seat;

use std::path::PathBuf;

pub use env::{SCRUBBED_ENV, plan_env};
pub use log::{FrameLog, Secrets};
pub use permission::{PermissionDecision, check_workspace, tool_label, tool_paths};
pub use redact::{REDACTED, redact_argv, redact_bearer, redact_value, redacted};
pub use seat::{
    AcpError, PermissionPolicy, Seat, SeatConfig, SeatUpdate, SessionOptions, TurnResult,
};

const CLAUDE_ACP_CACHED: &str =
    ".npm/_npx/b555b4fead8494dc/node_modules/@agentclientprotocol/claude-agent-acp/dist/index.js";

/// `claude-agent-acp`, from the npx cache when present (skips npx's network check).
pub fn claude_command() -> Vec<String> {
    let cached = std::env::var_os("HOME").map(|home| PathBuf::from(home).join(CLAUDE_ACP_CACHED));
    match cached.filter(|p| p.exists()) {
        Some(path) => vec!["node".into(), path.display().to_string()],
        None => ["npx", "-y", "@agentclientprotocol/claude-agent-acp"]
            .map(String::from)
            .to_vec(),
    }
}

pub fn codex_command() -> Vec<String> {
    ["npx", "-y", "@agentclientprotocol/codex-acp"]
        .map(String::from)
        .to_vec()
}
