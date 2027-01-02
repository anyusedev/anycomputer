//! macOS privacy permissions (TCC). Capturing the screen needs Screen
//! Recording; injecting input needs Accessibility (which System Settings
//! calls something else since macOS 27, see `control_pane`). Both are granted
//! per app in System Settings > Privacy & Security, and tied to the app's
//! code signature, so a re-signed build must be granted again.

use std::collections::HashMap;
use std::ffi::{c_char, c_int};
use std::sync::Once;

use enigo::{Enigo, Key, NewConError, Settings};
use objc2_app_kit::NSRunningApplication;
use objc2_core_foundation::{CFDictionary, CFNumber, CFString, CGRect};
use objc2_core_graphics::{CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo, CGWindowListOption};

use super::{Os, Permissions};
use crate::limits::App;
use crate::windows::{Rect, Window};

pub(crate) struct MacOs;

impl Os for MacOs {
    /// As many as enigo puts in one event.
    const TYPE_AT_ONCE: usize = 20;

    /// enigo adds this to a total for each event, and sleeps for what is left
    /// of that when it is dropped: after a long text, that would hold up the
    /// next click, or quitting.
    const EVENT_PAUSE: Duration = Duration::from_millis(20);

    fn permissions() -> Option<Permissions> {
        Some(Permissions {
            accessibility: accessibility_granted(),
            control_pane: control_pane(),
            screen_recording: screen_recording_granted(),
        })
    }

    /// Shows the system prompt (once per app; afterwards the user must use
    /// System Settings).
    fn request_screen_recording() -> bool {
        // SAFETY: no preconditions.
        unsafe { CGRequestScreenCaptureAccess() }
    }

    /// Without Screen Recording, macOS still "captures", but only the
    /// wallpaper and an empty menu bar: refuse instead of misleading the model.
    fn check_capture() -> Result<(), Error> {
        if screen_recording_granted() {
            return Ok(());
        }
        // Have macOS ask the user, which also puts this program in the list in
        // System Settings: a command-line tool is hard to add there by hand.
        static ASK: Once = Once::new();
        ASK.call_once(|| {
            Self::request_screen_recording();
        });
        Err(Error::Capture(missing_permission(
            "Screen Recording",
            "Screen & System Audio Recording",
            "restart anycomputer, or the app that started it",
        )))
    }

    fn check_input() -> Result<(), Error> {
        if accessibility_granted() { Ok(()) } else { Err(Self::input_start_error(NewConError::NoPermission)) }
    }

    fn input_start_error(e: NewConError) -> Error {
        if matches!(e, NewConError::NoPermission) {
            let pane = control_pane();
            return Error::Input(missing_permission(pane, pane, "retry"));
        }
        Error::Input(format!("cannot open input connection: {e}"))
    }

    /// On macOS, each press says whether it is a click, a double-click and so
    /// on. enigo counts any press soon after the last one, even in another
    /// place or from another action, so two quick clicks on two buttons arrive
    /// as a double-click on the second. Only a new handle starts from one again.
    fn restart_click_count(enigo: &mut Enigo) -> Result<(), Error> {
        let settings = Settings { open_prompt_to_get_permissions: false, ..Settings::default() };
        *enigo = Enigo::new(&settings).map_err(Self::input_start_error)?;
        Ok(())
    }

    /// The raw keycode, plus Shift if needed. enigo's own lookup must run on
    /// the main thread and aborts the process from ours; see below.
    fn keys_for_char(c: char) -> Result<Vec<Key>, Error> {
        let (code, shift) = keycode_for_char(c)?;
        let key = Key::Other(code.into());
        Ok(if shift { vec![Key::Shift, key] } else { vec![key] })
    }

    fn windows() -> Result<Vec<Window>, Error> {
        windows()
    }

    fn focused_window() -> Result<Option<Window>, Error> {
        focused_window()
    }

