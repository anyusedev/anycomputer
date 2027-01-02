//! Apple's interface for authorization plug-ins (Security/AuthorizationPlugin.h).

use std::ffi::{CStr, c_char, c_void};
use std::os::unix::fs::MetadataExt;
use std::panic::catch_unwind;
use std::time::Duration;

use crate::{MECHANISM, ask, socket_path, trust};

/// The password has to wait for this.
const LIMIT: Duration = Duration::from_secs(1);

/// The versions of macOS, as major and minor, on which every test passed. On any
/// other one the answer is no, as an update may change what an unlock does.
/// Empty: nothing has been tested yet.
const TESTED: &[(u32, u32)] = &[];

const ALLOW: u32 = 0;
const DENY: u32 = 1;
const OK: i32 = 0;
const INTERNAL_ERROR: i32 = -60008;
const INVALID_TAG: i32 = -60003;

type Engine = *mut c_void;

/// `AuthorizationCallbacks`, up to what is used here.
#[repr(C)]
pub struct Callbacks {
    version: u32,
    set_result: extern "C" fn(Engine, u32) -> i32,
    request_interrupt: extern "C" fn(Engine) -> i32,
    did_deactivate: extern "C" fn(Engine) -> i32,
}

#[repr(C)]
pub struct Interface {
    version: u32,
    plugin_destroy: extern "C" fn(*mut c_void) -> i32,
    mechanism_create: extern "C" fn(*mut c_void, Engine, *const c_char, *mut *mut Mechanism) -> i32,
    mechanism_invoke: extern "C" fn(*mut Mechanism) -> i32,
    mechanism_deactivate: extern "C" fn(*mut Mechanism) -> i32,
    mechanism_destroy: extern "C" fn(*mut Mechanism) -> i32,
}

pub struct Mechanism {
    callbacks: *const Callbacks,
    engine: Engine,
}

static INTERFACE: Interface = Interface {
    version: 0,
    plugin_destroy,
    mechanism_create,
    mechanism_invoke,
    mechanism_deactivate,
    mechanism_destroy,
};

/// SAFETY: called by macOS, with pointers that are valid as its header says.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AuthorizationPluginCreate(
    callbacks: *const Callbacks,
    plugin: *mut *mut c_void,
    interface: *mut *const Interface,
) -> i32 {
    // SAFETY: as above. The callbacks outlive the plug-in, which is all it is.
    unsafe {
        *plugin = callbacks.cast_mut().cast();
        *interface = &INTERFACE;
    }
    OK
}

extern "C" fn plugin_destroy(_: *mut c_void) -> i32 {
    OK
}

extern "C" fn mechanism_create(
    plugin: *mut c_void,
    engine: Engine,
    id: *const c_char,
    out: *mut *mut Mechanism,
) -> i32 {
    if id.is_null() || out.is_null() || plugin.is_null() {
        return INTERNAL_ERROR;
    }
    // SAFETY: macOS gives a C string, and room for a pointer.
    unsafe {
        if CStr::from_ptr(id).to_bytes() != MECHANISM.as_bytes() {
            return INVALID_TAG;
        }
        *out = Box::into_raw(Box::new(Mechanism { callbacks: plugin.cast(), engine }));
    }
    OK
}

extern "C" fn mechanism_invoke(mechanism: *mut Mechanism) -> i32 {
    let result = if catch_unwind(may_unlock).unwrap_or(false) { ALLOW } else { DENY };
    // SAFETY: ours, from `mechanism_create`.
    unsafe { ((*(*mechanism).callbacks).set_result)((*mechanism).engine, result) }
}

extern "C" fn mechanism_deactivate(mechanism: *mut Mechanism) -> i32 {
    // SAFETY: as above.
    unsafe { ((*(*mechanism).callbacks).did_deactivate)((*mechanism).engine) }
}

extern "C" fn mechanism_destroy(mechanism: *mut Mechanism) -> i32 {
    // SAFETY: as above, and macOS doesn't use it again.
    drop(unsafe { Box::from_raw(mechanism) });
    OK
}

fn may_unlock() -> bool {
    if !cfg!(feature = "untested-macos") && !os_version().is_some_and(|version| TESTED.contains(&version)) {
        return false;
    }
    // The user whose session is on the screen. Root has it at the login window.
    let Ok(console) = std::fs::metadata("/dev/console") else { return false };
    let uid = console.uid();
    uid != 0 && ask(&socket_path(uid), LIMIT, move |guard| trust::is_guard(guard, uid))
}

fn os_version() -> Option<(u32, u32)> {
    let mut buf = [0u8; 32];
    let mut len = buf.len();
    // SAFETY: the name is NUL-terminated, and `len` is the size of `buf`.
    let status = unsafe {
        let name = c"kern.osproductversion".as_ptr();
        libc::sysctlbyname(name, buf.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0)
    };
    if status != 0 {
        return None;
    }
    let text = CStr::from_bytes_until_nul(&buf).ok()?.to_str().ok()?;
    let mut parts = text.split('.').map(|part| part.parse().ok());
    Some((parts.next()??, parts.next().flatten().unwrap_or(0)))
}
