//! What anyone at the Mac types and clicks.
//!
//! Everything that doesn't come from the agent's own process counts as a
//! person's, and is dropped while the Mac is unlocked.

use std::ffi::c_void;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::ptr::null_mut;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use anycomputer_away::session::End;
use anyhow::{Context, Result, ensure};
use core_foundation::base::TCFType;
use core_foundation::mach_port::{CFMachPort, CFMachPortRef};
use core_foundation::runloop::{CFRunLoop, kCFRunLoopCommonModes};

type Callback = extern "C" fn(*mut c_void, u32, *mut c_void, *mut c_void) -> *mut c_void;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        events: u64,
        callback: Callback,
        info: *mut c_void,
    ) -> CFMachPortRef;
    fn CGEventTapIsEnabled(tap: CFMachPortRef) -> bool;
    fn CGEventGetIntegerValueField(event: *mut c_void, field: u32) -> i64;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}

const HID_TAP: u32 = 0;
const FIRST: u32 = 0;
/// Able to drop events, not only to see them.
const ACTIVE: u32 = 0;
/// Every kind of event: also gestures, and the special keys.
const ALL: u64 = u64::MAX;
const DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
const DISABLED_BY_USER: u32 = 0xFFFF_FFFF;
/// `kCGEventSourceUnixProcessID`: 0 for a real keyboard or mouse.
const SOURCE_PID: u32 = 41;

struct Watch {
    agent: i64,
    keep: Arc<AtomicBool>,
    end: Box<dyn Fn(End) + Send>,
}

pub struct Tap {
    port: CFMachPort,
    keep: Arc<AtomicBool>,
}

extern "C" fn on_event(_: *mut c_void, kind: u32, event: *mut c_void, info: *mut c_void) -> *mut c_void {
    // SAFETY: the `Watch` that `start` leaked.
    let watch = unsafe { &*info.cast::<Watch>() };
    if matches!(kind, DISABLED_BY_TIMEOUT | DISABLED_BY_USER) {
        (watch.end)(End::Blind);
        return event;
    }
    // SAFETY: a valid event, and a field that every event has.
    if unsafe { CGEventGetIntegerValueField(event, SOURCE_PID) } == watch.agent {
        return event;
    }
    (watch.end)(End::Touched);
    if watch.keep.load(Ordering::SeqCst) { null_mut() } else { event }
}

impl Tap {
    /// Calls `end` whenever somebody touches the Mac. Drops nothing yet.
    pub fn start(agent: i32, end: impl Fn(End) + Send + 'static) -> Result<Self> {
        ensure!(agent > 1, "{agent} can't be the agent's process");
        // SAFETY: no preconditions.
        ensure!(unsafe { AXIsProcessTrusted() }, "the guard lacks the permission to control this Mac");
        let keep = Arc::new(AtomicBool::new(false));
        let watch = Watch { agent: agent.into(), keep: keep.clone(), end: Box::new(end) };
        // Until the process ends, as events may come as long as the tap exists.
        let info = Box::into_raw(Box::new(watch));
        // SAFETY: the callback has the right type, and `info` stays valid.
        let port = unsafe { CGEventTapCreate(HID_TAP, FIRST, ACTIVE, ALL, on_event, info.cast()) };
        ensure!(!port.is_null(), "macOS doesn't let the guard keep input from the desktop");
        // SAFETY: we own it, and it isn't null.
        let port = unsafe { CFMachPort::wrap_under_create_rule(port) };
        let source = port.create_runloop_source(0).ok().context("can't watch for input")?;
        let source = Sendable(source);
        let (ready, started) = mpsc::channel();
        // A thread of its own, as macOS turns off a tap that answers slowly.
        std::thread::spawn(move || {
            let source = source;
            // SAFETY: a constant of Core Foundation.
            CFRunLoop::get_current().add_source(&source.0, unsafe { kCFRunLoopCommonModes });
            let _ = ready.send(());
            CFRunLoop::run_current();
        });
        started.recv_timeout(Duration::from_secs(2)).context("the thread for input didn't start")?;
        Ok(Self { port, keep })
    }

    /// Whether to drop a person's input from now on.
    pub fn keep_input(&self, keep: bool) {
        self.keep.store(keep, Ordering::SeqCst);
    }

    /// Without the permission, macOS may hang on a tap that can drop events.
    pub fn works(&self) -> bool {
        // SAFETY: the port is valid.
        unsafe { AXIsProcessTrusted() && CGEventTapIsEnabled(self.port.as_concrete_TypeRef()) }
    }
}

/// Core Foundation's run loop sources may be used from any thread.
struct Sendable(core_foundation::runloop::CFRunLoopSource);
// SAFETY: as above.
unsafe impl Send for Sendable {}

/// While a password field has the focus, macOS shows keys to nobody else. So a
/// person's would reach the desktop, and we would not know.
pub fn keyboard_is_hidden() -> bool {
    // SAFETY: no preconditions.
    unsafe { IsSecureEventInputEnabled() != 0 }
}

/// Whether the other end runs as root, as the plug-in does.
pub fn is_root(stream: &UnixStream) -> bool {
    let (mut uid, mut gid) = (u32::MAX, u32::MAX);
    // SAFETY: both are valid for writing.
    unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) == 0 && uid == 0 }
}
