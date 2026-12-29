// The Angelia desktop app under ADR 0053. It shows the web build of
// `apps/web` in a Tauri 2 webview, carries its requests to the configured
// coordinator, raises native notifications, and signs landings through the
// local `gpg`.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod coordinator;
mod signer;

use std::sync::Arc;

use tauri::{AppHandle, Manager as _};
use tauri_plugin_notification::NotificationExt as _;

/// Longer text is cut, since a notification shows only a line or two.
const NOTIFICATION_CHARS: usize = 200;

/// Shows a native notification.
#[tauri::command]
fn notify(app: AppHandle, title: String, body: String) -> Result<(), String> {
    let clip = |text: &str| text.chars().take(NOTIFICATION_CHARS).collect::<String>();
    app.notification()
        .builder()
        .title(clip(&title))
        .body(clip(&body))
        .show()
        .map_err(|error| error.to_string())
}

fn main() {
    // The one rustls provider under ADR 0034.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            app.manage(Arc::new(coordinator::Coordinator::new(app.handle())));
            app.manage(Arc::new(signer::Signer::new(app.handle())));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            coordinator::coordinator_request,
            coordinator::coordinator_connect,
            coordinator::coordinator_send,
            coordinator::coordinator_close,
            notify,
            signer::gpg_key,
            signer::gpg_sign,
            signer::gpg_cancel,
        ])
        .run(tauri::generate_context!())
        .expect("the desktop app failed to start");
}
