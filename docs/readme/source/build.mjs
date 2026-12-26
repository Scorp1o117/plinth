// Draws every picture in the README except the screenshots.
//
//   npm install
//   node build.mjs                     strings/*.json -> docs/readme/
//   node build.mjs <strings> <output>  other words into another folder, to try a language out
//
// The words, and the font for them, are in strings/<language>.json. Nothing here changes for a new language.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import * as fontkit from 'fontkit';
import sharp from 'sharp';

const here = path.dirname(fileURLToPath(import.meta.url));
const strings = path.resolve(process.argv[2] ?? path.join(here, 'strings'));
const out = path.resolve(process.argv[3] ?? path.join(here, '..'));
const read = (...p) => fs.readFileSync(path.join(here, ...p), 'utf8');
const n = (v, d = 1) => String(+v.toFixed(d));

// ---- text as outlines: an SVG inside <img> cannot load a font ----
const APP_FONT = path.join(here, '../../../crates/plinth-desktop/ui/fonts/ResourceHanRounded-{weight}.woff2');
const load = file => Object.fromEntries(['Medium', 'Bold'].map(w => [w, fontkit.openSync(file.replace('{weight}', w))]));
let font = load(APP_FONT);
function text(s, x, y, size, { weight = 'Medium', anchor = 'start', fill = 'currentColor' } = {}) {
  const f = font[weight], k = size / f.unitsPerEm, run = f.layout(s);
  run.glyphs.forEach((g, i) => { if (!g.id) throw new Error(`${weight} has no glyph for "${s[i]}" in "${s}"`); });
  const width = run.advanceWidth * k;
  let at = x - (anchor === 'middle' ? width / 2 : anchor === 'end' ? width : 0), d = '';
  run.glyphs.forEach((g, i) => {
    const p = run.positions[i];
    for (const { command, args } of g.path.commands) {
      const letter = { moveTo: 'M', lineTo: 'L', quadraticCurveTo: 'Q', bezierCurveTo: 'C', closePath: 'Z' }[command];
      d += letter + args.map((v, j) => n(j % 2 ? y - (v + p.yOffset) * k : at + (v + p.xOffset) * k)).join(' ');
    }
    at += p.xAdvance * k;
  });
  return { svg: `<path fill="${fill}" d="${d}"/>`, width };
}

// ---- icons ----
let uid = 0;
function icon(name, x, y, size, color) {
  let s = read('icons', `${name}.svg`).trim();
  const id = `i${uid++}-`;
  s = s.replace(/\bid="([^"]+)"/g, `id="${id}$1"`).replace(/url\(#([^)]+)\)/g, `url(#${id}$1)`).replace(/href="#([^"]+)"/g, `href="#${id}$1"`);
  if (color) s = s.replaceAll('currentColor', color);
  return s.replace(/^<svg width="\d+" height="\d+"/, `<svg x="${n(x)}" y="${n(y)}" width="${size}" height="${size}"`).replace(/ xmlns="[^"]+"/, '');
}

const LETTERS = ['M8 36V120M60 66A22 22 0 1 1 16 66A22 22 0 1 1 60 66', 'M88 12V96', 'M116 36V96',
  'M144 36V96M144 66A22 22 0 0 1 188 66V96', 'M222 18V96M204 44H242', 'M260 12V96M260 66A22 22 0 0 1 304 66V96'];
const wordmark = (x, y, k, ink, stop = ink) => `<g transform="translate(${n(x)} ${n(y)}) scale(${n(k, 3)})"><path fill="none" stroke="${ink}" stroke-width="16" d="${LETTERS.join('')}"/><circle cx="116" cy="17" r="9" fill="${ink}"/><circle cx="332" cy="87" r="10" fill="${stop}"/></g>`;

// ---- motion: springs are simulated here and written out as keyframes ----
// frames: [seconds, value] pairs. Straight stretches are dropped so the file stays small.
function thin(frames, slack) {
  const keep = [frames[0]];
  let from = 0;
  for (let i = 2; i < frames.length; i++) {
    const [t0, a] = frames[from], [t1, b] = frames[i];
    if (frames.slice(from + 1, i).some(([t, v]) => Math.abs(a + (b - a) * (t - t0) / (t1 - t0) - v) > slack)) {
      keep.push(frames[i - 1]);
      from = i - 1;
    }
  }
  keep.push(frames.at(-1));
  return keep;
}
const keyframes = (name, period, frames, css, slack = .5) =>
  `@keyframes ${name}{${thin(frames, slack).map(([t, v, jump]) => `${n(t / period * 100, 2)}%{${css(v)}${jump ? ';animation-timing-function:step-end' : ''}}`).join('')}}`;
