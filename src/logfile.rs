//! Append-only daily CSV with zstd sealing at UTC day rollover.
//!
//! Steady state (the hot path, once per interval):
//!   * one open file handle, kept for the whole day,
//!   * one `write_all` of a single pre-formatted line (~57 bytes),
//!   * no `fsync` unless `sync_on_write` is set -- the OS page cache
//!     coalesces the actual storage writes, so the disk can stay
//!     asleep between its own scheduled flushes,
//!   * no allocation (line is formatted into a reused buffer).
//!
//! At UTC midnight the finished day is compressed once to
//! `<date>.csv.zst` (streamed, via `.tmp` + atomic rename) and the
//! hot CSV deleted. Sealing also runs at startup for any stale days
//! left behind by shutdown/suspend, so history is never stranded in
//! uncompressed form. A crash mid-seal leaves either the hot file or
//! a complete `.zst`, never a half-written archive under its final
//! name; a `.tmp` leftover is discarded on the next seal attempt.

use crate::record::{BatteryRecord, CSV_HEADER};
use crate::timeutil::Date;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub struct DailyLog {
    dir: PathBuf,
    zstd_level: i32,
    sync_on_write: bool,
    current: Option<Current>,
    line: String,
}

struct Current {
    date: Date,
    path: PathBuf,
    file: File,
}

impl DailyLog {
    pub fn new(dir: PathBuf, zstd_level: i32, sync_on_write: bool) -> DailyLog {
        DailyLog {
            dir,
            zstd_level,
            sync_on_write,
            current: None,
            line: String::with_capacity(128),
        }
    }

    /// Append one sample. Rolls the day (seal + reopen) first if the
    /// sample's UTC date differs from the open file's date -- this
    /// also covers clock changes and multi-day suspends.
    pub fn append(&mut self, rec: &BatteryRecord) -> io::Result<()> {
        let date = rec.date();
        let needs_roll = match &self.current {
            None => true,
            Some(c) => c.date != date,
        };
        if needs_roll {
            self.roll_to(date)?;
        }
        self.line.clear();
        rec.write_csv(&mut self.line);
        let cur = self.current.as_mut().expect("roll_to set current");
        cur.file.write_all(self.line.as_bytes())?;
        if self.sync_on_write {
            cur.file.sync_data()?;
        }
        Ok(())
    }

    fn roll_to(&mut self, date: Date) -> io::Result<()> {
        if let Some(old) = self.current.take() {
            let old_path = old.path.clone();
            drop(old.file);
            seal_file(&old_path, self.zstd_level)?;
        }
        std::fs::create_dir_all(&self.dir)?;
        let path = hot_path(&self.dir, date);
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        if file.metadata()?.len() == 0 {
            file.write_all(CSV_HEADER.as_bytes())?;
        }
        self.current = Some(Current { date, path, file });
        Ok(())
    }

    /// Seal finished hot files from earlier UTC days (e.g. left by a
    /// crash or a long suspend). Today's hot file is left alone:
    /// appending may resume into it. Returns how many were sealed.
    pub fn seal_stale(&mut self, today: Date) -> io::Result<usize> {
        std::fs::create_dir_all(&self.dir)?;
        let today_str = today.to_string();
        let open_path = self.current.as_ref().map(|c| c.path.clone());
        let mut sealed = 0;
        for entry in std::fs::read_dir(&self.dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("csv") {
                continue;
            }
            // Same-day files (incl. `.late.csv` clock-skew files) stay open.
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            if stem.starts_with(&today_str) {
                continue;
            }
            if Some(&path) == open_path.as_ref() {
                continue;
            }
            seal_file(&path, self.zstd_level)?;
            sealed += 1;
        }
        Ok(sealed)
    }

    /// One explicit sync of the hot file (clean shutdown / rollover).
    pub fn sync(&self) -> io::Result<()> {
        match &self.current {
            Some(c) => c.file.sync_data(),
            None => Ok(()),
        }
    }
}

/// Hot (still appendable) path for a UTC date. If that date was
/// already sealed -- only possible when the system clock jumps
/// backwards across midnight -- appends go to `<date>.late.csv`
/// instead of corrupting/overwriting the archive, and that file
/// seals to `<date>.late.csv.zst` in turn.
pub fn hot_path(dir: &Path, date: Date) -> PathBuf {
    let primary = dir.join(format!("{}.csv", date.to_string()));
    if sealed_path(&primary).exists() {
        dir.join(format!("{}.late.csv", date.to_string()))
    } else {
        primary
    }
}

pub fn sealed_path(hot: &Path) -> PathBuf {
    let mut os = hot.as_os_str().to_owned();
    os.push(".zst");
    PathBuf::from(os)
}

