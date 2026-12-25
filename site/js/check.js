// Read the header, decide, download, survive a cut cable.
import { $, QWEN, clamp, pic, ready, round, scene } from './scene.js';
import { onLang, pick, say } from './lang.js';

const MODEL = 'Qwen3.8 27B', SIZE = '10.5 GB', INK = '#1c1e20', SAND = '#b98328';
const go = $('go'), again = $('again'), status = $('st');
let mode = 'idle', scan = 0, got = 0, cut = 0, cutV = 0;
let columns = 24, cells = [];

function set(next, button, text) {
  mode = next;
  go.hidden = !button;
  if (button) say(go, ...button);
  say(status, ...text);
  S.wake();
}
const percent = () => Math.floor(got / cells.length * 100);
const PULL = ['拔掉网线', 'Pull the cable'];

const S = scene($('file'), {
  size(w, h) {
    const g = w < 460 ? 16 : 24, rows = Math.max(8, Math.floor((h - 96) / (w / g))), n = g * rows;
    columns = g;
    if (n === cells.length) return;
    got = cells.length ? got / cells.length * n : got;
    cells = Array.from({ length: n }, (_, i) => ({ on: i < got, s: i < got ? 1 : 0, v: 0, j: Math.random() }));
  },
  step(dt) {
    let live = false;
    if (mode === 'scan') {
      live = true;
      scan += dt / 1.1;
      cells[0].on = true;
      if (scan >= 1) {
        got = 1;
        set('ok', ['开始下载', 'Download'],
          [`读完了：${MODEL}，${SIZE}，16 GB 显存放得下`, `Done: ${MODEL}, ${SIZE}. It fits in 16 GB of video memory.`]);
      }
    }
    if (mode === 'down') {
      live = true;
      const before = percent();
      got = Math.min(cells.length, got + dt * cells.length / 7);
      for (let i = 0; i < Math.floor(got); i++) cells[i].on = true;
      if (percent() !== before) say(status, `正在下载，${percent()}%，边下边校验`, `Downloading, ${percent()}%, checked as it arrives`);
      if (got >= cells.length) {
        again.hidden = false;
        const focused = document.activeElement === go;
        set('done', null, ['全部到齐，校验通过，可以启动了', 'All here and verified. Ready to start.']);
        if (focused) again.focus();
      }
    }
    cutV += (((mode === 'cut' ? 1 : 0) - cut) * 140 - cutV * 13) * dt;
    cut += cutV * dt;
    if (Math.abs(cutV) > .002) live = true;
    for (const q of cells) {
      const goal = q.on ? 1 : 0;
      q.v += ((goal - q.s) * (150 + q.j * 90) - q.v * 13) * dt;
      q.s += q.v * dt;
      if (Math.abs(goal - q.s) + Math.abs(q.v) > .004) live = true;
    }
    return live;
  },
  draw(x, W) {
    const s = W / columns, top = 70, z = s - 3;
    cells.forEach((q, i) => {
      const a = (i % columns) * s, b = top + Math.floor(i / columns) * s;
      x.fillStyle = '#d3d7d9';
      round(x, a + 1, b + 1, z, z, z * .24);
      x.fill();
      if (q.s <= .01) return;
      const k = clamp(q.s, 0, 1.1) * z;
      x.fillStyle = i ? INK : SAND;
      round(x, a + 1 + (z - k) / 2, b + 1 + (z - k) / 2, k, k, k * .24);
      x.fill();
    });
    if (mode === 'scan') {
      x.fillStyle = SAND;
      round(x, s * scan, top - 8, 3.5, s + 14, 2);
      x.fill();
    }
    if (mode === 'idle' || mode === 'scan' || mode === 'ok') {
      const label = pick(`${MODEL}，${SIZE}`, `${MODEL}, ${SIZE}`), icon = pic(QWEN);
      x.font = '500 16px RHR';
      x.fillStyle = '#141516';
      x.textAlign = 'right';
      x.fillText(label, W, top - 18);
      if (ready(icon)) x.drawImage(icon, W - x.measureText(label).width - 32, top - 36, 22, 22);
      x.textAlign = 'left';
      x.font = '700 15px RHR';
      x.fillStyle = '#7d5510';
      x.fillText(pick('文件头', 'Header'), 0, top - 18);
      return;
    }
    // the cable: two halves of a plug
    const m = W * .5, g = clamp(cut, -.05, 1.2) * 34;
    x.strokeStyle = x.fillStyle = INK;
    x.lineCap = 'round';
    x.lineWidth = 5;
    x.beginPath();
    x.moveTo(W, 26);
    x.bezierCurveTo(W * .8, 26 + cut * 20, W * .66, 26 - cut * 6, m + g + 22, 26);
    x.moveTo(m - g - 22, 26);
    x.bezierCurveTo(W * .34, 26 + cut * 10, W * .2, 26 + cut * 22, 0, 26);
    x.stroke();
    round(x, m - g - 24, 15, 22, 22, 4);
    x.fill();
    round(x, m + g + 2, 15, 22, 22, 4);
    x.fill();
    if (cut > .3) x.fillStyle = SAND;
    x.fillRect(m + g - 7, 20, 10, 3.5);
    x.fillRect(m + g - 7, 28.5, 10, 3.5);
  }
});
onLang(S.paint);
pic(QWEN, S.paint);

go.addEventListener('click', () => {
  if (mode === 'idle') {
    scan = 0;
    set('scan', ['正在读', 'Reading'], ['只读最前面一小块', 'Only the first small piece is read']);
  } else if (mode === 'ok') {
    set('down', PULL, ['正在下载', 'Downloading']);
  } else if (mode === 'down') {
    set('cut', ['插回网线', 'Plug it back in'],
      [`网断了，已经下好的 ${percent()}% 都还在`, `Offline. The ${percent()}% you already have is safe.`]);
  } else if (mode === 'cut') {
    set('down', PULL, ['接着刚才的位置继续', 'Picking up where it stopped']);
  }
});
again.addEventListener('click', () => {
  got = 0;
  cells.forEach(q => { q.on = false; });
  again.hidden = true;
  set('idle', ['读文件头', 'Read the header'],
    ['每个小格是文件的一小块，现在一块都还没下', 'Each square is a small piece of the file. None are downloaded yet.']);
  go.focus();
});
