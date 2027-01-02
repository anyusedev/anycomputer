//! The safety layer: pause/resume, human-takeover detection, and an audit
//! stream of every action for the UI and logs.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tokio::sync::broadcast;

use crate::Error;

/// How far (logical px) the pointer may drift from where we left it before
/// we assume a human moved it.
const TAKEOVER_TOLERANCE: i32 = 3;
/// How long after resuming the person may go on moving the mouse, such as away
/// from the button or the menu, before that counts as a takeover again.
const AFTER_RESUME: Duration = Duration::from_secs(3);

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
    control: Mutex<Control>,
    next_id: AtomicU64,
    events: broadcast::Sender<Event>,
    activity: Mutex<Activity>,
}

struct Control {
    /// Why agent control is paused, if it is.
    paused: Option<PauseReason>,
    takeover_detection: bool,
    /// Where we last put the pointer, in global logical coordinates.
    expected_pointer: Option<(i32, i32)>,
    /// When the person last resumed control.
    resumed: Option<Instant>,
}

/// What agents are doing, for a restart that must not interrupt them.
struct Activity {
    running: u32,
    /// Whether there was any action yet.
    started: bool,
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
            control: Mutex::new(Control { paused: None, takeover_detection, expected_pointer: None, resumed: None }),
            next_id: AtomicU64::new(1),
            events,
            activity: Mutex::new(Activity { running: 0, started: false, idle_since: Instant::now(), held: None }),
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

    /// Whether an agent is in the middle of a job: it isn't paused, and did
    /// something within the last `quiet`.
    pub fn is_working(&self, quiet: Duration) -> bool {
        !self.is_paused() && self.activity.lock().unwrap().started && !self.is_idle(quiet)
    }