function spring(from, to, stiffness, damping, seconds, start = 0) {
  const f = [];
  let x = from, v = 0;
  const dt = 1 / 240;
  for (let i = 0; i * dt <= seconds; i++) {
    if (i % 6 === 0) f.push([start + i * dt, x]);
    v += ((to - x) * stiffness - v * damping) * dt;
    x += v * dt;
  }
  f.push([start + seconds, to]);
  return f;
}
const STILL = '@media (prefers-reduced-motion:reduce){*{animation:none!important}}';

const THEMES = {
  light: { card: '#e6e8e9', ink: '#161718', cell: '#cfd4d6', sand: '#b98328', label: '#7d5510', soft: '#c3c8cb', tile: '#fff', on: ['#6b7074', '#4b4f52'], base: ['#2b2e30', '#1c1e1f'], block: ['#fff', '#dcdcd7'] },
  dark: { card: '#1a1c1e', ink: '#f1f1ef', cell: '#34383b', sand: '#d09a3e', label: '#e0b163', soft: '#4a4f53', tile: '#f1f1ef', on: ['#7b8185', '#565b5f'], base: ['#3b3f42', '#2a2d2f'], block: ['#fff', '#dcdcd7'] }
};
const svg = (w, h, title, css, body, card) =>
  `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${w} ${h}" width="${w}" height="${h}" role="img" aria-label="${title}"><style>${css}${STILL}</style><clipPath id="card"><rect width="${w}" height="${h}" rx="28"/></clipPath><g clip-path="url(#card)"><rect width="${w}" height="${h}" fill="${card}"/>${body}</g></svg>\n`;

