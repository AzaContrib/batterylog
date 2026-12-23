//! Optional loopback browser view. The Tauri window instead reads
//! dashboard snapshots directly via IPC, with no HTTP listener.
use crate::{analysis, config::Config};
use std::borrow::Cow;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

struct Response {
    status: u16,
    content_type: &'static str,
    body: Cow<'static, str>,
}

impl Response {
    fn ok(content_type: &'static str, body: impl Into<Cow<'static, str>>) -> Self {
        Self {
            status: 200,
            content_type,
            body: body.into(),
        }
    }

    fn error(status: u16, message: &'static str) -> Self {
        Self {
            status,
            content_type: "text/plain",
            body: message.into(),
        }
    }
}

fn handle(method: &str, target: &str, config: &Config) -> Response {
    if method != "GET" {
        return Response::error(405, "GET only");
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if path == "/api/live.json" {
        return match serde_json::to_string(&crate::battery::sample_now()) {
            Ok(json) => Response::ok("application/json", json),
            Err(_) => Response::error(500, "Unable to sample battery"),
        };
    }
    let days = query
        .split('&')
        .find_map(|param| param.strip_prefix("days="))
        .unwrap_or("30");
    let Ok(days) = days.parse::<u32>() else {
        return Response::error(400, "Invalid day range");
    };
    match path {
        "/" | "/index.html" => Response::ok("text/html", include_str!("../ui/index.html")),
        "/style.css" => Response::ok("text/css", include_str!("../ui/style.css")),
        "/chart.css" => Response::ok("text/css", include_str!("../ui/chart.css")),
        "/app.js" => Response::ok("text/javascript", include_str!("../ui/app.js")),
        "/chart.js" => Response::ok("text/javascript", include_str!("../ui/chart.js")),
        "/data.js" => Response::ok("text/javascript", include_str!("../ui/data.js")),
        "/healthz" => Response::ok("text/plain", "ok\n"),
        "/api/dashboard.json" | "/api/data.json" => {
            let result = if path == "/api/dashboard.json" {
                analysis::dashboard_json(config, days)
            } else {
                analysis::load_records(&config.data_dir, days).and_then(|records| {
                    Ok(serde_json::to_string(analysis::window(&records, days))?)
                })
            };
            match result {
                Ok(json) => Response::ok("application/json", json),
                Err(e) => {
                    eprintln!("batterylog: reading logs failed: {e}");
                    Response::error(500, "Unable to read battery history")
                }
            }
        }
        _ => Response::error(404, "Not found"),
    }
}

pub fn serve(config: Config, port: u16, open: bool) -> io::Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    let url = format!("http://{}/", listener.local_addr()?);
    println!(
        "batterylog: dashboard at {url} (data: {}, Ctrl-C to stop)",
        config.data_dir.display()
    );
    if open {
        open_browser(&url);
    }
    let config = Arc::new(config);
    for stream in listener.incoming() {
        let stream = stream?;
        let cfg = Arc::clone(&config);
        std::thread::spawn(move || handle_conn(stream, &cfg));
    }
    Ok(())
}

fn handle_conn(mut stream: TcpStream, config: &Config) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut reader = BufReader::new((&stream).take(16 * 1024));
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() {
        return;
    }
    // Drain headers (bounded) so the connection can close cleanly.
    let mut line = String::new();
    for _ in 0..64 {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Ok(_) if line.trim().is_empty() => break,
            Ok(_) => continue,
            Err(_) => break,
        }
    }
    let mut parts = request_line.split_whitespace();
    let resp = handle(
        parts.next().unwrap_or_default(),
        parts.next().unwrap_or_default(),
        config,
    );
    let reason = match resp.status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "Internal Server Error",
    };
    let _ = write!(stream,
        "HTTP/1.1 {} {}\r\nContent-Type: {}; charset=utf-8\r\nContent-Length: {}\r\n\
         Content-Security-Policy: default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n",
        resp.status, reason, resp.content_type, resp.body.len()
    );
    let _ = stream.write_all(resp.body.as_bytes());
    let _ = stream.flush();
}

fn open_browser(url: &str) {
    #[cfg(windows)]
    {
        // ShellExecuteW is the supported way to open the default
        // browser. (The legacy `rundll32 url.dll,FileProtocolHandler`
        // trick silently no-ops on current Windows versions; keep it
        // only as a fallback if ShellExecute itself fails.)
        if shell_execute_open(url) {
            return;
        }
        match std::process::Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", url])
            .spawn()
        {
            Ok(_) => return,
            Err(e) => crate::log_error_to_default(&format!(
                "open_browser: ShellExecute failed and rundll32 fallback failed: {e} (url: {url})"
            )),
        }
        return;
    }
    #[cfg(target_os = "macos")]
    let cmd = std::process::Command::new("open").arg(url).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let cmd = std::process::Command::new("xdg-open").arg(url).spawn();
    #[cfg(not(any(windows, unix)))]
    let cmd: io::Result<std::process::Child> = Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "no browser opener",
    ));
    #[cfg(not(windows))]
    match cmd {
        Ok(_) => {}
        Err(e) => {
            eprintln!("batterylog serve: could not open a browser ({e}); open {url} manually")
        }
    }
}

