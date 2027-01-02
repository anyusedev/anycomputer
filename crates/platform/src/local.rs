//! The computer this process runs on.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use anycomputer_protocol::v1::in_window::Action as InWindowAction;
use anycomputer_protocol::v1::perform_request::Action;
use anycomputer_protocol::v1::perform_response::Result as Outcome;
use anycomputer_protocol::v1::{
    Button, ClickElement, ClickedElement, CursorPosition, Done, FindElements, HoldKeys, Image, InWindow, Info,
    LeftDrag, LeftMouseDown, LeftMouseUp, MouseMove, OpenApp, PerformRequest, PerformResponse, Point, PressKeys,
    Region, ScrollDirection, TypeText, Window, Windows, Zoom,
};
use anycomputer_protocol::{ACTIONS, Computer};
use enigo::{Axis, Direction, Key};
use image::RgbaImage;
use tokio::sync::Mutex;
use tokio::time::Instant;

use crate::controller::{self, Controller};
use crate::elements::{Elements, Pressed};
use crate::input::Input;
use crate::keys;
use crate::os::{Current, OpenWindow, Os};
use crate::screen::{DisplaySelector, Screen, ScreenMap, ScreenshotBounds};
use crate::{Error, apps, audit};

const MAX_CLICKS: u32 = 3;
const MAX_SCROLL: u32 = 50;
const MAX_HOLD_SECS: f64 = 10.0;
/// How long the person must not have typed before an agent uses the mouse or the
/// keyboard, which would mix with what they type, or send it elsewhere.
const TYPING_ENDS: Duration = Duration::from_secs(2);
/// How long an action waits for that.
const WAIT_FOR_TYPING: Duration = Duration::from_secs(30);

/// How long an app gets to start reacting to input before a picture is taken.
const REACTION: Duration = Duration::from_millis(400);
/// After that, how long the screen has to stay the same, as menus and windows
/// move while they open.
const STILL: Duration = Duration::from_millis(100);
/// Take the picture this long after the input in any case: a video never stops.
const MAX_SETTLE: Duration = Duration::from_millis(1500);
/// How long an opened app may take to come to the front.
const OPENING: Duration = Duration::from_secs(5);
/// Apps can make the titles of their windows as long as they like.
const MAX_TITLE: usize = 100;

