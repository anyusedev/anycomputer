//! Windows specifics: DPI awareness, pointer placement across monitors,
//! keyboard-layout lookup, and noticing when Windows would silently drop our
//! input.
//!
//! The server works in physical pixels of the virtual desktop throughout, so
//! the process must be per-monitor DPI aware (see [`become_dpi_aware`]).

use enigo::{Direction, Enigo, Key, Keyboard};
use windows::Win32::Foundation::{CloseHandle, E_ACCESSDENIED, HANDLE, HWND, POINT};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
    TokenIntegrityLevel,
};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, OpenInputDesktop,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, DPI_AWARENESS_PER_MONITOR_AWARE, GetAwarenessFromDpiAwarenessContext,
    GetThreadDpiAwarenessContext, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayout, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_MOVE, MOUSEEVENTF_VIRTUALDESK,
    MOUSEINPUT, SendInput, VkKeyScanExW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetSystemMetrics, GetWindowThreadProcessId, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WindowFromPoint,
};

use xcap::Monitor;

use super::Os;
use crate::Error;
use crate::input::input_err;

pub(crate) struct Windows;

impl Os for Windows {
    fn prepare_process() {
        become_dpi_aware();
    }

    fn check_desktop() -> Result<(), Error> {
        check_desktop()
    }

    fn check_pointer_target((x, y): (i32, i32)) -> Result<(), Error> {
        // SAFETY: plain query.
        check_window(unsafe { WindowFromPoint(POINT { x, y }) })
    }

    fn check_keyboard_target() -> Result<(), Error> {
        // SAFETY: plain query.
        check_window(unsafe { GetForegroundWindow() })
    }

    /// Logical space is already physical pixels; xcap's `scale_factor` is the
    /// display scaling setting.
    fn pixel_scale(_: &Monitor) -> Result<f64, Error> {
        Ok(1.0)
    }

    fn move_pointer(_: &mut Enigo, x: i32, y: i32) -> Result<(), Error> {
        move_pointer(x, y)
    }

    /// enigo's `text` presses Return for "\n" and then types the character as
    /// well (same for tabs), so press those keys ourselves.
    fn type_text(enigo: &mut Enigo, text: &str) -> Result<(), Error> {
        for part in text.split_inclusive(['\r', '\n', '\t']) {
            let (key, text) = match part.chars().last() {
                Some('\n') => (Some(Key::Return), &part[..part.len() - 1]),
                Some('\t') => (Some(Key::Tab), &part[..part.len() - 1]),
                // "\r\n" is one line break.
                Some('\r') => (None, &part[..part.len() - 1]),
                _ => (None, part),
            };
            enigo.text(text).map_err(input_err)?;
            if let Some(key) = key {
                enigo.key(key, Direction::Click).map_err(input_err)?;
            }
        }
        Ok(())
    }

    fn keys_for_char(c: char) -> Result<Vec<Key>, Error> {
        keys_for_char(c)
    }
}

/// Make this process see real pixels. Without it, Windows scales the
/// coordinates of pointer calls but not of screenshots, so on a display at
/// 150% clicks land 1.5x too far from the top left. Does nothing if the
/// process already chose (the desktop app's event loop does).
fn become_dpi_aware() {
    // SAFETY: no preconditions; fails if the awareness is already set.
    let aware = unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        GetAwarenessFromDpiAwarenessContext(GetThreadDpiAwarenessContext()) == DPI_AWARENESS_PER_MONITOR_AWARE
    };
    if !aware {
        tracing::warn!("this process is not per-monitor DPI aware; clicks will be off on scaled displays");
    }
}

/// Move the pointer to a point on any monitor. (enigo's absolute moves are
/// relative to the primary monitor only.)
fn move_pointer(x: i32, y: i32) -> Result<(), Error> {
    // SAFETY: plain queries.
    let (left, top, width, height) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: normalize(x, left, width),
                dy: normalize(y, top, height),
                dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                ..Default::default()
            },
        },
    };
    // SAFETY: `input` is a fully initialized mouse event.
    if unsafe { SendInput(&[input], size_of::<INPUT>() as i32) } == 1 {
        Ok(())
    } else {
        Err(Error::Input("Windows blocked the pointer move".into()))
    }
}

/// Pixel -> the 0..=65535 range `SendInput` takes. Windows converts back
/// rounding down, so round up here to land on exactly the same pixel.
fn normalize(pixel: i32, origin: i32, size: i32) -> i32 {
    let (offset, size) = (i64::from(pixel) - i64::from(origin), i64::from(size.max(1)));
    ((offset * 65536 + size - 1).div_euclid(size)).clamp(0, 65535) as i32
}

