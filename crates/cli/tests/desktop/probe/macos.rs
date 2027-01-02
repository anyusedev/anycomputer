//! The probe window on macOS: an AppKit window on the main thread. An event
//! monitor records what the window receives. Keys that type text also go on to
//! a real text view, so `text` is what an app would end up with.

use std::cell::OnceCell;
use std::ptr::{self, NonNull};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSBox, NSBoxType, NSColor, NSEvent, NSEventMask,
    NSEventModifierFlags, NSEventType, NSScreen, NSStatusWindowLevel, NSTextView, NSWindow, NSWindowStyleMask,
};
use objc2_core_foundation::CGPoint;
use objc2_core_graphics::{CGError, CGWarpMouseCursorPosition};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

use super::{Button, COLORS, Event, HEIGHT, Mods, Scroll, WIDTH, place};
use crate::support::wait_for;

pub struct Probe {
    /// Top left of the window's content, in logical coordinates.
    pub origin: (i32, i32),
    /// Size of the screen, in logical coordinates.
    pub screen: (i32, i32),
    events: Arc<Mutex<Vec<Event>>>,
}

struct Ui {
    window: Retained<NSWindow>,
    text: Retained<NSTextView>,
}

thread_local! {
    /// Set on the main thread only.
    static UI: OnceCell<Ui> = const { OnceCell::new() };
}

