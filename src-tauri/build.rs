fn main() {
    // Listing the commands makes each one need an explicit permission in capabilities/main.json.
    let manifest = tauri_build::AppManifest::new().commands(&[
        "get_state",
        "list_adapters",
        "pick_files",
        "remove_file",
        "clear_files",
        "pick_save_folder",
        "clear_save_folder",
        "start_sharing",
        "stop_sharing",
    ]);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest)).expect("failed to run tauri-build");
}
