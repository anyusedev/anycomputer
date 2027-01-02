//! Opening the app when the person logs in, which only they turn on. Tools that
//! connect over HTTP can't open the app by themselves. Only on macOS so far.

use objc2_foundation::NSAppleEventManager;
use objc2_service_management::{SMAppService, SMAppServiceStatus};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenAtLogin {
    On,
    Off,
    /// Asked for, but turned off in System Settings, and only allowed there.
    Refused,
}

pub fn status() -> OpenAtLogin {
    // SAFETY: plain calls without arguments.
    match unsafe { SMAppService::mainAppService().status() } {
        SMAppServiceStatus::Enabled => OpenAtLogin::On,
        SMAppServiceStatus::RequiresApproval => OpenAtLogin::Refused,
        _ => OpenAtLogin::Off,
    }
}

pub fn set(on: bool) -> Result<(), String> {
    // SAFETY: as above.
    let result = unsafe {
        let app = SMAppService::mainAppService();
        if on { app.registerAndReturnError() } else { app.unregisterAndReturnError() }
    };
    match (result, status()) {
        // Registering can fail just because of this.
        (_, OpenAtLogin::Refused) if on => {
            // SAFETY: as above.
            unsafe { SMAppService::openSystemSettingsLoginItems() };
            Err("macOS doesn't allow it yet: turn on anycomputer in the Login Items that just opened.".into())
        }
        (Err(e), now) if on != (now == OpenAtLogin::On) => Err(format!("macOS refused: {}", e.localizedDescription())),
        _ => Ok(()),
    }
}

/// Whether macOS has just opened the app because the person logged in. Only
/// works while the app is starting.
pub fn opened_at_login() -> bool {
    /// `keyAEPropData` and `keyAELaunchedAsLogInItem`.
    const PROPERTY: u32 = u32::from_be_bytes(*b"prdt");
    const AT_LOGIN: u32 = u32::from_be_bytes(*b"lgit");
    let Some(event) = NSAppleEventManager::sharedAppleEventManager().currentAppleEvent() else { return false };
    event.paramDescriptorForKeyword(PROPERTY).is_some_and(|data| data.enumCodeValue() == AT_LOGIN)
}
