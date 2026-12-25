// 1. Basalt columns rise out of the dark and become the white page.
// 2. Six apps plug into the six letters of the wordmark; the p reaches down to the model.
import { $, at, choose, clamp, ease, scene, still } from './scene.js';
import { say } from './lang.js';

{
  const canvas = $('cols');
  let columns = [], pointer = -1;
  const S = scene(canvas, {
    size() {
      const n = innerWidth < 760 ? 16 : 34;
      if (columns.length === n) return;
      columns = Array.from({ length: n }, (_, i) => ({
        h: 0, v: 0, t: .2 + .8 * Math.abs(Math.sin(i * 1.9 + .6) * Math.cos(i * .73)), m: .7 + Math.random() * .7
      }));
    },
    step(dt) {
      if (still) return false;
      const p = clamp(scrollY / innerHeight, 0, 1), ramp = (a, b) => ease(clamp((p - a) / (b - a), 0, 1));
      const up = ramp(.02, .3) * (1 - .82 * ramp(.45, .95));
      let live = false;
      columns.forEach((o, i) => {
        const near = pointer < 0 || p < .04 ? 0 : Math.max(0, 1 - Math.abs((i + .5) / columns.length - pointer) * 9);
        const goal = o.t * up * .78 + near * .3;
        o.v += ((goal - o.h) * 62 / o.m - o.v * 9 / o.m) * dt;
        o.h += o.v * dt;
        if (Math.abs(goal - o.h) + Math.abs(o.v) > .0015) live = true;
      });
      return live;
    },
    draw(x, W, H) {
      const w = W / columns.length;
      columns.forEach((o, i) => {
        const h = clamp(o.h, 0, 1) * H, l = Math.round(i * w), r = Math.round((i + 1) * w);
        x.fillStyle = '#fff';
        x.fillRect(l, H - h, r - l, h);
        x.fillStyle = 'rgba(16,17,18,.07)';
        x.fillRect(l, H - h, 1, h);
      });
    }
  });
  addEventListener('scroll', S.wake, { passive: true });
  addEventListener('pointermove', e => {
    const r = canvas.getBoundingClientRect();
    pointer = e.clientY > r.top - 60 && e.clientY < r.bottom + 40 ? e.clientX / innerWidth : -1;
    S.wake();
  }, { passive: true });
}

