// An app manifest makes Tauri check the app's own commands against the
// capabilities in `capabilities/`, so the webview reaches only those named
// there, under ADR 0053.
fn main() {
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "coordinator_request",
            "coordinator_connect",
            "coordinator_send",
            "coordinator_close",
            "notify",
            "gpg_key",
            "gpg_sign",
            "gpg_cancel",
        ]),
    ))
    .expect("the Tauri build script failed");
}
