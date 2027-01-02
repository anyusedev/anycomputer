//! The computer this process runs on.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anycomputer_protocol::v1::perform_request::Action;
use anycomputer_protocol::v1::perform_response::Result as Outcome;
use anycomputer_protocol::v1::{
    Button, CursorPosition, Done, HoldKeys, Info, LeftDrag, LeftMouseDown, LeftMouseUp, MouseMove, PerformRequest,
    PerformResponse, Point, PressKeys, Region, ScrollDirection, TypeText, Zoom,
};
use anycomputer_protocol::{ACTIONS, Computer};
use enigo::{Axis, Direction, Key};
use tokio::sync::Mutex;

use crate::controller::{self, Controller};
use crate::input::Input;
use crate::keys;
use crate::os::{Current, Os};
use crate::screen::{DisplaySelector, Screen, ScreenshotBounds};
use crate::{Error, audit};

const MAX_CLICKS: u32 = 3;
const MAX_SCROLL: u32 = 50;
const MAX_HOLD_SECS: f64 = 10.0;

/// Lets the embedding app veto actions, e.g. so an agent can't operate the
/// app's own window (and with it the pause button or the token).
pub trait ActionGuard: Send + Sync {
    /// Called with the global logical point a pointer action will hit.
    fn check_pointer(&self, _point: (i32, i32)) -> Result<(), String> {
        Ok(())
    }
    /// Called before keys are pressed or text is typed.
    fn check_keyboard(&self) -> Result<(), String> {
        Ok(())
    }
}

/// Controls this machine's screen, mouse and keyboard.
pub struct LocalComputer {
    screen: Screen,
    input: Input,
    controller: Arc<Controller>,
    guard: Option<Arc<dyn ActionGuard>>,
    /// Held while an action runs, so that two of them never mix.
    turn: Mutex<()>,
    /// Refuse to click where the screen has changed since the agent's last look.
    check_changes: bool,
    /// When an action that may change the screen last ended.
    last_input: std::sync::Mutex<Option<Instant>>,
}

impl LocalComputer {
    /// On macOS the process's main dispatch queue must be serviced (an app
    /// event loop, or `dispatch_main` on the main thread): key presses look up
    /// the keyboard layout there, and fail after a timeout otherwise.
    pub fn new(
        display: DisplaySelector,
        bounds: ScreenshotBounds,
        controller: Arc<Controller>,
        guard: Option<Arc<dyn ActionGuard>>,
    ) -> Self {
        Current::prepare_process();
        Self {
            screen: Screen::new(display, bounds),
            input: Input::default(),
            controller,
            guard,
            turn: Mutex::new(()),
            check_changes: true,
            last_input: std::sync::Mutex::default(),
        }
    }

    /// Whether to refuse to click where the screen has changed since the
    /// agent's last look. On unless this turns it off.
    pub fn check_changes(mut self, on: bool) -> Self {
        self.check_changes = on;
        self
    }

    /// Call this before the process exits, so that the keyboard is left as it
    /// was. Cuts the current action short and refuses any others.
    pub fn close(&self) {
        self.input.close();
    }

    fn guard_pointer(&self, point: (i32, i32)) -> Result<(), Error> {
        Current::check_pointer_target(point)?;
        match &self.guard {
            Some(g) => g.check_pointer(point).map_err(Error::Refused),
            None => Ok(()),
        }
    }

    fn guard_keyboard(&self) -> Result<(), Error> {
        Current::check_keyboard_target()?;
        match &self.guard {
            Some(g) => g.check_keyboard().map_err(Error::Refused),
            None => Ok(()),
        }
    }

    /// Fail if what is at this logical point isn't what the agent saw there.
    /// What only flickers, such as a text cursor, gets a few chances.
    async fn check_unchanged(&self, point: (i32, i32)) -> Result<(), Error> {
        const RETRY_AFTER_MS: [u64; 3] = [80, 200, 400];
        /// How long apps get to show what the action before this one did.
        const SETTLE: Duration = Duration::from_millis(150);
        if !self.check_changes {
            return Ok(());
        }
        let start = Instant::now();
        let last_input = *self.last_input.lock().unwrap();
        if let Some(at) = last_input {
            tokio::time::sleep(SETTLE.saturating_sub(at.elapsed())).await;
        }
        let mut tries = RETRY_AFTER_MS.into_iter();
        let changed = loop {
            if !self.screen.target_changed(point)? {
                break false;
            }
            let Some(wait) = tries.next() else { break true };
            tokio::time::sleep(Duration::from_millis(wait)).await;
        };
        let (took, retries) = (start.elapsed().as_micros() as u64, RETRY_AFTER_MS.len() - tries.len());
        tracing::info!(took, retries, changed, "compared the target with the last look");
        if !changed {
            return Ok(());
        }
        let (x, y) = self.screen.map()?.locate(point.0, point.1).unwrap_or(point);
        Err(Error::Changed { x, y })
    }