// ---- 1. the header is read, then the verdict ----
function check(c, words) {
  const W = 1200, H = 446, P = 12, x0 = 60, s = 54, cols = 20, rows = 3, top = 112, q = s - 6;
  const full = cols * s, by = 306, bh = 92, share = 14.3 / 15.9, mid = [x0 + s / 2, top + s / 2];
  // starts on the finished picture, rewinds at 5 s, reads again
  const css = [
    keyframes('cell', P, [[0, 1], [5, 1], ...spring(1, 0, 120, 22, .6, 5), ...spring(0, 1, 170, 11, 1.2, 7.1), [P, 1]], v => `transform:scale(${n(Math.max(0, v), 3)})`, .012),
    keyframes('scan', P, [[0, 0], [6.1, 0], [6.3, 1], [7.4, 1], [7.7, 0], [P, 0]], v => `opacity:${v}`, .001),
    keyframes('sweep', P, [[0, 0], [6.2, 0], ...spring(0, s, 26, 10, 1.4, 6.2), [P, s]], v => `transform:translateX(${n(v)}px)`, .4),
    `@keyframes drop{0%,63%{stroke-dashoffset:1.05;opacity:1}69%{stroke-dashoffset:0;opacity:1}76%{stroke-dashoffset:0;opacity:0}100%{stroke-dashoffset:0;opacity:0}}`,
    keyframes('fill', P, [[0, 1], [5, 1], ...spring(1, 0, 60, 16, 1, 5), [8.2, 0], ...spring(0, 1, 34, 8.4, 1.9, 8.2), [P, 1]], v => `transform:scaleX(${n(Math.max(0, v), 4)})`, .004),
    `@keyframes say{0%,41%{opacity:1}44%,74%{opacity:0}80%,100%{opacity:1}}`,
    keyframes('tick', P, [[0, 1], [5, 1], ...spring(1, 0, 160, 26, .5, 5), [9.1, 0], ...spring(0, 1, 190, 11, 1.2, 9.1), [P, 1]], v => `transform:scale(${n(Math.max(0, v), 3)})`, .012),
    `.a{animation:${P}s linear infinite}.cell{animation-name:cell;transform-origin:${mid[0]}px ${mid[1]}px}.scan{animation-name:scan}.sweep{animation-name:sweep}.drop{animation-name:drop}.fill{animation-name:fill;transform-origin:${x0}px 0}.say{animation-name:say}.tick{animation-name:tick;transform-origin:${x0 + full - 54}px ${by + bh / 2}px}`
  ].join('');
  const model = text('Qwen3.8 27B, 15.4 GB', x0 + full, 82, 46, { anchor: 'end', fill: c.ink });
  const line = `M${mid[0]} ${top + s}V${by}`, room = full * share - 68;
  const size = Math.min(48, room / text(words.fits, 0, 0, 1).width);
  const body = `<defs><pattern id="g" x="${x0}" y="${top}" width="${s}" height="${s}" patternUnits="userSpaceOnUse"><rect x="3" y="3" width="${q}" height="${q}" rx="12" fill="${c.cell}"/></pattern><clipPath id="bar"><rect x="${x0}" y="${by}" width="${full}" height="${bh}" rx="24"/></clipPath></defs>`
    + text(words.header, x0, 82, 46, { weight: 'Bold', fill: c.label }).svg
    + icon('qwen-color', x0 + full - model.width - 66, 42, 50) + model.svg
    + `<rect x="${x0}" y="${top}" width="${full}" height="${rows * s}" fill="url(#g)"/>`
    + `<rect class="a cell" x="${x0 + 3}" y="${top + 3}" width="${q}" height="${q}" rx="12" fill="${c.sand}"/>`
    + `<g class="a scan" opacity="0"><rect class="a sweep" x="${x0 - 4}" y="${top - 12}" width="8" height="${s + 24}" rx="4" fill="${c.sand}"/></g>`
    + `<path class="a drop" d="${line}" pathLength="1" fill="none" stroke="${c.sand}" stroke-width="8" stroke-dasharray="1 1.1" opacity="0"/>`
    + `<g clip-path="url(#bar)"><rect x="${x0}" y="${by}" width="${full}" height="${bh}" fill="${c.cell}"/><rect class="a fill" x="${x0}" y="${by}" width="${n(full * share)}" height="${bh}" fill="${c.ink}"/></g>`
    + `<g class="a say">${text(words.fits, x0 + 34, by + 46 + size * .35, size, { fill: c.card }).svg}</g>`
    + `<g class="a tick"><circle cx="${x0 + full - 54}" cy="${by + bh / 2}" r="33" fill="${c.sand}"/><path d="M${x0 + full - 69} ${by + bh / 2 + 1}l11 11 20-22" fill="none" stroke="#fff" stroke-width="8" stroke-linecap="round" stroke-linejoin="round"/></g>`;
  return svg(W, H, `${words.header}. ${words.fits}`, css, body, c.card);
}

