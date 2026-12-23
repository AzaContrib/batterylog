import { loadDashboard, loadLive } from './data.js';
import { mountChart } from './chart.js';

const DAYS = [1, 7, 30, 90, 365, 0];
const METRICS = {
  level: 'Charge level',
  power: 'Power',
  capacity: 'Capacity',
};
const MONTHS = [
  'Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun',
  'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec',
];

const $ = (id) => document.getElementById(id);

const dom = {
  hero: $('hero'),
  statusLabel: $('status-label'),
  statusNote: $('status-note'),
  level: $('level'),
  levelValue: $('level-value'),
  levelUnit: $('level-unit'),
  capacityLine: $('capacity-line'),
  meter: $('meter'),
  meterFill: $('meter-fill'),
  powerVital: $('power-vital'),
  powerValue: $('power-value'),
  powerUnit: $('power-unit'),
  powerNote: $('power-note'),
  etaVital: $('eta-vital'),
  etaLabel: $('eta-label'),
  etaValue: $('eta-value'),
  etaNote: $('eta-note'),
  estimates: $('estimates'),
  historySub: $('history-sub'),
  rangeControl: $('range-control'),
  metricControl: $('metric-control'),
  gapsControl: $('gaps-control'),
  chartHost: $('chart-host'),
  chartEmpty: $('chart-empty'),
  chartEmptyTitle: $('chart-empty-title'),
  chartEmptyNote: $('chart-empty-note'),
  chartEmptyAction: $('chart-empty-action'),
  chartCaption: $('chart-caption'),
  summaryHint: $('summary-hint'),
  summaryGrid: $('summary-grid'),
  summaryEmpty: $('summary-empty'),
  dailyHint: $('daily-hint'),
  dailyWrap: $('daily-wrap'),
  dailyBody: $('daily-body'),
  dailyEmpty: $('daily-empty'),
  notice: $('notice'),
  noticeTitle: $('notice-title'),
  noticeDetail: $('notice-detail'),
  noticeRetry: $('notice-retry'),
  lastSample: $('last-sample'),
  refresh: $('refresh'),
  intervalNote: $('interval-note'),
};

const estimateNodes = dom.estimates.querySelectorAll('.estimate');
const rangeButtons = [...dom.rangeControl.querySelectorAll('button[data-days]')];
const metricButtons = dom.metricControl.querySelectorAll('button[data-metric]');
const gapButtons = dom.gapsControl.querySelectorAll('button[data-gaps]');
const countFormat = new Intl.NumberFormat();
const sampleFormat = new Intl.DateTimeFormat('en-GB', {
  day: 'numeric', month: 'short', year: 'numeric',
  hour: '2-digit', minute: '2-digit', timeZoneName: 'short',
});

const requestedDays = Number(new URLSearchParams(location.search).get('days') ?? 7);
let currentDays = DAYS.includes(requestedDays) ? requestedDays : 7;
let currentMetric = 'level';
let connectGaps = false;
let currentData = null;
let inFlight = false;
let requestSeq = 0;
let lastAttemptAt = 0;
let refreshTimer = 0;
let liveLatest = null;
let liveInFlight = false;
let livePollTimer = 0;
let liveUsesEvents = false;
const chart = mountChart(dom.chartHost);

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

const isNum = (v) => typeof v === 'number' && Number.isFinite(v);

function rangeText(days) {
  if (days === 0) return 'all recorded history';
  if (days === 1) return 'last 24 hours';
  return `last ${days} days`;
}

function metricLabel() {
  return METRICS[currentMetric] || METRICS.level;
}

function fmtCount(n) {
  return isNum(n) ? countFormat.format(n) : '—';
}

function fmtPctX10(x10) {
  const pct = x10 / 10;
  return Number.isInteger(pct) ? String(pct) : pct.toFixed(1);
}

function fmtWattsValue(watts) {
  const a = Math.abs(watts);
  if (a >= 100) return countFormat.format(Math.round(a));
  if (a > 0 && a < 0.05) return '<0.1';
  return a.toFixed(1);
}