    /// macOS acts on these whichever app has the focus: Spotlight, switching apps,
    /// Mission Control, screenshots, Force Quit, locking, and moving the focus to
    /// the menu bar or the Dock. People can add their own, which we don't know.
    fn is_system_shortcut(keys: &[Key]) -> bool {
        let has = |key| keys.contains(&key);
        let any = |list: &[Key]| list.iter().any(|key| keys.contains(key));
        let (cmd, ctrl, alt, shift) = (has(Key::Meta), has(Key::Control), has(Key::Alt), has(Key::Shift));
        let arrows = [Key::UpArrow, Key::DownArrow, Key::LeftArrow, Key::RightArrow];
        let functions = [Key::F1, Key::F2, Key::F3, Key::F4, Key::F5, Key::F6, Key::F7, Key::F8, Key::F11, Key::F12];
        (cmd && any(&[Key::Tab, Key::Space]))
            || (cmd && alt && any(&[Key::Escape, Key::Unicode('d')]))
            || (cmd && shift && any(&['3', '4', '5', '6', 'q', '/'].map(Key::Unicode)))
            || (cmd && ctrl)
            || (ctrl && any(&arrows))
            || (ctrl && any(&[Key::Space]))
            || any(&functions)
    }
}

// ---- which app is where ----------------------------------------------------

/// The layer of ordinary windows. Panels, menus and the Dock are above it.
const NORMAL_LAYER: i32 = 0;

fn cant_tell(what: &str) -> Error {
    Error::Refused(format!("can't tell which apps are on the screen, so the limits of this job refuse this: {what}"))
}

/// One value of the description of a window.
///
/// # Safety
/// `T` must be the type that the key's value has.
unsafe fn value<'a, T>(window: &'a CFDictionary, key: &str) -> Option<&'a T> {
    let key = CFString::from_str(key);
    // SAFETY: the dictionary's keys are strings, and it keeps the value alive.
    unsafe { window.value((&raw const *key).cast()).cast::<T>().as_ref() }
}

fn number(window: &CFDictionary, key: &str) -> Option<f64> {
    // SAFETY: only used for keys that hold a number.
    unsafe { value::<CFNumber>(window, key) }?.as_f64()
}

fn windows() -> Result<Vec<Window>, Error> {
    // Also the desktop, which is a window too. Front first.
    let list = CGWindowListCopyWindowInfo(CGWindowListOption::OptionOnScreenOnly, 0)
        .ok_or_else(|| cant_tell("macOS gave no list of windows"))?;
    let mut apps = HashMap::new();
    let mut windows = Vec::new();
    for i in 0..list.count() {
        // SAFETY: the list holds dictionaries, and keeps them alive.
        let Some(window) = (unsafe { list.value_at_index(i).cast::<CFDictionary>().as_ref() }) else { continue };
        let invalid = || cant_tell("macOS left out a part of a window's description");
        let id = number(window, "kCGWindowNumber").ok_or_else(invalid)? as u64;
        let pid = number(window, "kCGWindowOwnerPID").ok_or_else(invalid)? as i32;
        let layer = number(window, "kCGWindowLayer").ok_or_else(invalid)? as i32;
        if number(window, "kCGWindowAlpha") == Some(0.0) {
            continue;
        }
        let mut bounds = CGRect::default();
        // SAFETY: the value of this key is a rectangle as a dictionary.
        let known = unsafe {
            let dictionary = value::<CFDictionary>(window, "kCGWindowBounds");
            CGRectMakeWithDictionaryRepresentation(dictionary, &mut bounds)
        };
        if !known {
            return Err(invalid());
        }
        let (left, top) = (bounds.origin.x.round() as i32, bounds.origin.y.round() as i32);
        let (width, height) = (bounds.size.width.round() as i32, bounds.size.height.round() as i32);
        let rect = Rect { left, top, right: left + width, bottom: top + height };
        // SAFETY: the value of this key is a string.
        let title = unsafe { value::<CFString>(window, "kCGWindowName") }.map(|t| t.to_string()).unwrap_or_default();
        let own = pid == std::process::id() as i32;
        windows.push(Window {
            id,
            app: apps.entry(pid).or_insert_with(|| app(pid)).clone(),
            // The Dock and the like have titles that are not for people.
            title: if layer == NORMAL_LAYER { title } else { String::new() },
            input: vec![rect],
            visible: vec![rect],
            own,
            see_through: own && layer != NORMAL_LAYER,
        });
    }
    Ok(windows)
}

