//! Which app is where on the screen, for the limits of a job.

use serde::Serialize;

use crate::Error;
use crate::limits::App;
use crate::os::{Current, Os};

/// A rectangle in logical coordinates. The right and bottom edges are not in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    fn contains(&self, (x, y): (i32, i32)) -> bool {
        (self.left..self.right).contains(&x) && (self.top..self.bottom).contains(&y)
    }
}

/// Something on the screen: also menus, docks and the like.
#[derive(Debug, Clone, Default)]
pub(crate) struct Window {
    pub id: u64,
    /// Missing if the system can't tell.
    pub app: Option<App>,
    pub title: String,
    /// Where it gets clicks.
    pub input: Vec<Rect>,
    /// Where it covers what is behind it.
    pub visible: Vec<Rect>,
    /// Whether it is this process's own.
    pub own: bool,
    /// This app's own frame around the screen, which is not in the way.
    pub see_through: bool,
}

/// Everything on the screen, front first.
pub(crate) fn list() -> Result<Vec<Window>, Error> {
    Current::windows()
}

/// What gets a click at this point.
pub(crate) fn at(windows: &[Window], point: (i32, i32)) -> Option<&Window> {
    windows.iter().find(|w| !w.see_through && w.input.iter().any(|rect| rect.contains(point)))
}

/// What gets keys.
pub(crate) fn focused() -> Result<Option<Window>, Error> {
    Current::focused_window()
}

#[derive(Debug, Clone, Serialize)]
pub struct OpenApp {
    #[serde(flatten)]
    pub app: App,
    /// Limits mean little with this app in the job, as it can run or change
    /// anything by itself.
    pub can_do_anything: bool,
}

/// Parts of the names of terminals, file managers, script editors and system
/// settings. Far from complete.
const CAN_DO_ANYTHING: &[&str] = &[
    "term",
    "konsole",
    "ghostty",
    "kitty",
    "nautilus",
    "dolphin",
    "thunar",
    "finder",
    "scripteditor",
    "automator",
    "shortcuts",
    "systempreferences",
    "systemsettings",
    "gnome-control-center",
    "vscode",
    "/code",
];

/// The apps that have a window, for the person to choose from.
pub fn open_apps() -> Result<Vec<OpenApp>, String> {
    let mut apps: Vec<OpenApp> = Vec::new();
    for window in list().map_err(|e| e.to_string())? {
        if let Some(app) = window.app
            && !window.own
            && !window.title.is_empty()
            && !apps.iter().any(|other| other.app.id == app.id)
        {
            let id = app.id.to_lowercase();
            let can_do_anything = CAN_DO_ANYTHING.iter().any(|part| id.contains(part));
            apps.push(OpenApp { app, can_do_anything });
        }
    }
    apps.sort_by_key(|app| app.app.name.to_lowercase());
    Ok(apps)
}
