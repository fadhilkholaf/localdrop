use std::{
    io,
    path::{Path, PathBuf},
    sync::{PoisonError, RwLock},
    time::{Duration, SystemTime},
};

use tempfile::TempPath;
use tokio::{
    fs::File,
    io::{AsyncWriteExt, BufWriter},
    task::spawn_blocking,
};

const WRITE_BUFFER_BYTES: usize = 256 * 1024;
const TEMP_PREFIX: &str = ".upload-";
const TEMP_SUFFIX: &str = ".part";
const TEMP_RANDOM_CHARS: usize = 12;
/// Far longer than a live upload can go without writing.
const ABANDONED_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
/// About 5 seconds of retries in total.
const MAX_LOCK_RETRIES: u32 = 10;

/// Where uploads are saved. Until the user chooses a folder, uploads are refused.
#[derive(Default)]
pub struct Inbox {
    folder: RwLock<Option<CheckedFolder>>,
}

/// A folder that existed and could be written to when it was checked.
#[derive(Clone)]
pub struct CheckedFolder {
    /// As the user chose it.
    shown: PathBuf,
    /// On Windows this is the `\\?\` form, which allows paths longer than 260 characters.
    real: PathBuf,
}

impl CheckedFolder {
    /// Also removes partial uploads left by a crash or power loss. Can block for a long time on an
    /// unreachable network drive, so do not call it on an async or UI thread.
    pub fn check(folder: PathBuf) -> io::Result<Self> {
        // A few virtual drives can't be resolved; they still work, without the long paths.
        let real = std::fs::canonicalize(&folder).unwrap_or_else(|_| folder.clone());
        let probe = create_temp(&real, 0)?.into_temp_path();
        // Some Linux file systems can't rename without the risk of overwriting. Finding out now is
        // better than after a long upload. Windows always can.
        if cfg!(unix) {
            let unused_name = create_temp(&real, 0)?.path().to_owned();
            probe.persist_noclobber(&unused_name).map_err(|failed| failed.error)?;
            std::fs::remove_file(unused_name)?;
        }
        remove_abandoned(&real);
        Ok(Self { shown: folder, real })
    }
}

impl Inbox {
    /// Uses `folder` for new uploads.
    pub fn set_folder(&self, folder: CheckedFolder) {
        *self.folder.write().unwrap_or_else(PoisonError::into_inner) = Some(folder);
    }

    /// Stops accepting new uploads. Ones already running still finish.
    pub fn clear_folder(&self) {
        *self.folder.write().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// The folder as the user chose it, for display.
    pub fn folder(&self) -> Option<PathBuf> {
        self.folder.read().unwrap_or_else(PoisonError::into_inner).as_ref().map(|f| f.shown.clone())
    }

    pub(crate) fn write_folder(&self) -> Option<PathBuf> {
        self.folder.read().unwrap_or_else(PoisonError::into_inner).as_ref().map(|f| f.real.clone())
    }
}

/// An upload being written. Unless [`IncomingFile::save`] succeeds, dropping it deletes the data.
pub(crate) struct IncomingFile {
    // Declared first, so the handle is closed before `path` deletes the file.
    writer: BufWriter<File>,
    path: TempPath,
    folder: PathBuf,
}

impl IncomingFile {
    pub async fn create(folder: PathBuf, size: u64) -> io::Result<Self> {
        spawn_blocking(move || {
            let (file, path) = create_temp(&folder, size)?.into_parts();
            Ok(Self { writer: BufWriter::with_capacity(WRITE_BUFFER_BYTES, File::from_std(file)), path, folder })
        })
        .await
        .map_err(io::Error::other)?
    }

    pub async fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.writer.write_all(bytes).await
    }