function fmtWh(mwh, { signed = false } = {}) {
  const sign = signed ? (mwh > 0 ? '+' : mwh < 0 ? '−' : '') : '';
  const wh = Math.abs(mwh) / 1000;
  if (wh >= 1000) return `${sign}${(wh / 1000).toFixed(2)} kWh`;
  if (wh > 0 && wh < 0.05) return signed ? '0.0 Wh' : '<0.1 Wh';
  return `${sign}${wh.toFixed(1)} Wh`;
}

function fmtDurationHours(hours) {
  if (hours === 0) return 'Now';
  const totalMin = Math.round(hours * 60);
  if (totalMin < 1) return '<1m';
  if (totalMin < 60) return `${totalMin}m`;
  const days = Math.floor(totalMin / 1440);
  if (days >= 2) {
    const h = Math.floor((totalMin % 1440) / 60);
    return h ? `${days}d ${h}h` : `${days}d`;
  }
  const h = Math.floor(totalMin / 60);
  const m = totalMin % 60;
  return m ? `${h}h ${String(m).padStart(2, '0')}m` : `${h}h`;
}

function fmtDurationSeconds(seconds) {
  if (seconds < 60) return `${Math.max(1, Math.round(seconds))}s`;
  return fmtDurationHours(seconds / 3600);
}

function fmtShare(share) {
  if (!isNum(share)) return '—';
  const clamped = Math.max(0, Math.min(1, share));
  const pct = Math.round(clamped * 100);
  if (clamped > 0 && pct === 0) return '<1%';
  return `${pct}%`;
}

function fmtInterval(sec) {
  if (sec >= 3600 && sec % 3600 === 0) {
    const h = sec / 3600;
    return `${h} ${h === 1 ? 'hour' : 'hours'}`;
  }
  if (sec >= 60) {
    const m = sec / 60;
    return `${Number.isInteger(m) ? m : m.toFixed(1)} min`;
  }
  return `${sec} s`;
}

function fmtDailyDate(dateStr) {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(String(dateStr));
  if (!m) return String(dateStr);
  const month = MONTHS[Number(m[2]) - 1];
  if (!month) return String(dateStr);
  return `${Number(m[3])} ${month} ${m[1]}`;
}

function fmtWindow(startSec, endSec) {
  if (!isNum(startSec) || !isNum(endSec)) return '';
  const s = new Date(startSec * 1000);
  const e = new Date(endSec * 1000);
  if (Number.isNaN(s.getTime()) || Number.isNaN(e.getTime())) return '';
  const sd = `${s.getDate()} ${MONTHS[s.getMonth()]}`;
  const ed = `${e.getDate()} ${MONTHS[e.getMonth()]}`;
  const sy = s.getFullYear();
  const ey = e.getFullYear();
  if (sy === ey && sd === ed) return `${sd} ${ey}`;
  if (sy === ey) return `${sd} – ${ed} ${ey}`;
  return `${sd} ${sy} – ${ed} ${ey}`;
}

function errorMessage(err) {
  const raw = err && typeof err.message === 'string' && err.message
    ? err.message
    : String(err || 'Unknown error');
  const clean = raw.replace(/\s+/g, ' ').trim();
  return clean.length > 200 ? `${clean.slice(0, 197)}…` : clean;
}

function setText(node, text) {
  if (node && node.textContent !== text) node.textContent = text;
}

// ---------------------------------------------------------------------------
// Hero: charge, status, power, ETA
// ---------------------------------------------------------------------------

function statusInfo(latest) {
  if (!latest) return { state: 'unknown', label: 'No recent sample', note: '' };
  const pct = isNum(latest.percent_x10) ? latest.percent_x10 / 10 : null;
  const ac = latest.ac_online === true;
  const charging = latest.charging === true;
  const discharging = latest.discharging === true;
  const full = pct != null && pct >= 99.5;

  if (charging && ac) return { state: 'charging', label: 'Charging', note: 'on AC' };
  if (charging) return { state: 'charging', label: 'Charging', note: '' };
  if (ac && full) return { state: 'plugged', label: 'Fully charged', note: 'on AC' };
  if (ac) return { state: 'plugged', label: 'Plugged in', note: '' };
  if (discharging) return { state: 'discharging', label: 'On battery', note: '' };
  if (latest.ac_online === false) {
    return { state: 'idle', label: full ? 'Fully charged' : 'On battery', note: full ? '' : 'not discharging' };
  }
  return { state: 'idle', label: full ? 'Fully charged' : 'Battery status', note: '' };
}

