//! Locking the Mac, and whether it is locked.
//!
//! Neither has a public API: macOS's own menu uses the same call, and the state
//! is a key of the session that Apple doesn't document.

use std::ffi::{CStr, c_char, c_void};
use std::path::PathBuf;
use std::sync::LazyLock;

use anyhow::{Result, ensure};
use core_foundation::base::{CFType, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::string::CFString;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGSessionCopyCurrentDictionary() -> CFDictionaryRef;
}

static LOCK: LazyLock<Option<unsafe extern "C" fn() -> i32>> = LazyLock::new(|| {
    const LOGIN: &CStr = c"/System/Library/PrivateFrameworks/login.framework/Versions/Current/login";
    // SAFETY: both names are C strings, and the function has this type.
    unsafe {
        let login = libc::dlopen(LOGIN.as_ptr(), libc::RTLD_LAZY);
        if login.is_null() {
            return None;
        }
        let lock = libc::dlsym(login, c"SACLockScreenImmediate".as_ptr());
        (!lock.is_null()).then(|| std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> i32>(lock))
    }
});

pub fn can_lock() -> bool {
    LOCK.is_some()
}

pub fn lock() {
    if let Some(lock) = *LOCK {
        // SAFETY: it takes nothing.
        let status = unsafe { lock() };
        println!("locking: {status}");
    }
}

fn session_flag(name: &'static str) -> Option<bool> {
    // SAFETY: it returns a dictionary that we own, or null.
    let session = unsafe { CGSessionCopyCurrentDictionary() };
    if session.is_null() {
        return None;
    }
    // SAFETY: as above, and its keys are strings.
    let session: CFDictionary<CFString, CFType> = unsafe { TCFType::wrap_under_create_rule(session) };
    let value = session.find(CFString::from_static_string(name))?;
    value.downcast::<CFBoolean>().map(Into::into)
}

/// The key is missing while the Mac isn't locked.
pub fn is_locked() -> bool {
    session_flag("CGSSessionScreenIsLocked").unwrap_or(false)
}

/// Whether this user's session is the one on the screen.
pub fn on_console() -> bool {
    session_flag("kCGSSessionOnConsoleKey").unwrap_or(false)
}

pub fn path_of(pid: i32) -> Result<PathBuf> {
    let mut buf = [0 as c_char; 4096];
    // SAFETY: the length is that of `buf`.
    let len = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    ensure!(len > 0, "can't tell what process {pid} is");
    // SAFETY: it wrote a C string.
    Ok(unsafe { CStr::from_ptr(buf.as_ptr()) }.to_str()?.into())
}
