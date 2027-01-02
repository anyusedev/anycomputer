//! What differs between operating systems. Each has a module implementing
//! [`Os`]; the defaults are for a system that needs nothing special there.
//! Other code calls these instead of branching per system.

use std::time::Duration;

use anycomputer_protocol::v1::Window;
use enigo::{Coordinate, Enigo, Key, Mouse, NewConError};
use xcap::Monitor;

use crate::Error;
use crate::apps::App;
use crate::elements::{Contents, Part, Pressed};
use crate::input::input_err;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
pub(crate) use self::linux::Linux as Current;
#[cfg(target_os = "macos")]
pub(crate) use self::macos::MacOs as Current;
#[cfg(windows)]
pub(crate) use self::windows::Windows as Current;

/// The permissions that a user grants an app, on systems that have them.
#[derive(Debug, Clone, Copy, serde::Serialize)]
pub struct Permissions {
    pub accessibility: bool,
    /// What the system's settings call the accessibility permission.
    pub control_pane: &'static str,
    pub screen_recording: bool,
}

/// Which permissions this process has; `None` if this system needs none.
pub fn permissions() -> Option<Permissions> {
    Current::permissions()
}

/// Ask the user for permission to capture the screen, where that is needed.
/// Returns whether we have it.
pub fn request_screen_recording() -> bool {
    Current::request_screen_recording()
}

pub(crate) trait Os {
    /// How many characters to type before a pause, so that long texts don't
    /// overrun the event queue.
    const TYPE_AT_ONCE: usize = 50;

    /// How long enigo wants between two keyboard events.
    const EVENT_PAUSE: Duration = Duration::ZERO;

    /// Set up this process, before anything else here is used.
    fn prepare_process() {}

    fn permissions() -> Option<Permissions> {
        None
    }

    fn request_screen_recording() -> bool {
        true
    }

    /// Fail if apps can't see or control the screen at the moment.
    fn check_desktop() -> Result<(), Error> {
        Ok(())
    }

    /// Fail if a capture would not show the real screen.
    fn check_capture() -> Result<(), Error> {
        Ok(())
    }

    /// Fail if opening an input connection is known to fail.
    fn check_input() -> Result<(), Error> {
        Ok(())
    }

    /// Fail if the system would drop pointer input at this logical point.
    fn check_pointer_target(_point: (i32, i32)) -> Result<(), Error> {
        Ok(())
    }

    /// Fail if the system would drop keyboard input right now.
    fn check_keyboard_target() -> Result<(), Error> {
        Ok(())
    }

    /// What the system needs to find an element of a window again.
    type Element: Clone + Send + Sync + 'static;

    /// What is in the window with that id, or the one in front if it is 0.
    fn elements(_window: u32, _part: Part) -> Result<Contents<Self::Element>, Error> {
        Err(Error::InvalidArgument("can't read windows on this system yet; take a screenshot instead".into()))
    }

    /// Press an element, without the pointer if its app lets us.
    fn press(_element: &Self::Element) -> Result<Pressed, Error> {
        Err(Error::InvalidArgument("can't press elements on this system yet; click a place instead".into()))
    }

    /// The window in front, if that is known.
    fn front_window() -> Option<Window> {
        let windows = xcap::Window::all().ok()?;
        let front = windows.iter().find(|w| w.is_focused().unwrap_or(false))?;
        Some(Window { id: 0, app: front.app_name().unwrap_or_default(), title: front.title().unwrap_or_default() })
    }

    /// The apps that can be opened by name; none if that doesn't work here.
    fn apps() -> Vec<App> {
        vec![]
    }

    /// Open one of these apps, or switch to it if it is running.
    fn open_app(app: &App) -> Result<(), Error> {
        Err(Error::Input(format!("can't open {:?} on this system", app.name)))
    }

    /// Physical pixels per logical one.
    fn pixel_scale(monitor: &Monitor) -> Result<f64, Error> {
        Ok(monitor.scale_factor().map_err(Error::capture)?.into())
    }

    /// Why an input connection could not be opened.
    fn input_start_error(e: NewConError) -> Error {
        Error::Input(format!("cannot open input connection: {e}"))
    }

    fn move_pointer(enigo: &mut Enigo, x: i32, y: i32) -> Result<(), Error> {
        enigo.move_mouse(x, y, Coordinate::Abs).map_err(input_err)
    }

    /// Make the next press count as a first click, not as part of a
    /// double-click. By default apps do the counting, by time and place.
    fn restart_click_count(_enigo: &mut Enigo) -> Result<(), Error> {
        Ok(())
    }

    /// The keys to press together to type `c`.
    fn keys_for_char(c: char) -> Result<Vec<Key>, Error> {
        Ok(vec![Key::Unicode(c)])
    }
}
