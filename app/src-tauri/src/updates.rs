//! Keeps the app up to date: looks for a new release, downloads it, and
//! installs it while no agent is active, which restarts the app.
//!
//! Only files signed with both of our update keys get installed, for the version
//! that the signatures name. The updater plugin checks one of them, and
//! `anycomputer_release` both. Nothing an agent or a remote caller sends can
//! choose what gets installed. At most, an agent can click the tray menu,
//! and so install that release earlier.
//!
//! Only release builds update themselves: they have the public halves of the
//! keys. `check` gives the plugin its one, so tauri.conf.json has none.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anycomputer_platform::{Controller, LocalComputer};
use anycomputer_release::{KEYS, Package};
use anyhow::Context;
use serde::Serialize;
use tauri::menu::MenuItem;
use tauri::utils::config::BundleType;
use tauri::{AppHandle, Emitter, Manager, Wry};
use tauri_plugin_global_shortcut::GlobalShortcutExt;
use tauri_plugin_updater::{Update, UpdaterExt};
use tokio::sync::Notify;

use crate::settings::SettingsFile;
use crate::{AppState, MainServer};

const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
const CHECK_TIMEOUT: Duration = Duration::from_secs(60);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60 * 60);
/// How long agents must have been quiet before an update may restart the app.
/// scripts/test-update.sh shortens it.
const IDLE: Duration = Duration::from_secs(if option_env!("ANYCOMPUTER_UPDATE_TEST").is_some() { 10 } else { 10 * 60 });
const NO_KEYS: &str = "this build has no update keys";
const HOLD: &str = "anycomputer is restarting to install an update; try again in a minute";

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Status {
    /// This build doesn't update itself.
    Off,
    Checking,
    UpToDate,
    /// `automatic`: it gets installed once no agent is active. Otherwise the
    /// person has to ask for it. `failed`: installing it has failed before.
    Available {
        version: String,
        automatic: bool,
        failed: bool,
    },
    Installing {
        version: String,
    },
    Failed {
        message: String,
    },
}

impl Status {
    fn menu_text(&self) -> String {
        match self {
            Status::Off => "This build doesn't update itself".into(),
            Status::Checking => "Checking for updates…".into(),
            Status::UpToDate | Status::Failed { .. } => "Check for updates".into(),
            Status::Available { version, .. } => format!("Update to {version} and restart"),
            Status::Installing { version } => format!("Installing {version}…"),
        }
    }

    fn can_click(&self) -> bool {
        matches!(self, Status::UpToDate | Status::Failed { .. } | Status::Available { .. })
    }
}

pub struct Updates {
    app: AppHandle,
    controller: Arc<Controller>,
    settings: Arc<SettingsFile>,
    status: Mutex<Status>,
    menu_item: Mutex<Option<MenuItem<Wry>>>,
    /// The person clicked the menu item, and `run` hasn't acted on it yet.
    clicked: AtomicBool,
    /// The app was shut down for the Windows installer.
    closed: AtomicBool,
    wake: Notify,
}

