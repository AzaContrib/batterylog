#!/usr/bin/env python3
"""Measure 31 days @ 1 sample/min in: plain CSV, fixed 28B binary,
CSV+zstd, binary+zstd -- rolled daily vs monthly.

Trace is synthetic but shaped like a real laptop: multi-hour
discharge/charge blocks, activity changes every 0.5-3 h (rate jumps
5-30 W), overnight suspend gaps (no samples), slow capacity fade.
Percent is derived from remaining capacity and rate from the activity
level, so fields correlate the way real firmware data does (that
correlation is exactly what zstd exploits, hence synthetic noise matters).
Seed is fixed: re-running reproduces the README table.
"""
import random, struct, subprocess, sys, tempfile, os
from datetime import datetime, timedelta, timezone

rng = random.Random(20261214)
DAYS = 31
INTERVAL_S = 60
START = datetime(2026, 11, 1, tzinfo=timezone.utc)

FULL_MWH = 70_000
DESIGNED_MWH = 80_000

def voltage_mv(pct_x10):
    # 3S pack parabola-ish: 11.0V empty -> 12.6V full
    p = pct_x10 / 1000.0
    return int(11000 + 1600 * p - 200 * p * p + rng.gauss(0, 8))

rows = []          # dicts
capacity = 0.62 * FULL_MWH
t = START
end = START + timedelta(days=DAYS)
activity_w = rng.choice([6, 10, 15])
ac = False
# day-type schedule: some days mostly plugged, some mostly away
day_plugged = [rng.random() < 0.35 for _ in range(DAYS)]
next_switch = t + timedelta(minutes=rng.randint(30, 180))
next_suspend = t + timedelta(hours=rng.randint(6, 20))
suspended_until = None

while t < end:
    if suspended_until is not None:
        if t >= suspended_until:
            suspended_until = None
        else:
            t += timedelta(seconds=INTERVAL_S); continue
    if t >= next_switch:
        next_switch = t + timedelta(minutes=rng.randint(30, 180))
        activity_w = rng.choice([5, 7, 10, 14, 20, 28])
        plugged_today = day_plugged[(t - START).days]
        ac = rng.random() < (0.8 if plugged_today else 0.15)
        if rng.random() < 0.06:      # overnight-ish suspend gap 1-8h
            suspended_until = t + timedelta(minutes=rng.randint(60, 480))
    if t >= next_suspend:
        next_suspend = t + timedelta(hours=rng.randint(10, 26))
        if rng.random() < 0.5:
            suspended_until = t + timedelta(minutes=rng.randint(120, 540))

    noise = rng.gauss(0, 0.35)
    # rate_mw convention matches the shipped logger (raw Windows Rate):
    # positive = charging, negative = discharging, 0 = idle/on AC not charging.
    if ac:
        charge_w = 38 - activity_w * 0.4 + noise
        charge_mw = int(max(0, charge_w) * 1000) if capacity < 0.995 * FULL_MWH else int(rng.gauss(0, 60))
        rate_mw = charge_mw
        capacity += charge_mw / 1000 * INTERVAL_S / 3600
        charging, discharging = (1, 0) if charge_mw > 200 else (0, 0)
        secs_rem = int((FULL_MWH - capacity) / max(charge_mw, 1) * 3600) if charge_mw > 200 else 4294967295
    else:
        discharge_w = activity_w + noise
        rate_mw = -int(discharge_w * 1000)
        capacity -= discharge_w * INTERVAL_S / 3600
        charging, discharging = 0, 1
        secs_rem = int(capacity / max(discharge_w, 0.1) * 3600)
    capacity = min(max(capacity, 0.04 * FULL_MWH), FULL_MWH)
    # force a charge block if nearly empty (user plugs in)
    if not ac and capacity < 0.10 * FULL_MWH:
        ac = True; next_switch = t + timedelta(minutes=rng.randint(90, 300))

    pct_x10 = int(round(capacity / FULL_MWH * 1000))
    rows.append(dict(
        ts=t, percent_x10=pct_x10, ac=int(ac), charging=charging,
        discharging=discharging, rate_mw=rate_mw,
        voltage_mv=voltage_mv(pct_x10), capacity_mwh=int(capacity),
        full_charge_mwh=FULL_MWH, designed_mwh=DESIGNED_MWH,
        secs_remaining=min(secs_rem, 4294967295)))
    t += timedelta(seconds=INTERVAL_S)

