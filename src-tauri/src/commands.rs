use std::{net::Ipv4Addr, sync::atomic::Ordering};

use qrcode::{EcLevel, QrCode, render::svg};
use share_core::{
    CheckedFolder, Progress, Session, SessionConfig,
    adapters::{self, Adapter},
};
use tauri::{AppHandle, Manager, State, async_runtime::spawn_blocking};
use tauri_plugin_dialog::DialogExt;

use crate::state::{self, AppState, AppView, ShareLink};

#[tauri::command]
pub fn get_state(app: AppHandle) -> AppView {
    state::snapshot(&app)
}

#[tauri::command]
pub async fn list_adapters(state: State<'_, AppState>) -> Result<Vec<Adapter>, String> {
    let preferred = state.settings.get().network;
    spawn_blocking(move || adapters::list_adapters(preferred.as_deref()))
        .await
        .map_err(|_| "Couldn't read the network adapters.".into())
}

#[tauri::command]
pub async fn pick_files(app: AppHandle) {
    let _ = spawn_blocking(move || {
        let mut dialog = app.dialog().file().set_title("Choose files to share");
        if let Some(window) = app.get_webview_window("main") {
            dialog = dialog.set_parent(&window);
        }
        if let Some(files) = dialog.blocking_pick_files() {
            state::add_files(&app, files.into_iter().filter_map(|f| f.into_path().ok()).collect());
        }
    })
    .await;
}

// `async` here runs these off the main thread, as `emit_state` requires.
#[tauri::command(async)]
pub fn remove_file(app: AppHandle, state: State<'_, AppState>, id: String) {
    state.library.remove(&id);
    state::emit_state(&app);
}

#[tauri::command(async)]
pub fn clear_files(app: AppHandle, state: State<'_, AppState>) {
    state.library.clear();
    state::emit_state(&app);
}

#[tauri::command]
pub async fn pick_save_folder(app: AppHandle) -> Result<(), String> {
    spawn_blocking(move || {
        let state = app.state::<AppState>();
        let mut dialog = app.dialog().file().set_title("Choose where to save files from your phone");
        if let Some(window) = app.get_webview_window("main") {
            dialog = dialog.set_parent(&window);
        }
        if let Some(current) = state.inbox.folder() {
            dialog = dialog.set_directory(current);
        }
        let Some(path) = dialog.blocking_pick_folder().and_then(|f| f.into_path().ok()) else {
            return Ok(());
        };
        let choice = state.folder_choice.fetch_add(1, Ordering::SeqCst) + 1;
        // Can take a while on a slow drive, and the user can change their mind meanwhile.
        let folder =
            CheckedFolder::check(path.clone()).map_err(|e| format!("Files can't be saved in that folder: {e}"))?;
        let saved = state.settings.update(|settings| {
            if state.folder_choice.load(Ordering::SeqCst) != choice {
                return;
            }
            // Names that aren't valid Unicode (possible on Linux) work, but can't be remembered.
            settings.save_folder = path.to_str().map(str::to_owned);
            state.inbox.set_folder(folder);
        });
        state::emit_state(&app);
        saved.map_err(|e| format!("That folder is in use now, but it couldn't be remembered for next time: {e}"))
    })
    .await
    .map_err(|_| "Couldn't open the folder dialog.".to_owned())?
}

#[tauri::command]
pub async fn clear_save_folder(app: AppHandle) -> Result<(), String> {
    spawn_blocking(move || {
        let state = app.state::<AppState>();
        let saved = state.settings.update(|settings| {
            state.folder_choice.fetch_add(1, Ordering::SeqCst);
            settings.save_folder = None;
            state.inbox.clear_folder();
        });
        state::emit_state(&app);
        saved.map_err(|e| format!("Uploads are off now, but the change couldn't be saved for next time: {e}"))
    })
    .await
    .map_err(|_| "Couldn't turn uploads off. Try again.".to_owned())?
}

/// `chosen` tells whether the user picked this network, rather than leaving the suggested one.
#[tauri::command]
pub async fn start_sharing(
    app: AppHandle,
    state: State<'_, AppState>,
    address: Ipv4Addr,
    chosen: bool,
) -> Result<(), String> {
    let mut session = state.session.lock().await;
    if session.is_some() {
        state::emit_state(&app);
        return Ok(());
    }
    // Bind only to an address we would have offered, whatever the webview asks for.
    let adapters = list_adapters(state.clone()).await?;
    let position = adapters
        .iter()
        .position(|a| a.address == address)
        .ok_or("That network is no longer connected. Choose another one and try again.")?;

    state.set_sharing(None, Progress::default());
    let progress_app = app.clone();
    let started = Session::start(SessionConfig {
        address,
        app_name: state::app_name(&app),
        library: state.library.clone(),
        inbox: state.inbox.clone(),
        on_progress: Box::new(move |progress| state::emit_progress(&progress_app, progress)),
    })
    .await
    .map_err(|e| e.to_string())?;

    let link = ShareLink {
        url: started.url().to_owned(),
        address: started.address().to_string(),
        qr_svg: qr_svg(started.url())?,
    };
    state.set_sharing(Some(link), started.progress());
    *session = Some(started);
    state::emit_state(&app);

    // The first adapter is suggested anyway, so there is nothing to remember about it.
    if chosen && position > 0 {
        let network = adapters[position].id.clone();
        // If saving fails, the only effect is that the choice isn't remembered.
        spawn_blocking(move || app.state::<AppState>().settings.update(|s| s.network = Some(network)));
    }
    Ok(())
}

#[tauri::command]
pub async fn stop_sharing(app: AppHandle) {
    stop(&app).await;
}

pub async fn stop(app: &AppHandle) {
    let state = app.state::<AppState>();
    let mut session = state.session.lock().await;
    if let Some(running) = session.take() {
        let progress = running.stop().await;
        state.set_sharing(None, progress);
    }
    // Even if nothing was running, so that a click always corrects the UI.
    state::emit_state(app);
}

/// Always dark on white, because many phone cameras can't read inverted codes.
fn qr_svg(url: &str) -> Result<String, String> {
    let code = QrCode::with_error_correction_level(url, EcLevel::M).map_err(|_| "Couldn't create the QR code.")?;
    Ok(code
        .render::<svg::Color>()
        .min_dimensions(240, 240)
        .dark_color(svg::Color("#000000"))
        .light_color(svg::Color("#ffffff"))
        .build())
}
