//! Why an action failed, inside this layer.

use anycomputer_protocol::v1;
use anycomputer_protocol::v1::error::Code;

/// Worded for the model to act on. Callers get it as a [`v1::Error`].
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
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
            Error::Refused(_) => Code::Refused,
            Error::Capture(_) => Code::CaptureFailed,
            Error::Input(_) => Code::InputFailed,
            Error::Unsupported(_) => Code::Unsupported,
        };
        Self { code: code.into(), message: error.to_string() }
    }
}
