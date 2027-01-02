//! The protocol between the MCP layer and the platform layer.
//!
//! It is defined in `proto/anycomputer/v1`, and the types in [`v1`] are
//! generated from there. [`Computer`] is the protobuf `ComputerService` as a
//! Rust trait. Its callers can't tell whether the computer is in the same
//! process, which gets the messages as they are, or at the other end of a
//! connection, where they arrive encoded.

use std::fmt;

/// Version 1 of the protocol.
// prost indents the lists in the schema's comments by one space too many.
#[allow(clippy::doc_overindented_list_items)]
pub mod v1 {
    include!(concat!(env!("OUT_DIR"), "/anycomputer.v1.rs"));
}

use v1::in_window::Action as InWindowAction;
use v1::perform_request::Action;
use v1::perform_response::Result as Outcome;
use v1::{Element, Image, PerformRequest, PerformResponse, Point, TypeText, Window};

/// The names of all actions in this version of the protocol.
pub const ACTIONS: &[&str] = include!(concat!(env!("OUT_DIR"), "/actions.rs"));

/// A computer that an agent can see and control.
#[async_trait::async_trait]
pub trait Computer: Send + Sync {
    /// Dropping the future cuts the action short.
    async fn perform(&self, request: PerformRequest) -> PerformResponse;
}

impl From<Action> for PerformRequest {
    fn from(action: Action) -> Self {
        Self { action: Some(action) }
    }
}

impl From<Outcome> for PerformResponse {
    fn from(result: Outcome) -> Self {
        Self { result: Some(result) }
    }
}

/// The same action, not in a window.
impl From<InWindowAction> for Action {
    fn from(action: InWindowAction) -> Self {
        match action {
            InWindowAction::Screenshot(a) => Action::Screenshot(a),
            InWindowAction::Click(a) => Action::Click(a),
            InWindowAction::Scroll(a) => Action::Scroll(a),
            InWindowAction::TypeText(a) => Action::TypeText(a),
            InWindowAction::PressKeys(a) => Action::PressKeys(a),
        }
    }
}

/// Without the text, as it may be private and this may end up in logs.
impl fmt::Debug for TypeText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "TypeText({} chars)", self.text.chars().count())
    }
}

/// Without the picture, for the same reason.
impl fmt::Debug for Image {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Image({}x{}, {} bytes of {})", self.width, self.height, self.data.len(), self.mime_type)
    }
}

/// Without the title, for the same reason.
impl fmt::Debug for Window {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Window({:?})", self.app)
    }
}

/// Without the name and the value, for the same reason.
impl fmt::Debug for Element {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Element({} {})", self.kind, self.id)
    }
}

/// In one line, for agents. The name and the value are quoted, as they are the
/// app's words.
impl fmt::Display for Element {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.id, self.kind)?;
        if !self.name.is_empty() {
            write!(f, " {:?}", self.name)?;
        }
        if !self.value.is_empty() {
            write!(f, " = {:?}", self.value)?;
        }
        if let Some(Point { x, y }) = self.at {
            write!(f, " at [{x}, {y}]")?;
        }
        if self.disabled {
            write!(f, " (disabled)")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use prost::Message;

    use super::*;

    #[test]
    fn debug_output_leaves_out_private_data() {
        let request = PerformRequest::from(Action::TypeText(TypeText { text: "pässword".into() }));
        let debug = format!("{request:?}");
        assert!(debug.contains("TypeText(8 chars)") && !debug.contains("ssword"), "{debug}");
    }

    /// What an older computer sees when a newer caller uses an action that was
    /// added later: no action, rather than another one or a decoding error.
    #[test]
    fn actions_from_the_future_arrive_as_none() {
        // Field 1000, holding an empty message.
        let request = PerformRequest::decode([0xc2, 0x3e, 0x00].as_slice()).unwrap();
        assert_eq!(request.action, None);
    }
}
