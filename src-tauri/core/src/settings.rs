use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    thread,
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

/// What the app remembers between runs. Never add the session token, URL or shared files here.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
// Missing fields get defaults and unknown ones are ignored, so older and newer files both load.
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub save_folder: Option<String>,
    /// An [`Adapter::id`](crate::adapters::Adapter), because IP addresses change.
    pub network: Option<String>,
}

pub struct SettingsStore {
    /// `None` keeps settings in memory only.
    path: Option<PathBuf>,
    /// Held briefly, so the UI thread can read settings during a save.
    current: Mutex<Settings>,
    /// What the file holds, as far as we know. Held during disk writes.
    saved: Mutex<Settings>,
}

impl SettingsStore {
    /// A missing or damaged file means defaults, which leaves uploads off.
    pub fn load(path: Option<PathBuf>) -> Self {
        let mut settings: Settings = path
            .as_deref()
            .and_then(|path| fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        // A relative path would depend on where the app was started from.
        settings.save_folder = settings.save_folder.filter(|folder| Path::new(folder).is_absolute());
        Self { path, current: Mutex::new(settings.clone()), saved: Mutex::new(settings) }
    }

    pub fn get(&self) -> Settings {
        self.current.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Applies a change at once, then saves if the file is out of date. An error means only that it
    /// won't be remembered; the next call tries again. Writes to disk, so do not call it on an async or UI thread.
    pub fn update(&self, change: impl FnOnce(&mut Settings)) -> io::Result<()> {
        change(&mut self.current.lock().unwrap_or_else(PoisonError::into_inner));
        let Some(path) = &self.path else { return Ok(()) };
        let mut saved = self.saved.lock().unwrap_or_else(PoisonError::into_inner);
        // Read again: another change may have arrived while waiting to write.
        let latest = self.get();
        if latest != *saved {
            write_atomically(path, &serde_json::to_vec_pretty(&latest)?)?;
            *saved = latest;
        }
        Ok(())
    }
}

/// Replaces the file in one step, so a crash can't leave half a file.
fn write_atomically(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let folder = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(folder)?;
    let mut file = NamedTempFile::new_in(folder)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    let mut retries = 0;
    loop {
        match file.persist(path) {
            Ok(_) => return Ok(()),
            Err(failed) if crate::inbox::is_briefly_locked(&failed.error) && retries < 5 => {
                file = failed.file;
                retries += 1;
                thread::sleep(Duration::from_millis(100));
            }
            Err(failed) => return Err(failed.error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder() -> String {
        if cfg!(windows) { r"D:\Phone uploads".into() } else { "/home/me/uploads".into() }
    }

    #[test]
    fn saves_and_reloads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new folder").join("settings.json");
        let store = SettingsStore::load(Some(path.clone()));
        assert_eq!(store.get(), Settings::default());
        store.update(|s| s.save_folder = Some(folder())).unwrap();
        store.update(|s| s.network = Some("wlan0".into())).unwrap();

        let expected = Settings { save_folder: Some(folder()), network: Some("wlan0".into()) };
        assert_eq!(SettingsStore::load(Some(path.clone())).get(), expected);
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1, "no temporary files left");
    }

    #[test]
    fn damaged_or_unfamiliar_files_are_safe() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let load = |content: &str| {
            fs::write(&path, content).unwrap();
            SettingsStore::load(Some(path.clone())).get()
        };
        for damaged in ["", "{", "[]", "null", r#"{"saveFolder": 5}"#, "\0\0\0"] {
            assert_eq!(load(damaged), Settings::default(), "{damaged:?}");
        }
        assert_eq!(load(r#"{"network": "a", "future": [1]}"#).network.as_deref(), Some("a"));
        assert_eq!(load(r#"{"saveFolder": "relative/folder"}"#).save_folder, None);

        // The next change repairs the file.
        fs::write(&path, "{").unwrap();
        SettingsStore::load(Some(path.clone())).update(|s| s.network = Some("b".into())).unwrap();
        assert_eq!(SettingsStore::load(Some(path)).get().network.as_deref(), Some("b"));
    }

    #[test]
    fn simultaneous_changes_are_all_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let store = SettingsStore::load(Some(path.clone()));
        thread::scope(|scope| {
            scope.spawn(|| store.update(|s| s.save_folder = Some(folder())).unwrap());
            scope.spawn(|| store.update(|s| s.network = Some("wlan0".into())).unwrap());
        });
        let saved = SettingsStore::load(Some(path)).get();
        assert_eq!(saved, store.get());
        assert!(saved.save_folder.is_some() && saved.network.is_some());
    }

    #[test]
    fn a_failed_save_still_applies_and_can_be_retried() {
        let dir = tempfile::tempdir().unwrap();
        // The settings path is a folder, so it can't be replaced by a file.
        let path = dir.path().join("settings.json");
        fs::create_dir_all(path.join("x")).unwrap();
        let store = SettingsStore::load(Some(path.clone()));
        assert!(store.update(|s| s.network = Some("a".into())).is_err());
        assert_eq!(store.get().network.as_deref(), Some("a"));

        // Making the same choice again must save it, not report success because nothing changed.
        fs::remove_dir_all(&path).unwrap();
        store.update(|s| s.network = Some("a".into())).unwrap();
        assert_eq!(SettingsStore::load(Some(path)).get().network.as_deref(), Some("a"));
    }
}