function renderHero(data) {
  const latest = data ? data.latest : null;

  const status = statusInfo(latest);
  dom.hero.dataset.state = status.state;
  setText(dom.statusLabel, status.label);
  setText(dom.statusNote, status.note);

  const pctX10 = latest && isNum(latest.percent_x10) ? latest.percent_x10 : null;
  if (pctX10 != null) {
    const pctText = fmtPctX10(pctX10);
    setText(dom.levelValue, pctText);
    dom.levelUnit.hidden = false;
    dom.level.classList.remove('is-missing');
    dom.level.setAttribute('aria-label', `Charge level ${pctText} percent`);

    const clamped = Math.max(0, Math.min(100, pctX10 / 10));
    dom.meter.hidden = false;
    dom.meter.setAttribute('aria-valuenow', String(Math.round(clamped * 10) / 10));
    dom.meter.setAttribute('aria-valuetext', `${pctText} percent`);
    dom.meterFill.style.width = `${clamped}%`;
  } else {
    setText(dom.levelValue, '—');
    dom.levelUnit.hidden = true;
    dom.level.classList.add('is-missing');
    dom.level.setAttribute('aria-label', 'Charge level unavailable');
    dom.meter.hidden = true;
    dom.meter.removeAttribute('aria-valuenow');
    dom.meter.removeAttribute('aria-valuetext');
    dom.meterFill.style.width = '0%';
  }

  const cap = latest && isNum(latest.capacity_mwh) ? latest.capacity_mwh : null;
  const fullCap = latest && isNum(latest.full_charge_mwh) ? latest.full_charge_mwh : null;
  let capLine;
  if (!latest) {
    capLine = data ? 'No battery reading in this range.' : 'Battery history could not be loaded.';
  } else if (cap != null && fullCap != null) {
    capLine = `${fmtWh(cap)} of ${fmtWh(fullCap)} capacity`;
  } else if (cap != null) {
    capLine = `${fmtWh(cap)} remaining charge`;
  } else if (fullCap != null) {
    capLine = `Full charge capacity ${fmtWh(fullCap)}`;
  } else {
    capLine = 'Capacity not reported';
  }
  setText(dom.capacityLine, capLine);

  // Power (raw rate_mw is negative while discharging)
  const rate = latest && isNum(latest.rate_mw) ? latest.rate_mw : null;
  if (rate != null) {
    setText(dom.powerValue, fmtWattsValue(rate / 1000));
    dom.powerUnit.hidden = false;
    dom.powerVital.classList.remove('is-missing');
    let note;
    if (rate < 0) note = 'Discharging';
    else if (rate > 0) note = 'Charging';
    else if (latest.ac_online === true) note = 'Idle on AC';
    else if (latest.ac_online === false) note = 'Idle on battery';
    else note = 'No flow';
    setText(dom.powerNote, note);
  } else {
    setText(dom.powerValue, '—');
    dom.powerUnit.hidden = true;
    dom.powerVital.classList.add('is-missing');
    setText(dom.powerNote, latest ? 'Not reported' : 'Unavailable');
  }

  // Windows only supplies remaining runtime on discharge. When plugged
  // in, show energy headroom instead of implying a time-to-full report.
  const plugged = latest?.ac_online && !latest.discharging;
  const seconds = latest?.seconds_remaining;
  const available = plugged ? cap != null && fullCap != null : seconds > 0;
  setText(dom.etaLabel, plugged ? 'To full' : 'Time remaining');
  setText(dom.etaValue, available
    ? (plugged ? fmtWh(Math.max(0, fullCap - cap)) : fmtDurationSeconds(seconds))
    : '—');
  dom.etaVital.classList.toggle('is-missing', !available);
  setText(dom.etaNote, available ? (plugged ? 'Charge needed' : 'Windows estimate') : 'Not reported');

  const timestamp = latest?.timestamp_utc;
  setText(dom.lastSample, timestamp
    ? `Last sample ${sampleFormat.format(new Date(timestamp))}`
    : 'No samples recorded');
  dom.lastSample.title = timestamp ?? '';
}

