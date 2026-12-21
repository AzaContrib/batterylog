//! batterylog -- minimal-energy battery history logger.
//!
//! Sampling loop: sample -> append one CSV line -> park on a
//! condvar for the configured interval. No polling, no per-sample
//! fsync (configurable), no allocations in the steady state, one
//! live file handle. See `logfile.rs` and the README for details.

mod analysis;
#[cfg(any(all(windows, feature = "desktop"), test))]
mod badge;
mod battery;
mod config;
mod logfile;
#[cfg(feature = "desktop")]
mod panel;
#[cfg(any(all(windows, feature = "desktop"), test))]
mod powerscale;
mod record;
mod timeutil;
#[cfg(any(all(windows, feature = "desktop"), test))]
mod update;
mod web;

#[cfg(windows)]
mod service;
#[cfg(all(windows, feature = "desktop"))]
mod tray;

use config::Config;
use logfile::DailyLog;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

const VERSION: &str = env!("CARGO_PKG_VERSION");

const HELP: &str = "\
batterylog - battery history logger (UTC timestamps, 1 sample/minute by default)

Usage:
  batterylog run [--config PATH] [--interval-secs N] [--data-dir PATH]
      Run in the foreground (Ctrl-C to stop). On Windows this needs no
      installation; the service (below) is the unattended option.
  batterylog install     Register the BatteryLog Windows service (admin).
  batterylog uninstall   Remove the service (logs are kept).
  batterylog start|stop|status
  batterylog tray [--config PATH] [--data-dir PATH]
      Windows tray wattage: click for a summary, right-click for controls.
      Exiting the tray never stops the service.
  batterylog panel [--config PATH] [--data-dir PATH]
      Open the desktop dashboard. No local web server required.
  batterylog serve [--config PATH] [--data-dir PATH] [--port 8787] [--open]
      Dashboard in your browser at http://127.0.0.1:8787/ (loopback only,
      runs only while this command runs; Ctrl-C to stop).
  batterylog cat <file.csv[.zst]> [...]
      Print a hot or sealed log to stdout (decompresses .zst).
  batterylog version

Config is key=value (see batterylog.toml / `install` sample):
  interval_secs (60), data_dir, zstd_level (3), sync_on_write (false)
Search: --config, $BATTERYLOG_CONFIG, <exe-dir>\\batterylog.toml,
%ProgramData%\\BatteryLog\\batterylog.toml, then defaults.
Timestamps are always UTC; days roll over at 00:00 UTC regardless of
the OS timezone.
";

// ---------------------------------------------------------------------
// Stop signal: parks the worker between samples.
// ---------------------------------------------------------------------

pub enum WaitOutcome {
    /// Interval elapsed; sample again.
    Timeout,
    /// Woken early (e.g. power/resume event); sample again now.
    Woken,
    /// Stop requested; exit the loop.
    Stopped,
}

pub struct StopSignal {
    stopped: Mutex<bool>,
    condvar: Condvar,
}

impl StopSignal {
    pub fn new() -> StopSignal {
        StopSignal {
            stopped: Mutex::new(false),
            condvar: Condvar::new(),
        }
    }

    pub fn stop(&self) {
        *self.stopped.lock().unwrap() = true;
        self.condvar.notify_all();
    }

    pub fn wake(&self) {
        self.condvar.notify_all();
    }

    pub fn is_stopped(&self) -> bool {
        *self.stopped.lock().unwrap()
    }

    /// Park for `dur` (zero CPU while parked). Returns as soon as
    /// stop/wake is signalled instead of after the full duration.
    pub fn wait_timeout(&self, dur: Duration) -> WaitOutcome {
        let mut stopped = self.stopped.lock().unwrap();
        if *stopped {
            return WaitOutcome::Stopped;
        }
        let (guard, result) = self.condvar.wait_timeout(stopped, dur).unwrap();
        stopped = guard;
        if *stopped {
            WaitOutcome::Stopped
        } else if result.timed_out() {
            WaitOutcome::Timeout
        } else {
            WaitOutcome::Woken
        }
    }
}

// ---------------------------------------------------------------------
// Worker loop (shared by foreground `run` and the Windows service)
// ---------------------------------------------------------------------

pub fn run_loop(cfg: &Config, stop: &StopSignal) {
    let mut log = DailyLog::new(cfg.data_dir.clone(), cfg.zstd_level, cfg.sync_on_write);
    // Seal any days left hot by a crash / long suspend before starting.
    let today = battery::sample_now().date();
    if let Err(e) = log.seal_stale(today) {
        log_error(cfg, &format!("sealing stale days failed: {e}"));
    }
    let interval = Duration::from_secs(cfg.interval_secs);
    loop {
        let rec = battery::sample_now();
        if let Err(e) = log.append(&rec) {
            log_error(cfg, &format!("append failed: {e}"));
        }
        match stop.wait_timeout(interval) {
            WaitOutcome::Stopped => break,
            WaitOutcome::Timeout | WaitOutcome::Woken => continue,
        }
    }
    let _ = log.sync();
}

