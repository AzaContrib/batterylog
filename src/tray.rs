//! Tray companion app (`batterylog tray`, Windows only).
//!
//! Hand-rolled Win32 tray: a hidden window owned by the main
//! thread, `Shell_NotifyIconW` for the icon, and a `CreatePopupMenu`
//! context menu. This deliberately avoids the `tray-icon` crate:
//! its window procedure drops every click/menu event when
//! `Shell_NotifyIconGetRect` fails (observed on real Windows 11,
//! where clicks and right-clicks both did nothing), and it expects
//! the host to run a winit-style message loop. Owning the window
//! ourselves removes both failure modes: we pump messages on this
//! thread, and no event path consults the icon's screen rectangle.
//!
//! Menu: View panel · BatteryLog v{version} (grayed) · Start/Stop
//! service (elevated) · Open logs folder · service state (grayed) ·
//! Exit tray. Left-click opens the dashboard (served in-process by
//! a thread running `web::serve`); exiting the tray never stops
//! the service.

use crate::config::Config;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, OnceLock};
use std::time::Duration;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{GetLastError, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIF_ICON, NIF_MESSAGE, NIF_TIP,
    NOTIFYICONDATAW, NOTIFY_ICON_DATA_FLAGS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, MsgWaitForMultipleObjectsEx,
    PeekMessageW, PostMessageW, PostQuitMessage, RegisterClassW, SetForegroundWindow,
    TrackPopupMenuEx, TranslateMessage, HICON, IMAGE_FLAGS, MENU_ITEM_FLAGS, MF_DISABLED,
    MF_GRAYED, MF_SEPARATOR, MSG, MSG_WAIT_FOR_MULTIPLE_OBJECTS_EX_FLAGS, PM_REMOVE, QS_ALLINPUT,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE, WM_DESTROY,
    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_NULL, WM_QUIT, WM_RBUTTONUP, WNDCLASSW,
};

const TRAY_CALLBACK: u32 = 0x8001; // WM_APP + 1
const TRAY_ID: u32 = 1;

const CMD_VIEW_PANEL: usize = 1001;
const CMD_VERSION: usize = 1002;
const CMD_START: usize = 1003;
const CMD_STOP: usize = 1004;
const CMD_LOGS: usize = 1005;
const CMD_STATUS: usize = 1006;
const CMD_EXIT: usize = 1007;

enum TrayAction {
    Menu(usize),
    OpenDashboard,
}

static ACTION_TX: OnceLock<mpsc::Sender<TrayAction>> = OnceLock::new();

fn send_action(action: TrayAction) {
    if let Some(tx) = ACTION_TX.get() {
        let _ = tx.send(action);
    }
}

#[derive(Clone, Copy, Default)]
struct Latest {
    percent_x10: Option<u16>,
    ac_online: Option<bool>,
    charging: Option<bool>,
    discharging: Option<bool>,
}

/// Public entry (`main` dispatches here). Returns a process exit code.
pub fn run_tray(cfg: &Config, port: u16) -> i32 {
    match run(cfg, port) {
        Ok(code) => code,
        Err(e) => {
            crate::log_error(cfg, &format!("tray failed: {e}"));
            1
        }
    }
}

