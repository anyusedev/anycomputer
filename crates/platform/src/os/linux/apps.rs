//! Installed apps, from their desktop entries.
//! https://specifications.freedesktop.org/desktop-entry-spec/latest/

use std::collections::HashSet;
use std::env;
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::Error;
use crate::apps::App;

pub(super) fn apps() -> Vec<App> {
    let home = env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let own = env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local/share"));
    let shared = env::var_os("XDG_DATA_DIRS").filter(|dirs| !dirs.is_empty());
    let shared = shared.unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    // An entry in an earlier folder replaces one of the same file name in a later one.
    let mut seen = HashSet::new();
    let folders = std::iter::once(own).chain(env::split_paths(&shared)).map(|dir| dir.join("applications"));
    let files = folders.flat_map(|dir| fs::read_dir(dir).into_iter().flatten().flatten());
    files.filter(|file| seen.insert(file.file_name())).filter_map(|file| app(&file.path())).collect()
}

fn app(path: &Path) -> Option<App> {
    let entry = Entry::read(path)?;
    let hidden = ["NoDisplay", "Hidden"].iter().any(|key| entry.get(key) == Some("true"));
    let shown = !hidden && entry.get("Type") == Some("Application") && entry.get("Exec").is_some();
    shown.then(|| App { name: entry.get("Name").unwrap_or_default().into(), path: path.into() })
}

pub(super) fn open(app: &App) -> Result<(), Error> {
    let entry = Entry::read(&app.path);
    let words = entry.as_ref().and_then(|entry| entry.get("Exec")).map(command).unwrap_or_default();
    let terminal = entry.as_ref().is_some_and(|entry| entry.get("Terminal") == Some("true"));
    let Some((program, arguments)) = words.split_first().filter(|_| !terminal) else {
        return Err(Error::InvalidArgument(format!("{:?} has no window of its own to open", app.name)));
    };
    // Nothing of ours: over stdio, our output is the connection to the client.
    let started = Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn();
    let mut child = started.map_err(|e| Error::Input(format!("can't open {:?}: {e}", app.name)))?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// The main section of a desktop entry.
struct Entry(String);

impl Entry {
    fn read(path: &Path) -> Option<Self> {
        if path.extension()? != "desktop" {
            return None;
        }
        let text = fs::read_to_string(path).ok()?;
        let (_, main) = text.split_once("[Desktop Entry]")?;
        Some(Self(main.split("\n[").next()?.into()))
    }

    fn get(&self, key: &str) -> Option<&str> {
        let values = self.0.lines().filter_map(|line| line.split_once('='));
        values.filter(|(k, _)| k.trim() == key).map(|(_, value)| value.trim()).next()
    }
}

/// The program and arguments in an `Exec` value, without the places for files.
fn command(exec: &str) -> Vec<String> {
    let (mut words, mut word, mut quoted) = (vec![], None::<String>, false);
    let mut chars = exec.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                word.get_or_insert_default();
            }
            '\\' if quoted => word.get_or_insert_default().extend(chars.next()),
            '%' if !quoted => match chars.next() {
                Some('%') => word.get_or_insert_default().push('%'),
                _ => continue,
            },
            c if c.is_whitespace() && !quoted => words.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_commands() {
        assert_eq!(command("mousepad %F"), ["mousepad"]);
        assert_eq!(
            command(r#""/opt/My App/run" --name "a \"b\"" 100%% %u"#),
            ["/opt/My App/run", "--name", "a \"b\"", "100%"]
        );
        assert!(command("").is_empty());
    }

    #[test]
    fn reads_the_main_section() {
        let entry = Entry("\nName=Editor\nName[de]=Texteditor\nExec = editor %f\n".into());
        assert_eq!(
            (entry.get("Name"), entry.get("Exec"), entry.get("Icon")),
            (Some("Editor"), Some("editor %f"), None)
        );
    }
}
