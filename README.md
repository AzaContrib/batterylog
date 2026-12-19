# batterylog

[![Build](https://github.com/AzaContrib/batterylog/actions/workflows/build.yml/badge.svg)](https://github.com/AzaContrib/batterylog/actions/workflows/build.yml)

A low-power Windows service that records battery history forever:
one sample per minute (configurable), append-only, in your local
`%ProgramData%\BatteryLog` directory. One 1.8 MB `.exe`, no runtime
dependencies, no network.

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

## Tray icon

`batterylog.exe tray` (also autostarted by the installer) puts a
battery icon by the clock: fill level mirrors the latest charge
(amber <20%, red <10%), tooltip shows charge/status/service state.
Clicking the tray icon opens the dashboard panel (starts the local
dashboard server inside the tray process). Right-click menu:
**View panel**, grayed `BatteryLog v<version>`, Start/Stop service
(UAC prompt), **Open logs folder**, current service state,
**Exit tray**. Exiting the tray never stops the service.
Only one tray instance runs per session.

## Dashboard (browser UI)

```powershell
.\batterylog.exe serve            # http://127.0.0.1:8787/  (--port N, --open to launch the browser)
```

Shows stat cards (latest charge/status, samples, AC share,
full-charge capacity trend), a **Current discharge** table (average
discharge rate over the trailing 1 / 5 / 15 minutes and estimated
time to 8% charge at each of those rates), battery-level and
charge/discharge-rate charts, a full-charge-capacity wear trend, and
a daily summary table.
Range buttons: 1d / 7d / 30d / 90d / 1y / All. When the selected
range is longer than the recorded history, the chart x-axis still
spans the full range with the unrecorded left portion blank. Charts
are server-rendered SVG (points are down-sampled; hover for exact
samples) — no JavaScript framework, no CDN, works offline and with
JS disabled. `GET /api/data.json?days=30` serves the same records as
JSON. Data is re-read on every request, so refreshing shows the
latest minute.

`serve` binds `127.0.0.1` only (hardcoded), runs as the invoking
user — never as the SYSTEM service — and listens only while the
command runs (Ctrl-C stops it). Any local process can fetch it, the
same trust level as reading the log files directly; there is no
authentication because there is no network exposure.

### Why not Tauri?

| | Local web UI (shipped) | Tauri desktop app | Static HTML report |
|---|---|---|---|
| Extra install | none — same 1.8 MB exe | + WebView2 runtime (preinstalled on Win11, maybe not Win10), app bundle/installer, icon, updater plumbing | none |
| Build chain | `cargo build` (already required) | + Node/npm frontend toolchain, Tauri CLI, likely MSVC-only targets (no MinGW cross build) | `cargo build` |
| While idle | nothing running | nothing if closed; tray helper if you add one | nothing |
| Security surface | loopback port, only while running | IPC bridge, no port | none (a file) |
| Offline | yes | yes | yes |
| Appears when | you run `serve` (or `--open`) | icon click / auto-start if configured | you generate + open it |
| Cost to build here | std-only HTTP (713 lines incl. tests), tested headless | days of toolchain wrangling to gain a window border | trivial once the renderer exists |

For a read-mostly dashboard opened occasionally, Tauri buys a
native window and tray integration at the price of a second
toolchain and a runtime dependency. The shipped renderer is
deliberately structured (pure `handle()` routing core + data API)
so a future Tauri shell can wrap the same frontend if tray/auto-open
ever matter — the logger service itself stays untouched either way.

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
  duplicate, or re-bucket records. Days roll over at 00:00 UTC.
  Convert to local time in your analysis tool if you want local days.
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

On Windows: `cargo build --release` → `target\release\batterylog.exe`.

Cross-compile from Linux (MinGW-w64 required; config in
`.cargo/config.toml`):

```bash
rustup target add x86_64-pc-windows-gnu
cargo build --release --target x86_64-pc-windows-gnu
# -> target/x86_64-pc-windows-gnu/release/batterylog.exe (1.7 MB, single file)

# ARM64 (needs LLVM-MinGW on PATH; see installer/build.sh):
rustup target add aarch64-pc-windows-gnullvm
CC_aarch64_pc_windows_gnullvm=aarch64-w64-mingw32-clang \
CXX_aarch64_pc_windows_gnullvm=aarch64-w64-mingw32-clang++ \
AR_aarch64_pc_windows_gnullvm=aarch64-w64-mingw32-ar \
WINDRES=$PWD/tools/windres-aarch64.sh \
RUSTFLAGS="-C linker=$PWD/tools/linker-aarch64.py" \
  cargo build --release --target aarch64-pc-windows-gnullvm
# -> target/aarch64-pc-windows-gnullvm/release/batterylog.exe (native ARM64)
```

Installer (`dist/batterylog-setup.exe`, ~1.1 MB) via NSIS — needs
`makensis` (NSIS 3.x) and LLVM-MinGW. It is dual-arch: it embeds both
binaries, detects x86_64 vs ARM64 (including under WOW64), and
installs the native one; on ARM64 the old x86_64 install is replaced
in place (no more emulation):

```bash
./installer/build.sh         # builds both arches + makensis installer/batterylog.nsi
# -> dist/batterylog-setup.exe + dist/batterylog-{x86_64,arm64}.exe
```

CI (`.github/workflows/build.yml`) runs `cargo test` and builds both
Windows arches + the dual-arch installer on every push and PR, uploading
the three `.exe`s as run artifacts. `.github/workflows/update.yml`
(the **Update** button under Actions) rebuilds the same three files and
republishes the rolling `latest` release.

`cargo test` runs the portable core (time conversion, config
parsing, append/roll/seal, stop-signal) on any OS. The Windows-only
code is type-checked by the cross build and was smoke-run under Wine
(battery fields degrade gracefully when no battery is present).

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
