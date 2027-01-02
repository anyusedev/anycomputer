//! On-screen indicator shown while an agent is in control: a colored frame
//! around the controlled display plus a small "Agent in control" label. The label
//! also confirms a pause for a moment, such as by the hotkey.
//!
//! All windows are `resizable(true)` with min = max = their size: GTK
//! ignores small sizes on non-resizable windows (it floors them at ~200px).
//!
//! The frame is four thin opaque windows rather than one transparent
//! full-screen window: transparency needs a compositor on Linux (without one
//! the overlay would black out the screen) and private APIs on macOS. All
//! the windows ignore the mouse, never take focus, and on macOS and Windows are
//! excluded from screen capture where the OS allows it, so they don't get
//! in the agent's way.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anycomputer_platform::{Controller, Event, Outcome, PauseReason};
use tauri::window::Color;
use tauri::window::WindowBuilder;
use tauri::{AppHandle, Emitter, Manager, Monitor, WebviewUrl, WebviewWindowBuilder, Window};

/// Hide the indicator after this long without agent actions. Long enough to
/// cover the model thinking between steps.
const IDLE_AFTER: Duration = Duration::from_secs(20);
/// How long the label says that agents are paused.
const SAY_PAUSED: Duration = Duration::from_secs(4);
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
    controller: Arc<Controller>,
    /// When the last agent action ran; `None` while hidden.
    last_action: Mutex<Option<Instant>>,
    /// Since when the label says that agents are paused, if it does.
    said_paused: Mutex<Option<Instant>>,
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
    pub fn new(app: &AppHandle, controller: Arc<Controller>, hotkey_works: bool) -> tauri::Result<Self> {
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
                    .visible(false)
                    .initialization_script(format!("window.hotkeyWorks = {hotkey_works};"));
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
        Ok(Self { app: app.clone(), controller, last_action: Mutex::new(None), said_paused: Mutex::new(None) })
    }

    fn windows(&self) -> impl Iterator<Item = (Part, Window)> + '_ {
        PARTS.into_iter().filter_map(|(part, label)| Some((part, self.app.get_window(label)?)))
    }

    /// Whether an agent is using the computer.
    pub fn in_control(&self) -> bool {
        self.last_action.lock().unwrap().is_some()
    }

    /// Tell the window and the tray. Don't hold a lock here.
    fn in_control_changed(&self) {
        let _ = self.app.emit("in-control", self.in_control());
        crate::update_tray(&self.app);
    }

    /// Show the label, with or without the frame.
    fn show(&self, paused: bool) {
        if let Some(label) = self.app.get_webview_window("indicator-label") {
            let _ = label.eval(format!("say({paused})"));
        }
        // Re-place every time: the display layout may have changed.
        let monitor = self.app.primary_monitor().ok().flatten();
        for (part, w) in self.windows() {
            if paused && !matches!(part, Part::Label) {
                continue;
            }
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
                // An action that finishes after a pause (e.g. the one in
                // flight when the user hit the hotkey) must not bring it back.
                if self.controller.is_paused() {
                    return;
                }
                let was_hidden = self.last_action.lock().unwrap().replace(Instant::now()).is_none();
                if was_hidden {
                    *self.said_paused.lock().unwrap() = None;
                    self.show(false);
                    self.in_control_changed();
                }
            }
            Event::Paused { reason, .. } => {
                let was_in_control = self.last_action.lock().unwrap().take().is_some();
                self.hide();
                if was_in_control {
                    self.in_control_changed();
                }
                if *reason == PauseReason::User {
                    self.say_paused();
                }
            }
            Event::Resumed { .. } => self.stop_saying_paused(Duration::ZERO),
            _ => {}
        }
    }

    /// Say for a moment that agents are paused, and how to resume, unless the
    /// window is in front, which says so too.
    pub fn say_paused(&self) {
        let window = self.app.get_webview_window("main");
        if !window.is_some_and(|w| w.is_focused().unwrap_or(false)) {
            *self.said_paused.lock().unwrap() = Some(Instant::now());
            self.show(true);
        }
    }

    /// If it has done so for at least `after`.
    fn stop_saying_paused(&self, after: Duration) {
        if self.said_paused.lock().unwrap().take_if(|since| since.elapsed() >= after).is_some() {
            self.hide();
        }
    }

    /// Hide once the agent has gone quiet. Call about once a second.
    pub fn tick(&self) {
        self.stop_saying_paused(SAY_PAUSED);
        let mut last = self.last_action.lock().unwrap();
        if last.is_some_and(|t| t.elapsed() >= IDLE_AFTER) {
            *last = None;
            drop(last);
            self.hide();
            self.in_control_changed();
        }
    }
}
