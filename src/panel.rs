//! One read-only IPC command. Paths and sampling settings come from the
//! native configuration, never from WebView content.
use crate::{analysis, config::Config};

#[tauri::command]
async fn dashboard(
    config: tauri::State<'_, Config>,
    days: u32,
) -> Result<tauri::ipc::Response, String> {
    let config = config.inner().clone();
    tauri::async_runtime::spawn_blocking(move || analysis::dashboard_json(&config, days))
        .await
        .map_err(|e| e.to_string())?
        .map(tauri::ipc::Response::new)
        .map_err(|e| format!("Unable to read battery history: {e}"))
}

pub fn run(config: Config) -> Result<(), String> {
    #[cfg(windows)]
    {
        // The Start menu shortcut points at the same console-subsystem
        // binary used for service administration.
        unsafe {
            let _ = windows::Win32::System::Console::FreeConsole();
        }
        if tauri::webview_version().is_err() {
            return Err("Install Microsoft Edge WebView2 Runtime, or use `batterylog.exe serve --open` to view the dashboard in your browser.".into());
        }
    }
    tauri::Builder::default()
        .manage(config)
        .invoke_handler(tauri::generate_handler![dashboard])
        .run(tauri::generate_context!())
        .map_err(|error| error.to_string())
}
