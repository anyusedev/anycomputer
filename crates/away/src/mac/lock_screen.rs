//! Makes the lock screen try an unlock, as if somebody had typed a password.
//! That has macOS ask the plug-in first. The text isn't a password, and macOS
//! refuses it if the plug-in says no.
//!
//! The names of the lock screen's parts are Apple's own and can change. They
//! are the ones that HyperNeo's guardian uses, which is Apache-2.0.

use std::ffi::c_void;
use std::process::Command;
use std::ptr::null;

use anyhow::{Context, Result, ensure};
use core_foundation::array::CFArray;
use core_foundation::base::{CFType, CFTypeRef, TCFType};
use core_foundation::string::{CFString, CFStringRef};

type Element = *const c_void;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementCreateApplication(pid: i32) -> Element;
    fn AXUIElementSetMessagingTimeout(element: Element, seconds: f32) -> i32;
    fn AXUIElementCopyAttributeValue(element: Element, name: CFStringRef, value: *mut CFTypeRef) -> i32;
    fn AXUIElementSetAttributeValue(element: Element, name: CFStringRef, value: CFTypeRef) -> i32;
    fn AXUIElementPerformAction(element: Element, name: CFStringRef) -> i32;
}

const FIELD: &str = "UserPasswordTextField";
const BUTTON: &str = "LUIBUTTON_GO";
/// `kAXErrorCannotComplete`: no answer in time. It may have worked all the same.
const NO_ANSWER: i32 = -25204;
const TEXT: &str = "anycomputer";

/// Returns false if the password field isn't there yet. Asks `go` before it
/// enters anything, as the person may have come back.
pub fn submit(go: impl Fn() -> bool) -> Result<bool> {
    let pid = Command::new("/usr/bin/pgrep").args(["-x", "-u", &uid(), "loginwindow"]).output()?;
    let pid = String::from_utf8(pid.stdout)?;
    let pid: i32 = pid.lines().next().and_then(|pid| pid.parse().ok()).context("there is no login window")?;
    // SAFETY: it returns an element that we own, or null.
    let app = unsafe { AXUIElementCreateApplication(pid) };
    ensure!(!app.is_null(), "can't reach the login window");
    // SAFETY: as above.
    let app = unsafe { CFType::wrap_under_create_rule(app) };
    // SAFETY: a valid element.
    unsafe { AXUIElementSetMessagingTimeout(app.as_CFTypeRef(), 0.5) };
    let Some(field) = find(&app, FIELD, 0) else { return Ok(false) };
    if !go() {
        return Ok(false);
    }
    let value = CFString::from_static_string(TEXT);
    let name = CFString::from_static_string("AXValue");
    // SAFETY: valid objects of the right types.
    let set =
        unsafe { AXUIElementSetAttributeValue(field.as_CFTypeRef(), name.as_concrete_TypeRef(), value.as_CFTypeRef()) };
    ensure!(set == 0, "the password field can't be filled ({set})");
    let (target, action) = match find(&app, BUTTON, 0) {
        Some(button) => (button, "AXPress"),
        None => (field, "AXConfirm"),
    };
    let action = CFString::from_static_string(action);
    // SAFETY: as above.
    let done = unsafe { AXUIElementPerformAction(target.as_CFTypeRef(), action.as_concrete_TypeRef()) };
    ensure!(matches!(done, 0 | NO_ANSWER), "the lock screen can't be used ({done})");
    Ok(true)
}

fn uid() -> String {
    // SAFETY: no preconditions.
    unsafe { libc::getuid() }.to_string()
}

fn attribute(element: &CFType, name: &'static str) -> Option<CFType> {
    let name = CFString::from_static_string(name);
    let mut value = null();
    // SAFETY: valid objects, and a value that we own if it succeeds.
    unsafe {
        let status = AXUIElementCopyAttributeValue(element.as_CFTypeRef(), name.as_concrete_TypeRef(), &mut value);
        (status == 0 && !value.is_null()).then(|| CFType::wrap_under_create_rule(value))
    }
}

fn find(element: &CFType, identifier: &str, depth: u32) -> Option<CFType> {
    if depth > 12 {
        return None;
    }
    let name = attribute(element, "AXIdentifier").and_then(|name| name.downcast::<CFString>());
    if name.is_some_and(|name| name == identifier) {
        return Some(element.clone());
    }
    let children = attribute(element, "AXChildren")?.downcast::<CFArray>()?;
    children.iter().find_map(|child| {
        // SAFETY: the array has elements, and keeps them while we take our own reference.
        find(&unsafe { CFType::wrap_under_get_rule(*child) }, identifier, depth + 1)
    })
}