#[cfg(windows)]
fn shell_execute_open(url: &str) -> bool {
    let wide: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
    let result = unsafe {
        windows::Win32::UI::Shell::ShellExecuteW(
            None,
            windows::core::w!("open"),
            windows::core::PCWSTR(wide.as_ptr()),
            None,
            None,
            windows::Win32::UI::WindowsAndMessaging::SW_SHOW,
        )
    };
    // HINSTANCE > 32 means success.
    result.0 as usize > 32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::{BatteryRecord, CSV_HEADER};
    use std::sync::atomic::{AtomicU32, Ordering};

    static N: AtomicU32 = AtomicU32::new(0);

    fn fixture() -> Config {
        let dir = std::env::temp_dir().join(format!(
            "batterylog-web-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut cold = String::from(CSV_HEADER);
        BatteryRecord {
            ts_unix: 1_600_000_000, // ~60 days before the others
            percent_x10: Some(500),
            ..Default::default()
        }
        .write_csv(&mut cold);
        let mut hot = String::from(CSV_HEADER);
        for (ts, pct, ac, rate) in [
            // Raw Windows rate sign: negative = discharging.
            (1_700_000_000, 870, false, -7420),
            (1_700_000_060, 869, false, -7100),
            (1_700_006_400, 880, true, 15_000),
        ] {
            BatteryRecord {
                ts_unix: ts,
                percent_x10: Some(pct),
                ac_online: Some(ac),
                charging: Some(ac),
                discharging: Some(!ac),
                rate_mw: Some(rate),
                capacity_mwh: Some(60_000),
                full_charge_mwh: Some(70_000),
                ..Default::default()
            }
            .write_csv(&mut hot);
        }
        std::fs::write(dir.join("2020-09-13.csv"), cold).unwrap();
        std::fs::write(dir.join("2023-11-14.csv"), hot).unwrap();
        Config {
            data_dir: dir,
            ..Config::defaults()
        }
    }

    fn snapshot(cfg: &Config, days: u32) -> serde_json::Value {
        let response = handle("GET", &format!("/api/dashboard.json?days={days}"), cfg);
        assert_eq!(response.status, 200);
        serde_json::from_str(&response.body).unwrap()
    }

    #[test]
    fn chart_snapshot_keeps_full_domain_and_original_points() {
        let cfg = fixture();
        let range = snapshot(&cfg, 30);
        assert_eq!(range["latest"]["timestamp_utc"], "2023-11-15T00:00:00Z");
        assert_eq!(range["end"], 1_700_006_400);
        assert_eq!(range["start"], 1_700_006_400 - 30 * 86_400);
        assert_eq!(range["samples"], 3);
        assert_eq!(
            range["points"][0],
            serde_json::json!([1_700_000_000, 870, -7420, false])
        );
        assert_eq!(range["daily"][0]["date"], "2023-11-14");
        assert_eq!(range["daily"][0]["avg_discharge_mw"], 7260.0);
        let all = snapshot(&cfg, 0);
        assert_eq!(all["start"], 1_600_000_000);
        assert_eq!(all["samples"], 4);
        std::fs::remove_dir_all(cfg.data_dir).unwrap();
    }

    #[test]
    fn dashboard_shows_discharge_windows_and_eta() {
        let cfg = fixture();
        let range = snapshot(&cfg, 1);
        for estimate in range["estimates"].as_array().unwrap() {
            assert!(estimate["watts"].is_null() && estimate["hours"].is_null());
        }
        // A fresh discharging sample 100 s after the fixture's last
        // row: 50_000 - 8% * 70_000 = 44_400 mWh above target, at
        // 7_400 mW = exactly 6 h in every window.
        let mut rows = String::from(CSV_HEADER);
        BatteryRecord {
            ts_unix: 1_700_006_500,
            percent_x10: Some(714),
            ac_online: Some(false),
            charging: Some(false),
            discharging: Some(true),
            rate_mw: Some(-7_400),
            capacity_mwh: Some(50_000),
            full_charge_mwh: Some(70_000),
            seconds_remaining: Some(24_000),
        }
        .write_csv(&mut rows);
        std::fs::write(cfg.data_dir.join("2023-11-15.csv"), rows).unwrap();
        let range = snapshot(&cfg, 7);
        assert_eq!(
            range["estimates"],
            serde_json::json!([
                {"minutes":1,"watts":7.4,"hours":6.0},
                {"minutes":5,"watts":7.4,"hours":6.0},
                {"minutes":15,"watts":7.4,"hours":6.0}
            ])
        );
        std::fs::remove_dir_all(cfg.data_dir).unwrap();
    }

    #[test]
    fn json_api_and_errors() {
        let dir = fixture();
        let j = handle("GET", "/api/data.json?days=0", &dir);
        assert_eq!(j.status, 200);
        assert!(j.content_type.starts_with("application/json"));
        assert!(j.body.contains("\"percent_x10\":870"));
        assert!(j.body.contains("\"percent_x10\":500"));
        assert!(j.body.contains("\"seconds_remaining\":null"));
        assert_eq!(handle("GET", "/nope", &dir).status, 404);
        assert_eq!(handle("POST", "/", &dir).status, 405);
        assert_eq!(handle("GET", "/?days=banana", &dir).status, 400);
        assert_eq!(handle("GET", "/healthz", &dir).status, 200);
        std::fs::remove_dir_all(dir.data_dir).unwrap();
    }
}