// Projections
// ---------------------------------------------------------------------------

function renderEstimates(data) {
  const list = data ? data.estimates : [];
  const byMinutes = new Map();
  for (const est of list) {
    if (isNum(est.minutes)) byMinutes.set(est.minutes, est);
  }
  const latest = data ? data.latest : null;
  const notDischarging = !!(latest
    && latest.ac_online === true
    && (!isNum(latest.rate_mw) || latest.rate_mw >= 0));

  for (const li of estimateNodes) {
    const minutes = Number(li.dataset.minutes);
    const est = byMinutes.get(minutes);
    const valueEl = li.querySelector('[data-estimate="value"]');
    const noteEl = li.querySelector('[data-estimate="note"]');
    if (!valueEl || !noteEl) continue;

    const hours = !notDischarging && est && isNum(est.hours) && est.hours >= 0 ? est.hours : null;
    const watts = est && isNum(est.watts) ? est.watts : null;

    if (hours != null) {
      setText(valueEl, fmtDurationHours(hours));
      valueEl.classList.remove('is-missing');
      setText(noteEl, watts != null ? `${fmtWattsValue(watts)} W average` : 'Discharge projection');
      li.title = `${minutes} minute average${watts != null ? ` at ${fmtWattsValue(watts)} W` : ''}: ${fmtDurationHours(hours)}`;
    } else {
      setText(valueEl, '—');
      valueEl.classList.add('is-missing');
      let note;
      if (!data) note = 'Unavailable';
      else if (notDischarging) note = 'Not discharging';
      else if (watts != null) note = `${fmtWattsValue(watts)} W average`;
      else note = 'Insufficient data';
      setText(noteEl, note);
      li.removeAttribute('title');
    }
  }
}

// ---------------------------------------------------------------------------
// History meta + chart overlay
// ---------------------------------------------------------------------------

function renderHistoryMeta() {
  const range = rangeText(currentDays);
  setText(dom.historySub, 'Drag to zoom · Esc to reset');
  setText(dom.chartCaption, `Battery ${metricLabel().toLowerCase()} over the ${range}.`);
}

function showChartEmpty(title, note, actionLabel = '') {
  setText(dom.chartEmptyTitle, title);
  setText(dom.chartEmptyNote, note);
  if (actionLabel) {
    setText(dom.chartEmptyAction, actionLabel);
    dom.chartEmptyAction.hidden = false;
  } else {
    dom.chartEmptyAction.hidden = true;
  }
  dom.chartEmpty.hidden = false;
}

function showLoadingOverlay() {
  showChartEmpty('Loading history…', `Fetching the ${rangeText(currentDays)}.`);
}

function showRangeEmpty() {
  if (currentDays === 0) {
    showChartEmpty(
      'No history recorded yet',
      'Samples will appear here as BatteryLog records them.',
    );
  } else {
    showChartEmpty(
      'No samples in this range',
      `No readings were recorded in the ${rangeText(currentDays)}.`,
      'View all history',
    );
  }
}

function showChartError() {
  showChartEmpty(
    'History unavailable',
    'Battery history could not be loaded for this range.',
  );
}

function renderChart(data) {
  if (data.points.length === 0) {
    showRangeEmpty();
    return;
  }
  chart.update(data, currentMetric, { connectGaps });
  dom.chartEmpty.hidden = true;
}

// ---------------------------------------------------------------------------
// Summary statistics
// ---------------------------------------------------------------------------