    /// Moves the finished file to `name`, or to a numbered variant if that is taken, and returns
    /// the name used. `name` must already be sanitized.
    pub async fn save(mut self, name: &str) -> io::Result<String> {
        self.writer.flush().await?;
        drop(self.writer.into_inner().into_std().await);

        let mut path = self.path;
        let mut number = 0;
        let mut retries = 0;
        loop {
            let candidate = if number == 0 { name.to_owned() } else { numbered(name, number) };
            let target = self.folder.join(&candidate);
            if target.symlink_metadata().is_ok() {
                number += 1;
                continue;
            }
            // The rename itself refuses to replace a file, so one that appears after the check
            // above is safe too. It is one quick call with no await, so stopping can't split it.
            let error = match path.persist_noclobber(&target) {
                Ok(()) => return Ok(candidate),
                Err(failed) => {
                    path = failed.path;
                    failed.error
                }
            };
            match error.kind() {
                io::ErrorKind::AlreadyExists => number += 1,
                // Giving up here would lose the whole upload, so wait a while.
                _ if is_briefly_locked(&error) && retries < MAX_LOCK_RETRIES => {
                    retries += 1;
                    tokio::time::sleep(Duration::from_millis(100) * retries).await;
                }
                _ => return Err(error),
            }
        }
    }
}

/// Virus scanners, indexers and sync clients briefly open new files on Windows.
pub(crate) fn is_briefly_locked(error: &io::Error) -> bool {
    const SHARING_VIOLATION: i32 = 32;
    const LOCK_VIOLATION: i32 = 33;
    error.kind() == io::ErrorKind::PermissionDenied
        || cfg!(windows) && matches!(error.raw_os_error(), Some(SHARING_VIOLATION | LOCK_VIOLATION))
}

/// Best effort: whatever can't be read or deleted is left alone.
fn remove_abandoned(folder: &Path) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    for entry in entries.flatten() {
        // Entry metadata doesn't follow links.
        let is_old_file = entry.metadata().is_ok_and(|meta| {
            let age = meta.modified().ok().and_then(|time| SystemTime::now().duration_since(time).ok());
            meta.is_file() && age.is_some_and(|age| age > ABANDONED_AFTER)
        });
        if is_old_file && entry.file_name().to_str().is_some_and(is_temp_name) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn is_temp_name(name: &str) -> bool {
    name.strip_prefix(TEMP_PREFIX)
        .and_then(|rest| rest.strip_suffix(TEMP_SUFFIX))
        .is_some_and(|middle| middle.len() == TEMP_RANDOM_CHARS && middle.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// Creates the file next to its final location, so that finishing is a rename, not a copy.
fn create_temp(folder: &Path, size: u64) -> io::Result<tempfile::NamedTempFile> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(TEMP_PREFIX).suffix(TEMP_SUFFIX).rand_bytes(TEMP_RANDOM_CHARS);
    // The default is owner-only, which would stick to the finished file. The umask still applies.
    #[cfg(unix)]
    builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o666));
    let file = builder.tempfile_in(folder)?;
    // On Windows this reserves the space, so a full disk fails now rather than after gigabytes of
    // upload. Most Linux file systems only record the length, and fail when the space runs out.
    file.as_file().set_len(size)?;
    Ok(file)
}

