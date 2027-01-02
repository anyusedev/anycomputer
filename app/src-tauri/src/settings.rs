//! What the app remembers between runs, in `settings.json` in its data directory.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Whether agent control is paused. Only the person at the computer resumes
    /// it, so restarting the app must not.
    pub paused: bool,
    /// Whether agent control pauses when the person moves the mouse.
    pub pause_on_mouse_move: bool,
    /// Whether to install updates without being asked.
    pub auto_update: bool,
    /// Whether to keep the window hidden at the next start, as it was before an
    /// update. Only set while an update restarts the app.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_hidden: Option<bool>,
    /// The version whose installer could not be started, which restarted the
    /// app. Trying that again by itself could go on forever.
    pub failed_update: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self { paused: false, pause_on_mouse_move: true, auto_update: true, start_hidden: None, failed_update: None }
    }
}

pub struct SettingsFile {
    path: PathBuf,
    state: Mutex<State>,
}

struct State {
    current: Settings,
    /// What is in the file, if known. Not the same after a failed write.
    saved: Option<Settings>,
}

impl SettingsFile {
    /// If there is a file but it can't be read, start paused: control may have
    /// been paused before.
    pub fn load(dir: &Path) -> Self {
        let path = dir.join("settings.json");
        let settings = match std::fs::read(&path) {
            Ok(json) => serde_json::from_slice(&json).map_err(std::io::Error::from),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(e) => Err(e),
        };
        let state = settings.map(|s| State { current: s.clone(), saved: Some(s) }).unwrap_or_else(|e| {
            tracing::error!("can't read {}, so agent control starts paused: {e}", path.display());
            State { current: Settings { paused: true, ..Settings::default() }, saved: None }
        });
        Self { path, state: Mutex::new(state) }
    }

    pub fn get(&self) -> Settings {
        self.state.lock().unwrap().current.clone()
    }

    /// Change the settings, and save them if the file doesn't have them yet. The
    /// change counts until the app ends even if it can't be saved.
    pub fn update(&self, change: impl FnOnce(&mut Settings)) -> std::io::Result<()> {
        let mut state = self.state.lock().unwrap();
        change(&mut state.current);
        if state.saved.as_ref() == Some(&state.current) {
            return Ok(());
        }
        // Replace the file in one step, so that it is never half written.
        let new = self.path.with_extension("json.new");
        std::fs::write(&new, serde_json::to_vec_pretty(&state.current)?)?;
        std::fs::rename(&new, &self.path)?;
        state.saved = Some(state.current.clone());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("anycomputer-settings-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn remembers_changes() {
        let dir = temp_dir("remembers");
        let settings = SettingsFile::load(&dir);
        assert_eq!(settings.get(), Settings::default());
        settings.update(|s| s.paused = true).unwrap();
        assert!(SettingsFile::load(&dir).get().paused);
        settings.update(|s| s.paused = false).unwrap();
        assert!(!SettingsFile::load(&dir).get().paused);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn saves_again_after_a_failed_write() {
        let dir = temp_dir("failed-write");
        let settings = SettingsFile::load(&dir);
        let in_the_way = dir.join("settings.json.new");
        std::fs::create_dir(&in_the_way).unwrap();
        settings.update(|s| s.paused = true).unwrap_err();
        assert!(settings.get().paused);
        settings.update(|s| s.paused = true).unwrap_err();

        std::fs::remove_dir(&in_the_way).unwrap();
        settings.update(|s| s.paused = true).unwrap();
        assert!(SettingsFile::load(&dir).get().paused);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn starts_paused_if_the_file_is_damaged() {
        let dir = temp_dir("damaged");
        std::fs::write(dir.join("settings.json"), "{").unwrap();
        assert!(SettingsFile::load(&dir).get().paused);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn reads_files_from_other_versions() {
        let dir = temp_dir("versions");
        std::fs::write(dir.join("settings.json"), r#"{"paused": true, "from_a_newer_version": 1}"#).unwrap();
        assert_eq!(SettingsFile::load(&dir).get(), Settings { paused: true, ..Settings::default() });
        std::fs::remove_dir_all(dir).unwrap();
    }
}
