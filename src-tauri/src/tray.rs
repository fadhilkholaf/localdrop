use tauri::{
    App, AppHandle, Emitter, Manager, Wry,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};

use crate::{commands, state};

const ID: &str = "main";

/// Managed only if the tray icon was created. It must not hold the icon itself: Tauri removes the
/// icon at exit by dropping what it expects to be the last reference.
struct Tray {
    stop: MenuItem<Wry>,
}

pub fn create(app: &App) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Open", true, None::<&str>)?;
    let stop = MenuItem::with_id(app, "stop", "Stop sharing", false, None::<&str>)?;
    let separator = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &stop, &separator, &quit])?;

    let mut builder = TrayIconBuilder::with_id(ID)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .tooltip(state::app_name(app.handle()))
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show_window(app),
            "stop" => {
                let app = app.clone();
                tauri::async_runtime::spawn(async move { commands::stop(&app).await });
            }
            // Not process::exit, which would skip the cleanup of unfinished uploads.
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|icon, event| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                show_window(icon.app_handle());
            }
        });
    if let Some(image) = app.default_window_icon() {
        builder = builder.icon(image.clone());
    }
    builder.build(app)?;
    app.manage(Tray { stop });
    Ok(())
}

/// Whether closing the window may hide it. Only on Windows: Linux gives no way to tell whether the
/// desktop shows the icon, and the user must not lose the window.
pub fn closes_to_tray(app: &AppHandle) -> bool {
    cfg!(windows) && app.try_state::<Tray>().is_some()
}

pub fn show_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        // In this order: a hidden or minimized window can't take focus.
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
        let _ = app.emit("visible", true);
    }
}

/// Shows on the tray whether sharing is on.
///
/// Returns without waiting. The state is read later, on the main thread, so updates that arrive
/// close together still end with the right one.
pub fn sync(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let Some(tray) = handle.try_state::<Tray>() else { return };
        let sharing = state::is_sharing(&handle);
        let name = state::app_name(&handle);
        let _ = tray.stop.set_enabled(sharing);
        if let Some(icon) = handle.tray_by_id(ID) {
            let _ = icon.set_tooltip(Some(if sharing { format!("{name}: sharing") } else { name }));
        }
    });
}
