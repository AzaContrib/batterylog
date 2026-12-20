//! Tray wattage color scale: latest sample compared against the 25th and
//! 75th percentiles of recorded power magnitudes in the last 30 UTC days.
//!
//! The tray caches this struct instead of rescanning history on each
//! 15-second icon refresh. Refresh cadence is adaptive: while the dataset
//! is tiny (or the service just started with no history), it recomputes on
//! every refresh; once it spans days, refreshes become infrequent.

use crate::record::BatteryRecord;
use std::time::Duration;

pub const HISTORY_DAYS: u32 = 30;

/// Used until actual samples are available (5 W -> green, 20 W -> red).
pub const DEFAULT_Q25_MW: f64 = 5_000.0;
pub const DEFAULT_Q75_MW: f64 = 20_000.0;

pub const UNKNOWN_RGB: [u8; 3] = [176, 182, 188];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PowerScale {
    /// 25th percentile of |rate_mw|, in milliwatts.
    pub q25_mw: f64,
    /// 75th percentile of |rate_mw|, in milliwatts.
    pub q75_mw: f64,
    /// Number of samples with a reported rate.
    pub samples: usize,
    /// Span covered by the history rows used for this scale (seconds).
    pub span_secs: i64,
    /// True when the percentiles came from actual recorded samples.
    pub measured: bool,
}

impl Default for PowerScale {
    fn default() -> Self {
        Self {
            q25_mw: DEFAULT_Q25_MW,
            q75_mw: DEFAULT_Q75_MW,
            samples: 0,
            span_secs: 0,
            measured: false,
        }
    }
}

impl PowerScale {
    /// Quantiles over all recorded rate magnitudes (absolute mW); samples
    /// without a reported rate are ignored.
    pub fn from_records(records: &[BatteryRecord]) -> Self {
        let span_secs = match (records.first(), records.last()) {
            (Some(a), Some(b)) if b.ts_unix >= a.ts_unix => b.ts_unix - a.ts_unix,
            _ => 0,
        };
        let mut rates: Vec<u32> = records
            .iter()
            .filter_map(|r| r.rate_mw.map(i32::unsigned_abs))
            .collect();
        if rates.is_empty() {
            return Self {
                span_secs,
                ..Self::default()
            };
        }
        rates.sort_unstable();
        let q25 = quantile(&rates, 0.25);
        let q75 = quantile(&rates, 0.75);
        Self {
            q25_mw: q25,
            q75_mw: q75,
            samples: rates.len(),
            span_secs,
            measured: true,
        }
    }

    /// Millisecond delay before the cached scale should be recomputed.
    pub fn refresh_delay(&self) -> Duration {
        Duration::from_millis(refresh_delay_ms(self.samples, self.span_secs))
    }

    /// Map a power magnitude (mW) onto the green (<= q25) to red (>= q75)
    /// scale, passing through amber in the middle.
    pub fn color_for_mw(&self, power_mw: u32) -> [u8; 3] {
        let (lo, hi) = if self.measured {
            (self.q25_mw, self.q75_mw)
        } else {
            (DEFAULT_Q25_MW, DEFAULT_Q75_MW)
        };
        let span = hi - lo;
        let t = if span > 1e-9 {
            ((power_mw as f64 - lo) / span).clamp(0.0, 1.0)
        } else if (power_mw as f64) <= lo {
            0.0
        } else {
            1.0
        };
        gradient(t)
    }
}

/// Linear-interpolated percentile over sorted values (same convention as
/// numpy.percentile's default).
fn quantile(sorted: &[u32], p: f64) -> f64 {
    debug_assert!(!sorted.is_empty());
    let pos = (sorted.len() - 1) as f64 * p;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    let frac = pos - lo as f64;
    sorted[lo] as f64 + (sorted[hi] as f64 - sorted[lo] as f64) * frac
}

/// Green (low power) -> amber -> red (high power), all legible on light
/// and dark taskbars without a background tile.
fn gradient(t: f64) -> [u8; 3] {
    const GREEN: [f64; 3] = [38.0, 168.0, 92.0];
    const AMBER: [f64; 3] = [222.0, 152.0, 28.0];
    const RED: [f64; 3] = [226.0, 68.0, 62.0];
    let (a, b, u) = if t < 0.5 {
        (GREEN, AMBER, t * 2.0)
    } else {
        (AMBER, RED, (t - 0.5) * 2.0)
    };
    [
        (a[0] + (b[0] - a[0]) * u).round() as u8,
        (a[1] + (b[1] - a[1]) * u).round() as u8,
        (a[2] + (b[2] - a[2]) * u).round() as u8,
    ]
}

