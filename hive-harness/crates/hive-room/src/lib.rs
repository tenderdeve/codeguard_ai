//! The hive room: a shared, append-only transcript that seats reach as a
//! streamable HTTP MCP server. Each seat has its own bearer token; the token
//! decides who is posting and what that seat may read.

mod room;
mod server;

pub use room::{
    Concession, Event, Evidence, EvidenceCheck, MAX_BODY, PAGE_CHARS, POST_KINDS, PUBLIC_KINDS,
    Phase, PostExtra, Redactor, Room, Rules, normalize_target, render, same_target,
};
pub use server::{RoomServer, SeatId, call_tool, router, tools};
