//! Expose this computer as a computer-use target over MCP.
//!
//! * [`screen`]: capture and the screenshot <-> OS coordinate mapping.
//! * [`input`]: mouse and keyboard injection.
//! * [`controller`]: pause/resume, human-takeover detection, audit events.
//! * [`server`]: the MCP tools, named after Claude's computer-use actions.
//! * [`http`]: Streamable HTTP transport with bearer-token auth.

pub mod controller;
pub mod http;
pub mod input;
pub mod keys;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod screen;
pub mod server;
#[cfg(windows)]
pub mod windows;

pub use controller::{Controller, Event, PauseReason};
pub use screen::{DisplaySelector, ScreenshotBounds};
pub use server::{ActionGuard, ComputerUseServer, ServerOptions};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("control of this computer is paused by the user; ask them to resume it, then take a new screenshot")]
    Paused,
    #[error("the user moved the mouse, so agent control was paused; ask them to resume it, then take a new screenshot")]
    Takeover,
    #[error("coordinate ({x}, {y}) is outside the screenshot ({width}x{height})")]
    OutOfBounds { x: i32, y: i32, width: u32, height: u32 },
    #[error("{0}")]
    InvalidArgument(String),
    #[error("refused: {0}")]
    Refused(String),
    #[error("screen capture failed: {0}")]
    Capture(String),
    #[error("input failed: {0}")]
    Input(String),
}

impl Error {
    fn capture(e: impl std::fmt::Display) -> Self {
        Error::Capture(e.to_string())
    }
}