/// Adaptive cache lifetime. The less history exists, the sooner a new
/// sample can move the quartiles, so initial runs recompute quickly.
pub fn refresh_delay_ms(samples: usize, span_secs: i64) -> u64 {
    if samples < 20 && span_secs < 2 * 60 * 60 {
        15_000 // just started: follow the 15 s tray refresh
    } else if span_secs < 86_400 {
        60_000 // first day
    } else if span_secs < 7 * 86_400 {
        5 * 60_000 // first week
    } else if span_secs < 30 * 86_400 {
        30 * 60_000 // partial month
    } else {
        6 * 60 * 60_000 // full 30-day window is stable
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(ts: i64, mw: Option<i32>) -> BatteryRecord {
        BatteryRecord {
            ts_unix: ts,
            rate_mw: mw,
            ..Default::default()
        }
    }

    #[test]
    fn quantiles_over_rate_magnitudes() {
        // Values 1..=9 kW magnitudes (sign ignored); q25 = 3 kW, q75 = 7 kW.
        let mut rows: Vec<BatteryRecord> = (1..=9i32)
            .map(|i| rec(i64::from(i) * 60, Some(if i % 2 == 0 { -(i * 1000) } else { i * 1000 })))
            .collect();
        rows.push(rec(600, Some(0)));
        rows.push(rec(660, None));
        let scale = PowerScale::from_records(&rows);
        // Sorted magnitudes: 0,1,2,...,9 (10 values).
        // 25% pos=2.25 -> 2.25 kW; 75% pos=6.75 -> 6.75 kW.
        assert!(scale.measured);
        assert_eq!(scale.samples, 10);
        assert!((scale.q25_mw - 2_250.0).abs() < 1e-6);
        assert!((scale.q75_mw - 6_750.0).abs() < 1e-6);
        assert_eq!(scale.span_secs, 10 * 60);
    }

    #[test]
    fn color_maps_green_at_q25_red_at_q75() {
        let scale = PowerScale {
            q25_mw: 4_000.0,
            q75_mw: 12_000.0,
            samples: 100,
            span_secs: 30 * 86_400,
            measured: true,
        };
        let low = scale.color_for_mw(1_000);
        let at25 = scale.color_for_mw(4_000);
        let mid = scale.color_for_mw(8_000);
        let at75 = scale.color_for_mw(12_000);
        let high = scale.color_for_mw(30_000);
        assert_eq!(low, at25);
        assert_eq!(at75, high);
        assert!(low[1] > low[0] && low[1] > low[2], "green: {low:?}");
        assert!(at75[0] > at75[1] && at75[0] > at75[2], "red: {at75:?}");
        assert!(low != mid && mid != at75);
        assert!(mid[0] > low[0] && mid[1] > low[2]);
    }

    #[test]
    fn empty_history_uses_defaults_and_refreshes_fast() {
        let scale = PowerScale::from_records(&[]);
        assert!(!scale.measured);
        assert_eq!(scale.refresh_delay(), Duration::from_secs(15));
        assert_eq!(scale.color_for_mw(5_000), [38, 168, 92]);
        assert_eq!(scale.color_for_mw(20_000), [226, 68, 62]);

        let mut rs = vec![rec(0, Some(-2_000))];
        assert_eq!(PowerScale::from_records(&rs).refresh_delay(), Duration::from_secs(15));
        for i in 1..30 {
            rs.push(rec(i * 60, Some(-2_000)));
        }
        // 30 samples over ~29 minutes: still the first day cadence (1 min).
        assert_eq!(PowerScale::from_records(&rs).refresh_delay(), Duration::from_secs(60));
        // A three-day span: 5-minute cadence.
        let mut month = vec![rec(0, Some(-8_000)), rec(3 * 86_400, Some(-8_000))];
        assert_eq!(PowerScale::from_records(&month).refresh_delay(), Duration::from_secs(300));
        month.push(rec(30 * 86_400 + 60, Some(-8_000)));
        assert_eq!(PowerScale::from_records(&month).refresh_delay(), Duration::from_secs(6 * 3600));
    }

    #[test]
    fn identical_quartiles_do_not_divide_by_zero() {
        let scale = PowerScale::from_records(&[rec(0, Some(-7_000)), rec(60, Some(-7_000))]);
        assert_eq!(scale.q25_mw, 7_000.0);
        assert_eq!(scale.q75_mw, 7_000.0);
        let low = scale.color_for_mw(7_000);
        let high = scale.color_for_mw(7_001);
        assert!(low[1] > low[0]);
        assert!(high[0] > high[1]);
    }
}
