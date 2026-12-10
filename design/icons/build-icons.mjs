// Plinth icon pipeline. One function (svgOf) turns an icon's geometry into an SVG; every icon goes through it.
// Usage: node design/icons/build-icons.mjs   -> design/icons/svg/*.svg, design/icons/solid-preview/*.svg, design/icons/sprite.svg
//
// Geometry classes (see ICONS.md):
//   b  body       closed outline, no fill attribute, so the product fills it with CSS `fill` for the selected state
//   d  detail     open line or small shape that stays a stroke when the body fills
//   k  knockout   detail inside the body; stroke = var(--icon-knock) so it reads as a cut-out when the body is filled
import { mkdirSync, writeFileSync, rmSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const circle = (cx, cy, r) => `<circle cx="${cx}" cy="${cy}" r="${r}"`;
const P = (d) => `<path d="${d}"`;
const rect = (x, y, w, h, r) => `<rect x="${x}" y="${y}" width="${w}" height="${h}" rx="${r}"`;

// closed gear outline: n straight-sided teeth between the inner and outer radius (round line joins soften the corners)
const gear = (n, ro, ri) => {
  const pt = (r, a) => `${(12 + r * Math.sin(a)).toFixed(2)} ${(12 - r * Math.cos(a)).toFixed(2)}`;
  const p = (2 * Math.PI) / n;
  const segs = [];
  for (let i = 0; i < n; i++) segs.push(pt(ri, i * p - 0.32 * p), pt(ro, i * p - 0.17 * p), pt(ro, i * p + 0.17 * p), pt(ri, i * p + 0.32 * p));
  return `M${segs.join('L')}Z`;
};

// [name, group, {b:[], d:[], k:[]}]
const icons = [
  // navigation (outline + filled twin through the same drawing)
  ['studio', 'nav', {
    b: [rect(3.5, 3.5, 11.5, 17, 4), rect(17, 12, 3.5, 8.5, 1.75)],
    k: [P('M7.5 8.5h3.5')],
  }],
  ['prepare', 'nav', {
    b: [P('M3.5 14.5h17v3A2.5 2.5 0 0 1 18 20H6a2.5 2.5 0 0 1-2.5-2.5Z')],
    d: [P('M12 3.5v8'), P('M8.5 8.5 12 12l3.5-3.5')],
  }],
  ['tuning', 'nav', {
    b: [circle(12, 7, 2.75), circle(16, 17, 2.75)],
    d: [P('M4 7h5.25'), P('M14.75 7H20'), P('M4 17h9.25'), P('M18.75 17H20')],
  }],
  ['assets', 'nav', {
    b: [rect(3.5, 4, 17, 5, 2), P('M5 9v8.5A2.5 2.5 0 0 0 7.5 20h9a2.5 2.5 0 0 0 2.5-2.5V9Z')],
    k: [P('M10 13.25h4')],
  }],
  ['logs', 'nav', {
    b: [P('M7 3h7l5.5 5.5V18a3 3 0 0 1-3 3H7a3 3 0 0 1-3-3V6a3 3 0 0 1 3-3Z')],
    k: [P('M14 3.2v3.3a2 2 0 0 0 2 2h3.3'), P('M8 13h8'), P('M8 16.75h5')],
  }],

  // added for the desktop app: discover models, chat, help (same rules, same filled-twin behaviour)
  ['discover', 'nav', {
    b: [circle(12, 12, 9)],
    k: [P('M15.6 8.4 13.6 13.6 8.4 15.6 10.4 10.4Z')],
  }],
  ['chat', 'nav', {
    b: [P('M6 4h12a3 3 0 0 1 3 3v7a3 3 0 0 1-3 3h-6.5L7 20.5V17H6a3 3 0 0 1-3-3V7a3 3 0 0 1 3-3Z')],
    k: [P('M8 9.25h8'), P('M8 12.75h4.5')],
  }],
  ['help', 'nav', {
    b: [circle(12, 12, 9)],
    k: [P('M9.6 9.6a2.4 2.4 0 1 1 3.6 2.05c-.8.5-1.2.95-1.2 1.85'), P('M12 16.4v.01')],
  }],

  // settings and feedback: the last two rail entries (added so no rail item is left without a symbol)
  ['settings', 'nav', {
    b: [P(gear(8, 9.25, 7.1))],
    k: [circle(12, 12, 2.75)],
  }],
  ['feedback', 'nav', {
    b: [P('M6 4h12a3 3 0 0 1 3 3v7a3 3 0 0 1-3 3h-3.5L12 20.5 9.5 17H6a3 3 0 0 1-3-3V7a3 3 0 0 1 3-3Z')],
    k: [P('M12 14.2 8.9 11.1a2 2 0 0 1 3.1-2.5 2 2 0 0 1 3.1 2.5Z')],
  }],
  // added for the performance monitor and remote access
  ['pulse', 'nav', {
    b: [rect(3.5, 3.5, 17, 17, 4)],
    k: [P('M7 12.5h2.25L11 8l2.5 8 1.75-3.5H17')],
  }],
  ['gauge', 'data', {
    b: [P('M12 3.5a8.5 8.5 0 0 1 8.5 8.5 8.5 8.5 0 0 1-2.5 6H6a8.5 8.5 0 0 1-2.5-6A8.5 8.5 0 0 1 12 3.5Z')],
    k: [P('M12 13.5 15.25 9.25'), P('M12 13.5v.01')],
  }],
  ['thermo', 'data', {
    b: [P('M10 4.5a2 2 0 0 1 4 0v8.1a4.25 4.25 0 1 1-4 0Z')],
    k: [P('M12 9v7.5')],
  }],
  ['bolt', 'data', { b: [P('M13.5 3 6 13.5h5l-1 7.5 7.5-10.5h-5Z')] }],
  ['key', 'action', {
    b: [circle(8, 12, 4.5)],
    d: [P('M12.5 12H20.5'), P('M17.5 12v3')],
    k: [P('M8 12v.01')],
  }],
  ['eye', 'ui', {
    b: [P('M2.75 12C5 8 8.2 5.75 12 5.75S19 8 21.25 12C19 16 15.8 18.25 12 18.25S5 16 2.75 12Z')],
    k: [circle(12, 12, 2.75)],
  }],
  ['eye-off', 'ui', {
    d: [P('M4.5 4.5 19.5 19.5'), P('M9.6 6.1A9 9 0 0 1 12 5.75C15.8 5.75 19 8 21.25 12a13.7 13.7 0 0 1-2.7 3.4'), P('M6.3 8.3A13.6 13.6 0 0 0 2.75 12C5 16 8.2 18.25 12 18.25c1.1 0 2.1-.2 3.1-.6')],
  }],

  // the four engines
  ['engine-llama', 'engine', {
    b: [P('M6.5 11a5.5 5.5 0 0 1 11 0v6a3 3 0 0 1-3 3h-5a3 3 0 0 1-3-3Z')],
    d: [P('M8.75 6.5V3'), P('M15.25 6.5V3')],
    k: [P('M10.5 12v.5'), P('M13.5 12v.5'), P('M10.5 16.25h3')],
  }],
  ['engine-strata', 'engine', {
    b: [P('M12 3.5 20.5 8 12 12.5 3.5 8Z')],
    d: [P('M3.5 12 12 16.5l8.5-4.5'), P('M3.5 16 12 20.5l8.5-4.5')],
  }],
  ['engine-polystrata', 'engine', {
    b: [P('M3.5 8 10.5 4.5V17L3.5 20.5Z'), P('M13.5 7 20.5 3.5V16l-7 3.5Z')],
  }],
  ['engine-basalt', 'engine', {
    b: [P('M12 2.8 19.5 7.1v9.8L12 21.2 4.5 16.9V7.1Z')],
    k: [P('M12 8.6 15 10.3v3.4L12 15.4 9 13.7v-3.4Z')],
  }],

  // actions
  ['attach', 'action', { d: [P('M19.5 11.5 11.7 19.3a4.4 4.4 0 0 1-6.2-6.2l8.1-8.1a3 3 0 0 1 4.2 4.2l-8.1 8.1a1.7 1.7 0 0 1-2.4-2.4l7.3-7.3')] }],
  ['file', 'action', {
    b: [P('M6.5 3.5h6.6l4.9 4.9v11.1a1.5 1.5 0 0 1-1.5 1.5H6.5A1.5 1.5 0 0 1 5 19.5v-14a1.5 1.5 0 0 1 1.5-1.5Z')],
    d: [P('M13 3.6V9h5.4')],
  }],
  ['download', 'action', { d: [P('M12 4v11'), P('M7.5 10.5 12 15l4.5-4.5'), P('M5 19.5h14')] }],
  ['mirror-switch', 'action', { d: [P('M4 7h15.5'), P('M16.5 4 19.5 7l-3 3'), P('M20 17H4.5'), P('M7.5 14 4.5 17l3 3')] }],
  ['resume', 'action', {
    b: [P('M10.5 6.8v10.4a1 1 0 0 0 1.5.85l8-5.2a1 1 0 0 0 0-1.7l-8-5.2a1 1 0 0 0-1.5.85Z')],
    d: [P('M5 5.5v13')],
  }],
  ['convert', 'action', {
    b: [rect(3, 9, 6, 6, 1.75)],
    d: [circle(18.5, 12, 3.25), P('M10.5 12h2.75'), P('M12 10.75 13.25 12 12 13.25')],
  }],
  ['verify', 'action', {
    b: [P('M12 3 19.5 6v5.5c0 4.4-3 8-7.5 9.5-4.5-1.5-7.5-5.1-7.5-9.5V6Z')],
    k: [P('M8.5 12l2.5 2.5 4.5-5')],
  }],
  ['start', 'action', { b: [P('M8 5.8v12.4a1 1 0 0 0 1.5.85l9.6-6.2a1 1 0 0 0 0-1.7L9.5 4.95A1 1 0 0 0 8 5.8Z')] }],
  ['stop', 'action', { b: [rect(6, 6, 12, 12, 2.5)] }],
  ['pause', 'action', { b: [rect(6.5, 5.5, 3.5, 13, 1.5), rect(14, 5.5, 3.5, 13, 1.5)] }],
  ['restart', 'action', { d: [P('M19.5 12a7.5 7.5 0 1 1-2.2-5.3'), P('M19.5 4.5v4h-4')] }],
  ['refresh', 'action', { d: [P('M19 8.5a8 8 0 0 0-14 1'), P('M5 4.5V9.5h4.5'), P('M5 15.5a8 8 0 0 0 14-1'), P('M19 19.5v-5h-4.5')] }],
  ['terminal', 'action', {
    b: [rect(3, 4.5, 18, 15, 3)],
    k: [P('M7.5 10l3 2.5-3 2.5'), P('M12.5 15h4')],
  }],
  ['copy', 'action', {
    b: [rect(9, 9, 11.5, 11.5, 3)],
    d: [P('M15.5 9V6.5A2.5 2.5 0 0 0 13 4H6.5A2.5 2.5 0 0 0 4 6.5V13a2.5 2.5 0 0 0 2.5 2.5H9')],
  }],
  ['check', 'action', { d: [P('M5 12.5l4.5 4.5L19 7.5')] }],
  ['api', 'action', { d: [P('M8.5 8 4.5 12l4 4'), P('M15.5 8l4 4-4 4'), P('M13.5 6l-3 12')] }],
  ['send', 'action', {
    b: [P('M20.5 3.5 3.5 10.5l6.5 3 3 6.5Z')],
    k: [P('M10 13.5 20.5 3.5')],
  }],
  ['save', 'action', {
    b: [P('M6 3.5h10.2l4.3 4.3V18a2.5 2.5 0 0 1-2.5 2.5H6A2.5 2.5 0 0 1 3.5 18V6A2.5 2.5 0 0 1 6 3.5Z')],
    k: [P('M8 3.7v4h7v-4'), P('M7.5 20.3v-5.8h9v5.8')],
  }],
  ['reset', 'action', { d: [P('M4.5 9.5h9a5 5 0 0 1 0 10H9'), P('M8 5.5 4.5 9.5l3.5 4')] }],
  ['external', 'action', { d: [P('M14 4h6v6'), P('M20 4 11 13'), P('M18 14v3.5a2.5 2.5 0 0 1-2.5 2.5h-9A2.5 2.5 0 0 1 4 17.5v-9A2.5 2.5 0 0 1 6.5 6H10')] }],
  ['link', 'action', { d: [P('M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1'), P('M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1')] }],
  ['folder', 'action', {
    b: [P('M3.5 7.5A2.5 2.5 0 0 1 6 5h3.8l2 2.2H18a2.5 2.5 0 0 1 2.5 2.5V17.5A2.5 2.5 0 0 1 18 20H6a2.5 2.5 0 0 1-2.5-2.5Z')],
    k: [P('M3.8 10.5h16.4')],
  }],

  // hardware and data
  ['gpu', 'data', {
    b: [rect(3, 5.5, 18, 11, 2.5)],
    d: [P('M7.5 19.5h9')],
    k: [circle(9.5, 11, 2.5), P('M15.5 9.5h2.5'), P('M15.5 12.5h2.5')],
  }],
  ['ram', 'data', {
    b: [rect(3, 6, 18, 11, 2.5)],
    d: [P('M7 17v3'), P('M12 17v3'), P('M17 17v3')],
    k: [P('M7.5 10v3'), P('M12 10v3'), P('M16.5 10v3')],
  }],
  ['cpu', 'data', {
    b: [rect(6, 6, 12, 12, 3)],
    d: [P('M9.5 3v3'), P('M14.5 3v3'), P('M9.5 18v3'), P('M14.5 18v3'), P('M3 9.5h3'), P('M3 14.5h3'), P('M18 9.5h3'), P('M18 14.5h3')],
    k: [rect(10, 10, 4, 4, 0.75)],
  }],
  ['disk', 'data', {
    b: [P('M4 14.5 6.4 6.6a2.5 2.5 0 0 1 2.4-1.8h6.4a2.5 2.5 0 0 1 2.4 1.8l2.4 7.9v3A2.5 2.5 0 0 1 17.5 20h-11A2.5 2.5 0 0 1 4 17.5Z')],
    k: [P('M4 14.5h16'), P('M8 17.25h.01')],
  }],
  ['dedup', 'data', {
    b: [rect(9.5, 9.5, 11, 11, 3.5)],
    d: [P('M13.5 3.5H7A3.5 3.5 0 0 0 3.5 7v6.5A3.5 3.5 0 0 0 7 17h2.5')],
    k: [P('M13.5 15h4')],
  }],
  ['cache', 'data', {
    b: [P('M4.5 6.5v11c0 1.7 3.4 3 7.5 3s7.5-1.3 7.5-3v-11c0-1.7-3.4-3-7.5-3s-7.5 1.3-7.5 3Z')],
    k: [P('M4.5 6.5c0 1.7 3.4 3 7.5 3s7.5-1.3 7.5-3'), P('M4.5 12c0 1.7 3.4 3 7.5 3s7.5-1.3 7.5-3')],
  }],
  ['stale-cache', 'data', {
    b: [P('M4.5 6.5v11c0 1.7 3.4 3 7.5 3s7.5-1.3 7.5-3v-11c0-1.7-3.4-3-7.5-3s-7.5 1.3-7.5 3Z')],
    k: [P('M4.5 6.5c0 1.7 3.4 3 7.5 3s7.5-1.3 7.5-3'), P('M12 11.5v2.5l2 1.2')],
  }],
  ['globe', 'data', {
    b: [circle(12, 12, 9)],
    k: [P('M3 12h18'), P('M12 3c2.5 2.7 3.8 5.7 3.8 9s-1.3 6.3-3.8 9c-2.5-2.7-3.8-5.7-3.8-9S9.5 5.7 12 3Z')],
  }],
  ['clock', 'data', { b: [circle(12, 12, 9)], k: [P('M12 7.5V12l3 2')] }],
  ['lock', 'data', {
    b: [rect(5, 10.5, 14, 10, 2.5)],
    d: [P('M8 10.5V8a4 4 0 0 1 8 0v2.5')],
    k: [P('M12 14.5v2')],
  }],
  ['flask', 'data', {
    b: [P('M10 3.5h4v5.2l5.3 8.8a2.2 2.2 0 0 1-1.9 3.3H6.6a2.2 2.2 0 0 1-1.9-3.3L10 8.7Z')],
    k: [P('M7.5 14.5h9')],
  }],

  // status
  ['warning', 'status', {
    b: [P('M12 3.8 21 19.2H3Z')],
    k: [P('M12 10v4.2'), P('M12 17v.01')],
  }],
  ['error', 'status', { b: [circle(12, 12, 9)], k: [P('M9 9l6 6'), P('M15 9l-6 6')] }],
  ['success', 'status', { b: [circle(12, 12, 9)], k: [P('M8 12.3l2.8 2.8 5-5.6')] }],
  ['info', 'status', { b: [circle(12, 12, 9)], k: [P('M12 11v5'), P('M12 7.8v.01')] }],
  ['loader', 'status', { d: [P('M12 3.5a8.5 8.5 0 1 0 8.5 8.5')] }],

  // interface
  ['sun', 'ui', { d: [circle(12, 12, 3.75), P('M12 3v1.8'), P('M12 19.2V21'), P('M3 12h1.8'), P('M19.2 12H21'), P('M5.6 5.6l1.3 1.3'), P('M17.1 17.1l1.3 1.3'), P('M18.4 5.6l-1.3 1.3'), P('M6.9 17.1l-1.3 1.3')] }],
  ['moon', 'ui', { b: [P('M20 14.2A8.2 8.2 0 0 1 9.8 4 8.2 8.2 0 1 0 20 14.2Z')] }],
  ['monitor', 'ui', {
    b: [rect(3, 4.5, 18, 12, 2.5)],
    d: [P('M9 20h6'), P('M12 16.5V20')],
  }],
  ['search', 'ui', { d: [circle(10.5, 10.5, 6.5), P('M15.5 15.5 20 20')] }],
  ['plus', 'ui', { d: [P('M12 5v14'), P('M5 12h14')] }],
  ['minus', 'ui', { d: [P('M5 12h14')] }],
  ['close', 'ui', { d: [P('M6 6l12 12'), P('M18 6 6 18')] }],
  ['chevron-down', 'ui', { d: [P('M6.5 9.5 12 15l5.5-5.5')] }],
  ['chevron-right', 'ui', { d: [P('M9.5 6.5 15 12l-5.5 5.5')] }],
];

// The one pipeline function: geometry in, SVG out.
const svgOf = ({ b = [], d = [], k = [] }, { solid = false } = {}) => {
  const body = b.map((s) => `${s} ${solid ? 'fill="currentColor"' : ''}/>`.replace(' />', '/>'));
  const det = d.map((s) => `${s} fill="none"/>`);
  const kn = k.map((s) => `${s} fill="none" ${solid ? 'stroke="#ffffff"' : ''} class="k"/>`.replace('  ', ' '));
  const wrap = (inner, attrs) => `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"${attrs}>${inner}</svg>\n`;
  return { inner: [...body, ...det, ...kn].join(''), wrap };
};

for (const sub of ['svg', 'solid-preview']) {
  rmSync(join(here, sub), { recursive: true, force: true });
  mkdirSync(join(here, sub), { recursive: true });
}
const symbols = [];
const list = [];
for (const [name, group, g] of icons) {
  const o = svgOf(g);
  writeFileSync(join(here, 'svg', `${name}.svg`), o.wrap(o.inner, ''));
  const hasBody = (g.b || []).length > 0;
  if (hasBody) {
    const s = svgOf(g, { solid: true });
    writeFileSync(join(here, 'solid-preview', `${name}.svg`), s.wrap(s.inner, ''));
  }
  symbols.push(`<symbol id="i-${name}" viewBox="0 0 24 24">${o.inner}</symbol>`);
  list.push({ name, group, fillable: hasBody });
}
writeFileSync(join(here, 'sprite.svg'), `<svg xmlns="http://www.w3.org/2000/svg" style="display:none" aria-hidden="true">\n${symbols.join('\n')}\n</svg>\n`);
writeFileSync(join(here, 'icons.json'), JSON.stringify(list, null, 1));
console.log(`${icons.length} icons written`);