    /// Resolve where a pointer action will land (a screenshot coordinate, or
    /// the current pointer), check it with the guard, and move there.
    /// `presses` says whether a button will go down there.
    async fn aim(&self, at: Option<Point>, presses: bool) -> Result<(), Error> {
        let target = match at {
            Some(Point { x, y }) => self.screen.map()?.to_logical(x, y)?,
            None => self.input.location().await?,
        };
        self.guard_pointer(target)?;
        if presses {
            self.check_unchanged(target).await?;
        }
        if at.is_some() {
            self.move_to(target).await?;
        }
        Ok(())
    }

    async fn move_to(&self, target: (i32, i32)) -> Result<(), Error> {
        self.input.move_to(target.0, target.1).await?;
        self.controller.pointer_moved(target);
        self.screen.touched(target);
        Ok(())
    }

    /// Note where the pointer is after an action that may have moved it.
    async fn sync_pointer(&self) {
        if let Ok(pos) = self.input.location().await {
            self.controller.pointer_moved(pos);
        }
    }

    async fn left_button(&self, direction: Direction, at: Option<Point>) -> Result<Outcome, Error> {
        // Always let the button go: refusing that would leave it stuck.
        self.aim(at, direction == Direction::Press).await?;
        self.input.button(enigo::Button::Left, direction).await?;
        self.sync_pointer().await;
        Ok(Outcome::Done(Done {}))
    }

    /// Carry out an action that the controller has admitted.
    async fn run(&self, action: Option<Action>) -> Result<Outcome, Error> {
        Current::check_desktop()?;
        match check(action)? {
            Action::Screenshot(_) => {
                let image = self.screen.screenshot()?;
                if let Ok(pointer) = self.input.location().await {
                    self.screen.touched(pointer);
                }
                return Ok(Outcome::Image(image));
            }
            Action::Zoom(Zoom { region }) => {
                let Region { left, top, right, bottom } = region.ok_or_else(|| missing("region"))?;
                return Ok(Outcome::Image(self.screen.zoom([left, top, right, bottom])?));
            }
            Action::GetInfo(_) => return Ok(info()),
            Action::GetCursorPosition(_) => {
                let (x, y) = self.input.location().await?;
                let point = self.screen.map()?.locate(x, y).map(|(x, y)| Point { x, y });
                return Ok(Outcome::CursorPosition(CursorPosition { point }));
            }
            Action::Click(click) => {
                let button = mouse_button(click.button())?;
                let modifiers = parse_modifiers(&click.modifiers)?;
                self.aim(click.at, true).await?;
                self.input.click(button, click.count, modifiers).await?;
                self.sync_pointer().await;
            }
            Action::MouseMove(MouseMove { to }) => {
                let to = to.ok_or_else(|| missing("coordinate"))?;
                let target = self.screen.map()?.to_logical(to.x, to.y)?;
                self.move_to(target).await?;
            }
            Action::LeftDrag(LeftDrag { from, to }) => {
                let to = to.ok_or_else(|| missing("coordinate"))?;
                let map = self.screen.map()?;
                let from = match from {
                    Some(Point { x, y }) => map.to_logical(x, y)?,
                    None => self.input.location().await?,
                };
                let to = map.to_logical(to.x, to.y)?;
                self.guard_pointer(from)?;
                self.guard_pointer(to)?;
                self.check_unchanged(from).await?;
                self.check_unchanged(to).await?;
                self.input.drag(from, to).await?;
                self.controller.pointer_moved(to);
                self.screen.touched(from);
                self.screen.touched(to);
            }
            Action::LeftMouseDown(LeftMouseDown { at }) => return self.left_button(Direction::Press, at).await,
            Action::LeftMouseUp(LeftMouseUp { at }) => return self.left_button(Direction::Release, at).await,
            Action::Scroll(scroll) => {
                let (amount, axis) = wheel(scroll.direction(), scroll.amount)?;
                let modifiers = parse_modifiers(&scroll.modifiers)?;
                self.aim(scroll.at, false).await?;
                self.input.scroll(amount, axis, modifiers).await?;
            }
            Action::TypeText(TypeText { text }) => {
                self.guard_keyboard()?;
                self.input.type_text(text).await?;
            }
            Action::PressKeys(PressKeys { keys }) => {
                let chords = keys::parse_sequence(&keys)?;
                self.guard_keyboard()?;
                self.input.press_chords(chords).await?;
            }
            Action::HoldKeys(HoldKeys { keys, seconds }) => {
                let chord = keys::parse_chord(keys.trim())?;
                self.guard_keyboard()?;
                self.input.hold_chord(chord, Duration::from_secs_f64(seconds)).await?;
            }
        }
        Ok(Outcome::Done(Done {}))
    }