/// Lets the embedding app veto actions, e.g. so an agent can't operate the
/// app's own window (and with it the pause button or the token).
pub trait ActionGuard: Send + Sync {
    /// Called with the global logical point a pointer action will hit, and how
    /// many clicks it makes there in a row.
    fn check_pointer(&self, _point: (i32, i32), _clicks: u32) -> Result<(), String> {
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
    elements: Arc<Elements>,
    input: Input,
    controller: Arc<Controller>,
    guard: Option<Arc<dyn ActionGuard>>,
    /// Held while an action runs, so that two of them never mix.
    turn: Mutex<()>,
    /// How the pixels of the latest picture of each window map onto the screen.
    pictures: std::sync::Mutex<HashMap<u32, ScreenMap>>,
    /// When the last action that the screen may react to ended.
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
            elements: Default::default(),
            input: Input::default(),
            controller,
            guard,
            turn: Mutex::new(()),
            pictures: Default::default(),
            last_input: Default::default(),
        }
    }

    /// Call this before the process exits, so that the keyboard is left as it
    /// was. Cuts the current action short and refuses any others.
    pub fn close(&self) {
        self.input.close();
    }

    fn guard_pointer(&self, point: (i32, i32), clicks: u32) -> Result<(), Error> {
        Current::check_pointer_target(point)?;
        match &self.guard {
            Some(g) => g.check_pointer(point, clicks).map_err(Error::Refused),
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
    async fn aim(&self, at: Option<Point>, clicks: u32) -> Result<(), Error> {
        let target = match at {
            Some(Point { x, y }) => self.screen.map()?.to_logical(x, y)?,
            None => self.input.location().await?,
        };
        self.guard_pointer(target, clicks)?;
        if at.is_some() {
            self.move_to(target).await?;
            // Moving takes a moment, in which a window there may have closed.
            self.guard_pointer(target, clicks)?;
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

    async fn left_button(&self, direction: Direction, at: Option<Point>) -> Result<Outcome, Error> {
        self.aim(at, 1).await?;
        self.input.button(enigo::Button::Left, direction).await?;
        self.sync_pointer().await;
        Ok(Outcome::Done(Done::default()))
    }

    /// Open an app and wait until it is in front, so that the keys that follow
    /// go there.
    async fn open_app(&self, name: String) -> Result<Outcome, Error> {
        const POLL: Duration = Duration::from_millis(50);
        let app = blocking(move || apps::open(&name)).await?;
        let start = Instant::now();
        loop {
            let front_window = front_window();
            let there = front_window.as_ref().is_some_and(|window| apps::is_window_of(&app, &window.app));
            if there || start.elapsed() >= OPENING {
                return Ok(Outcome::Done(Done { front_window }));
            }
            tokio::time::sleep(POLL).await;
        }
    }

    /// Press an element. Its app does that if it can, so that the pointer stays
    /// where it is.
    async fn click_element(&self, click: ClickElement) -> Result<Outcome, Error> {
        let wanted = click.element.ok_or_else(|| missing("element"))?;
        self.settle().await;
        let (elements, map) = (self.elements.clone(), self.screen.map()?);
        let (element, pressed) = blocking(move || {
            let target = elements.pick(&wanted, click.window, &map)?;
            Ok((target.element, Current::press(&target.handle)?))
        })
        .await?;
        let moved_pointer = match pressed {
            Pressed::ByApp => false,
            Pressed::NeedsClick(at) => {
                self.guard_pointer(at, 1)?;
                self.move_to(at).await?;
                self.guard_pointer(at, 1)?;
                self.input.click(enigo::Button::Left, 1, vec![]).await?;
                self.sync_pointer().await;
                true
            }
        };
        Ok(Outcome::ClickedElement(ClickedElement { element: Some(element), moved_pointer }))
    }

    /// Let the screen show the effect of the last action. Agents often send an
    /// action and a screenshot together, and apps take a moment to react:
    /// without this, the agent sees the old screen and thinks that the action
    /// did nothing. Agents that look at each result first never wait here.
    async fn settle(&self) {
        self.settle_on(|| self.screen.glimpse()).await;
    }

    async fn settle_on(&self, glimpse: impl Fn() -> Option<RgbaImage>) {
        let input = *self.last_input.lock().unwrap();
        if let Some(input) = input {
            settled(input, glimpse).await;
        }
    }

    /// Work in one window, without the pointer and the keyboard focus that the
    /// person at the computer uses.
    async fn in_window(&self, id: u32, action: Action) -> Result<Outcome, Error> {
        let window = Current::windows()?.into_iter().find(|window| window.id == id);
        let window = window.ok_or_else(|| {
            Error::InvalidArgument(format!("there is no window {id} that agents can use; list the windows again"))
        })?;
        match action {
            Action::Screenshot(_) => {
                self.settle_on(|| Current::capture_window(&window).ok()).await;
                let (image, map) = self.screen.window_picture(&window)?;
                self.pictures.lock().unwrap().insert(id, map);
                return Ok(Outcome::Image(image));
            }
            Action::Click(click) => {
                let button = mouse_button(click.button())?;
                let modifiers = parse_modifiers(&click.modifiers)?;
                let at = self.point_in(&window, click.at)?;
                self.input.click_in(window, at, button, click.count, modifiers).await?;
            }
            Action::Scroll(scroll) => {
                let (amount, axis) = wheel(scroll.direction(), scroll.amount)?;
                let modifiers = parse_modifiers(&scroll.modifiers)?;
                let at = self.point_in(&window, scroll.at)?;
                self.input.scroll_in(window, at, amount, axis, modifiers).await?;
            }
            Action::TypeText(TypeText { text }) => self.input.type_in(window, text).await?,
            Action::PressKeys(PressKeys { keys }) => {
                self.input.press_in(window, keys::parse_sequence(&keys)?).await?;
            }
            _ => return Err(Error::Unsupported("action in a window")),
        }
        Ok(Outcome::Done(Done::default()))
    }

    /// Where a pixel of the latest picture of a window is now.
    fn point_in(&self, window: &OpenWindow, at: Option<Point>) -> Result<(i32, i32), Error> {
        let at = at.ok_or_else(|| missing("coordinate"))?;
        locate(at, self.pictures.lock().unwrap().get(&window.id), window)
    }

    /// Carry out an action that the controller has admitted.
    async fn run(&self, action: Option<Action>) -> Result<Outcome, Error> {
        Current::check_desktop()?;
        match check(action)? {
            Action::Screenshot(_) => {
                self.settle().await;
                let image = self.screen.screenshot()?;
                return Ok(Outcome::Image(Image { front_window: front_window(), ..image }));
            }
            Action::Zoom(Zoom { region }) => {
                let Region { left, top, right, bottom } = region.ok_or_else(|| missing("region"))?;
                self.settle().await;
                return Ok(Outcome::Image(self.screen.zoom([left, top, right, bottom])?));
            }
            Action::GetInfo(_) => return Ok(info()),
            Action::ListWindows(_) => {
                let windows = Current::windows()?.into_iter();
                let windows = windows.map(|OpenWindow { id, app, title, .. }| tidy(Window { id, app, title }));
                return Ok(Outcome::Windows(Windows { windows: windows.collect() }));
            }
            Action::InWindow(InWindow { window, action }) => {
                let action = check(action.map(Action::from))?;
                return self.in_window(window, action).await;
            }
            Action::OpenApp(OpenApp { name }) => return self.open_app(name).await,
            Action::FindElements(FindElements { window, text }) => {
                self.settle().await;
                let (elements, map) = (self.elements.clone(), self.screen.map()?);
                let mut found = blocking(move || elements.find(window, &text, &map)).await?;
                found.window = found.window.map(tidy);
                return Ok(Outcome::Elements(found));
            }
            Action::ClickElement(click) => return self.click_element(click).await,
            Action::GetCursorPosition(_) => {
                let (x, y) = self.input.location().await?;
                let point = self.screen.map()?.locate(x, y).map(|(x, y)| Point { x, y });
                return Ok(Outcome::CursorPosition(CursorPosition { point }));
            }
            Action::Click(click) => {
                let button = mouse_button(click.button())?;
                let modifiers = parse_modifiers(&click.modifiers)?;
                self.aim(click.at, click.count).await?;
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
                self.guard_pointer(from, 1)?;
                self.guard_pointer(to, 1)?;
                self.input.drag(from, to).await?;
                self.controller.pointer_moved(to);
            }
            Action::LeftMouseDown(LeftMouseDown { at }) => return self.left_button(Direction::Press, at).await,
            Action::LeftMouseUp(LeftMouseUp { at }) => return self.left_button(Direction::Release, at).await,
            Action::Scroll(scroll) => {
                let (amount, axis) = wheel(scroll.direction(), scroll.amount)?;
                let modifiers = parse_modifiers(&scroll.modifiers)?;
                self.aim(scroll.at, 1).await?;
                self.input.scroll(amount, axis, modifiers).await?;
            }
            Action::TypeText(TypeText { text }) => {
                self.guard_keyboard()?;
                let front_window = front_window();
                self.input.type_text(text).await?;
                return Ok(Outcome::Done(Done { front_window }));
            }
            Action::PressKeys(PressKeys { keys }) => {
                let chords = keys::parse_sequence(&keys)?;
                self.guard_keyboard()?;
                let front_window = front_window();
                self.input.press_chords(chords).await?;
                return Ok(Outcome::Done(Done { front_window }));
            }
            Action::HoldKeys(HoldKeys { keys, seconds }) => {
                let chord = keys::parse_chord(keys.trim())?;
                self.guard_keyboard()?;
                let front_window = front_window();
                self.input.hold_chord(chord, Duration::from_secs_f64(seconds)).await?;
                return Ok(Outcome::Done(Done { front_window }));
            }
        }
        Ok(Outcome::Done(Done::default()))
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
                self.controller.record(name, detail, controller::Outcome::Blocked(audit::failure(&e)));
                return Err(e);
            }
        };
        // What goes to one window doesn't use the pointer or the keyboard focus, so
        // the person can go on using them.
        let shared = !matches!(action, Some(Action::InWindow(_) | Action::ListWindows(_)));
        let uses_input = shared
            && !matches!(action, None | Some(Action::Screenshot(_) | Action::Zoom(_) | Action::GetCursorPosition(_)));
        let quiet = !uses_input || typing_ended(Current::since_typing, || self.controller.is_paused()).await;
        let pointer = if shared { self.input.location().await.ok() } else { None };
        let admitted = self.controller.admit(pointer);
        if let Err(e) = admitted.and_then(|()| if quiet { Ok(()) } else { Err(Error::Refused(TYPING.into())) }) {
            self.controller.record(name, detail, controller::Outcome::Blocked(audit::failure(&e)));
            return Err(e);
        }
        let moves_pointer = action.as_ref().is_some_and(moves_pointer);
        let is_input = action.as_ref().is_some_and(is_input);
        let mut cancelled = Cancelled { controller: &self.controller, name, detail: Some(detail), moves_pointer };
        let result = self.run(action).await;
        // Also if it failed, as it may have been carried out in part.
        if is_input {
            *self.last_input.lock().unwrap() = Some(Instant::now());
        }
        let outcome = match &result {
            Ok(_) => controller::Outcome::Ok,
            Err(e) => controller::Outcome::Failed(audit::failure(e)),
        };
        self.controller.record(name, cancelled.detail.take().unwrap_or_default(), outcome);
        result
    }
}

const TYPING: &str = "the user is typing; wait a moment, take a new screenshot, and then try again";

/// Wait until the person has stopped typing, or control is paused. Returns
/// whether that happened in time.
async fn typing_ended(since_typing: impl Fn() -> Option<Duration>, paused: impl Fn() -> bool) -> bool {
    let started = Instant::now();
    while since_typing().is_some_and(|since| since < TYPING_ENDS) && !paused() {
        if started.elapsed() >= WAIT_FOR_TYPING {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    true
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

/// Run something that waits for other processes.
async fn blocking<T: Send + 'static>(run: impl FnOnce() -> Result<T, Error> + Send + 'static) -> Result<T, Error> {
    tokio::task::spawn_blocking(run).await.map_err(|e| Error::Input(e.to_string()))?
}

/// Where a pixel of a picture of the window, with this map, is now.
fn locate(Point { x, y }: Point, picture: Option<&ScreenMap>, window: &OpenWindow) -> Result<(i32, i32), Error> {
    let why = match picture {
        Some(map) if (map.logical_width, map.logical_height) == window.size => {
            // It may have moved since.
            let (origin_x, origin_y) = window.origin;
            return ScreenMap { origin_x, origin_y, ..*map }.to_logical(x, y);
        }
        Some(_) => "the window has another size now",
        None => "coordinates in a window are pixels of a screenshot of it, and there is none yet",
    };
    Err(Error::Refused(format!("{why}; take a screenshot of that window first")))
}

/// Wait until the screen, as `glimpse` sees it, has reacted to the input.
async fn settled<T: PartialEq>(input: Instant, glimpse: impl Fn() -> Option<T>) {
    if input.elapsed() >= MAX_SETTLE {
        return;
    }
    tokio::time::sleep(REACTION.saturating_sub(input.elapsed())).await;
    let mut before = glimpse();
    while before.is_some() && input.elapsed() < MAX_SETTLE {
        tokio::time::sleep(STILL).await;
        let now = glimpse();
        if now == before {
            return;
        }
        before = now;
    }
}

/// Whether apps may react to the action.
fn is_input(action: &Action) -> bool {
    moves_pointer(action)
        || match action {
            Action::TypeText(_) | Action::PressKeys(_) | Action::HoldKeys(_) | Action::OpenApp(_) => true,
            Action::InWindow(InWindow { action, .. }) => !matches!(action, None | Some(InWindowAction::Screenshot(_))),
            _ => false,
        }
}

/// The window in front, with its names fit for one line of text.
fn front_window() -> Option<Window> {
    let window = tidy(Current::front_window()?);
    (window != Window::default()).then_some(window)
}

fn tidy(window: Window) -> Window {
    Window { id: window.id, app: one_line(&window.app), title: one_line(&window.title) }
}

pub(crate) fn one_line(name: &str) -> String {
    let words = name.split(|c: char| c.is_whitespace() || c.is_control()).filter(|word| !word.is_empty());
    let line = words.collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(MAX_TITLE) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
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
        | Action::GetInfo(_)
        | Action::OpenApp(_)
        | Action::ListWindows(_)
        | Action::InWindow(_)
        | Action::FindElements(_) => false,
        // Maybe: see `press`.
        Action::ClickElement(_) => true,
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

    #[tokio::test(start_paused = true)]
    async fn waits_for_the_person_to_stop_typing() {
        let start = Instant::now();
        // They type for five seconds.
        let since_typing = || Some(start.elapsed().saturating_sub(Duration::from_secs(5)));
        assert!(typing_ended(since_typing, || false).await);
        assert!((7.0..7.5).contains(&start.elapsed().as_secs_f64()), "{:?}", start.elapsed());

        let start = Instant::now();
        assert!(!typing_ended(|| Some(Duration::ZERO), || false).await, "it went on while they typed");
        assert!(start.elapsed() >= WAIT_FOR_TYPING);

        // Nothing to wait for.
        let start = Instant::now();
        assert!(typing_ended(|| Some(Duration::ZERO), || true).await);
        assert!(typing_ended(|| None, || false).await);
        assert_eq!(start.elapsed(), Duration::ZERO);
    }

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

    #[tokio::test]
    async fn waits_until_the_screen_has_reacted() {
        // A menu that opens late and moves for a while, and a video.
        let menu: fn(Duration) -> u128 =
            |t| t.clamp(Duration::from_millis(250), Duration::from_millis(700)).as_millis();
        let video: fn(Duration) -> u128 = |t| t.as_millis();
        let wait = async |screen: fn(Duration) -> u128| {
            let input = Instant::now();
            settled(input, || Some(screen(input.elapsed()))).await;
            input.elapsed()
        };
        let (menu, video) = tokio::join!(wait(menu), wait(video));
        assert!(menu >= Duration::from_millis(750) && menu < MAX_SETTLE, "{menu:?}");
        assert!(video >= MAX_SETTLE && video < MAX_SETTLE + Duration::from_millis(500), "{video:?}");
        // Long after the input, there is nothing to wait for.
        let Some(long_ago) = Instant::now().checked_sub(MAX_SETTLE) else { return };
        settled(long_ago, || -> Option<()> { panic!("looked at the screen") }).await;
    }

    #[test]
    fn window_names_fit_on_a_line() {
        assert_eq!(one_line(" a\nb\u{7}\t c "), "a b c");
        assert_eq!(one_line(&"é".repeat(100)), "é".repeat(100));
        assert_eq!(one_line(&"é".repeat(101)), format!("{}…", "é".repeat(100)));
    }

    #[test]
    fn coordinates_in_a_window_follow_it() {
        let window = |origin, size| OpenWindow { id: 7, pid: 1, app: "".into(), title: "".into(), origin, size };
        let bounds = ScreenshotBounds { max_width: 400, max_height: 400 };
        // On a Retina display: a picture half as large as its 800x600 points.
        let map = ScreenMap::new((10, 20), (800, 600), (1600, 1200), bounds);
        let at = Point { x: 100, y: 50 };
        assert_eq!(locate(at, Some(&map), &window((10, 20), (800, 600))), Ok((211, 121)));
        assert_eq!(locate(at, Some(&map), &window((-90, 20), (800, 600))), Ok((111, 121)), "it moved");
        assert!(matches!(locate(at, Some(&map), &window((10, 20), (801, 600))), Err(Error::Refused(_))));
        assert!(matches!(locate(at, None, &window((10, 20), (800, 600))), Err(Error::Refused(_))));
        let outside = Point { x: 400, y: 50 };
        assert!(matches!(locate(outside, Some(&map), &window((10, 20), (800, 600))), Err(Error::OutOfBounds { .. })));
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
