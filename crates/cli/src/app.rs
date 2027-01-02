//! The desktop app that this binary is part of, which `anycomputer stdio` passes
//! its calls on to.

use std::path::{Path, PathBuf};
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

/// The app's executable, which is next to this one.
fn executable() -> Option<PathBuf> {
    // For the end-to-end tests, which build the two apart.
    #[cfg(debug_assertions)]
    if let Some(app) = std::env::var_os("ANYCOMPUTER_APP") {
        return Some(app.into());
    }
    // It may have been started through a link.
    let this = std::env::current_exe().ok()?.canonicalize().ok()?;
    // An AppImage is only mounted while it runs, so start the file itself. The
    // variables can also be those of another AppImage that started this.
    if let (Some(image), Some(mounted)) = (std::env::var_os("APPIMAGE"), std::env::var_os("APPDIR"))
        && Path::new(&mounted).canonicalize().is_ok_and(|mounted| this.starts_with(mounted))
    {
        return Some(image.into());
    }
    let app = this.with_file_name(format!("anycomputer-app{}", std::env::consts::EXE_SUFFIX));
    app.exists().then_some(app)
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

#[cfg(windows)]
fn launch(app: &Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    use windows::Win32::Foundation::{
        APPMODEL_ERROR_NO_PACKAGE, HANDLE_FLAG_INHERIT, HANDLE_FLAGS, SetHandleInformation,
    };
    use windows::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;
    use windows::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
    use windows::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS};

    // SAFETY: plain calls. Without a buffer, the first only asks for the length.
    let packaged = unsafe {
        // Otherwise the app would keep the client's pipes open.
        for std in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            if let Ok(handle) = GetStdHandle(std) {
                let _ = SetHandleInformation(handle, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0));
            }
        }
        GetCurrentPackageFullName(&mut 0, None) != APPMODEL_ERROR_NO_PACKAGE
    };
    let mut command = if packaged {
        // Programs that a Store-style app starts, such as Claude Desktop, may get
        // a data folder of their own, and the app would then have another token
        // there. Explorer starts it outside of that, but can't pass arguments on,
        // so its window shows.
        let mut explorer = Command::new("explorer.exe");
        explorer.arg(app);
        explorer
    } else {
        let mut command = Command::new(app);
        command.arg(BACKGROUND);
        command
    };
    command
        .creation_flags((DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP).0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}