/// Errors go to stderr (visible in foreground; discarded for a
/// service) and to `<data_dir>/errors.log` -- written only on
/// failure, so the steady state pays nothing for diagnostics.
pub fn log_error(cfg: &Config, msg: &str) {
    eprintln!("batterylog: {msg}");
    append_error_line(&cfg.data_dir, msg);
}

pub fn log_error_to_default(msg: &str) {
    append_error_line(&config::default_data_dir(), msg);
}

fn append_error_line(dir: &std::path::Path, msg: &str) {
    let _ = std::fs::create_dir_all(dir);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("errors.log"))
    {
        let mut line = String::with_capacity(96);
        timeutil::format_rfc3339_utc(battery::now_unix(), &mut line);
        line.push(' ');
        line.push_str(msg);
        line.push('\n');
        let _ = f.write_all(line.as_bytes());
    }
}

// ---------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------

fn main() {
    std::process::exit(real_main());
}

fn real_main() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();

    #[cfg(windows)]
    if args.first().map(|s| s.as_str()) == Some("__service") {
        return match service::entry() {
            Ok(()) => 0,
            Err(e) => {
                log_error_to_default(&format!("service dispatcher failed: {e:?}"));
                1
            }
        };
    }

    let cmd = args.first().map(|s| s.as_str()).unwrap_or("help");
    match cmd {
        "run" => cmd_run(&args[1..]),
        "cat" => cmd_cat(&args[1..]),
        "serve" => cmd_serve(&args[1..]),
        #[cfg(all(windows, feature = "desktop"))]
        "tray" => cmd_desktop("tray", &args[1..]),
        #[cfg(feature = "desktop")]
        "panel" => cmd_desktop("panel", &args[1..]),
        "version" | "--version" | "-V" => {
            println!("batterylog {VERSION}");
            0
        }
        "install" => service_cmd("install"),
        "uninstall" => service_cmd("uninstall"),
        "start" => service_cmd("start"),
        "stop" => service_cmd("stop"),
        "status" => service_cmd("status"),
        "help" | "--help" | "-h" => {
            print!("{HELP}");
            0
        }
        other => {
            eprintln!("batterylog: unknown command `{other}`\n\n{HELP}");
            2
        }
    }
}

#[cfg(windows)]
fn service_cmd(name: &str) -> i32 {
    let result = match name {
        "install" => service::install(),
        "uninstall" => service::uninstall(),
        "start" => service::start(),
        "stop" => service::stop(),
        _ => service::status(),
    };
    match result {
        Ok(msg) => {
            println!("batterylog: {msg}");
            0
        }
        Err(e) => err2(&e),
    }
}

#[cfg(not(windows))]
fn service_cmd(name: &str) -> i32 {
    err2(&format!(
        "`{name}` requires Windows (this build can only `run` in the foreground)"
    ))
}

#[derive(Default)]
struct CliOpts {
    config: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    interval_secs: Option<u64>,
    port: u16,
    open: bool,
}

fn parse_cli(args: &[String]) -> Result<CliOpts, String> {
    let mut opts = CliOpts {
        port: 8787,
        ..Default::default()
    };
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        let take = |i: &mut usize| -> Result<String, String> {
            *i += 1;
            args.get(*i)
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match flag {
            "--config" => opts.config = Some(PathBuf::from(take(&mut i)?)),
            "--data-dir" => opts.data_dir = Some(PathBuf::from(take(&mut i)?)),
            "--interval-secs" => {
                let v = take(&mut i)?;
                match v.parse::<u64>() {
                    Ok(n) if (1..=86_400).contains(&n) => opts.interval_secs = Some(n),
                    _ => return Err("--interval-secs must be in 1..=86400".to_string()),
                }
            }
            "--port" => {
                let v = take(&mut i)?;
                opts.port = v
                    .parse::<u16>()
                    .map_err(|_| format!("--port must be in 0..=65535, got `{v}`"))?;
            }
            "--open" => opts.open = true,
            other => return Err(format!("unknown option `{other}` (see --help)")),
        }
        i += 1;
    }
    Ok(opts)
}

fn load_cfg(opts: &CliOpts) -> Result<Config, String> {
    let mut cfg = Config::load(opts.config.clone())?;
    if let Some(n) = opts.interval_secs {
        cfg.interval_secs = n;
    }
    if let Some(d) = &opts.data_dir {
        cfg.data_dir = if d.is_absolute() {
            d.clone()
        } else {
            std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(d)
        };
    }
    Ok(cfg)
}

