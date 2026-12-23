//! Native dashboard window (Tauri/WebView2) with a browser fallback.
//!
//! Tauri creates the window inside its own `setup` step. By setting
//! `create = false` in tauri.conf.json we create it ourselves there and
//! can degrade gracefully instead of letting Tauri panic-abort (the
//! release profile uses `panic = "abort"`) when WebView2 is missing or
//! fails to initialize. In that case we start the same loopback dashboard
//! server used by `batterylog serve --open` and open the default browser.

use crate::{analysis, battery, config::Config, record::BatteryRecord};
use tauri::Emitter;
use std::io::Write as _;
use std::path::PathBuf;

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

/// Current battery reading, not necessarily written to the log yet. Used
/// once when the panel opens; later changes arrive as `battery-live` events.
#[tauri::command]
fn live_sample() -> BatteryRecord {
    battery::sample_now()
}

/// Compare readings ignoring the sample timestamp, so the UI only hears
/// about changes to the values it displays (charger, percent, rate, ...).
fn same_reading(a: &BatteryRecord, b: &BatteryRecord) -> bool {
    let mut a = *a;
    let mut b = *b;
    a.ts_unix = 0;
    b.ts_unix = 0;
    a == b
}

/// Poll the battery while the panel window is open and push changes to the
/// UI immediately instead of waiting for the service's log interval.
fn spawn_live_updates(handle: tauri::AppHandle) {
    std::thread::spawn(move || {
        let mut last = battery::sample_now();
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            let sample = battery::sample_now();
            if same_reading(&last, &sample) {
                continue;
            }
            last = sample;
            if handle.emit("battery-live", sample).is_err() {
                break;
            }
        }
    });
}

fn local_log_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("XDG_STATE_HOME").map(PathBuf::from))
        .unwrap_or_else(std::env::temp_dir)
        .join("BatteryLog")
}

/// Startup failures used to be silent. Keep a short diagnostic trail in
/// `%LOCALAPPDATA%\BatteryLog\panel.log` as well as errors.log.
fn log_panel(cfg: &Config, message: &str) {
    crate::log_error(cfg, message);
    let dir = local_log_dir();
    if std::fs::create_dir_all(&dir).is_ok() {
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("panel.log"))
        {
            let mut line = String::with_capacity(message.len() + 24);
            crate::timeutil::format_rfc3339_utc(crate::battery::now_unix(), &mut line);
            line.push(' ');
            line.push_str(message);
            line.push('\n');
            let _ = file.write_all(line.as_bytes());
        }
    }
}

#[cfg(windows)]
fn show_error_box(message: &str) {
    use windows::core::{w, HSTRING};
    use windows::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, MB_ICONERROR, MB_SETFOREGROUND, MB_TOPMOST,
    };
    let text = HSTRING::from(message);
    unsafe {
        let _ = MessageBoxW(
            None,
            &text,
            w!("BatteryLog"),
            MB_ICONERROR | MB_SETFOREGROUND | MB_TOPMOST,
        );
    }
}

#[cfg(not(windows))]
fn show_error_box(message: &str) {
    eprintln!("{message}");
}

/// Start a detached `serve --open --port 0` process, which binds an
/// ephemeral loopback port and opens the local dashboard in the default
/// browser. Used whenever the WebView2 window cannot be shown.
fn browser_fallback(cfg: &Config) -> Result<(), String> {
    use std::process::{Command, Stdio};
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut command = Command::new(exe);
    command
        .args(["serve", "--open", "--port", "0"])
        .arg("--data-dir")
        .arg(&cfg.data_dir)
        .arg("--interval-secs")
        .arg(cfg.interval_secs.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0);
    }
    command.spawn().map(|_| ()).map_err(|e| e.to_string())
}

fn fallback_and_exit(cfg: &Config, reason: &str) -> ! {
    log_panel(
        cfg,
        &format!("Could not open desktop window ({reason}); opening dashboard in browser"),
    );
    match browser_fallback(cfg) {
        Ok(()) => std::process::exit(0),
        Err(error) => {
            log_panel(cfg, &format!("Browser dashboard fallback failed: {error}"));
            show_error_box(&format!(
                "BatteryLog could not open its desktop window ({reason}) or the browser dashboard ({error}).\n\nRun `batterylog.exe serve --open` from a terminal."
            ));
            std::process::exit(1);
        }
    }
}

/// Check WebView2 on Windows before entering Tauri, so a missing runtime
/// takes the browser fallback instead of showing Tauri's own dialog.
#[cfg(windows)]
fn webview2_available() -> Result<(), String> {
    // WebView2 APIs expect COM initialized on the calling thread. Keep
    // the main thread STA; Tao/Tauri's later OleInitialize/CoInitializeEx
    // calls return S_FALSE and are harmless.
    let _ = unsafe { windows::Win32::System::Ole::OleInitialize(None) };
    tauri::webview_version()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub fn run(config: Config) -> Result<(), String> {
    #[cfg(windows)]
    unsafe {
        // The Start menu shortcut points at the same console-subsystem
        // binary used for service administration.
        let _ = windows::Win32::System::Console::FreeConsole();
    }

    log_panel(&config, "panel starting");
    #[cfg(windows)]
    if let Err(error) = webview2_available() {
        fallback_and_exit(&config, &format!("WebView2 runtime unavailable: {error}"));
    }

    let setup_cfg = config.clone();
    let run_cfg = config.clone();
    let result = tauri::Builder::default()
        .manage(config)
        .invoke_handler(tauri::generate_handler![dashboard, live_sample])
        .setup(move |app| {
            // Window config has "create": false, so Tauri does not build
            // it before this closure. Build it here and handle errors
            // ourselves instead of letting a setup failure panic-abort.
            let window_config = app.config().app.windows.first().cloned();
            let outcome = window_config
                .ok_or_else(|| "missing window configuration".to_string())
                .and_then(|window_config| {
                    tauri::WebviewWindowBuilder::from_config(app.handle(), &window_config)
                        .map_err(|e| e.to_string())
                        .and_then(|builder| builder.build().map_err(|e| e.to_string()))
                });
            match outcome {
                Ok(window) => {
                    // Explicit show/focus guards against hidden startup state
                    // inherited from a background launcher.
                    let _ = window.show();
                    let _ = window.set_focus();
                    spawn_live_updates(app.handle().clone());
                    log_panel(&setup_cfg, "desktop window created");
                    Ok(())
                }
                Err(error) => {
                    fallback_and_exit(&setup_cfg, &format!("desktop window failed: {error}"))
                }
            }
        })
        .run(tauri::generate_context!());

    match result {
        Ok(()) => Ok(()),
        Err(error) => {
            log_panel(
                &run_cfg,
                &format!("Tauri runtime exited with error: {error}"),
            );
            match browser_fallback(&run_cfg) {
                Ok(()) => Ok(()),
                Err(fallback_error) => {
                    log_panel(
                        &run_cfg,
                        &format!("Browser fallback failed: {fallback_error}"),
                    );
                    Err(format!(
                        "{error}; browser fallback failed: {fallback_error}"
                    ))
                }
            }
        }
    }
}
