//! Thin, zero-tokio `herdr-core` (`hc`) client for HerCode.
//!
//! Speaks `hc`'s 9-byte framed wire protocol over Unix domain socket using plain OS threads,
//! tracks live agent/terminal state via `events.subscribe`, and bridges attach byte streams
//! into `winc_pty::Terminal` so Winc's existing renderer draws persistent terminals unchanged.

#![allow(missing_docs)]

pub mod bridge;
pub mod cli;
pub mod client;
pub mod socket;
pub mod wire;

pub use bridge::{HcBridge, TerminalClient};
pub use client::{AgentInfo, AgentStatus, HcClient};
pub use socket::{discover_hc_binary, discover_socket, ensure_server_running};
