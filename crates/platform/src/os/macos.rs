//! macOS privacy permissions (TCC). Capturing the screen needs Screen
//! Recording; injecting input needs Accessibility (which System Settings
//! calls something else since macOS 27, see `control_pane`). Both are granted
//! per app in System Settings > Privacy & Security, and tied to the app's
//! code signature, so a re-signed build must be granted again.

use std::ffi::{CStr, c_char, c_int};
use std::sync::Once;

use anycomputer_protocol::v1::Window;
use core_foundation::base::TCFType;
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::string::{CFString, CFStringRef};
use enigo::{Axis, Button, Enigo, Key, Mouse, NewConError, Settings};
use image::RgbaImage;
use objc2_core_foundation::CGPoint;
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation, CGEventType,
    CGMouseButton,
};

use super::{Control, OpenWindow, Os, Permission, Permissions};
use crate::input::input_err;

mod apps;
mod background;
mod elements;
mod window_list;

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
            control: control(),
            control_pane: control_pane(),
            control_by_hand: os_version() >= (27, 3),
            screen_recording: screen_recording_granted(),
        })
    }

    fn open_permission_settings(permission: Permission) -> std::io::Result<()> {
        // Asking first puts this app in the list, so that the user only has to
        // turn it on. Since macOS 27.3 that no longer works for control.
        let anchor = match permission {
            Permission::ScreenRecording => {
                request_screen_recording();
                "Privacy_ScreenCapture"
            }
            Permission::Control => {
                request_control();
                // On every version, whatever it calls the list. Since 27.3, the
                // one called "Accessibility" is `Privacy_AccessibilityApps`.
                "Privacy_Accessibility"
            }
        };
        let url = format!("x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension?{anchor}");
        let status = std::process::Command::new("/usr/bin/open").arg(url).status()?;
        if status.success() { Ok(()) } else { Err(std::io::Error::other(status.to_string())) }
    }

    fn keep_screen_on() -> Option<Box<dyn Send + Sync>> {
        Some(Box::new(DisplayAssertion::new()?))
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
            request_screen_recording();
        });
        Err(Error::Capture(missing_permission(
            "Screen Recording",
            "Screen & System Audio Recording",
            "restart anycomputer, or the app that started it",
        )))
    }

    fn apps() -> Vec<App> {
        apps::apps()
    }

    fn open_app(app: &App) -> Result<(), Error> {
        apps::open(app)
    }

    type Element = elements::Handle;

    fn elements(window: u32, part: Part) -> Result<Contents<Self::Element>, Error> {
        Self::check_input()?;
        elements::elements(window, part)
    }

    fn press(element: &Self::Element) -> Result<Pressed, Error> {
        elements::press(element)
    }

    fn windows() -> Result<Vec<OpenWindow>, Error> {
        Ok(background::windows())
    }

    fn capture_window(window: &OpenWindow) -> Result<RgbaImage, Error> {
        background::capture(window)
    }

    fn click_in(
        window: &OpenWindow,
        at: (i32, i32),
        button: Button,
        count: u32,
        modifiers: &[Key],
    ) -> Result<(), Error> {
        background::click(window, at, button, count, modifiers)
    }

    fn scroll_in(window: &OpenWindow, at: (i32, i32), amount: i32, axis: Axis, modifiers: &[Key]) -> Result<(), Error> {
        background::scroll(window, at, amount, axis, modifiers)
    }

    fn type_in(window: &OpenWindow, character: char) -> Result<(), Error> {
        background::type_character(window, character)
    }

    fn press_in(window: &OpenWindow, keys: &[Key]) -> Result<(), Error> {
        background::press(window, keys)
    }

    fn front_window() -> Option<Window> {
        window_list::front_window().map(Into::into)
    }

    fn since_typing() -> Option<Duration> {
        const HID_SYSTEM_STATE: i32 = 1;
        const KEY_DOWN: u32 = 10;
        // SAFETY: a plain call. It is negative or huge if no key was pressed yet.
        let seconds = unsafe { CGEventSourceSecondsSinceLastEventType(HID_SYSTEM_STATE, KEY_DOWN) };
        Duration::try_from_secs_f64(seconds).ok()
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

    /// enigo says in the event that the pointer moved the other way. The Dock
    /// opens only if it moves towards the edge, and games and 3D programs go by
    /// that direction too.
    fn move_pointer(enigo: &mut Enigo, x: i32, y: i32) -> Result<(), Error> {
        let (from_x, from_y) = enigo.location().map_err(input_err)?;
        let held = |button| CGEventSource::button_state(CGEventSourceStateID::HIDSystemState, button);
        let (kind, button) = if held(CGMouseButton::Left) {
            (CGEventType::LeftMouseDragged, CGMouseButton::Left)
        } else if held(CGMouseButton::Right) {
            (CGEventType::RightMouseDragged, CGMouseButton::Right)
        } else {
            (CGEventType::MouseMoved, CGMouseButton::Left) // The button is ignored here.
        };
        let event = CGEvent::new_mouse_event(None, kind, CGPoint::new(x.into(), y.into()), button)
            .ok_or_else(|| Error::Input("failed to create an event to move the pointer".into()))?;
        for (field, distance) in
            [(CGEventField::MouseEventDeltaX, x - from_x), (CGEventField::MouseEventDeltaY, y - from_y)]
        {
            CGEvent::set_integer_value_field(Some(&event), field, distance.into());
        }
        // Or macOS may merge several moves into one, which breaks drags.
        CGEvent::set_flags(Some(&event), CGEventFlags::MaskNonCoalesced);
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
        Ok(())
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
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> bool;
    static kAXTrustedCheckOptionPrompt: CFStringRef;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
    fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;
}

unsafe extern "C" {
    fn sysctlbyname(
        name: *const c_char,
        old: *mut c_void,
        old_len: *mut usize,
        new: *const c_void,
        new_len: usize,
    ) -> c_int;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

/// `RTLD_DEFAULT`: look in everything this process has loaded.
const ANYWHERE: *mut c_void = -2isize as *mut c_void;

fn accessibility_granted() -> bool {
    // SAFETY: argument-less query with no preconditions.
    unsafe { AXIsProcessTrusted() }
}

/// Since macOS 27.3, the user can allow control of chosen apps only, and then
/// `AXIsProcessTrusted` already says yes.
fn control() -> Control {
    if !accessibility_granted() {
        return Control::Off;
    }
    match controls_all_apps() {
        Some(false) => Control::SomeApps,
        // Before 27.3 there is only all or nothing.
        Some(true) | None => Control::On,
    }
}

/// `None` before macOS 27.3, which doesn't know the question.
fn controls_all_apps() -> Option<bool> {
    let target = ax_constant(c"kAXTrustedCheckOptionTargetBundleIdentifier")?;
    let all_apps = ax_constant(c"kAXTrustedCheckTargetAllApplications")?;
    let options = CFDictionary::from_CFType_pairs(&[(target, all_apps)]);
    // SAFETY: `options` is a valid dictionary for the duration of the call.
    Some(unsafe { AXIsProcessTrustedWithOptions(options.as_concrete_TypeRef()) })
}

/// A string constant that only newer versions of macOS have.
fn ax_constant(name: &CStr) -> Option<CFString> {
    // SAFETY: if there is a symbol with one of the names above, it is a
    // `CFStringRef` that is never released.
    unsafe {
        let symbol = dlsym(ANYWHERE, name.as_ptr()).cast::<CFStringRef>();
        let string = *symbol.as_ref()?;
        (!string.is_null()).then(|| CFString::wrap_under_get_rule(string))
    }
}

/// Up to macOS 27.2, shows the system prompt and puts this app in the list.
fn request_control() {
    // SAFETY: the constant is never released, and `options` is a valid
    // dictionary for the duration of the call.
    unsafe {
        let prompt = CFString::wrap_under_get_rule(kAXTrustedCheckOptionPrompt);
        let options = CFDictionary::from_CFType_pairs(&[(prompt, CFBoolean::true_value())]);
        AXIsProcessTrustedWithOptions(options.as_concrete_TypeRef());
    }
}

/// Shows the system prompt (once per app; afterwards the user must use System
/// Settings) and puts this app in the list.
fn request_screen_recording() {
    // SAFETY: no preconditions.
    unsafe { CGRequestScreenCaptureAccess() };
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

// ---- keeping the screen on -------------------------------------------------

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPMAssertionCreateWithName(kind: *const c_void, level: u32, name: *const c_void, id: *mut u32) -> i32;
    fn IOPMAssertionRelease(id: u32) -> i32;
}

/// `kIOPMAssertionLevelOn`
const ASSERTION_ON: u32 = 255;

/// What `caffeinate -d` does. `pmset -g assertions` lists it.
struct DisplayAssertion(u32);

impl DisplayAssertion {
    fn new() -> Option<Self> {
        let kind = cf_string(c"PreventUserIdleDisplaySleep")?;
        let name = cf_string(c"An agent is using this Mac")?;
        let mut id = 0;
        // SAFETY: both strings live until the call returns, and `id` is ours.
        let status = unsafe { IOPMAssertionCreateWithName(kind.0, ASSERTION_ON, name.0, &mut id) };
        if status != 0 {
            tracing::warn!("can't keep the screen on: IOKit error {status:#x}");
            return None;
        }
        Some(Self(id))
    }
}

impl Drop for DisplayAssertion {
    fn drop(&mut self) {
        // SAFETY: the ID is from `new`, and released only here.
        unsafe { IOPMAssertionRelease(self.0) };
    }
}

fn cf_string(s: &CStr) -> Option<Owned> {
    const UTF8: u32 = 0x0800_0100;
    // SAFETY: `s` is NUL-terminated UTF-8, and a null allocator is the default one.
    let string = unsafe { CFStringCreateWithCString(std::ptr::null(), s.as_ptr(), UTF8) };
    (!string.is_null()).then(|| Owned(string))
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
use crate::apps::App;
use crate::elements::{Contents, Part, Pressed};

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
    fn CFStringCreateWithCString(allocator: *const c_void, string: *const c_char, encoding: u32) -> *mut c_void;
}

const K_UC_KEY_ACTION_DISPLAY: u16 = 3;
const K_UC_KEY_TRANSLATE_NO_DEAD_KEYS_MASK: u32 = 1;
/// `shiftKey >> 8`, as UCKeyTranslate wants modifier state.
const SHIFT_STATE: u32 = 0x02;

/// Releases a Core Foundation object when dropped.
struct Owned(*mut c_void);

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: we own one reference, from a "Copy" or "Create" function.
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
        Ok(None) => Err(Error::InvalidArgument(format!(
            "no key types {c:?} on the current keyboard layout; type it as text instead"
        ))),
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

    /// Partial control goes unnoticed if Apple renames these.
    #[test]
    fn knows_partial_control_since_27_3() {
        assert_eq!(controls_all_apps().is_some(), os_version() >= (27, 3));
    }

    #[test]
    fn keeps_the_screen_on_until_dropped() {
        let listed = || {
            let out = std::process::Command::new("pmset").args(["-g", "assertions"]).output().unwrap();
            let pid = format!("pid {}(", std::process::id());
            let out = String::from_utf8_lossy(&out.stdout).into_owned();
            out.lines().any(|line| line.contains(&pid) && line.contains("PreventUserIdleDisplaySleep"))
        };
        assert!(!listed());
        let on = MacOs::keep_screen_on().unwrap();
        assert!(listed());
        drop(on);
        assert!(!listed());
    }

    #[test]
    fn reads_the_real_macos_version() {
        let out = std::process::Command::new("sw_vers").arg("-productVersion").output().unwrap();
        let expected = String::from_utf8(out.stdout).unwrap();
        assert_eq!(os_version(), parse_version(expected.trim()));
    }
}
