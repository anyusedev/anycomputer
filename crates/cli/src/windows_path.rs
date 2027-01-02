//! `anycomputer windows-path add`: put this executable's folder on the user's
//! PATH, so that `anycomputer` works in terminals. The app's installer runs it,
//! and runs it with `remove` when the app is uninstalled.

/// Returns the new PATH, or `None` if it can stay as it is.
fn change(path: &str, folder: &str, add: bool) -> Option<String> {
    let is_folder = |entry: &&str| entry.trim_end_matches('\\').eq_ignore_ascii_case(folder);
    let has_it = path.split(';').any(|entry| is_folder(&entry));
    if has_it == add {
        return None;
    }
    Some(if !add {
        path.split(';').filter(|entry| !is_folder(entry)).collect::<Vec<_>>().join(";")
    } else if path.is_empty() || path.ends_with(';') {
        format!("{path}{folder}")
    } else {
        format!("{path};{folder}")
    })
}

#[cfg(windows)]
#[derive(Clone, Copy, clap::ValueEnum)]
pub enum Action {
    Add,
    Remove,
}

#[cfg(windows)]
pub fn run(action: Action) -> anyhow::Result<()> {
    use anyhow::Context;
    use windows_registry::{CURRENT_USER, Type};

    let current = std::env::current_exe()?;
    let folder = current.parent().and_then(|folder| folder.to_str()).context("the folder's name isn't Unicode")?;
    let environment = CURRENT_USER.create("Environment")?;
    // Most accounts have one. Don't take one that can't be read for a missing one.
    let exists = environment.values()?.any(|(name, _)| name.eq_ignore_ascii_case("Path"));
    let path = if exists { environment.get_string("Path")? } else { String::new() };
    let Some(path) = change(&path, folder, matches!(action, Action::Add)) else { return Ok(()) };
    // It may have variables in it, such as %USERPROFILE%.
    if exists && environment.get_type("Path")? == Type::String {
        environment.set_string("Path", path)?;
    } else {
        environment.set_expand_string("Path", path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOLDER: &str = r"C:\Users\me\AppData\Local\anycomputer";

    #[test]
    fn adds_the_folder_once() {
        let others = r"%USERPROFILE%\bin;C:\tools";
        let added = format!("{others};{FOLDER}");
        assert_eq!(change(others, FOLDER, true), Some(added.clone()));
        assert_eq!(change(&format!("{others};"), FOLDER, true), Some(added.clone()));
        assert_eq!(change("", FOLDER, true), Some(FOLDER.into()));
        assert_eq!(change(&added, FOLDER, true), None);
        assert_eq!(change(&format!(r"{}\;C:\tools", FOLDER.to_lowercase()), FOLDER, true), None);
    }

    #[test]
    fn removes_only_the_folder() {
        assert_eq!(change(&format!(r"C:\a;{FOLDER};C:\b;"), FOLDER, false), Some(r"C:\a;C:\b;".into()));
        assert_eq!(change(FOLDER, FOLDER, false), Some(String::new()));
        assert_eq!(change(&format!(r"{FOLDER}\bin"), FOLDER, false), None);
    }
}
