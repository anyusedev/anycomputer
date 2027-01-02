//! The desktop app that this binary is part of, which `anycomputer stdio` passes
//! its calls on to.

use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::{Command, Stdio};
use std::sync::Arc;

use anycomputer_mcp::App;
use anycomputer_mcp::http::{APP_PORT, APP_TOKEN_FILE};
use anyhow::Context;

/// Tells the app to keep its window hidden and not to take the focus.
const BACKGROUND: &str = "--background";

pub fn app() -> anyhow::Result<App> {
    let token_file = dirs::data_dir().context("this user has no data directory")?.join(APP_TOKEN_FILE);
    Ok(App { port: APP_PORT, token_file, start: Arc::new(start) })
}

/// The app's executable, if this one is installed as a part of the app. It is then
/// next to this one on every system.
pub fn executable() -> Option<PathBuf> {
    // For the end-to-end tests, which build the two apart.
    #[cfg(debug_assertions)]
    if let Some(app) = std::env::var_os("ANYCOMPUTER_APP") {
        return Some(app.into());
    }
    let this = std::env::current_exe().ok()?;
    // It may have been started through a link. On Windows, this would give a kind
    // of path that not every program takes.
    #[cfg(unix)]
    let this = this.canonicalize().ok()?;
    // An AppImage is only mounted while it runs, so start the file itself. The
    // variables can also be those of another AppImage that started this.
    if let (Some(image), Some(mounted)) = (std::env::var_os("APPIMAGE"), std::env::var_os("APPDIR"))
        && Path::new(&mounted).canonicalize().is_ok_and(|mounted| this.starts_with(mounted))
    {
        return Some(image.into());
    }
    let app = this.with_file_name(format!("anycomputer-app{}", std::env::consts::EXE_SUFFIX));
    app.is_file().then_some(app)
}

fn start() -> Result<(), String> {
    let app = executable().ok_or(
        "The anycomputer app is not running. Ask the user to open it, or to install it from \
         https://github.com/anyusedev/anycomputer/releases/latest if they don't have it.",
    )?;
    tracing::info!("starting {}", app.display());
    launch(&app).map_err(|e| format!("The anycomputer app could not be started ({e}). Ask the user to open it."))
}

#[cfg(target_os = "macos")]
fn launch(app: &Path) -> std::io::Result<()> {
    // <folder>/anycomputer.app/Contents/MacOS/anycomputer-app
    let Some(bundle) = app.ancestors().nth(3).filter(|path| path.extension().is_some_and(|e| e == "app")) else {
        return spawn(Command::new(app).arg(BACKGROUND));
    };
    // Not directly: macOS would then ask for the permissions on behalf of the
    // MCP client. `-g` leaves the focus where it is.
    let output = Command::new("/usr/bin/open").arg("-g").arg(bundle).args(["--args", BACKGROUND]).output()?;
    if output.status.success() {
        return Ok(());
    }
    Err(std::io::Error::other(String::from_utf8_lossy(&output.stderr).trim().to_string()))
}

#[cfg(target_os = "linux")]
fn launch(app: &Path) -> std::io::Result<()> {
    if ["DISPLAY", "WAYLAND_DISPLAY"].iter().all(|name| std::env::var_os(name).is_none()) {
        return Err(std::io::Error::other("the MCP client doesn't pass the DISPLAY variable on"));
    }
    spawn(Command::new(app).arg(BACKGROUND))
}

/// Start it so that it outlives this process and its client.
#[cfg(unix)]
fn spawn(command: &mut Command) -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    let null = Stdio::null;
    let mut child = command.process_group(0).stdin(null()).stdout(null()).stderr(null()).spawn()?;
    // Or it would stay around as a zombie when it ends before this process.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Ask Explorer to start it, like a click in the Start menu, rather than start it
/// from here. Otherwise it could end with the MCP client, run as administrator if
/// the client does, or, with a client from the Microsoft Store such as Claude
/// Desktop, get a data folder of its own, and so another token.
#[cfg(windows)]
fn launch(app: &Path) -> std::io::Result<()> {
    use windows::Win32::System::Com::{
        CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, IDispatch, IServiceProvider,
    };
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Shell::{
        CSIDL_DESKTOP, IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellWindows, SID_STopLevelBrowser,
        SVGIO_BACKGROUND, SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows,
    };
    use windows::core::{BSTR, Interface};

    let (app, none) = (BSTR::from(app.to_string_lossy().as_ref()), VARIANT::default());
    // SAFETY: plain calls, on objects that are only used in this thread.
    unsafe {
        // Fails if this thread has done it in another way, which is fine too.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
        let desktop = VARIANT::from(CSIDL_DESKTOP as i32);
        let desktop = windows.FindWindowSW(&desktop, &none, SWC_DESKTOP, &mut 0, SWFO_NEEDDISPATCH)?;
        let browser: IShellBrowser = desktop.cast::<IServiceProvider>()?.QueryService(&SID_STopLevelBrowser)?;
        let view: IDispatch = browser.QueryActiveShellView()?.GetItemObject(SVGIO_BACKGROUND)?;
        let explorer: IShellDispatch2 = view.cast::<IShellFolderViewDual>()?.Application()?.cast()?;
        explorer.ShellExecute(&app, &VARIANT::from(BACKGROUND), &none, &none, &none)?;
    }
    Ok(())
}