impl Updates {
    pub fn new(app: &AppHandle, controller: Arc<Controller>, settings: Arc<SettingsFile>) -> Arc<Self> {
        // A bare executable has nothing to replace.
        let on = KEYS.is_some() && tauri::utils::platform::bundle_type().is_some();
        Arc::new(Self {
            app: app.clone(),
            controller,
            settings,
            status: Mutex::new(if on { Status::Checking } else { Status::Off }),
            menu_item: Mutex::new(None),
            clicked: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            wake: Notify::new(),
        })
    }

    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }

    /// The tray menu item that shows the status and acts on it.
    pub fn attach_menu_item(&self, item: MenuItem<Wry>) {
        *self.menu_item.lock().unwrap() = Some(item);
        self.show();
    }

    fn show(&self) {
        let status = self.status();
        if let Some(item) = &*self.menu_item.lock().unwrap() {
            let _ = item.set_text(status.menu_text());
            let _ = item.set_enabled(status.can_click());
        }
        let _ = self.app.emit("update", status);
    }

    fn set_status(&self, status: Status) {
        let changed = std::mem::replace(&mut *self.status.lock().unwrap(), status.clone()) != status;
        if changed {
            tracing::info!(?status, "updates");
            self.show();
        }
    }

    /// The person clicked the menu item.
    pub fn click(&self) {
        self.clicked.store(true, Ordering::SeqCst);
        self.wake.notify_one();
    }

    /// The settings changed.
    pub fn refresh(&self) {
        self.wake.notify_one();
    }

    pub async fn run(&self) {
        if self.status() == Status::Off {
            return;
        }
        // Agents can only connect from about now on, so count being idle from
        // here. Starting the app can take longer than `IDLE` in a test.
        let started = Instant::now();
        // The person asked to install what was found.
        let mut asked = false;
        loop {
            self.set_status(Status::Checking);
            let status = match self.check().await {
                Ok(Some(update)) => match self.install_when_idle(update, started, &mut asked).await {
                    // It has waited long, so look whether there is a newer one.
                    Ok(()) => continue,
                    Err(e) => Status::Failed { message: format!("{e:#}") },
                },
                Ok(None) => Status::UpToDate,
                Err(e) => Status::Failed { message: format!("{e:#}") },
            };
            asked = false;
            self.clicked.store(false, Ordering::SeqCst);
            self.set_status(status);
            let next = tokio::time::Instant::now() + CHECK_EVERY;
            while !self.clicked.swap(false, Ordering::SeqCst) {
                tokio::select! {
                    _ = tokio::time::sleep_until(next) => break,
                    _ = self.wake.notified() => {}
                }
            }
        }
    }

    async fn check(&self) -> anyhow::Result<Option<Update>> {
        let app = self.app.clone();
        let keys = KEYS.context(NO_KEYS)?;
        let updater = self
            .app
            .updater_builder()
            .pubkey(keys.for_tauri())
            .endpoints(vec![keys.latest_url()?.parse()?])?
            // Windows only: the plugin ends the process itself there, unless
            // the installer can't be started.
            .on_before_exit(move || {
                let state = app.state::<AppState>();
                state.save_paused();
                state.updates.closed.store(true, Ordering::SeqCst);
                if let Some(computer) = app.try_state::<Arc<LocalComputer>>() {
                    computer.close();
                }
                app.cleanup_before_exit();
            })
            .build()?;
        Ok(tokio::time::timeout(CHECK_TIMEOUT, updater.check()).await??)
    }

    /// Returns `Ok` if the update couldn't be installed for so long that there
    /// may be a newer one by now.
    async fn install_when_idle(&self, update: Update, started: Instant, asked: &mut bool) -> anyhow::Result<()> {
        let version = update.version.clone();
        let found = Instant::now();
        let needs_password = needs_password();
        let mut package = None;
        while found.elapsed() < CHECK_EVERY {
            let settings = self.settings.get();
            let failed = settings.failed_update.as_ref() == Some(&version);
            let automatic = settings.auto_update && !needs_password && !failed;
            self.set_status(Status::Available { version: version.clone(), automatic, failed });
            *asked |= self.clicked.swap(false, Ordering::SeqCst);
            let idle = if *asked { Duration::ZERO } else { IDLE };
            if (*asked || automatic) && started.elapsed() >= idle && self.controller.is_idle(idle) {
                self.set_status(Status::Installing { version: version.clone() });
                let package = match &package {
                    Some(package) => package,
                    None => {
                        let download = update.download(|_, _| {}, || {});
                        let file = tokio::time::timeout(DOWNLOAD_TIMEOUT, download).await??;
                        package.insert(verify(&update, file).await?)
                    }
                };
                // An agent may have started again during the download.
                if self.controller.hold_if_idle(idle, HOLD) {
                    let result = self.install(&update, package.clone()).await;
                    self.controller.release_hold();
                    return result;
                }
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                _ = self.wake.notified() => {}
            }
        }
        Ok(())
    }

    /// Returns only if the update was not installed.
    async fn install(&self, update: &Update, package: Vec<u8>) -> anyhow::Result<()> {
        let hidden = self.app.get_webview_window("main").is_some_and(|w| !w.is_visible().unwrap_or(true));
        // Without this an update could hand control back to an agent, so don't
        // update if it can't be saved.
        self.settings.update(|s| (s.paused, s.start_hidden) = (self.controller.is_paused(), Some(hidden)))?;

        let installing = update.clone();
        // On Windows this ends the process, and the installer starts the app again.
        let result = tokio::task::spawn_blocking(move || installing.install(package)).await?;
        if let Err(e) = result {
            if self.closed.load(Ordering::SeqCst) {
                // Too much is shut down to go on. Start the old version again.
                tracing::error!("can't install the update: {e}");
                let failed = Some(update.version.clone());
                let saved = self.settings.update(|s| (s.start_hidden, s.failed_update) = (Some(false), failed));
                if let Err(e) = saved {
                    tracing::error!("can't save that the update failed: {e}");
                }
                self.restart().await;
            }
            let _ = self.settings.update(|s| s.start_hidden = None);
            return Err(e.into());
        }
        self.restart().await
    }

    /// Also used without an update.
    pub async fn restart(&self) -> ! {
        // The next one needs the port and the hotkey as soon as it starts.
        self.app.state::<AppState>().cancel.cancel();
        let server = self.app.state::<MainServer>().0.lock().unwrap().take();
        if let Some(server) = server {
            let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
        }
        let _ = self.app.global_shortcut().unregister_all();
        self.app.request_restart();
        // Keep the hold until the process ends.
        std::future::pending().await
    }
}