function statNode({ label, value, sub, missing = false }) {
  const wrap = document.createElement('div');
  wrap.className = 'stat';

  const dt = document.createElement('dt');
  dt.textContent = label;

  const dd = document.createElement('dd');
  const valueEl = document.createElement('span');
  valueEl.className = missing ? 'stat-value is-missing' : 'stat-value';
  valueEl.textContent = value;
  dd.append(valueEl);

  if (sub) {
    const subEl = document.createElement('span');
    subEl.className = 'stat-sub';
    subEl.textContent = sub;
    dd.append(subEl);
  }

  wrap.append(dt, dd);
  return wrap;
}

function renderSummary(data) {
  if (!data) {
    dom.summaryGrid.hidden = true;
    dom.summaryGrid.replaceChildren();
    dom.summaryEmpty.hidden = false;
    setText(dom.summaryEmpty, 'Statistics are unavailable right now.');
    setText(dom.summaryHint, 'Unavailable');
    dom.summaryHint.removeAttribute('title');
    return;
  }

  if (!data.samples) {
    dom.summaryGrid.hidden = true;
    dom.summaryGrid.replaceChildren();
    dom.summaryEmpty.hidden = false;
    setText(dom.summaryEmpty, 'No statistics for this range.');
    setText(dom.summaryHint, 'No data');
    dom.summaryHint.removeAttribute('title');
    return;
  }

  const stats = [];

  // Samples
  const interval = data.interval;
  stats.push({
    label: 'Samples',
    value: fmtCount(data.samples),
    sub: interval != null ? `recorded every ${fmtInterval(interval)}` : 'in this range',
  });

  // Time on AC
  if (data.ac_share != null) {
    stats.push({
      label: 'Time on AC',
      value: fmtShare(data.ac_share),
      sub: 'of recorded samples',
    });
  } else {
    stats.push({ label: 'Time on AC', value: '—', sub: 'not reported', missing: true });
  }

  // Full charge capacity trend
  const firstFull = data.full_first_mwh;
  const lastFull = data.full_last_mwh;
  const currentFull = lastFull ?? firstFull;
  if (currentFull != null) {
    let sub;
    if (firstFull != null && lastFull != null) {
      const delta = lastFull - firstFull;
      sub = Math.abs(delta) < 1 ? 'steady across range' : `${fmtWh(delta, { signed: true })} since start`;
    } else if (firstFull != null) {
      sub = 'at start of range';
    } else {
      sub = 'latest reading';
    }
    stats.push({ label: 'Full charge capacity', value: fmtWh(currentFull), sub });
  } else {
    stats.push({ label: 'Full charge capacity', value: '—', sub: 'not reported', missing: true });
  }

  // Observed charge level range
  let lo = null;
  let hi = null;
  for (const row of data.daily) {
    if (isNum(row.min_pct)) lo = lo == null ? row.min_pct : Math.min(lo, row.min_pct);
    if (isNum(row.max_pct)) hi = hi == null ? row.max_pct : Math.max(hi, row.max_pct);
  }
  if (lo != null && hi != null) {
    const same = lo === hi;
    stats.push({
      label: 'Charge range',
      value: same ? `${fmtPctX10(lo)}%` : `${fmtPctX10(lo)}% – ${fmtPctX10(hi)}%`,
      sub: same ? 'constant level' : 'lowest to highest',
    });
  } else {
    stats.push({ label: 'Charge range', value: '—', sub: 'not reported', missing: true });
  }

  dom.summaryGrid.replaceChildren(...stats.map(statNode));
  dom.summaryGrid.hidden = false;
  dom.summaryEmpty.hidden = true;

  const windowStr = fmtWindow(data.start, data.end);
  const count = `${fmtCount(data.samples)} ${data.samples === 1 ? 'sample' : 'samples'}`;
  const hint = windowStr ? `${count} · ${windowStr}` : count;
  setText(dom.summaryHint, hint);
  dom.summaryHint.title = hint;
}

// ---------------------------------------------------------------------------
// Daily history
// ---------------------------------------------------------------------------

