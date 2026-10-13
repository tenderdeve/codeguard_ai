//! ACP client for hive seats: one agent subprocess per seat, JSON-RPC over
//! stdio, hand-rolled on tokio.

mod env;
mod log;
mod redact;

pub use env::{SCRUBBED_ENV, plan_env};
pub use log::FrameLog;
pub use redact::{REDACTED, redact_bearer, redact_value};
