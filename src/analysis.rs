//! Reading history back: load every hot/sealed day in the data
//! directory, and the summaries the dashboard renders.

use crate::record::BatteryRecord;
use crate::timeutil::Date;
use std::io;
use std::path::Path;

/// Load all records from `<dir>/*.csv` and `<dir>/*.csv.zst`,
/// sorted by timestamp. Header/torn/malformed lines are skipped;
/// a missing directory yields an empty history (fresh install).
pub fn load_records(dir: &Path) -> io::Result<Vec<BatteryRecord>> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut paths: Vec<std::path::PathBuf> = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if name.ends_with(".csv") || name.ends_with(".csv.zst") {
            paths.push(path);
        }
    }
    paths.sort();
    let mut records = Vec::new();
    for path in &paths {
        let mut bytes = Vec::new();
        // An unreadable day (e.g. being sealed right now) is skipped,
        // not fatal to the whole history.
        if crate::logfile::cat(path, &mut bytes).is_err() {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        for line in text.lines() {
            if let Some(rec) = BatteryRecord::parse_csv_line(line) {
                records.push(rec);
            }
        }
    }
    records.sort_by_key(|r| r.ts_unix);
    Ok(records)
}

/// Records from the last `days` days of *recorded* data (anchored at
/// the latest sample, so a service stopped months ago still shows
/// its final month). `days == 0` means all records.
pub fn window(records: &[BatteryRecord], days: u32) -> Vec<BatteryRecord> {
    if days == 0 || records.is_empty() {
        return records.to_vec();
    }
    let anchor = records.last().unwrap().ts_unix;
    let cutoff = anchor - (days as i64) * 86_400;
    records
        .iter()
        .filter(|r| r.ts_unix >= cutoff)
        .copied()
        .collect()
}