/// The keys that type `c` on the current layout: Shift/Ctrl/Alt as needed,
/// then the key itself. enigo leaves the modifier bits in the key code, so
/// it can't press e.g. "A" or "+".
fn keys_for_char(c: char) -> Result<Vec<Key>, Error> {
    let unmapped = || {
        Error::InvalidArgument(format!("no key types {c:?} on the current keyboard layout; type it as text instead"))
    };
    let mut buf = [0u16; 2];
    let &mut [unit] = c.encode_utf16(&mut buf) else { return Err(unmapped()) };
    // SAFETY: plain queries; a null window gives this thread's layout.
    let scan = unsafe {
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
        VkKeyScanExW(unit, GetKeyboardLayout(thread))
    };
    let [vk, modifiers] = scan.to_le_bytes();
    if vk == 0xff && modifiers == 0xff {
        return Err(unmapped());
    }
    let mut keys = Vec::new();
    for (bit, key) in [(1, Key::Shift), (2, Key::Control), (4, Key::Alt)] {
        if modifiers & bit != 0 {
            keys.push(key);
        }
    }
    keys.push(Key::Other(vk.into()));
    Ok(keys)
}

/// Fail while Windows shows its secure desktop, which apps can neither
/// capture nor control.
fn check_desktop() -> Result<(), Error> {
    // SAFETY: the handle is closed right away.
    unsafe {
        let desktop = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS).map_err(|_| {
            Error::Refused(
                "Windows is locked or is showing an administrator (UAC) prompt, which apps can't see or control; \
                 ask the user to unlock it or answer the prompt"
                    .into(),
            )
        })?;
        let _ = CloseDesktop(desktop);
    }
    Ok(())
}

/// Fail if input to this window would go to a more privileged app. Windows
/// drops such input without reporting an error.
fn check_window(window: HWND) -> Result<(), Error> {
    let mut pid = 0;
    // SAFETY: `pid` outlives the call; a null or stale window leaves it 0.
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    // SAFETY: no preconditions.
    if pid == 0 || pid == unsafe { GetCurrentProcessId() } {
        return Ok(());
    }
    // SAFETY: the pseudo handle is always valid.
    let Ok(own) = integrity_level(unsafe { GetCurrentProcess() }) else { return Ok(()) };
    // SAFETY: the handle is closed below.
    let theirs = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.and_then(|process| {
        let level = integrity_level(process);
        // SAFETY: we own the handle.
        let _ = unsafe { CloseHandle(process) };
        level
    });
    if outranks(theirs, own) {
        return Err(Error::Refused(
            "that window belongs to an app running as administrator, and Windows ignores input sent to it from here; \
             ask the user to do this step"
                .into(),
        ));
    }
    Ok(())
}

/// Integrity level of a process running as administrator.
const HIGH: u32 = 0x3000;

/// An elevated process doesn't let a normal one read its token, so being
/// denied counts as outranked unless we are elevated ourselves.
fn outranks(theirs: windows::core::Result<u32>, own: u32) -> bool {
    match theirs {
        Ok(level) => level > own,
        Err(e) => e.code() == E_ACCESSDENIED && own < HIGH,
    }
}

fn integrity_level(process: HANDLE) -> windows::core::Result<u32> {
    // SAFETY: the buffer is large enough for the label plus its SID (at most
    // 68 bytes) and aligned for both, and is only read after a successful call.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(process, TOKEN_QUERY, &mut token)?;
        let mut buf = [0u64; 16];
        let mut len = 0;
        let read = GetTokenInformation(
            token,
            TokenIntegrityLevel,
            Some(buf.as_mut_ptr().cast()),
            size_of_val(&buf) as u32,
            &mut len,
        );
        let _ = CloseHandle(token);
        read?;
        let sid = (*buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        let last = u32::from(*GetSidSubAuthorityCount(sid)).saturating_sub(1);
        Ok(*GetSidSubAuthority(sid, last))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalized_pixels_round_trip() {
        // (origin, size): one display, a wide pair, and one left of the primary.
        for (origin, size) in [(0, 1920), (0, 5120), (-2560, 4480), (-1080, 7680)] {
            for pixel in origin..origin + size {
                let n = i64::from(normalize(pixel, origin, size));
                assert_eq!((n * i64::from(size) / 65536) as i32 + origin, pixel);
            }
        }
    }

    #[test]
    fn privileged_windows_are_detected() {
        let denied = || Err(E_ACCESSDENIED.into());
        assert!(!outranks(Ok(0x2000), 0x2000));
        assert!(!outranks(Ok(0x1000), 0x2000));
        assert!(outranks(Ok(HIGH), 0x2000));
        assert!(outranks(denied(), 0x2000));
        assert!(!outranks(denied(), HIGH));
    }

    #[test]
    fn reads_own_integrity_level() {
        // SAFETY: the pseudo handle is always valid.
        let level = integrity_level(unsafe { GetCurrentProcess() }).unwrap();
        assert!((0x1000..=0x4000).contains(&level), "{level:#x}");
    }

    #[test]
    fn characters_map_to_keys() {
        // Letters are on the same virtual keys on every Latin layout.
        assert_eq!(keys_for_char('a').unwrap(), vec![Key::Other(0x41)]);
        assert_eq!(keys_for_char('A').unwrap(), vec![Key::Shift, Key::Other(0x41)]);
        assert!(keys_for_char('😀').is_err());
    }
}
