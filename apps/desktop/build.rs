// An app manifest makes Tauri check the app's own commands against the
// capabilities in `capabilities/`, so the webview reaches only those named
// there, under ADR 0053.
fn main() {
    tauri_build::try_build(
        tauri_build::Attributes::new().app_manifest(tauri_build::AppManifest::new().commands(&[])),
    )
    .expect("the Tauri build script failed");
}