/// Evenly stride-sample to at most `max` records (for chart paths:
/// a year at 1/min is 525k points, a chart needs ~1k).
pub fn stride(records: &[BatteryRecord], max: usize) -> Vec<BatteryRecord> {
    if records.len() <= max || max == 0 {
        return records.to_vec();
    }
    let step = records.len().div_ceil(max);
    let mut out: Vec<BatteryRecord> = records.iter().step_by(step).copied().collect();
    if let (Some(last), Some(latest)) = (out.last().copied(), records.last().copied()) {
        if last.ts_unix != latest.ts_unix {
            out.push(latest);
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct DaySummary {
    pub date: Date,
    pub samples: usize,
    pub first_pct: Option<u16>,
    pub last_pct: Option<u16>,
    pub min_pct: Option<u16>,
    pub max_pct: Option<u16>,
    /// Last capacity minus first capacity within the day (mWh),
    /// when both were reported.
    pub capacity_delta_mwh: Option<i64>,
    pub full_charge_mwh: Option<u32>,
    /// Fraction of samples with the flag true, among samples where
    /// the flag was known. `None` if never known that day.
    pub ac_share: Option<f64>,
    pub charging_share: Option<f64>,
    pub discharging_share: Option<f64>,
    /// Mean discharge magnitude (mW, positive) over samples with a
    /// negative (discharging) Windows rate, and mean charge rate (mW,
    /// positive) over positive-rate samples.
    pub avg_discharge_mw: Option<f64>,
    pub avg_charge_mw: Option<f64>,
}

fn share(flags: impl Iterator<Item = Option<bool>>) -> Option<f64> {
    let (mut known, mut yes) = (0u64, 0u64);
    for f in flags {
        if let Some(v) = f {
            known += 1;
            if v {
                yes += 1;
            }
        }
    }
    if known == 0 {
        None
    } else {
        Some(yes as f64 / known as f64)
    }
}

/// Group sorted records by UTC calendar day.
pub fn daily_summaries(records: &[BatteryRecord]) -> Vec<DaySummary> {
    let mut out: Vec<DaySummary> = Vec::new();
    let mut start = 0;
    while start < records.len() {
        let date = records[start].date();
        let mut end = start + 1;
        while end < records.len() && records[end].date() == date {
            end += 1;
        }
        let day = &records[start..end];
        let pcts: Vec<u16> = day.iter().filter_map(|r| r.percent_x10).collect();
        let first_cap = day.iter().find_map(|r| r.capacity_mwh);
        let last_cap = day.iter().rev().find_map(|r| r.capacity_mwh);
        // Windows Rate sign: negative = discharging, positive = charging.
        let discharge: Vec<f64> = day
            .iter()
            .filter_map(|r| r.rate_mw.filter(|v| *v < 0))
            .map(|v| -(v as f64))
            .collect();
        let charge: Vec<f64> = day
            .iter()
            .filter_map(|r| r.rate_mw.filter(|v| *v > 0))
            .map(|v| v as f64)
            .collect();
        let mean = |xs: &[f64]| {
            if xs.is_empty() {
                None
            } else {
                Some(xs.iter().sum::<f64>() / xs.len() as f64)
            }
        };
        out.push(DaySummary {
            date,
            samples: day.len(),
            first_pct: pcts.first().copied(),
            last_pct: pcts.last().copied(),
            min_pct: pcts.iter().copied().min(),
            max_pct: pcts.iter().copied().max(),
            capacity_delta_mwh: match (first_cap, last_cap) {
                (Some(a), Some(b)) => Some(b as i64 - a as i64),
                _ => None,
            },
            full_charge_mwh: day.iter().rev().find_map(|r| r.full_charge_mwh),
            ac_share: share(day.iter().map(|r| r.ac_online)),
            charging_share: share(day.iter().map(|r| r.charging)),
            discharging_share: share(day.iter().map(|r| r.discharging)),
            avg_discharge_mw: mean(&discharge),
            avg_charge_mw: mean(&charge),
        });
        start = end;
    }
    out
}

/// Average discharge rate over one trailing window ending at the
/// latest sample, plus estimated hours from the latest sample down
/// to 8% charge at that average rate.
#[derive(Clone, Debug, PartialEq)]
pub struct DischargeEstimate {
    pub window_secs: u64,
    /// Mean discharge magnitude (mW, positive) over the samples in
    /// the window whose raw Windows rate is negative (discharging).
    /// `None` if there are none (on AC / charging / no rate data).
    pub avg_discharge_mw: Option<f64>,
    /// Hours to reach 8% of full-charge capacity from the latest
    /// sample's remaining capacity at `avg_discharge_mw`.
    /// `None` without a rate or without capacity data.
    pub hours_to_8pct: Option<f64>,
}

/// Trailing-window discharge estimates anchored at the latest
/// sample (records sorted by timestamp). Windows are in seconds.
pub fn current_discharge(records: &[BatteryRecord], windows_secs: &[u64]) -> Vec<DischargeEstimate> {
    let Some(latest) = records.last() else {
        return windows_secs
            .iter()
            .map(|&w| DischargeEstimate {
                window_secs: w,
                avg_discharge_mw: None,
                hours_to_8pct: None,
            })
            .collect();
    };
    let anchor = latest.ts_unix;
    // Energy (mWh) above 8% of full-charge capacity. Prefer the
    // measured remaining capacity; fall back to percent × full when
    // capacity_mwh is absent (older/partial rows).
    let full = latest.full_charge_mwh;
    let remaining = latest.capacity_mwh.or_else(|| {
        let full = full?;
        let pct_x10 = latest.percent_x10? as u64;
        Some((full as u64 * pct_x10 / 1000) as u32)
    });
    let energy_above_8pct = match (remaining, full) {
        (Some(rem), Some(full)) => {
            let target = (full as f64) * 0.08;
            Some((rem as f64 - target).max(0.0))
        }
        _ => None,
    };
    windows_secs
        .iter()
        .map(|&window_secs| {
            let cutoff = anchor - window_secs as i64;
            let mut sum = 0.0f64;
            let mut n = 0u64;
            for r in records.iter().rev() {
                if r.ts_unix < cutoff {
                    break;
                }
                if r.ts_unix > anchor {
                    continue;
                }
                // Windows Rate sign: negative = discharging.
                if let Some(rate) = r.rate_mw.filter(|v| *v < 0) {
                    sum += -(rate as f64);
                    n += 1;
                }
            }
            let avg_discharge_mw = if n == 0 { None } else { Some(sum / n as f64) };
            let hours_to_8pct = match (energy_above_8pct, avg_discharge_mw) {
                (Some(energy), Some(rate)) if rate > 0.0 => Some(energy / rate),
                _ => None,
            };
            DischargeEstimate {
                window_secs,
                avg_discharge_mw,
                hours_to_8pct,
            }
        })
        .collect()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Overview {
    pub samples: usize,
    pub days: usize,
    pub latest: Option<BatteryRecord>,
    pub ac_share: Option<f64>,
    /// Full-charge capacity at the start/end of the window, and
    /// the change (wear trend; designed capacity is not recorded,
    /// so this is a delta, not a health percentage).
    pub full_first_mwh: Option<u32>,
    pub full_last_mwh: Option<u32>,
}

impl Overview {
    pub fn full_delta_mwh(&self) -> Option<i64> {
        match (self.full_first_mwh, self.full_last_mwh) {
            (Some(a), Some(b)) => Some(b as i64 - a as i64),
            _ => None,
        }
    }
}

pub fn overview(records: &[BatteryRecord]) -> Overview {
    Overview {
        samples: records.len(),
        days: {
            let mut dates: Vec<Date> = records.iter().map(|r| r.date()).collect();
            dates.dedup();
            dates.len()
        },
        latest: records.last().copied(),
        ac_share: share(records.iter().map(|r| r.ac_online)),
        full_first_mwh: records.iter().find_map(|r| r.full_charge_mwh),
        full_last_mwh: records.iter().rev().find_map(|r| r.full_charge_mwh),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::CSV_HEADER;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// `rate` uses the raw Windows sign: negative = discharging,
    /// positive = charging.
    fn rec(ts: i64, pct: u16, ac: bool, rate: i32) -> BatteryRecord {
        BatteryRecord {
            ts_unix: ts,
            percent_x10: Some(pct),
            ac_online: Some(ac),
            charging: Some(rate > 0),
            discharging: Some(rate < 0),
            rate_mw: Some(rate),
            capacity_mwh: Some(pct as u32 * 700),
            full_charge_mwh: Some(70_000),
            seconds_remaining: None,
        }
    }

    #[test]
    fn current_discharge_windows_and_time_to_8pct() {
        let anchor = 100_000i64;
        let mk = |offset: i64, rate: i32| {
            let mut r = rec(anchor + offset, 700, false, rate);
            r.capacity_mwh = Some(50_000); // 70k full: energy above 8% = 44_400 mWh
            r
        };
        let rs = vec![
            mk(-15 * 60, -4_000),
            mk(-10 * 60, -6_000),
            mk(-4 * 60, -9_000),
            mk(-30, -12_000),
            mk(0, -12_000),
        ];
        let out = current_discharge(&rs, &[60, 300, 900]);
        // 1 min: only the two latest samples (both 12 W).
        assert_eq!(out[0].avg_discharge_mw, Some(12_000.0));
        assert!((out[0].hours_to_8pct.unwrap() - 44_400.0 / 12_000.0).abs() < 1e-9);
        // 5 min: -4min (9 W) + -30s (12 W) + now (12 W) = 11 W.
        assert_eq!(out[1].avg_discharge_mw, Some(11_000.0));
        // 15 min: all five = (4+6+9+12+12)/5 kW = 8.6 W.
        assert!((out[2].avg_discharge_mw.unwrap() - 8_600.0).abs() < 1e-9);
        assert!((out[2].hours_to_8pct.unwrap() - 44_400.0 / 8_600.0).abs() < 1e-9);
    }

    #[test]
    fn current_discharge_on_ac_or_at_target() {
        // Charging / on AC (positive Windows rates): no discharge
        // rate -> no average, no ETA.
        let ac = vec![rec(100_000, 800, true, 20_000), rec(100_060, 805, true, 18_000)];
        let out = current_discharge(&ac, &[60]);
        assert_eq!(out[0].avg_discharge_mw, None);
        assert_eq!(out[0].hours_to_8pct, None);
        // Already at/below 8%: zero time remaining, not negative.
        let mut low = rec(100_000, 50, false, -10_000);
        low.capacity_mwh = Some(5_000); // 7.1% of 70k
        low.full_charge_mwh = Some(70_000);
        let out = current_discharge(&[low], &[60]);
        assert_eq!(out[0].hours_to_8pct, Some(0.0));
        // No records at all -> all None.
        let out = current_discharge(&[], &[60, 300]);
        assert!(out.iter().all(|e| e.avg_discharge_mw.is_none() && e.hours_to_8pct.is_none()));
        // Missing capacity falls back to percent × full.
        let mut no_cap = rec(100_000, 500, false, -10_000); // 50% of 70k = 35k
        no_cap.capacity_mwh = None;
        no_cap.full_charge_mwh = Some(70_000);
        let out = current_discharge(&[no_cap], &[60]);
        let expect = (35_000.0 - 5_600.0) / 10_000.0;
        assert!((out[0].hours_to_8pct.unwrap() - expect).abs() < 1e-9);
    }

    #[test]
    fn window_anchors_at_latest_sample() {
        let rs = vec![
            rec(0, 50, false, 5000),
            rec(86_400 * 10, 60, false, 5000),
            rec(86_400 * 40, 70, false, 5000),
        ];
        assert_eq!(window(&rs, 0).len(), 3);
        assert_eq!(window(&rs, 30).len(), 2); // day 10 and day 40
        assert_eq!(window(&rs, 1).len(), 1);
    }

    #[test]
    fn stride_bounds_points_and_keeps_last() {
        let rs: Vec<_> = (0..10_000).map(|i| rec(i * 60, 50, false, 1)).collect();
        let s = stride(&rs, 500);
        assert!(s.len() <= 501);
        assert_eq!(s.last().unwrap().ts_unix, rs.last().unwrap().ts_unix);
    }

    #[test]
    fn daily_summary_math() {
        let rs = vec![
            rec(1_700_000_000, 800, false, -10_000), // 2023-11-14, discharging
            rec(1_700_000_060, 790, false, -8_000),
            rec(1_700_000_120, 900, true, 20_000), // charging
            rec(1_700_006_400, 700, false, -12_000), // 2023-11-15
        ];
        let days = daily_summaries(&rs);
        assert_eq!(days.len(), 2);
        let d = &days[0];
        assert_eq!(d.date.to_string(), "2023-11-14");
        assert_eq!(d.samples, 3);
        assert_eq!(d.first_pct, Some(800));
        assert_eq!(d.max_pct, Some(900));
        assert_eq!(d.capacity_delta_mwh, Some((900 - 800) as i64 * 700));
        assert!((d.ac_share.unwrap() - 1.0 / 3.0).abs() < 1e-9);
        assert_eq!(d.avg_discharge_mw, Some(9_000.0));
        assert_eq!(d.avg_charge_mw, Some(20_000.0));
        let ov = overview(&rs);
        assert_eq!(ov.days, 2);
        assert_eq!(ov.full_delta_mwh(), Some(0));
    }

    #[test]
    fn loads_hot_and_sealed_days() {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "batterylog-load-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut line = String::from(CSV_HEADER);
        for r in [rec(1_700_000_000, 800, false, 5_000)] {
            r.write_csv(&mut line);
        }
        let hot = dir.join("2023-11-14.csv");
        std::fs::write(&hot, line).unwrap();
        crate::logfile::seal_file(&hot, 3).unwrap(); // -> .csv.zst
        assert!(dir.join("2023-11-14.csv.zst").exists());

        let mut line2 = String::from(CSV_HEADER);
        rec(1_700_006_400, 850, true, 5_000).write_csv(&mut line2);
        std::fs::write(dir.join("2023-11-15.csv"), line2).unwrap();
        std::fs::write(dir.join("errors.log"), "noise").unwrap();
        std::fs::write(dir.join("batterylog.toml"), "noise").unwrap();

        let loaded = load_records(&dir).unwrap();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[1].percent_x10, Some(850));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
