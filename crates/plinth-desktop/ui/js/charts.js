// Small SVG charts, drawn here: no chart library, no remote content. Colours and strokes come from CSS classes (tokens),
// so nothing is set inline. A sparkline update rewrites two path strings, once per sample.
import { esc } from './util.js';
import { t, th } from './i18n.js';

const W = 240, H = 56, PAD = 3;

/** The empty sparkline: a baseline, an area and a line. `spark-update` fills the paths. */
export const sparkHtml = (label) => `<svg class="spark" viewBox="0 0 ${W} ${H}" preserveAspectRatio="none" role="img" aria-label="${esc(label)}"><path class="base" d="M0 ${H - 0.5}H${W}"/><path class="area" d=""/><path class="line" d=""/></svg>`;

/** At most `n` points: each is the mean of its slice (null slices stay null, so a gap stays a gap). */
function decimate(ts, vs, n) {
  if (ts.length <= n) return { ts, vs };
  const size = ts.length / n, ot = [], ov = [];
  for (let i = 0; i < n; i++) {
    const a = Math.floor(i * size), b = Math.max(a + 1, Math.floor((i + 1) * size));
    let sum = 0, c = 0;
    for (let j = a; j < b; j++) if (vs[j] != null) { sum += vs[j]; c++; }
    ot.push(ts[Math.min(b - 1, ts.length - 1)]); ov.push(c ? sum / c : null);
  }
  return { ts: ot, vs: ov };
}

/**
 * Draws `vs` (values at times `ts`) into a sparkline. The x axis is the last `windowMs` ending at the newest sample; the
 * y axis runs from `min` to `max` (null = the data's own range, never a flat line).
 */
export function sparkUpdate(svg, ts, vs, { min = 0, max = null, windowMs = 15 * 60 * 1000 } = {}) {
  if (!svg) return;
  const line = svg.querySelector('.line'), area = svg.querySelector('.area');
  if (!ts.length) { line.setAttribute('d', ''); area.setAttribute('d', ''); return; }
  const d = decimate(ts, vs, 120);
  const vals = d.vs.filter((v) => v != null);
  if (!vals.length) { line.setAttribute('d', ''); area.setAttribute('d', ''); return; }
  let lo = min, hi = max ?? Math.max(...vals);
  if (max == null && hi - lo < 1) hi = lo + 1;
  if (hi <= lo) hi = lo + 1;
  const end = d.ts[d.ts.length - 1], t0 = end - windowMs;
  const x = (t) => Math.max(0, Math.min(W, ((t - t0) / windowMs) * W));
  const y = (v) => H - PAD - ((Math.min(Math.max(v, lo), hi) - lo) / (hi - lo)) * (H - PAD * 2);
  let path = '', areaPath = '', run = [];
  const flush = () => {
    if (!run.length) return;
    const pts = run.map(([px, py]) => `${px.toFixed(1)} ${py.toFixed(1)}`);
    path += `M${pts.join('L')}`;
    areaPath += `M${run[0][0].toFixed(1)} ${H}L${pts.join('L')}L${run[run.length - 1][0].toFixed(1)} ${H}Z`;
    run = [];
  };
  for (let i = 0; i < d.ts.length; i++) {
    if (d.vs[i] == null) { flush(); continue; }
    run.push([x(d.ts[i]), y(d.vs[i])]);
  }
  flush();
  line.setAttribute('d', path);
  area.setAttribute('d', areaPath);
}

const nice = (v) => {
  if (v <= 0) return 1;
  const p = 10 ** Math.floor(Math.log10(v)), f = v / p;
  return (f <= 1 ? 1 : f <= 2 ? 2 : f <= 5 ? 5 : 10) * p;
};

/**
 * A bar chart as markup. `rows`: [{ label, parts: [[className, value, tooltip]] }] stacked bottom to top. The y axis tops out at
 * a round number above the tallest stack. Every bar has a `<title>` (the native tooltip) and the whole chart has a text summary.
 */
export function barsHtml(rows, { label, unit = '', xLabels = [] }) {
  const totals = rows.map((r) => r.parts.reduce((a, p) => a + p[1], 0));
  const top = nice(Math.max(0, ...totals));
  const n = rows.length || 1, bw = W / n, gap = Math.min(2, bw * 0.25);
  const bars = rows.map((r, i) => {
    let y = H;
    const segs = r.parts.map(([cls, v, tip]) => {
      const h = (v / top) * (H - PAD);
      if (h <= 0) return '';
      y -= h;
      return `<rect class="${cls}" x="${(i * bw + gap / 2).toFixed(2)}" y="${y.toFixed(2)}" width="${Math.max(1, bw - gap).toFixed(2)}" height="${h.toFixed(2)}"><title>${esc(tip || '')}</title></rect>`;
    }).join('');
    return `<g>${segs}<rect class="hit" x="${(i * bw).toFixed(2)}" y="0" width="${bw.toFixed(2)}" height="${H}"><title>${th('chart.text', { label: r.label })}${esc(r.parts.map((p) => p[2] || '').filter(Boolean).join(t('common.text')) || t('chart.no_requests'))}</title></rect></g>`;
  }).join('');
  return `<div class="chart"><span class="ymax tabular">${top}${unit}</span><svg class="bars" viewBox="0 0 ${W} ${H}" preserveAspectRatio="none" role="img" aria-label="${esc(label)}"><path class="base" d="M0 ${H - 0.5}H${W}"/>${bars}</svg><div class="xl">${xLabels.map((x) => `<span>${esc(x)}</span>`).join('')}</div></div>`;
}

/** A line chart (average speed per bucket): points with gaps where no request had a value. */
export function lineHtml(rows, { label, unit = '', xLabels = [] }) {
  const vals = rows.map((r) => r.v).filter((v) => v != null);
  const top = nice(Math.max(0, ...vals));
  const n = rows.length;
  const x = (i) => (n <= 1 ? W / 2 : PAD + (i / (n - 1)) * (W - PAD * 2));
  const y = (v) => H - PAD - (v / top) * (H - PAD * 2);
  let d = '', pen = false;
  const dots = [];
  rows.forEach((r, i) => {
    if (r.v == null) { pen = false; return; }
    d += `${pen ? 'L' : 'M'}${x(i).toFixed(1)} ${y(r.v).toFixed(1)}`; pen = true;
    dots.push(`<path class="pt" d="M${x(i).toFixed(1)} ${y(r.v).toFixed(1)}v.01"><title>${th('chart.text_2', { label: r.label, tip: r.tip })}</title></path>`);
  });
  return `<div class="chart"><span class="ymax tabular">${top}${unit}</span><svg class="lines" viewBox="0 0 ${W} ${H}" preserveAspectRatio="none" role="img" aria-label="${esc(label)}"><path class="base" d="M0 ${H - 0.5}H${W}"/><path class="line" d="${d}"/>${dots.join('')}</svg><div class="xl">${xLabels.map((x2) => `<span>${esc(x2)}</span>`).join('')}</div></div>`;
}
