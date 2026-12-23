// BatteryLog interactive history chart. Vanilla ES module, no dependencies.
// Owns zoom controls, tooltips, pixel-width downsampling and local-time axis ticks.

const NS = 'http://www.w3.org/2000/svg';
const DESKTOP_HEIGHT = 334;
const MOBILE_HEIGHT = 308;

function el(tag, attrs = {}, text) {
  const node = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v === null || v === undefined || v === false) continue;
    node.setAttribute(k, v === true ? '' : String(v));
  }
  if (text !== undefined) node.textContent = text;
  return node;
}

function svg(tag, attrs = {}, text) {
  const node = document.createElementNS(NS, tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v === null || v === undefined || v === false) continue;
    node.setAttribute(k, v === true ? '' : String(v));
  }
  if (text !== undefined) node.textContent = text;
  return node;
}

const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v));
const pad2 = (n) => String(n).padStart(2, '0');
const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];

function parseDateUTC(date) {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(date || '');
  if (!m) return null;
  return Date.UTC(+m[1], +m[2] - 1, +m[3]) / 1000;
}
// Visible timestamps use the browser's local timezone; stored samples stay UTC.
const tzNameFormat = new Intl.DateTimeFormat('en-US', { timeZoneName: 'short' });

function tzAbbr(ts) {
  try {
    const part = tzNameFormat.formatToParts(new Date(ts * 1000))
      .find((p) => p.type === 'timeZoneName');
    return part ? part.value : '';
  } catch {
    return '';
  }
}
function fmtHour(ts) {
  const d = new Date(ts * 1000);
  return `${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
}
function fmtDay(ts) {
  const d = new Date(ts * 1000);
  return `${pad2(d.getDate())} ${MONTHS[d.getMonth()]}`;
}
function fmtDayUTC(ts) {
  const d = new Date(ts * 1000);
  return `${pad2(d.getUTCDate())} ${MONTHS[d.getUTCMonth()]}`;
}
function fmtDateTime(ts) {
  const d = new Date(ts * 1000);
  return `${pad2(d.getDate())} ${MONTHS[d.getMonth()]} ${d.getFullYear()} ${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
}
function fmtSpan(sec) {
  if (sec < 3600) return `${Math.max(1, Math.round(sec / 60))} min`;
  if (sec < 86400) {
    const h = sec / 3600;
    return `${h >= 10 ? h.toFixed(0) : h.toFixed(1).replace(/\.0$/, '')} h`;
  }
  if (sec < 86400 * 60) {
    const d = sec / 86400;
    return `${d >= 10 ? d.toFixed(0) : d.toFixed(1).replace(/\.0$/, '')} d`;
  }
  const y = sec / (86400 * 365.25);
  return `${y >= 10 ? y.toFixed(0) : y.toFixed(1).replace(/\.0$/, '')} y`;
}
function fmtPct(x10) {
  return `${(x10 / 10).toFixed(1)}%`;
}
function fmtWh(mwh) {
  const wh = mwh / 1000;
  return `${Number(wh.toFixed(3))} Wh`;
}
function fmtRate(mw, signed) {
  const w = Math.abs(mw) / 1000;
  const digits = w >= 100 ? 0 : w >= 10 ? 1 : 2;
  const sign = signed ? (mw < 0 ? '−' : mw > 0 ? '+' : '') : '';
  return `${sign}${w.toFixed(digits)} W`;
}

function metricTitle(metric) {
  return metric === 'power' ? 'Power rate' : metric === 'capacity' ? 'Full-charge capacity' : 'Charge level';
}

function niceStep(span, target) {
  if (!(span > 0)) return 1;
  const raw = span / Math.max(1, target);
  const mag = Math.pow(10, Math.floor(Math.log10(raw)));
  const n = raw / mag;
  const nice = n <= 1 ? 1 : n <= 2 ? 2 : n <= 2.5 ? 2.5 : n <= 5 ? 5 : 10;
  return nice * mag;
}

function capturePointer(node, id) {
  try {
    if (node.setPointerCapture && !node.hasPointerCapture?.(id)) node.setPointerCapture(id);
  } catch { /* pointer already released or synthetic event */ }
}

// First index with arr[i].t >= t (arr sorted by t).
function lowerBound(arr, t) {
  let lo = 0, hi = arr.length;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (arr[mid].t < t) lo = mid + 1; else hi = mid;
  }
  return lo;
}

