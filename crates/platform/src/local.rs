//! The computer this process runs on.

use std::sync::Arc;
use std::time::Duration;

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
use crate::input::{self, Input};
use crate::keys::{self, Chord};
use crate::limits::{Agent, Permit};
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
    input: Arc<Input>,
    controller: Arc<Controller>,
    guard: Option<Arc<dyn ActionGuard>>,
    /// Held while an action runs, so that two of them never mix.
    turn: Mutex<()>,
}

/// The same computer, for an agent that is known by how it is connected.
pub struct AgentComputer {
    computer: Arc<LocalComputer>,
    agent: Agent,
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
        Self { screen: Screen::new(display, bounds), input: Arc::default(), controller, guard, turn: Mutex::new(()) }
    }

    /// What to give an agent, so that its actions are known to be its own.
    pub fn for_agent(self: &Arc<Self>, agent: Agent) -> AgentComputer {
        AgentComputer { computer: self.clone(), agent }
    }

    /// Call this before the process exits, so that the keyboard is left as it
    /// was. Cuts the current action short and refuses any others.
    pub fn close(&self) {
        self.input.close();
    }

    fn guard_pointer(&self, points: &[(i32, i32)], permit: &Permit) -> Result<(), Error> {
        for point in points {
            Current::check_pointer_target(*point)?;
            if let Some(guard) = &self.guard {
                guard.check_pointer(*point).map_err(Error::Refused)?;
            }
        }
        permit.check_points(points)
    }

    fn guard_keyboard(&self, permit: &Permit) -> Result<(), Error> {
        Current::check_keyboard_target()?;
        if let Some(guard) = &self.guard {
            guard.check_keyboard().map_err(Error::Refused)?;
        }
        permit.check_focus()
    }

    fn guard_chord(&self, chord: &Chord, permit: &Permit) -> Result<(), Error> {
        self.guard_keyboard(permit)?;
        permit.check_shortcut(Current::is_system_shortcut(&chord.keys))
    }

    /// Resolve where a pointer action will land (a screenshot coordinate, or
    /// the current pointer), check it with the guard, and move there.
    async fn aim(&self, at: Option<Point>, permit: &Permit<'_>) -> Result<(), Error> {
        let target = match at {
            Some(Point { x, y }) => self.screen.map()?.to_logical(x, y)?,
            None => self.input.location().await?,
        };
        self.guard_pointer(&[target], permit)?;
        if at.is_some() {
            self.move_to(target).await?;
            // Something may have opened there because the pointer came.
            permit.check_points(&[target])?;
        }
        Ok(())
    }

    async fn move_to(&self, target: (i32, i32)) -> Result<(), Error> {
        self.input.move_to(target.0, target.1).await?;
        self.controller.pointer_moved(target);
        Ok(())
    }

    /// Note where the pointer is after an action that may have moved it.
    async fn sync_pointer(&self) {
        if let Ok(pos) = self.input.location().await {
            self.controller.pointer_moved(pos);
        }
    }

    async fn left_button(
        &self,
        direction: Direction,
        at: Option<Point>,
        permit: &Permit<'_>,
    ) -> Result<Outcome, Error> {
        self.aim(at, permit).await?;
        if direction == Direction::Press
            && let Some(job) = permit.job()
        {
            // The agent can't let go of it any more once the job is over.
            let (input, limits) = (self.input.clone(), permit.limits().clone());
            tokio::spawn(async move {
                limits.revoked(Some(job)).await;
                let _ = input.release_left().await;
            });
        }
        self.input.button(enigo::Button::Left, direction).await?;
        self.sync_pointer().await;
        Ok(Outcome::Done(Done {}))
    }

    /// Carry out an action that the controller has admitted.
    async fn run(&self, action: Action, permit: &Permit<'_>) -> Result<Outcome, Error> {
        Current::check_desktop()?;
        match check(action)? {
            Action::Screenshot(_) => return Ok(Outcome::Image(self.screen.screenshot(permit)?)),
            Action::Zoom(Zoom { region }) => {
                let Region { left, top, right, bottom } = region.ok_or_else(|| missing("region"))?;
                return Ok(Outcome::Image(self.screen.zoom([left, top, right, bottom], permit)?));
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
                self.aim(click.at, permit).await?;
                self.input.click(button, click.count, modifiers).await?;
                self.sync_pointer().await;
            }
            Action::MouseMove(MouseMove { to }) => {
                let to = to.ok_or_else(|| missing("coordinate"))?;
                let target = self.screen.map()?.to_logical(to.x, to.y)?;
                // Agents may move over the app's own window, but not out of a job.
                permit.check_points(&[target])?;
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
                self.guard_pointer(&[from, to], permit)?;
                self.input.drag(from, to).await?;
                self.controller.pointer_moved(to);
            }
            Action::LeftMouseDown(LeftMouseDown { at }) => return self.left_button(Direction::Press, at, permit).await,
            Action::LeftMouseUp(LeftMouseUp { at }) => return self.left_button(Direction::Release, at, permit).await,
            Action::Scroll(scroll) => {
                let (amount, axis) = wheel(scroll.direction(), scroll.amount)?;
                let modifiers = parse_modifiers(&scroll.modifiers)?;
                self.aim(scroll.at, permit).await?;
                self.input.scroll(amount, axis, modifiers).await?;
            }
            Action::TypeText(TypeText { text }) => {
                self.guard_keyboard(permit)?;
                for chunk in input::chunks(&text) {
                    // Another window may have taken the focus.
                    permit.check_focus()?;
                    self.input.type_chunk(chunk).await?;
                }
            }
            Action::PressKeys(PressKeys { keys }) => {
                for chord in keys::parse_sequence(&keys)? {
                    self.guard_chord(&chord, permit)?;
                    self.input.press_chord(chord).await?;
                }
            }
            Action::HoldKeys(HoldKeys { keys, seconds }) => {
                let chord = keys::parse_chord(keys.trim())?;
                self.guard_chord(&chord, permit)?;
                self.input.hold_chord(chord, Duration::from_secs_f64(seconds)).await?;
            }
        }
        Ok(Outcome::Done(Done {}))
    }

    /// Check with the controller, do it, and record it in the audit stream.
    async fn perform_audited(&self, agent: Option<&Agent>, action: Option<Action>) -> Result<Outcome, Error> {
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
        let mut cancelled = Cancelled { controller: &self.controller, name, detail: Some(detail), moves_pointer };
        let result = match &action {
            None => Err(Error::Unsupported("action")),
            Some(action) => match self.controller.limits().admit(agent, action) {
                Err(e) => Err(e),
                Ok(permit) => tokio::select! {
                    biased;
                    result = self.run(action.clone(), &permit) => result,
                    _ = permit.revoked() => {
                        // It may have left the pointer anywhere.
                        self.controller.forget_pointer();
                        Err(permit.ended())
                    }
                },
            },
        };
        let outcome = match &result {
            Ok(_) => controller::Outcome::Ok,
            Err(e @ Error::OutsideLimits(_)) => controller::Outcome::Blocked(e.to_string()),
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

impl LocalComputer {
    async fn perform_for(&self, agent: Option<&Agent>, request: PerformRequest) -> PerformResponse {
        // Not something that an agent does, so it isn't checked or recorded.
        if let Some(Action::GetInfo(_)) = request.action {
            return info().into();
        }
        let _turn = self.turn.lock().await;
        match self.perform_audited(agent, request.action).await {
            Ok(outcome) => outcome.into(),
            Err(e) => Outcome::Error(e.into()).into(),
        }
    }
}

/// For agents that have no key of their own.
#[async_trait::async_trait]
impl Computer for LocalComputer {
    async fn perform(&self, request: PerformRequest) -> PerformResponse {
        self.perform_for(None, request).await
    }
}

#[async_trait::async_trait]
impl Computer for AgentComputer {
    async fn perform(&self, request: PerformRequest) -> PerformResponse {
        self.computer.perform_for(Some(&self.agent), request).await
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
fn check(action: Action) -> Result<Action, Error> {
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
            assert_eq!(check(ok.clone()), Ok(ok));
        }
        for bad in [click(0), click(4), scroll(0), scroll(51), hold(-1.0), hold(f64::NAN)] {
            assert!(matches!(check(bad.clone()), Err(Error::InvalidArgument(_))), "{bad:?}");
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
        let click = Click { button: 99, ..Default::default() };
        assert!(matches!(mouse_button(click.button()), Err(Error::Unsupported(_))));
        let scroll = Scroll { direction: 99, ..Default::default() };
        assert!(matches!(wheel(scroll.direction(), 1), Err(Error::Unsupported(_))));
    }
}
