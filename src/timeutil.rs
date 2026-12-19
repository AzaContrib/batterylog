//! UTC time handling derived purely from Unix time.
//!
//! Timestamps are always emitted as RFC 3339 UTC (`...Z`), and the
//! "day" used for file rollover is the UTC calendar day. Nothing here
//! consults the OS timezone database, so changing the machine's
//! timezone (or a DST transition) cannot shift, duplicate, or
//! re-bucket existing records. Analysis tools can convert the UTC
//! timestamps to local time afterwards.

use std::fmt::Write as _;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Date {
    pub year: i32,
    pub month: u32, // 1..=12
    pub day: u32,   // 1..=31
}

impl std::fmt::Display for Date {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut s = String::with_capacity(10);
        self.format_into(&mut s);
        f.write_str(&s)
    }
}

impl Date {
    pub fn to_string(&self) -> String {
        let mut s = String::with_capacity(10);
        self.format_into(&mut s);
        s
    }

    pub fn format_into(&self, out: &mut String) {
        let _ = write!(out, "{:04}-{:02}-{:02}", self.year, self.month, self.day);
    }
}

/// Gregorian calendar date for a count of days since 1970-01-01
/// (Howard Hinnant's civil_from_days algorithm).
fn civil_from_days(z_in: i64) -> (i32, u32, u32) {
    let z = z_in + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32; // [1, 12]
    let year = if m <= 2 { y + 1 } else { y };
    (year as i32, m, d)
}

/// Inverse of `civil_from_days`: days since 1970-01-01 for a
/// Gregorian calendar date (Hinnant's days_from_civil).
fn days_from_civil(y_in: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y_in - 1 } else { y_in };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64; // [0, 399]
    let mp = if m > 2 { m - 3 } else { m + 9 } as u64; // [0, 11]
    let doy = (153 * mp + 2) / 5 + (d - 1) as u64; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Parse `YYYY-MM-DDTHH:MM:SSZ` (the exact form `format_rfc3339_utc`
/// emits) back to Unix seconds. Fixed-shape parser: anything else
/// (offset forms, fractional seconds, missing `Z`) is rejected --
/// our own writer is the only producer this must read.
pub fn parse_rfc3339_utc(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() != 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
        || b[19] != b'Z'
    {
        return None;
    }
    let num = |lo: usize, hi: usize| -> Option<i64> {
        let mut v: i64 = 0;
        for &c in &b[lo..hi] {
            if !c.is_ascii_digit() {
                return None;
            }
            v = v * 10 + (c - b'0') as i64;
        }
        Some(v)
    };
    let (year, month, day) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (hh, mm, ss) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hh > 23
        || mm > 59
        || ss > 59
    {
        return None;
    }
    Some(days_from_civil(year, month as u32, day as u32) * 86_400 + hh * 3600 + mm * 60 + ss)
}

pub fn date_from_unix(secs: i64) -> Date {
    let days = secs.div_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    Date { year, month, day }
}

/// Append `YYYY-MM-DDTHH:MM:SSZ` (UTC) for `secs` to `out`.
pub fn format_rfc3339_utc(secs: i64, out: &mut String) {
    date_from_unix(secs).format_into(out);
    let tod = secs.rem_euclid(86_400);
    let _ = write!(
        out,
        "T{:02}:{:02}:{:02}Z",
        tod / 3600,
        (tod / 60) % 60,
        tod % 60
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(secs: i64) -> String {
        let mut s = String::new();
        format_rfc3339_utc(secs, &mut s);
        s
    }

    #[test]
    fn known_timestamps() {
        assert_eq!(ts(0), "1970-01-01T00:00:00Z");
        assert_eq!(ts(-1), "1969-12-31T23:59:59Z");
        assert_eq!(ts(951_782_400), "2000-02-29T00:00:00Z"); // leap day
        assert_eq!(ts(951_868_800), "2000-03-01T00:00:00Z");
        assert_eq!(ts(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(ts(4_102_444_800), "2100-01-01T00:00:00Z"); // 2100 not leap
        assert_eq!(ts(4_102_444_799), "2099-12-31T23:59:59Z");
    }

    #[test]
    fn parse_roundtrips_format() {
        for secs in [0i64, -1, 86_400, 951_782_400, 1_700_000_000, 4_102_444_800] {
            assert_eq!(parse_rfc3339_utc(&ts(secs)), Some(secs));
        }
        assert_eq!(
            parse_rfc3339_utc("2023-11-14T22:13:20Z"),
            Some(1_700_000_000)
        );
    }

    #[test]
    fn parse_rejects_non_z_forms() {
        for bad in [
            "2023-11-14T22:13:20+01:00",
            "2023-11-14 22:13:20Z",
            "2023-11-14T22:13:20.5Z",
            "2023-13-14T22:13:20Z",
            "2023-11-14T24:13:20Z",
            "timestamp_utc",
            "",
        ] {
            assert_eq!(parse_rfc3339_utc(bad), None, "{bad}");
        }
    }

    #[test]
    fn day_boundary_is_utc() {
        assert_eq!(date_from_unix(86_399).to_string(), "1970-01-01");
        assert_eq!(date_from_unix(86_400).to_string(), "1970-01-02");
        assert_eq!(date_from_unix(-86_400).to_string(), "1969-12-31");
    }
}
