// The window assembles from strips like basalt columns, then the plain picture takes over.
import { $, still } from './scene.js';
import { isEn, onLang } from './lang.js';

const frame = $('strips'), img = frame.querySelector('img');
let strips = [], on = false, open = false, running = false, last = 0;

function language() {
  frame.querySelectorAll('source, img').forEach(el => {
    const name = el.tagName === 'IMG' ? 'src' : 'srcset';
    const next = el.getAttribute(name).replace(/workspace-\w+/, isEn() ? 'workspace-en' : 'workspace-zh');
    if (el.getAttribute(name) !== next) el.setAttribute(name, next);
  });
}
onLang(language);
language();

function build() {
  const n = innerWidth < 760 ? 9 : 16;
  strips = Array.from({ length: n }, (_, i) => {
    const el = document.createElement('i');
    el.style.cssText = `left:${i * 100 / n}%;width:calc(${100 / n}% + .6px);background-size:${n * 100}% 100%;background-position:${i * 100 / (n - 1)}% 0`;
    if (i === 0) el.style.borderRadius = '14px 0 0 14px';
    if (i === n - 1) el.style.borderRadius = '0 14px 14px 0';
    const s = { el, y: 1, v: 0, t: .25 + .75 * Math.abs(Math.sin(i * 2.1 + .4)), m: .7 + Math.random() * .6 };
    el.style.transform = `translateY(${s.t * 62}%)`;
    return s;
  });
  frame.append(...strips.map(s => s.el));
  frame.classList.add('building');
}
const skin = () => strips.forEach(s => { s.el.style.backgroundImage = `url("${img.currentSrc}")`; });

function tick(now) {
  const dt = Math.min(.034, (now - last) / 1000);
  last = now;
  let live = false;
  for (const s of strips) {
    s.v += (-s.y * 58 / s.m - s.v * 11 / s.m) * dt;
    s.y += s.v * dt;
    if (Math.abs(s.y) + Math.abs(s.v) > .001) live = true;
    else s.y = 0;
    s.el.style.transform = `translateY(${(s.y * s.t * 62).toFixed(2)}%)`;
  }
  running = live && on;
  if (running) requestAnimationFrame(tick);
  else if (!live) {
    frame.classList.remove('building');
    strips.forEach(s => s.el.remove());
    strips = [];
  }
}
function wake() {
  if (!on || !open || running || !strips.length || !img.complete) return;
  running = true;
  last = performance.now();
  requestAnimationFrame(tick);
}

if (!still) {
  build();
  img.addEventListener('load', () => { skin(); wake(); });
  if (img.complete && img.currentSrc) skin();
  new IntersectionObserver(e => { on = e.at(-1).isIntersecting; wake(); }, { rootMargin: '20% 0px' }).observe($('show'));
  new IntersectionObserver((e, o) => {
    if (!e.at(-1).isIntersecting) return;
    open = true;
    o.disconnect();
    wake();
  }, { rootMargin: '0px 0px -22% 0px' }).observe(frame);
}
