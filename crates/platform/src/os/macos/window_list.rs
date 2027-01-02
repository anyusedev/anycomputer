//! The windows on the screen, as the window server lists them.

use std::ffi::c_void;
use std::ptr::NonNull;

use anycomputer_protocol::v1;
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType, CGRect, ConcreteType};
use objc2_core_graphics::{
    CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo, CGWindowListOption, kCGWindowBounds,
    kCGWindowLayer, kCGWindowName, kCGWindowNumber, kCGWindowOwnerName, kCGWindowOwnerPID,
};

use crate::elements::Frame;

#[derive(Debug, Clone)]
pub(super) struct Window {
    pub id: u32,
    pub pid: i32,
    pub app: String,
    pub title: String,
    pub frame: Option<Frame>,
}

impl From<Window> for v1::Window {
    fn from(Window { id, app, title, .. }: Window) -> Self {
        Self { id, app, title }
    }
}

/// The first window of the normal layer, as the system lists them from front to
/// back. That leaves out the Dock, the menu bar and floating panels, such as
/// this app's own frame around the screen.
///
/// `NSWorkspace` knows the app in front too, but only keeps that up to date in
/// processes that run an event loop, and the CLI doesn't.
pub(super) fn front_window() -> Option<Window> {
    windows().next()
}

/// The windows of the normal layer, from front to back.
pub(super) fn windows() -> impl Iterator<Item = Window> {
    let options = CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let list = CGWindowListCopyWindowInfo(options, 0);
    let count = list.as_ref().map_or(0, |list| list.count());
    (0..count).filter_map(move |i| {
        // SAFETY: `i` is within the array, which holds dictionaries.
        window(unsafe { (list.as_ref()?.value_at_index(i) as *const CFDictionary).as_ref() }?)
    })
}

fn window(window: &CFDictionary) -> Option<Window> {
    // SAFETY: these are constants of Core Graphics.
    let (layer, app, title, id, pid, bounds) = unsafe {
        (kCGWindowLayer, kCGWindowOwnerName, kCGWindowName, kCGWindowNumber, kCGWindowOwnerPID, kCGWindowBounds)
    };
    let number = |key| value::<CFNumber>(window, key).and_then(|n| n.as_i64());
    if number(layer) != Some(0) {
        return None;
    }
    let text = |key| value::<CFString>(window, key).map(|s| s.to_string()).unwrap_or_default();
    let frame = value::<CFDictionary>(window, bounds).and_then(|bounds| {
        let mut rect = CGRect::default();
        // SAFETY: `rect` is valid for writes.
        let read = unsafe { CGRectMakeWithDictionaryRepresentation(Some(&bounds), NonNull::from(&mut rect).as_ptr()) };
        let CGRect { origin, size } = rect;
        read.then_some(Frame { x: origin.x, y: origin.y, width: size.width, height: size.height })
    });
    Some(Window {
        id: number(id)?.try_into().ok()?,
        pid: number(pid)?.try_into().ok()?,
        app: text(app),
        title: text(title),
        frame,
    })
}

/// The value of a key, if there is one of that type.
fn value<T: ConcreteType>(window: &CFDictionary, key: &CFString) -> Option<CFRetained<T>> {
    // SAFETY: the key is a CFString, as all keys of the dictionary are, and the
    // values are Core Foundation objects that live as long as the dictionary.
    let value = unsafe { (window.value((key as *const CFString).cast::<c_void>()) as *const CFType).as_ref() }?;
    value.downcast_ref::<T>().map(|value| value.retain())
}
