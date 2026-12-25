// Engines trade momentum, the model stays put.
import { $, QWEN, choose, pic, ready, round, scene, still, tint } from './scene.js';

const ENGINES = [['llama.cpp', 'engine-llama'], ['Strata', 'engine-strata'], ['PolyStrata', 'engine-polystrata'], ['Basalt', 'engine-basalt']];
let current = 0, line = [{ i: 0, x: 0, v: 0 }], W = 0, bob = 0, bobV = 0;
const slabWidth = () => Math.min(W * .56, 420);

function slab(x, a, b, w, h, from, to, r) {
  const g = x.createLinearGradient(a, b, a + w, b + h);
  g.addColorStop(0, from);
  g.addColorStop(1, to);
  x.fillStyle = g;
  round(x, a, b, w, h, r);
  x.fill();
  x.fillStyle = 'rgba(255,255,255,.22)';
  round(x, a + r * .7, b, w - r * 1.4, 1.5, 1);
  x.fill();
}

const S = scene($('eng'), {
  size(w) { W = w; },
  step(dt) {
    const w = slabWidth(), next = line.at(-1);
    let live = false;
    if (line.length > 1) {
      const old = line.at(-2);
      next.v += ((0 - next.x) * 46 - next.v * 9.5) * dt;
      if (next.x - old.x < w + 4 && !old.hit) {
        old.hit = true;
        old.v = next.v * 1.5 - 240;
        next.v *= .45;
        bobV -= 46;
      }
      if (old.hit) old.v *= Math.exp(-dt * .5);
    } else {
      next.v += ((0 - next.x) * 90 - next.v * 16) * dt;
    }
    for (const o of line) {
      o.x += o.v * dt;
      if (Math.abs(o.v) > .4 || (o === next && Math.abs(o.x) > .3)) live = true;
    }
    line = line.filter(o => o === next || o.x > -W);
    bobV += (-bob * 210 - bobV * 12) * dt;
    bob += bobV * dt;
    return live || Math.abs(bob) + Math.abs(bobV) > .05;
  },
  draw(x, W, H) {
    const w = slabWidth(), h = Math.min(104, H * .19), cx = W / 2, y = H * .55, m = Math.min(H * .36, w * .6);
    slab(x, cx - m / 2, y - m - 4 + bob, m, m, '#ffffff', '#e2e2de', m * .09);
    const model = pic(QWEN);
    if (ready(model)) x.drawImage(model, cx - m * .25, y - m * .75 - 4 + bob, m * .5, m * .5);
    for (const o of line) {
      const on = o === line.at(-1), [name, icon] = ENGINES[o.i], k = h * .36, im = tint(icon, '#ffffff');
      slab(x, cx - w / 2 + o.x, y, w, h, on ? '#6b7074' : '#43474a', on ? '#4b4f52' : '#303335', 12);
      x.font = `500 ${h * .3}px RHR`;
      x.textAlign = 'left';
      const left = cx + o.x - (x.measureText(name).width + k + 14) / 2;
      if (ready(im)) x.drawImage(im, left, y + h / 2 - k / 2, k, k);
      x.fillStyle = '#fff';
      x.fillText(name, left + k + 14, y + h / 2 + h * .11);
    }
    const by = y + h + 4, bh = H - by - 4, word = tint('plinth-wordmark', '#ffffff'), wh = bh * .44, ww = wh * 342 / 128;
    slab(x, cx - w * .62, by, w * 1.24, bh, '#2b2e30', '#1c1e1f', 12);
    if (!ready(word)) return;
    x.globalAlpha = .9;
    x.drawImage(word, cx - ww / 2, by + bh / 2 - wh * .43, ww, wh);
    x.globalAlpha = 1;
  }
});
ENGINES.forEach(([, icon]) => tint(icon, '#ffffff', S.paint));
tint('plinth-wordmark', '#ffffff', S.paint);
pic(QWEN, S.paint);

choose('engs', i => {
  if (i === current) return;
  current = i;
  if (still) {
    line = [{ i, x: 0, v: 0 }];
    S.paint();
    return;
  }
  line = line.slice(-1);
  line.push({ i, x: W * .5 + slabWidth() / 2 + 20, v: -700 });
  S.wake();
});