/// Run the tests on another thread, with the window serviced by this one,
/// which must be the main thread. Exits the process when they are done.
pub fn run(tests: impl FnOnce(Probe) + Send + 'static) {
    let mtm = MainThreadMarker::new().expect("the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    let probe = Probe::open(mtm);
    std::thread::spawn(move || {
        probe.focus();
        tests(probe);
        std::process::exit(0);
    });
    app.run();
}

/// Run `f` with the window, on the main thread.
fn with_ui<T: Send>(f: impl FnOnce(&Ui, MainThreadMarker) -> T + Send) -> T {
    let mut result = None;
    DispatchQueue::main().exec_sync(|| {
        let mtm = MainThreadMarker::new().unwrap();
        result = Some(UI.with(|ui| f(ui.get().unwrap(), mtm)));
    });
    result.unwrap()
}

impl Probe {
    fn open(mtm: MainThreadMarker) -> Self {
        // The first screen is the one with the menu bar. Its bottom left is
        // where AppKit's coordinates start, with y pointing up.
        let primary = NSScreen::screens(mtm).objectAtIndex(0);
        let (size, free) = (primary.frame().size, primary.visibleFrame());
        let screen = (size.width as i32, size.height as i32);
        // AppKit moves windows that overlap the Dock, so stay clear of it.
        let origin = place(((free.origin.x + free.size.width) as i32, screen.1 - free.origin.y as i32));
        let content = rect(origin.0, screen.1 - origin.1 - HEIGHT, WIDTH, HEIGHT);
        // SAFETY: `setReleasedWhenClosed(false)` leaves the window to its `Retained`.
        let window = unsafe {
            let window = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                content,
                NSWindowStyleMask::Titled,
                NSBackingStoreType::Buffered,
                false,
            );
            window.setReleasedWhenClosed(false);
            window
        };
        window.setLevel(NSStatusWindowLevel); // Above the Dock.
        window.setAcceptsMouseMovedEvents(true);

        let view = window.contentView().unwrap();
        for (row, colors) in (0..).zip(COLORS) {
            for (column, (r, g, b)) in (0..).zip(colors) {
                let (width, height) = (WIDTH / 2, HEIGHT / 2);
                let quarter = NSBox::initWithFrame(
                    NSBox::alloc(mtm),
                    rect(column * width, HEIGHT - (row + 1) * height, width, height),
                );
                let level = |v: u8| f64::from(v) / 255.0;
                quarter.setBoxType(NSBoxType::Custom);
                quarter.setBorderWidth(0.0);
                quarter.setFillColor(&NSColor::colorWithSRGBRed_green_blue_alpha(level(r), level(g), level(b), 1.0));
                view.addSubview(&quarter);
            }
        }
        let text = NSTextView::initWithFrame(NSTextView::alloc(mtm), rect(0, 0, WIDTH, HEIGHT));
        text.setDrawsBackground(false);
        text.setRichText(false);
        text.setAutomaticQuoteSubstitutionEnabled(false);
        text.setAutomaticDashSubstitutionEnabled(false);
        text.setAutomaticTextReplacementEnabled(false);
        text.setAutomaticSpellingCorrectionEnabled(false);
        text.setAutomaticTextCompletionEnabled(false);
        view.addSubview(&text);

        let events = Arc::new(Mutex::new(Vec::new()));
        let monitor = RcBlock::new({
            let events = events.clone();
            move |event: NonNull<NSEvent>| {
                // SAFETY: AppKit passes a valid event.
                let pass_on = record(unsafe { event.as_ref() }, &events);
                if pass_on { event.as_ptr() } else { ptr::null_mut() }
            }
        });
        let mask = NSEventMask::LeftMouseDown
            | NSEventMask::LeftMouseUp
            | NSEventMask::RightMouseDown
            | NSEventMask::RightMouseUp
            | NSEventMask::OtherMouseDown
            | NSEventMask::OtherMouseUp
            | NSEventMask::MouseMoved
            | NSEventMask::LeftMouseDragged
            | NSEventMask::ScrollWheel
            | NSEventMask::KeyDown
            | NSEventMask::KeyUp
            | NSEventMask::FlagsChanged;
        // SAFETY: the block returns the event it was given, or null.
        let monitor = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &monitor) };
        std::mem::forget(monitor.expect("an event monitor")); // Keep it until the process exits.

        UI.with(|ui| assert!(ui.set(Ui { window, text }).is_ok()));
        Self { origin, screen, events }
    }

    /// Put the window on top, give it keyboard focus, and forget earlier input.
    pub fn focus(&self) {
        let focused = wait_for(Duration::from_secs(10), || {
            with_ui(|ui, mtm| {
                let app = NSApplication::sharedApplication(mtm);
                if app.isActive() && ui.window.isKeyWindow() {
                    return Some(());
                }
                #[allow(deprecated)] // `activate` waits for the active app to give way.
                app.activateIgnoringOtherApps(true);
                ui.window.makeKeyAndOrderFront(None);
                None
            })
        });
        assert!(focused.is_some(), "the probe window did not get keyboard focus");
        // Let input that is already on its way arrive first.
        std::thread::sleep(Duration::from_millis(100));
        let at = with_ui(|ui, _| {
            ui.window.orderFrontRegardless();
            ui.window.makeFirstResponder(Some(&ui.text));
            ui.text.setString(&NSString::new());
            let content = ui.window.contentRectForFrameRect(ui.window.frame()).origin;
            (content.x as i32, self.screen.1 - content.y as i32 - HEIGHT)
        });
        assert_eq!(at, self.origin, "macOS moved the probe window");
        self.events.lock().unwrap().clear();
    }

    /// Put the middle of the window over this point of the screen, in logical
    /// coordinates, until the returned value is dropped.
    pub fn cover(&self, (x, y): (i32, i32)) -> Covering {
        let before = with_ui(|ui, _| {
            let frame = ui.window.frame();
            let middle = NSPoint::new(
                f64::from(x) - frame.size.width / 2.0,
                f64::from(self.screen.1 - y) - frame.size.height / 2.0,
            );
            ui.window.setFrameOrigin(middle);
            ui.window.orderFrontRegardless();
            frame.origin
        });
        Covering(before)
    }

    pub fn events(&self) -> Vec<Event> {
        self.events.lock().unwrap().clone()
    }

    /// The text that the typed keys add up to.
    pub fn text(&self) -> String {
        with_ui(|ui, _| ui.text.string().to_string())
    }

    /// Where the OS says the pointer is, in logical coordinates.
    pub fn pointer(&self) -> (i32, i32) {
        let at = NSEvent::mouseLocation();
        (at.x.round() as i32, self.screen.1 - at.y.round() as i32)
    }

    /// Move the pointer without the server's knowledge, as a person would.
    pub fn move_pointer(&self, (x, y): (i32, i32)) {
        assert_eq!(CGWarpMouseCursorPosition(CGPoint::new(x.into(), y.into())), CGError::Success);
    }
}

