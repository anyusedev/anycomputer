//! The safety layer: pause/resume, human-takeover detection, and an audit
//! stream of every action for the UI and logs.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tokio::sync::broadcast;

use crate::Error;

/// How far (logical px) the pointer may drift from where we left it before
/// we assume a human moved it.
const TAKEOVER_TOLERANCE: i32 = 3;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Event {
    Action { id: u64, at_ms: u64, action: &'static str, detail: String, outcome: Outcome },
    Paused { at_ms: u64, reason: PauseReason },
    Resumed { at_ms: u64 },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok,
    Blocked(String),
    Failed(String),
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PauseReason {
    /// The user paused from the UI, tray, or hotkey.
    User,
    /// The user moved the mouse while an agent was in control.
    Takeover,
}

pub struct Controller {
    paused: AtomicBool,
    takeover_detection: bool,
    /// Where we last put the pointer, in global logical coordinates.
    expected_pointer: Mutex<Option<(i32, i32)>>,
    next_id: AtomicU64,
    events: broadcast::Sender<Event>,
}

impl Controller {
    pub fn new(takeover_detection: bool) -> Self {
        let (events, _) = broadcast::channel(256);
        Self {
            paused: AtomicBool::new(false),
            takeover_detection,
            expected_pointer: Mutex::new(None),
            next_id: AtomicU64::new(1),
            events,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    pub fn pause(&self, reason: PauseReason) {
        if !self.paused.swap(true, Ordering::SeqCst) {
            tracing::warn!(?reason, "agent control paused");
            let _ = self.events.send(Event::Paused { at_ms: now_ms(), reason });
        }
    }

    pub fn resume(&self) {
        // Forget the old pointer position: the human has been using it.
        *self.expected_pointer.lock().unwrap() = None;
        if self.paused.swap(false, Ordering::SeqCst) {
            tracing::info!("agent control resumed");
            let _ = self.events.send(Event::Resumed { at_ms: now_ms() });
        }
    }

    /// Check an action may run. `pointer` is the current pointer position,
    /// used to notice a human taking over between agent actions.
    pub(crate) fn admit(&self, pointer: Option<(i32, i32)>) -> Result<(), Error> {
        if self.is_paused() {
            return Err(Error::Paused);
        }
        if self.takeover_detection {
            let expected = *self.expected_pointer.lock().unwrap();
            if let (Some((ex, ey)), Some((px, py))) = (expected, pointer)
                && ((ex - px).abs() > TAKEOVER_TOLERANCE || (ey - py).abs() > TAKEOVER_TOLERANCE)
            {
                self.pause(PauseReason::Takeover);
                return Err(Error::Takeover);
            }
        }
        Ok(())
    }

    /// Record where an action left the pointer.
    pub(crate) fn pointer_moved(&self, pos: (i32, i32)) {
        *self.expected_pointer.lock().unwrap() = Some(pos);
    }

    pub(crate) fn record(&self, action: &'static str, detail: String, outcome: Outcome) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        match &outcome {
            Outcome::Ok => tracing::info!(id, action, %detail, "action"),
            other => tracing::warn!(id, action, %detail, outcome = ?other, "action not completed"),
        }
        let _ = self.events.send(Event::Action { id, at_ms: now_ms(), action, detail, outcome });
    }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pause_blocks_and_resume_clears() {
        let c = Controller::new(true);
        c.admit(None).unwrap();
        c.pause(PauseReason::User);
        assert!(matches!(c.admit(None), Err(Error::Paused)));
        c.resume();
        c.admit(None).unwrap();
    }

    #[test]
    fn detects_takeover() {
        let c = Controller::new(true);
        c.pointer_moved((100, 100));
        c.admit(Some((101, 99))).unwrap();
        assert!(matches!(c.admit(Some((400, 300))), Err(Error::Takeover)));
        assert!(c.is_paused());
        c.resume();
        // After resume the old position is forgotten.
        c.admit(Some((400, 300))).unwrap();
    }

    #[test]
    fn takeover_detection_can_be_off() {
        let c = Controller::new(false);
        c.pointer_moved((0, 0));
        c.admit(Some((500, 500))).unwrap();
    }
}
