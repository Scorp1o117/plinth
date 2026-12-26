// Engines trade momentum, the model stays put.
// What is still to come is only an outline: it slides in the same way, then hovers and never settles.
import { $, QWEN, choose, pic, ready, round, scene, still, tint } from './scene.js';
import { onLang, pick, say } from './lang.js';

const ENGINES = [['llama.cpp', 'engine-llama'], ['Strata', 'engine-strata'], ['PolyStrata', 'engine-polystrata'], ['Basalt', 'engine-basalt']];
// in the order of the buttons, after the engines
const SOON = [['语音识别', 'Speech to text', 'soon-asr'], ['语音合成', 'Text to speech', 'soon-tts'],
  ['图片生成', 'Image generation', 'soon-image'], ['更多', 'More', 'soon-more']];
const soon = i => SOON[i - ENGINES.length];
let current = 0, line = [{ i: 0, x: 0, v: 0, up: 0 }], W = 0, bob = 0, bobV = 0;
// what the block shows, and how far off the base the outline hovers (0 to 1)
let face = 0, before = 0, mix = 1, hover = 0, hoverV = 0, time = 0;
const slabWidth = () => Math.min(W * .56, 420);
const float = () => hover * (13 + (still ? 0 : Math.sin(time * 1.9) * 3.5));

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

function outline(x, a, b, w, h, r) {
  round(x, a, b, w, h, r);
  x.fillStyle = 'rgba(255,255,255,.055)';
  x.fill();
  x.setLineDash([8, 6]);
  x.lineWidth = 1.5;
  x.strokeStyle = 'rgba(255,255,255,.62)';
  x.stroke();
  x.setLineDash([]);
}
function block(x, i, a, b, m, alpha) {
  if (alpha <= 0) return;
  x.globalAlpha = alpha;
  const to = soon(i), icon = to ? tint(to[2], '#ffffff') : pic(QWEN);
  if (to) outline(x, a, b, m, m, m * .09);
  else slab(x, a, b, m, m, '#ffffff', '#e2e2de', m * .09);
  if (ready(icon)) x.drawImage(icon, a + m * .25, b + m * .25, m * .5, m * .5);
  x.globalAlpha = 1;
}
function arrive(i) {
  if (soon(i) || soon(face)) { before = face; mix = 0; }
  face = i;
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
        arrive(next.i);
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
    const goal = soon(face) ? 1 : 0;
    hoverV += ((goal - hover) * 70 - hoverV * 11) * dt;
    hover += hoverV * dt;
    mix = Math.min(1, mix + dt / .35);
    time += dt;
    for (const o of line) if (soon(o.i) && !o.hit) o.up = float();
    if (live || goal > 0 || mix < 1 || Math.abs(hover) + Math.abs(hoverV) > .003 || Math.abs(bob) + Math.abs(bobV) > .05) return true;
    // at rest, exactly in place
    next.x = next.v = bob = bobV = hover = hoverV = 0;
    return false;
  },
  draw(x, W, H) {
    const w = slabWidth(), h = Math.min(104, H * .19), cx = W / 2, y = H * .55, m = Math.min(H * .36, w * .6);
    const top = y - m - 4 + bob - float();
    if (mix < 1) block(x, before, cx - m / 2, top, m, 1 - mix);
    block(x, face, cx - m / 2, top, m, mix);
    for (const o of line) {
      const to = soon(o.i);
      if (to) {
        const b = y - o.up, size = Math.max(15, h * .27);
        outline(x, cx - w / 2 + o.x, b, w, h, 12);
        x.textAlign = 'center';
        x.fillStyle = '#f1f1ef';
        x.font = `500 ${size}px RHR`;
        x.fillText(pick(to[0], to[1]), cx + o.x, b + h * .47);
        x.fillStyle = '#b9bdc0';
        x.font = `400 ${Math.max(12, size * .66)}px RHR`;
        x.fillText(pick('即将上线', 'Coming soon'), cx + o.x, b + h * .77);
        continue;
      }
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
SOON.forEach(([, , icon]) => tint(icon, '#ffffff', S.paint));
tint('plinth-wordmark', '#ffffff', S.paint);
pic(QWEN, S.paint);
onLang(S.paint);

choose('engs', i => {
  if (i === current) return;
  current = i;
  const to = soon(i);
  if (to) say($('engst'), `${to[0]}即将上线，现在还不能用`, `${to[1]}: coming soon, not available yet.`);
  else say($('engst'), `换成 ${ENGINES[i][0]}，模型没动`, `Now ${ENGINES[i][0]}. The model has not moved.`);
  if (still) {
    arrive(i);
    mix = 1;
    hover = to ? 1 : 0;
    line = [{ i, x: 0, v: 0, up: to ? float() : 0 }];
    S.paint();
    return;
  }
  line = line.slice(-1);
  line.push({ i, x: W * .5 + slabWidth() / 2 + 20, v: -700, up: 0 });
  S.wake();
});