// ---- 2. the apps stay plugged in while the model underneath changes ----
function plug(c) {
  const W = 1200, H = 640, k = 1.75, ox = (W - 336 * k) / 2, oy = 216, P = 16;
  const apps = [['cherrystudio-color', '#e5484d'], ['lobehub-color', '#c8589b'], ['openwebui', c.ink], ['chat', '#5b8fc4'], ['cline', '#4f9a71'], ['claudecode-color', '#d97757']];
  const sockets = [[8, 36], [88, 12], [116, 8], [144, 36], [222, 18], [260, 12]];
  const models = ['qwen-color', 'gemma-color', 'spark-color', 'ling-color'];
  const curve = (a, b, x, y) => `M${n(a)} ${n(b)}C${n(a)} ${n(b + (y - b) * .55)} ${n(x)} ${n(b + (y - b) * .45)} ${n(x)} ${n(y)}`;
  const appX = i => 150 + i * 180, modX = i => 210 + i * 260, t = 108, top = 36, modY = 498, m = 112;
  // held, let go at 3.0 s, back at 15.5 s; the four models are the same loop, a quarter apart
  const css = [
    `@keyframes run{to{stroke-dashoffset:-1}}.run{animation:run 5s linear infinite}`,
    `@keyframes link{0%,18.7%{stroke-dashoffset:0;animation-timing-function:cubic-bezier(.6,0,.8,.4)}22%,96%{stroke-dashoffset:1.06;animation-timing-function:cubic-bezier(.2,.7,.2,1)}100%{stroke-dashoffset:0}}.link{animation:link ${P}s infinite}`,
    keyframes('rise', P, [[0, -16], [3.1, -16], ...spring(-16, 0, 120, 12, 1.2, 3.1), [14.8, 0], ...spring(0, -16, 130, 11, 1.2, 14.8)], v => `transform:translateY(${n(v)}px)`, .4),
    `@keyframes dim{0%,19%{opacity:1}23%,93%{opacity:.42}97%,100%{opacity:1}}.rise{animation:rise ${P}s linear infinite}.dim{animation:dim ${P}s linear infinite}`,
    models.map((_, i) => `.m${i}{animation-delay:${-(P - i * P / 4) % P}s}`).join('')
  ].join('');
  let body = '';
  apps.forEach(([name, color], i) => {
    const d = curve(appX(i), top + t, ox + sockets[i][0] * k, oy + sockets[i][1] * k + 4);
    body += `<path d="${d}" fill="none" stroke="${color}" stroke-width="6" stroke-linecap="round"/><path class="run" style="animation-delay:${-i * .8}s" d="${d}" pathLength="1" fill="none" stroke="${color}" stroke-width="17" stroke-linecap="round" stroke-dasharray="0 .5"/>`
      + `<rect x="${appX(i) - t / 2}" y="${top}" width="${t}" height="${t}" rx="27" fill="${c.tile}"/>` + icon(name, appX(i) - 31, top + 23, 62, name === 'openwebui' ? '#141516' : color);
  });
  body += wordmark(ox, oy, k, c.ink);
  models.forEach((name, i) => {
    const d = curve(ox + 8 * k, oy + 120 * k - 2, modX(i), modY - 16), off = i ? 1.06 : 0;
    body += `<path class="link m${i}" d="${d}" pathLength="1" fill="none" stroke="${c.sand}" stroke-width="9" stroke-dasharray="1 1.1" stroke-dashoffset="${off}"/>`
      + `<g class="rise m${i}" transform="translate(0 ${i ? 0 : -16})"><g class="dim m${i}" opacity="${i ? .42 : 1}"><rect x="${modX(i) - m / 2}" y="${modY}" width="${m}" height="${m}" rx="28" fill="${c.tile}"/>${icon(name, modX(i) - 33, modY + 23, 66)}</g></g>`;
  });
  return svg(W, H, 'Six apps stay connected to plinth while the model below changes', css, body, c.card);
}

