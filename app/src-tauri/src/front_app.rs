//! Hiding this app's window on macOS leaves this app the active one, so keys
//! would go nowhere. Elsewhere, the system goes back to the window before it.

use std::sync::Mutex;

use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationOptions, NSRunningApplication, NSWorkspace};

/// The process that was in front before this app's window opened by itself.
static BEFORE: Mutex<Option<i32>> = Mutex::new(None);

pub fn remember() {
    let front = NSWorkspace::sharedWorkspace().frontmostApplication();
    *BEFORE.lock().unwrap() = front.map(|app| app.processIdentifier());
}

/// Bring back the remembered app, unless the person went elsewhere already.
/// Call this on the main thread.
pub fn restore() {
    let Some(pid) = BEFORE.lock().unwrap().take() else { return };
    let Some(main_thread) = MainThreadMarker::new() else { return };
    let this = NSApplication::sharedApplication(main_thread);
    let Some(before) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) else { return };
    if this.isActive() {
        this.yieldActivationToApplication(&before);
        let us = NSRunningApplication::currentApplication();
        before.activateFromApplication_options(&us, NSApplicationActivationOptions::empty());
    }
}
