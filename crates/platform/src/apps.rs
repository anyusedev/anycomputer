//! Finding an installed app by the name that an agent gives.

use std::path::PathBuf;

use crate::Error;
use crate::os::{Current, Os};

/// How many names to put in an error.
const MAX_LISTED: usize = 80;

#[derive(Debug, Clone, PartialEq)]
pub struct App {
    /// As people know it, such as "Calculator".
    pub name: String,
    /// What the system needs to open it.
    pub path: PathBuf,
}

/// Open an app, or switch to it if it is running. Returns its name.
///
/// Only installed apps, and nothing but their names: no paths, files or
/// arguments, so that this does no more than a click on the app's icon.
pub fn open(name: &str) -> Result<String, Error> {
    let apps = Current::apps();
    if apps.is_empty() {
        return Err(Error::InvalidArgument(
            "can't open apps by name on this system yet; use its own menu or search instead".into(),
        ));
    }
    let app = find(name, &apps)?;
    Current::open_app(app)?;
    Ok(app.name.clone())
}

/// The app of that name, or the only one that has these words in its name:
/// "Chrome" is enough for "Google Chrome".
fn find<'a>(name: &str, apps: &'a [App]) -> Result<&'a App, Error> {
    let wanted = words(name.strip_suffix(".app").unwrap_or(name));
    if wanted.is_empty() {
        return Err(Error::InvalidArgument("the name of the app is missing".into()));
    }
    if let Some(app) = apps.iter().find(|app| words(&app.name) == wanted) {
        return Ok(app);
    }
    let close: Vec<&App> = apps.iter().filter(|app| contains(&words(&app.name), &wanted)).collect();
    if let [app] = close[..] {
        return Ok(app);
    }
    let (listed, what) = if close.is_empty() {
        (apps.iter().collect(), "installed apps")
    } else {
        (close, "apps with that in their name")
    };
    let mut names: Vec<&str> = listed.iter().map(|app| app.name.as_str()).collect();
    names.sort_by_key(|name| name.to_lowercase());
    names.dedup();
    let more = if names.len() > MAX_LISTED { ", and others" } else { "" };
    names.truncate(MAX_LISTED);
    Err(Error::InvalidArgument(format!("no app is called {name:?}; the {what} are: {}{more}", names.join(", "))))
}

/// Whether a window seems to be one of the app: its system name can be shorter
/// or longer, such as "Code" for "Visual Studio Code".
pub fn is_window_of(app: &str, window_app: &str) -> bool {
    let (app, window_app) = (words(app), words(window_app));
    contains(&app, &window_app) || contains(&window_app, &app)
}

fn words(name: &str) -> Vec<String> {
    name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

fn contains(all: &[String], some: &[String]) -> bool {
    !some.is_empty() && all.windows(some.len()).any(|part| part == some)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(name: &str) -> Result<String, String> {
        let names =
            ["Calculator", "Google Chrome", "Notes", "Voice Memos", "Xcode", "Font Book", "Books", "Google Drive"];
        let apps: Vec<App> = names.iter().map(|n| App { name: n.to_string(), path: n.into() }).collect();
        find(name, &apps).map(|app| app.name.clone()).map_err(|e| e.to_string())
    }

    #[test]
    fn finds_apps_by_name() {
        for (name, app) in [
            ("Calculator", "Calculator"),
            ("calculator.app", "Calculator"),
            (" google  chrome ", "Google Chrome"),
            ("Chrome", "Google Chrome"),
            ("Books", "Books"),
        ] {
            assert_eq!(found(name).as_deref(), Ok(app), "{name}");
        }
    }

    #[test]
    fn lists_apps_when_unsure() {
        let several = found("google").unwrap_err();
        assert!(several.contains("Google Chrome, Google Drive") && !several.contains("Notes"), "{several}");
        // Half a word is not a name.
        let none = found("code").unwrap_err();
        assert!(none.contains("Calculator, Font Book") && none.contains("Xcode"), "{none}");
        assert!(found("/Applications/Notes.app").is_err());
        assert!(found(" ").is_err());
    }

    #[test]
    fn recognizes_windows() {
        assert!(is_window_of("Visual Studio Code", "Code"));
        assert!(is_window_of("File Manager PCManFM", "Pcmanfm"));
        assert!(!is_window_of("Notes", "Notepad"));
        assert!(!is_window_of("Notes", ""));
    }
}