function dailyRow(row) {
  const tr = document.createElement('tr');

  const addCell = (text, { title = '', className = '' } = {}) => {
    const td = document.createElement('td');
    td.textContent = text;
    if (title) td.title = title;
    if (className) td.className = className;
    tr.append(td);
  };

  addCell(fmtDailyDate(row.date), { title: row.date, className: 'cell-date' });

  const min = isNum(row.min_pct) ? row.min_pct : null;
  const max = isNum(row.max_pct) ? row.max_pct : null;
  let levelRange = '—';
  if (min != null && max != null) {
    levelRange = min === max ? `${fmtPctX10(min)}%` : `${fmtPctX10(min)}–${fmtPctX10(max)}%`;
  } else if (max != null) levelRange = `${fmtPctX10(max)}%`;
  else if (min != null) levelRange = `${fmtPctX10(min)}%`;
  addCell(levelRange, { title: 'Lowest to highest charge level' });

  addCell(fmtCount(row.samples));
  addCell(isNum(row.capacity_delta_mwh) ? fmtWh(row.capacity_delta_mwh, { signed: true }) : '—', {
    title: 'Last capacity minus first capacity',
  });
  addCell(isNum(row.avg_discharge_mw) ? `${fmtWattsValue(row.avg_discharge_mw / 1000)} W` : '—', {
    title: 'Average discharge power',
  });
  addCell(isNum(row.avg_charge_mw) ? `${fmtWattsValue(row.avg_charge_mw / 1000)} W` : '—', {
    title: 'Average charge power',
  });

  const shares = [];
  if (isNum(row.charging_share)) shares.push(`charging ${fmtShare(row.charging_share)}`);
  if (isNum(row.discharging_share)) shares.push(`discharging ${fmtShare(row.discharging_share)}`);
  addCell(fmtShare(row.ac_share), { title: shares.join(' · ') });

  addCell(isNum(row.full_charge_mwh) ? fmtWh(row.full_charge_mwh) : '—', {
    title: 'Reported full charge capacity',
  });

  return tr;
}

function renderDaily(data) {
  if (!data) {
    dom.dailyBody.replaceChildren();
    dom.dailyWrap.hidden = true;
    dom.dailyEmpty.hidden = false;
    setText(dom.dailyEmpty, 'Daily summaries are unavailable right now.');
    setText(dom.dailyHint, 'Unavailable');
    dom.dailyHint.removeAttribute('title');
    return;
  }

  const rows = data.daily;
  if ($('daily-details').open) dom.dailyBody.replaceChildren(...rows.map(dailyRow).reverse());

  const hasRows = rows.length > 0;
  dom.dailyWrap.hidden = !hasRows;
  dom.dailyEmpty.hidden = hasRows;
  if (!hasRows) {
    setText(dom.dailyEmpty, 'No daily summaries for this range.');
    setText(dom.dailyHint, 'No data');
    dom.dailyHint.removeAttribute('title');
    return;
  }

  const oldest = fmtDailyDate(rows[0].date);
  const newest = fmtDailyDate(rows[rows.length - 1].date);
  const hint = rows.length === 1 ? oldest : `${rows.length} days · ${oldest} – ${newest}`;
  setText(dom.dailyHint, hint);
  dom.dailyHint.title = hint;
}

// ---------------------------------------------------------------------------
// Footer, notice, unavailable state
// ---------------------------------------------------------------------------

function renderFooter(data) {
  if (data && data.interval != null) {
    setText(dom.intervalNote, `Readings are recorded every ${fmtInterval(data.interval)}. Refreshes automatically.`);
  } else if (data) {
    setText(dom.intervalNote, 'Readings are recorded locally.');
  }
}

function showNotice(title, detail) {
  setText(dom.noticeTitle, title);
  setText(dom.noticeDetail, detail);
  dom.notice.hidden = false;
}

function clearNotice() {
  if (!dom.notice.hidden) dom.notice.hidden = true;
}

function renderUnavailable() {
  renderHero(null);
  renderEstimates(null);
  renderSummary(null);
  renderDaily(null);
  setText(dom.lastSample, 'Unable to load battery data');
  delete dom.lastSample.dataset.sample;
  dom.lastSample.removeAttribute('title');
  setText(dom.intervalNote, 'Readings are recorded locally.');
}

