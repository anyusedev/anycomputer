//! Input for one window, which goes to its app only. The system doesn't see it, so
//! the pointer stays where it is, and the keyboard focus with the window that the
//! person uses.
//!
//! Apps normally get input from the window server, which works out the window.
//! Here we have to name the window in each event.

use std::thread;
use std::time::Duration;

use enigo::{Axis, Button, Key};
use image::RgbaImage;
use objc2_core_foundation::{CFRetained, CGPoint};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventType, CGMouseButton,
    CGScrollEventUnit,
};

use super::{elements, window_list};
use crate::Error;
use crate::os::OpenWindow;

/// How long a click holds the button.
const HOLD: Duration = Duration::from_millis(40);

/// Not those of this app: agents can't use its window.
pub(super) fn windows() -> Vec<OpenWindow> {
    let windows = window_list::windows().filter_map(|window| {
        let frame = window.frame?;
        Some(OpenWindow {
            id: window.id,
            pid: window.pid,
            app: window.app,
            title: window.title,
            origin: (frame.x.round() as i32, frame.y.round() as i32),
            size: (frame.width.round() as u32, frame.height.round() as u32),
        })
    });
    windows.filter(|window| u32::try_from(window.pid) != Ok(std::process::id()) && window.size != (0, 0)).collect()
}

pub(super) fn capture(window: &OpenWindow) -> Result<RgbaImage, Error> {
    let windows = xcap::Window::all().map_err(Error::capture)?;
    let found = windows.into_iter().find(|w| w.id().is_ok_and(|id| id == window.id));
    found.ok_or_else(|| Error::Capture("the window was closed".into()))?.capture_image().map_err(Error::capture)
}

/// One that doesn't know which keys the person holds down at the moment.
fn source() -> Result<CFRetained<CGEventSource>, Error> {
    CGEventSource::new(CGEventSourceStateID::Private).ok_or_else(|| failed("make an event source"))
}

fn failed(what: &str) -> Error {
    Error::Input(format!("macOS could not {what}"))
}

fn flag(key: &Key) -> Option<CGEventFlags> {
    Some(match key {
        Key::Control => CGEventFlags::MaskControl,
        Key::Shift => CGEventFlags::MaskShift,
        Key::Alt => CGEventFlags::MaskAlternate,
        Key::Meta => CGEventFlags::MaskCommand,
        _ => return None,
    })
}

fn flags(keys: &[Key]) -> CGEventFlags {
    keys.iter().filter_map(flag).fold(CGEventFlags::empty(), |all, flag| all | flag)
}

fn send(window: &OpenWindow, event: &CGEvent, flags: CGEventFlags) {
    CGEvent::set_flags(Some(event), flags);
    CGEvent::post_to_pid(window.pid, Some(event));
}

/// Press the keys that aren't modifiers, with the others held.
pub(super) fn press(window: &OpenWindow, keys: &[Key]) -> Result<(), Error> {
    let source = source()?;
    let held = flags(keys);
    for key in keys.iter().filter(|key| flag(key).is_none()) {
        let code =
            u16::try_from(*key).map_err(|()| Error::InvalidArgument("this key doesn't exist on a Mac".into()))?;
        for down in [true, false] {
            let event = CGEvent::new_keyboard_event(Some(&source), code, down);
            let event = event.ok_or_else(|| failed("make a key press"))?;
            send(window, &event, held);
        }
    }
    Ok(())
}

/// One character at a time, as Chrome only takes one from each event.
pub(super) fn type_character(window: &OpenWindow, c: char) -> Result<(), Error> {
    let source = source()?;
    let mut units = [0; 2];
    let units = c.encode_utf16(&mut units);
    for down in [true, false] {
        let event = CGEvent::new_keyboard_event(Some(&source), 0, down).ok_or_else(|| failed("type"))?;
        // SAFETY: the pointer is valid for that many units.
        unsafe { CGEvent::keyboard_set_unicode_string(Some(&event), units.len() as _, units.as_ptr()) };
        send(window, &event, CGEventFlags::empty());
    }
    Ok(())
}

pub(super) fn click(
    window: &OpenWindow,
    at: (i32, i32),
    button: Button,
    count: u32,
    modifiers: &[Key],
) -> Result<(), Error> {
    use CGEventType as T;
    let plain = button == Button::Left && count == 1 && modifiers.is_empty();
    // More apps take this than events, and nothing can tell it from a click.
    if plain && elements::press_at(window, at) {
        return Ok(());
    }
    let (button, down, up) = match button {
        Button::Left => (CGMouseButton::Left, T::LeftMouseDown, T::LeftMouseUp),
        Button::Right => (CGMouseButton::Right, T::RightMouseDown, T::RightMouseUp),
        _ => (CGMouseButton::Center, T::OtherMouseDown, T::OtherMouseUp),
    };
    let source = source()?;
    for click in 1..=i64::from(count) {
        for kind in [down, up] {
            let event = CGEvent::new_mouse_event(Some(&source), kind, point(at), button);
            let event = event.ok_or_else(|| failed("make a click"))?;
            CGEvent::set_integer_value_field(Some(&event), CGEventField::MouseEventClickState, click);
            name_window(&event, window);
            send(window, &event, flags(modifiers));
            thread::sleep(HOLD);
        }
    }
    Ok(())
}

pub(super) fn scroll(
    window: &OpenWindow,
    at: (i32, i32),
    amount: i32,
    axis: Axis,
    modifiers: &[Key],
) -> Result<(), Error> {
    let source = source()?;
    // For macOS, up and left are positive.
    let (vertical, horizontal) = match axis {
        Axis::Vertical => (-amount, 0),
        Axis::Horizontal => (0, -amount),
    };
    let event = CGEvent::new_scroll_wheel_event2(Some(&source), CGScrollEventUnit::Line, 2, vertical, horizontal, 0);
    let event = event.ok_or_else(|| failed("scroll"))?;
    CGEvent::set_location(Some(&event), point(at));
    name_window(&event, window);
    send(window, &event, flags(modifiers));
    Ok(())
}

fn point((x, y): (i32, i32)) -> CGPoint {
    CGPoint::new(x.into(), y.into())
}

fn name_window(event: &CGEvent, window: &OpenWindow) {
    for field in [
        CGEventField::MouseEventWindowUnderMousePointer,
        CGEventField::MouseEventWindowUnderMousePointerThatCanHandleThisEvent,
    ] {
        CGEvent::set_integer_value_field(Some(event), field, window.id.into());
    }
}