/// The window is somewhere else meanwhile.
pub struct Covering(NSPoint);

impl Drop for Covering {
    fn drop(&mut self) {
        with_ui(|ui, _| ui.window.setFrameOrigin(self.0));
    }
}

fn rect(x: i32, y: i32, width: i32, height: i32) -> NSRect {
    NSRect::new(NSPoint::new(x.into(), y.into()), NSSize::new(width.into(), height.into()))
}

/// Record an event. Returns whether the text view should get it too.
fn record(e: &NSEvent, events: &Mutex<Vec<Event>>) -> bool {
    let at = || {
        let at = e.locationInWindow();
        (at.x.round() as i32, HEIGHT - at.y.round() as i32)
    };
    let mods = mods(e.modifierFlags());
    let press = |button| Event::Press { button, at: at(), clicks: e.clickCount() as u32, mods };
    let release = |button| Event::Release { button, at: at() };
    let moved = |dragging| Event::Move { at: at(), by: Some((e.deltaX() as i32, e.deltaY() as i32)), dragging };
    let mut pass_on = false;
    let event = match e.r#type() {
        NSEventType::LeftMouseDown => press(Button::Left),
        NSEventType::RightMouseDown => press(Button::Right),
        NSEventType::OtherMouseDown => press(Button::Middle),
        NSEventType::LeftMouseUp => release(Button::Left),
        NSEventType::RightMouseUp => release(Button::Right),
        NSEventType::OtherMouseUp => release(Button::Middle),
        NSEventType::MouseMoved => moved(false),
        NSEventType::LeftMouseDragged => moved(true),
        NSEventType::ScrollWheel => {
            let (x, y) = (e.scrollingDeltaX(), e.scrollingDeltaY());
            let (direction, amount) = match (x, y) {
                (_, y) if y > 0.0 => (Scroll::Up, y),
                (_, y) if y < 0.0 => (Scroll::Down, -y),
                (x, _) if x > 0.0 => (Scroll::Left, x),
                (x, _) if x < 0.0 => (Scroll::Right, -x),
                _ => return false,
            };
            Event::Scroll { direction, amount: amount.round() as u32, mods }
        }
        NSEventType::KeyDown => {
            let key = key(e);
            pass_on = !mods.ctrl && !mods.alt && !mods.cmd && types_text(&key);
            Event::KeyDown { key, mods }
        }
        NSEventType::KeyUp => Event::KeyUp { key: key(e) },
        NSEventType::FlagsChanged => {
            let (name, down) = match e.keyCode() {
                54 | 55 => ("cmd", mods.cmd),
                56 | 60 => ("shift", mods.shift),
                58 | 61 => ("alt", mods.alt),
                59 | 62 => ("ctrl", mods.ctrl),
                _ => return false,
            };
            let key = name.to_string();
            if down { Event::KeyDown { key, mods } } else { Event::KeyUp { key } }
        }
        _ => return false,
    };
    events.lock().unwrap().push(event);
    pass_on
}

fn types_text(key: &str) -> bool {
    !matches!(
        key,
        "Escape"
            | "Home"
            | "End"
            | "Page_Up"
            | "Page_Down"
            | "Delete"
            | "Left"
            | "Right"
            | "Up"
            | "Down"
            | "F1"
            | "F12"
    )
}

fn mods(flags: NSEventModifierFlags) -> Mods {
    Mods {
        ctrl: flags.contains(NSEventModifierFlags::Control),
        shift: flags.contains(NSEventModifierFlags::Shift),
        alt: flags.contains(NSEventModifierFlags::Option),
        cmd: flags.contains(NSEventModifierFlags::Command),
    }
}

fn key(e: &NSEvent) -> String {
    let name = match e.keyCode() {
        36 => "Return",
        48 => "Tab",
        51 => "BackSpace",
        53 => "Escape",
        111 => "F12",
        115 => "Home",
        116 => "Page_Up",
        117 => "Delete",
        119 => "End",
        121 => "Page_Down",
        122 => "F1",
        123 => "Left",
        124 => "Right",
        125 => "Down",
        126 => "Up",
        _ => return e.charactersIgnoringModifiers().map(|c| c.to_string().to_lowercase()).unwrap_or_default(),
    };
    name.into()
}
