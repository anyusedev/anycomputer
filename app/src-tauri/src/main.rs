//! Desktop shell around the computer-use MCP server.
//!
//! * Runs the MCP server over Streamable HTTP on 127.0.0.1, with a bearer
//!   token stored (owner-only) in the app data directory.
//! * Tray menu and a global hotkey to pause agent control at any time.
//! * An on-screen frame and label while an agent is in control.
//! * A window with connection details, permission status (macOS) and a live
//!   log of every action an agent takes.
//! * Updates itself while no agent is active.
//!
//! Closing the window hides it; the server keeps running until Quit.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod indicator;
mod settings;
mod updates;

use std::collections::{HashMap, VecDeque};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, Mutex};

use anycomputer_mcp::{ComputerUseServer, http};
use anycomputer_platform::{
    ActionGuard, Agent, Change, Controller, DisplaySelector, Event, Job, LocalComputer, NewJob, OpenApp, PauseReason,
    Permissions, ScreenshotBounds,
};
use serde::Serialize;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, RunEvent, State, WindowEvent, Wry};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};
use tokio_util::sync::CancellationToken;

use settings::SettingsFile;
use updates::Updates;

const PORT: u16 = 8765;
/// Pauses agent control from anywhere. Command on macOS, Ctrl on Linux.
#[cfg(not(windows))]
const PAUSE_HOTKEY: &str = "CmdOrCtrl+Shift+Escape";
/// Ctrl+Shift+Esc opens Task Manager on Windows.
#[cfg(windows)]
const PAUSE_HOTKEY: &str = "Ctrl+Alt+Escape";
const RECENT_EVENTS: usize = 200;
/// The agents that get a key of their own, which is how a job knows them, with the
/// file that holds it.
const AGENTS: [(&str, &str, &str); 3] =
    [("claude", "Claude Code", "token-claude"), ("codex", "Codex", "token-codex"), ("json", "Other agents", "token")];

struct AppState {
    controller: Arc<Controller>,
    agents: Vec<(Agent, String)>,
    /// Set if the server could not start (no input permission, port taken...).
    server_error: Arc<Mutex<Option<String>>>,
    /// Set if the pause hotkey could not be registered (another app has it).
    hotkey_error: Option<String>,
    recent: Arc<Mutex<VecDeque<Event>>>,
    cancel: CancellationToken,
    settings: Arc<SettingsFile>,
    updates: Arc<Updates>,
}

impl AppState {
    /// Remember the limits of the job.
    fn save_job(&self) {
        let job = self.controller.limits().job();
        if let Err(e) = self.settings.update(|s| s.job = job) {
            tracing::error!("can't save the limits of the job: {e}");
        }
    }

    /// Remember whether control is paused.
    fn save_paused(&self) {
        let paused = self.controller.is_paused();
        if let Err(e) = self.settings.update(|s| s.paused = paused) {
            tracing::error!("can't save whether agent control is paused: {e}");
        }
    }
}

/// The task that runs the MCP server.
struct MainServer(Mutex<Option<tauri::async_runtime::JoinHandle<()>>>);

struct TrayItems {
    status: MenuItem<Wry>,
    toggle: MenuItem<Wry>,
}

#[derive(Serialize)]
struct Snapshot {
    paused: bool,
    url: String,
    /// By the id of the agent.
    tokens: HashMap<String, String>,
    agents: Vec<Agent>,
    job: Option<Job>,
    hotkey: &'static str,
    server_error: Option<String>,
    hotkey_error: Option<String>,
    platform: &'static str,
    permissions: Option<Permissions>,
    recent: Vec<Event>,
    version: String,
    update: updates::Status,
}

#[tauri::command]
fn get_state(app: AppHandle, state: State<'_, AppState>) -> Snapshot {
    Snapshot {
        paused: state.controller.is_paused(),
        url: format!("http://127.0.0.1:{PORT}/mcp"),
        tokens: state.agents.iter().map(|(agent, token)| (agent.id.clone(), token.clone())).collect(),
        agents: state.agents.iter().map(|(agent, _)| agent.clone()).collect(),
        job: state.controller.limits().job(),
        hotkey: PAUSE_HOTKEY,
        server_error: state.server_error.lock().unwrap().clone(),
        hotkey_error: state.hotkey_error.clone(),
        platform: std::env::consts::OS,
        permissions: anycomputer_platform::permissions(),
        recent: state.recent.lock().unwrap().iter().cloned().collect(),
        version: app.package_info().version.to_string(),
        update: state.updates.status(),
    }
}

