//! Installed apps, from the folders that macOS keeps them in.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::Error;
use crate::apps::App;

const FOLDERS: &[&str] = &[
    "/Applications",
    "/System/Applications",
    // Safari is here, and only looks as if it were in /Applications.
    "/System/Cryptexes/App/System/Applications",
    "/System/Library/CoreServices/Applications",
];
const FINDER: &str = "/System/Library/CoreServices/Finder.app";

pub(super) fn apps() -> Vec<App> {
    let own = env::var_os("HOME").map(|home| PathBuf::from(home).join("Applications"));
    let mut apps: Vec<App> = app(Path::new(FINDER)).into_iter().collect();
    for folder in own.into_iter().chain(FOLDERS.iter().map(PathBuf::from)) {
        for path in entries(&folder) {
            match app(&path) {
                Some(app) => apps.push(app),
                // Such as Utilities, or the folder of a suite.
                None => apps.extend(entries(&path).iter().filter_map(|path| app(path))),
            }
        }
    }
    apps
}

fn entries(folder: &Path) -> Vec<PathBuf> {
    fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path()).collect()
}

fn app(path: &Path) -> Option<App> {
    let name = path.file_stem()?.to_str()?;
    let is_app = path.extension()? == "app" && !name.starts_with('.');
    is_app.then(|| App { name: name.into(), path: path.into() })
}

/// `open` goes through Launch Services, like a click in the Dock: it starts the
/// app, or brings it to the front, with a window if it has none.
pub(super) fn open(app: &App) -> Result<(), Error> {
    let output = Command::new("/usr/bin/open").arg("-a").arg(&app.path).stdin(Stdio::null()).output();
    let problem = match output {
        Ok(output) if output.status.success() => return Ok(()),
        Ok(output) => String::from_utf8_lossy(&output.stderr).trim().to_string(),
        Err(e) => e.to_string(),
    };
    Err(Error::Input(format!("can't open {:?}: {problem}", app.name)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_the_apps_of_this_mac() {
        let apps = apps();
        for name in ["Finder", "Safari", "Calculator", "Terminal"] {
            assert!(apps.iter().any(|app| app.name == name), "{name} isn't in {apps:?}");
        }
    }
}