fn run(cfg: &Config, port: u16) -> Result<i32, String> {
    // One tray per session; a second launch just tells the user so.
    let _mutex: HANDLE = match claim_single_instance() {
        Ok(h) => h,
        Err(ClaimError::AlreadyRunning) => {
            eprintln!("batterylog tray is already running (look by the clock).");
            return Ok(0);
        }
        Err(ClaimError::Failed(e)) => return Err(e),
    };

    // Launched from a shortcut, a console-subsystem exe gets a
    // console window. Detach: the tray needs no terminal, and any
    // later errors go to errors.log instead.
    unsafe {
        let _ = windows::Win32::System::Console::FreeConsole();
    }

    let (tx, rx) = mpsc::channel::<TrayAction>();
    let _ = ACTION_TX.set(tx);

    let icons = load_icons()?;
    let initial = latest_summary(&cfg.data_dir);
    let hwnd = create_tray_window()?;
    let add = notify_data(
        hwnd,
        NIF_MESSAGE | NIF_ICON | NIF_TIP,
        icon_for(&icons, initial.percent_x10),
        &tooltip_text(&initial),
    );
    if !unsafe { Shell_NotifyIconW(NIM_ADD, &add) }.as_bool() {
        return Err("Shell_NotifyIconW(NIM_ADD) failed".to_string());
    }

    let server_started = AtomicBool::new(false);
    let mut shown_pct = initial.percent_x10;
    // Debounce: a double-click generates down/up/dblclk events.
    let mut last_open: Option<std::time::Instant> = None;
    let mut request_open = || {
        if last_open.map_or(true, |t| t.elapsed() >= Duration::from_millis(1200)) {
            open_dashboard(cfg, port, &server_started);
            last_open = Some(std::time::Instant::now());
        }
    };
    let mut last_refresh = std::time::Instant::now();
    'main: loop {
        // Pump this thread's Win32 messages: our window procedure
        // (tray callbacks via WM_APP+1, popup menu display) runs
        // only from here. MsgWait wakes immediately on new messages;
        // the 1s slice bounds idle waiting between refreshes.
        if pump_messages(1000) {
            break; // WM_QUIT
        }
        let mut acted = false;
        loop {
            match rx.try_recv() {
                Ok(TrayAction::OpenDashboard) => {
                    request_open();
                    acted = true;
                }
                Ok(TrayAction::Menu(id)) => {
                    acted = true;
                    match id {
                        CMD_VIEW_PANEL => request_open(),
                        CMD_LOGS => open_logs(&cfg.data_dir),
                        CMD_START => run_elevated("start"),
                        CMD_STOP => run_elevated("stop"),
                        CMD_EXIT => {
                            let _ = unsafe {
                                PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0))
                            };
                        }
                        _ => {}
                    }
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => break 'main,
            }
        }
        if acted || last_refresh.elapsed() >= Duration::from_secs(60) {
            refresh(hwnd, &icons, &cfg.data_dir, &mut shown_pct);
            last_refresh = std::time::Instant::now();
        }
    }

    let del = notify_data(hwnd, NOTIFY_ICON_DATA_FLAGS(0), icons.grey, "");
    let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &del) };
    Ok(0)
}

// ---------------------------------------------------------------------
// Tray window + icon
// ---------------------------------------------------------------------

struct Icons {
    green: HICON,
    amber: HICON,
    red: HICON,
    grey: HICON,
}

fn icon_for(icons: &Icons, pct: Option<u16>) -> HICON {
    match pct {
        Some(p) if p < 100 => icons.red,
        Some(p) if p < 200 => icons.amber,
        Some(_) => icons.green,
        None => icons.grey,
    }
}

fn load_icons() -> Result<Icons, String> {
    Ok(Icons {
        green: icon_from_ico(include_bytes!("../assets/icon-green.ico"))?,
        amber: icon_from_ico(include_bytes!("../assets/icon-amber.ico"))?,
        red: icon_from_ico(include_bytes!("../assets/icon-red.ico"))?,
        grey: icon_from_ico(include_bytes!("../assets/icon-grey.ico"))?,
    })
}

/// Extract the 32x32 PNG entry from .ico bytes and create an HICON.
fn icon_from_ico(bytes: &[u8]) -> Result<HICON, String> {
    let le16 = |o: usize| u16::from_le_bytes([bytes[o], bytes[o + 1]]);
    let le32 = |o: usize| u32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
    if bytes.len() < 6 {
        return Err("ico too small".to_string());
    }
    let count = le16(2) as usize;
    let mut chosen: Option<(u32, usize, usize)> = None;
    for i in 0..count {
        let e = 6 + i * 16;
        if e + 16 > bytes.len() {
            break;
        }
        let width = if bytes[e] == 0 { 256 } else { bytes[e] as u32 };
        let len = le32(e + 8) as usize;
        let off = le32(e + 12) as usize;
        if width == 32 {
            chosen = Some((width, off, len));
            break;
        }
        if chosen.map_or(true, |(w, _, _)| width > w) {
            chosen = Some((width, off, len));
        }
    }
    let (_, off, len) = chosen.ok_or_else(|| "no icon entry".to_string())?;
    let slice = bytes
        .get(off..off + len)
        .ok_or_else(|| "icon entry out of range".to_string())?;
    unsafe { CreateIconFromResourceEx(slice, true, 0x0003_0000, 32, 32, IMAGE_FLAGS(0)) }
        .map_err(|e| e.to_string())
}