#[tauri::command]
fn set_paused(paused: bool, state: State<'_, AppState>) {
    if paused {
        state.controller.pause(PauseReason::User);
    } else {
        state.controller.resume();
    }
}

// Jobs. Only this window calls these, and agents may not operate it.

/// The apps to choose from: the ones that have a window.
#[tauri::command]
async fn open_apps() -> Result<Vec<OpenApp>, String> {
    anycomputer_platform::open_apps()
}

#[tauri::command]
fn start_job(job: NewJob, state: State<'_, AppState>) -> Result<(), String> {
    state.controller.forget_pointer();
    state.controller.limits().start(job).map(|_| ())
}

#[tauri::command]
fn end_job(state: State<'_, AppState>) {
    state.controller.limits().end();
}

#[tauri::command]
fn remove_limits(state: State<'_, AppState>) {
    state.controller.limits().remove();
}

#[tauri::command]
fn approve(refusal: u64, change: Change, state: State<'_, AppState>) -> Result<(), String> {
    state.controller.forget_pointer();
    state.controller.limits().approve(refusal, change)
}

#[tauri::command]
fn request_screen_recording() -> bool {
    anycomputer_platform::request_screen_recording()
}

/// Keeps agents off this app's own window: otherwise an agent could click
/// Resume, reveal the token, or type into the window.
struct OwnWindowGuard {
    app: AppHandle,
}

impl ActionGuard for OwnWindowGuard {
    fn check_pointer(&self, (x, y): (i32, i32)) -> Result<(), String> {
        let Some(w) = self.app.get_webview_window("main") else { return Ok(()) };
        if !w.is_visible().unwrap_or(false) || w.is_minimized().unwrap_or(false) {
            return Ok(());
        }
        let Some((left, top, right, bottom)) = window_rect(&w) else {
            // If we can't tell where the window is, refuse rather than guess.
            return Err("can't locate the anycomputer window, so pointer actions are refused while it is open".into());
        };
        if (left..right).contains(&x) && (top..bottom).contains(&y) {
            return Err("that point is on the anycomputer window, which agents may not operate".into());
        }
        Ok(())
    }

    fn check_keyboard(&self) -> Result<(), String> {
        let focused = self.app.get_webview_window("main").and_then(|w| w.is_focused().ok()).unwrap_or(false);
        if focused {
            return Err(
                "the anycomputer window has keyboard focus; click into the app you want to type into first".into()
            );
        }
        Ok(())
    }
}

/// The window's bounds in global logical coordinates (points on macOS,
/// pixels on X11 and Windows): the union of its outer frame and its content area, since
/// some setups (e.g. X11 without a window manager) report a 0x0 outer frame.
fn window_rect(w: &tauri::WebviewWindow) -> Option<(i32, i32, i32, i32)> {
    // Tauri reports physical pixels, which is what logical means on Windows.
    let scale = if cfg!(windows) { 1.0 } else { w.scale_factor().ok()? };
    let mut rect: Option<(f64, f64, f64, f64)> = None;
    for (pos, size) in [(w.outer_position(), w.outer_size()), (w.inner_position(), w.inner_size())] {
        let (Ok(p), Ok(s)) = (pos, size) else { continue };
        if s.width == 0 || s.height == 0 {
            continue;
        }
        let r = (p.x as f64, p.y as f64, p.x as f64 + s.width as f64, p.y as f64 + s.height as f64);
        rect = Some(match rect {
            None => r,
            Some(o) => (o.0.min(r.0), o.1.min(r.1), o.2.max(r.2), o.3.max(r.3)),
        });
    }
    let (l, t, r, b) = rect?;
    Some(((l / scale).floor() as i32, (t / scale).floor() as i32, (r / scale).ceil() as i32, (b / scale).ceil() as i32))
}

/// Read the saved token, or create one readable only by this user.
fn load_or_create_token(dir: &Path, file: &str) -> anyhow::Result<String> {
    let path = dir.join(file);
    if let Ok(t) = std::fs::read_to_string(&path) {
        let t = t.trim().to_string();
        if t.len() >= 32 {
            return Ok(t);
        }
    }
    std::fs::create_dir_all(dir)?;
    let token = http::generate_token();
    std::fs::write(&path, &token)?;
    // On Windows the app data directory is in the user's profile, which other
    // (non-administrator) users can't read.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(token)
}

fn update_tray(app: &AppHandle, paused: bool) {
    if let Some(items) = app.try_state::<TrayItems>() {
        let _ = items.status.set_text(if paused { "Agent control: PAUSED" } else { "Agent control: active" });
        let _ = items.toggle.set_text(if paused { "Resume agent control" } else { "Pause agent control" });
    }
}