export function mountChart(host) {
  if (!host) throw new Error('mountChart requires a host element');
  host.classList.add('bl-chart');
  host.replaceChildren();

  const root = el('div', { class: 'blc-root' });
  const bar = el('div', { class: 'blc-bar' });
  const statusText = el('div', { class: 'blc-status-text' });
  const buttons = el('div', { class: 'blc-buttons' });

  const btnIn = el('button', { type: 'button', class: 'blc-icon-btn', 'aria-label': 'Zoom in', title: 'Zoom in (+)', disabled: true }, '+');
  const btnOut = el('button', { type: 'button', class: 'blc-icon-btn', 'aria-label': 'Zoom out', title: 'Zoom out (−)', disabled: true }, '−');
  const resetBtn = el('button', { type: 'button', class: 'blc-reset', 'aria-label': 'Reset zoom to the full range', title: 'Reset zoom (Esc)', hidden: true }, 'Reset zoom');
  buttons.append(btnIn, btnOut, resetBtn);

  const wrap = el('div', { class: 'blc-plot' });
  const hintId = `blc-hint-${Math.random().toString(36).slice(2, 8)}`;
  const canvas = svg('svg', {
    class: 'blc-svg',
    role: 'img',
    tabindex: '0',
    'aria-label': 'Battery history chart',
    'aria-describedby': hintId,
  });
  wrap.append(canvas);
  const hint = el('div', { class: 'blc-sr', id: hintId },
    'Drag to select a time range to zoom. Scroll, pinch, or use plus and minus to zoom; scroll sideways or Shift+scroll to pan; arrow keys pan; double-click, Escape, or Home resets.');
  wrap.append(hint);

  const tip = el('div', { class: 'blc-tip', hidden: true, 'aria-hidden': 'true' });
  const tipTime = el('div', { class: 'blc-tip-time' });
  const tipBody = el('div', { class: 'blc-tip-body' });
  tip.append(tipTime, tipBody);
  wrap.append(tip);

  const legend = el('div', { class: 'blc-legend' });
  bar.append(statusText, legend, buttons);

  root.append(bar, wrap);
  host.append(root);

  const live = el('div', { class: 'blc-sr', 'aria-live': 'polite' });
  root.append(live);

  let metric = 'level';
  let connectGaps = false;
  let view = null; // selected [t0, t1] in unix seconds, or null = full domain
  let series = null;
  let geo = { w: 0, h: 0, left: 0, top: 0, right: 0, bottom: 0, pw: 10, ph: 10 };
  let scale = null; // { t0, t1, yMin, yMax }
  let dragging = null;
  let pinch = null;
  const touches = new Map();
  let hover = null; // { clientX, clientY }
  let raf = 0;
  let lastW = 0;
  let lastH = 0;
  let clipSeq = 0;

  // ---------- data model ----------

  function buildSeries({ points: samples, daily: rows, start, end, interval }) {
    // Both data transports deliver the same UTC-sorted snapshot.
    const points = samples.map(([t, pct, rate, ac]) => ({ t, pct, rate, ac }));
    const daily = rows.map(day => {
      const t0 = parseDateUTC(day.date);
      return { t0, t1: t0 + 86400, full: day.full_charge_mwh, delta: day.capacity_delta_mwh };
    });
    if (start === end) {
      const pad = Math.max(interval, 60) * 15;
      start -= pad; end += pad;
    }
    return { points, daily, domain: [start, end], interval, cadence: detectCadence(points, interval) };
  }

  // Typical spacing between readings, so blank gaps are detected relative to
  // the real logging cadence rather than an idealized interval.
  function detectCadence(points, configured) {
    const limit = Math.min(points.length - 1, 512);
    if (limit < 3) return configured;
    const deltas = [];
    for (let i = 0; i < limit; i++) {
      const dt = points[i + 1].t - points[i].t;
      if (dt > 0) deltas.push(dt);
    }
    if (!deltas.length) return configured;
    deltas.sort((a, b) => a - b);
    const median = deltas[deltas.length >> 1];
    return Math.max(configured, median);
  }

  function fullDomain() {
    return series ? series.domain : [0, 1];
  }

  function minimumSpan() {
    const [start, end] = fullDomain();
    return Math.min(end - start, Math.max(series.interval * 2, 60));
  }

  function clampView(v) {
    const dom = fullDomain();
    const span = dom[1] - dom[0];
    const minLen = minimumSpan();
    let [a, b] = v;
    if (b < a) { const tmp = a; a = b; b = tmp; }
    let len = b - a;
    if (len < minLen) {
      const mid = (a + b) / 2;
      a = mid - minLen / 2; b = mid + minLen / 2; len = minLen;
    }
    if (len > span) { a = dom[0]; b = dom[1]; len = span; }
    if (a < dom[0]) { a = dom[0]; b = a + len; }
    if (b > dom[1]) { b = dom[1]; a = b - len; }
    return [a, b];
  }

  function isFullView(v) {
    const dom = fullDomain();
    return Math.abs(v[0] - dom[0]) <= 1e-6 && Math.abs(v[1] - dom[1]) <= 1e-6;
  }

  function currentView() {
    if (!view) return fullDomain();
    return view[1] >= view[0] ? view : [view[1], view[0]];
  }

  function applyView(v) {
    if (!v) { view = null; return; }
    const c = clampView(v);
    view = isFullView(c) ? null : c;
  }

  function zoomBy(factor, anchor) {
    if (!series) return;
    const [a, b] = currentView();
    const dom = fullDomain();
    const minLen = minimumSpan();
    let len = (b - a) * factor;
    if (len < minLen) len = minLen;
    if (len > dom[1] - dom[0]) len = dom[1] - dom[0];
    if (len >= dom[1] - dom[0]) { applyView(null); scheduleRender(); return; }
    const at = anchor == null ? (a + b) / 2 : clamp(anchor, a, b);
    const frac = (at - a) / (b - a || 1);
    applyView([at - len * frac, at + len * (1 - frac)]);
    scheduleRender();
  }

  function panBy(frac) {
    if (!series) return;
    const [a, b] = currentView();
    const len = b - a;
    applyView([a + len * frac, b + len * frac]);
    scheduleRender();
  }

  function resetZoom() {
    view = null;
    hover = null;
    scheduleRender();
  }

  function scheduleRender() {
    if (raf) return;
    raf = requestAnimationFrame(() => { raf = 0; render(); });
  }

  // ---------- metric mapping ----------

  // Power is mirrored so discharging (raw rate < 0) sits above the zero line
  // and charging (raw rate > 0) sits below, as requested.
  function yOf(p) {
    if (metric === 'level') return p.pct == null || !Number.isFinite(p.pct) ? null : p.pct / 10;
    if (metric === 'power') return p.rate == null || !Number.isFinite(p.rate) ? null : -p.rate / 1000;
    return null;
  }

  function yForDaily(d) {
    return d.full == null ? null : d.full / 1000;
  }

  function computeYRange(t0, t1) {
    let lo = Infinity, hi = -Infinity;
    if (metric === 'capacity') {
      for (const d of series.daily) {
        if (d.t1 < t0 || d.t0 > t1) continue;
        const y = yForDaily(d);
        if (y == null) continue;
        if (y < lo) lo = y;
        if (y > hi) hi = y;
      }
    } else {
      const pts = series.points;
      const from = Math.max(0, lowerBound(pts, t0) - 1);
      const to = Math.min(pts.length - 1, lowerBound(pts, t1));
      for (let i = from; i <= to; i++) {
        const y = yOf(pts[i]);
        if (y == null) continue;
        if (y < lo) lo = y;
        if (y > hi) hi = y;
      }
    }
    if (!Number.isFinite(lo) || !Number.isFinite(hi)) {
      if (metric === 'level') return { lo: 0, hi: 100 };
      if (metric === 'power') return { lo: -10, hi: 10 };
      return { lo: 0, hi: 100 };
    }
    if (lo === hi) { const pad = Math.max(Math.abs(lo) * 0.1, metric === 'level' ? 5 : 1); lo -= pad; hi += pad; }
    const pad = (hi - lo) * 0.08;
    lo -= pad; hi += pad;
    if (metric === 'level') { lo = Math.max(0, lo); hi = Math.min(100, hi); }
    else if (metric === 'power') {
      const ext = Math.max(Math.abs(lo), Math.abs(hi));
      lo = -ext; hi = ext;
    } else {
      lo = Math.max(0, lo);
    }
    return { lo, hi };
  }

  // ---------- ticks ----------

  const TICK_STEPS = [
    60, 120, 300, 600, 900, 1800, 3600, 2 * 3600, 3 * 3600, 6 * 3600, 12 * 3600,
    86400, 2 * 86400, 7 * 86400, 14 * 86400, 30 * 86400, 62 * 86400, 90 * 86400,
    180 * 86400, 365 * 86400, 730 * 86400, 1460 * 86400, 3652 * 86400,
  ];

  function localDayIndex(d) {
    return Math.floor(Date.UTC(d.getFullYear(), d.getMonth(), d.getDate()) / 86400000);
  }
  function localMidnightFromDayIndex(index) {
    const utc = new Date(index * 86400000);
    return new Date(utc.getUTCFullYear(), utc.getUTCMonth(), utc.getUTCDate()).getTime() / 1000;
  }
  function localTicks(t0, t1, target) {
    const span = t1 - t0;
    let step = TICK_STEPS[TICK_STEPS.length - 1];
    for (const st of TICK_STEPS) {
      if (span / st <= target * 1.5) { step = st; break; }
    }
    const out = [];
    const minPx = step < 86400 ? 58 : 70;
    let lastX = -Infinity;
    const push = (t) => {
      if (t < t0 - 1e-6 || t > t1 + 1e-6) return;
      const frac = (t - t0) / (t1 - t0 || 1);
      const x = geo.left + frac * geo.pw;
      if (x - lastX < minPx) return;
      lastX = x;
      let label;
      if (step < 86400) label = fmtHour(t);
      else if (step < 300 * 86400) label = fmtDay(t);
      else label = String(new Date(t * 1000).getFullYear());
      out.push({ x, t, label });
    };

    if (step < 86400) {
      // Align intra-day ticks to local midnight (handles partial-hour offsets).
      const d0 = new Date(t0 * 1000);
      const midnight = new Date(d0.getFullYear(), d0.getMonth(), d0.getDate()).getTime() / 1000;
      let t = midnight + Math.ceil((t0 - midnight) / step - 1e-9) * step;
      for (; t <= t1 + 1e-6; t += step) push(t);
    } else if (step < 300 * 86400) {
      // Multi-day ticks fall on local midnights of evenly spaced local dates.
      const stepDays = Math.max(1, Math.round(step / 86400));
      let dayIndex = Math.ceil(localDayIndex(new Date(t0 * 1000)) / stepDays) * stepDays;
      let t = localMidnightFromDayIndex(dayIndex);
      while (t < t0 - 1e-6) {
        dayIndex += stepDays;
        t = localMidnightFromDayIndex(dayIndex);
      }
      for (; t <= t1 + 1e-6; dayIndex += stepDays, t = localMidnightFromDayIndex(dayIndex)) push(t);
    } else {
      // Long spans tick on local New Year's Day, labelled with the year.
      const yearStep = Math.max(1, Math.round(step / (365 * 86400)));
      const firstYear = Math.ceil(new Date(t0 * 1000).getFullYear() / yearStep) * yearStep;
      for (let year = firstYear; ; year += yearStep) {
        const t = new Date(year, 0, 1).getTime() / 1000;
        if (t > t1 + 1e-6) break;
        if (t >= t0 - 1e-6) push(t);
      }
    }
    return out;
  }

  function yTicks(yMin, yMax) {
    const step = niceStep(yMax - yMin, Math.max(3, Math.round(geo.ph / 48)));
    const out = [];
    const first = Math.ceil(yMin / step - 1e-9) * step;
    for (let v = first; v <= yMax + step * 1e-6; v += step) {
      out.push(Math.abs(v) < step * 1e-9 ? 0 : v);
    }
    return out;
  }

  function fmtY(value, step) {
    const unit = metric === 'level' ? '%' : metric === 'power' ? ' W' : ' Wh';
    // Preserve fractional Wh / W differences when the visible range is small.
    let digits = 0;
    while (digits < 4 && Math.abs(step - Math.round(step)) > 1e-7) {
      digits++;
      step *= 10;
    }
    return `${value.toFixed(digits).replace('-', '−')}${unit}`;
  }

  // ---------- rendering ----------

  function render() {
    if (!host.isConnected) return;
    const compact = (host.clientWidth || 640) < 560;
    const targetH = compact ? MOBILE_HEIGHT : DESKTOP_HEIGHT;
    if (host.style.height !== `${targetH}px`) host.style.height = `${targetH}px`;

    const w = Math.max(240, Math.round(wrap.clientWidth || host.clientWidth || 640));
    const h = Math.max(140, Math.round(wrap.clientHeight || targetH - 80));
    if (w !== lastW || h !== lastH) {
      lastW = w; lastH = h;
      canvas.setAttribute('viewBox', `0 0 ${w} ${h}`);
      canvas.setAttribute('width', w);
      canvas.setAttribute('height', h);
    }

    geo = {
      w, h,
      left: metric === 'capacity' ? 76 : (compact ? 56 : 64),
      right: compact ? 10 : 16,
      top: 8,
      bottom: 24,
    };
    geo.pw = Math.max(10, w - geo.left - geo.right);
    geo.ph = Math.max(10, h - geo.top - geo.bottom);

    while (canvas.firstChild) canvas.removeChild(canvas.firstChild);

    const hasData = !!series && (metric === 'capacity'
      ? series.daily.some((d) => yForDaily(d) != null)
      : series.points.length > 0);

    const zoomed = !!view;
    const usable = hasData;
    btnIn.disabled = !usable;
    btnOut.disabled = !zoomed;
    resetBtn.hidden = !zoomed;

    canvas.setAttribute(
      'aria-label',
      `${metricTitle(metric)} history chart${zoomed ? ', zoomed' : ''}. Use plus or minus to zoom, left and right arrow keys to pan, Escape to reset.`
    );

    if (!hasData) {
      scale = null;
      renderEmpty();
      statusText.textContent = '';
      statusText.title = '';
      legend.replaceChildren();
      renderLegend();
      clearTip();
      return;
    }

    const v = currentView();
    const [t0, t1] = v;
    const { lo, hi } = computeYRange(t0, t1);
    const yMin = lo, yMax = hi;
    scale = { t0, t1, yMin, yMax };

    const xOf = (t) => geo.left + ((t - t0) / (t1 - t0 || 1)) * geo.pw;
    const pyOf = (y) => geo.top + (1 - (y - yMin) / (yMax - yMin || 1)) * geo.ph;

    const defs = svg('defs');
    const clipId = `blc-clip-${++clipSeq}`;
    const clip = svg('clipPath', { id: clipId });
    clip.append(svg('rect', { x: geo.left, y: geo.top - 0.5, width: geo.pw, height: geo.ph + 1 }));
    defs.append(clip);
    let disClipId = null, chgClipId = null;
    const zeroY = pyOf(0);
    if (metric === 'power') {
      disClipId = `blc-clip-${++clipSeq}`;
      chgClipId = `blc-clip-${++clipSeq}`;
      const dc = svg('clipPath', { id: disClipId });
      dc.append(svg('rect', { x: geo.left, y: geo.top - 0.5, width: geo.pw, height: Math.max(0, clamp(zeroY, geo.top, geo.top + geo.ph) - geo.top + 0.5) }));
      const cc = svg('clipPath', { id: chgClipId });
      cc.append(svg('rect', { x: geo.left, y: clamp(zeroY, geo.top, geo.top + geo.ph), width: geo.pw, height: Math.max(0, geo.top + geo.ph - clamp(zeroY, geo.top, geo.top + geo.ph) + 0.5) }));
      defs.append(dc, cc);
    }
    canvas.append(defs);

    // Background and bands (under grid and lines).
    const back = svg('g', { class: 'blc-back' });
    back.append(svg('rect', { x: geo.left, y: geo.top, width: geo.pw, height: geo.ph, class: 'blc-plot-bg' }));
    if (metric === 'level') drawAcShading(back, v, xOf);
    if (metric === 'power') {
      const zy = pyOf(0);
      if (zy > geo.top) back.append(svg('rect', { x: geo.left, y: geo.top, width: geo.pw, height: Math.min(geo.ph, zy - geo.top), class: 'blc-band blc-band-discharge' }));
      if (zy < geo.top + geo.ph) back.append(svg('rect', { x: geo.left, y: Math.max(geo.top, zy), width: geo.pw, height: geo.top + geo.ph - Math.max(geo.top, zy), class: 'blc-band blc-band-charge' }));
    }
    canvas.append(back);

    // Grid + axes.
    const gridG = svg('g', { class: 'blc-grid' });
    const yt = yTicks(yMin, yMax);
    const tickStep = yt.length > 1 ? yt[1] - yt[0] : 1;
    for (const yv of yt) {
      const y = pyOf(yv);
      if (y < geo.top - 0.5 || y > geo.top + geo.ph + 0.5) continue;
      gridG.append(svg('line', { x1: geo.left, x2: geo.left + geo.pw, y1: y, y2: y, class: yv === 0 && metric === 'power' ? 'blc-gridline blc-zero' : 'blc-gridline' }));
      gridG.append(svg('text', { x: geo.left - 9, y: y + 3.5, 'text-anchor': 'end', class: 'blc-ytick' }, fmtY(yv, tickStep)));
    }
    const xt = localTicks(t0, t1, Math.max(2, Math.floor(geo.pw / (compact ? 82 : 98))));
    for (const tk of xt) {
      gridG.append(svg('line', { x1: tk.x, x2: tk.x, y1: geo.top, y2: geo.top + geo.ph, class: 'blc-vgrid' }));
      gridG.append(svg('line', { x1: tk.x, x2: tk.x, y1: geo.top + geo.ph, y2: geo.top + geo.ph + 4, class: 'blc-tick' }));
      const anchor = tk.x < geo.left + 22 ? 'start' : tk.x > geo.left + geo.pw - 22 ? 'end' : 'middle';
      gridG.append(svg('text', { x: tk.x, y: geo.top + geo.ph + 18, 'text-anchor': anchor, class: 'blc-xtick' }, tk.label));
    }
    canvas.append(gridG);

    // Data layer.
    const dataG = svg('g', { class: 'blc-data' });
    canvas.append(dataG);
    const clipG = svg('g', { 'clip-path': `url(#${clipId})` });
    dataG.append(clipG);

    let readingCount = 0;
    if (metric === 'capacity') {
      readingCount = drawDaily(clipG, v, xOf, pyOf);
    } else {
      const built = buildSegments(v, xOf, pyOf);
      readingCount = built.count;
      drawMetric(clipG, built, pyOf, v, xOf, zeroY, disClipId, chgClipId);
    }

    if (readingCount === 0) {
      const cx = geo.left + geo.pw / 2;
      const cy = geo.top + geo.ph / 2;
      const title = view ? 'No readings in this view' : 'No readings to chart yet';
      const note = view
        ? 'Reset zoom to see the full range.'
        : metric === 'power' ? 'Power rate was not reported for these readings.' : 'Charge level was not reported for these readings.';
      dataG.append(svg('text', { x: cx, y: cy - 6, 'text-anchor': 'middle', class: 'blc-empty-title' }, title));
      dataG.append(svg('text', { x: cx, y: cy + 14, 'text-anchor': 'middle', class: 'blc-empty-note' }, note));
    }

    // Invisible hit layer on top so hover/pointer events work everywhere.
    const hitRect = svg('rect', {
      x: geo.left, y: geo.top, width: geo.pw, height: geo.ph + geo.bottom,
      fill: 'transparent', class: 'blc-hit',
    });
    dataG.append(hitRect);
    const overlay = svg('g', { class: 'blc-overlay' });
    dataG.append(overlay);

    updateStatus(t0, t1, zoomed, readingCount);
    renderLegend();
    live.textContent = `${statusText.textContent}. ${metricTitle(metric)} chart${zoomed ? ', zoomed in' : ''}.`;

    // Restore hover if the pointer is still inside the plot (e.g. after zoom or update).
    if (hover) {
      const r = canvas.getBoundingClientRect();
      const sx = r.width ? geo.w / r.width : 1;
      const cx = (hover.clientX - r.left) * sx;
      if (cx >= geo.left - 4 && cx <= geo.left + geo.pw + 4) {
        updateHover(hover.clientX, hover.clientY);
      } else {
        hover = null;
        clearTip();
      }
    }
  }

  function drawMetric(g, built, pyOf, v, xOf, zeroY, disClipId, chgClipId) {
    const lineG = svg('g', { class: 'blc-lines' });
    g.append(lineG);

    if (metric === 'power') {
      // One continuous path, clipped at the zero line so discharging
      // (above zero) and charging (below zero) each take their own ink.
      for (const seg of built.segments) {
        if (seg.length === 0) continue;
        const d = pathD(seg);
        if (seg.length >= 2) {
          const last = seg[seg.length - 1];
          const area = `${d} L ${last.x.toFixed(2)} ${zeroY.toFixed(2)} L ${seg[0].x.toFixed(2)} ${zeroY.toFixed(2)} Z`;
          for (const [cid, cls] of [[disClipId, 'blc-area-discharge'], [chgClipId, 'blc-area-charge']]) {
            if (!cid) continue;
            const cg = svg('g', { 'clip-path': `url(#${cid})` });
            cg.append(svg('path', { d: area, class: `blc-area ${cls}` }));
            g.insertBefore(cg, lineG);
          }
        }
        if (seg.length === 1) {
          lineG.append(svg('circle', { cx: seg[0].x, cy: seg[0].y, r: 2.8, class: 'blc-dot' }));
          continue;
        }
        for (const [cid, cls] of [[disClipId, 'is-discharge'], [chgClipId, 'is-charge']]) {
          if (!cid) continue;
          const cg = svg('g', { 'clip-path': `url(#${cid})` });
          cg.append(svg('path', { d, class: `blc-line blc-line-power ${cls}` }));
          lineG.append(cg);
        }
      }
    } else {
      // Level: area fill beneath each contiguous segment, then the line.
      for (const seg of built.segments) {
        if (seg.length < 2) continue;
        const base = geo.top + geo.ph;
        const d = `${pathD(seg)} L ${seg[seg.length - 1].x.toFixed(2)} ${base.toFixed(2)} L ${seg[0].x.toFixed(2)} ${base.toFixed(2)} Z`;
        g.append(svg('path', { d, class: 'blc-area blc-area-level' }));
      }
      for (const seg of built.segments) {
        if (seg.length === 1) lineG.append(svg('circle', { cx: seg[0].x, cy: seg[0].y, r: 3, class: 'blc-dot' }));
        else if (seg.length > 1) lineG.append(svg('path', { d: pathD(seg), class: 'blc-line blc-line-level' }));
      }
    }

    // Individual point markers only when the view is sparse enough to read them.
    // Single-point segments already drew their dot above.
    if (built.count <= 32) {
      const dots = svg('g', { class: 'blc-dots' });
      for (const seg of built.segments) {
        if (seg.length < 2) continue;
        for (const p of seg) dots.append(svg('circle', { cx: p.x, cy: p.y, r: built.count <= 2 ? 3.4 : 2.3, class: 'blc-dot' }));
      }
      if (dots.childNodes.length) g.append(dots);
    }
  }

  function drawDaily(g, v, xOf, pyOf) {
    const [t0, t1] = v;
    const days = series.daily.filter((d) => d.t1 > t0 && d.t0 < t1 && yForDaily(d) != null);
    if (!days.length) return 0;
    const runs = [];
    let cur = [];
    let prev = null;
    for (const d of days) {
      // Break the step trend only when days are missing from the record,
      // unless the user explicitly asked to connect across gaps.
      if (!connectGaps && prev && d.t0 - prev.t1 > 86400 * 0.5) {
        if (cur.length) runs.push(cur);
        cur = [];
      }
      cur.push(d);
      prev = d;
    }
    if (cur.length) runs.push(cur);

    for (const run of runs) {
      const pts = [];
      for (const d of run) {
        const y = pyOf(yForDaily(d));
        const xa = clamp(xOf(d.t0), geo.left, geo.left + geo.pw);
        const xb = clamp(xOf(d.t1), geo.left, geo.left + geo.pw);
        pts.push({ xa, xb, y, d });
      }
      // Stepped full-charge trend: each day's last full-charge value sits flat
      // across its day, with a vertical riser between adjacent days.
      let path = `M ${pts[0].xa.toFixed(2)} ${pts[0].y.toFixed(2)} L ${pts[0].xb.toFixed(2)} ${pts[0].y.toFixed(2)}`;
      for (let i = 1; i < pts.length; i++) {
        const p = pts[i];
        path += ` L ${p.xa.toFixed(2)} ${pts[i - 1].y.toFixed(2)} L ${p.xa.toFixed(2)} ${p.y.toFixed(2)} L ${p.xb.toFixed(2)} ${p.y.toFixed(2)}`;
      }
      g.append(svg('path', { d: path, class: 'blc-line blc-line-capacity' }));
    }

    // Dots for each day: full-charge trend value; isolated days always visible.
    const dots = svg('g', { class: 'blc-dots' });
    for (const d of days) {
      const y = pyOf(yForDaily(d));
      const x = clamp(xOf(d.t0 + 43200), geo.left, geo.left + geo.pw);
      dots.append(svg('circle', { cx: x, cy: y, r: days.length <= 2 ? 3.4 : 2.2, class: 'blc-dot blc-dot-full' }));
    }
    g.append(dots);
    return days.length;
  }

  function pathD(pts) {
    const parts = [];
    for (let i = 0; i < pts.length; i++) parts.push(`${i ? 'L' : 'M'}${pts[i].x.toFixed(2)} ${pts[i].y.toFixed(2)}`);
    return parts.join(' ');
  }

  function segmentGapThreshold() {
    return Math.max(series.interval * 4, series.cadence * 4, 120);
  }

  // Downsample the visible window to pixel width while keeping first/last/min/max
  // per bucket, preserving spikes and dips and breaking on nulls/time gaps.
  function buildSegments(v, xOf, pyOf) {
    const [t0, t1] = v;
    const pts = series.points;
    const gap = segmentGapThreshold();

    // Visible slice plus one adjacent neighbor on each side so strokes reach
    // the edges. When connecting gaps, borrow the neighbor even across a
    // missing period so the bridge extends to the view edges.
    const iStart = lowerBound(pts, t0);
    const iEnd = lowerBound(pts, t1 + 1e-6); // exclusive
    let from = iStart;
    if (connectGaps) {
      if (iStart > 0) from = iStart - 1;
    } else if (iStart > 0 && (iStart >= pts.length || pts[iStart].t - pts[iStart - 1].t <= gap)) {
      from = iStart - 1;
    }
    let to = iEnd;
    if (connectGaps) {
      if (iEnd < pts.length) to = iEnd + 1;
    } else if (iEnd > 0 && iEnd < pts.length && pts[iEnd].t - pts[iEnd - 1].t <= gap) {
      to = iEnd + 1;
    }

    // Count visible readings with a drawable value.
    let count = 0;
    for (let i = iStart; i < iEnd; i++) if (yOf(pts[i]) != null) count++;

    const segments = [];
    let segment = [];
    // Track only indices for this pixel. Zooming through months of
    // minute-level readings should not allocate an object per sample.
    const columns = Math.max(1, Math.round(geo.pw));
    let column = -1, first, last, min, max;
    function emitColumn() {
      if (column < 0) return;
      let previous = -1;
      for (const i of [first, Math.min(min, max), Math.max(min, max), last]) {
        if (previous === i) continue;
        previous = i;
        const p = pts[i];
        const v = yOf(p);
        segment.push({ p, t: p.t, v, x: xOf(p.t), y: pyOf(v) });
      }
      column = -1;
    }
    function flush() {
      emitColumn();
      if (segment.length) segments.push(segment);
      segment = [];
    }
    for (let i = from; i < to; i++) {
      const p = pts[i];
      const value = yOf(p);
      if (value == null) {
        if (!connectGaps) flush();
        continue;
      }
      if (!connectGaps && i > from && p.t - pts[i - 1].t > gap) flush();
      const x = bucketOf(p.t, t0, t1, columns);
      if (x !== column) {
        emitColumn();
        column = x;
        first = min = max = i;
      }
      last = i;
      if (value < yOf(pts[min])) min = i;
      if (value > yOf(pts[max])) max = i;
    }
    flush();
    return { segments, count };
  }

  function bucketOf(t, t0, t1, n) {
    const f = clamp((t - t0) / (t1 - t0 || 1), 0, 0.999999999);
    return Math.floor(f * n);
  }

  function drawAcShading(g, v, xOf) {
    const [t0, t1] = v;
    const pts = series.points;
    if (!pts.length) return;
    // Scan from one point before t0 through one point after t1.
    const startIdx = Math.max(0, lowerBound(pts, t0) - 1);
    const endIdx = Math.min(pts.length - 1, lowerBound(pts, t1));
    const gap = segmentGapThreshold();
    const emit = (a, b) => {
      const xa = clamp(xOf(Math.max(a, t0)), geo.left, geo.left + geo.pw);
      const xb = clamp(xOf(Math.min(b, t1)), geo.left, geo.left + geo.pw);
      if (xb - xa > 0.75) {
        g.append(svg('rect', { x: xa, y: geo.top, width: xb - xa, height: geo.ph, class: 'blc-band blc-band-ac' }));
      }
    };
    let open = null; // start time of current AC-on run
    let prev = null;
    for (let i = startIdx; i <= endIdx; i++) {
      const p = pts[i];
      const linked = prev && p.t - prev.t <= gap;
      if (prev && !linked && open !== null) {
        // Logging gap: the AC state is unknown between these readings.
        emit(open, prev.t);
        open = null;
      }
      if (p.t < t0) {
        open = p.ac === true ? p.t : null;
        prev = p;
        continue;
      }
      if (!prev) {
        open = p.ac === true ? p.t : null;
      } else if (linked && prev.ac === true && open === null) {
        open = prev.t;
      }
      if (p.ac === true) {
        if (open === null) open = p.t;
      } else if (p.ac === false) {
        if (open !== null) emit(open, p.t);
        open = null;
      } else {
        // unknown AC breaks the shaded run
        if (open !== null) emit(open, p.t);
        open = null;
      }
      prev = p;
    }
    // Extend the trailing run only as far as the state can be trusted:
    // to the view edge, the next reading, or the last reading, whichever is first.
    if (open !== null) {
      const after = lowerBound(pts, t1 + 1e-6);
      const next = after < pts.length ? pts[after] : null;
      let endLimit = t1;
      if (next) {
        endLimit = Math.min(t1, next.t);
        if (next.t - prev.t > gap) endLimit = Math.min(endLimit, prev.t);
      } else {
        endLimit = Math.min(t1, prev.t);
      }
      if (endLimit > open) emit(open, endLimit);
    }
  }

  function renderEmpty() {
    const g = svg('g', { class: 'blc-empty' });
    const cy = (geo.top + geo.top + geo.ph) / 2;
    const cx = geo.left + geo.pw / 2;
    g.append(svg('line', { x1: geo.left + 8, x2: geo.left + geo.pw - 8, y1: cy, y2: cy, class: 'blc-empty-line' }));
    g.append(svg('text', { x: cx, y: cy - 12, 'text-anchor': 'middle', class: 'blc-empty-title' },
      metric === 'capacity' ? 'No full-charge data yet' : 'No recorded readings yet'));
    g.append(svg('text', { x: cx, y: cy + 20, 'text-anchor': 'middle', class: 'blc-empty-note' },
      metric === 'capacity' ? 'Daily full-charge capacity has not been reported.' : 'Readings will appear here once BatteryLog records them.'));
    canvas.append(g);
  }

  function renderLegend() {
    legend.replaceChildren();
    const item = (cls, label) => {
      const it = el('span', { class: 'blc-legend-item' });
      it.append(el('span', { class: `blc-swatch ${cls}` }), el('span', {}, label));
      legend.append(it);
    };
    if (metric === 'level') {
      item('blc-swatch-line', 'Charge level');
      item('blc-swatch-ac', 'On AC');
    } else if (metric === 'power') {
      item('blc-swatch-discharge', 'Discharging');
      item('blc-swatch-charge', 'Charging');
    } else {
      item('blc-swatch-line', 'Full charge (daily)');
    }
  }

  function fmtRange(t0, t1) {
    const a = new Date(t0 * 1000), b = new Date(t1 * 1000);
    const sameYear = a.getFullYear() === b.getFullYear();
    const edge = (d) => `${pad2(d.getDate())} ${MONTHS[d.getMonth()]}${sameYear ? '' : ` ${d.getFullYear()}`} ${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
    return `${edge(a)} – ${edge(b)} ${tzAbbr(t1)}`;
  }

  function updateStatus(t0, t1, zoomed, count) {
    const span = fmtSpan(t1 - t0);
    const unit = metric === 'capacity' ? (count === 1 ? 'day' : 'days') : (count === 1 ? 'reading' : 'readings');
    const text = `${fmtRange(t0, t1)} · ${span} · ${count.toLocaleString('en-US')} ${unit}`;
    statusText.textContent = text;
    statusText.title = `${fmtDateTime(t0)} ${tzAbbr(t0)} – ${fmtDateTime(t1)} ${tzAbbr(t1)} · ${span} · ${count.toLocaleString('en-US')} ${unit}${zoomed ? ' · zoomed' : ''}`;
  }

  // ---------- tooltip & hover ----------

  function clearTip() {
    tip.hidden = true;
    tipBody.replaceChildren();
    tipTime.textContent = '';
    const ov = canvas.querySelector('.blc-overlay');
    if (ov) ov.replaceChildren();
  }

  function showTip(timeText, rows, clientX, clientY, marker) {
    tipTime.textContent = timeText;
    tipBody.replaceChildren(...rows.map((r) => {
      const row = el('div', { class: 'blc-tip-row' });
      row.append(el('span', { class: `blc-tip-swatch ${r.cls || ''}` }), el('span', { class: 'blc-tip-key' }, r.key), el('span', { class: 'blc-tip-val' }, r.val));
      return row;
    }));
    tip.hidden = false;
    const wr = wrap.getBoundingClientRect();
    const tw = tip.offsetWidth || 180;
    const th = tip.offsetHeight || 80;
    let x = clientX - wr.left + 16;
    let y = clientY - wr.top - 16;
    if (x + tw > wr.width - 4) x = clientX - wr.left - tw - 16;
    x = clamp(x, 6, Math.max(6, wr.width - tw - 6));
    y = clamp(y, 6, Math.max(6, wr.height - th - 6));
    tip.style.left = `${x}px`;
    tip.style.top = `${y}px`;

    const ov = canvas.querySelector('.blc-overlay');
    if (ov) {
      ov.replaceChildren();
      if (marker) {
        const { t, y } = marker;
        const xm = clamp(geo.left + ((t - scale.t0) / (scale.t1 - scale.t0 || 1)) * geo.pw, geo.left, geo.left + geo.pw);
        ov.append(svg('line', { x1: xm, x2: xm, y1: geo.top, y2: geo.top + geo.ph, class: 'blc-hover-line' }));
        if (y != null && Number.isFinite(y)) {
          ov.append(svg('circle', { cx: xm, cy: y, r: 7.5, class: 'blc-hover-halo' }));
          ov.append(svg('circle', { cx: xm, cy: y, r: 3.8, class: 'blc-hover-dot' }));
        }
      }
    }
  }

  function nearestPoint(t) {
    const pts = series.points;
    if (!pts.length) return null;
    const lo = lowerBound(pts, t);
    let best = null, bestD = Infinity;
    for (let i = Math.max(0, lo - 2); i <= Math.min(pts.length - 1, lo + 2); i++) {
      const p = pts[i];
      if (p.t < scale.t0 - 1e-6 || p.t > scale.t1 + 1e-6) continue;
      const d = Math.abs(p.t - t);
      if (d < bestD) { bestD = d; best = { p, d }; }
    }
    const pixelSeconds = (scale.t1 - scale.t0) / geo.pw;
    return bestD <= Math.max(series.cadence, 3 * pixelSeconds) ? best : null;
  }

  function nearestDaily(t) {
    const d = series.daily.find(day => t >= day.t0 && t < day.t1);
    return d && yForDaily(d) != null ? { d, center: d.t0 + 43200 } : null;
  }

  function updateHover(clientX, clientY) {
    if (!scale || !series) return;
    const rect = canvas.getBoundingClientRect();
    const x = clientX - rect.left;
    if (x < geo.left - 6 || x > geo.left + geo.pw + 6) {
      hover = null;
      clearTip();
      return;
    }
    hover = { clientX, clientY };
    const frac = clamp((x - geo.left) / geo.pw, 0, 1);
    const t = scale.t0 + frac * (scale.t1 - scale.t0);
    let marker = null;
    let timeText = `${fmtDateTime(t)} ${tzAbbr(t)}`;
    let rows = [];

    if (metric === 'capacity') {
      const nd = nearestDaily(t);
      if (!nd) { showTip(timeText, [{ key: 'No readings', val: '' }], clientX, clientY, null); return; }
      const d = nd.d;
      const y = geo.top + (1 - (yForDaily(d) - scale.yMin) / (scale.yMax - scale.yMin || 1)) * geo.ph;
      marker = { t: nd.center, y };
      timeText = `Day of ${fmtDayUTC(d.t0)} ${new Date(d.t0 * 1000).getUTCFullYear()}`;
      rows.push({ key: 'Full charge', val: fmtWh(d.full), cls: 'blc-tip-swatch-full' });
      if (d.delta != null) rows.push({ key: 'Net capacity', val: `${d.delta > 0 ? '+' : d.delta < 0 ? '−' : ''}${fmtWh(Math.abs(d.delta))}`, cls: '' });
      showTip(timeText, rows, clientX, clientY, marker);
      return;
    }

    const np = nearestPoint(t);
    if (!np) {
      showTip(timeText, [{ key: 'No reading nearby', val: '' }], clientX, clientY, null);
      return;
    }
    const p = np.p;
    const yv = yOf(p);
    if (yv == null) {
      rows.push({ key: metric === 'level' ? 'Level' : 'Power rate', val: 'Unknown', cls: 'blc-tip-swatch-muted' });
      marker = { t: p.t, y: null };
    } else {
      marker = { t: p.t, y: geo.top + (1 - (yv - scale.yMin) / (scale.yMax - scale.yMin || 1)) * geo.ph };
    }
    timeText = `${fmtDateTime(p.t)} ${tzAbbr(p.t)}`;
    if (metric === 'level') {
      rows.push({ key: 'Charge level', val: p.pct == null ? 'Unknown' : fmtPct(p.pct), cls: 'blc-tip-swatch-line' });
      if (p.ac === true) rows.push({ key: 'Power source', val: 'On AC', cls: 'blc-tip-swatch-ac' });
      else if (p.ac === false) rows.push({ key: 'Power source', val: 'Battery', cls: 'blc-tip-swatch-battery' });
      if (p.rate != null && Number.isFinite(p.rate)) rows.push({ key: 'Rate', val: fmtRate(p.rate, false) + (p.rate < 0 ? ' discharge' : p.rate > 0 ? ' charge' : ''), cls: '' });
    } else {
      if (p.rate == null || !Number.isFinite(p.rate)) {
        rows.push({ key: 'Power rate', val: 'Unknown', cls: 'blc-tip-swatch-muted' });
      } else if (p.rate < 0) {
        rows.push({ key: 'Discharging', val: fmtRate(p.rate, false), cls: 'blc-tip-swatch-discharge' });
      } else if (p.rate > 0) {
        rows.push({ key: 'Charging', val: fmtRate(p.rate, false), cls: 'blc-tip-swatch-charge' });
      } else {
        rows.push({ key: 'Rate', val: '0 W', cls: 'blc-tip-swatch-muted' });
      }
      if (p.pct != null && Number.isFinite(p.pct)) rows.push({ key: 'Charge level', val: fmtPct(p.pct), cls: '' });
      if (p.ac === true) rows.push({ key: 'Power source', val: 'On AC', cls: 'blc-tip-swatch-ac' });
      else if (p.ac === false) rows.push({ key: 'Power source', val: 'Battery', cls: 'blc-tip-swatch-battery' });
    }
    showTip(timeText, rows, clientX, clientY, marker);
  }

  // ---------- pointer & keyboard ----------

  function svgPoint(e) {
    const r = canvas.getBoundingClientRect();
    const sx = geo.w / (r.width || geo.w);
    const sy = geo.h / (r.height || geo.h);
    return { x: (e.clientX - r.left) * sx, y: (e.clientY - r.top) * sy };
  }

  function timeAtX(x) {
    if (!scale) return null;
    const frac = clamp((x - geo.left) / geo.pw, 0, 1);
    return scale.t0 + frac * (scale.t1 - scale.t0);
  }

  function drawSelection(x0, x1) {
    const ov = canvas.querySelector('.blc-overlay');
    if (!ov) return;
    ov.replaceChildren();
    const a = clamp(Math.min(x0, x1), geo.left, geo.left + geo.pw);
    const b = clamp(Math.max(x0, x1), geo.left, geo.left + geo.pw);
    if (b - a < 1) return;
    ov.append(svg('rect', { x: a, y: geo.top, width: b - a, height: geo.ph, class: 'blc-select' }));
    ov.append(svg('line', { x1: a, x2: a, y1: geo.top, y2: geo.top + geo.ph, class: 'blc-select-edge' }));
    ov.append(svg('line', { x1: b, x2: b, y1: geo.top, y2: geo.top + geo.ph, class: 'blc-select-edge' }));
    const tA = timeAtX(a), tB = timeAtX(b);
    const label = `${fmtDateTime(tA)} – ${fmtDateTime(tB)}`;
    const tagW = Math.min(248, Math.max(140, geo.pw - 12));
    const lx = clamp((a + b) / 2, geo.left + tagW / 2, geo.left + geo.pw - tagW / 2);
    ov.append(svg('rect', { x: lx - tagW / 2, y: geo.top + 6, width: tagW, height: 22, rx: 4, class: 'blc-select-tag-bg' }));
    ov.append(svg('text', { x: lx, y: geo.top + 21, 'text-anchor': 'middle', class: 'blc-select-label' }, label));
  }

  function onPointerDown(e) {
    if (!scale) return;
    if (e.pointerType === 'mouse' && e.button !== 0) return;
    // Keyboard zoom/pan is available whenever the chart has focus (Tab);
    // pointer presses do not force a focus ring over the plot.
    if (e.pointerType === 'touch') {
      touches.set(e.pointerId, { x: e.clientX, y: e.clientY });
      if (touches.size === 2) {
        dragging = null;
        const [a, b] = [...touches.values()];
        pinch = { dist: Math.hypot(a.x - b.x, a.y - b.y), midX: (a.x + b.x) / 2, view: currentView() };
        clearTip();
        return;
      }
      if (touches.size > 2) return;
    }
    const pos = svgPoint(e);
    if (pos.x < geo.left - 2 || pos.x > geo.left + geo.pw + 2) {
      hover = null;
      clearTip();
      return;
    }
    capturePointer(canvas, e.pointerId);
    const x = clamp(pos.x, geo.left, geo.left + geo.pw);
    dragging = { pointerId: e.pointerId, startX: x, curX: x, moved: false, pointerType: e.pointerType };
    tip.hidden = true;
  }

  function onPointerMove(e) {
    if (!scale) return;
    if (e.pointerType === 'touch' && touches.has(e.pointerId)) {
      touches.set(e.pointerId, { x: e.clientX, y: e.clientY });
      if (touches.size === 2 && pinch) {
        const [a, b] = [...touches.values()];
        const dist = Math.hypot(a.x - b.x, a.y - b.y);
        const midX = (a.x + b.x) / 2;
        if (pinch.dist > 0 && dist > 0) {
          const factor = pinch.dist / dist;
          const [t0, t1] = pinch.view;
          const dom = fullDomain();
          const span = dom[1] - dom[0];
          const minLen = minimumSpan();
          const len = clamp((t1 - t0) * factor, minLen, span);
          const rect = canvas.getBoundingClientRect();
          const rw = rect.width || 1;
          const cxLocal = ((pinch.midX - rect.left) / rw) * geo.w;
          const anchor = clamp(pinch.view[0] + clamp((cxLocal - geo.left) / geo.pw, 0, 1) * (t1 - t0), t0, t1);
          const frac = (anchor - t0) / (t1 - t0 || 1);
          let nv = [anchor - len * frac, anchor + len * (1 - frac)];
          const panFrac = ((midX - pinch.midX) / rw) * geo.w / geo.pw;
          const shift = -panFrac * (t1 - t0);
          nv = [nv[0] + shift, nv[1] + shift];
          applyView(nv);
          scheduleRender();
        }
        return;
      }
    }
    if (dragging && e.pointerId === dragging.pointerId) {
      const pos = svgPoint(e);
      if (pos.x < geo.left - 24 || pos.x > geo.left + geo.pw + 24) return;
      dragging.curX = clamp(pos.x, geo.left, geo.left + geo.pw);
      if (Math.abs(dragging.curX - dragging.startX) > (e.pointerType === 'touch' ? 8 : 3)) dragging.moved = true;
      if (dragging.moved) {
        const ov = canvas.querySelector('.blc-overlay');
        if (ov) ov.replaceChildren();
        tip.hidden = true;
        drawSelection(dragging.startX, dragging.curX);
      }
      return;
    }
    if (e.pointerType !== 'touch') updateHover(e.clientX, e.clientY);
  }

  function onPointerUp(e) {
    if (e.pointerType === 'touch') {
      touches.delete(e.pointerId);
      if (touches.size < 2) pinch = null;
    }
    if (!dragging || dragging.pointerId !== e.pointerId) return;
    const d = dragging;
    dragging = null;
    const pos = svgPoint(e);
    const ov = canvas.querySelector('.blc-overlay');
    if (ov) ov.replaceChildren();
    if (!scale) return;
    if (!d.moved) {
      updateHover(e.clientX, e.clientY);
      return;
    }
    const a = d.startX;
    const b = clamp(pos.x, geo.left, geo.left + geo.pw);
    if (Math.abs(b - a) < 6) return;
    const tA = timeAtX(Math.min(a, b));
    const tB = timeAtX(Math.max(a, b));
    applyView([tA, tB]);
    hover = null;
    clearTip();
    render();
    live.textContent = `Zoomed to ${statusText.textContent}`;
  }

  function onPointerCancel(e) {
    if (e.pointerType === 'touch') {
      touches.delete(e.pointerId);
      if (touches.size < 2) pinch = null;
    }
    if (dragging && dragging.pointerId === e.pointerId) {
      dragging = null;
      const ov = canvas.querySelector('.blc-overlay');
      if (ov) ov.replaceChildren();
    }
  }

  function onPointerLeave(e) {
    if (e.pointerType === 'touch') return;
    if (dragging) return;
    hover = null;
    clearTip();
  }

  function onWheel(e) {
    if (!scale) return;
    const rect = canvas.getBoundingClientRect();
    const x = e.clientX - rect.left;
    if (x < geo.left || x > geo.left + geo.pw) return;
    e.preventDefault();
    const unitX = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? geo.pw : 1;
    const unitY = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? geo.h : 1;
    let dx = e.deltaX * unitX;
    let dy = e.deltaY * unitY;
    if (e.shiftKey && dx === 0) { dx = dy; dy = 0; }
    if (Math.abs(dx) > Math.abs(dy)) {
      // Trackpad horizontal scroll (or Shift+wheel): pan the zoomed view.
      if (!view) return;
      panBy(dx / Math.max(1, geo.pw));
      return;
    }
    if (!dy) return;
    const pos = svgPoint(e);
    const anchor = timeAtX(pos.x);
    const delta = clamp(dy, -180, 180);
    const factor = Math.exp(delta * 0.0022);
    zoomBy(factor, anchor);
  }

  function onDblClick(e) {
    if (!scale) return;
    const rect = canvas.getBoundingClientRect();
    const x = e.clientX - rect.left;
    if (x < geo.left || x > geo.left + geo.pw) return;
    e.preventDefault();
    resetZoom();
    live.textContent = 'Zoom reset to full range.';
  }

  function onKeyDown(e) {
    if (!scale) return;
    let handled = true;
    if (e.ctrlKey || e.metaKey || e.altKey) {
      if (!(e.key === '+' || e.key === '-' || e.key === '=')) return;
    }
    switch (e.key) {
      case '+': case '=': zoomBy(0.6); live.textContent = `Zoomed in. ${statusText.textContent}`; break;
      case '-': case '_': zoomBy(1 / 0.6); live.textContent = `Zoomed out. ${statusText.textContent}`; break;
      case 'ArrowLeft': panBy(e.shiftKey ? -0.4 : -0.15); break;
      case 'ArrowRight': panBy(e.shiftKey ? 0.4 : 0.15); break;
      case 'Home': case '0': resetZoom(); live.textContent = 'Zoom reset to full range.'; break;
      case 'Escape': if (view) { resetZoom(); live.textContent = 'Zoom reset to full range.'; } else handled = false; break;
      default: handled = false;
    }
    if (handled) e.preventDefault();
  }

  // ---------- wiring ----------

  canvas.addEventListener('pointerdown', onPointerDown);
  canvas.addEventListener('pointermove', onPointerMove);
  canvas.addEventListener('pointerup', onPointerUp);
  canvas.addEventListener('pointercancel', onPointerCancel);
  canvas.addEventListener('pointerleave', onPointerLeave);
  canvas.addEventListener('wheel', onWheel, { passive: false });
  canvas.addEventListener('dblclick', onDblClick);
  canvas.addEventListener('keydown', onKeyDown);
  canvas.addEventListener('touchstart', (e) => { if (scale && touches.size >= 2) e.preventDefault(); }, { passive: false });
  canvas.addEventListener('contextmenu', (e) => { if (dragging) e.preventDefault(); });

  btnIn.addEventListener('click', () => { zoomBy(0.6); });
  btnOut.addEventListener('click', () => { zoomBy(1 / 0.6); });
  resetBtn.addEventListener('click', () => { resetZoom(); live.textContent = 'Zoom reset to full range.'; });

  const ro = new ResizeObserver(() => {
    if (!host.isConnected) return;
    const w = Math.round(wrap.clientWidth || 0);
    const h = Math.round(wrap.clientHeight || 0);
    if ((w && Math.abs(w - lastW) > 0.5) || (h && Math.abs(h - lastH) > 0.5)) scheduleRender();
  });
  ro.observe(wrap);
  ro.observe(host);

  let source;
  function update(nextData, nextMetric, nextOptions = {}) {
    metric = nextMetric;
    // Keep the selected zoom when toggling gap handling or metric; only a
    // fresh data snapshot needs a series rebuild.
    if (Object.prototype.hasOwnProperty.call(nextOptions, 'connectGaps')) {
      connectGaps = !!nextOptions.connectGaps;
    }
    if (nextData !== source) {
      source = nextData;
      series = buildSeries(nextData);
      if (view) applyView(view);
    }
    hover = null;
    clearTip();
    render();
  }

  function destroy() {
    ro.disconnect();
    if (raf) cancelAnimationFrame(raf);
    host.classList.remove('bl-chart');
    host.style.height = '';
    host.replaceChildren();
  }

  return { update, reset: resetZoom, destroy };
}
