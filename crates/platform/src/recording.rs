//! How one action gets into the record on disk: an entry before it starts, and
//! one with what became of it.

use anycomputer_protocol::v1::Image;
use anycomputer_protocol::v1::perform_request::Action;
use anycomputer_protocol::v1::perform_response::Result as Answer;
use anycomputer_record::{Event, Outcome, Picture, Record};

use crate::{Error, audit};

/// An action that is in the record, but not yet what became of it. The default
/// is for when no record is kept.
#[derive(Default)]
pub(crate) struct Recording<'a>(Option<(&'a Record, u64)>);

impl<'a> Recording<'a> {
    /// Call this before the action starts. If it fails, the action must not
    /// happen. `before` is the screen, for an action that needs a picture.
    pub fn start(
        record: &'a Record,
        action: Option<&Action>,
        pointer: Option<(i32, i32)>,
        before: Option<Result<Image, Error>>,
    ) -> Result<Self, Error> {
        let (before, no_picture) = match before.map(|image| keep(record, &image.map_err(|e| e.to_string())?)) {
            None => (None, None),
            Some(Ok(picture)) => (Some(picture), None),
            Some(Err(why)) => (None, Some(why)),
        };
        let target = action.and_then(audit::target).map(|p| [p.x, p.y]);
        let at = target.or(pointer.map(Into::into).filter(|_| before.is_some()));
        let event = Event::Asked {
            action: action.map_or("unknown", audit::name).into(),
            detail: action.map(audit::detail).unwrap_or_default(),
            at,
            before,
            no_picture,
        };
        match record.add(&event) {
            Ok(n) => Ok(Self(Some((record, n)))),
            Err(e) => Err(Error::Refused(format!(
                "this action can't be added to the record on this computer, so it was not done ({e}); ask the user"
            ))),
        }
    }

    pub fn finish(&mut self, result: &Result<Answer, Error>) {
        let Some((record, _)) = self.0 else { return };
        let (outcome, by, message, saw) = match result {
            Ok(Answer::Image(image)) => match keep(record, image) {
                Ok(picture) => (Outcome::Done, None, String::new(), Some(picture)),
                Err(why) => (Outcome::Done, None, why, None),
            },
            Ok(_) => (Outcome::Done, None, String::new(), None),
            Err(e) => {
                let (outcome, by) = match e {
                    Error::Paused => (Outcome::Refused, Some("paused")),
                    Error::Takeover => (Outcome::Refused, Some("takeover")),
                    Error::Refused(_) => (Outcome::Refused, Some("anycomputer")),
                    Error::Unsupported(_) | Error::OutOfBounds { .. } => (Outcome::Refused, None),
                    Error::InvalidArgument(_) | Error::Capture(_) | Error::Input(_) => (Outcome::Failed, None),
                };
                let message = match e {
                    // It may repeat what the agent tried to type.
                    Error::InvalidArgument(_) => "the agent asked for something that doesn't exist".into(),
                    e => e.to_string(),
                };
                (outcome, by, message, None)
            }
        };
        self.answer(outcome, by, message, saw);
    }

    pub fn cancelled(&mut self) {
        self.answer(Outcome::Cancelled, None, String::new(), None);
    }

    fn answer(&mut self, outcome: Outcome, by: Option<&str>, message: String, saw: Option<Picture>) {
        let Some((record, asked)) = self.0.take() else { return };
        // It has happened already. If this doesn't work, neither will the entry
        // for the next action, so that one is refused.
        if let Err(e) = record.add(&Event::Answered { asked, outcome, by: by.map(Into::into), message, saw }) {
            tracing::error!("can't add to the record: {e}");
        }
    }
}

fn keep(record: &Record, image: &Image) -> Result<Picture, String> {
    record.keep_picture(&image.data, &image.mime_type, image.width, image.height).map_err(|e| e.to_string())
}