/// Compress one hot CSV to `<hot>.zst` (via temp + rename), then
/// delete the hot file. If the archive already exists (crash between
/// rename and delete), just delete the hot file.
pub fn seal_file(hot: &Path, level: i32) -> io::Result<()> {
    let target = sealed_path(hot);
    if target.exists() {
        std::fs::remove_file(hot)?;
        return Ok(());
    }
    let mut tmp_os = target.as_os_str().to_owned();
    tmp_os.push(".tmp");
    let tmp = PathBuf::from(tmp_os);
    let _ = std::fs::remove_file(&tmp); // leftover from a crashed seal

    {
        let mut input = File::open(hot)?;
        let output = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp)?;
        let mut encoder = zstd::Encoder::new(output, level)
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
        io::copy(&mut input, &mut encoder)?;
        let output = encoder
            .finish()
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
        output.sync_all()?;
    }
    std::fs::rename(&tmp, &target)?;
    std::fs::remove_file(hot)?;
    Ok(())
}

/// Stream a hot `.csv` or sealed `.csv.zst` to `out` (used by the
/// `cat` command and by tests to read archives back).
pub fn cat(path: &Path, out: &mut dyn Write) -> io::Result<u64> {
    let file = File::open(path)?;
    if path.extension().and_then(|e| e.to_str()) == Some("zst") {
        let mut decoder = zstd::Decoder::new(file)
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
        io::copy(&mut decoder, out)
    } else {
        let mut file = file;
        io::copy(&mut file, out)
    }
}

/// Read a whole (hot or sealed) log into memory as text. Sealed days
/// are ~12 KB and a hot day ~60 KB, so this is only for tests/tools.
#[cfg(test)]
pub fn read_text(path: &Path) -> io::Result<String> {
    let mut buf = Vec::new();
    cat(path, &mut buf)?;
    Ok(String::from_utf8(buf).expect("log is UTF-8 CSV"))
}

#[cfg(test)]
pub fn read_plain(path: &Path) -> io::Result<String> {
    use std::io::Read as _;
    let mut s = String::new();
    File::open(path)?.read_to_string(&mut s)?;
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timeutil::Date;
    use std::sync::atomic::{AtomicU32, Ordering};

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "batterylog-test-{tag}-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn rec(ts: i64, pct: u16) -> BatteryRecord {
        BatteryRecord {
            ts_unix: ts,
            percent_x10: Some(pct),
            ac_online: Some(false),
            charging: Some(false),
            discharging: Some(true),
            rate_mw: Some(5000),
            capacity_mwh: Some(50_000),
            full_charge_mwh: Some(70_000),
            seconds_remaining: Some(36_000),
        }
    }

    #[test]
    fn appends_one_day_and_seals_on_rollover() {
        let dir = temp_dir("roll");
        let mut log = DailyLog::new(dir.clone(), 3, false);
        log.append(&rec(1_700_000_000, 870)).unwrap(); // 2023-11-14
        log.append(&rec(1_700_000_060, 869)).unwrap();
        let hot = dir.join("2023-11-14.csv");
        let text = read_plain(&hot).unwrap();
        assert!(text.starts_with(CSV_HEADER));
        assert_eq!(text.lines().count(), 3);

        // Next UTC day: previous day sealed, new hot file started.
        log.append(&rec(1_700_006_400, 860)).unwrap(); // 2023-11-15
        assert!(!hot.exists(), "hot file sealed away");
        let sealed = dir.join("2023-11-14.csv.zst");
        assert!(sealed.exists());
        assert_eq!(read_text(&sealed).unwrap(), text);

        let today = read_plain(&dir.join("2023-11-15.csv")).unwrap();
        assert_eq!(today.lines().count(), 2); // header + 1 row
        log.sync().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn startup_seals_stale_days_but_not_today() {
        let dir = temp_dir("stale");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("2023-11-13.csv"), format!("{CSV_HEADER}x\n")).unwrap();
        std::fs::write(dir.join("2023-11-14.csv"), format!("{CSV_HEADER}y\n")).unwrap();
        std::fs::write(dir.join("notes.txt"), "keep me").unwrap();

        let mut log = DailyLog::new(dir.clone(), 3, false);
        let n = log
            .seal_stale(Date {
                year: 2023,
                month: 11,
                day: 14,
            })
            .unwrap();
        assert_eq!(n, 1);
        assert!(dir.join("2023-11-13.csv.zst").exists());
        assert!(dir.join("2023-11-14.csv").exists(), "today stays hot");
        assert!(dir.join("notes.txt").exists());
        assert_eq!(
            read_text(&dir.join("2023-11-13.csv.zst")).unwrap(),
            format!("{CSV_HEADER}x\n")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn backdated_clock_goes_to_late_file() {
        let dir = temp_dir("late");
        let mut log = DailyLog::new(dir.clone(), 3, false);
        log.append(&rec(1_700_000_000, 870)).unwrap(); // 2023-11-14
        log.append(&rec(1_700_006_400, 860)).unwrap(); // seals 11-14
        // Clock jumps back to 2023-11-14: must not touch the archive.
        log.append(&rec(1_700_000_120, 871)).unwrap();
        assert!(dir.join("2023-11-14.csv.zst").exists());
        assert!(dir.join("2023-11-14.late.csv").exists());
        assert_eq!(
            read_plain(&dir.join("2023-11-14.late.csv"))
                .unwrap()
                .lines()
                .count(),
            2
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