// ---- 3. engines push each other out, the model block only bobs ----
function engines(c) {
  const W = 1200, H = 500, slot = 4, P = slot * 4, w = 600, h = 100, y = 240, m = 192, cx = W / 2, START = 1.7, OFF = W / 2 + w / 2 + 20;
  const names = [['llama.cpp', 'engine-llama'], ['Strata', 'engine-strata'], ['PolyStrata', 'engine-polystrata'], ['Basalt', 'engine-basalt']];
  // one hand-over, with the numbers of the website: springs, a collision, momentum passed on
  const dt = 1 / 240, come = [], go = [], bob = [];
  let a = OFF, av = -700, b = 0, bv = 0, hit = false, z = 0, zv = 0;
  for (let i = 0; START + i * dt < slot; i++) {
    const at = START + i * dt;
    if (i % 5 === 0) { come.push([at + P - slot, a]); if (b > -OFF) go.push([at, b]); bob.push([at, z]); }
    av += hit ? (-a * 90 - av * 16) * dt : (-a * 46 - av * 9.5) * dt;
    if (!hit && a - b < w + 6) { hit = true; bv = av * 1.5 - 240; av *= .45; zv -= 120; }
    if (hit) bv *= Math.exp(-dt * .5);
    a += av * dt;
    b += bv * dt;
    zv += (-z * 210 - zv * 12) * dt;
    z += zv * dt;
  }
  const left = go.at(-1)[0] + .02;
  const css = [
    keyframes('pass', P, [[0, 0], ...go], v => `transform:translateX(${n(v)}px)`, 1).slice(0, -1)
      + `${n(left / P * 100, 2)}%{transform:translateX(${-OFF}px);animation-timing-function:step-end}${n((left + .1) / P * 100, 2)}%{transform:translateX(${OFF}px)}`
      + thin(come, 1).map(([t, v]) => `${n(t / P * 100, 2)}%{transform:translateX(${n(v)}px)}`).join('') + '100%{transform:translateX(0)}}',
    keyframes('bob', slot, [[0, 0], ...bob, [slot, 0]], v => `transform:translateY(${n(v, 2)}px)`, .15),
    `.pass{animation:pass ${P}s linear infinite}.bob{animation:bob ${slot}s linear infinite}`,
    names.map((_, i) => `.e${i}{animation-delay:${-(P - i * slot) % P}s}`).join('')
  ].join('');
  const grad = (id, [from, to]) => `<linearGradient id="${id}" x2="1" y2="1"><stop stop-color="${from}"/><stop offset="1" stop-color="${to}"/></linearGradient>`;
  const slab = (x, top, ww, hh, id) => `<rect x="${x}" y="${top}" width="${ww}" height="${hh}" rx="16" fill="url(#${id})"/><rect x="${x + 14}" y="${top}" width="${ww - 28}" height="2" fill="#fff" opacity=".22"/>`;
  let body = `<defs>${grad('b', c.block)}${grad('s', c.on)}${grad('p', c.base)}</defs>`
    + `<g class="bob">${slab(cx - m / 2, y - m - 6, m, m, 'b')}${icon('qwen-color', cx - 52, y - m / 2 - 58, 104)}</g>`;
  names.forEach(([name, mark], i) => {
    const label = text(name, 0, 0, 54).width, x = cx - (label + 70) / 2;
    body += `<g class="pass e${i}" transform="translate(${i ? OFF : 0} 0)">${slab(cx - w / 2, y, w, h, 's')}${icon(mark, x, y + 24, 52, '#fff')}${text(name, x + 70, y + 69, 54, { fill: '#fff' }).svg}</g>`;
  });
  body += slab(cx - 380, y + h + 6, 760, 106, 'p') + wordmark(cx - 96, y + h + 25, .57, '#f1f1ef');
  return svg(W, H, 'llama.cpp, Strata, PolyStrata and Basalt take turns under the same model', css, body, c.card);
}

// ---- 4. what is on the screen bounces off its edge ----
function home(c) {
  const W = 1200, H = 532, w = 700, h = 372, x0 = (W - w) / 2, y0 = 46, wall = 9;
  let seed = 7;
  const random = () => { // mulberry32: the same dots on every build
    let t = seed = seed + 0x6d2b79f5 | 0;
    t = Math.imul(t ^ t >>> 15, 1 | t);
    t = t + Math.imul(t ^ t >>> 7, 61 | t) ^ t;
    return ((t ^ t >>> 14) >>> 0) / 4294967296;
  };
  const css = ['@keyframes hit{0%{opacity:0}.4%{opacity:1}5%,100%{opacity:0}}.x,.y{animation:0s linear infinite alternate}.h{opacity:0;animation:hit 1s linear infinite}'];
  let body = '', sparks = '';
  for (let i = 0; i < 28; i++) {
    const r = 9 + random() * 11, dx = w - 2 * (wall + r), dy = h - 2 * (wall + r), v = 34 + random() * 26, turn = .5 + random() * .55;
    const tx = dx / (v * Math.cos(turn)), ty = dy / (v * Math.sin(turn)), px = (i * .618 + .37) % 1 * 2, py = (i * .7549 + .21) % 1 * 2; // spread evenly
    const bounce = p => (p < 1 ? p : 2 - p), X = x0 + wall + r, Y = y0 + wall + r;
    const id = i.toString(36);
    css.push(`@keyframes x${id}{from{transform:translateX(0)}to{transform:translateX(${n(dx)}px)}}@keyframes y${id}{from{transform:translateY(0)}to{transform:translateY(${n(dy)}px)}}.x${id}{animation-name:x${id};animation-duration:${n(tx, 2)}s;animation-delay:${n(-px * tx, 2)}s}.y${id}{animation-name:y${id};animation-duration:${n(ty, 2)}s;animation-delay:${n(-py * ty, 2)}s}`);
    const gx = `<g class="x x${id}" transform="translate(${n(dx * bounce(px))} 0)">`, gy = `<g class="y y${id}" transform="translate(0 ${n(dy * bounce(py))})">`;
    body += `${gx}${gy}<circle cx="${n(X)}" cy="${n(Y)}" r="${n(r)}"/></g></g>`;
    // the edge lights up where a dot lands: the mark travels along the edge with the dot
    if (i < 12) {
      const lamp = (d, period, delay) => `<path class="h" style="animation-duration:${n(period * 2, 2)}s;animation-delay:${n(-delay, 2)}s" d="${d}"/>`;
      sparks += `${gy}${lamp(`M${x0} ${n(Y - 34)}v68`, tx, px * tx)}${lamp(`M${x0 + w} ${n(Y - 34)}v68`, tx, (px + 1) * tx)}</g>`;
      sparks += `${gx}${lamp(`M${n(X - 34)} ${y0}h68`, ty, py * ty)}${lamp(`M${n(X - 34)} ${y0 + h}h68`, ty, (py + 1) * ty)}</g>`;
    }
  }
  body = `<g fill="${c.ink}">${body}</g><rect x="${x0}" y="${y0}" width="${w}" height="${h}" rx="24" fill="none" stroke="${c.ink}" stroke-width="18"/>`
    + `<clipPath id="edge"><rect x="${x0 - 9}" y="${y0 - 9}" width="${w + 18}" height="${h + 18}" rx="33"/></clipPath><g clip-path="url(#edge)" fill="none" stroke="${c.sand}" stroke-width="18" stroke-linecap="round">${sparks}</g>`
    + `<path d="M560 ${y0 + h + 9}h80v48h-80z" fill="${c.ink}"/><rect x="450" y="${y0 + h + 52}" width="300" height="20" rx="10" fill="${c.ink}"/>`;
  return svg(W, H, 'Dots bounce off the inside of a screen and never leave it', css.join(''), body, c.card);
}

