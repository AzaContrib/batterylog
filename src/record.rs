//! One battery sample and its CSV rendering.
//!
//! Unknown values render as empty fields (`,,`) rather than sentinel
//! numbers: shorter on disk, and unambiguous in spreadsheets/pandas
//! (empty -> NaN/null) instead of e.g. a fake `4294967295` seconds.

use crate::timeutil::{date_from_unix, format_rfc3339_utc, parse_rfc3339_utc, Date};
use std::fmt::Write as _;

pub const CSV_HEADER: &str = "timestamp_utc,percent_x10,ac_online,charging,discharging,rate_mw,capacity_mwh,full_charge_mwh,seconds_remaining\n";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct BatteryRecord {
    /// Seconds since Unix epoch (UTC). Timezone-invariant by construction.
    #[serde(rename = "timestamp_utc", serialize_with = "serialize_utc")]
    pub ts_unix: i64,
    /// Charge percent x10 (870 = 87.0%).
    pub percent_x10: Option<u16>,
    pub ac_online: Option<bool>,
    pub charging: Option<bool>,
    pub discharging: Option<bool>,
    /// Signed rate in mW, raw Windows `SYSTEM_BATTERY_STATE.Rate`:
    /// positive = charging, negative = discharging, 0 = idle/unknown.
    pub rate_mw: Option<i32>,
    /// Remaining capacity in mWh.
    pub capacity_mwh: Option<u32>,
    /// Full-charge capacity in mWh (same snapshot as `capacity_mwh`).
    pub full_charge_mwh: Option<u32>,
    /// Estimated seconds remaining when discharging.
    pub seconds_remaining: Option<u32>,
}

fn serialize_utc<S: serde::Serializer>(seconds: &i64, serializer: S) -> Result<S::Ok, S::Error> {
    let mut timestamp = String::with_capacity(20);
    format_rfc3339_utc(*seconds, &mut timestamp);
    serializer.serialize_str(&timestamp)
}

impl BatteryRecord {
    pub fn date(&self) -> Date {
        date_from_unix(self.ts_unix)
    }

    /// Parse one CSV line produced by `write_csv`. Returns `None`
    /// for the header, torn final lines, and any malformed field --
    /// readers skip those rather than fail the whole file.
    pub fn parse_csv_line(line: &str) -> Option<BatteryRecord> {
        let mut f = line.trim_end_matches(['\n', '\r']).split(',');
        let ts_unix = parse_rfc3339_utc(f.next()?)?;
        let rec = BatteryRecord {
            ts_unix,
            percent_x10: parse_num(f.next()?)?,
            ac_online: parse_flag(f.next()?)?,
            charging: parse_flag(f.next()?)?,
            discharging: parse_flag(f.next()?)?,
            rate_mw: parse_num(f.next()?)?,
            capacity_mwh: parse_num(f.next()?)?,
            full_charge_mwh: parse_num(f.next()?)?,
            seconds_remaining: parse_num(f.next()?)?,
        };
        if f.next().is_some() {
            return None; // too many columns
        }
        Some(rec)
    }

    /// Append this record's CSV line (with trailing `\n`) to `out`.
    /// Writes into a caller-owned buffer so the per-minute append path
    /// performs no allocation.
    pub fn write_csv(&self, out: &mut String) {
        format_rfc3339_utc(self.ts_unix, out);
        num(out, self.percent_x10);
        flag(out, self.ac_online);
        flag(out, self.charging);
        flag(out, self.discharging);
        num(out, self.rate_mw);
        num(out, self.capacity_mwh);
        num(out, self.full_charge_mwh);
        num(out, self.seconds_remaining);
        out.push('\n');
    }
}

/// Outer `None` = malformed (reject the line); inner `None` = the
/// field was empty (unknown value).
fn parse_num<T: std::str::FromStr>(s: &str) -> Option<Option<T>> {
    if s.is_empty() {
        Some(None)
    } else {
        s.parse::<T>().ok().map(Some)
    }
}

fn parse_flag(s: &str) -> Option<Option<bool>> {
    match s {
        "" => Some(None),
        "1" => Some(Some(true)),
        "0" => Some(Some(false)),
        _ => None,
    }
}

fn num<T: std::fmt::Display>(out: &mut String, v: Option<T>) {
    out.push(',');
    if let Some(v) = v {
        let _ = write!(out, "{v}");
    }
}

fn flag(out: &mut String, v: Option<bool>) {
    out.push(',');
    match v {
        Some(true) => out.push('1'),
        Some(false) => out.push('0'),
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_record_line() {
        let r = BatteryRecord {
            ts_unix: 1_700_000_000,
            percent_x10: Some(870),
            ac_online: Some(false),
            charging: Some(false),
            discharging: Some(true),
            rate_mw: Some(7420),
            capacity_mwh: Some(60_900),
            full_charge_mwh: Some(70_000),
            seconds_remaining: Some(29_700),
        };
        let mut s = String::new();
        r.write_csv(&mut s);
        assert_eq!(s, "2023-11-14T22:13:20Z,870,0,0,1,7420,60900,70000,29700\n");
    }

    #[test]
    fn unknown_fields_are_empty() {
        let r = BatteryRecord {
            ts_unix: 0,
            ..Default::default()
        };
        let mut s = String::new();
        r.write_csv(&mut s);
        assert_eq!(s, "1970-01-01T00:00:00Z,,,,,,,,\n");
    }

    #[test]
    fn parse_roundtrip_and_rejects() {
        let r = BatteryRecord {
            ts_unix: 1_700_000_000,
            percent_x10: Some(870),
            ac_online: Some(false),
            charging: Some(false),
            discharging: Some(true),
            rate_mw: Some(-1200),
            capacity_mwh: None,
            full_charge_mwh: Some(70_000),
            seconds_remaining: None,
        };
        let mut s = String::new();
        r.write_csv(&mut s);
        assert_eq!(BatteryRecord::parse_csv_line(&s), Some(r));
        assert_eq!(BatteryRecord::parse_csv_line(CSV_HEADER), None);
        assert_eq!(
            BatteryRecord::parse_csv_line("2023-11-14T22:13:20Z,87x,0,0,1,0,0,0,\n"),
            None
        );
        assert_eq!(
            BatteryRecord::parse_csv_line("2023-11-14T22:13:20Z,870,0\n"),
            None
        );
        assert_eq!(BatteryRecord::parse_csv_line(""), None);
    }

    #[test]
    fn header_matches_line_width() {
        assert_eq!(CSV_HEADER.matches(',').count(), 8);
    }
}