fn show_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let status = MenuItem::with_id(app, "status", "Agent control: active", false, None::<&str>)?;
    let toggle = MenuItem::with_id(app, "toggle", "Pause agent control", true, Some(PAUSE_HOTKEY))?;
    let show = MenuItem::with_id(app, "show", "Open window", true, None::<&str>)?;
    let state = app.state::<AppState>();
    let updates_on = state.updates.status() != updates::Status::Off;
    let update = MenuItem::with_id(app, "update", "", false, None::<&str>)?;
    let auto_update = CheckMenuItem::with_id(
        app,
        "auto-update",
        "Install updates automatically",
        updates_on,
        updates_on && state.settings.get().auto_update,
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&status, &toggle, &sep, &show, &update, &auto_update, &sep2, &quit])?;
    state.updates.attach_menu_item(update);
    app.manage(TrayItems { status, toggle });
    update_tray(app, state.controller.is_paused());

    TrayIconBuilder::with_id("main")
        .icon(app.default_window_icon().cloned().expect("bundle has an icon"))
        .tooltip("anycomputer")
        .menu(&menu)
        .on_menu_event(move |app, event| match event.id().as_ref() {
            "toggle" => {
                let state = app.state::<AppState>();
                if state.controller.is_paused() {
                    state.controller.resume();
                } else {
                    state.controller.pause(PauseReason::User);
                }
            }
            "show" => show_window(app),
            "update" => app.state::<AppState>().updates.click(),
            "auto-update" => {
                let state = app.state::<AppState>();
                let on = auto_update.is_checked().unwrap_or(false);
                if let Err(e) = state.settings.update(|s| s.auto_update = on) {
                    tracing::error!("can't save the setting: {e}");
                }
                state.updates.refresh();
            }
            "quit" => {
                app.state::<AppState>().cancel.cancel();
                app.exit(0);
            }
            _ => {}
        })
        .build(app)?;
    Ok(())
}

/// Quit properly on SIGTERM (e.g. from `kill`, or logging out on Linux), so
/// that `RunEvent::Exit` cleans up.
#[cfg(unix)]
fn exit_on_sigterm(app: AppHandle) {
    use tokio::signal::unix::{SignalKind, signal};
    tauri::async_runtime::spawn(async move {
        match signal(SignalKind::terminate()) {
            Ok(mut terminate) => {
                terminate.recv().await;
                app.exit(0);
            }
            Err(e) => tracing::warn!("can't clean up on SIGTERM: {e}"),
        }
    });
}

/// An AppImage only starts the app, so this is how to get at the `anycomputer`
/// binary in it: `anycomputer.AppImage stdio` is the same as `anycomputer stdio`.
/// Returns only if that isn't what was asked for.
#[cfg(target_os = "linux")]
fn hand_over_to_binary() {
    use std::os::unix::process::CommandExt;
    use tauri::utils::{config::BundleType, platform::bundle_type};

    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.is_empty() || bundle_type() != Some(BundleType::AppImage) {
        return;
    }
    let error = match std::env::current_exe() {
        Ok(app) => std::process::Command::new(app.with_file_name("anycomputer")).args(args).exec(),
        Err(e) => e,
    };
    eprintln!("can't start the anycomputer binary: {error}");
    std::process::exit(1);
}

