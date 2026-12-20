//! Tray companion app (`batterylog tray`, Windows only).
//!
//! A hidden window receives shell callbacks and owns both popup menus.
//! The icon is drawn directly as a high-contrast pixel badge with the
//! current wattage (and a small "W"), so it stays legible at 16 px on
//! light or dark taskbars. A small palette distinguishes charging
//! (warm ochre), discharging (deep pine), idle (slate teal) and an
//! unavailable rate (neutral grey, `--`).
//!
//! Left-click opens a native quick summary (percentage/status, precise
//! watts, time to 8% when available, View panel). Right-click keeps the
//! service controls (View panel, version, Start/Stop service, logs,
//! service state, Exit tray). Battery data is sampled directly with
//! `battery::sample_now()`; the tray never scans history logs. Refresh
//! is event-driven via power-setting notifications plus a 15 s timer,
//! and "View panel" calls `crate::open_panel(cfg)`; the tray owns no
//! HTTP listener. Exiting the tray never stops the service.

use crate::battery::sample_now;
use crate::config::Config;
use crate::record::BatteryRecord;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows::core::{w, BOOL, GUID, PCWSTR};
use windows::Win32::Foundation::{
    GetLastError, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, GdiFlush, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HGDIOBJ,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::{
    RegisterPowerSettingNotification, UnregisterPowerSettingNotification, HPOWERNOTIFY,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW, NOTIFY_ICON_DATA_FLAGS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, GetSystemMetrics,
    KillTimer, PostMessageW, PostQuitMessage, RegisterClassW, SetForegroundWindow, SetTimer,
    TrackPopupMenuEx, TranslateMessage, DEVICE_NOTIFY_WINDOW_HANDLE, HICON, HMENU, ICONINFO,
    MENU_ITEM_FLAGS, MF_DISABLED, MF_GRAYED, MF_SEPARATOR, MSG, PBT_APMPOWERSTATUSCHANGE,
    PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMECRITICAL, PBT_APMRESUMESUSPEND, PBT_POWERSETTINGCHANGE,
    SM_CXSMICON, SM_CYSMICON, TPM_RETURNCMD, TPM_RIGHTBUTTON, WINDOW_EX_STYLE, WINDOW_STYLE,
    WM_CLOSE, WM_LBUTTONUP, WM_NULL, WM_POWERBROADCAST, WM_RBUTTONUP, WM_TIMER, WNDCLASSW,
};

const TRAY_CALLBACK: u32 = 0x8001; // WM_APP + 1
const TRAY_ID: u32 = 1;
const TIMER_REFRESH: usize = 1;
const REFRESH_MS: u32 = 15_000;

const CMD_VIEW_PANEL: usize = 1001;
const CMD_VERSION: usize = 1002;
const CMD_START: usize = 1003;
const CMD_STOP: usize = 1004;
const CMD_LOGS: usize = 1005;
const CMD_STATUS: usize = 1006;
const CMD_EXIT: usize = 1007;
const CMD_INFO_BATTERY: usize = 1008;
const CMD_INFO_POWER: usize = 1009;
const CMD_INFO_ETA: usize = 1010;
const CMD_CHECK_UPDATES: usize = 1011;

// Power-setting GUIDs from powrprof.h; defined locally so the tray
// needs no extra Win32 feature for SystemServices.
const GUID_ACDC_POWER_SOURCE: GUID = GUID::from_u128(0x5d3e9a59_e9d5_4b00_a6bd_ff34ff516548);
const GUID_BATTERY_PERCENTAGE_REMAINING: GUID =
    GUID::from_u128(0xa7ad8041_b45a_4cae_87a3_eecbb468a9e1);

const TRAY_COMMAND: u32 = 0x8002;

struct TrayState {
    hwnd: HWND,
    current_icon: HICON,
    icon_key: IconKey,
    last_tooltip: String,
    power_notify: Vec<HPOWERNOTIFY>,
}

impl Drop for TrayState {
    fn drop(&mut self) {
        for handle in self.power_notify.drain(..) {
            let _ = unsafe { UnregisterPowerSettingNotification(handle) };
        }
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_REFRESH);
            let del = notify_data(self.hwnd, NOTIFY_ICON_DATA_FLAGS(0), self.current_icon, "");
            let _ = Shell_NotifyIconW(NIM_DELETE, &del);
            let _ = DestroyIcon(self.current_icon);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// Public entry (`main` dispatches here). Returns a process exit code.
pub fn run_tray(cfg: &Config) -> i32 {
    match run(cfg) {
        Ok(code) => code,
        Err(e) => {
            crate::log_error(cfg, &format!("tray failed: {e}"));
            1
        }
    }
}

fn run(cfg: &Config) -> Result<i32, String> {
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

    let latest = sample_now();
    let tip = tooltip_text(&latest, &service_line());
    let key = key_for(&latest);
    let icon = make_icon(&key).ok_or_else(|| "creating the tray icon failed".to_string())?;
    let hwnd = match create_tray_window() {
        Ok(hwnd) => hwnd,
        Err(e) => {
            let _ = unsafe { DestroyIcon(icon) };
            return Err(e);
        }
    };

    let add = notify_data(hwnd, NIF_MESSAGE | NIF_ICON | NIF_TIP, icon, &tip);
    let mut state = TrayState {
        hwnd,
        current_icon: icon,
        icon_key: key,
        last_tooltip: tip,
        power_notify: Vec::new(),
    };
    if !unsafe { Shell_NotifyIconW(NIM_ADD, &add) }.as_bool() {
        return Err("Shell_NotifyIconW(NIM_ADD) failed".to_string());
    }

    // Immediately refresh on AC plug/unplug and charge-percentage
    // notifications; the timer covers rate changes in between.
    let recipient = HANDLE(hwnd.0);
    for guid in [GUID_ACDC_POWER_SOURCE, GUID_BATTERY_PERCENTAGE_REMAINING] {
        if let Ok(handle) = unsafe {
            RegisterPowerSettingNotification(recipient, &guid, DEVICE_NOTIFY_WINDOW_HANDLE)
        } {
            state.power_notify.push(handle);
        }
    }

    if unsafe { SetTimer(Some(hwnd), TIMER_REFRESH, REFRESH_MS, None) } == 0 {
        return Err("Could not schedule tray refresh".into());
    }
    // All UI state stays on the message-pump thread. The window procedure
    // posts actions back here, never borrowing state during a modal popup.
    let mut msg = MSG::default();
    loop {
        match unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 {
            -1 => return Err(windows::core::Error::from_win32().to_string()),
            0 => break,
            _ => {}
        }
        if msg.message == TRAY_COMMAND && msg.hwnd == hwnd {
            match msg.wParam.0 {
                CMD_VIEW_PANEL => {
                    if let Err(e) = crate::open_panel(cfg) {
                        crate::log_error(cfg, &e);
                    }
                }
                CMD_LOGS => open_logs(&cfg.data_dir),
                CMD_CHECK_UPDATES => crate::update::check_in_background(),
                CMD_START => run_elevated("start"),
                CMD_STOP => run_elevated("stop"),
                CMD_EXIT => break,
                _ => refresh(&mut state),
            }
        } else {
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
    Ok(0)
}

fn create_tray_window() -> Result<HWND, String> {
    let class_w = wide_str("BatteryLogTray");
    let hmodule = unsafe { GetModuleHandleW(PCWSTR::null()) }.map_err(|e| e.to_string())?;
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
                // Single left click: fresh lightweight sample, then the
                // native quick summary. A double click's extra button
                // event is ignored; the first up already opened the menu.
                WM_LBUTTONUP => {
                    let latest = sample_now();
                    show_quick_summary(hwnd, &latest);
                    let _ = PostMessageW(Some(hwnd), TRAY_COMMAND, WPARAM(0), LPARAM(0));
                }
                WM_RBUTTONUP => show_tray_menu(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_REFRESH => {
            let _ = PostMessageW(Some(hwnd), TRAY_COMMAND, WPARAM(0), LPARAM(0));
            LRESULT(0)
        }
        WM_POWERBROADCAST => match wparam.0 as u32 {
            PBT_POWERSETTINGCHANGE
            | PBT_APMPOWERSTATUSCHANGE
            | PBT_APMRESUMEAUTOMATIC
            | PBT_APMRESUMESUSPEND
            | PBT_APMRESUMECRITICAL => {
                let _ = PostMessageW(Some(hwnd), TRAY_COMMAND, WPARAM(0), LPARAM(0));
                LRESULT(1)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        },
        WM_CLOSE => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Native left-click quick summary. Built from a direct battery sample;
/// all info rows are disabled, only "View panel" is actionable.
unsafe fn show_quick_summary(hwnd: HWND, latest: &BatteryRecord) {
    let Ok(menu) = CreatePopupMenu() else {
        return;
    };
    let mut lines = Vec::with_capacity(4);
    lines.push((CMD_INFO_BATTERY, battery_line(latest)));
    lines.push((CMD_INFO_POWER, power_line(latest)));
    if let Some(eta) = time_to_8_line(latest) {
        lines.push((CMD_INFO_ETA, eta));
    }
    for (id, line) in &lines {
        let line_w = wide_str(line);
        let _ = AppendMenuW(menu, MF_GRAYED | MF_DISABLED, *id, PCWSTR(line_w.as_ptr()));
    }
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(menu, MENU_ITEM_FLAGS(0), CMD_VIEW_PANEL, w!("View panel"));
    track_popup(hwnd, menu);
    let _ = DestroyMenu(menu);
}

/// Right-click service controls.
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
    let _ = AppendMenuW(
        menu,
        MENU_ITEM_FLAGS(0),
        CMD_START,
        w!("Start service (admin)"),
    );
    let _ = AppendMenuW(
        menu,
        MENU_ITEM_FLAGS(0),
        CMD_STOP,
        w!("Stop service (admin)"),
    );
    let _ = AppendMenuW(menu, MENU_ITEM_FLAGS(0), CMD_LOGS, w!("Open logs folder"));
    if let Some(label) = crate::update::busy_label() {
        let label_w = wide_str(label);
        let _ = AppendMenuW(
            menu,
            MF_GRAYED | MF_DISABLED,
            CMD_CHECK_UPDATES,
            PCWSTR(label_w.as_ptr()),
        );
    } else {
        let _ = AppendMenuW(
            menu,
            MENU_ITEM_FLAGS(0),
            CMD_CHECK_UPDATES,
            w!("Update BatteryLog"),
        );
    }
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
    track_popup(hwnd, menu);
    let _ = DestroyMenu(menu);
}

/// Show a popup at the cursor and forward the selected command, if any.
unsafe fn track_popup(hwnd: HWND, menu: HMENU) {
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
        if cmd.0 != 0 {
            let _ = PostMessageW(Some(hwnd), TRAY_COMMAND, WPARAM(cmd.0 as usize), LPARAM(0));
        }
    }
}

/// Sample the battery, update the icon only when its label/mood/size
/// changes, and update the tooltip only when its text changes. No
/// history files are read and no GDI objects are created on a no-op.
fn refresh(state: &mut TrayState) {
    let latest = sample_now();
    let tip = tooltip_text(&latest, &service_line());
    let key = key_for(&latest);
    let icon_changed = state.icon_key != key;
    let tip_changed = tip != state.last_tooltip;
    if !icon_changed && !tip_changed {
        return;
    }
    let new_icon = if icon_changed { make_icon(&key) } else { None };
    let mut flags = NOTIFY_ICON_DATA_FLAGS(0);
    if new_icon.is_some() {
        flags |= NIF_ICON;
    }
    if tip_changed {
        flags |= NIF_TIP;
    }
    if flags.0 == 0 {
        return;
    }
    let icon = new_icon.unwrap_or(state.current_icon);
    let nid = notify_data(state.hwnd, flags, icon, if tip_changed { &tip } else { "" });
    if unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) }.as_bool() {
        if let Some(new) = new_icon {
            let old = std::mem::replace(&mut state.current_icon, new);
            let _ = unsafe { DestroyIcon(old) };
            state.icon_key = key;
        }
        if tip_changed {
            state.last_tooltip = tip;
        }
    } else if let Some(new) = new_icon {
        let _ = unsafe { DestroyIcon(new) };
    }
}

// ---------------------------------------------------------------------
// Dynamic numeric icon (BGRA DIB -> HICON, no GDI text/font/DC)
// ---------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mood {
    Charging,
    Discharging,
    Idle,
    Unknown,
}

#[derive(Clone, PartialEq, Eq)]
struct IconKey {
    label: String,
    mood: Mood,
    size: i32,
}

struct Palette {
    bg: u32,
    edge: u32,
    fg: u32,
}

fn palette(mood: Mood) -> Palette {
    // AARRGGBB. Opaque tiles keep strong contrast against light and
    // dark taskbars; the 1 px edge keeps dark tiles distinct on dark
    // taskbars.
    match mood {
        Mood::Charging => Palette {
            bg: 0xFFC2_7A28, // muted warm ochre
            edge: 0xFF5C_3810,
            fg: 0xFF1E_1408,
        },
        Mood::Discharging => Palette {
            bg: 0xFF0F_3D38, // deep pine/teal
            edge: 0xFFDC_E9E3,
            fg: 0xFFFA_F6EA,
        },
        Mood::Idle => Palette {
            bg: 0xFF2E_4947, // slate teal
            edge: 0xFFD5_E2DE,
            fg: 0xFFF6_F3E9,
        },
        Mood::Unknown => Palette {
            bg: 0xFF4B_504D, // neutral grey
            edge: 0xFFD8_DBD6,
            fg: 0xFFF4_F1E8,
        },
    }
}

fn icon_size() -> i32 {
    let cx = unsafe { GetSystemMetrics(SM_CXSMICON) };
    let cy = unsafe { GetSystemMetrics(SM_CYSMICON) };
    cx.max(cy).clamp(16, 64)
}

fn key_for(latest: &BatteryRecord) -> IconKey {
    IconKey {
        label: icon_label(latest),
        mood: mood_of(latest),
        size: icon_size(),
    }
}

fn mood_of(latest: &BatteryRecord) -> Mood {
    let rate_up = latest.rate_mw.is_some_and(|r| r > 0);
    let rate_down = latest.rate_mw.is_some_and(|r| r < 0);
    if latest.charging == Some(true) || rate_up {
        Mood::Charging
    } else if latest.discharging == Some(true) || rate_down {
        Mood::Discharging
    } else if latest.percent_x10.is_some() || latest.ac_online.is_some() || latest.rate_mw.is_some()
    {
        Mood::Idle
    } else {
        Mood::Unknown
    }
}

fn icon_label(latest: &BatteryRecord) -> String {
    match latest.rate_mw {
        // Round to whole watts; keep at most 3 digits so it fits at 16 px.
        Some(mw) => ((mw.unsigned_abs() + 500) / 1000).min(999).to_string(),
        None => "--".to_string(),
    }
}

fn digit_glyph(ch: u8) -> Option<[u8; 5]> {
    // 3x5 pixel digits; bit 2 is the left column.
    Some(match ch {
        b'0' => [0b111, 0b101, 0b101, 0b101, 0b111],
        b'1' => [0b010, 0b110, 0b010, 0b010, 0b111],
        b'2' => [0b111, 0b001, 0b111, 0b100, 0b111],
        b'3' => [0b111, 0b001, 0b111, 0b001, 0b111],
        b'4' => [0b101, 0b101, 0b111, 0b001, 0b001],
        b'5' => [0b111, 0b100, 0b111, 0b001, 0b111],
        b'6' => [0b111, 0b100, 0b111, 0b101, 0b111],
        b'7' => [0b111, 0b001, 0b001, 0b010, 0b010],
        b'8' => [0b111, 0b101, 0b111, 0b101, 0b111],
        b'9' => [0b111, 0b101, 0b111, 0b001, 0b111],
        b'-' => [0b000, 0b000, 0b111, 0b000, 0b000],
        _ => return None,
    })
}

fn in_round_rect(x: i32, y: i32, w: i32, h: i32, r: i32) -> bool {
    if x < 0 || y < 0 || x >= w || y >= h {
        return false;
    }
    if r <= 0 {
        return true;
    }
    let fx = x as f64 + 0.5;
    let fy = y as f64 + 0.5;
    let wf = w as f64;
    let hf = h as f64;
    let rf = r as f64;
    let (cx, cy) = if fx < rf && fy < rf {
        (rf, rf)
    } else if fx > wf - rf && fy < rf {
        (wf - rf, rf)
    } else if fx < rf && fy > hf - rf {
        (rf, hf - rf)
    } else if fx > wf - rf && fy > hf - rf {
        (wf - rf, hf - rf)
    } else {
        return true;
    };
    let dx = fx - cx;
    let dy = fy - cy;
    dx * dx + dy * dy <= rf * rf + 1e-9
}

fn fill_rect(px: &mut [u32], size: i32, x: i32, y: i32, w: i32, h: i32, color: u32) {
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + w).min(size);
    let y1 = (y + h).min(size);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    for yy in y0..y1 {
        let row = (yy * size) as usize;
        for xx in x0..x1 {
            px[row + xx as usize] = color;
        }
    }
}

fn render_icon(key: &IconKey) -> Vec<u32> {
    let size = key.size.max(16);
    let w = size as usize;
    let mut px = vec![0u32; w * w];
    let pal = palette(key.mood);

    // Rounded tile with a 1 px edge ring. Radius 2 at 16 px leaves the
    // full inner 14x14 area for the digit block.
    let radius = ((size * 2 + 8) / 16).max(2);
    let inner_r = (radius - 1).max(0);
    for y in 0..size {
        for x in 0..size {
            if !in_round_rect(x, y, size, size, radius) {
                continue;
            }
            let inner = x >= 1
                && y >= 1
                && x < size - 1
                && y < size - 1
                && in_round_rect(x - 1, y - 1, size - 2, size - 2, inner_r);
            px[(y * size + x) as usize] = if inner { pal.bg } else { pal.edge };
        }
    }

    let label = key.label.as_bytes();
    let n = label.len() as i32;
    if n == 0 || n > 3 {
        return px;
    }
    let k = (size / 16).max(1);
    // Up to 2 characters use a 2x-scaled 3x5 font; 3 digits condense
    // horizontally so 3-digit wattages still fit at 16 px.
    let digit_sx = if n >= 3 { k } else { 2 * k };
    let digit_sy = 2 * k;
    let gap = digit_sx;
    let char_w = 3 * digit_sx;
    let digits_w = n * char_w + (n - 1) * gap;
    let digits_h = 5 * digit_sy;
    let w_sx = k;
    let w_sy = k;
    let w_w = 5 * w_sx;
    let w_h = 3 * w_sy;
    let block_h = digits_h + k + w_h;
    let top = (size - block_h) / 2;
    let left = (size - digits_w) / 2;

    for (i, &ch) in label.iter().enumerate() {
        if let Some(rows) = digit_glyph(ch) {
            let x0 = left + i as i32 * (char_w + gap);
            for (gy, &row) in rows.iter().enumerate() {
                for gx in 0..3 {
                    if row & (1 << (2 - gx)) != 0 {
                        fill_rect(
                            &mut px,
                            size,
                            x0 + gx * digit_sx,
                            top + gy as i32 * digit_sy,
                            digit_sx,
                            digit_sy,
                            pal.fg,
                        );
                    }
                }
            }
        }
    }

    // Small 5x3 "W" under the digits, so the number reads as watts.
    const W_GLYPH: [u8; 3] = [0b10001, 0b10101, 0b01010];
    let wx = (size - w_w) / 2;
    let wy = top + digits_h + k;
    for (gy, &row) in W_GLYPH.iter().enumerate() {
        for gx in 0..5 {
            if row & (1 << (4 - gx)) != 0 {
                fill_rect(
                    &mut px,
                    size,
                    wx + gx * w_sx,
                    wy + gy as i32 * w_sy,
                    w_sx,
                    w_sy,
                    pal.fg,
                );
            }
        }
    }
    px
}

fn make_icon(key: &IconKey) -> Option<HICON> {
    let size = key.size.max(16);
    let pixels = render_icon(key);
    let mut bmi = BITMAPINFO::default();
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: size,
        biHeight: -size, // top-down rows
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        biSizeImage: 0,
        biXPelsPerMeter: 0,
        biYPelsPerMeter: 0,
        biClrUsed: 0,
        biClrImportant: 0,
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let color_bm = match unsafe { CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) }
    {
        Ok(bm) if !bm.0.is_null() && !bits.is_null() => bm,
        Ok(bm) => {
            if !bm.0.is_null() {
                let _ = unsafe { DeleteObject(HGDIOBJ(bm.0)) };
            }
            return None;
        }
        Err(_) => return None,
    };
    unsafe {
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u32, pixels.len());
        let _ = GdiFlush();
    }

    // Monochrome AND mask, 1 = transparent. Rows are word-aligned and
    // bottom-up for a DDB created by CreateBitmap.
    let stride = (((size + 15) / 16) * 2) as usize;
    let mut mask_bits = vec![0u8; stride * size as usize];
    for y in 0..size {
        for x in 0..size {
            let idx = (y * size + x) as usize;
            if (pixels[idx] >> 24) == 0 {
                let row = (size - 1 - y) as usize;
                mask_bits[row * stride + (x as usize) / 8] |= 0x80 >> ((x as usize) % 8);
            }
        }
    }
    let mask_bm = unsafe {
        CreateBitmap(
            size,
            size,
            1,
            1,
            Some(mask_bits.as_ptr() as *const core::ffi::c_void),
        )
    };
    if mask_bm.0.is_null() {
        let _ = unsafe { DeleteObject(HGDIOBJ(color_bm.0)) };
        return None;
    }

    let info = ICONINFO {
        fIcon: BOOL(1),
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask_bm,
        hbmColor: color_bm,
    };
    let icon = unsafe { CreateIconIndirect(&info) };
    let _ = unsafe { DeleteObject(HGDIOBJ(color_bm.0)) };
    let _ = unsafe { DeleteObject(HGDIOBJ(mask_bm.0)) };
    icon.ok()
}

