// Every stone lands on the last one and the pile feels it.
import { $, ready, round, scene, still, tint } from './scene.js';
import { say } from './lang.js';

const TONES = ['#fbfbf9', '#dfe1e0', '#f2f0ea', '#c9cccd', '#ffffff', '#d6d3cb'];
const canvas = $('pile'), text = $('pilet');
let pile = [], dust = [], W = 0, H = 0, camera = 0, cameraV = 0, seed = 3;
const random = () => (seed = (seed * 16807) % 2147483647) / 2147483647;
const unit = () => Math.min(W * .62, H * .8);
const ground = () => H * .8;
const topOf = n => ground() - pile.slice(0, n).reduce((s, b) => s + b.h * unit(), 0);

const S = scene(canvas, {
  size(w, h) { W = w; H = h; },
  enter() { [0, 1, 2].forEach(i => setTimeout(add, still ? 0 : 200 + i * 420, true)); },
  step(dt) {
    let live = false;
    pile.forEach((b, i) => {
      if (b.y > 0) {
        live = true;
        b.v -= 2500 * dt;
        b.y += b.v * dt;
        if (b.y <= 0) {
          const speed = -b.v;
          b.y = 0;
          b.v = 0;
          if (speed > 150) {
            b.v = speed * .13;
            for (let k = i - 1; k >= 0; k--) pile[k].av += (k % 2 ? 1 : -1) * speed * .00016 * Math.max(0, 1 - (i - 1 - k) * .13);
            b.av += (random() - .5) * speed * .0006;
            const y = topOf(i), w = b.w * unit() / 2;
            for (let k = 0; k < 16; k++) {
              const side = k % 2 ? 1 : -1;
              dust.push({
                x: W / 2 + b.x * unit() + side * w * (.7 + random() * .3), y,
                vx: side * (30 + random() * 130), vy: -random() * 40, r: 1.4 + random() * 2.4, l: 1
              });
            }
          }
        }
      }
      b.av += (-b.a * 240 - b.av * 11) * dt;
      b.a += b.av * dt;
      if (Math.abs(b.a) + Math.abs(b.av) > .0006) live = true;
    });
    const goal = Math.max(0, H * .2 - topOf(pile.length));
    cameraV += ((goal - camera) * 50 - cameraV * 13) * dt;
    camera += cameraV * dt;
    if (still) camera = goal;
    for (const d of dust) {
      d.vx *= Math.exp(-dt * 3.2);
      d.vy += 50 * dt;
      d.x += d.vx * dt;
      d.y += d.vy * dt;
      d.l -= dt * 1.4;
    }
    dust = dust.filter(d => d.l > 0);
    return live || dust.length > 0 || Math.abs(goal - camera) + Math.abs(cameraV) > .3;
  },
  draw(x) {
    const U = unit(), by = ground(), bw = U * .98, bh = H * .155, cx = W / 2;
    x.save();
    x.translate(0, camera);
    let g = x.createRadialGradient(cx, 0, 0, cx, 0, bw * .72);
    g.addColorStop(0, 'rgba(20,21,22,.32)');
    g.addColorStop(1, 'rgba(20,21,22,0)');
    x.save();
    x.translate(0, by + bh + 2);
    x.scale(1, .06);
    x.fillStyle = g;
    x.fillRect(cx - bw, -bw, bw * 2, bw * 2);
    x.restore();
    g = x.createLinearGradient(cx - bw / 2, 0, cx + bw / 2, 0);
    g.addColorStop(0, '#3c3f42');
    g.addColorStop(1, '#232527');
    x.fillStyle = g;
    round(x, cx - bw / 2, by, bw, bh, [7, 7, 3, 3]);
    x.fill();
    const word = tint('plinth-wordmark', '#ffffff'), wh = bh * .46, ww = wh * 342 / 128;
    if (ready(word)) x.drawImage(word, cx - ww / 2, by + bh / 2 - wh * .43, ww, wh);

    let y = by;
    for (const b of pile) {
      const w = b.w * U, h = b.h * U;
      x.save();
      x.translate(cx + b.x * U, y - b.y);
      x.rotate(b.a);
      g = x.createLinearGradient(-w / 2, -h, w / 2, 0);
      g.addColorStop(0, b.tone);
      g.addColorStop(1, '#b7babb');
      x.fillStyle = g;
      round(x, -w / 2, -h, w, h - 1.5, b.r);
      x.fill();
      x.fillStyle = 'rgba(255,255,255,.6)';
      round(x, -w / 2 + b.r, -h, w - b.r * 2, 1.5, 1);
      x.fill();
      const mark = b.marked && tint('kofi', '#6b6f72', S.paint);
      if (mark && ready(mark)) {
        const k = Math.min(h * .5, w * .3);
        x.globalAlpha = .75;
        x.drawImage(mark, -k / 2, -h / 2 - k / 2, k, k);
      }
      x.restore();
      y -= h;
    }
    for (const d of dust) {
      x.fillStyle = `rgba(120,125,130,${d.l * .5})`;
      x.beginPath();
      x.arc(d.x, d.y, d.r * (1.6 - d.l * .6), 0, 7);
      x.fill();
    }
    x.restore();
    if (camera > 1) {
      // a tall pile runs out of the picture: fade it, no hard cut
      const f = H * .16;
      g = x.createLinearGradient(0, H - f, 0, H);
      g.addColorStop(0, 'rgba(0,0,0,0)');
      g.addColorStop(1, `rgba(0,0,0,${Math.min(1, camera / 60)})`);
      x.globalCompositeOperation = 'destination-out';
      x.fillStyle = g;
      x.fillRect(0, H - f, W, f);
      x.globalCompositeOperation = 'source-over';
    }
  }
});
tint('plinth-wordmark', '#ffffff', S.paint);

function add(quiet) {
  const n = pile.length;
  pile.push({
    w: Math.max(.3, .8 - n * .045) - random() * .08, h: .085 + random() * .075, x: (random() - .5) * .07,
    r: 7 + random() * 7, tone: TONES[n % TONES.length], y: still ? 0 : H * .95, v: 0, a: 0, av: 0, marked: n % 4 === 2
  });
  if (quiet !== true) {
    if (n < 11) say(text, `第 ${n + 1} 块，稳得很`, `Stone ${n + 1}. Rock solid.`);
    else say(text, `已经 ${n + 1} 块了，Plinth 还托得住`, `${n + 1} stones, and Plinth still holds.`);
  }
  S.wake();
}
$('pileb').addEventListener('click', add);
canvas.addEventListener('click', add);
