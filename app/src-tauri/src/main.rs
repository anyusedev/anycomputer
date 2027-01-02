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
//!
//! `anycomputer stdio` starts it with `--background` when an MCP client needs it.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(target_os = "macos")]
mod front_app;
mod indicator;
#[cfg(target_os = "macos")]
mod login;
#[cfg(target_os = "macos")]
mod own_window;
mod permissions;
mod settings;
mod updates;

use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anycomputer_mcp::ComputerUseServer;
use anycomputer_mcp::http::{self, APP_PORT, APP_TOKEN_FILE};
use anycomputer_platform::{
    ActionGuard, Controller, DisplaySelector, Event, LocalComputer, PauseReason, ScreenOn, ScreenshotBounds,
};
use serde::Serialize;
use tauri::image::Image;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{TrayIcon, TrayIconBuilder};
use tauri::utils::config::BundleType;
use tauri::{AppHandle, Emitter, Manager, RunEvent, State, WindowEvent, Wry};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};
use tokio_util::sync::CancellationToken;

use indicator::Indicator;
use settings::SettingsFile;
use updates::Updates;

/// Pauses agent control from anywhere. Command on macOS, Ctrl on Linux.
#[cfg(not(windows))]
const PAUSE_HOTKEY: &str = "CmdOrCtrl+Shift+Escape";
/// Ctrl+Shift+Esc opens Task Manager on Windows.
#[cfg(windows)]
const PAUSE_HOTKEY: &str = "Ctrl+Alt+Escape";
const RECENT_EVENTS: usize = 200;
/// How long agents must have done nothing before a change that only the person
/// may make counts as theirs.
const NOT_AN_AGENT: Duration = Duration::from_secs(1);
/// Let the screen turn off again after agents have done nothing for this long.
/// They may think, or work on something else, for minutes between two actions.
const AWAKE_FOR: Duration = Duration::from_secs(5 * 60);
/// Start without showing the window or taking the focus.
const BACKGROUND: &str = "--background";

struct AppState {
    controller: Arc<Controller>,
    token: String,
    /// Set if the server could not start (no input permission, port taken...).
    server_error: Arc<Mutex<Option<String>>>,
    /// Set if the pause hotkey could not be registered (another app has it).
    hotkey_error: Option<String>,
    recent: Arc<Mutex<VecDeque<Event>>>,
    cancel: CancellationToken,
    settings: Arc<SettingsFile>,
    updates: Arc<Updates>,
    /// Whether the window is only in front because the person moved the mouse.
    opened_by_pause: AtomicBool,
}

impl AppState {
    /// Remember whether control is paused.
    fn save_paused(&self) {
        let paused = self.controller.is_paused();
        if let Err(e) = self.settings.update(|s| s.paused = paused) {
            tracing::error!("can't save whether agent control is paused: {e}");
        }
    }
}

/// Keeps the screen on while an agent works, so that the computer doesn't lock
/// in the middle of a job.
#[derive(Default)]
struct Awake {
    working: bool,
    screen: Option<ScreenOn>,
}

impl Awake {
    fn set(&mut self, working: bool) {
        // Only when it changes, so that a failure isn't repeated every second.
        if working != self.working {
            self.working = working;
            self.screen = if working { anycomputer_platform::keep_screen_on() } else { None };
        }
    }
}

/// The task that runs the MCP server.
struct MainServer(Mutex<Option<tauri::async_runtime::JoinHandle<()>>>);

struct Tray {
    icon: TrayIcon,
    status: MenuItem<Wry>,
    toggle: MenuItem<Wry>,
    /// Whether `toggle` resumes. Control may have been paused or resumed since
    /// the person read it, and it must do what it said.
    resumes: AtomicBool,
}

