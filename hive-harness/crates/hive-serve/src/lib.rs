//! `hive serve-mcp`: an MCP server over streamable HTTP that lets an outside
//! client (a desk, another agent) list and validate playbooks and start,
//! watch and cancel runs.

pub mod playbooks;
mod runs;

pub use runs::{EVENTS_PAGE_CHARS, MAX_CHARS, MIN_CHARS, REPORT_CHARS, Runs, ServeConfig};