// ---------------------------------------------------------------------
// Formatting helpers
// ---------------------------------------------------------------------

fn format_watts(rate_mw: i32) -> String {
    format!("{:.2} W", rate_mw.unsigned_abs() as f64 / 1000.0)
}

fn percent_text(latest: &BatteryRecord) -> String {
    match latest.percent_x10 {
        Some(p) => format!("{}.{}%", p / 10, p % 10),
        None => "—".to_string(),
    }
}

fn status_word(latest: &BatteryRecord) -> &'static str {
    let charging = latest.charging == Some(true) || latest.rate_mw.is_some_and(|r| r > 0);
    let discharging = latest.discharging == Some(true) || latest.rate_mw.is_some_and(|r| r < 0);
    if charging {
        "charging"
    } else if discharging {
        "discharging"
    } else if latest.ac_online == Some(true) {
        "on AC power"
    } else if latest.percent_x10.is_none() {
        "no battery data"
    } else {
        "idle"
    }
}

fn battery_line(latest: &BatteryRecord) -> String {
    let status = status_word(latest);
    if latest.percent_x10.is_none() && status == "no battery data" {
        "Battery: no battery data".to_string()
    } else {
        format!("Battery: {} · {}", percent_text(latest), status)
    }
}

fn power_line(latest: &BatteryRecord) -> String {
    match latest.rate_mw {
        Some(rate) => format!("Power: {}", format_watts(rate)),
        None => "Power: rate unavailable".to_string(),
    }
}