// ---- buttons ----
function button(label, filled, dark) {
  const h = 96, t = text(label, 40, 62, 40), w = Math.ceil(t.width + 80), ink = dark ? '#f1f1ef' : '#161718', back = dark ? '#161718' : '#fff';
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${w} ${h}" width="${w / 2}" height="${h / 2}" role="img" aria-label="${label}"><rect x="2" y="2" width="${w - 4}" height="${h - 4}" rx="24" fill="${filled ? ink : 'none'}" stroke="${ink}" stroke-width="3"/>${text(label, 40, 62, 40, { fill: filled ? back : ink }).svg}</svg>\n`;
}

// ---- banner: the hall, a model block standing on the plinth, two lines of text ----
async function banner(lines) {
  const HORIZON = 626, EYE = .623, L = [864, 809], F = [1087, 824], R = [1268, 808], B = [1063, 793], M = .13, tall = .13 + 15.4 * .023;
  const mix = (a, b, t) => [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t], spot = (u, v) => mix(mix(L, F, u), mix(B, R, u), v);
  const lift = p => [p[0], HORIZON + (p[1] - HORIZON) * (1 - tall / EYE)];
  const base = [spot(M, M), spot(1 - M, M), spot(1 - M, 1 - M)], [a0, f0, r0] = base, [a, f, r] = base.map(lift);
  const pts = (...p) => p.map(q => q.map(v => n(v)).join(',')).join(' ');
  const rw = r[0] - f[0], rh = f0[1] - f[1], size = Math.min(rw * .46, rh * .62), skew = (r0[1] - f0[1]) / rw;
  const mark = (dx, dy, color, o) => `<g opacity="${o}" transform="matrix(1 ${n(skew, 4)} 0 1 ${n(f0[0])} ${n(f0[1])})">${icon('qwen', (rw - size) / 2 + dx, -rh / 2 - size / 2 + dy, n(size), color)}</g>`;
  const cut = { left: 0, top: 318, width: 1448, height: 660 }, W = 1800, k = W / cut.width, H = Math.round(cut.height * k);
  const big = Math.min(112, ...lines.map(s => 700 / text(s, 0, 0, 1, { weight: 'Bold' }).width));
  const overlay = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 ${cut.top} ${cut.width} ${cut.height}" width="${W}" height="${H}"><defs>
<linearGradient id="l" x2="0" y2="1"><stop stop-color="#aeada8"/><stop offset="1" stop-color="#6d6c66"/></linearGradient><linearGradient id="r"><stop stop-color="#d3d2cc"/><stop offset="1" stop-color="#efeee9"/></linearGradient>
<linearGradient id="d" x2="1"><stop stop-color="#0b0c0d" stop-opacity=".62"/><stop offset=".6" stop-color="#0b0c0d" stop-opacity="0"/></linearGradient>
<filter id="blur" x="-20%" y="-60%" width="140%" height="220%"><feGaussianBlur stdDeviation="4"/></filter>
<filter id="grain"><feTurbulence type="fractalNoise" baseFrequency=".8" numOctaves="2" seed="4"/><feColorMatrix values="0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 .5 0 0 0 -.17"/></filter>
<clipPath id="top"><polygon points="${pts(L, F, R, B)}"/></clipPath><clipPath id="stone"><polygon points="${pts(a, f, r, r0, f0, a0)}"/></clipPath></defs>
<rect y="${cut.top}" width="${cut.width}" height="${cut.height}" fill="url(#d)"/>
<g clip-path="url(#top)"><polygon filter="url(#blur)" fill="#000" opacity=".72" points="${pts(spot(.02, .04), spot(.9, .04), spot(.9, .88), spot(.02, .88))}"/></g>
<polygon points="${pts(a, f, f0, a0)}" fill="url(#l)"/><polygon points="${pts(f, r, r0, f0)}" fill="url(#r)"/>
<rect x="800" y="600" width="520" height="260" filter="url(#grain)" clip-path="url(#stone)" opacity=".5"/>
<path d="M${pts(a)}L${pts(f)}L${pts(r)}" fill="none" stroke="#fffffc" stroke-opacity=".85" stroke-width="2.2" stroke-linejoin="round"/><path d="M${pts(f)}L${pts(f0)}" stroke="#fff" stroke-opacity=".35" stroke-width="2"/>
${mark(1.4, 1.8, '#fff', .95)}${mark(0, 0, '#1c1c1b', .7)}
${wordmark(84, 420, .62, '#fff')}
${text(lines[0], 80, 668, big, { weight: 'Bold', fill: '#fff' }).svg}${text(lines[1], 80, 668 + big * 1.28, big, { weight: 'Bold', fill: '#fff' }).svg}</svg>`;
  const photo = await sharp(path.join(here, 'art/basalt-hall.webp')).extract(cut).resize(W, H, { kernel: 'lanczos3' }).toBuffer();
  const corners = Buffer.from(`<svg width="${W}" height="${H}"><rect width="${W}" height="${H}" rx="36"/></svg>`);
  const flat = await sharp(photo).composite([{ input: Buffer.from(overlay) }]).png().toBuffer();
  return sharp(flat).ensureAlpha().composite([{ input: corners, blend: 'dest-in' }]).webp({ quality: 84, effort: 6 }).toBuffer();
}

const save = (name, data) => {
  fs.writeFileSync(path.join(out, name), data);
  const kb = Buffer.byteLength(data) / 1024;
  console.log(name.padEnd(30), kb.toFixed(1), 'KB');
  if (name.endsWith('.svg') && kb > 60) throw new Error(`${name} is over 60 KB`);
};
for (const [theme, c] of Object.entries(THEMES)) {
  const dark = theme === 'dark';
  save(`plug-${theme}.svg`, plug(c));
  save(`engines-${theme}.svg`, engines(c));
  save(`home-${theme}.svg`, home(c));
  save(`button-deb-${theme}.svg`, button('Linux .deb', false, dark));
  save(`button-appimage-${theme}.svg`, button('Linux AppImage', false, dark));
}
for (const file of fs.readdirSync(strings).filter(f => f.endsWith('.json'))) {
  const lang = path.basename(file, '.json'), words = JSON.parse(fs.readFileSync(path.join(strings, file), 'utf8'));
  font = load(words.font ? path.resolve(strings, words.font) : APP_FONT);
  save(`banner.${lang}.webp`, await banner(words.banner));
  for (const [theme, c] of Object.entries(THEMES)) {
    save(`check-${theme}.${lang}.svg`, check(c, words.check));
    save(`button-windows-${theme}.${lang}.svg`, button(words.windowsButton, true, theme === 'dark'));
  }
}