/// An app is its bundle identifier. Programs without one, such as the Window
/// Server, which draws the menu bar, can't be a part of a job.
fn app(pid: i32) -> Option<App> {
    let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)?;
    let id = app.bundleIdentifier()?.to_string();
    let name = app.localizedName().map_or_else(|| id.clone(), |name| name.to_string());
    Some(App { id, name })
}

/// The app that gets keys, with its front window.
fn focused_window() -> Result<Option<Window>, Error> {
    let Some(pid) = focused_pid() else { return Ok(None) };
    let Some(app) = app(pid) else { return Ok(None) };
    let front = windows()?.into_iter().find(|w| w.app.as_ref() == Some(&app));
    Ok(Some(front.unwrap_or(Window { app: Some(app), ..Window::default() })))
}

/// Ask for the element that has the focus rather than for the active app: panels
/// such as Spotlight take the keys without becoming active.
fn focused_pid() -> Option<i32> {
    let attribute = CFString::from_str("AXFocusedUIElement");
    // SAFETY: both elements come from functions that leave releasing them to us,
    // and the pointers are valid during the calls.
    unsafe {
        let system = Owned(AXUIElementCreateSystemWide());
        let mut element = std::ptr::null_mut();
        if AXUIElementCopyAttributeValue(system.0, (&raw const *attribute).cast(), &mut element) != 0 {
            return None;
        }
        let element = Owned(element);
        let mut pid = 0;
        (AXUIElementGetPid(element.0, &mut pid) == 0).then_some(pid)
    }
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementCreateSystemWide() -> *mut c_void;
    fn AXUIElementCopyAttributeValue(element: *mut c_void, attribute: *const c_void, value: *mut *mut c_void) -> i32;
    fn AXUIElementGetPid(element: *mut c_void, pid: *mut i32) -> i32;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
}

unsafe extern "C" {
    fn sysctlbyname(
        name: *const c_char,
        old: *mut c_void,
        old_len: *mut usize,
        new: *const c_void,
        new_len: usize,
    ) -> c_int;
}

fn accessibility_granted() -> bool {
    // SAFETY: argument-less query with no preconditions.
    unsafe { AXIsProcessTrusted() }
}

fn screen_recording_granted() -> bool {
    // SAFETY: argument-less query with no preconditions.
    unsafe { CGPreflightScreenCaptureAccess() }
}

/// The name of the list in System Settings > Privacy & Security where the
/// user allows this app to control the Mac.
fn control_pane() -> &'static str {
    control_pane_on(os_version())
}

/// macOS 27.0 renamed "Accessibility", and 27.3 split it: the list still
/// called "Accessibility" there is only for assistive apps, not for us.
fn control_pane_on(version: (u32, u32)) -> &'static str {
    match version {
        (..=26, _) => "Accessibility",
        (27, ..=2) => "Device Control and Data Access",
        _ => "System & App Protection Override",
    }
}

/// The macOS version as (major, minor), or (0, 0) if it can't be read.
fn os_version() -> (u32, u32) {
    let mut buf = [0u8; 32];
    let mut len = buf.len();
    // SAFETY: the name is NUL-terminated, and `len` is the size of `buf`.
    let status = unsafe {
        sysctlbyname(c"kern.osproductversion".as_ptr(), buf.as_mut_ptr().cast(), &mut len, std::ptr::null(), 0)
    };
    if status != 0 {
        return (0, 0);
    }
    parse_version(std::str::from_utf8(&buf[..len]).unwrap_or_default().trim_end_matches('\0'))
}

fn parse_version(version: &str) -> (u32, u32) {
    let mut parts = version.split('.').map(|p| p.parse().unwrap_or(0));
    (parts.next().unwrap_or(0), parts.next().unwrap_or(0))
}

/// Error text for a missing permission, phrased for the model to relay.
fn missing_permission(permission: &str, settings_pane: &str, then: &str) -> String {
    format!(
        "anycomputer lacks the macOS {permission} permission; ask the user to allow anycomputer (or the terminal that \
         it was started in) in System Settings > Privacy & Security > {settings_pane}, then {then}"
    )
}

