//! The computer this process runs on.

use std::sync::Arc;
use std::time::Duration;

use enigo::{Direction, Key};

use crate::controller::{Controller, Outcome};
use crate::input::Input;
use crate::keys;
use crate::os::{Current, Os};
use crate::screen::{DisplaySelector, Screen, ScreenshotBounds};
use crate::{Action, Computer, Error, Output, Point};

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
        Self { screen: Screen::new(display, bounds), input: Input::default(), controller, guard }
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

    /// Resolve where a pointer action will land (a screenshot coordinate, or
    /// the current pointer), check it with the guard, and move there.
    async fn aim(&self, at: Option<Point>) -> Result<(), Error> {
        let target = match at {
            Some([x, y]) => self.screen.map()?.to_logical(x, y)?,
            None => self.input.location().await?,
        };
        self.guard_pointer(target)?;
        if at.is_some() {
            self.move_to(target).await?;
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

    async fn mouse_button(&self, direction: Direction, at: Option<Point>) -> Result<Output, Error> {
        self.aim(at).await?;
        self.input.button(enigo::Button::Left, direction).await?;
        self.sync_pointer().await;
        Ok(Output::Done)
    }

    /// Carry out an action that the controller has admitted.
    async fn run(&self, action: Action) -> Result<Output, Error> {
        Current::check_desktop()?;
        action.check_limits()?;
        match action {
            Action::Screenshot => return Ok(Output::Image(self.screen.screenshot()?)),
            Action::Zoom { region } => return Ok(Output::Image(self.screen.zoom(region)?)),
            Action::CursorPosition => {
                let (x, y) = self.input.location().await?;
                return Ok(Output::Position(self.screen.map()?.locate(x, y).map(|(x, y)| [x, y])));
            }
            Action::Click { button, count, at, modifiers } => {
                let modifiers = parse_modifiers(&modifiers)?;
                self.aim(at).await?;
                self.input.click(button, count, modifiers).await?;
                self.sync_pointer().await;
            }
            Action::MouseMove { to: [x, y] } => {
                let target = self.screen.map()?.to_logical(x, y)?;
                self.move_to(target).await?;
            }
            Action::Drag { from, to } => {
                let map = self.screen.map()?;
                let from = match from {
                    Some([x, y]) => map.to_logical(x, y)?,
                    None => self.input.location().await?,
                };
                let to = map.to_logical(to[0], to[1])?;
                self.guard_pointer(from)?;
                self.guard_pointer(to)?;
                self.input.drag(from, to).await?;
                self.controller.pointer_moved(to);
            }
            Action::MouseDown { at } => return self.mouse_button(Direction::Press, at).await,
            Action::MouseUp { at } => return self.mouse_button(Direction::Release, at).await,
            Action::Scroll { direction, amount, at, modifiers } => {
                let modifiers = parse_modifiers(&modifiers)?;
                self.aim(at).await?;
                self.input.scroll(direction, amount, modifiers).await?;
            }
            Action::Type { text } => {
                self.guard_keyboard()?;
                self.input.type_text(text).await?;
            }
            Action::Key { keys } => {
                let chords = keys::parse_sequence(&keys)?;
                self.guard_keyboard()?;
                self.input.press_chords(chords).await?;
            }
            Action::HoldKey { keys, seconds } => {
                let chord = keys::parse_chord(keys.trim())?;
                self.guard_keyboard()?;
                self.input.hold_chord(chord, Duration::from_secs_f64(seconds)).await?;
            }
        }
        Ok(Output::Done)
    }
}

#[async_trait::async_trait]
impl Computer for LocalComputer {
    /// Check with the controller, do it, and record it in the audit stream.
    async fn perform(&self, action: Action) -> Result<Output, Error> {
        let (name, detail) = (action.name(), action.detail());
        let pointer = self.input.location().await.ok();
        if let Err(e) = self.controller.admit(pointer) {
            self.controller.record(name, detail, Outcome::Blocked(e.to_string()));
            return Err(e);
        }
        let result = self.run(action).await;
        let outcome = match &result {
            Ok(_) => Outcome::Ok,
            Err(e) => Outcome::Failed(e.to_string()),
        };
        self.controller.record(name, detail, outcome);
        result
    }
}

fn parse_modifiers(modifiers: &Option<String>) -> Result<Vec<Key>, Error> {
    match modifiers.as_deref().map(str::trim) {
        None | Some("") => Ok(vec![]),
        Some(s) => Ok(keys::parse_chord(s)?.keys),
    }
}
