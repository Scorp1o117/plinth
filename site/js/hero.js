// A flat drawing that obeys the photograph's perspective. All coordinates are pixels of the
// 1448 x 1086 photo, so the canvas and the picture are cropped the same way by object-fit.
import { $, choose, clamp, ready, still, tint } from './scene.js';
import { say } from './lang.js';

const MODELS = [['Spark 4B', 2.51, 'spark'], ['Gemma 4 12B', 6.87, 'gemma'], ['Qwen3.8 27B', 10.5, 'qwen'], ['Qwen3.6 35B', 21.9, 'qwen']];
const HORIZON = 626, EYE = .623;
const L = [864, 809], F = [1087, 824], R = [1268, 808], B = [1063, 793];
const mix = (a, b, t) => [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
const spot = (u, v) => mix(mix(L, F, u), mix(B, R, u), v);
const lift = (p, t) => [p[0], HORIZON + (p[1] - HORIZON) * (1 - t / EYE)];
const tall = gb => .13 + gb * .023;
const M = .13;
const base = [spot(M, M), spot(1 - M, M), spot(1 - M, 1 - M), spot(M, 1 - M)];

const canvas = $('slab'), x = canvas.getContext('2d'), world = $('world'), text = $('puts');

function makeGrain() {
  const g = document.createElement('canvas');
  g.width = g.height = 256;
  const y = g.getContext('2d'), d = y.createImageData(256, 256);
  for (let i = 0; i < 65536; i++) {
    const v = Math.random() * 255;
    d.data.set([v, v, v, Math.random() * 34], i * 4);
  }
  y.putImageData(d, 0, 0);
  for (let i = 0; i < 220; i++) {
    y.fillStyle = `rgba(30,30,30,${Math.random() * .35})`;
    y.beginPath();
    y.ellipse(Math.random() * 256, Math.random() * 256, Math.random() * 1.6 + .3, Math.random() * 1.1 + .3, 0, 0, 7);
    y.fill();
  }
  return x.createPattern(g, 'repeat');
}
const grain = makeGrain();

let current = -1, block = null, leaving = [], dust = [], flash = 0, shake = 0;
let on = true, queued = false, last = 0, swayX = 0, swayY = 0, mouseX = 0, mouseY = 0, scrolled = 0, scrollV = 0;
const motes = Array.from({ length: still ? 0 : 80 }, () => ({ u: Math.random(), w: Math.random() * 2 - 1, z: Math.random(), s: Math.random() * 6 }));

const path = p => {
  x.beginPath();
  p.forEach((a, i) => (i ? x.lineTo(...a) : x.moveTo(...a)));
  x.closePath();
};
const face = (p, fill) => { path(p); x.fillStyle = fill; x.fill(); x.fillStyle = grain; x.fill(); };

function stone(o) {
  const [, gb, mark] = MODELS[o.i];
  const [a0, f0, r0] = base.map(p => lift(p, o.y));
  const [a, f, r, k] = base.map(p => lift(p, o.y + tall(gb)));
  if (f[1] > HORIZON - 30) face([a, f, r, k], '#f4f3ee');
  let g = x.createLinearGradient(0, f[1], 0, f0[1]);
  g.addColorStop(0, '#aeada8');
  g.addColorStop(1, '#77766f');
  face([a, f, f0, a0], g);
  g = x.createLinearGradient(0, a0[1] - 26, 0, f0[1]);
  g.addColorStop(0, 'rgba(0,0,0,0)');
  g.addColorStop(1, 'rgba(0,0,0,.28)');
  x.fillStyle = g;
  x.fill();
  g = x.createLinearGradient(f[0], 0, r[0], 0);
  g.addColorStop(0, '#d3d2cc');
  g.addColorStop(1, '#efeee9');
  face([f, r, r0, f0], g);
  x.lineWidth = 2.2;
  x.lineJoin = 'round';
  x.strokeStyle = 'rgba(255,255,252,.85)';
  x.beginPath(); x.moveTo(...a); x.lineTo(...f); x.lineTo(...r); x.stroke();
  x.strokeStyle = 'rgba(255,255,255,.3)';
  x.beginPath(); x.moveTo(...f); x.lineTo(...f0); x.stroke();

  // the size, carved into the shaded face
  const w = f[0] - a[0], h = a0[1] - a[1], z = Math.min(34, h * .42);
  x.save();
  x.transform(1, (f0[1] - a0[1]) / w, 0, 1, a0[0], a0[1]);
  x.font = `500 ${z}px RHR`;
  x.textBaseline = 'alphabetic';
  for (const [dy, c] of [[1.4, 'rgba(255,255,255,.55)'], [0, 'rgba(26,26,25,.86)']]) {
    x.fillStyle = c;
    x.fillText(gb + ' GB', 18, -h * .09 - 6 + dy);
  }
  x.restore();

  // the mark, cut into the lit face with a bright lower lip like a real groove
  const rw = r[0] - f[0], rh = f0[1] - f[1], size = Math.min(rw * .42, rh * .6);
  const lip = tint(mark, '#ffffff', wake), cut = tint(mark, '#1c1c1b', wake);
  if (!ready(lip) || !ready(cut)) return;
  x.save();
  x.transform(1, (r0[1] - f0[1]) / rw, 0, 1, f0[0], f0[1]);
  const ix = (rw - size) / 2, iy = -rh / 2 - size / 2;
  x.globalAlpha = .95;
  x.drawImage(lip, ix + 1.2, iy + 1.6, size, size);
  x.globalAlpha = .62;
  x.drawImage(cut, ix, iy, size, size);
  x.restore();
}

function shadow(o) {
  const k = clamp(1 - o.y / 1.1, 0, 1);
  if (!k) return;
  const e = (1 - k) * .1;
  x.save();
  path([L, F, R, B]);
  x.clip();
  x.filter = `blur(${3 + (1 - k) * 14}px)`;
  x.fillStyle = `rgba(0,0,0,${.75 * k})`;
  path([spot(M - .09 - e, M - .07 - e), spot(1 - M + e, M - .07 - e), spot(1 - M + e, 1 - M + e), spot(M - .09 - e, 1 - M + e)]);
  x.fill();
  x.restore();
}

function land(speed, gb) {
  flash = 1;
  shake = Math.min(9, speed * (1 + gb * .13));
  for (let i = 0; i < 46 + gb * 3; i++) {
    const left = i % 2, p = left ? mix(base[0], base[1], Math.random()) : mix(base[1], base[2], Math.random());
    dust.push({
      x: p[0], y: p[1], vx: (left ? -1 : 1) * (20 + Math.random() * 120) * (.5 + gb * .05), vy: -Math.random() * 38,
      r: 1 + Math.random() * 2, l: 1, d: .45 + Math.random() * .7
    });
  }
}

const settled = () => {
  const [n, gb] = MODELS[block.i];
  say(text, `${n}，${gb} GB，放稳了`, `${n}, ${gb} GB. Steady.`);
};

function put(i) {
  if (i === current) return;
  current = i;
  if (block && !still) leaving.push({ ...block, v: 0 });
  block = { i, y: still ? 0 : 2.1, v: 0, wait: leaving.length ? .28 : 0, rest: still };
  const [n, gb] = MODELS[i];
  if (still) settled();
  else say(text, `${n}，${gb} GB，正在放上来`, `${n}, ${gb} GB, on its way down`);
  wake();
}

function move(dt) {
  if (block && !block.rest) {
    if (block.wait > 0) block.wait -= dt;
    else {
      block.v -= 5.4 * dt;
      block.y += block.v * dt;
      if (block.y <= 0) {
        const speed = -block.v;
        block.y = 0;
        if (speed > 1.4) land(speed, MODELS[block.i][1]);
        if (speed < .45) { block.v = 0; block.rest = true; settled(); } else block.v = speed * .13;
      }
    }
  }
  for (const o of leaving) { o.v += 6 * dt; o.y += o.v * dt; }
  leaving = leaving.filter(o => o.y < 2.6);
  flash *= Math.exp(-dt * 2.2);
  shake *= Math.exp(-dt * 8);
  swayX += (mouseX - swayX) * (1 - Math.exp(-dt * 1.4));
  swayY += (mouseY - swayY) * (1 - Math.exp(-dt * 1.4));
  scrollV += ((scrollY / innerHeight - scrolled) * 60 - scrollV * 14) * dt;
  scrolled += scrollV * dt;
  for (const d of dust) {
    d.vx *= Math.exp(-dt * 2.6);
    d.vy = d.vy * Math.exp(-dt * 2) + 5 * dt;
    d.x += d.vx * dt;
    d.y += d.vy * dt;
    d.l -= dt / d.d / 1.7;
  }
  dust = dust.filter(d => d.l > 0);
  for (const p of motes) {
    p.u += dt * (.006 + p.z * .012);
    if (p.u > 1) p.u = 0;
  }
}

function draw(now) {
  x.clearRect(0, 0, 1448, 1086);
  if (flash > .02) {
    const g = x.createLinearGradient(1360, 0, 1070, 840);
    g.addColorStop(0, `rgba(255,255,250,${flash * .2})`);
    g.addColorStop(1, 'rgba(255,255,250,0)');
    path([[1240, 0], [1448, 0], [1290, 860], [840, 860]]);
    x.fillStyle = g;
    x.fill();
  }
  leaving.forEach(stone);
  if (block) { shadow(block); stone(block); }
  for (const d of dust) {
    x.fillStyle = `rgba(226,225,220,${d.l * .42})`;
    x.beginPath(); x.arc(d.x, d.y, d.r * (2 - d.l), 0, 7); x.fill();
  }
  for (const p of motes) {
    const px = 1345 - 280 * p.u + p.w * (45 + 115 * p.u) + Math.sin(now * .0003 + p.s) * 9, py = -20 + 850 * p.u;
    x.fillStyle = `rgba(242,242,238,${Math.sin(p.u * Math.PI) * (.1 + .4 * p.z) * (1 - Math.abs(p.w) * .7)})`;
    x.beginPath(); x.arc(px, py, .6 + p.z * 1.2, 0, 7); x.fill();
  }
}

function frame(now) {
  queued = false;
  if (!on) return;
  if (still) { draw(now); return; }
  // when only the dust in the light is moving, 25 frames a second are enough
  const calm = block?.rest && !leaving.length && !dust.length && Math.abs(mouseX - swayX) + Math.abs(mouseY - swayY) < .004 && Math.abs(scrollV) < .002;
  if (!calm || now - last >= 40) {
    const dt = Math.min(.045, (now - last) / 1000);
    last = now;
    move(dt);
    draw(now);
    world.style.transform = `translate(${swayX * -10}px,${swayY * -6 + Math.sin(now * .07) * shake * .5}px) scale(${1.03 + Math.max(0, scrolled) * .2})`;
  }
  wake();
}

function wake() {
  if (queued || !on) return;
  queued = true;
  requestAnimationFrame(frame);
}

const buttons = choose('put', put);
addEventListener('pointermove', e => {
  mouseX = e.clientX / innerWidth - .5;
  mouseY = e.clientY / innerHeight - .5;
}, { passive: true });
new IntersectionObserver(e => { on = e.at(-1).isIntersecting; wake(); }).observe($('hero'));
document.fonts.load('500 30px RHR').finally(() => {
  wake();
  setTimeout(() => current < 0 && buttons[2].click(), still ? 0 : 1300);
});
