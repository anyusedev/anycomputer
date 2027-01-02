//! Why an action failed, inside this layer.

use anycomputer_protocol::v1;
use anycomputer_protocol::v1::error::Code;

/// The app can resume control. A server without it can't, so it has to be started again.
const RESUME: &str = "ask them to resume it in the anycomputer app or, without the app, to restart this MCP server, \
    then take a new screenshot";

/// Worded for the model to act on. Callers get it as a [`v1::Error`].
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("control of this computer is paused by the user; {RESUME}")]
    Paused,
    #[error(
        "the user moved the mouse, so agent control was paused; {RESUME}. If they only moved it to approve \
        an action, they can choose \"Resume, and don't pause when I move the mouse\" in the app's window"
    )]
    Takeover,
    #[error(
        "coordinate ({x}, {y}) is outside the screenshot, which is {width}x{height} pixels; take a new screenshot and \
        use pixels of that image"
    )]
    OutOfBounds { x: i32, y: i32, width: u32, height: u32 },
    #[error("{0}")]
    InvalidArgument(String),
    #[error("refused: {0}")]
    Refused(String),
    #[error("screen capture failed: {0}")]
    Capture(String),
    #[error("input failed: {0}")]
    Input(String),
    #[error("the anycomputer version on this computer doesn't know this {0}; it may need an update")]
    Unsupported(&'static str),
    #[error("working in a window in the background isn't possible on this system yet; use the tools without a window")]
    NoBackground,
}

impl From<Error> for v1::Error {
    fn from(error: Error) -> Self {
        let code = match error {
            Error::Paused => Code::Paused,
            Error::Takeover => Code::Takeover,
            Error::OutOfBounds { .. } => Code::OutOfBounds,
            Error::InvalidArgument(_) => Code::InvalidArgument,
            Error::Refused(_) => Code::Refused,
            Error::Capture(_) => Code::CaptureFailed,
            Error::Input(_) => Code::InputFailed,
            Error::Unsupported(_) | Error::NoBackground => Code::Unsupported,
        };
        Self { code: code.into(), message: error.to_string() }
    }
}