    /// Check with the controller, do it, and record it in the audit stream.
    async fn perform_audited(&self, action: Option<Action>) -> Result<Outcome, Error> {
        let (name, detail) = match &action {
            Some(action) => (audit::name(action), audit::detail(action)),
            None => ("unknown", String::new()),
        };
        let _running = match self.controller.begin() {
            Ok(running) => running,
            Err(e) => {
                self.controller.record(name, detail, controller::Outcome::Blocked(e.to_string()));
                return Err(e);
            }
        };
        let pointer = self.input.location().await.ok();
        if let Err(e) = self.controller.admit(pointer) {
            self.controller.record(name, detail, controller::Outcome::Blocked(e.to_string()));
            return Err(e);
        }
        let moves_pointer = action.as_ref().is_some_and(moves_pointer);
        let only_looks = matches!(
            action,
            Some(Action::Screenshot(_) | Action::Zoom(_) | Action::GetCursorPosition(_) | Action::GetInfo(_))
        );
        let mut cancelled = Cancelled { controller: &self.controller, name, detail: Some(detail), moves_pointer };
        let result = self.run(action).await;
        if !only_looks {
            *self.last_input.lock().unwrap() = Some(Instant::now());
        }
        let outcome = match &result {
            Ok(_) => controller::Outcome::Ok,
            Err(e) => controller::Outcome::Failed(e.to_string()),
        };
        self.controller.record(name, cancelled.detail.take().unwrap_or_default(), outcome);
        result
    }
}

/// Records an action that is dropped halfway, unless its detail was taken.
struct Cancelled<'a> {
    controller: &'a Controller,
    name: &'static str,
    detail: Option<String>,
    moves_pointer: bool,
}

impl Drop for Cancelled<'_> {
    fn drop(&mut self) {
        if let Some(detail) = self.detail.take() {
            // It may have left the pointer anywhere, which is not a takeover.
            if self.moves_pointer {
                self.controller.forget_pointer();
            }
            self.controller.record(self.name, detail, controller::Outcome::Failed("cancelled".into()));
        }
    }
}

#[async_trait::async_trait]
impl Computer for LocalComputer {
    async fn perform(&self, request: PerformRequest) -> PerformResponse {
        // Not something that an agent does, so it isn't checked or recorded.
        if let Some(Action::GetInfo(_)) = request.action {
            return info().into();
        }
        let _turn = self.turn.lock().await;
        match self.perform_audited(request.action).await {
            Ok(outcome) => outcome.into(),
            Err(e) => Outcome::Error(e.into()).into(),
        }
    }
}

fn moves_pointer(action: &Action) -> bool {
    match action {
        Action::Click(_)
        | Action::MouseMove(_)
        | Action::LeftDrag(_)
        | Action::LeftMouseDown(_)
        | Action::LeftMouseUp(_)
        | Action::Scroll(_) => true,
        Action::Screenshot(_)
        | Action::Zoom(_)
        | Action::TypeText(_)
        | Action::PressKeys(_)
        | Action::HoldKeys(_)
        | Action::GetCursorPosition(_)
        | Action::GetInfo(_) => false,
    }
}

fn info() -> Outcome {
    let actions = ACTIONS.iter().map(|name| name.to_string()).collect();
    Outcome::Info(Info { app_version: env!("CARGO_PKG_VERSION").into(), actions })
}

