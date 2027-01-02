//! Why an action failed, inside this layer.

use anycomputer_protocol::v1;
use anycomputer_protocol::v1::error::Code;

/// The app can resume control. The CLI can't, so it has to be started again.
const RESUME: &str = "ask them to resume it in the anycomputer app or, without the app, to restart this MCP server \
    (in Claude Desktop: turn the anycomputer extension off and on again), then take a new screenshot";

/// Worded for the model to act on. Callers get it as a [`v1::Error`].
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("control of this computer is paused by the user; {RESUME}")]
    Paused,
    #[error("the user moved the mouse, so agent control was paused; {RESUME}")]
    Takeover,
    #[error("coordinate ({x}, {y}) is outside the screenshot ({width}x{height})")]
    OutOfBounds { x: i32, y: i32, width: u32, height: u32 },
    #[error("{0}")]
    InvalidArgument(String),
    #[error("refused: {0}")]
    Refused(String),
    #[error(
        "nothing was done, because the screen has changed at ({x}, {y}) since your last screenshot; take a new \
         screenshot, check that the target is still there, and try again"
    )]
    Changed { x: i32, y: i32 },
    #[error("screen capture failed: {0}")]
    Capture(String),
    #[error("input failed: {0}")]
    Input(String),
    #[error("the anycomputer version on this computer doesn't know this {0}; it may need an update")]
    Unsupported(&'static str),
}

impl From<Error> for v1::Error {
    fn from(error: Error) -> Self {
        let code = match error {
            Error::Paused => Code::Paused,
            Error::Takeover => Code::Takeover,
            Error::OutOfBounds { .. } => Code::OutOfBounds,
            Error::InvalidArgument(_) => Code::InvalidArgument,
            // A code of its own would be better, but the protocol is frozen.
            Error::Refused(_) | Error::Changed { .. } => Code::Refused,
            Error::Capture(_) => Code::CaptureFailed,
            Error::Input(_) => Code::InputFailed,
            Error::Unsupported(_) => Code::Unsupported,
        };
        Self { code: code.into(), message: error.to_string() }
    }
}
