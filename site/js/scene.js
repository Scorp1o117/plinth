export const still = matchMedia('(prefers-reduced-motion: reduce)').matches;
export const $ = id => document.getElementById(id);
export const clamp = (v, a, b) => Math.max(a, Math.min(b, v));
export const ease = t => t * t * (3 - 2 * t);

// A flat canvas that runs only while it is on screen and something in it is moving.
// step() returns true as long as there is motion left; wake() starts it again.
export function scene(canvas, { size, step, draw, enter }) {
  const x = canvas.getContext('2d');
  let W = 0, H = 0, D = 1, on = false, running = false, last = 0, seen = false;
  const paint = () => {
    x.setTransform(D, 0, 0, D, 0, 0);
    x.clearRect(0, 0, W, H);
    draw(x, W, H);
  };
  const fit = () => {
    D = Math.min(2, devicePixelRatio);
    W = canvas.clientWidth;
    H = canvas.clientHeight;
    canvas.width = W * D;
    canvas.height = H * D;
    size?.(W, H);
    paint();
  };
  const loop = now => {
    if (!on) { running = false; return; }
    const dt = Math.min(.034, (now - last) / 1000);
    last = now;
    let live = false;
    for (let i = 0; i < 2; i++) live = step(dt / 2, now, W, H) || live;
    paint();
    if (live) requestAnimationFrame(loop);
    else running = false;
  };
  const wake = () => {
    if (!on || running) return;
    running = true;
    last = performance.now();
    requestAnimationFrame(loop);
  };
  new ResizeObserver(fit).observe(canvas);
  new IntersectionObserver(entries => {
    const e = entries.at(-1);
    on = e.isIntersecting;
    if (!on) return;
    if (!seen && e.intersectionRatio >= .35) { seen = true; enter?.(); }
    wake();
  }, { threshold: [0, .35] }).observe(canvas);
  // labels can wrap differently once the real font is in
  document.fonts.ready.then(() => W && fit());
  return { wake, paint };
}

export const at = (el, e) => {
  const r = el.getBoundingClientRect();
  return [e.clientX - r.left, e.clientY - r.top];
};

export function round(x, a, b, w, h, r) {
  x.beginPath();
  x.roundRect(a, b, w, h, r);
}

// The buttons are in the HTML. Exactly one of them is pressed.
export function choose(id, onPick) {
  const buttons = [...$(id).querySelectorAll('button')];
  buttons.forEach((b, i) => b.addEventListener('click', () => {
    buttons.forEach((k, j) => k.setAttribute('aria-pressed', j === i));
    onPick(i);
  }));
  return buttons;
}

// Images for the canvases: a colour file, or a symbol of the inline sprite in a given colour.
const cache = {};
export function pic(src, onLoad) {
  const im = cache[src] ??= Object.assign(new Image(), { src });
  if (onLoad && !im.complete) im.addEventListener('load', onLoad);
  return im;
}
export function tint(name, color, onLoad) {
  const key = name + color;
  if (!cache[key]) {
    const s = $('i-' + name);
    const [, , w, h] = s.getAttribute('viewBox').split(' ');
    const attrs = [...s.attributes].filter(a => a.name !== 'id').map(a => `${a.name}="${a.value}"`).join(' ');
    const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${w * 4}" height="${h * 4}" ${attrs}>${s.innerHTML}</svg>`;
    cache[key] = new Image();
    cache[key].src = 'data:image/svg+xml,' + encodeURIComponent(svg.replaceAll('currentColor', color));
  }
  if (onLoad && !cache[key].complete) cache[key].addEventListener('load', onLoad);
  return cache[key];
}
export const ready = im => im.complete && im.naturalWidth > 0;
export const QWEN = './assets/icons/qwen.svg';
