//! `anycomputer extension`: what the extension for Claude Desktop starts. It
//! runs the `anycomputer` of the installed app, which updates itself, so that
//! the copy in the extension can't fall behind.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Continue as the installed app's executable. Returns if there is none, or if
/// it can't be started: then this copy has to tell Claude what is missing, as
/// Claude Desktop shows nothing useful when a server just ends. Call this from
/// the main thread, before there are others.
pub fn hand_over() {
    let Some(executable) = places().into_iter().find(|path| path.is_file()) else { return };
    let error = run(&executable);
    tracing::error!("can't start {}: {error}", executable.display());
}

/// Only where people install apps: another copy, such as one in Downloads,
/// must not run just because it is there.
#[cfg(target_os = "macos")]
fn places() -> Vec<PathBuf> {
    let home = std::env::home_dir().map(|home| home.join("Applications"));
    let in_folder = |folder: PathBuf| folder.join("anycomputer.app/Contents/MacOS/anycomputer");
    std::iter::once(PathBuf::from("/Applications")).chain(home).map(in_folder).collect()
}

/// The folder that the installer noted down, as people can choose another.
#[cfg(windows)]
fn places() -> Vec<PathBuf> {
    let noted = windows_registry::CURRENT_USER
        .open(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\anycomputer")
        .and_then(|key| key.get_string("InstallLocation"))
        .ok()
        .map(|folder| PathBuf::from(folder.trim_matches('"')))
        .filter(|folder| folder.is_absolute());
    let usual = std::env::var_os("LOCALAPPDATA").map(|folder| Path::new(&folder).join("anycomputer"));
    noted.into_iter().chain(usual).map(|folder| folder.join("anycomputer.exe")).collect()
}

/// The extension is only for macOS and Windows.
#[cfg(target_os = "linux")]
fn places() -> Vec<PathBuf> {
    vec![]
}

/// Become the other executable.
#[cfg(unix)]
fn run(executable: &Path) -> std::io::Error {
    use std::os::unix::process::CommandExt;
    Command::new(executable).arg("stdio").exec()
}

/// Windows can't replace a running program with another, so wait for it. It
/// has our input and output, and ends when Claude Desktop closes them.
#[cfg(windows)]
fn run(executable: &Path) -> std::io::Error {
    match Command::new(executable).arg("stdio").status() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(e) => e,
    }
}
