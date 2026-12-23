use std::{
    path::{Path, PathBuf},
    sync::{PoisonError, RwLock},
};

use serde::Serialize;

use crate::{filename::sanitize_filename, token::random_file_id};

/// The public view of a shared file. It deliberately has no path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SharedFile {
    pub id: String,
    pub name: String,
    pub size: u64,
}

struct Entry {
    file: SharedFile,
    path: PathBuf,
}

/// Files the user chose to share. Laptop paths never leave this type except to open a file.
#[derive(Default)]
pub struct Library {
    entries: RwLock<Vec<Entry>>,
}

impl Library {
    /// Adds regular files, ignoring ones already present. Returns the names that were rejected
    /// (folders, or files that cannot be read).
    pub fn add(&self, paths: impl IntoIterator<Item = PathBuf>) -> Vec<String> {
        let mut rejected = Vec::new();
        for path in paths {
            let name = display_name(&path);
            // Touch the disk before taking the lock, so a slow drive cannot stall downloads.
            let size = match std::fs::metadata(&path) {
                Ok(meta) if meta.is_file() => meta.len(),
                _ => {
                    rejected.push(name);
                    continue;
                }
            };
            let mut entries = self.entries.write().unwrap_or_else(PoisonError::into_inner);
            if !entries.iter().any(|e| e.path == path) {
                entries.push(Entry { file: SharedFile { id: random_file_id(), name, size }, path });
            }
        }
        rejected
    }

    pub fn remove(&self, id: &str) {
        self.entries.write().unwrap_or_else(PoisonError::into_inner).retain(|e| e.file.id != id);
    }

    pub fn clear(&self) {
        self.entries.write().unwrap_or_else(PoisonError::into_inner).clear();
    }

    pub fn list(&self) -> Vec<SharedFile> {
        let entries = self.entries.read().unwrap_or_else(PoisonError::into_inner);
        entries.iter().map(|e| e.file.clone()).collect()
    }

    pub(crate) fn resolve(&self, id: &str) -> Option<(SharedFile, PathBuf)> {
        let entries = self.entries.read().unwrap_or_else(PoisonError::into_inner);
        entries.iter().find(|e| e.file.id == id).map(|e| (e.file.clone(), e.path.clone()))
    }
}

fn display_name(path: &Path) -> String {
    sanitize_filename(&path.file_name().unwrap_or_default().to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_files_once_and_rejects_folders_and_missing_files() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "hello").unwrap();

        let library = Library::default();
        let rejected = library.add([file.clone(), file, dir.path().join("missing.txt"), dir.path().to_owned()]);

        assert_eq!(rejected.len(), 2);
        let files = library.list();
        assert_eq!(files.len(), 1);
        assert_eq!((files[0].name.as_str(), files[0].size), ("a.txt", 5));

        library.remove(&files[0].id);
        assert!(library.list().is_empty());
    }
}