    /// Note that an action starts.
    pub(crate) fn begin(&self) -> Result<Running<'_>, Error> {
        let mut activity = self.activity.lock().unwrap();
        if let Some(why) = activity.held {
            return Err(Error::Refused(why.into()));
        }
        activity.running += 1;
        activity.started = true;
        Ok(Running(&self.activity))
    }

    /// Whether to pause when a person moves the pointer between actions.
    /// Turning it off also ends a pause that it caused.
    pub fn set_takeover_detection(&self, on: bool) {
        let mut control = self.control.lock().unwrap();
        control.takeover_detection = on;
        // The person has been using the pointer to change this.
        control.expected_pointer = None;
        if !on && control.paused == Some(PauseReason::Takeover) {
            self.end_pause(control);
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    pub fn is_paused(&self) -> bool {
        self.pause_reason().is_some()
    }

    /// Why agent control is paused, if it is.
    pub fn pause_reason(&self) -> Option<PauseReason> {
        self.control.lock().unwrap().paused
    }

    /// If control is paused already, a pause by the user replaces one by a
    /// takeover, but not the other way round.
    pub fn pause(&self, reason: PauseReason) {
        self.start_pause(&mut self.control.lock().unwrap(), reason);
    }

    fn start_pause(&self, control: &mut Control, reason: PauseReason) {
        if control.paused.is_none() || (control.paused, reason) == (Some(PauseReason::Takeover), PauseReason::User) {
            control.paused = Some(reason);
            tracing::warn!(?reason, "agent control paused");
            let _ = self.events.send(Event::Paused { at_ms: now_ms(), reason });
        }
    }

    pub fn resume(&self) {
        let mut control = self.control.lock().unwrap();
        control.resumed = Some(Instant::now());
        self.end_pause(control);
    }

    fn end_pause(&self, mut control: MutexGuard<'_, Control>) {
        // Forget the old pointer position: the human has been using it.
        control.expected_pointer = None;
        if control.paused.take().is_some() {
            tracing::info!("agent control resumed");
            let _ = self.events.send(Event::Resumed { at_ms: now_ms() });
        }
    }

    /// Check an action may run. `pointer` is the current pointer position,
    /// used to notice a human taking over between agent actions.
    pub(crate) fn admit(&self, pointer: Option<(i32, i32)>) -> Result<(), Error> {
        let mut control = self.control.lock().unwrap();
        if control.paused.is_none()
            && control.takeover_detection
            && let (Some((ex, ey)), Some((px, py))) = (control.expected_pointer, pointer)
            && ((ex - px).abs() > TAKEOVER_TOLERANCE || (ey - py).abs() > TAKEOVER_TOLERANCE)
        {
            self.start_pause(&mut control, PauseReason::Takeover);
        }
        match control.paused {
            None => Ok(()),
            Some(PauseReason::User) => Err(Error::Paused),
            Some(PauseReason::Takeover) => Err(Error::Takeover),
        }
    }

    /// Record where an action left the pointer.
    pub(crate) fn pointer_moved(&self, pos: (i32, i32)) {
        let mut control = self.control.lock().unwrap();
        let just_resumed = control.resumed.is_some_and(|resumed| resumed.elapsed() < AFTER_RESUME);
        control.expected_pointer = (!just_resumed).then_some(pos);
    }

    /// Accept wherever the pointer is when the next action starts.
    pub(crate) fn forget_pointer(&self) {
        self.control.lock().unwrap().expected_pointer = None;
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
        // The agent keeps hearing why, not only the first time.
        assert!(matches!(c.admit(Some((400, 300))), Err(Error::Takeover)));
        c.resume();
        // After resume the old position is forgotten.
        c.admit(Some((400, 300))).unwrap();
    }

    #[test]
    fn the_person_may_move_on_after_resuming() {
        let c = Controller::new(true);
        c.pause(PauseReason::User);
        c.resume();
        c.pointer_moved((100, 100));
        c.admit(Some((400, 300))).unwrap();
        c.control.lock().unwrap().resumed = Instant::now().checked_sub(AFTER_RESUME);
        c.pointer_moved((100, 100));
        assert!(matches!(c.admit(Some((400, 300))), Err(Error::Takeover)));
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
    fn works_from_the_first_action_until_it_is_quiet_or_paused() {
        const QUIET: Duration = Duration::from_secs(60);
        let c = Controller::new(true);
        assert!(!c.is_working(QUIET), "working before the first action");
        let running = c.begin().unwrap();
        assert!(c.is_working(Duration::ZERO), "not working during an action");
        drop(running);
        assert!(c.is_working(QUIET), "not working right after an action");
        assert!(!c.is_working(Duration::ZERO), "working after the quiet time");
        c.pause(PauseReason::User);
        assert!(!c.is_working(QUIET), "working while paused");
        c.resume();
        assert!(c.is_working(QUIET), "not working after resuming");
    }

    #[test]
    fn takeover_detection_can_be_off() {
        let c = Controller::new(false);
        c.pointer_moved((0, 0));
        c.admit(Some((500, 500))).unwrap();
        // The person moved the pointer to turn it on, which is no takeover.
        c.set_takeover_detection(true);
        c.admit(Some((500, 500))).unwrap();
        c.pointer_moved((500, 500));
        assert!(matches!(c.admit(Some((0, 0))), Err(Error::Takeover)));
    }

    #[test]
    fn turning_takeover_detection_off_resumes_only_after_a_takeover() {
        let c = Controller::new(true);
        c.pointer_moved((0, 0));
        c.admit(Some((500, 500))).unwrap_err();
        c.set_takeover_detection(false);
        c.admit(Some((500, 500))).unwrap();

        c.set_takeover_detection(true);
        c.pointer_moved((0, 0));
        c.admit(Some((500, 500))).unwrap_err();
        c.pause(PauseReason::User);
        c.set_takeover_detection(false);
        assert!(matches!(c.admit(None), Err(Error::Paused)));
        c.pause(PauseReason::Takeover);
        assert_eq!(c.pause_reason(), Some(PauseReason::User));
    }
}