// ---------------------------------------------------------------------------
// Selection controls
// ---------------------------------------------------------------------------

function syncPressed() {
  for (const btn of rangeButtons) {
    btn.setAttribute('aria-pressed', String(Number(btn.dataset.days) === currentDays));
  }
  for (const btn of metricButtons) {
    btn.setAttribute('aria-pressed', String(btn.dataset.metric === currentMetric));
  }
  for (const btn of gapButtons) {
    btn.setAttribute('aria-pressed', String((btn.dataset.gaps === 'connect') === connectGaps));
  }
}

function setConnectGaps(value) {
  if (connectGaps === value) {
    syncPressed();
    return;
  }
  connectGaps = value;
  syncPressed();
  if (currentData) renderChart(currentData);
}

function setRange(days) {
  if (!DAYS.includes(days)) return;
  if (days === currentDays) {
    syncPressed();
    return;
  }
  currentDays = days;
  chart.reset();
  currentData = null;
  syncPressed();
  renderHistoryMeta();
  showLoadingOverlay();
  load();
}

function setMetric(metric) {
  if (!(metric in METRICS)) return;
  if (metric === currentMetric) {
    syncPressed();
    return;
  }
  currentMetric = metric;
  syncPressed();
  renderHistoryMeta();
  if (currentData) renderChart(currentData);
}

function wireSegmented(container) {
  if (!container) return;
  container.addEventListener('keydown', (event) => {
    const buttons = [...container.querySelectorAll('button')];
    const index = buttons.indexOf(document.activeElement);
    if (index < 0) return;
    let next = null;
    if (event.key === 'ArrowRight' || event.key === 'ArrowDown') {
      next = (index + 1) % buttons.length;
    } else if (event.key === 'ArrowLeft' || event.key === 'ArrowUp') {
      next = (index - 1 + buttons.length) % buttons.length;
    } else if (event.key === 'Home') {
      next = 0;
    } else if (event.key === 'End') {
      next = buttons.length - 1;
    }
    if (next == null) return;
    event.preventDefault();
    const target = buttons[next];
    target.focus();
    target.click();
  });
}

// ---------------------------------------------------------------------------
// Applying data and loading
// ---------------------------------------------------------------------------

function liveIsNewer(candidate, reference) {
  if (!candidate || typeof candidate.timestamp_utc !== 'string') return false;
  if (!reference || typeof reference.timestamp_utc !== 'string') return true;
  const a = Date.parse(candidate.timestamp_utc);
  const b = Date.parse(reference.timestamp_utc);
  if (Number.isFinite(a) && Number.isFinite(b)) return a >= b;
  return candidate.timestamp_utc >= reference.timestamp_utc;
}

function applyLiveSample(sample) {
  if (!sample || typeof sample.timestamp_utc !== 'string') return;
  if (liveLatest && !liveIsNewer(sample, liveLatest)) return;
  liveLatest = sample;
  if (!currentData) return;
  if (currentData.latest && !liveIsNewer(sample, currentData.latest)) return;
  currentData.latest = sample;
  renderHero(currentData);
  renderEstimates(currentData);
}

function applyData(data) {
  if (liveLatest && (!data.latest || liveIsNewer(liveLatest, data.latest))) {
    data.latest = liveLatest;
  } else if (data.latest && (!liveLatest || liveIsNewer(data.latest, liveLatest))) {
    liveLatest = data.latest;
  }
  currentData = data;
  clearNotice();

  renderHero(data);
  renderEstimates(data);
  renderSummary(data);
  renderDaily(data);
  renderFooter(data);
  renderHistoryMeta();
  renderChart(data);
}

function setBusy(busy) {
  inFlight = busy;
  dom.refresh.disabled = busy;
  if (busy) dom.refresh.setAttribute('aria-busy', 'true');
  else dom.refresh.removeAttribute('aria-busy');
}