fn cmd_run(args: &[String]) -> i32 {
    let opts = match parse_cli(args) {
        Ok(o) => o,
        Err(e) => return err2(&e),
    };
    let cfg = match load_cfg(&opts) {
        Ok(c) => c,
        Err(e) => return err2(&e),
    };

    eprintln!(
        "batterylog: logging to {} every {}s (UTC timestamps; Ctrl-C to stop)",
        cfg.data_dir.display(),
        cfg.interval_secs
    );
    #[cfg(not(windows))]
    eprintln!(
        "batterylog: note: battery fields are empty on this OS -- only the Windows build can read the battery. \
         This run still exercises the writer/rollover path."
    );
    run_loop(&cfg, &StopSignal::new());
    0
}

fn cmd_serve(args: &[String]) -> i32 {
    let opts = match parse_cli(args) {
        Ok(o) => o,
        Err(e) => return err2(&e),
    };
    let cfg = match load_cfg(&opts) {
        Ok(c) => c,
        Err(e) => return err2(&e),
    };
    match web::serve(cfg, opts.port, opts.open) {
        Ok(()) => 0,
        Err(e) => err2(&format!("serve failed (port {} in use?): {e}", opts.port)),
    }
}

#[cfg(feature = "desktop")]
fn cmd_desktop(cmd: &str, args: &[String]) -> i32 {
    let result = parse_cli(args)
        .and_then(|opts| load_cfg(&opts))
        .and_then(|cfg| match cmd {
            #[cfg(windows)]
            "tray" => Ok(tray::run_tray(&cfg)),
            _ => panel::run(cfg).map(|_| 0),
        });
    match result {
        Ok(code) => code,
        Err(error) => {
            #[cfg(windows)]
            {
                use windows::Win32::UI::WindowsAndMessaging::{
                    MessageBoxW, MB_ICONERROR, MB_SETFOREGROUND, MB_TOPMOST,
                };
                let message = windows::core::HSTRING::from(&error);
                unsafe {
                    let _ = MessageBoxW(
                        None,
                        &message,
                        windows::core::w!("BatteryLog"),
                        MB_ICONERROR | MB_SETFOREGROUND | MB_TOPMOST,
                    );
                }
            }
            err2(&error)
        }
    }
}

// A separate process keeps the WebView and its event loop out of the
// tray and service. Closing the window releases its resources completely.
#[cfg(all(windows, feature = "desktop"))]
fn open_panel() -> Result<(), String> {
    // Launch through the Windows shell, just like Explorer opens the
    // Start-menu "BatteryLog Dashboard" shortcut. A direct Command::spawn
    // from the background tray process can inherit hidden/console startup
    // state that leaves the Tauri window invisible.
    use std::os::windows::ffi::OsStrExt;
    use windows::core::{w, PCWSTR};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = exe
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let exe_w: Vec<u16> = exe
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let dir_w: Vec<u16> = dir
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(exe_w.as_ptr()),
            w!("panel"),
            PCWSTR(dir_w.as_ptr()),
            SW_SHOWNORMAL,
        )
    };
    if result.0 as usize > 32 {
        Ok(())
    } else {
        Err(format!(
            "Opening panel failed (ShellExecuteW code {})",
            result.0 as isize
        ))
    }
}

fn cmd_cat(args: &[String]) -> i32 {
    if args.is_empty() {
        return err2("cat needs at least one file (e.g. cat 2026-12-01.csv.zst)");
    }
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::new(stdout.lock());
    for arg in args {
        if let Err(e) = logfile::cat(&PathBuf::from(arg), &mut out) {
            eprintln!("batterylog: cat {arg}: {e}");
            return 1;
        }
    }
    match out.flush() {
        Ok(()) => 0,
        Err(e) => err2(&e.to_string()),
    }
}

fn err2(msg: &str) -> i32 {
    eprintln!("batterylog: {msg}");
    2
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Instant;

    #[test]
    fn wait_times_out_after_interval() {
        let s = StopSignal::new();
        let t = Instant::now();
        assert!(matches!(
            s.wait_timeout(Duration::from_millis(30)),
            WaitOutcome::Timeout
        ));
        assert!(t.elapsed() >= Duration::from_millis(30));
    }

    #[test]
    fn stop_and_wake_interrupt_the_wait() {
        let s = Arc::new(StopSignal::new());
        let s2 = Arc::clone(&s);
        let h = std::thread::spawn(move || s2.wait_timeout(Duration::from_secs(30)));
        std::thread::sleep(Duration::from_millis(20));
        s.stop();
        assert!(matches!(h.join().unwrap(), WaitOutcome::Stopped));

        let s = Arc::new(StopSignal::new());
        let s2 = Arc::clone(&s);
        let h = std::thread::spawn(move || s2.wait_timeout(Duration::from_secs(30)));
        std::thread::sleep(Duration::from_millis(20));
        s.wake();
        assert!(matches!(h.join().unwrap(), WaitOutcome::Woken));
    }
}
