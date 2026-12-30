use tauri_build::{AppManifest, Attributes, WindowsAttributes};

fn main() {
    println!("cargo:rerun-if-changed=windows-app-manifest.xml");
    let commands =
        AppManifest::new().commands(&["subscribe", "hide_card", "set_panel_height", "start_drag"]);
    let windows = WindowsAttributes::new_without_app_manifest()
        .app_manifest(include_str!("windows-app-manifest.xml"));
    let attributes = Attributes::new()
        .app_manifest(commands)
        .windows_attributes(windows);
    tauri_build::try_build(attributes).expect("the Tauri build step failed");
}