fn numbered(name: &str, number: u32) -> String {
    match name.rfind('.').filter(|&dot| dot > 0) {
        Some(dot) => format!("{} ({number}){}", &name[..dot], &name[dot..]),
        None => format!("{name} ({number})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_go_before_the_extension() {
        assert_eq!(numbered("photo.jpg", 1), "photo (1).jpg");
        assert_eq!(numbered("archive.tar.gz", 12), "archive.tar (12).gz");
        assert_eq!(numbered("README", 2), "README (2)");
        assert_eq!(numbered(".bashrc", 1), ".bashrc (1)");
    }

    #[test]
    fn choosing_a_folder_checks_it_and_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let inbox = Inbox::default();
        assert!(CheckedFolder::check(dir.path().join("missing")).is_err());
        assert_eq!(inbox.folder(), None);
        inbox.set_folder(CheckedFolder::check(dir.path().to_owned()).unwrap());
        assert_eq!(inbox.folder().as_deref(), Some(dir.path()));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        inbox.clear_folder();
        assert_eq!(inbox.folder(), None);
    }

    #[tokio::test]
    async fn never_overwrites_even_when_saving_at_the_same_time() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "original").unwrap();
        std::fs::create_dir(dir.path().join("a (1).txt")).unwrap();

        let saves = (0..8).map(|i| {
            let folder = dir.path().to_owned();
            tokio::spawn(async move {
                let content = format!("upload {i}");
                let mut file = IncomingFile::create(folder, content.len() as u64).await.unwrap();
                file.write(content.as_bytes()).await.unwrap();
                (file.save("a.txt").await.unwrap(), content)
            })
        });
        let mut names = std::collections::HashSet::new();
        for save in saves.collect::<Vec<_>>() {
            let (name, content) = save.await.unwrap();
            assert_eq!(std::fs::read_to_string(dir.path().join(&name)).unwrap(), content);
            assert!(names.insert(name));
        }
        assert_eq!(std::fs::read_to_string(dir.path().join("a.txt")).unwrap(), "original");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 10);
    }

    #[test]
    fn only_old_partial_uploads_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let old = SystemTime::now() - ABANDONED_AFTER - Duration::from_secs(60);
        let create = |name: &str, modified| {
            std::fs::File::create(dir.path().join(name)).unwrap().set_modified(modified).unwrap();
        };
        create(".upload-AbCdEf123456.part", old);
        create(".upload-recent123456.part", SystemTime::now());
        let similar = [".upload-short.part", ".upload-has-dashes-.part", "upload-AbCdEf123456.part", ".upload-AbCdEf123456.part.txt", "old.txt"];
        for name in similar {
            create(name, old);
        }
        CheckedFolder::check(dir.path().to_owned()).unwrap();
        assert!(!dir.path().join(".upload-AbCdEf123456.part").exists());
        assert!(dir.path().join(".upload-recent123456.part").exists());
        assert!(similar.iter().all(|name| dir.path().join(name).exists()));
    }

    #[tokio::test]
    async fn saves_to_paths_longer_than_260_characters() {
        let dir = tempfile::tempdir().unwrap();
        // The folder stays within the old Windows limit, as one chosen in a dialog would.
        let folder = dir.path().join("f".repeat(100));
        std::fs::create_dir(&folder).unwrap();
        let folder = CheckedFolder::check(folder).unwrap().real;
        let name = format!("{}.txt", "n".repeat(190));
        for expected in [name.clone(), numbered(&name, 1)] {
            let mut file = IncomingFile::create(folder.clone(), 1).await.unwrap();
            file.write(b"x").await.unwrap();
            assert_eq!(file.save(&name).await.unwrap(), expected);
            assert!(folder.join(&expected).as_os_str().len() > 260);
            assert_eq!(std::fs::read(folder.join(&expected)).unwrap(), b"x");
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn waits_for_a_program_that_briefly_opens_the_file() {
        use std::os::windows::fs::OpenOptionsExt;
        const SHARE_READ_AND_WRITE: u32 = 3; // but not rename or delete

        let dir = tempfile::tempdir().unwrap();
        let mut file = IncomingFile::create(dir.path().to_owned(), 1).await.unwrap();
        file.write(b"x").await.unwrap();
        let scanner = std::fs::OpenOptions::new().read(true).share_mode(SHARE_READ_AND_WRITE).open(&file.path).unwrap();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(700)).await;
            drop(scanner);
        });
        assert_eq!(file.save("a.txt").await.unwrap(), "a.txt");
    }

    #[tokio::test]
    async fn an_unfinished_file_is_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = IncomingFile::create(dir.path().to_owned(), 1 << 20).await.unwrap();
        file.write(&[1; 600_000]).await.unwrap();
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        drop(file);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