#[derive(Serialize)]
struct Snapshot {
    paused: bool,
    paused_by_mouse: bool,
    pause_on_mouse_move: bool,
    /// Where the app can offer that.
    #[cfg(target_os = "macos")]
    open_at_login: login::OpenAtLogin,
    url: String,
    token: String,
    /// The binary that MCP clients can start, if this app comes with it.
    command: Option<PathBuf>,
    hotkey: &'static str,
    server_error: Option<String>,
    hotkey_error: Option<String>,
    platform: &'static str,
    permissions: Option<permissions::Status>,
    /// Whether an agent is using the computer, as the frame around the screen shows.
    in_control: bool,
    recent: Vec<Event>,
    version: String,
    update: updates::Status,
}

#[tauri::command]
fn get_state(
    app: AppHandle,
    state: State<'_, AppState>,
    permissions: State<'_, permissions::Watch>,
    indicator: State<'_, Arc<Indicator>>,
) -> Snapshot {
    Snapshot {
        paused: state.controller.is_paused(),
        paused_by_mouse: state.controller.pause_reason() == Some(PauseReason::Takeover),
        pause_on_mouse_move: state.settings.get().pause_on_mouse_move,
        #[cfg(target_os = "macos")]
        open_at_login: login::status(),
        url: format!("http://127.0.0.1:{APP_PORT}/mcp"),
        token: state.token.clone(),
        command: bridge_command(),
        hotkey: PAUSE_HOTKEY,
        server_error: state.server_error.lock().unwrap().clone(),
        hotkey_error: state.hotkey_error.clone(),
        platform: std::env::consts::OS,
        permissions: permissions.status(),
        in_control: indicator.in_control(),
        recent: state.recent.lock().unwrap().iter().cloned().collect(),
        version: app.package_info().version.to_string(),
        update: state.updates.status(),
    }
}

