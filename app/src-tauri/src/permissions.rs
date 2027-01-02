//! Tells the window which macOS permissions the app has, as soon as that changes.

use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use anycomputer_platform::{Permission, Permissions};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

/// Makes this executable only say whether it may record the screen.
const CHECK_SCREEN_RECORDING: &str = "--check-screen-recording";

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Status {
    #[serde(flatten)]
    permissions: Permissions,
    /// Screen recording is on, but this process has to restart to use it.
    restart_needed: bool,
}

impl Status {
    pub fn all_granted(&self) -> bool {
        self.permissions.all_granted()
    }
}

/// What the window shows. `None` if this system needs no permissions.
pub struct Watch(Mutex<Option<Status>>);

impl Watch {
    pub fn new() -> Self {
        let status = check();
        if let Some(status) = status {
            tracing::info!("macOS permissions: {status:?}");
        }
        Self(Mutex::new(status))
    }

    pub fn status(&self) -> Option<Status> {
        *self.0.lock().unwrap()
    }
}

/// macOS doesn't report changes, so look every second while the window is open.
pub async fn run(app: AppHandle) {
    if app.state::<Watch>().status().is_none() {
        return;
    }
    let mut every = tokio::time::interval(Duration::from_secs(1));
    every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        every.tick().await;
        if !app.get_webview_window("main").is_some_and(|w| w.is_visible().unwrap_or(false)) {
            continue;
        }
        let Ok(new) = tokio::task::spawn_blocking(check).await else { continue };
        let old = std::mem::replace(&mut *app.state::<Watch>().0.lock().unwrap(), new);
        if let Some(status) = new
            && old != new
        {
            tracing::info!("macOS permissions changed: {status:?}");
            let _ = app.emit("permissions", status);
            crate::update_tray(&app);
        }
    }
}

fn check() -> Option<Status> {
    let permissions = anycomputer_platform::permissions()?;
    let restart_needed = !permissions.screen_recording && granted_to_a_new_process();
    Some(Status { permissions, restart_needed })
}

/// macOS may keep telling a running process that it can't record the screen. A
/// new one that we start has the same permissions as we do, and gets the truth.
fn granted_to_a_new_process() -> bool {
    let Ok(this) = std::env::current_exe() else { return false };
    let status = Command::new(this).arg(CHECK_SCREEN_RECORDING).stdin(Stdio::null()).status();
    status.is_ok_and(|status| status.success())
}

/// Returns only if this process wasn't started to check a permission.
pub fn answer_check() {
    if std::env::args().nth(1).is_some_and(|arg| arg == CHECK_SCREEN_RECORDING) {
        let granted = anycomputer_platform::permissions().is_none_or(|p| p.screen_recording);
        std::process::exit(if granted { 0 } else { 1 });
    }
}

#[tauri::command]
pub async fn open_permission_settings(permission: Permission) -> Result<(), String> {
    tokio::task::spawn_blocking(move || anycomputer_platform::open_permission_settings(permission))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("Could not open System Settings: {e}"))
}
