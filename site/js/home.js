// Stir the data: the walls hold.
import { $, at, round, scene, still } from './scene.js';

const INK = '#101112', canvas = $('box');
let dots = [], W = 0, H = 0, pointer = null, stir = [0, 0], hits = [];
const box = () => {
  const w = Math.min(W * .78, H * 1.16), h = w * .64;
  return [W / 2 - w / 2, H * .44 - h / 2, w, h];
};

const S = scene(canvas, {
  size(w, h) {
    W = w;
    H = h;
    const [a, b, q, r] = box();
    dots = Array.from({ length: w < 460 ? 60 : 120 }, () => ({
      x: a + 20 + Math.random() * (q - 40), y: b + 20 + Math.random() * (r - 40),
      vx: (Math.random() - .5) * 50, vy: (Math.random() - .5) * 50, r: 3 + Math.random() * 4
    }));
  },
  step(dt) {
    const [a, b, w, h] = box(), wall = 7;
    for (const p of dots) {
      if (pointer) {
        const dx = p.x - pointer[0], dy = p.y - pointer[1], d = Math.hypot(dx, dy);
        if (d > 0 && d < 90) {
          const f = (1 - d / 90) * dt * 3;
          p.vx += (stir[0] * 7 + dx / d * 260) * f;
          p.vy += (stir[1] * 7 + dy / d * 260) * f;
        }
      }
      const speed = Math.hypot(p.vx, p.vy), drag = speed > 46 ? Math.exp(-dt * 1.1) : 1;
      p.vx *= drag;
      p.vy *= drag;
      p.x += p.vx * dt;
      p.y += p.vy * dt;
      const l = a + wall + p.r, r = a + w - wall - p.r, t = b + wall + p.r, u = b + h - wall - p.r;
      let hit = null;
      if (p.x < l) { p.x = l; p.vx = Math.abs(p.vx) * .92; hit = [a, p.y, false]; }
      if (p.x > r) { p.x = r; p.vx = -Math.abs(p.vx) * .92; hit = [a + w, p.y, false]; }
      if (p.y < t) { p.y = t; p.vy = Math.abs(p.vy) * .92; hit = [p.x, b, true]; }
      if (p.y > u) { p.y = u; p.vy = -Math.abs(p.vy) * .92; hit = [p.x, b + h, true]; }
      if (hit && speed > 90) hits.push({ hit, l: 1 });
    }
    hits.forEach(q => { q.l -= dt * 2.6; });
    hits = hits.filter(q => q.l > 0).slice(-60);
    stir = [stir[0] * .9, stir[1] * .9];
    return !still;
  },
  draw(x) {
    const [a, b, w, h] = box();
    x.fillStyle = x.strokeStyle = INK;
    for (const p of dots) { x.beginPath(); x.arc(p.x, p.y, p.r, 0, 7); x.fill(); }
    x.lineWidth = 10;
    round(x, a, b, w, h, 14);
    x.stroke();
    x.lineCap = 'round';
    for (const { hit: [hx, hy, flat], l } of hits) {
      const d = 26 * (1.3 - l * .5);
      x.strokeStyle = `rgba(185,131,40,${l})`;
      x.beginPath();
      x.moveTo(hx - (flat ? d : 0), hy - (flat ? 0 : d));
      x.lineTo(hx + (flat ? d : 0), hy + (flat ? 0 : d));
      x.stroke();
    }
    x.fillRect(W / 2 - w * .05, b + h + 5, w * .1, H * .09);
    round(x, W / 2 - w * .17, b + h + 5 + H * .09, w * .34, 10, 5);
    x.fill();
  }
});
canvas.addEventListener('pointermove', e => {
  const p = at(canvas, e);
  if (pointer) stir = [p[0] - pointer[0], p[1] - pointer[1]];
  pointer = p;
  S.wake();
});
canvas.addEventListener('pointerleave', () => { pointer = null; });
