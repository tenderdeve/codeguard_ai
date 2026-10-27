//! `hive serve-mcp`: an MCP server over streamable HTTP that lets an outside
//! client (a desk, another agent) list and validate playbooks and start,
//! watch and cancel runs.

pub mod playbooks;
mod runs;
mod server;

pub use runs::{EVENTS_PAGE_CHARS, MAX_CHARS, MIN_CHARS, REPORT_CHARS, Runs, ServeConfig};
pub use server::{
    DEFAULT_PORT, HiveServer, ListenConfig, MIN_TOKEN_CHARS, ServeError, call_tool, router, tools,
};
