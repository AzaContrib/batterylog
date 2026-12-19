//! Local dashboard: a std-only HTTP/1.1 server bound to loopback,
//! serving server-rendered HTML/SVG (no JS framework, no CDN, works
//! offline and with JS disabled) plus a small JSON API.
//!
//! Deliberately *not* part of the always-on service: `serve` is an
//! on-demand foreground command. The SYSTEM service never opens a
//! listening socket; this process runs as the invoking user and
//! reads the same data directory.

use crate::analysis::{
    current_discharge, daily_summaries, load_records, overview, stride, window, DaySummary,
};
use crate::record::BatteryRecord;
use crate::timeutil::format_rfc3339_utc;
use std::fmt::Write as _;
use std::io::{self, BufRead, BufReader, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::time::Duration;

pub struct Response {
    pub status: u16,
    pub content_type: &'static str,
    pub body: String,
}

impl Response {
    fn text(status: u16, body: &str) -> Response {
        Response {
            status,
            content_type: "text/plain; charset=utf-8",
            body: body.to_string(),
        }
    }
}

const REASON: &[(u16, &str)] = &[
    (200, "OK"),
    (400, "Bad Request"),
    (404, "Not Found"),
    (405, "Method Not Allowed"),
    (500, "Internal Server Error"),
];

/// Pure routing core (unit-tested without sockets). Reloads the
/// data directory on every request so the page always shows the
/// latest minute's sample; a page load is a few MB of CSV at most.
pub fn handle(method: &str, target: &str, data_dir: &Path) -> Response {
    if method != "GET" {
        return Response::text(405, "method not allowed (GET only)\n");
    }
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p, q),
        None => (target, ""),
    };
    let params = parse_query(query);
    let days: Option<u32> = match params.iter().find(|(k, _)| k == "days") {
        Some((_, v)) => match v.parse::<u32>() {
            Ok(n) => Some(n),
            Err(_) => return Response::text(400, "invalid ?days= value\n"),
        },
        None => None,
    };

    match path {
        "/" | "/index.html" => {
            let days = days.unwrap_or(30);
            match load_records(data_dir) {
                Ok(all) => Response {
                    status: 200,
                    content_type: "text/html; charset=utf-8",
                    body: render_dashboard(&all, days, data_dir),
                },
                Err(e) => Response::text(500, &format!("reading logs failed: {e}\n")),
            }
        }
        "/api/data.json" => {
            let days = days.unwrap_or(30);
            match load_records(data_dir) {
                Ok(all) => Response {
                    status: 200,
                    content_type: "application/json; charset=utf-8",
                    body: render_json(&window(&all, days)),
                },
                Err(e) => {
                    Response::text(500, &format!("{{\"error\":{}}}", json_str(&e.to_string())))
                }
            }
        }
        "/healthz" => Response::text(200, "ok\n"),
        _ => Response::text(404, "not found\n"),
    }
}

fn parse_query(q: &str) -> Vec<(String, String)> {
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| match p.split_once('=') {
            Some((k, v)) => (k.to_string(), v.to_string()),
            None => (p.to_string(), String::new()),
        })
        .collect()
}

// ---------------------------------------------------------------------
// JSON API
// ---------------------------------------------------------------------

fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn render_json(records: &[BatteryRecord]) -> String {
    let mut out = String::with_capacity(records.len() * 96 + 64);
    out.push('[');
    for (i, r) in records.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let mut ts = String::with_capacity(20);
        format_rfc3339_utc(r.ts_unix, &mut ts);
        let _ = write!(
            out,
            "{{\"timestamp_utc\":{},\"percent_x10\":{},\"ac_online\":{},\"charging\":{},\"discharging\":{},\"rate_mw\":{},\"capacity_mwh\":{},\"full_charge_mwh\":{},\"seconds_remaining\":{}}}",
            json_str(&ts),
            opt_num(r.percent_x10),
            opt_bool(r.ac_online),
            opt_bool(r.charging),
            opt_bool(r.discharging),
            opt_num(r.rate_mw),
            opt_num(r.capacity_mwh),
            opt_num(r.full_charge_mwh),
            opt_num(r.seconds_remaining),
        );
    }
    out.push(']');
    out
}