/// What MCP clients run, followed by `stdio`. It is next to this executable.
fn bridge_command() -> Option<PathBuf> {
    let bridge = std::env::current_exe().ok()?.with_file_name(format!("anycomputer{}", std::env::consts::EXE_SUFFIX));
    if !bridge.exists() {
        return None;
    }
    // An AppImage is only mounted while it runs. It passes `stdio` on.
    match tauri::utils::platform::bundle_type() {
        Some(BundleType::AppImage) => std::env::var_os("APPIMAGE").map(PathBuf::from),
        _ => Some(bridge),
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

/// Only in the window, which agents can't click, and not in the tray menu.
/// They could still get there with the keyboard, by switching windows and
/// pressing more keys in one action. So nothing may be turned off just after one.
#[tauri::command]
fn set_pause_on_mouse_move(on: bool, state: State<'_, AppState>) -> Result<(), String> {
    // Agents can't press keys after the mouse paused them, only try to.
    let paused_by_mouse = state.controller.pause_reason() == Some(PauseReason::Takeover);
    if !on && !paused_by_mouse && !state.controller.is_idle(NOT_AN_AGENT) {
        return Err("An agent is using the computer right now. Pause it first.".into());
    }
    state.controller.set_takeover_detection(on);
    if let Err(e) = state.settings.update(|s| s.pause_on_mouse_move = on) {
        tracing::error!("can't save the setting: {e}");
    }
    Ok(())
}

/// Only in the window, where agents can't click.
#[tauri::command]
fn set_open_at_login(on: bool) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    return login::set(on);
    #[cfg(not(target_os = "macos"))]
    Err(format!("anycomputer can't change that on this system ({on})"))
}

/// The same as the item in the tray menu.
#[tauri::command]
fn update_now(state: State<'_, AppState>) {
    state.updates.click();
}

/// Download the extension for Claude Desktop, in the person's browser.
#[tauri::command]
async fn download_extension() -> Result<(), String> {
    const URL: &str = "https://github.com/anyusedev/anycomputer/releases/latest/download/anycomputer.mcpb";
    let (program, args): (_, &[&str]) = if cfg!(target_os = "macos") {
        ("/usr/bin/open", &[URL])
    } else if cfg!(windows) {
        ("rundll32.exe", &["url.dll,FileProtocolHandler", URL])
    } else {
        ("xdg-open", &[URL])
    };
    match tokio::process::Command::new(program).args(args).status().await {
        Ok(status) if status.success() => Ok(()),
        _ => Err(format!("Couldn't open your browser. Download it from {URL}")),
    }
}

/// For a permission that only counts after a restart.
#[tauri::command]
async fn restart(state: State<'_, AppState>) -> Result<(), String> {
    let updates = state.updates.clone();
    if matches!(updates.status(), updates::Status::Installing { .. }) {
        return Err("An update is being installed. That restarts the app too.".into());
    }
    // The person is looking at the window, so show it again.
    state.settings.update(|s| s.start_hidden = Some(false)).map_err(|e| format!("Could not restart: {e}"))?;
    updates.restart().await
}

/// Keeps agents off this app's own window: otherwise an agent could click
/// Resume, reveal the token, or type into the window.
struct OwnWindowGuard {
    app: AppHandle,
}

impl ActionGuard for OwnWindowGuard {
    fn check_pointer(&self, (x, y): (i32, i32), clicks: u32) -> Result<(), String> {
        let Some(w) = self.app.get_webview_window("main") else { return Ok(()) };
        if !w.is_visible().unwrap_or(false) || w.is_minimized().unwrap_or(false) {
            return Ok(());
        }
        let Some((left, top, right, bottom)) = window_rect(&w) else {
            // If we can't tell where the window is, refuse rather than guess.
            return Err("can't locate the anycomputer window, so pointer actions are refused while it is open".into());
        };
        if (left..right).contains(&x) && (top..bottom).contains(&y) {
            // Of several clicks, the first may close what covers this window.
            #[cfg(target_os = "macos")]
            if clicks <= 1 && own_window::another_app_is_at(&self.app, (x, y)) {
                return Ok(());
            }
            #[cfg(not(target_os = "macos"))]
            let _ = clicks;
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
fn load_or_create_token(path: &Path) -> anyhow::Result<String> {
    if let Ok(t) = std::fs::read_to_string(path) {
        let t = t.trim().to_string();
        if t.len() >= 32 {
            return Ok(t);
        }
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let token = http::generate_token();
    std::fs::write(path, &token)?;
    // On Windows the app data directory is in the user's profile, which other
    // (non-administrator) users can't read.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(token)
}

/// The icon in the menu bar of a Mac: one colour, which macOS picks to fit the
/// menu bar. Elsewhere, the tray has the app's own icon.
const MENU_BAR_READY: Image<'_> = tauri::include_image!("icons/menu-bar-ready.png");
const MENU_BAR_IN_CONTROL: Image<'_> = tauri::include_image!("icons/menu-bar-in-control.png");
const MENU_BAR_PAUSED: Image<'_> = tauri::include_image!("icons/menu-bar-paused.png");
const MENU_BAR_PROBLEM: Image<'_> = tauri::include_image!("icons/menu-bar-problem.png");

/// Show in the tray what agents can do right now.
fn update_tray(app: &AppHandle) {
    // Missing while the app is still starting; then `build_tray` calls this.
    let Some(tray) = app.try_state::<Tray>() else { return };
    let paused = app.state::<AppState>().controller.is_paused();
    let in_control = app.state::<Arc<Indicator>>().in_control();
    let permitted = app.state::<permissions::Watch>().status().is_none_or(|p| p.all_granted());
    let (text, icon) = match () {
        _ if paused => ("Agents are paused", MENU_BAR_PAUSED),
        _ if !permitted => ("Permissions are missing", MENU_BAR_PROBLEM),
        _ if in_control => ("An agent is in control", MENU_BAR_IN_CONTROL),
        _ => ("Ready for agents", MENU_BAR_READY),
    };
    let _ = tray.status.set_text(text);
    let _ = tray.toggle.set_text(if paused { "Resume agents" } else { "Pause agents" });
    // The hotkey only pauses, so it must not look like a way to resume.
    let _ = tray.toggle.set_accelerator((!paused).then_some(PAUSE_HOTKEY));
    tray.resumes.store(paused, Ordering::SeqCst);
    let _ = tray.icon.set_tooltip(Some(format!("anycomputer: {text}")));
    if cfg!(target_os = "macos") {
        let _ = tray.icon.set_icon_with_as_template(Some(icon), true);
    }
}

fn show_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// Moving the mouse paused control, maybe only to approve an action elsewhere:
/// let the person see that and choose, and get out of the way after that.
fn show_pause_by_mouse(app: &AppHandle, state: &AppState, event: &Event) {
    let Some(w) = app.get_webview_window("main") else { return };
    match event {
        Event::Paused { reason: PauseReason::Takeover, .. } => {
            // If it was open behind other windows, it has to go as well: agents
            // can't use what is under it.
            state.opened_by_pause.store(!w.is_focused().unwrap_or(false), Ordering::SeqCst);
            #[cfg(target_os = "macos")]
            front_app::remember();
            show_window(app);
        }
        Event::Resumed { .. } if state.opened_by_pause.swap(false, Ordering::SeqCst) => {
            let _ = w.hide();
            #[cfg(target_os = "macos")]
            let _ = app.run_on_main_thread(front_app::restore);
        }
        _ => {}
    }
}

fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let status = MenuItem::with_id(app, "status", "Ready for agents", false, None::<&str>)?;
    let toggle = MenuItem::with_id(app, "toggle", "Pause agents", true, Some(PAUSE_HOTKEY))?;
    let show = MenuItem::with_id(app, "show", "Open anycomputer", true, None::<&str>)?;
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
    let quit = MenuItem::with_id(app, "quit", "Quit anycomputer", true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&status, &toggle, &sep, &show, &update, &auto_update, &sep2, &quit])?;
    state.updates.attach_menu_item(update);

    let icon = TrayIconBuilder::with_id("main")
        .icon(app.default_window_icon().cloned().expect("bundle has an icon"))
        .menu(&menu)
        .on_menu_event(move |app, event| match event.id().as_ref() {
            "toggle" => {
                let state = app.state::<AppState>();
                if app.state::<Tray>().resumes.load(Ordering::SeqCst) {
                    state.controller.resume();
                } else {
                    state.controller.pause(PauseReason::User);
                }
            }
            "show" => {
                app.state::<AppState>().opened_by_pause.store(false, Ordering::SeqCst);
                show_window(app);
            }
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
    app.manage(Tray { icon, status, toggle, resumes: AtomicBool::new(false) });
    update_tray(app);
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
    // The binary starts it with BACKGROUND.
    if args.is_empty() || args == [BACKGROUND] || bundle_type() != Some(BundleType::AppImage) {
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
    permissions::answer_check();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,rmcp=warn".into()),
        )
        .init();

    let controller = Arc::new(Controller::new(true));
    let hotkey_controller = controller.clone();
    let background = std::env::args().any(|arg| arg == BACKGROUND);
    #[cfg(target_os = "macos")]
    let started = std::time::Instant::now();

    let builder = tauri::Builder::default();
    // Several MCP clients may start it at once, and the person may open it while
    // it runs in the background. macOS takes care of that itself.
    #[cfg(not(target_os = "macos"))]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, _| {
        if !args.iter().any(|arg| arg == BACKGROUND) {
            show_window(app);
        }
    }));
    #[cfg(target_os = "macos")]
    let builder = builder.activate_ignoring_other_apps(!background);

    builder
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            get_state,
            set_paused,
            set_pause_on_mouse_move,
            set_open_at_login,
            update_now,
            download_extension,
            restart,
            permissions::open_permission_settings
        ])
        .setup(move |app| {
            let handle = app.handle().clone();
            let data_dir = app.path().app_data_dir()?;
            let token = load_or_create_token(&app.path().data_dir()?.join(APP_TOKEN_FILE))?;
            let settings = Arc::new(SettingsFile::load(&data_dir));
            controller.set_takeover_detection(settings.get().pause_on_mouse_move);
            if settings.get().paused {
                controller.pause(PauseReason::User);
            }
            // If another app holds the hotkey, start anyway and say so.
            let hotkey_error = handle
                .global_shortcut()
                .on_shortcut(PAUSE_HOTKEY, move |app, _shortcut, event| {
                    // The hotkey only ever pauses; resuming is a deliberate click.
                    if event.state == ShortcutState::Pressed {
                        // Maybe someone tries to resume with it.
                        if hotkey_controller.is_paused()
                            && let Some(indicator) = app.try_state::<Arc<Indicator>>()
                        {
                            indicator.say_paused();
                        }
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
                token: token.clone(),
                server_error: Arc::new(Mutex::new(None)),
                hotkey_error,
                recent: Arc::new(Mutex::new(VecDeque::with_capacity(RECENT_EVENTS))),
                cancel: CancellationToken::new(),
                settings: settings.clone(),
                updates: updates.clone(),
                opened_by_pause: AtomicBool::new(false),
            };

            // Forward audit events to the window, the tray and the on-screen indicator.
            let indicator = Arc::new(Indicator::new(&handle, controller.clone(), state.hotkey_error.is_none())?);
            app.manage(indicator.clone());
            let ticker = indicator.clone();
            let working = controller.clone();
            tauri::async_runtime::spawn(async move {
                let mut awake = Awake::default();
                let mut every = tokio::time::interval(Duration::from_secs(1));
                loop {
                    every.tick().await;
                    ticker.tick();
                    awake.set(working.is_working(AWAKE_FOR));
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
                                update_tray(&events_handle);
                                state.save_paused();
                                show_pause_by_mouse(&events_handle, &state, &event);
                            }
                        }
                        Event::Action { .. } => {}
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
            let server = ComputerUseServer::new(computer);
            let error_slot = state.server_error.clone();
            let cancel = state.cancel.clone();
            let err_handle = handle.clone();
            let server = tauri::async_runtime::spawn(async move {
                let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, APP_PORT));
                if let Err(e) = http::serve(addr, server, token, cancel).await {
                    tracing::error!("MCP server stopped: {e:#}");
                    *error_slot.lock().unwrap() = Some(format!("{e:#}"));
                    let _ = err_handle.emit("server-error", ());
                }
            });

            app.manage(MainServer(Mutex::new(Some(server))));
            app.manage(state);
            app.manage(permissions::Watch::new());
            tauri::async_runtime::spawn(permissions::run(handle.clone()));
            build_tray(&handle)?;
            // Hidden in tauri.conf.json, so that it doesn't flash up after an update.
            // The window says which permissions are missing.
            let permitted = anycomputer_platform::permissions().is_none_or(|p| p.all_granted());
            // The arguments stay the same when an update restarts the app.
            #[cfg(target_os = "macos")]
            let background = background || login::opened_at_login();
            let hidden = settings.get().start_hidden.unwrap_or(background && permitted);
            let _ = settings.update(|s| s.start_hidden = None);
            if !hidden {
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
        .run(move |app, event| {
            // The person opened it while it was running. Or a second MCP client
            // did at the same time as the one that started it.
            #[cfg(target_os = "macos")]
            if let RunEvent::Reopen { .. } = event
                && !(background && started.elapsed() < std::time::Duration::from_secs(10))
            {
                show_window(app);
            }
            if let RunEvent::Exit = event {
                if let Some(state) = app.try_state::<AppState>() {
                    state.save_paused();
                }
                if let Some(computer) = app.try_state::<Arc<LocalComputer>>() {
                    computer.close();
                }
            }
        });
}
