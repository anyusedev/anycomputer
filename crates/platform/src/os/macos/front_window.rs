//! Which window is in front.

use std::ffi::c_void;

use anycomputer_protocol::v1::Window;
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_graphics::{
    CGWindowListCopyWindowInfo, CGWindowListOption, kCGWindowLayer, kCGWindowName, kCGWindowOwnerName,
};

/// The first window of the normal layer, as the system lists them from front to
/// back. That leaves out the Dock, the menu bar and floating panels, such as
/// this app's own frame around the screen.
///
/// `NSWorkspace` knows the app in front too, but only keeps that up to date in
/// processes that run an event loop, and the CLI doesn't.
pub(super) fn front_window() -> Option<Window> {
    let options = CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let windows = CGWindowListCopyWindowInfo(options, 0)?;
    for i in 0..windows.count() {
        // SAFETY: `i` is within the array, which holds dictionaries.
        let window = unsafe { (windows.value_at_index(i) as *const CFDictionary).as_ref() };
        let Some(window) = window else { continue };
        // SAFETY: these are constants of Core Graphics.
        let (layer, app, title) = unsafe { (kCGWindowLayer, kCGWindowOwnerName, kCGWindowName) };
        if value::<CFNumber>(window, layer).and_then(|n| n.as_i64()) == Some(0) {
            let text = |key| value::<CFString>(window, key).map(|s| s.to_string()).unwrap_or_default();
            return Some(Window { app: text(app), title: text(title) });
        }
    }
    None
}

/// The value of a key, if there is one of that type.
fn value<T: objc2_core_foundation::ConcreteType>(window: &CFDictionary, key: &CFString) -> Option<CFRetained<T>> {
    // SAFETY: the key is a CFString, as all keys of the dictionary are, and the
    // values are Core Foundation objects that live as long as the dictionary.
    let value = unsafe { (window.value((key as *const CFString).cast::<c_void>()) as *const CFType).as_ref() }?;
    value.downcast_ref::<T>().map(|value| value.retain())
}
