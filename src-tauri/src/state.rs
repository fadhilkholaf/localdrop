use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use serde::Serialize;
use share_core::{CheckedFolder, Inbox, Library, Progress, Session, SettingsStore, SharedFile};
use tauri::{AppHandle, Emitter, Manager};

use crate::tray;

pub struct AppState {
    pub library: Arc<Library>,
    pub inbox: Arc<Inbox>,
    pub settings: SettingsStore,
    /// Held across awaits, so starting and stopping can never overlap.
    pub session: tokio::sync::Mutex<Option<Session>>,
    view: Mutex<SharingView>,
    checking_folder: AtomicBool,
    /// Counts the user's save-folder decisions, so a slow check can't undo a later one.
    pub folder_choice: AtomicU64,
    /// Held while reading and sending the state, so the UI never ends up with an older one.
    sending: Mutex<()>,
}

/// What the UI needs to know about sharing. Kept apart from `session` so it can be read at any time.
#[derive(Clone, Default)]
struct SharingView {
    link: Option<ShareLink>,
    /// Kept after stopping, so the user can see what finished.
    progress: Progress,
}

/// Has no `Debug`, because the URL contains the session token.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareLink {
    pub url: String,
    pub address: String,
    pub qr_svg: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
enum FolderStatus {
    Ready,
    Checking,
    /// Remembered, but missing or not writable. Uploads stay off; no other folder is used instead.
    Unavailable,
}

#[derive(Clone, Serialize)]
struct SaveFolder {
    path: String,
    status: FolderStatus,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppView {
    app_name: String,
    files: Vec<SharedFile>,
    /// Shown on the laptop only.
    save_folder: Option<SaveFolder>,
    link: Option<ShareLink>,
    progress: Progress,
    closes_to_tray: bool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl AppState {
    pub fn new(settings: SettingsStore) -> Self {
        Self {
            library: Arc::default(),
            inbox: Arc::default(),
            settings,
            session: tokio::sync::Mutex::default(),
            view: Mutex::default(),
            checking_folder: AtomicBool::new(false),
            folder_choice: AtomicU64::new(0),
            sending: Mutex::default(),
        }
    }

    pub fn set_sharing(&self, link: Option<ShareLink>, progress: Progress) {
        *lock(&self.view) = SharingView { link, progress };
    }

    fn save_folder(&self) -> Option<SaveFolder> {
        if let Some(folder) = self.inbox.folder() {
            return Some(SaveFolder { path: folder.display().to_string(), status: FolderStatus::Ready });
        }
        let checking = self.checking_folder.load(Ordering::SeqCst);
        let status = if checking { FolderStatus::Checking } else { FolderStatus::Unavailable };
        self.settings.get().save_folder.map(|path| SaveFolder { path, status })
    }
}

pub fn app_name(app: &AppHandle) -> String {
    app.config().product_name.clone().unwrap_or_else(|| app.package_info().name.clone())
}

pub fn is_sharing(app: &AppHandle) -> bool {
    lock(&app.state::<AppState>().view).link.is_some()
}

pub fn snapshot(app: &AppHandle) -> AppView {
    let state = app.state::<AppState>();
    let SharingView { link, progress } = lock(&state.view).clone();
    AppView {
        app_name: app_name(app),
        files: state.library.list(),
        save_folder: state.save_folder(),
        link,
        progress,
        closes_to_tray: tray::closes_to_tray(app),
    }
}

/// Not for the main thread, where events skip the queue and could overtake older ones.
pub fn emit_state(app: &AppHandle) {
    let state = app.state::<AppState>();
    let sending = lock(&state.sending);
    let _ = app.emit("state", snapshot(app));
    drop(sending);
    tray::sync(app);
}

pub fn emit_progress(app: &AppHandle, progress: Progress) {
    let state = app.state::<AppState>();
    let _sending = lock(&state.sending);
    lock(&state.view).progress = progress.clone();
    let _ = app.emit("progress", progress);
}

pub fn add_files(app: &AppHandle, paths: Vec<PathBuf>) {
    let rejected = app.state::<AppState>().library.add(paths);
    emit_state(app);
    if !rejected.is_empty() {
        let _ = app.emit("rejected", rejected);
    }
}

/// Keeps uploads in step with whether the save folder is there: turns them off when it disappears
/// and back on when the remembered one returns. Can block for a long time on an unreachable drive.
pub fn recheck_save_folder(app: &AppHandle) {
    let state = app.state::<AppState>();
    if state.checking_folder.swap(true, Ordering::SeqCst) {
        return;
    }
    // These go through `update`, though they change no setting, so that a folder picked or cleared
    // during a slow check wins.
    let changed = if let Some(active) = state.inbox.folder() {
        let missing = !active.is_dir();
        if missing {
            let _ = state.settings.update(|_| {
                if state.inbox.folder().as_ref() == Some(&active) {
                    state.inbox.clear_folder();
                }
            });
        }
        missing
    } else if let Some(remembered) = state.settings.get().save_folder {
        if let Ok(folder) = CheckedFolder::check(PathBuf::from(&remembered)) {
            let _ = state.settings.update(|settings| {
                if settings.save_folder.as_ref() == Some(&remembered) && state.inbox.folder().is_none() {
                    state.inbox.set_folder(folder);
                }
            });
        }
        true
    } else {
        false
    };
    state.checking_folder.store(false, Ordering::SeqCst);
    if changed {
        emit_state(app);
    }
}
