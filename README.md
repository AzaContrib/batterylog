# batterylog

[![Build](https://github.com/AzaContrib/batterylog/actions/workflows/build.yml/badge.svg)](https://github.com/AzaContrib/batterylog/actions/workflows/build.yml)

A low-power Windows service that records battery history forever:
one sample per minute (configurable), append-only, in your local
`%ProgramData%\BatteryLog` directory. The service runs without a UI.
The optional desktop dashboard uses the system WebView2 runtime.

```
%ProgramData%\BatteryLog\
  2026-12-14.csv          <- today: appended to, one line per sample
  2026-12-13.csv.zst      <- finished days, sealed nightly
  2026-12-12.csv.zst
  batterylog.toml          <- config (written by `install`)
  errors.log               <- only written if something fails
```

## Download

Rolling latest build (refreshed by **Actions → Update → Run workflow**):

- [batterylog-setup.exe](https://github.com/AzaContrib/batterylog/releases/latest/download/batterylog-setup.exe) — dual-arch installer (x86_64 + ARM64, picks the native binary)
- [batterylog-x86_64.exe](https://github.com/AzaContrib/batterylog/releases/latest/download/batterylog-x86_64.exe) — standalone x86_64
- [batterylog-arm64.exe](https://github.com/AzaContrib/batterylog/releases/latest/download/batterylog-arm64.exe) — standalone ARM64

CI builds and tests on every push (`Build` workflow, artifacts attached
to the run); the `Update` workflow button publishes a new rolling
`latest` release. To build locally, see [Build](#build).

## Install (Windows)

Easiest: run `batterylog-setup.exe` (downloaded above or built by
`installer/build.sh`). It installs to `C:\Program Files\BatteryLog`,
registers and starts the service, creates Start-menu shortcuts
(Tray / Dashboard / Uninstall), autostarts the tray icon at logon,
and adds an Apps & features uninstall entry. Logs and config in
`%ProgramData%\BatteryLog` are kept on uninstall. Re-running setup
over an existing install upgrades in place: it stops and removes
the old service (wherever it was registered from), waits until it
is fully gone, then installs the new one.

Open **BatteryLog Tray** from Start after setup, or sign in again.
Setup does not launch the tray with administrator privileges. If the
WebView2 runtime is missing, interactive setup offers to open Microsoft's
runtime download page. Silent setup (`/S`) skips that prompt.

Manual alternative, from an elevated terminal with the exe in a
permanent location (the service registers that exact path):

```powershell
.\batterylog.exe install     # registers auto-start service "BatteryLog" (LocalSystem)
.\batterylog.exe start
.\batterylog.exe status
```

Then edit `%ProgramData%\BatteryLog\batterylog.toml` and
`.\batterylog.exe stop` / `start` to apply changes.
`.\batterylog.exe uninstall` removes the service; logs are kept.

No install needed for a quick look: `.\batterylog.exe run` runs in
the foreground until Ctrl-C.

## Tray and desktop dashboard

The tray icon shows only the rounded battery rate and `W` (no tile or
border), colored on a green→amber→red scale: **green at the 25th
percentile (q25), red at the 75th (q75)** of recorded **discharging**
power magnitudes over the past 30 days; sleep gaps have no samples,
and AC-idle 0 W / charging readings are excluded so they cannot pull
the low end towards zero. `--` appears when Windows reports no rate. The
quartiles are cached in the tray and refresh adaptively — every 15 s
while history is nearly empty, then 1 min / 5 min / 30 min as coverage
grows, and every 6 hours once a full 30-day window exists. The tray
samples the battery every 15 s and on power changes without writing
additional log rows.

Click once for charge, status, precise wattage and, while discharging,
time to 8% at the current rate. Right-click for service controls, the
logs folder, **Update BatteryLog**, or **Exit tray**. **Update
BatteryLog** checks the official GitHub release; if a newer build is
available it asks for confirmation, downloads the official installer
directly, and starts it with administrator approval (UAC) in silent
mode. The installer upgrades in place, preserves config/history, and
relaunches the tray for the signed-in user so the icon returns without
a logout. Nothing contacts GitHub unless you select the update item.
Closing the panel or tray leaves logging running.

Choose **View panel** or use the Start menu dashboard shortcut. From a
terminal, `batterylog.exe panel` opens the same Tauri window. No web
server runs in desktop mode. If the [WebView2](https://developer.microsoft.com/microsoft-edge/webview2/)
runtime is missing or cannot create the desktop window, BatteryLog
automatically opens the same dashboard in your default browser instead.
Startup diagnostics are written to `%LOCALAPPDATA%\BatteryLog\panel.log`.

- Select battery level, power or full-charge capacity to examine one trend
  at a time. The design adapts the [Open Design Modern guide](https://open-design.ai/plugins/design-system-modern/).
- The dashboard refreshes history automatically at the configured sampling
  interval while visible, pauses when hidden/minimized, and catches up on
  focus/restore. The current charge, power and status card updates live (about
  once a second while the panel is open), so plugging in a charger or a
  percent change appears immediately instead of waiting for the next sample.
- The chart's **Gaps** control switches between **Break** (leave
  unrecorded periods blank, default) and **Connect** (bridge the line
  across missing readings, including missing days in the capacity trend).
- Choose a time range, then drag across the chart to zoom into a shorter
  period. Scroll vertically to zoom, or scroll sideways on a trackpad
  (Shift+scroll also works) to pan across time while zoomed. Reset the zoom to
  restore the whole range. Stored samples are
  UTC, but the dashboard displays charts, tooltips and range labels in
  your computer's local timezone (with its zone abbreviation). Ranges
  end at the latest sample, with unrecorded time left blank.
- The discharge estimates use the trailing 1, 5 and 15 minutes of samples
  and show time to 8% at each average rate. Daily summaries are also available.

### Browser option

`batterylog.exe serve --open` serves the same offline UI on
`http://127.0.0.1:8787/` until Ctrl-C. The loopback server is not
authenticated: other processes on this computer can read history while
it runs. `GET /api/data.json?days=30` returns the raw records. Pass
`days=0` for all recorded history. `GET /api/live.json` returns the
current battery reading without touching the log. The desktop window and browser both
use embedded assets and require no CDN or external API.

## Configuration

Key=value file, `#` comments. Search order: `--config PATH`,
`$BATTERYLOG_CONFIG`, `<exe-dir>\batterylog.toml`,
`%ProgramData%\BatteryLog\batterylog.toml`, built-in defaults.
Relative `data_dir` resolves against the config file's directory
(a service's working directory is `System32` — never cwd-relative).

| key | default | meaning |
|---|---|---|
| `interval_secs` | `60` | Sample interval, 1–86400 s. Cost (CPU wakeups, disk, storage) scales ~linearly below 60 s. |
| `data_dir` | `%ProgramData%\BatteryLog` | Where CSV/Zstd logs live. |
| `zstd_level` | `3` | Sealing compression level, 1–19. Runs once per day on ~60 KB. |
| `sync_on_write` | `false` | fsync after every sample. Leave false (see below). |

## Data format

One CSV row per sample, header `timestamp_utc,percent_x10,ac_online,charging,discharging,rate_mw,capacity_mwh,full_charge_mwh,seconds_remaining`.

- **Timestamps are always UTC** (`2026-12-14T20:44:03Z`), derived
  from Unix time only. The OS timezone is never consulted, so
  travelling, DST changes, or timezone settings cannot shift,
  duplicate, or re-bucket records at the source. Days roll over at
  00:00 UTC. The desktop/browser dashboard converts timestamps to your
  local timezone for display; convert in your analysis tool if you want
  local days in exports.
- Empty field = the firmware/API didn't report that value (e.g. no
  battery, or `seconds_remaining` while on AC). Never a sentinel.
- `percent_x10` is percent ×10 (870 = 87.0%). `rate_mw` is the raw
  Windows `SYSTEM_BATTERY_STATE.Rate` in mW: **positive = charging,
  negative = discharging** (0 = idle/unknown). The dashboard negates
  it for display so discharge plots above zero.
- Suspended/asleep periods simply have no rows; the first sample
  after resume is taken immediately.
- If the system clock jumps backwards across midnight onto an
  already-sealed day, new rows go to `<date>.late.csv` instead of
  touching the archive.

Reading history:

```powershell
.\batterylog.exe cat C:\ProgramData\BatteryLog\2026-12-13.csv.zst   # built-in decompressor
zstd -d C:\ProgramData\BatteryLog\2026-12-13.csv.zst                # or any zstd tool
```

```python
import pandas as pd
df = pd.read_csv("2026-12-13.csv", parse_dates=["timestamp_utc"])
```

## Storage: CSV vs binary vs rolling zstd (measured)

Synthetic-but-realistic 31-day trace at 1 sample/min (31,146 samples;
~1,005/day with suspend gaps; charge/discharge blocks, activity-driven
rates, capacity fade — `bench/storage_bench.py`, fixed seed, re-runnable):

| format | 31 days | per 30-day month | per year |
|---|---:|---:|---:|
| Plain CSV (no roll) | 1.76 MB | 1.70 MB | 20.7 MB |
| Fixed 28-byte binary (no roll) | 0.87 MB | 0.84 MB | 10.3 MB |
| **CSV + zstd-3, sealed daily (shipped)** | **0.37 MB** | **0.36 MB** | **4.4 MB** |
| CSV + zstd-19, sealed daily | 0.22 MB | 0.21 MB | 2.5 MB |
| Binary + zstd-3, sealed daily | 0.25 MB | 0.24 MB | 3.0 MB |
| Binary + zstd-19, sealed daily | 0.23 MB | 0.23 MB | 2.7 MB |

Worst case (machine awake 24×7, 44,640 samples/31 d): plain CSV
2.52 MB/month, shipped format ≈0.52 MB/month.

**Decision:** binary is 2× smaller uncompressed, but zstd erases
that — its repeated timestamps/percent digits compress away, and at
level 19 CSV (0.22 MB) actually beats binary (0.23 MB). The absolute
stakes are tiny either way (~0.4 MB/month), so the shipped format
optimises for what matters: the hot file is plain append-only CSV
(grep-able, crash-tolerant — a torn last line loses one sample), and
finished days seal to standard `.csv.zst` readable by any zstd tool,
with each day independent (corruption can't spread across months).
Daily (not monthly) sealing measured *smaller* than monthly at
level 3 and bounds both the hot file and any loss to one day.

## Why it costs almost no battery

- **Parked, not polling.** Between samples the thread sleeps in a
  condvar wait for the full interval — zero CPU, and stop/resume/
  power events wake it instantly instead of a 1-second poll loop.
- **One `write()` per minute, no fsync.** Lines go to the OS page
  cache; the OS coalesces them into its own scheduled SSD flushes.
  `sync_on_write=false` (default) therefore costs no durability in
  practice, except that a power cut can lose the last minutes of
  buffered lines. An explicit sync happens on rollover and shutdown.
- **One open handle, no per-sample allocation.** The line is
  formatted into a reused buffer; the day's file is opened once.
- **Compression is amortised.** Sealing compresses ~60 KB once per
  day (milliseconds), streamed via temp-file + atomic rename.
- The sampler is two API calls (`GetSystemPowerStatus`,
  `CallNtPowerInformation(SystemBatteryState)`) — no WMI, no
  device enumeration, no event subscriptions to keep alive.

## Build

On Windows with the MSVC toolchain: `cargo build --release` →
`target\release\batterylog.exe`. Tauri includes the dashboard directly;
there is no Node or separate frontend build step.

For the dual-architecture installer on Linux, install `clang`, `llvm`,
`lld`, `nsis` and [cargo-xwin](https://github.com/rust-cross/cargo-xwin).
The first cross-build downloads Microsoft's CRT and SDK.

```bash
rustup target add x86_64-pc-windows-msvc aarch64-pc-windows-msvc
./installer/build.sh
# dist/batterylog-setup.exe and dist/batterylog-{x86_64,arm64}.exe
```

`cargo test --no-default-features` exercises the portable core and web
API without requiring a desktop environment. For local UI development on
Linux, install GTK 3 and WebKitGTK 4.1 development libraries and use
`cargo run -- panel --data-dir PATH` with an existing log directory.

## Limitations

- Reports the system/first battery as Windows aggregates it; no
  per-battery breakdown, voltage, or designed capacity (not exposed
  by `SystemBatteryState` without a fragile DeviceIoControl path).
- On ACPI-less VMs/desktops, battery columns are empty; AC state
  and timestamps are still recorded.
- Logs are local-only by design: no upload, no telemetry. A service
  running as LocalSystem writes to `%ProgramData%\BatteryLog`;
  read access follows that directory's ACLs (elevated shell or
  `batterylog.exe cat` as administrator if in doubt).