// ---- keyboard layout -------------------------------------------------------
//
// enigo resolves `Key::Unicode` to a keycode with Text Input Source calls,
// which macOS only allows on the main thread: from our input thread they
// abort the process (`dispatch_assert_queue` in HIToolbox), so e.g.
// "cmd+s" crashed the server. We do that lookup on the main queue instead
// and hand enigo the raw keycode. The main queue must be serviced: the app's
// event loop does that, and the CLI parks its main thread in `dispatch_main`.

use std::ffi::c_void;
use std::sync::mpsc;
use std::time::Duration;

use crate::Error;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn TISCopyCurrentKeyboardLayoutInputSource() -> *mut c_void;
    fn TISCopyCurrentASCIICapableKeyboardLayoutInputSource() -> *mut c_void;
    fn TISGetInputSourceProperty(source: *mut c_void, key: *const c_void) -> *const c_void;
    static kTISPropertyUnicodeKeyLayoutData: *const c_void;
    fn LMGetKbdType() -> u8;
    #[allow(clippy::too_many_arguments)]
    fn UCKeyTranslate(
        layout: *const u8,
        virtual_key_code: u16,
        key_action: u16,
        modifier_key_state: u32,
        keyboard_type: u32,
        key_translate_options: u32,
        dead_key_state: *mut u32,
        max_string_length: usize,
        actual_string_length: *mut usize,
        unicode_string: *mut u16,
    ) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
    fn CFRelease(cf: *const c_void);
}

const K_UC_KEY_ACTION_DISPLAY: u16 = 3;
const K_UC_KEY_TRANSLATE_NO_DEAD_KEYS_MASK: u32 = 1;
/// `shiftKey >> 8`, as UCKeyTranslate wants modifier state.
const SHIFT_STATE: u32 = 0x02;

/// Releases a Core Foundation object when dropped.
struct Owned(*mut c_void);

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: we own one reference, from a TIS "Copy" function.
        unsafe { CFRelease(self.0) }
    }
}

/// The keycode that types `c` on the current layout, and whether it needs
/// Shift. Main thread only.
unsafe fn layout_scan(c: char) -> Option<(u16, bool)> {
    // Some input methods (e.g. CJK) have no layout data; then use the
    // ASCII-capable layout they type with.
    let copy_fns: [unsafe extern "C" fn() -> *mut c_void; 2] =
        [TISCopyCurrentKeyboardLayoutInputSource, TISCopyCurrentASCIICapableKeyboardLayoutInputSource];
    // SAFETY (whole block): main thread, as the TIS APIs require; `layout`
    // stays valid while `_source` (which owns it) is alive.
    unsafe {
        let (_source, data) = copy_fns.into_iter().find_map(|copy| {
            let source = copy();
            if source.is_null() {
                return None;
            }
            let source = Owned(source);
            let data = TISGetInputSourceProperty(source.0, kTISPropertyUnicodeKeyLayoutData);
            (!data.is_null()).then_some((source, data))
        })?;
        let layout = CFDataGetBytePtr(data);
        let kbd_type = LMGetKbdType() as u32;
        let types = |keycode: u16, modifiers: u32| {
            let (mut dead, mut len, mut buf) = (0u32, 0usize, [0u16; 4]);
            let status = UCKeyTranslate(
                layout,
                keycode,
                K_UC_KEY_ACTION_DISPLAY,
                modifiers,
                kbd_type,
                K_UC_KEY_TRANSLATE_NO_DEAD_KEYS_MASK,
                &mut dead,
                buf.len(),
                &mut len,
                buf.as_mut_ptr(),
            );
            status == 0 && len == 1 && char::from_u32(buf[0] as u32) == Some(c)
        };
        [0, SHIFT_STATE].into_iter().find_map(|m| (0..128u16).find(|&k| types(k, m)).map(|k| (k, m == SHIFT_STATE)))
    }
}

