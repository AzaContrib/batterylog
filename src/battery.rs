//! Battery sampling.
//!
//! Windows: `GetSystemPowerStatus` (aggregated percent / AC / time
//! remaining, works everywhere) layered with
//! `CallNtPowerInformation(SystemBatteryState)` (finer percent from
//! remaining/max capacity, signed charge rate, charging flags,
//! estimated seconds). Every field degrades to `None` independently
//! if the firmware/API doesn't provide it -- a desktop or a VM still
//! gets timestamped rows with AC state, just no battery numbers.
//!
//! Non-Windows: timestamp-only records. This keeps the foreground
//! runner usable for smoke-testing the writer/rollover on any OS;
//! it is never compiled into the Windows service path.

use crate::record::BatteryRecord;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_unix() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    }
}

#[allow(unused_mut)] // mutated only by the Windows sampler below
pub fn sample_now() -> BatteryRecord {
    let mut rec = BatteryRecord {
        ts_unix: now_unix(),
        ..Default::default()
    };
    #[cfg(windows)]
    imp::fill(&mut rec);
    rec
}

#[cfg(windows)]
mod imp {
    use super::BatteryRecord;
    use windows::Win32::System::Power::{
        CallNtPowerInformation, GetSystemPowerStatus, SystemBatteryState, SYSTEM_BATTERY_STATE,
        SYSTEM_POWER_STATUS,
    };

    const UNKNOWN_U32: u32 = u32::MAX;
    const UNKNOWN_RATE: i32 = i32::MIN; // 0x8000_0000

    pub fn fill(rec: &mut BatteryRecord) {
        // --- Aggregated status (always available, coarse) ---
        let mut sps = SYSTEM_POWER_STATUS::default();
        let have_sps = unsafe { GetSystemPowerStatus(&mut sps) }.is_ok();

        // --- Battery state (fine percent, rate, capacities) ---
        let mut state = SYSTEM_BATTERY_STATE::default();
        let status = unsafe {
            CallNtPowerInformation(
                SystemBatteryState,
                None,
                0,
                Some(&mut state as *mut SYSTEM_BATTERY_STATE as *mut core::ffi::c_void),
                core::mem::size_of::<SYSTEM_BATTERY_STATE>() as u32,
            )
        };
        let have_state = status.0 == 0 && state.BatteryPresent;

        if have_state {
            rec.ac_online = Some(state.AcOnLine);
            rec.charging = Some(state.Charging);
            rec.discharging = Some(state.Discharging);
            if state.MaxCapacity > 0 {
                rec.full_charge_mwh = Some(state.MaxCapacity);
                rec.capacity_mwh = Some(state.RemainingCapacity);
                let pct_x10 =
                    (state.RemainingCapacity as u64 * 1000 / state.MaxCapacity as u64) as u32;
                rec.percent_x10 = Some(pct_x10.min(1000) as u16);
            }
            // Raw Windows Rate, stored unchanged: per SYSTEM_BATTERY_STATE
            // docs, positive = charging, negative = discharging.
            let rate = state.Rate as i32;
            if rate != UNKNOWN_RATE {
                rec.rate_mw = Some(rate);
            }
            if state.Discharging && state.EstimatedTime != UNKNOWN_U32 {
                rec.seconds_remaining = Some(state.EstimatedTime);
            }
        }

        if have_sps {
            if rec.ac_online.is_none() && sps.ACLineStatus != 255 {
                rec.ac_online = Some(sps.ACLineStatus == 1);
            }
            // BatteryFlag: 128 = no battery, 8 = charging. (Bit 4 is
            // "critical", NOT discharging -- there is no discharging
            // bit in this struct; derive it from AC + charging.)
            if sps.BatteryFlag & 128 == 0 && rec.charging.is_none() {
                rec.charging = Some(sps.BatteryFlag & 8 != 0);
            }
            if rec.discharging.is_none() {
                rec.discharging = match (rec.ac_online, rec.charging) {
                    (Some(false), Some(charging)) => Some(!charging),
                    _ => None,
                };
            }
            if rec.percent_x10.is_none() && sps.BatteryLifePercent != 255 {
                rec.percent_x10 = Some((sps.BatteryLifePercent as u16) * 10);
            }
            if rec.seconds_remaining.is_none()
                && rec.discharging == Some(true)
                && sps.BatteryLifeTime != UNKNOWN_U32
            {
                rec.seconds_remaining = Some(sps.BatteryLifeTime);
            }
        }
    }
}