async function load() {
  const seq = ++requestSeq;
  const days = currentDays;
  lastAttemptAt = Date.now();
  setBusy(true);

  try {
    const raw = await loadDashboard(days);
    if (seq !== requestSeq) return;
    setBusy(false);
    applyData(raw);
  } catch (err) {
    if (seq !== requestSeq) return;
    setBusy(false);
    const message = errorMessage(err);
    const hasView = currentData !== null;
    showNotice(
      hasView ? "Couldn't refresh battery data" : "Couldn't load battery data",
      message,
    );
    if (!hasView) {
      renderUnavailable();
      showChartError();
    }
  } finally {
    if (seq === requestSeq) scheduleAutoRefresh();
  }
}

// ---------------------------------------------------------------------------
// Auto refresh: follow the recording interval for every range, while visible
// ---------------------------------------------------------------------------

function refreshDelayMs() {
  const interval = currentData && isNum(currentData.interval) ? currentData.interval : 60;
  return Math.max(10_000, Math.min(300_000, interval * 1000));
}

function scheduleAutoRefresh() {
  window.clearTimeout(refreshTimer);
  refreshTimer = 0;
  if (document.hidden) return;
  const dueIn = Math.max(0, lastAttemptAt + refreshDelayMs() - Date.now());
  refreshTimer = window.setTimeout(refreshNowIfDue, dueIn + 250);
}

function refreshNowIfDue() {
  refreshTimer = 0;
  if (inFlight) return; // the in-flight load schedules the next refresh
  if (Date.now() - lastAttemptAt >= refreshDelayMs()) {
    load();
  } else {
    scheduleAutoRefresh();
  }
}

async function refreshLive() {
  if (liveInFlight) return;
  liveInFlight = true;
  try {
    applyLiveSample(await loadLive());
  } catch {
    // Best-effort: the periodic dashboard load surfaces real errors.
  } finally {
    liveInFlight = false;
  }
}

function startLivePolling() {
  if (liveUsesEvents || livePollTimer || document.hidden) return;
  livePollTimer = window.setInterval(() => {
    if (!document.hidden) refreshLive();
  }, 1000);
}

function stopLivePolling() {
  if (!livePollTimer) return;
  window.clearInterval(livePollTimer);
  livePollTimer = 0;
}

async function initLive() {
  if (window.__TAURI__?.event?.listen) {
    try {
      await window.__TAURI__.event.listen('battery-live', (event) => {
        applyLiveSample(event.payload);
      });
      liveUsesEvents = true;
    } catch {
      liveUsesEvents = false;
    }
  }
  await refreshLive();
  if (!liveUsesEvents) startLivePolling();
}

function init() {
  $('daily-details').addEventListener('toggle', () => {
    if ($('daily-details').open) renderDaily(currentData);
  });
  for (const btn of rangeButtons) {
    btn.addEventListener('click', () => setRange(Number(btn.dataset.days)));
  }
  for (const btn of metricButtons) {
    btn.addEventListener('click', () => setMetric(btn.dataset.metric));
  }
  for (const btn of gapButtons) {
    btn.addEventListener('click', () => setConnectGaps(btn.dataset.gaps === 'connect'));
  }
  wireSegmented(dom.rangeControl);
  wireSegmented(dom.metricControl);
  wireSegmented(dom.gapsControl);

  dom.refresh.title = 'Refresh now (auto-refreshes)';
  dom.refresh.addEventListener('click', () => {
    if (!inFlight) load();
  });

  dom.noticeRetry.addEventListener('click', () => {
    if (inFlight) return;
    if (currentData === null) showLoadingOverlay();
    load();
  });

  dom.chartEmptyAction.addEventListener('click', () => {
    const allBtn = rangeButtons.find((b) => b.dataset.days === '0');
    setRange(0);
    if (allBtn) allBtn.focus();
  });

  document.addEventListener('visibilitychange', () => {
    if (document.hidden) {
      window.clearTimeout(refreshTimer);
      refreshTimer = 0;
      stopLivePolling();
    } else {
      refreshLive();
      if (!liveUsesEvents) startLivePolling();
      refreshNowIfDue();
    }
  });
  window.addEventListener('focus', () => {
    if (!document.hidden) refreshNowIfDue();
  });

  syncPressed();
  renderHistoryMeta();
  initLive();
  load();
}

init();
