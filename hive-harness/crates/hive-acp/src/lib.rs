//! ACP client for hive seats: one agent subprocess per seat, JSON-RPC over
//! stdio, hand-rolled on tokio.

mod env;
mod log;
mod permission;
mod redact;
mod seat;

use std::ffi::OsString;
use std::path::Path;

pub use env::{SCRUBBED_ENV, plan_env};
pub use log::{FrameLog, Secrets};
pub use permission::{PermissionDecision, PermissionPolicy};
pub use redact::{REDACTED, redact_argv, redact_bearer, redact_value, redacted};
pub use seat::{AcpError, Seat, SeatConfig, SeatUpdate, SessionOptions, TurnResult};

/// `claude-agent-acp` from `PATH` when installed, else the latest from npx.
pub fn claude_command() -> Vec<String> {
    command_on_path("claude-agent-acp", std::env::var_os("PATH")).unwrap_or_else(|| {
        ["npx", "-y", "@agentclientprotocol/claude-agent-acp@latest"]
            .map(String::from)
            .to_vec()
    })
}

pub fn codex_command() -> Vec<String> {
    ["npx", "-y", "@agentclientprotocol/codex-acp"]
        .map(String::from)
        .to_vec()
}

fn command_on_path(name: &str, path: Option<OsString>) -> Option<Vec<String>> {
    std::env::split_paths(&path?)
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable(candidate))
        .map(|found| vec![found.display().to_string()])
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_installed_adapter_on_path_wins_and_a_missing_one_is_skipped() {
        let empty = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let adapter = bin.path().join("claude-agent-acp");
        std::fs::write(&adapter, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&adapter, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let both = std::env::join_paths([empty.path(), bin.path()]).unwrap();
        assert_eq!(
            command_on_path("claude-agent-acp", Some(both)),
            Some(vec![adapter.display().to_string()])
        );
        let none_installed = std::env::join_paths([empty.path()]).unwrap();
        assert_eq!(
            command_on_path("claude-agent-acp", Some(none_installed)),
            None
        );
        assert_eq!(command_on_path("claude-agent-acp", None), None);
    }
}