fn create_tray_window() -> Result<HWND, String> {
    let class_w = wide_str("BatteryLogTray");
    let hmodule =
        unsafe { GetModuleHandleW(PCWSTR::null()) }.map_err(|e| e.to_string())?;
    let hinstance = HINSTANCE(hmodule.0);
    let wc = WNDCLASSW {
        lpfnWndProc: Some(tray_wndproc),
        lpszClassName: PCWSTR(class_w.as_ptr()),
        hInstance: hinstance,
        ..Default::default()
    };
    unsafe {
        RegisterClassW(&wc);
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class_w.as_ptr()),
            w!("BatteryLog"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinstance),
            None,
        )
    }
    .map_err(|e| e.to_string())
}

fn notify_data(
    hwnd: HWND,
    flags: NOTIFY_ICON_DATA_FLAGS,
    icon: HICON,
    tip: &str,
) -> NOTIFYICONDATAW {
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ID;
    nid.uFlags = flags;
    nid.uCallbackMessage = TRAY_CALLBACK;
    nid.hIcon = icon;
    for (slot, ch) in nid.szTip.iter_mut().zip(tip.encode_utf16().take(127)) {
        *slot = ch;
    }
    nid
}

unsafe extern "system" fn tray_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        TRAY_CALLBACK => {
            match lparam.0 as u32 {
                WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                    send_action(TrayAction::OpenDashboard);
                }
                WM_RBUTTONUP => show_tray_menu(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Build and show the right-click menu at the cursor. Runs on the
/// window-owning thread (inside message dispatch), like all classic
/// tray menus. The chosen command id is forwarded to the action
/// channel for handling by the main loop.
unsafe fn show_tray_menu(hwnd: HWND) {
    let Ok(menu) = CreatePopupMenu() else {
        return;
    };
    let version = format!("BatteryLog v{}", env!("CARGO_PKG_VERSION"));
    let status = service_line();
    let version_w = wide_str(&version);
    let status_w = wide_str(&status);
    let _ = AppendMenuW(menu, MENU_ITEM_FLAGS(0), CMD_VIEW_PANEL, w!("View panel"));
    let _ = AppendMenuW(
        menu,
        MF_GRAYED | MF_DISABLED,
        CMD_VERSION,
        PCWSTR(version_w.as_ptr()),
    );
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(menu, MENU_ITEM_FLAGS(0), CMD_START, w!("Start service (admin)"));
    let _ = AppendMenuW(menu, MENU_ITEM_FLAGS(0), CMD_STOP, w!("Stop service (admin)"));
    let _ = AppendMenuW(menu, MENU_ITEM_FLAGS(0), CMD_LOGS, w!("Open logs folder"));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(
        menu,
        MF_GRAYED | MF_DISABLED,
        CMD_STATUS,
        PCWSTR(status_w.as_ptr()),
    );
    let _ = AppendMenuW(
        menu,
        MENU_ITEM_FLAGS(0),
        CMD_EXIT,
        w!("Exit tray (service keeps running)"),
    );

    let mut pt = POINT::default();
    if GetCursorPos(&mut pt).is_ok() {
        // Required so the menu dismisses correctly when clicking away.
        let _ = SetForegroundWindow(hwnd);
        // With TPM_RETURNCMD the BOOL return value carries the
        // selected item id (0 = cancelled / dismissed).
        let cmd = TrackPopupMenuEx(
            menu,
            (TPM_RETURNCMD | TPM_RIGHTBUTTON).0,
            pt.x,
            pt.y,
            hwnd,
            None,
        );
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        if cmd.as_bool() && cmd.0 != 0 {
            send_action(TrayAction::Menu(cmd.0 as usize));
        }
    }
    let _ = DestroyMenu(menu);
}

/// Wait up to `timeout_ms` for thread messages, then dispatch all
/// pending ones. Returns true on WM_QUIT.
fn pump_messages(timeout_ms: u32) -> bool {
    unsafe {
        let _ = MsgWaitForMultipleObjectsEx(
            None,
            timeout_ms,
            QS_ALLINPUT,
            MSG_WAIT_FOR_MULTIPLE_OBJECTS_EX_FLAGS(0),
        );
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            if msg.message == WM_QUIT {
                return true;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        false
    }
}

fn refresh(hwnd: HWND, icons: &Icons, dir: &Path, shown_pct: &mut Option<u16>) {
    let latest = latest_summary(dir);
    let nid = notify_data(
        hwnd,
        NIF_ICON | NIF_TIP,
        icon_for(icons, latest.percent_x10),
        &tooltip_text(&latest),
    );
    let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) };
    *shown_pct = latest.percent_x10;
}

// ---------------------------------------------------------------------
// Actions
// ---------------------------------------------------------------------

/// Start the in-process dashboard server once, then open the browser.
fn open_dashboard(cfg: &Config, port: u16, server_started: &AtomicBool) {
    if !server_started.swap(true, Ordering::SeqCst) {
        let dir = cfg.data_dir.clone();
        std::thread::spawn(move || {
            let _ = crate::web::serve(&dir, port, false);
        });
        std::thread::sleep(Duration::from_millis(200)); // let it bind
    }
    crate::web::open_browser(&format!("http://127.0.0.1:{port}/"));
}

fn open_logs(dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    let _ = std::process::Command::new("explorer.exe").arg(dir).spawn();
}

/// `ShellExecuteW` with the `runas` verb -> UAC prompt. Fire-and-forget;
/// the next status refresh shows the result.
fn run_elevated(arg: &str) {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            crate::log_error_to_default(&format!("tray: current_exe failed: {e}"));
            return;
        }
    };
    let file_w = wide(exe.as_os_str());
    let param_w = wide(OsStr::new(arg));
    let result = unsafe {
        windows::Win32::UI::Shell::ShellExecuteW(
            None,
            w!("runas"),
            PCWSTR(file_w.as_ptr()),
            PCWSTR(param_w.as_ptr()),
            None,
            windows::Win32::UI::WindowsAndMessaging::SW_SHOW,
        )
    };
    // HINSTANCE > 32 means success.
    if result.0 as usize <= 32 {
        crate::log_error_to_default(&format!(
            "tray: launching `{arg}` failed (ShellExecute={})",
            result.0 as isize
        ));
    }
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn wide_str(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

enum ClaimError {
    AlreadyRunning,
    Failed(String),
}

fn claim_single_instance() -> Result<HANDLE, ClaimError> {
    let handle = unsafe {
        CreateMutexW(None, false, w!("BatteryLogTraySingleton"))
    }
    .map_err(|e| ClaimError::Failed(e.to_string()))?;
    if unsafe { GetLastError() }.0 == 183 {
        // ERROR_ALREADY_EXISTS: another tray owns the mutex. Closing
        // our handle is unnecessary -- exit follows immediately.
        return Err(ClaimError::AlreadyRunning);
    }
    Ok(handle)
}

fn service_line() -> String {
    use windows_service::service::ServiceState;
    match crate::service::state() {
        Ok(ServiceState::Running) => "Service: Running".to_string(),
        Ok(ServiceState::Stopped) => "Service: Stopped".to_string(),
        Ok(other) => format!("Service: {other:?}"),
        Err(_) => "Service: not installed".to_string(),
    }
}

/// Read the newest log file's last parseable row (one small file,
/// never the whole history).
fn latest_summary(dir: &Path) -> Latest {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Latest::default();
    };
    let mut paths: Vec<_> = rd
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            let n = p.file_name().unwrap_or_default().to_string_lossy();
            n.ends_with(".csv") || n.ends_with(".csv.zst")
        })
        .collect();
    paths.sort();
    for path in paths.iter().rev() {
        let mut bytes = Vec::new();
        if crate::logfile::cat(path, &mut bytes).is_err() {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        for line in text.lines().rev() {
            if let Some(r) = crate::record::BatteryRecord::parse_csv_line(line) {
                return Latest {
                    percent_x10: r.percent_x10,
                    ac_online: r.ac_online,
                    charging: r.charging,
                    discharging: r.discharging,
                };
            }
        }
    }
    Latest::default()
}

fn status_word(l: &Latest) -> &'static str {
    match (l.charging, l.discharging, l.ac_online) {
        (Some(true), _, _) => "charging",
        (_, Some(true), _) => "discharging",
        (_, _, Some(true)) => "on AC power",
        _ => "unknown",
    }
}

fn tooltip_text(l: &Latest) -> String {
    let charge = match l.percent_x10 {
        Some(p) => format!("{:.1}% {}", p as f64 / 10.0, status_word(l)),
        None => "no battery data yet".to_string(),
    };
    format!("BatteryLog\n{charge}\n{}", service_line())
}