print(f"samples: {len(rows)} over {DAYS}d (suspend gaps included); "
      f"mean {len(rows)/DAYS:.0f}/day")

HDR = "timestamp_utc,percent_x10,ac_online,charging,discharging,rate_mw,capacity_mwh,full_charge_mwh,seconds_remaining\n"
def csv_bytes(rs):
    out = [HDR]
    for r in rs:
        secs = "" if r['secs_remaining'] == 4294967295 else str(r['secs_remaining'])
        out.append(f"{r['ts'].strftime('%Y-%m-%dT%H:%M:%SZ')},{r['percent_x10']},{r['ac']},"
                   f"{r['charging']},{r['discharging']},{r['rate_mw']},"
                   f"{r['capacity_mwh']},{r['full_charge_mwh']},{secs}\n")
    return "".join(out).encode()

BIN = struct.Struct("<QIIiHBBI")  # ts,cap,full,rate,pct,flags,pad,secs = 28B
assert BIN.size == 28, BIN.size
def bin_bytes(rs):
    out = bytearray()
    for r in rs:
        flags = r['ac'] | r['charging'] << 1 | r['discharging'] << 2
        out += BIN.pack(int(r['ts'].timestamp()), r['capacity_mwh'], r['full_charge_mwh'],
                        r['rate_mw'], r['percent_x10'], flags, 0,
                        r['secs_remaining'])
    return bytes(out)

def zstd(data: bytes, level: int) -> bytes:
    p = subprocess.run(["zstd", "-q", "-f", f"-{level}", "-c"], input=data,
                       capture_output=True, check=True)
    return p.stdout

csv_all, bin_all = csv_bytes(rows), bin_bytes(rows)
by_day = {}
for r in rows: by_day.setdefault(r['ts'].date(), []).append(r)

def rollup(fn, level=None):
    total = 0
    for day in sorted(by_day):
        d = fn(by_day[day])
        total += len(zstd(d, level)) if level else len(d)
    return total

def fmt(n): return f"{n:>10,} B  {n/1e6:6.2f} MB  {n/len(rows):5.1f} B/rec"

print(f"{'format':34} {'31 days':>22}  per-month(30d)  per-year")
def show(name, n31):
    print(f"{name:34} {fmt(n31)}  {n31*30/31/1e6:6.2f} MB      {n31*365/31/1e6:7.1f} MB")

show("CSV plain (no roll)", len(csv_all))
show("Binary 28B plain (no roll)", len(bin_all))
show("CSV+zstd-3 monthly roll", len(zstd(csv_all, 3)))
show("CSV+zstd-3 daily roll", rollup(csv_bytes, 3))
show("CSV+zstd-19 monthly roll", len(zstd(csv_all, 19)))
show("CSV+zstd-19 daily roll", rollup(csv_bytes, 19))
show("Binary+zstd-3 monthly roll", len(zstd(bin_all, 3)))
show("Binary+zstd-3 daily roll", rollup(bin_bytes, 3))
show("Binary+zstd-19 monthly roll", len(zstd(bin_all, 19)))
show("Binary+zstd-19 daily roll", rollup(bin_bytes, 19))

# what a single day of each sealed format costs (file count sanity)
d0 = sorted(by_day)[0]
print(f"\none day: csv={len(csv_bytes(by_day[d0])):,}B "
      f"csv.zst@3={len(zstd(csv_bytes(by_day[d0]),3)):,}B "
      f"bin.zst@3={len(zstd(bin_bytes(by_day[d0]),3)):,}B "
      f"(+~30-60B zstd frame overhead/file)")
print(f"at a 10s interval instead (6x samples, same awake hours): "
      f"csv~{len(csv_all)*6/1e6:.1f}MB csv.zst@3~{len(zstd(csv_all,3))*6/1e6:.1f}MB (linear)")
print(f"10s interval, 31d: samples={len(rows)*6:,}")