{
  const INK = '#161718', N = 34;
  const loom = $('loom'), canvas = $('threads'), caption = $('cap');
  const label = b => b.querySelector('span').textContent;
  // the wordmark in its own units: stem x, stem top, and the outline of each letter
  const letters = [
    { x: 8, t: 36, p: 'M8 36V120M60 66A22 22 0 1 1 16 66A22 22 0 1 1 60 66' },
    { x: 88, t: 12, p: 'M88 12V96' },
    { x: 116, t: 17, p: 'M116 36V96', dot: true },
    { x: 144, t: 36, p: 'M144 36V96M144 66A22 22 0 0 1 188 66V96' },
    { x: 222, t: 18, p: 'M222 18V96M204 44H242' },
    { x: 260, t: 12, p: 'M260 12V96M260 66A22 22 0 0 1 304 66V96' }
  ].map(l => ({ ...l, path: new Path2D(l.p), glow: 0, v: 0 }));

  let app = 5, H = 0, k = 1, ox = 0, oy = 0, time = 0, intro = still ? 1 : 0, go = still, lastPoint = null;
  let appX = [], appBottom = [], modX = [], modTop = 0;
  const thread = () => ({ p: Array.from({ length: N }, () => ({ x: 0, y: 0, o: 0, v: 0 })) });
  const low = Object.assign(thread(), { goal: 0, at: 0, v: 0 });
  const kick = (q, a) => { if (!still) q.p.forEach((e, i) => { e.v += Math.sin(i / (N - 1) * Math.PI) * a; }); };

  const appButtons = choose('apps', i => {
    app = i;
    kick(up[i], 210);
    const a = label(appButtons[i]), m = label(modButtons[low.goal]);
    say(caption, `${a} 正在用 ${m}`, `${a} is using ${m}.`);
    S.wake();
  });
  const modButtons = choose('mods', i => {
    low.goal = i;
    up.forEach((q, j) => kick(q, (j % 2 ? -1 : 1) * 80));
    const m = label(modButtons[i]);
    say(caption, `换成 ${m}，上面的应用什么都不用改`, `Now ${m}. The apps above need no changes.`);
    S.wake();
  });
  const up = appButtons.map(thread);
  const colors = appButtons.map(b => getComputedStyle(b).getPropertyValue('--c').trim());

  function measure() {
    const box = loom.getBoundingClientRect();
    const tile = b => b.querySelector('b').getBoundingClientRect();
    appX = appButtons.map(b => tile(b).left - box.left + tile(b).width / 2);
    appBottom = appButtons.map(b => b.getBoundingClientRect().bottom - box.top + 6);
    modX = modButtons.map(b => tile(b).left - box.left + tile(b).width / 2);
    modTop = Math.min(...modButtons.map(b => b.getBoundingClientRect().top)) - box.top - 1;
  }
  function lay(q, ax, ay, bx, by) {
    q.p.forEach((e, j) => {
      const t = j / (N - 1);
      e.x = ax + (bx - ax) * ease(t);
      e.y = ay + (by - ay) * t;
    });
  }
  const layUp = (q, i) => lay(q, appX[i], appBottom[i], ox + letters[i].x * k, oy + letters[i].t * k);
  function layLow() {
    const f = clamp(Math.floor(low.at), 0, modX.length - 1), g = Math.min(modX.length - 1, f + 1);
    lay(low, ox + 8 * k, oy + 120 * k, modX[f] + (modX[g] - modX[f]) * (low.at - f), modTop);
  }
  function trace(x, { p }, amount) {
    const n = Math.max(2, Math.ceil(N * amount));
    x.beginPath();
    x.moveTo(p[0].x + p[0].o, p[0].y);
    for (let j = 1; j < n - 1; j++) {
      const a = p[j], b = p[j + 1];
      x.quadraticCurveTo(a.x + a.o, a.y, (a.x + a.o + b.x + b.o) / 2, (a.y + b.y) / 2);
    }
    if (amount >= 1) x.lineTo(p[N - 1].x, p[N - 1].y);
    x.stroke();
  }

  const S = scene(canvas, {
    enter() { go = true; S.wake(); },
    size(w, h) {
      H = h;
      k = Math.min(w * .62, H * 1.12, 820) / 342;
      ox = (w - 336 * k) / 2;
      oy = H * .52 - 64 * k;
      measure();
      up.forEach(layUp);
      layLow();
    },
    step(dt) {
      if (go) intro = Math.min(1, intro + dt / 1.5);
      low.v += ((low.goal - low.at) * 95 - low.v * 13) * dt;
      low.at += low.v * dt;
      if (still) low.at = low.goal;
      letters.forEach((l, i) => {
        const goal = i === app ? 1 : 0;
        l.v += ((goal - l.glow) * 120 - l.v * 17) * dt;
        l.glow += l.v * dt;
        if (still) l.glow = goal;
      });
      for (const { p } of [...up, low]) {
        const o = p.map(e => e.o);
        for (let j = 1; j < N - 1; j++) p[j].v += (((o[j - 1] + o[j + 1]) / 2 - o[j]) * 6200 - p[j].v * 2.7) * dt;
        for (let j = 1; j < N - 1; j++) p[j].o += p[j].v * dt;
      }
      layLow();
      time += dt;
      return !still;
    },
    draw(x) {
      const width = Math.max(3, 16 * k * .2), lines = ease(clamp(intro * 1.5, 0, 1)), word = ease(clamp(intro * 1.6 - .6, 0, 1));
      x.lineCap = x.lineJoin = 'round';
      up.forEach((q, i) => {
        const g = clamp(letters[i].glow, 0, 1);
        x.strokeStyle = colors[i];
        x.globalAlpha = .34 + .66 * g;
        x.lineWidth = width * (.62 + .7 * g);
        trace(x, q, lines);
      });
      x.globalAlpha = 1;
      x.strokeStyle = INK;
      x.lineWidth = width * 1.3;
      trace(x, low, word);

      x.save();
      x.translate(ox, oy);
      x.scale(k, k);
      x.lineWidth = 16;
      x.lineCap = 'butt';
      letters.forEach((l, i) => {
        for (const [color, alpha] of [[INK, 1], [colors[i], clamp(l.glow, 0, 1)]]) {
          if (alpha < .01) continue;
          x.globalAlpha = alpha * (still ? 1 : clamp(word * 2.4 - i * .22, 0, 1));
          x.strokeStyle = x.fillStyle = color;
          x.stroke(l.path);
          if (l.dot) { x.beginPath(); x.arc(116, 17, 9, 0, 7); x.fill(); }
        }
      });
      x.globalAlpha = still ? 1 : clamp(word * 2.4 - 1.3, 0, 1);
      x.fillStyle = INK;
      x.beginPath(); x.arc(332, 87, 10, 0, 7); x.fill();
      x.restore();
      x.globalAlpha = 1;

      if (still || intro < 1) return;
      x.fillStyle = '#fff';
      for (let j = 0; j < 3; j++) {
        const u = ease((time / 2.6 + j / 3) % 1);
        for (const { p } of [up[app], low]) {
          const f = Math.min(N - 1.01, u * (N - 1)), i = f | 0, a = p[i], b = p[i + 1], t = f - i;
          x.beginPath();
          x.arc(a.x + a.o + (b.x + b.o - a.x - a.o) * t, a.y + (b.y - a.y) * t, width * .34, 0, 7);
          x.fill();
        }
      }
    }
  });

  // crossing a thread with the pointer plucks it
  loom.addEventListener('pointermove', e => {
    const point = at(canvas, e);
    if (lastPoint) {
      for (const { p } of [...up, low]) {
        const gap = Math.abs(p[N - 1].y - p[0].y) / N;
        for (let j = 2; j < N - 2; j++) {
          if (Math.abs(p[j].y - point[1]) > gap * .6) continue;
          const px = p[j].x + p[j].o;
          if ((lastPoint[0] - px) * (point[0] - px) < 0) {
            const force = clamp((point[0] - lastPoint[0]) * 26, -640, 640);
            for (let g = -4; g <= 4; g++) if (j + g > 0 && j + g < N - 1) p[j + g].v += force * (1 - Math.abs(g) / 5);
          }
          break;
        }
      }
    }
    lastPoint = point;
    S.wake();
  });
  loom.addEventListener('pointerleave', () => { lastPoint = null; });
}
