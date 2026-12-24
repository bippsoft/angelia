// The Angelia desktop app under ADR 0053. It shows the web build of
// `apps/web` in a Tauri 2 webview.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    tauri::Builder::default()
        .run(tauri::generate_context!())
        .expect("the desktop app failed to start");
}
