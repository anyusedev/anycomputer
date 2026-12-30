//! macOS privacy permissions (TCC). Capturing the screen needs Screen
//! Recording; injecting input needs Accessibility. Both are granted per app
//! in System Settings > Privacy & Security, and tied to the app's code
//! signature, so a re-signed build must be granted again.

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
}

#[derive(Debug, Clone, Copy, serde::Serialize)]
pub struct Permissions {
    pub accessibility: bool,
    pub screen_recording: bool,
}

pub fn check() -> Permissions {
    Permissions { accessibility: accessibility_granted(), screen_recording: screen_recording_granted() }
}

pub fn accessibility_granted() -> bool {
    // SAFETY: argument-less query with no preconditions.
    unsafe { AXIsProcessTrusted() }
}

pub fn screen_recording_granted() -> bool {
    // SAFETY: argument-less query with no preconditions.
    unsafe { CGPreflightScreenCaptureAccess() }
}

/// Error text for a missing permission, phrased for the model to relay.
pub fn missing_permission(permission: &str, settings_pane: &str, then: &str) -> String {
    format!(
        "this app lacks the macOS {permission} permission; ask the user to allow it in System Settings > \
         Privacy & Security > {settings_pane}, then {then}"
    )
}

/// Show the system prompt for Screen Recording (once per app; afterwards
/// the user must use System Settings).
pub fn request_screen_recording() -> bool {
    // SAFETY: no preconditions.
    unsafe { CGRequestScreenCaptureAccess() }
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
pub fn keycode_for_char(c: char) -> Result<(u16, bool), Error> {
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