/// The virtual keycode that types `c` on the current keyboard layout, and
/// whether Shift is needed. Runs the lookup on the main thread, with a
/// timeout rather than `exec_sync`, so a main queue that nothing services
/// gives an error instead of hanging the input thread forever.
fn keycode_for_char(c: char) -> Result<(u16, bool), Error> {
    let (tx, rx) = mpsc::channel();
    dispatch2::DispatchQueue::main().exec_async(move || {
        // SAFETY: we are on the main queue, as the TIS APIs require.
        let _ = tx.send(unsafe { layout_scan(c) });
    });
    match rx.recv_timeout(Duration::from_secs(2)) {
        Ok(Some(found)) => Ok(found),
        Ok(None) => Err(Error::Input(format!("no key types {c:?} on the current keyboard layout"))),
        Err(_) => Err(Error::Input("the main thread did not answer a keyboard-layout lookup".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_pane_follows_the_macos_version() {
        for (version, pane) in [
            ("15.7.4", "Accessibility"),
            ("26.7", "Accessibility"),
            ("27.0", "Device Control and Data Access"),
            ("27.2.1", "Device Control and Data Access"),
            ("27.3", "System & App Protection Override"),
            ("28.0", "System & App Protection Override"),
        ] {
            assert_eq!(control_pane_on(parse_version(version)), pane, "macOS {version}");
        }
    }

    #[test]
    fn knows_system_shortcuts() {
        for system in [vec![Key::Meta, Key::Space], vec![Key::Meta, Key::Tab], vec![Key::Control, Key::UpArrow]] {
            assert!(MacOs::is_system_shortcut(&system), "{system:?}");
        }
        for ordinary in [vec![Key::Meta, Key::Unicode('s')], vec![Key::Meta, Key::LeftArrow], vec![Key::Tab]] {
            assert!(!MacOs::is_system_shortcut(&ordinary), "{ordinary:?}");
        }
    }

    /// Not a test: shows what the limits of a job go by, without titles. Only looks.
    #[test]
    #[ignore]
    fn print_windows() {
        let name = |app: &Option<App>| app.as_ref().map_or("?".to_string(), |app| app.id.clone());
        let list = CGWindowListCopyWindowInfo(CGWindowListOption::OptionOnScreenOnly, 0).unwrap();
        println!("layer, alpha, process, owner, rectangle; front first");
        for i in 0..list.count() {
            // SAFETY: as in `windows`.
            let (window, owner, bounds) = unsafe {
                let window = &*list.value_at_index(i).cast::<CFDictionary>();
                let mut bounds = CGRect::default();
                CGRectMakeWithDictionaryRepresentation(value(window, "kCGWindowBounds"), &mut bounds);
                (window, value::<CFString>(window, "kCGWindowOwnerName").map(|o| o.to_string()), bounds)
            };
            let get = |key| number(window, key).unwrap_or(f64::NAN);
            let pid = get("kCGWindowOwnerPID") as i32;
            let (at, size) = (bounds.origin, bounds.size);
            println!(
                "{:>11} {:.2} {:6} {:40} {:20} ({}, {}) {}x{}",
                get("kCGWindowLayer"),
                get("kCGWindowAlpha"),
                pid,
                name(&app(pid)),
                owner.unwrap_or_default(),
                at.x,
                at.y,
                size.width,
                size.height
            );
        }
        let windows = windows().unwrap();
        println!("what a click in the middle of each app's window would hit:");
        for window in windows.iter().filter(|w| !w.title.is_empty() || w.app.is_some()) {
            let Rect { left, top, right, bottom } = window.input[0];
            let hit = crate::windows::at(&windows, ((left + right) / 2, (top + bottom) / 2));
            println!("  {:40} -> {}", name(&window.app), name(&hit.and_then(|w| w.app.clone())));
        }
        println!(
            "accessibility: {}, focus: {:?}",
            accessibility_granted(),
            focused_window().map(|w| w.map(|w| name(&w.app)))
        );
    }

    #[test]
    fn reads_the_real_macos_version() {
        let out = std::process::Command::new("sw_vers").arg("-productVersion").output().unwrap();
        let expected = String::from_utf8(out.stdout).unwrap();
        assert_eq!(os_version(), parse_version(expected.trim()));
    }
}
