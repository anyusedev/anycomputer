//! Which window a click would hit on macOS.

use std::sync::mpsc;
use std::time::Duration;

use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSScreen, NSWindow};
use objc2_foundation::NSPoint;
use tauri::AppHandle;

/// Whether another app's window gets a click here, such as one that covers this
/// app's window. False if that can't be told. Don't call this on the main thread.
pub fn another_app_is_at(app: &AppHandle, point: (i32, i32)) -> bool {
    let (send, receive) = mpsc::channel();
    let sent = app.run_on_main_thread(move || {
        let _ = send.send(MainThreadMarker::new().is_some_and(|mtm| check(point, mtm)));
    });
    sent.is_ok() && receive.recv_timeout(Duration::from_secs(2)).unwrap_or(false)
}

fn check((x, y): (i32, i32), mtm: MainThreadMarker) -> bool {
    // AppKit's y points up from the bottom of the first screen. The middle of
    // the point, so that it is the same one the other way up.
    let Some(primary) = NSScreen::screens(mtm).firstObject() else { return false };
    let point = NSPoint::new(f64::from(x) + 0.5, primary.frame().size.height - f64::from(y) - 0.5);
    let window = NSWindow::windowNumberAtPoint_belowWindowWithWindowNumber(point, 0, mtm);
    window > 0 && NSApplication::sharedApplication(mtm).windowWithWindowNumber(window).is_none()
}
