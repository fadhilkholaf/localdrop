// No console window alongside the app in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod state;
mod tray;

use std::{path::PathBuf, time::Duration};

use share_core::SettingsStore;
use tauri::{AppHandle, DragDropEvent, Emitter, Manager, RunEvent, WebviewWindowBuilder, Window, WindowEvent, async_runtime};

use state::AppState;

fn main() {
    tauri::Builder::default()
        // Must be the first plugin, so that a second launch stops before it touches anything.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _folder| tray::show_window(app)))
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            commands::get_state,
            commands::list_adapters,
            commands::pick_files,
            commands::remove_file,
            commands::clear_files,
            commands::pick_save_folder,
            commands::clear_save_folder,
            commands::start_sharing,
            commands::stop_sharing,
        ])
        .setup(|app| {
            let settings_path = app.path().app_config_dir().ok().map(|folder| folder.join("settings.json"));
            app.manage(AppState::new(SettingsStore::load(settings_path)));
            recheck_save_folder(app.handle());

            // Without a tray the app still works: closing the window then always quits.
            if let Err(error) = tray::create(app) {
                eprintln!("no tray icon: {error}");
            }

            let config = app.config().app.windows.first().ok_or("no window in tauri.conf.json")?.clone();
            // The app name is defined once, as productName.
            WebviewWindowBuilder::from_config(app.handle(), &config)?.title(state::app_name(app.handle())).build()?;
            Ok(())
        })
        .on_window_event(on_window_event)
        .build(tauri::generate_context!())
        .expect("failed to start the app")
        .run(|app, event| {
            if let RunEvent::Exit = event {
                stop_before_exit(app);
            }
        });
}

fn on_window_event(window: &Window, event: &WindowEvent) {
    let app = window.app_handle();
    match event {
        WindowEvent::CloseRequested { api, .. } => {
            // The lock is taken while sharing is starting or stopping.
            let sharing = app.state::<AppState>().session.try_lock().map_or(true, |session| session.is_some());
            if sharing && tray::closes_to_tray(app) && window.hide().is_ok() {
                api.prevent_close();
                let _ = app.emit("visible", false);
            }
        }
        // The drive with the save folder may have been plugged in or removed since the last check.
        WindowEvent::Focused(true) => recheck_save_folder(app),
        // Drops are handled here so that file paths never pass through the webview.
        WindowEvent::DragDrop(DragDropEvent::Enter { .. }) => drop(app.emit("dragging", true)),
        WindowEvent::DragDrop(DragDropEvent::Leave) => drop(app.emit("dragging", false)),
        WindowEvent::DragDrop(DragDropEvent::Drop { paths, .. }) => {
            let _ = app.emit("dragging", false);
            let (app, paths): (_, Vec<PathBuf>) = (app.clone(), paths.clone());
            // Reading file details can be slow on network drives, so stay off the UI thread.
            async_runtime::spawn_blocking(move || state::add_files(&app, paths));
        }
        _ => {}
    }
}

fn recheck_save_folder(app: &AppHandle) {
    let app = app.clone();
    async_runtime::spawn_blocking(move || state::recheck_save_folder(&app));
}

/// Lets unfinished uploads delete their temporary files before the process ends.
fn stop_before_exit(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else { return };
    async_runtime::block_on(async {
        let _ = tokio::time::timeout(Duration::from_secs(3), async {
            if let Some(session) = state.session.lock().await.take() {
                session.stop().await;
            }
        })
        .await;
    });
}
