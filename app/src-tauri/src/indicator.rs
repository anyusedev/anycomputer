//! On-screen indicator shown while an agent is in control: a colored frame
//! around the controlled display plus a small "Agent in control" label.
//!
//! All windows are `resizable(true)` with min = max = their size: GTK
//! ignores small sizes on non-resizable windows (it floors them at ~200px).
//!
//! The frame is four thin opaque windows rather than one transparent
//! full-screen window: transparency needs a compositor on Linux (without one
//! the overlay would black out the screen) and private APIs on macOS. All
//! the windows ignore the mouse, never take focus, and on macOS are
//! excluded from screen capture where the OS allows it, so they don't get
//! in the agent's way.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use anycomputer::Event;
use anycomputer::controller::Outcome;
use tauri::window::Color;
use tauri::window::WindowBuilder;
use tauri::{AppHandle, Manager, Monitor, WebviewUrl, WebviewWindowBuilder, Window};

/// Hide the indicator after this long without agent actions. Long enough to
/// cover the model thinking between steps.
const IDLE_AFTER: Duration = Duration::from_secs(20);
const BAR: f64 = 5.0;
const LABEL_W: f64 = 290.0;
const LABEL_H: f64 = 28.0;
const COLOR: Color = Color(0xf4, 0x72, 0xb6, 0xff);

#[derive(Clone, Copy)]
enum Part {
    Top,
    Bottom,
    Left,
    Right,
    Label,
}

const PARTS: [(Part, &str); 5] = [
    (Part::Top, "indicator-top"),
    (Part::Bottom, "indicator-bottom"),
    (Part::Left, "indicator-left"),
    (Part::Right, "indicator-right"),
    (Part::Label, "indicator-label"),
];

pub struct Indicator {
    app: AppHandle,
    /// When the last agent action ran; `None` while hidden.
    last_action: Mutex<Option<Instant>>,
    /// Actions that finish after a pause (e.g. the one in flight when the
    /// user hit the hotkey) must not bring the indicator back.
    paused: Mutex<bool>,
}

/// Logical (x, y, w, h) of a part on the given monitor's work area (the
/// screen minus the menu bar, dock or panels).
fn geometry(part: Part, monitor: &Monitor) -> (f64, f64, f64, f64) {
    let s = monitor.scale_factor();
    let area = monitor.work_area();
    let (x, y) = (area.position.x as f64 / s, area.position.y as f64 / s);
    let (w, h) = (area.size.width as f64 / s, area.size.height as f64 / s);
    match part {
        Part::Top => (x, y, w, BAR),
        Part::Bottom => (x, y + h - BAR, w, BAR),
        Part::Left => (x, y, BAR, h),
        Part::Right => (x + w - BAR, y, BAR, h),
        Part::Label => (x + (w - LABEL_W) / 2.0, y + BAR + 6.0, LABEL_W, LABEL_H),
    }
}

impl Indicator {
    /// Create the (hidden) indicator windows. Call from `setup`.
    pub fn new(app: &AppHandle) -> tauri::Result<Self> {
        let monitor = app.primary_monitor()?;
        for (part, label) in PARTS {
            let geom = monitor.as_ref().map(|m| geometry(part, m));
            if matches!(part, Part::Label) {
                // The label needs text, so it is a webview.
                let mut b = WebviewWindowBuilder::new(app, label, WebviewUrl::App("indicator-label.html".into()))
                    .title("Agent in control")
                    .decorations(false)
                    .resizable(true)
                    .shadow(false)
                    .always_on_top(true)
                    .visible_on_all_workspaces(true)
                    .skip_taskbar(true)
                    .focused(false)
                    .focusable(false)
                    .content_protected(true)
                    .background_color(COLOR)
                    .visible(false);
                if let Some((x, y, w, h)) = geom {
                    b = b.position(x, y).inner_size(w, h).min_inner_size(w, h).max_inner_size(w, h);
                }
                b.build()?;
            } else {
                // Bars are plain native windows: no web content needed.
                let mut b = WindowBuilder::new(app, label)
                    .title("Agent in control")
                    .decorations(false)
                    .resizable(true)
                    .shadow(false)
                    .always_on_top(true)
                    .visible_on_all_workspaces(true)
                    .skip_taskbar(true)
                    .focused(false)
                    .focusable(false)
                    .content_protected(true)
                    .background_color(COLOR)
                    .visible(false);
                if let Some((x, y, w, h)) = geom {
                    b = b.position(x, y).inner_size(w, h).min_inner_size(w, h).max_inner_size(w, h);
                }
                b.build()?;
            }
            // Click-through is set in `show()`: on Linux it needs the native
            // window, which doesn't exist until the window is first shown.
        }
        Ok(Self { app: app.clone(), last_action: Mutex::new(None), paused: Mutex::new(false) })
    }

    fn windows(&self) -> impl Iterator<Item = (Part, Window)> + '_ {
        PARTS.into_iter().filter_map(|(part, label)| Some((part, self.app.get_window(label)?)))
    }

    fn show(&self) {
        // Re-place every time: the display layout may have changed.
        let monitor = self.app.primary_monitor().ok().flatten();
        for (part, w) in self.windows() {
            let _ = w.show();
            // Size after showing: some Linux setups ignore sizes set on a
            // window that has never been mapped.
            if let Some(m) = &monitor {
                let (x, y, width, height) = geometry(part, m);
                let _ = w.set_position(tauri::LogicalPosition::new(x, y));
                let size = tauri::LogicalSize::new(width, height);
                let _ = w.set_min_size(Some(size));
                let _ = w.set_max_size(Some(size));
                let _ = w.set_size(size);
            }
            let _ = w.set_always_on_top(true);
            let _ = w.set_ignore_cursor_events(true);
        }
    }

    fn hide(&self) {
        for (_, w) in self.windows() {
            let _ = w.hide();
        }
    }

    pub fn on_event(&self, event: &Event) {
        match event {
            Event::Action { outcome: Outcome::Ok | Outcome::Failed(_), .. } => {
                if *self.paused.lock().unwrap() {
                    return;
                }
                let was_hidden = self.last_action.lock().unwrap().replace(Instant::now()).is_none();
                if was_hidden {
                    self.show();
                }
            }
            Event::Paused { .. } => {
                *self.paused.lock().unwrap() = true;
                *self.last_action.lock().unwrap() = None;
                self.hide();
            }
            Event::Resumed { .. } => *self.paused.lock().unwrap() = false,
            Event::Action { .. } => {}
        }
    }

    /// Hide once the agent has gone quiet. Call about once a second.
    pub fn tick(&self) {
        let mut last = self.last_action.lock().unwrap();
        if last.is_some_and(|t| t.elapsed() >= IDLE_AFTER) {
            *last = None;
            drop(last);
            self.hide();
        }
    }
}