fn missing(what: &str) -> Error {
    Error::InvalidArgument(format!("the {what} is missing"))
}

fn mouse_button(button: Button) -> Result<enigo::Button, Error> {
    match button {
        Button::Unspecified => Err(Error::Unsupported("mouse button")),
        Button::Left => Ok(enigo::Button::Left),
        Button::Middle => Ok(enigo::Button::Middle),
        Button::Right => Ok(enigo::Button::Right),
    }
}

fn wheel(direction: ScrollDirection, amount: u32) -> Result<(i32, Axis), Error> {
    let amount = amount as i32;
    match direction {
        ScrollDirection::Unspecified => Err(Error::Unsupported("scroll direction")),
        ScrollDirection::Up => Ok((-amount, Axis::Vertical)),
        ScrollDirection::Down => Ok((amount, Axis::Vertical)),
        ScrollDirection::Left => Ok((-amount, Axis::Horizontal)),
        ScrollDirection::Right => Ok((amount, Axis::Horizontal)),
    }
}

fn parse_modifiers(modifiers: &str) -> Result<Vec<Key>, Error> {
    match modifiers.trim() {
        "" => Ok(vec![]),
        s => Ok(keys::parse_chord(s)?.keys),
    }
}

/// Check that we know the action, and the limits that the protocol sets.
fn check(action: Option<Action>) -> Result<Action, Error> {
    let action = action.ok_or(Error::Unsupported("action"))?;
    let problem = match &action {
        Action::Click(click) if !(1..=MAX_CLICKS).contains(&click.count) => {
            format!("the click count must be 1-{MAX_CLICKS}")
        }
        Action::Scroll(scroll) if !(1..=MAX_SCROLL).contains(&scroll.amount) => {
            format!("scroll_amount must be 1-{MAX_SCROLL}")
        }
        Action::HoldKeys(hold) if !(0.0..=MAX_HOLD_SECS).contains(&hold.seconds) => {
            format!("duration must be 0-{MAX_HOLD_SECS} seconds")
        }
        _ => return Ok(action),
    };
    Err(Error::InvalidArgument(problem))
}

#[cfg(test)]
mod tests {
    use anycomputer_protocol::v1::{Click, GetInfo, Scroll};

    use super::*;

    #[test]
    fn checks_limits() {
        let click = |count| Action::Click(Click { count, ..Default::default() });
        let scroll = |amount| Action::Scroll(Scroll { amount, ..Default::default() });
        let hold = |seconds| Action::HoldKeys(HoldKeys { keys: "shift".into(), seconds });
        for ok in [click(3), scroll(1), scroll(50), hold(0.0), hold(10.0)] {
            assert_eq!(check(Some(ok.clone())), Ok(ok));
        }
        for bad in [click(0), click(4), scroll(0), scroll(51), hold(-1.0), hold(f64::NAN)] {
            assert!(matches!(check(Some(bad.clone())), Err(Error::InvalidArgument(_))), "{bad:?}");
        }
    }

    #[tokio::test]
    async fn says_what_it_can_do_even_while_paused() {
        let controller = Arc::new(Controller::new(true));
        controller.pause(controller::PauseReason::User);
        let mut events = controller.subscribe();
        let computer =
            LocalComputer::new(DisplaySelector::Primary, ScreenshotBounds::default(), controller.clone(), None);
        let response = computer.perform(Action::GetInfo(GetInfo {}).into()).await;
        let Some(Outcome::Info(info)) = response.result else { panic!("{response:?}") };
        assert!(
            ["screenshot", "left_drag", "get_info"].iter().all(|a| info.actions.iter().any(|b| a == b)),
            "{info:?}"
        );
        assert!(events.try_recv().is_err(), "it isn't in the audit log");
    }

    /// Values that a newer caller may send. They must not become something else.
    #[test]
    fn refuses_what_it_does_not_know() {
        assert!(matches!(check(None), Err(Error::Unsupported(_))));
        let click = Click { button: 99, ..Default::default() };
        assert!(matches!(mouse_button(click.button()), Err(Error::Unsupported(_))));
        let scroll = Scroll { direction: 99, ..Default::default() };
        assert!(matches!(wheel(scroll.direction(), 1), Err(Error::Unsupported(_))));
    }
}