/// Estimated hours from the current sample down to 8% of full-charge
/// capacity at the current discharge rate. This is the same formula the
/// dashboard uses, computed without reading history.
fn hours_to_8pct(latest: &BatteryRecord) -> Option<f64> {
    let rate = latest.rate_mw?;
    if rate >= 0 || latest.charging == Some(true) {
        return None;
    }
    Some(crate::analysis::energy_above_reserve(latest)? / rate.unsigned_abs() as f64)
}

fn format_hours(hours: f64) -> String {
    if hours <= 0.0 {
        return "now".to_string();
    }
    let total_min = (hours * 60.0).round() as u64;
    if total_min == 0 {
        return "<1 min".to_string();
    }
    if total_min < 60 {
        return format!("{total_min} min");
    }
    let total_h = total_min / 60;
    let mins = total_min % 60;
    if total_h < 24 {
        format!("{total_h} h {mins:02} min")
    } else {
        format!("{} d {} h", total_h / 24, total_h % 24)
    }
}

fn time_to_8_line(latest: &BatteryRecord) -> Option<String> {
    hours_to_8pct(latest).map(|hours| format!("Time to 8%: {}", format_hours(hours)))
}

fn tooltip_text(latest: &BatteryRecord, service: &str) -> String {
    let mut out = String::with_capacity(128);
    out.push_str("BatteryLog\n");
    out.push_str(&battery_line(latest));
    out.push('\n');
    out.push_str(&power_line(latest));
    if let Some(eta) = time_to_8_line(latest) {
        out.push('\n');
        out.push_str(&eta);
    }
    out.push('\n');
    out.push_str(service);
    out
}

// ---------------------------------------------------------------------
// Actions
// ---------------------------------------------------------------------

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
    let handle = unsafe { CreateMutexW(None, false, w!("BatteryLogTraySingleton")) }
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