/// Returns the file if both of its signatures are right.
async fn verify(update: &Update, file: Vec<u8>) -> anyhow::Result<Vec<u8>> {
    let keys = KEYS.context(NO_KEYS)?;
    let name = package_name().context("this build isn't from a package")?;
    let version = update.version.parse()?;
    // The plugin only knows about the first signature. Which entry this finds
    // doesn't matter for security, as its signatures have to fit the file.
    let package = update.raw_json["platforms"]
        .as_object()
        .and_then(|platforms| platforms.values().find(|package| package["signature"] == update.signature.as_str()))
        .context("the release doesn't list this package")?;
    let package: Package = serde_json::from_value(package.clone())?;
    tokio::task::spawn_blocking(move || {
        anycomputer_release::verify(&file, &package, keys, &name, &version)?;
        Ok(file)
    })
    .await?
}

/// The name that scripts/package.sh gives to the package this app is from.
fn package_name() -> Option<String> {
    let arch = std::env::consts::ARCH;
    match tauri::utils::platform::bundle_type()? {
        BundleType::App | BundleType::Dmg => Some("anycomputer-macos.app.tar.gz".into()),
        BundleType::AppImage => Some(format!("anycomputer-linux-{arch}.AppImage")),
        BundleType::Deb => Some(format!("anycomputer-linux-{arch}.deb")),
        BundleType::Nsis => Some(format!("anycomputer-windows-{arch}-setup.exe")),
        _ => None,
    }
}

/// Whether installing an update brings up a password prompt, which must not
/// come out of the blue.
fn needs_password() -> bool {
    match tauri::utils::platform::bundle_type() {
        Some(BundleType::Deb) => true,
        #[cfg(target_os = "macos")]
        Some(BundleType::App) => !can_replace_app_bundle(),
        _ => false,
    }
}

/// The bundle is swapped for the new one, which needs write access to it and to
/// the folder it is in.
#[cfg(target_os = "macos")]
fn can_replace_app_bundle() -> bool {
    use std::os::unix::ffi::OsStrExt;
    let writable = |path: &std::path::Path| {
        std::ffi::CString::new(path.as_os_str().as_bytes())
            // SAFETY: `path` is a valid C string that outlives the call.
            .is_ok_and(|path| unsafe { libc::access(path.as_ptr(), libc::W_OK) } == 0)
    };
    // <folder>/anycomputer.app/Contents/MacOS/anycomputer-app
    let exe = std::env::current_exe().ok();
    let bundle = exe.as_deref().and_then(|exe| exe.ancestors().nth(3));
    bundle.is_some_and(|bundle| writable(bundle) && bundle.parent().is_some_and(writable))
}
