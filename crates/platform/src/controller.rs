//! The safety layer: pause/resume, human-takeover detection, and an audit
//! stream of every action for the UI and logs.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anycomputer_record::{Event as Entry, Record};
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
    activity: Mutex<Activity>,
    record: Option<Arc<Record>>,
}

/// What agents are doing, for a restart that must not interrupt them.
struct Activity {
    running: u32,
    /// When the last action ended, or the start if there was none.
    idle_since: Instant,
    /// Set while no new action may start: why, for the agent.
    held: Option<&'static str>,
}

/// An action that is being carried out. It ends when this is dropped.
pub(crate) struct Running<'a>(&'a Mutex<Activity>);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        let mut activity = self.0.lock().unwrap();
        activity.running -= 1;
        activity.idle_since = Instant::now();
    }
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
            activity: Mutex::new(Activity { running: 0, idle_since: Instant::now(), held: None }),
            record: None,
        }
    }

    /// Keep a record on disk. An action that it can't take is refused.
    pub fn with_record(mut self, record: Arc<Record>) -> Self {
        self.record = Some(record);
        self
    }

    pub(crate) fn recorder(&self) -> Option<&Record> {
        self.record.as_deref()
    }

    /// Note something that has already happened.
    fn note(&self, entry: Entry) {
        if let Some(Err(e)) = self.recorder().map(|r| r.add(&entry)) {
            tracing::error!("can't add to the record: {e}");
        }
    }

    /// Refuse new actions, for the reason given, if agents have done nothing
    /// for at least `idle`. Returns whether it did. Unlike a pause, this is for
    /// the app's own use, and doesn't show as one.
    pub fn hold_if_idle(&self, idle: Duration, why: &'static str) -> bool {
        let mut activity = self.activity.lock().unwrap();
        let hold = activity.running == 0 && activity.idle_since.elapsed() >= idle;
        if hold {
            activity.held = Some(why);
        }
        hold
    }

    /// Undo `hold_if_idle`.
    pub fn release_hold(&self) {
        self.activity.lock().unwrap().held = None;
    }

    /// Whether agents have done nothing for at least `idle`.
    pub fn is_idle(&self, idle: Duration) -> bool {
        let activity = self.activity.lock().unwrap();
        activity.running == 0 && activity.idle_since.elapsed() >= idle
    }

    /// Note that an action starts.
    pub(crate) fn begin(&self) -> Result<Running<'_>, Error> {
        let mut activity = self.activity.lock().unwrap();
        if let Some(why) = activity.held {
            return Err(Error::Refused(why.into()));
        }
        activity.running += 1;
        Ok(Running(&self.activity))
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
            let reason = match reason {
                PauseReason::User => "user",
                PauseReason::Takeover => "takeover",
            };
            self.note(Entry::Paused { reason: reason.into() });
        }
    }

    pub fn resume(&self) {
        // Forget the old pointer position: the human has been using it.
        self.forget_pointer();
        if self.paused.swap(false, Ordering::SeqCst) {
            tracing::info!("agent control resumed");
            let _ = self.events.send(Event::Resumed { at_ms: now_ms() });
            self.note(Entry::Resumed);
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

    /// Accept wherever the pointer is when the next action starts.
    pub(crate) fn forget_pointer(&self) {
        *self.expected_pointer.lock().unwrap() = None;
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
    fn holds_only_while_idle() {
        let c = Controller::new(true);
        let running = c.begin().unwrap();
        assert!(!c.hold_if_idle(Duration::ZERO, "updating"), "held during an action");
        drop(running);
        assert!(!c.hold_if_idle(Duration::from_secs(60), "updating"), "held right after an action");
        assert!(c.hold_if_idle(Duration::ZERO, "updating"));
        assert!(matches!(c.begin(), Err(Error::Refused(why)) if why == "updating"));
        c.release_hold();
        assert!(c.begin().is_ok());
    }

    #[test]
    fn takeover_detection_can_be_off() {
        let c = Controller::new(false);
        c.pointer_moved((0, 0));
        c.admit(Some((500, 500))).unwrap();
    }
}