fn main() {
    #[cfg(target_os = "linux")]
    hand_over_to_binary();
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let controller = Arc::new(Controller::new(true));
    let hotkey_controller = controller.clone();

    tauri::Builder::default()
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            get_state,
            set_paused,
            request_screen_recording,
            open_apps,
            start_job,
            end_job,
            remove_limits,
            approve
        ])
        .setup(move |app| {
            let handle = app.handle().clone();
            let data_dir = app.path().app_data_dir()?;
            let agents = AGENTS.iter().map(|&(id, name, file)| {
                let agent = Agent { id: id.into(), name: name.into() };
                Ok((agent, load_or_create_token(&data_dir, file)?))
            });
            let agents = agents.collect::<anyhow::Result<Vec<_>>>()?;
            let settings = Arc::new(SettingsFile::load(&data_dir));
            if settings.get().paused {
                controller.pause(PauseReason::User);
            }
            if let Some(job) = settings.get().job {
                controller.limits().restore(job);
            }
            // If another app holds the hotkey, start anyway and say so.
            let hotkey_error = handle
                .global_shortcut()
                .on_shortcut(PAUSE_HOTKEY, move |_app, _shortcut, event| {
                    // The hotkey only ever pauses; resuming is a deliberate click.
                    if event.state == ShortcutState::Pressed {
                        hotkey_controller.pause(PauseReason::User);
                    }
                })
                .err()
                .map(|e| e.to_string());
            if let Some(e) = &hotkey_error {
                tracing::error!("could not register the pause hotkey {PAUSE_HOTKEY}: {e}");
            }
            let updates = Updates::new(&handle, controller.clone(), settings.clone());
            let state = AppState {
                controller: controller.clone(),
                agents: agents.clone(),
                server_error: Arc::new(Mutex::new(None)),
                hotkey_error,
                recent: Arc::new(Mutex::new(VecDeque::with_capacity(RECENT_EVENTS))),
                cancel: CancellationToken::new(),
                settings: settings.clone(),
                updates: updates.clone(),
            };

            // Forward audit events to the window, the tray and the on-screen indicator.
            let indicator = Arc::new(indicator::Indicator::new(&handle, controller.clone())?);
            let ticker = indicator.clone();
            let limits = controller.limits().clone();
            tauri::async_runtime::spawn(async move {
                let mut every = tokio::time::interval(std::time::Duration::from_secs(1));
                loop {
                    every.tick().await;
                    ticker.tick();
                    // Notices when the job's time is up, and tells the window.
                    limits.job();
                }
            });
            let mut events = controller.subscribe();
            let recent = state.recent.clone();
            let events_handle = handle.clone();
            tauri::async_runtime::spawn(async move {
                use tokio::sync::broadcast::error::RecvError;
                loop {
                    let event = match events.recv().await {
                        Ok(e) => e,
                        Err(RecvError::Lagged(_)) => continue,
                        Err(RecvError::Closed) => break,
                    };
                    indicator.on_event(&event);
                    match &event {
                        Event::Paused { .. } | Event::Resumed { .. } => {
                            // Missing while the app is still starting; then `Exit` saves it.
                            if let Some(state) = events_handle.try_state::<AppState>() {
                                update_tray(&events_handle, state.controller.is_paused());
                                state.save_paused();
                            }
                        }
                        Event::Job { .. } => {
                            if let Some(state) = events_handle.try_state::<AppState>() {
                                state.save_job();
                            }
                        }
                        Event::Action { .. } | Event::Refused(_) => {}
                    }
                    {
                        let mut r = recent.lock().unwrap();
                        if r.len() == RECENT_EVENTS {
                            r.pop_front();
                        }
                        r.push_back(event.clone());
                    }
                    let _ = events_handle.emit("activity", &event);
                }
            });

            // Start the MCP server. Missing macOS permissions don't stop it:
            // actions fail with an explanation until they are granted.
            let guard: Arc<dyn ActionGuard> = Arc::new(OwnWindowGuard { app: handle.clone() });
            let bounds = ScreenshotBounds::default();
            let computer =
                Arc::new(LocalComputer::new(DisplaySelector::Primary, bounds, controller.clone(), Some(guard)));
            app.manage(computer.clone());
            let servers = agents
                .into_iter()
                .map(|(agent, token)| (token, ComputerUseServer::new(Arc::new(computer.for_agent(agent)))));
            let servers = servers.collect();
            let error_slot = state.server_error.clone();
            let cancel = state.cancel.clone();
            let err_handle = handle.clone();
            let server = tauri::async_runtime::spawn(async move {
                let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, PORT));
                if let Err(e) = http::serve(addr, servers, cancel).await {
                    tracing::error!("MCP server stopped: {e:#}");
                    *error_slot.lock().unwrap() = Some(format!("MCP server stopped: {e:#}"));
                    let _ = err_handle.emit("server-error", ());
                }
            });

            app.manage(MainServer(Mutex::new(Some(server))));
            app.manage(state);
            build_tray(&handle)?;
            // Hidden in tauri.conf.json, so that it doesn't flash up after an update.
            if settings.get().start_hidden {
                let _ = settings.update(|s| s.start_hidden = false);
            } else {
                show_window(&handle);
            }
            tauri::async_runtime::spawn(async move { updates.run().await });
            #[cfg(unix)]
            exit_on_sigterm(handle);
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the window hides it; the server keeps running in the tray.
            if let WindowEvent::CloseRequested { api, .. } = event {
                let _ = window.hide();
                api.prevent_close();
            }
        })
        .build(tauri::generate_context!())
        .expect("error while starting the app")
        .run(|app, event| {
            if let RunEvent::Exit = event {
                if let Some(state) = app.try_state::<AppState>() {
                    state.save_paused();
                    state.save_job();
                }
                if let Some(computer) = app.try_state::<Arc<LocalComputer>>() {
                    computer.close();
                }
            }
        });
}