fn opt_num<T: std::fmt::Display>(v: Option<T>) -> String {
    match v {
        Some(v) => v.to_string(),
        None => "null".to_string(),
    }
}

fn opt_bool(v: Option<bool>) -> &'static str {
    match v {
        Some(true) => "true",
        Some(false) => "false",
        None => "null",
    }
}

// ---------------------------------------------------------------------
// Dashboard HTML
// ---------------------------------------------------------------------

const CSS: &str = r#"
:root{--fg:#17202b;--muted:#68707c;--border:#d8dde5;--surface:#fff;--bg:#f4f6f9;--accent:#1c62c8;--ok:#2f9e44;--bad:#e03131;--warn:#e8890c}
@media (prefers-color-scheme:dark){:root{--fg:#e6ebf2;--muted:#93a0b1;--border:#333d4d;--surface:#141a23;--bg:#0c1016;--accent:#5ea0ff}}
*{box-sizing:border-box}body{margin:0;font-family:system-ui,-apple-system,"Segoe UI",Roboto,sans-serif;background:var(--bg);color:var(--fg)}
main{max-width:1060px;margin:0 auto;padding:20px 16px 48px}
header{display:flex;flex-wrap:wrap;align-items:baseline;gap:8px 20px}
h1{font-size:26px;margin:8px 0 0}h2{font-size:17px;margin:0 0 8px}
.muted{color:var(--muted);font-size:13px}
nav{display:flex;flex-wrap:wrap;gap:6px;margin:14px 0 4px}
nav a{color:var(--fg);text-decoration:none;border:1px solid var(--border);background:var(--surface);border-radius:999px;padding:5px 13px;font-size:14px}
nav a.active{background:var(--accent);border-color:var(--accent);color:#fff}
.cards{display:grid;grid-template-columns:repeat(auto-fit,minmax(165px,1fr));gap:10px;margin:14px 0}
.card{background:var(--surface);border:1px solid var(--border);border-radius:12px;padding:12px 14px}
.card .v{font-size:24px;font-weight:650;margin-top:2px}.card .l{color:var(--muted);font-size:12px;text-transform:uppercase;letter-spacing:.04em}
section{background:var(--surface);border:1px solid var(--border);border-radius:12px;padding:16px;margin:12px 0}
svg.chart{width:100%;height:auto;display:block}
svg .grid{stroke:var(--border);stroke-width:1}svg .axis{fill:var(--muted);font-size:11px;font-family:inherit}
svg .lbl{fill:var(--muted);font-size:11px}
.tablewrap{overflow-x:auto}table{border-collapse:collapse;width:100%;font-size:14px;white-space:nowrap}
th,td{padding:7px 10px;border-bottom:1px solid var(--border);text-align:right}th:first-child,td:first-child{text-align:left}
th{color:var(--muted);font-weight:600;font-size:12px;text-transform:uppercase;letter-spacing:.03em}
footer{color:var(--muted);font-size:12.5px;margin-top:18px;line-height:1.5}
"#;

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn fmt_pct_x10(v: Option<u16>) -> String {
    match v {
        Some(x) => format!("{:.1}%", x as f64 / 10.0),
        None => "—".to_string(),
    }
}

fn fmt_share(v: Option<f64>) -> String {
    match v {
        Some(x) => format!("{:.0}%", x * 100.0),
        None => "—".to_string(),
    }
}

fn fmt_wh(mwh: Option<u32>) -> String {
    match mwh {
        Some(x) => format!("{:.1} Wh", x as f64 / 1000.0),
        None => "—".to_string(),
    }
}

fn fmt_delta_wh(delta: Option<i64>) -> String {
    match delta {
        Some(d) => format!("{:+.1} Wh", d as f64 / 1000.0),
        None => "—".to_string(),
    }
}

fn fmt_w(mw: f64) -> String {
    format!("{:.1} W", mw / 1000.0)
}

fn fmt_hours(hours: Option<f64>) -> String {
    match hours {
        None => "—".to_string(),
        Some(h) if h <= 0.0 => "now".to_string(),
        Some(h) => {
            let total_min = (h * 60.0).round() as u64;
            if total_min < 60 {
                format!("{total_min} min")
            } else if total_min < 60 * 24 {
                format!("{} h {:02} min", total_min / 60, total_min % 60)
            } else {
                format!("{} d {} h", total_min / (60 * 24), (total_min % (60 * 24)) / 60)
            }
        }
    }
}

fn status_text(r: &BatteryRecord) -> &'static str {
    match (r.charging, r.discharging, r.ac_online) {
        (Some(true), _, _) => "Charging",
        (_, Some(true), _) => "Discharging",
        (_, _, Some(true)) => "On AC power",
        (_, _, Some(false)) => "On battery",
        _ => "Unknown",
    }
}

fn render_dashboard(all: &[BatteryRecord], days: u32, data_dir: &Path) -> String {
    let records = window(all, days);
    // Chart x-domain is always the full selected range, anchored at
    // the latest sample: with less data than the range (fresh
    // install, service was off), the unrecorded left portion stays
    // blank instead of the axis shrinking to the first sample.
    // days=0 (All) spans first..last sample, as there is no range.
    let domain: (i64, i64) = if days == 0 {
        match (records.first(), records.last()) {
            (Some(f), Some(l)) => (f.ts_unix, l.ts_unix),
            _ => (0, 0),
        }
    } else {
        let anchor = all.last().map(|r| r.ts_unix).unwrap_or(0);
        (anchor - (days as i64) * 86_400, anchor)
    };
    let ov = overview(&records);
    let daily = daily_summaries(&records);
    let mut page = String::with_capacity(64 * 1024);
    page.push_str("<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">");
    page.push_str("<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">");
    page.push_str("<title>BatteryLog dashboard</title><style>");
    page.push_str(CSS);
    page.push_str("</style></head><body><main>");
    page.push_str("<header><div><h1>BatteryLog</h1>");
    match all.last() {
        Some(r) => {
            let mut ts = String::new();
            format_rfc3339_utc(r.ts_unix, &mut ts);
            let _ = write!(
                page,
                "<div class=\"muted\">Battery history · latest sample {ts} (UTC) · {}</div>",
                esc(&data_dir.display().to_string())
            );
        }
        None => page.push_str("<div class=\"muted\">No battery records found yet.</div>"),
    }
    page.push_str("</div></header>");

    // Range selector.
    page.push_str("<nav aria-label=\"Range\">");
    for (value, label) in [(1u32, "1 day"), (7, "7 days"), (30, "30 days"), (90, "90 days"), (365, "1 year"), (0, "All")] {
        let active = if value == days { " class=\"active\" aria-current=\"true\"" } else { "" };
        let _ = write!(page, "<a href=\"/?days={value}\"{active}>{label}</a>");
    }
    page.push_str("</nav>");

    // Stat cards.
    let latest = all.last();
    page.push_str("<div class=\"cards\">");
    card(&mut page, "Latest charge", &fmt_pct_x10(latest.and_then(|r| r.percent_x10)), latest.map(status_text).unwrap_or("—"));
    card(&mut page, "Samples in range", &format!("{}", ov.samples), &format!("over {} UTC days", ov.days));
    card(&mut page, "On AC power", &fmt_share(ov.ac_share), "share of samples");
    card(&mut page, "Full-charge capacity", &fmt_wh(ov.full_last_mwh), &format!("{} vs range start", fmt_delta_wh(ov.full_delta_mwh())));
    page.push_str("</div>");

    // Current discharge: trailing 1/5/15-minute averages and time to 8%.
    let discharge = current_discharge(all, &[60, 300, 900]);
    page.push_str("<section><h2>Current discharge</h2><div class=\"tablewrap\"><table>");
    page.push_str("<thead><tr><th>Window</th><th>Avg discharge rate</th><th>Time to 8%</th></tr></thead><tbody>");
    for est in &discharge {
        let label = match est.window_secs {
            60 => "Last 1 min",
            300 => "Last 5 min",
            900 => "Last 15 min",
            _ => "",
        };
        let rate = est
            .avg_discharge_mw
            .map(fmt_w)
            .unwrap_or_else(|| "—".to_string());
        let _ = write!(
            page,
            "<tr><td>{}</td><td>{}</td><td>{}</td></tr>",
            label,
            rate,
            fmt_hours(est.hours_to_8pct)
        );
    }
    page.push_str("</tbody></table></div>");
    page.push_str("<div class=\"muted\">Average of discharging samples in each trailing window ending at the latest sample. Time to 8% = energy currently above 8% of full-charge capacity ÷ that avg rate; shows — when on AC / charging or when the battery reports no rate or capacity.</div></section>");

    // Charts.
    page.push_str("<section><h2>Battery level</h2>");
    page.push_str(&percent_chart(&records, domain));
    page.push_str("<div class=\"muted\">Shaded bands = on AC power. Hover a point for its exact sample.</div></section>");

    page.push_str("<section><h2>Charge / discharge rate</h2>");
    page.push_str(&rate_chart(&records, domain));
    page.push_str("<div class=\"muted\">Above zero: discharging. Below zero: charging. W = watts into/out of the battery.</div></section>");

    let health: Vec<&DaySummary> = daily.iter().filter(|d| d.full_charge_mwh.is_some()).collect();
    if health.len() >= 2 {
        page.push_str("<section><h2>Full-charge capacity trend</h2>");
        page.push_str(&capacity_chart(&health));
        page.push_str("<div class=\"muted\">Wear indicator: a falling trend over months means lost capacity. Designed (new-battery) capacity is not recorded, so no health % is shown.</div></section>");
    }

    // Daily table: most recent 31 days of the selected range.
    page.push_str("<section><h2>Daily summary (UTC)</h2>");
    if daily.is_empty() {
        page.push_str("<p class=\"muted\">No records in this range. Start the service with <code>batterylog install</code> / <code>batterylog run</code> and history will appear here.</p>");
    } else {
        let shown = daily.len().min(31);
        if daily.len() > shown {
            let _ = write!(page, "<p class=\"muted\">Showing the most recent {shown} of {} days in this range.</p>", daily.len());
        }
        page.push_str("<div class=\"tablewrap\"><table><thead><tr>");
        for h in ["Day (UTC)", "Samples", "Charge %", "Δ capacity", "Avg discharge", "Avg charge", "On AC", "Charging", "Discharging"] {
            let _ = write!(page, "<th>{h}</th>");
        }
        page.push_str("</tr></thead><tbody>");
        for d in daily.iter().rev().take(31) {
            let pct_range = match (d.min_pct, d.max_pct) {
                (Some(lo), Some(hi)) => format!("{:.0}–{:.0}%", lo as f64 / 10.0, hi as f64 / 10.0),
                _ => "—".to_string(),
            };
            let delta = match d.capacity_delta_mwh {
                Some(v) => fmt_delta_wh(Some(v)),
                None => "—".to_string(),
            };
            let avg_d = d.avg_discharge_mw.map(fmt_w).unwrap_or_else(|| "—".to_string());
            let avg_c = d.avg_charge_mw.map(fmt_w).unwrap_or_else(|| "—".to_string());
            let _ = write!(
                page,
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                d.date, d.samples, pct_range, delta, avg_d, avg_c,
                fmt_share(d.ac_share), fmt_share(d.charging_share), fmt_share(d.discharging_share)
            );
        }
        page.push_str("</tbody></table></div>");
    }
    page.push_str("</section>");

    page.push_str("<footer>Timestamps are stored in UTC; days roll over at 00:00 UTC regardless of OS timezone. \
                   This page is served on 127.0.0.1 by <code>batterylog serve</code> — close it and nothing keeps listening. \
                   Raw data: <code>GET /api/data.json?days=30</code>.</footer>");
    page.push_str("</main></body></html>");
    page
}

fn card(page: &mut String, label: &str, value: &str, sub: &str) {
    let _ = write!(
        page,
        "<div class=\"card\"><div class=\"l\">{}</div><div class=\"v\">{}</div><div class=\"muted\">{}</div></div>",
        esc(label), esc(value), esc(sub)
    );
}

// ---------------------------------------------------------------------
// SVG charts (server-rendered; no JS needed to view)
// ---------------------------------------------------------------------

const W: f64 = 960.0;
const L: f64 = 54.0;
const R: f64 = 14.0;
const T: f64 = 14.0;
const B: f64 = 26.0;

fn x_labels(svg: &mut String, t0: i64, t1: i64, h: f64) {
    let mid = t0 + (t1 - t0) / 2;
    for (ts, anchor, x) in [
        (t0, "start", L),
        (mid, "middle", W / 2.0),
        (t1, "end", W - R),
    ] {
        let d = crate::timeutil::date_from_unix(ts);
        let mut hm = String::new();
        format_rfc3339_utc(ts, &mut hm);
        let _ = write!(
            svg,
            "<text class=\"lbl\" text-anchor=\"{anchor}\" x=\"{x:.0}\" y=\"{:.0}\">{} {}</text>",
            h - 6.0,
            d,
            &hm[11..16]
        );
    }
}

fn placeholder(msg: &str) -> String {
    format!(
        "<svg class=\"chart\" viewBox=\"0 0 {W:.0} 120\" role=\"img\"><text class=\"axis\" x=\"{:.0}\" y=\"60\" text-anchor=\"middle\">{}</text></svg>",
        W / 2.0,
        esc(msg)
    )
}

fn percent_chart(records: &[BatteryRecord], domain: (i64, i64)) -> String {
    let with_pct: Vec<&BatteryRecord> = records.iter().filter(|r| r.percent_x10.is_some()).collect();
    if with_pct.is_empty() {
        return placeholder("No charge-percent samples in this range.");
    }
    let h = 300.0;
    let pw = W - L - R;
    let ph = h - T - B;
    let (t0, t1) = domain;
    let x = |ts: i64| {
        if t1 > t0 {
            L + (ts - t0) as f64 / (t1 - t0) as f64 * pw
        } else {
            L + pw / 2.0
        }
    };
    let y = |pct_x10: u16| T + (1.0 - pct_x10 as f64 / 1000.0) * ph;

    let mut svg = String::with_capacity(48 * 1024);
    let _ = write!(svg, "<svg class=\"chart\" viewBox=\"0 0 {W:.0} {h:.0}\" role=\"img\" aria-label=\"Battery level over time\">");

    // On-AC bands (merged runs; skipped if implausibly many).
    let mut bands: Vec<(i64, i64)> = Vec::new();
    let mut i = 0;
    while i < records.len() {
        if records[i].ac_online == Some(true) {
            let start = records[i].ts_unix;
            let mut end = start;
            while i < records.len() && records[i].ac_online == Some(true) {
                end = records[i].ts_unix;
                i += 1;
            }
            bands.push((start, end));
        } else {
            i += 1;
        }
    }
    if bands.len() <= 400 {
        for (a, b) in &bands {
            let _ = write!(svg, "<rect x=\"{:.1}\" y=\"{T:.0}\" width=\"{:.1}\" height=\"{ph:.0}\" fill=\"var(--ok)\" opacity=\"0.10\"/>", x(*a), (x(*b) - x(*a)).max(1.0));
        }
    }

    for pct in [0u16, 250, 500, 750, 1000] {
        let yy = y(pct);
        let _ = write!(svg, "<line class=\"grid\" x1=\"{L:.0}\" x2=\"{:.0}\" y1=\"{yy:.1}\" y2=\"{yy:.1}\"/><text class=\"axis\" x=\"{:.0}\" y=\"{:.1}\" text-anchor=\"end\">{:.0}%</text>", W - R, L - 6.0, yy + 4.0, pct as f64 / 10.0);
    }

    let sampled = stride(records, 1400);
    let pts: Vec<&BatteryRecord> = sampled.iter().filter(|r| r.percent_x10.is_some()).collect();
    let mut points = String::new();
    for r in &pts {
        let _ = write!(points, "{:.1},{:.1} ", x(r.ts_unix), y(r.percent_x10.unwrap()));
    }
    let _ = write!(svg, "<polyline points=\"{points}\" fill=\"none\" stroke=\"var(--accent)\" stroke-width=\"2\" stroke-linejoin=\"round\"/>");
    for r in &pts {
        let mut ts = String::new();
        format_rfc3339_utc(r.ts_unix, &mut ts);
        let _ = write!(svg, "<circle cx=\"{:.1}\" cy=\"{:.1}\" r=\"2\" fill=\"var(--accent)\"><title>{} · {}</title></circle>", x(r.ts_unix), y(r.percent_x10.unwrap()), ts, fmt_pct_x10(r.percent_x10));
    }
    x_labels(&mut svg, t0, t1, h);
    svg.push_str("</svg>");
    svg
}

fn rate_chart(records: &[BatteryRecord], domain: (i64, i64)) -> String {
    let with_rate: Vec<&BatteryRecord> = records.iter().filter(|r| r.rate_mw.is_some()).collect();
    if with_rate.is_empty() {
        return placeholder("No charge-rate samples in this range.");
    }
    let h = 260.0;
    let pw = W - L - R;
    let ph = h - T - B;
    let (t0, t1) = domain;
    // Stored Rate is raw Windows sign (positive = charging, negative
    // = discharging). Display it negated so discharging plots above
    // zero (red) and charging below zero (green), as the caption says.
    let display = |r: &BatteryRecord| -(r.rate_mw.unwrap() as f64);
    let max_abs = with_rate.iter().map(|r| r.rate_mw.unwrap().unsigned_abs()).max().unwrap_or(0);
    let y_domain = ((max_abs as f64 / 5000.0).ceil() * 5000.0).max(5000.0);
    let x = |ts: i64| {
        if t1 > t0 {
            L + (ts - t0) as f64 / (t1 - t0) as f64 * pw
        } else {
            L + pw / 2.0
        }
    };
    let y = |mw: f64| T + (1.0 - (mw + y_domain) / (2.0 * y_domain)) * ph;
    let mut svg = String::with_capacity(48 * 1024);
    let _ = write!(svg, "<svg class=\"chart\" viewBox=\"0 0 {W:.0} {h:.0}\" role=\"img\" aria-label=\"Charge and discharge rate\">");
    for v in [-y_domain, 0.0, y_domain] {
        let yy = y(v);
        let label = if v == 0.0 { "0".to_string() } else { format!("{:+.0} W", v / 1000.0) };
        let _ = write!(svg, "<line class=\"grid\" x1=\"{L:.0}\" x2=\"{:.0}\" y1=\"{yy:.1}\" y2=\"{yy:.1}\"/><text class=\"axis\" x=\"{:.0}\" y=\"{:.1}\" text-anchor=\"end\">{label}</text>", W - R, L - 6.0, yy + 4.0);
    }

    let sampled = stride(records, 1400);
    let pts: Vec<&BatteryRecord> = sampled.iter().filter(|r| r.rate_mw.is_some()).collect();
    // One stroke per contiguous sign run (display: + = discharging).
    let mut i = 0;
    while i < pts.len() {
        let discharge = display(pts[i]) >= 0.0;
        let mut path = String::new();
        let start_x = x(pts[i].ts_unix);
        let _ = write!(path, "M{:.1} {:.1} ", start_x, y(display(pts[i])));
        let mut last = pts[i];
        i += 1;
        while i < pts.len() && (display(pts[i]) >= 0.0) == discharge {
            last = pts[i];
            let _ = write!(path, "L{:.1} {:.1} ", x(last.ts_unix), y(display(last)));
            i += 1;
        }
        let color = if discharge { "var(--bad)" } else { "var(--ok)" };
        if path.matches('L').count() == 0 {
            // Single-point run: a lone M...L-less path draws nothing.
            let _ = write!(svg, "<circle cx=\"{:.1}\" cy=\"{:.1}\" r=\"2\" fill=\"{color}\"/>", x(last.ts_unix), y(display(last)));
        } else {
            let _ = write!(svg, "<path d=\"{path}\" fill=\"none\" stroke=\"{color}\" stroke-width=\"2\" stroke-linejoin=\"round\"/>");
        }
    }
    x_labels(&mut svg, t0, t1, h);
    svg.push_str("</svg>");
    svg
}

fn capacity_chart(days: &[&DaySummary]) -> String {
    let pts: Vec<(usize, u32)> = days
        .iter()
        .enumerate()
        .filter_map(|(i, d)| d.full_charge_mwh.map(|v| (i, v)))
        .collect();
    if pts.len() < 2 {
        return placeholder("Not enough full-charge capacity data yet.");
    }
    let h = 180.0;
    let pw = W - L - R;
    let ph = h - T - B;
    let lo = pts.iter().map(|p| p.1).min().unwrap() as f64;
    let hi = pts.iter().map(|p| p.1).max().unwrap() as f64;
    let pad = ((hi - lo) * 0.15).max(200.0);
    let (dlo, dhi) = (lo - pad, hi + pad);
    let n = days.len().max(1);
    let x = |i: usize| L + i as f64 / (n - 1).max(1) as f64 * pw;
    let y = |v: u32| T + (1.0 - (v as f64 - dlo) / (dhi - dlo)) * ph;

    let mut svg = String::with_capacity(8192);
    let _ = write!(svg, "<svg class=\"chart\" viewBox=\"0 0 {W:.0} {h:.0}\" role=\"img\" aria-label=\"Full-charge capacity trend\">");
    for frac in [0.0, 0.5, 1.0] {
        let v = dlo + frac * (dhi - dlo);
        let yy = T + (1.0 - frac) * ph;
        let _ = write!(svg, "<line class=\"grid\" x1=\"{L:.0}\" x2=\"{:.0}\" y1=\"{yy:.1}\" y2=\"{yy:.1}\"/><text class=\"axis\" x=\"{:.0}\" y=\"{:.1}\" text-anchor=\"end\">{:.1} Wh</text>", W - R, L - 6.0, yy + 4.0, v / 1000.0);
    }
    let mut points = String::new();
    for (i, v) in &pts {
        let _ = write!(points, "{:.1},{:.1} ", x(*i), y(*v));
    }
    let _ = write!(svg, "<polyline points=\"{points}\" fill=\"none\" stroke=\"var(--accent)\" stroke-width=\"2\"/>");
    for (i, v) in &pts {
        let _ = write!(svg, "<circle cx=\"{:.1}\" cy=\"{:.1}\" r=\"2.5\" fill=\"var(--accent)\"><title>{} · {}</title></circle>", x(*i), y(*v), days[*i].date, fmt_wh(Some(*v)));
    }
    let _ = write!(svg, "<text class=\"lbl\" x=\"{L:.0}\" y=\"{:.0}\">{}</text>", h - 6.0, days.first().unwrap().date);
    let _ = write!(svg, "<text class=\"lbl\" text-anchor=\"end\" x=\"{:.0}\" y=\"{:.0}\">{}</text>", W - R, h - 6.0, days.last().unwrap().date);
    svg.push_str("</svg>");
    svg
}

// ---------------------------------------------------------------------
// HTTP server (foreground only; loopback bind is hardcoded)
// ---------------------------------------------------------------------

pub fn serve(data_dir: &Path, port: u16, open: bool) -> io::Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    let addr = listener.local_addr()?;
    let url = format!("http://{addr}/");
    println!("batterylog: dashboard at {url}  (data: {}, Ctrl-C to stop)", data_dir.display());
    let _ = io::stdout().flush();
    if open {
        open_browser(&url);
    }
    for stream in listener.incoming() {
        match stream {
            Ok(s) => {
                let dir = data_dir.to_path_buf();
                std::thread::spawn(move || handle_conn(s, &dir));
            }
            Err(e) => eprintln!("batterylog serve: accept failed: {e}"),
        }
    }
    Ok(())
}

fn handle_conn(mut stream: TcpStream, data_dir: &Path) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let Ok(mut reader) = stream.try_clone().map(BufReader::new) else {
        return;
    };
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
    let (method, target) = match (parts.next(), parts.next()) {
        (Some(m), Some(t)) => (m.to_string(), t.to_string()),
        _ => (String::new(), String::new()),
    };
    let resp = handle(&method, &target, data_dir);
    let reason = REASON.iter().find(|(c, _)| *c == resp.status).map(|r| r.1).unwrap_or("?");
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        resp.status,
        reason,
        resp.content_type,
        resp.body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(resp.body.as_bytes());
    let _ = stream.flush();
}

pub fn open_browser(url: &str) {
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
    let cmd: io::Result<std::process::Child> = Err(io::Error::new(io::ErrorKind::Unsupported, "no browser opener"));
    #[cfg(not(windows))]
    match cmd {
        Ok(_) => {}
        Err(e) => eprintln!("batterylog serve: could not open a browser ({e}); open {url} manually"),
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
    use crate::record::CSV_HEADER;
    use std::sync::atomic::{AtomicU32, Ordering};

    static N: AtomicU32 = AtomicU32::new(0);

    fn fixture() -> std::path::PathBuf {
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
        dir
    }

    #[test]
    fn dashboard_renders_charts_and_respects_range() {
        let dir = fixture();
        let resp = handle("GET", "/", &dir);
        assert_eq!(resp.status, 200);
        assert!(resp.content_type.starts_with("text/html"));
        // Latest sample is 87.0%... (last row 88.0% on AC)
        assert!(resp.body.contains("88.0%"), "latest charge card");
        assert!(resp.body.contains("Battery level"));
        assert!(resp.body.contains("<svg"));
        // Default 30d window anchored at the latest sample drops the
        // ~60-day-old record from the samples card.
        assert!(!resp.body.contains(">4<"), "old record excluded: {}", resp.body.len());
        let all = handle("GET", "/?days=0", &dir);
        assert!(all.body.contains("2020-09-13"), "days=0 includes oldest day in table");
        // Full-range x-axis: latest sample 2023-11-15 minus 30 days
        // is 2023-10-16, which must appear as the axis start even
        // though no sample exists there (blank left portion).
        assert!(resp.body.contains("2023-10-16"), "30d axis starts a full 30 days back");
        assert!(resp.body.contains("2023-11-15"), "30d axis ends at latest sample");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn fmt_hours_formats() {
        assert_eq!(fmt_hours(None), "—");
        assert_eq!(fmt_hours(Some(0.0)), "now");
        assert_eq!(fmt_hours(Some(-0.1)), "now");
        assert_eq!(fmt_hours(Some(0.25)), "15 min");
        assert_eq!(fmt_hours(Some(6.0)), "6 h 00 min");
        assert_eq!(fmt_hours(Some(1.51)), "1 h 31 min");
        assert_eq!(fmt_hours(Some(30.0)), "1 d 6 h");
    }

    #[test]
    fn dashboard_shows_discharge_windows_and_eta() {
        let dir = fixture();
        // Fixture's latest sample is on AC 6400 s after the previous
        // one, so no discharging sample falls in any window: all —.
        let resp = handle("GET", "/", &dir);
        assert!(resp.body.contains("Current discharge"));
        assert!(resp.body.contains("<td>Last 1 min</td><td>—</td><td>—</td>"));
        assert!(resp.body.contains("<td>Last 5 min</td><td>—</td><td>—</td>"));
        assert!(resp.body.contains("<td>Last 15 min</td><td>—</td><td>—</td>"));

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
        std::fs::write(dir.join("2023-11-15.csv"), rows).unwrap();
        let resp = handle("GET", "/?days=7", &dir);
        for label in ["Last 1 min", "Last 5 min", "Last 15 min"] {
            let row = format!("<tr><td>{label}</td><td>7.4 W</td><td>6 h 00 min</td></tr>");
            assert!(resp.body.contains(&row), "missing row: {row}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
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
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
