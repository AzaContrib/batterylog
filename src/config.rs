//! Minimal `key = value` config (no TOML dependency for four keys).
//!
//! Search order for the config file:
//!   1. `--config <path>` argument
//!   2. `$BATTERYLOG_CONFIG`
//!   3. `<exe-dir>/batterylog.toml`
//!   4. `%ProgramData%\BatteryLog\batterylog.toml` (Windows only)
//!   5. built-in defaults
//!
//! A relative `data_dir` is resolved against the config file's
//! directory, never the process CWD: a Windows service's CWD is
//! `System32`, which must never receive log files.

use std::path::PathBuf;

#[cfg(windows)] // only the Windows `install` command writes this out
pub const SAMPLE_CONFIG: &str = "\
# batterylog configuration. Keys are case-sensitive; # starts a comment.
# Sampling interval in seconds (default 60). Lower = more disk/battery,
# roughly linear: 10s produces ~6x the data of the 60s default.
interval_secs = 60

# Directory for daily CSV logs and sealed .csv.zst archives.
# Relative paths are relative to this config file's directory.
# Default: %ProgramData%\\BatteryLog on Windows, <exe-dir>/batterylog-data elsewhere.
# data_dir = logs

# zstd level used when sealing a finished day (1..19, default 3).
# Runs once per day on ~60 KB of CSV; even level 19 costs well under
# a second of CPU per day.
zstd_level = 3

# Flush (fsync) after every sample. Default false: one write() per
# sample into the OS page cache is enough -- the OS coalesces disk
# writes itself, and a power cut loses at most the last minutes of
# buffered lines. True costs a storage wake-up every sample.
sync_on_write = false
";

#[derive(Clone, Debug)]
pub struct Config {
    pub interval_secs: u64,
    /// Absolute (resolved) data directory.
    pub data_dir: PathBuf,
    pub zstd_level: i32,
    pub sync_on_write: bool,
}

impl Config {
    pub fn defaults() -> Config {
        Config {
            interval_secs: 60,
            data_dir: default_data_dir(),
            zstd_level: 3,
            sync_on_write: false,
        }
    }

    /// Load config. `explicit` (from `--config` or env) must exist if
    /// given -- silently falling back to defaults on a typo'd path
    /// would log to the wrong directory.
    pub fn load(explicit: Option<PathBuf>) -> Result<Config, String> {
        let explicit = explicit.or_else(|| {
            std::env::var_os("BATTERYLOG_CONFIG").map(PathBuf::from)
        });
        let path = match &explicit {
            Some(p) => {
                if !p.is_file() {
                    return Err(format!("config file not found: {}", p.display()));
                }
                Some(p.clone())
            }
            None => [exe_dir_config(), program_data_config()]
                .into_iter()
                .flatten()
                .find(|p| p.is_file()),
        };

        let mut cfg = Config::defaults();
        let Some(path) = path else {
            return Ok(cfg);
        };
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("reading {} : {e}", path.display()))?;
        let base = path
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."));
        parse_into(&text, &base, &mut cfg)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(cfg)
    }
}

fn parse_into(text: &str, base: &std::path::Path, cfg: &mut Config) -> Result<(), String> {
    for (i, raw) in text.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!("line {}: expected `key = value`", i + 1));
        };
        let (key, mut value) = (key.trim(), value.trim());
        if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
            value = &value[1..value.len() - 1];
        }
        match key {
            "interval_secs" => {
                let n: u64 = value
                    .parse()
                    .map_err(|_| format!("line {}: interval_secs must be a number", i + 1))?;
                if !(1..=86_400).contains(&n) {
                    return Err(format!(
                        "line {}: interval_secs must be in 1..=86400, got {n}",
                        i + 1
                    ));
                }
                cfg.interval_secs = n;
            }
            "data_dir" => {
                let p = PathBuf::from(value);
                cfg.data_dir = if p.is_absolute() { p } else { base.join(p) };
            }
            "zstd_level" => {
                let n: i32 = value.parse().map_err(|_| {
                    format!("line {}: zstd_level must be a number", i + 1)
                })?;
                if !(1..=19).contains(&n) {
                    return Err(format!(
                        "line {}: zstd_level must be in 1..=19, got {n}",
                        i + 1
                    ));
                }
                cfg.zstd_level = n;
            }
            "sync_on_write" => {
                cfg.sync_on_write = match value.to_ascii_lowercase().as_str() {
                    "true" | "yes" | "1" => true,
                    "false" | "no" | "0" => false,
                    _ => {
                        return Err(format!(
                            "line {}: sync_on_write must be true/false",
                            i + 1
                        ))
                    }
                };
            }
            other => return Err(format!("line {}: unknown key `{other}`", i + 1)),
        }
    }
    Ok(())
}

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn exe_dir_config() -> Option<PathBuf> {
    Some(exe_dir().join("batterylog.toml"))
}

fn program_data_config() -> Option<PathBuf> {
    std::env::var_os("ProgramData")
        .map(|d| PathBuf::from(d).join("BatteryLog").join("batterylog.toml"))
}

pub fn default_data_dir() -> PathBuf {
    #[cfg(windows)]
    if let Some(pd) = std::env::var_os("ProgramData") {
        return PathBuf::from(pd).join("BatteryLog");
    }
    exe_dir().join("batterylog-data")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_from(text: &str) -> Result<Config, String> {
        let mut cfg = Config::defaults();
        parse_into(text, std::path::Path::new("/base"), &mut cfg)?;
        Ok(cfg)
    }

    #[test]
    fn defaults_and_overrides() {
        let c = cfg_from("# comment\ninterval_secs = 300\nzstd_level = 7\n").unwrap();
        assert_eq!(c.interval_secs, 300);
        assert_eq!(c.zstd_level, 7);
        assert!(!c.sync_on_write);
        let c = cfg_from("sync_on_write = true\n").unwrap();
        assert!(c.sync_on_write);
    }

    #[test]
    fn relative_data_dir_resolves_against_config_dir() {
        let c = cfg_from("data_dir = logs\n").unwrap();
        assert_eq!(c.data_dir, PathBuf::from("/base/logs"));
        let c = cfg_from("data_dir = \"C:\\\\data\"\n").unwrap();
        assert!(c.data_dir.is_absolute());
    }

    #[test]
    fn rejects_bad_values() {
        assert!(cfg_from("interval_secs = 0\n").is_err());
        assert!(cfg_from("interval_secs = 999999\n").is_err());
        assert!(cfg_from("interval_secs = soon\n").is_err());
        assert!(cfg_from("zstd_level = 99\n").is_err());
        assert!(cfg_from("nonsense_key = 1\n").is_err());
        assert!(cfg_from("not an assignment\n").is_err());
    }
}
