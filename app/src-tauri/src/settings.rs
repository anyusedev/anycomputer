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
    /// Whether to install updates without being asked.
    pub auto_update: bool,
    /// Keep the window hidden at the next start, as it was before an update.
    pub start_hidden: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { paused: false, auto_update: true, start_hidden: false }
    }
}

pub struct SettingsFile {
    path: PathBuf,
    current: Mutex<Settings>,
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
        let settings = settings.unwrap_or_else(|e| {
            tracing::error!("can't read {}, so agent control starts paused: {e}", path.display());
            Settings { paused: true, ..Settings::default() }
        });
        Self { path, current: Mutex::new(settings) }
    }

    pub fn get(&self) -> Settings {
        self.current.lock().unwrap().clone()
    }

    /// Change the settings and save them if they are different.
    pub fn update(&self, change: impl FnOnce(&mut Settings)) -> std::io::Result<()> {
        let mut current = self.current.lock().unwrap();
        let before = current.clone();
        change(&mut current);
        if *current == before {
            return Ok(());
        }
        // Replace the file in one step, so that it is never half written.
        let new = self.path.with_extension("json.new");
        std::fs::write(&new, serde_json::to_vec_pretty(&*current)?)?;
        std::fs::rename(&new, &self.path)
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
