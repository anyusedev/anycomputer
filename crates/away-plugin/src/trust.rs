//! Who is at the other end: checked by Apple's code signature, for the exact
//! process that made the connection (its audit token, not its reusable pid).

use std::ffi::{CString, c_char, c_void};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::ptr::null;

/// Signed with our Developer ID certificate as the guard. A build for a
/// throwaway Mac, which doesn't get that certificate, can name its own.
pub const GUARD: &str = match option_env!("ANYCOMPUTER_AWAY_GUARD_REQUIREMENT") {
    Some(own) => own,
    None => {
        "anchor apple generic and identifier \"dev.anyuse.anycomputer.guard\" and certificate \
         leaf[subject.OU] = \"EV27867DV2\" and certificate leaf[field.1.2.840.113635.100.6.1.13] exists"
    }
};
/// The app, which is the only one that may start the guard.
pub const APP: &str = match option_env!("ANYCOMPUTER_AWAY_APP_REQUIREMENT") {
    Some(own) => own,
    None => {
        "anchor apple generic and identifier \"dev.anyuse.anycomputer\" and certificate \
         leaf[subject.OU] = \"EV27867DV2\" and certificate leaf[field.1.2.840.113635.100.6.1.13] exists"
    }
};

/// `audit_token_t`.
#[repr(C)]
#[derive(Clone, Copy)]
struct AuditToken([u32; 8]);

type CFTypeRef = *const c_void;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    fn CFDataCreate(alloc: CFTypeRef, bytes: *const u8, len: isize) -> CFTypeRef;
    fn CFNumberCreate(alloc: CFTypeRef, kind: isize, value: *const c_void) -> CFTypeRef;
    fn CFStringCreateWithCString(alloc: CFTypeRef, text: *const c_char, encoding: u32) -> CFTypeRef;
    fn CFDictionaryCreate(
        alloc: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        count: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CFTypeRef;
    fn CFRelease(object: CFTypeRef);
}

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecGuestAttributeAudit: CFTypeRef;
    static kSecGuestAttributePid: CFTypeRef;
    fn SecCodeCopyGuestWithAttributes(host: CFTypeRef, attrs: CFTypeRef, flags: u32, code: *mut CFTypeRef) -> i32;
    fn SecRequirementCreateWithString(text: CFTypeRef, flags: u32, requirement: *mut CFTypeRef) -> i32;
    fn SecCodeCheckValidity(code: CFTypeRef, flags: u32, requirement: CFTypeRef) -> i32;
}

const UTF8: u32 = 0x0800_0100;
const SINT32: isize = 3;
/// `kSecCSStrictValidate`.
const STRICT: u32 = 1 << 4;
const SOL_LOCAL: i32 = 0;
const LOCAL_PEERTOKEN: i32 = 6;

/// Releases a Core Foundation object that we own.
struct Owned(CFTypeRef);

impl Owned {
    fn new(object: CFTypeRef) -> Option<Self> {
        (!object.is_null()).then_some(Self(object))
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: we own one reference, and it isn't null.
        unsafe { CFRelease(self.0) }
    }
}

/// Whether the other end is the guard, run by this user.
pub fn is_guard(stream: &UnixStream, uid: u32) -> bool {
    let Some(token) = peer(stream) else { return false };
    // The second value of a token is the effective user.
    // SAFETY: a null-terminated Core Foundation constant, and plain data.
    token.0[1] == uid
        && Owned::new(unsafe { CFDataCreate(null(), token.0.as_ptr().cast(), 32) })
            .is_some_and(|data| unsafe { signed(kSecGuestAttributeAudit, data, GUARD) })
}

/// Whether the process with this pid is the app.
pub fn is_app(pid: i32) -> bool {
    // SAFETY: as above; the number is copied.
    Owned::new(unsafe { CFNumberCreate(null(), SINT32, (&raw const pid).cast()) })
        .is_some_and(|number| unsafe { signed(kSecGuestAttributePid, number, APP) })
}

fn peer(stream: &UnixStream) -> Option<AuditToken> {
    let mut token = AuditToken([0; 8]);
    let mut len = size_of::<AuditToken>() as libc::socklen_t;
    // SAFETY: `len` is the size of `token`.
    let status =
        unsafe { libc::getsockopt(stream.as_raw_fd(), SOL_LOCAL, LOCAL_PEERTOKEN, (&raw mut token).cast(), &mut len) };
    (status == 0 && len as usize == size_of::<AuditToken>()).then_some(token)
}

/// SAFETY: `attribute` is one of the kSecGuestAttribute keys, and `value` has
/// the type that it wants.
unsafe fn signed(attribute: CFTypeRef, value: Owned, requirement: &str) -> bool {
    let Ok(text) = CString::new(requirement) else { return false };
    // SAFETY: each object is checked for null before it is used, and released.
    unsafe {
        let Some(attributes) = Owned::new(CFDictionaryCreate(
            null(),
            &attribute,
            &value.0,
            1,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        )) else {
            return false;
        };
        let Some(text) = Owned::new(CFStringCreateWithCString(null(), text.as_ptr(), UTF8)) else { return false };
        let (mut code, mut wanted) = (null(), null());
        if SecCodeCopyGuestWithAttributes(null(), attributes.0, 0, &mut code) != 0 {
            return false;
        }
        let Some(code) = Owned::new(code) else { return false };
        if SecRequirementCreateWithString(text.0, 0, &mut wanted) != 0 {
            return false;
        }
        // Without a requirement, any valid signature would do.
        let Some(wanted) = Owned::new(wanted) else { return false };
        SecCodeCheckValidity(code.0, STRICT, wanted.0) == 0
    }
}
