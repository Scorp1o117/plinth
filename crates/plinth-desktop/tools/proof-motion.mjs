// Proof of motion: slows the app's animations (CDP Animation.setPlaybackRate 0.1) and captures frame strips of the
// motions that matter, in both themes, then lays each strip out as a contact sheet. Dev build, throw-away profile,
// nothing leaves this machine (the site is served from a loopback port for the same run).
//   node tools/proof-motion.mjs        build first: cargo build -p plinth-desktop --features custom-protocol
// Env: PLINTH_PLAYWRIGHT_FROM (any file next to a node_modules with playwright-core), PLINTH_PROOF_DIR (default <workspace>/tmp).
import { createServer } from 'node:http';
import { createReadStream, existsSync, mkdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createRequire } from 'node:module';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const require = createRequire(process.env.PLINTH_PLAYWRIGHT_FROM || path.join(here, '../../../design/mockups/package.json'));
const { chromium } = require('playwright-core');

const shots = path.join(here, '../screenshots/motion');
const siteShots = path.join(here, '../../../site/screenshots/motion');
const base = process.env.PLINTH_PROOF_DIR || `${WORK}/tmp`;
// the raw frames are scratch; the contact sheets are what the repository keeps
const rawDir = path.join(base, 'proof-motion-frames');
const profile = `${base}/proof-motion-profile`;
const SITE = path.join(here, '../../../site');

const t0 = Date.now();
const say = (...a) => console.log(`[${((Date.now() - t0) / 1000).toFixed(1)}s]`, ...a);
const results = [];
const check = (name, ok, detail = '') => { results.push({ name, ok, detail }); say(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  -- ' + detail : ''}`); };
const skip = (name, why) => { results.push({ name, ok: true, detail: 'skipped: ' + why }); say(`SKIP  ${name}  -- ${why}`); };
const report = { app: {}, site: {}, measured: {} };
/** Frames are collected first and laid out at the very end: a headless browser window switched on mid-run can make
 *  Windows treat the app window as occluded, and WebView2 then stops delivering samples to it. */
const sheets = [];

rmSync(rawDir, { recursive: true, force: true });
mkdirSync(rawDir, { recursive: true });
mkdirSync(siteShots, { recursive: true });
rmSync(profile, { recursive: true, force: true });
mkdirSync(profile, { recursive: true });
// A throw-away library: the engine host (and its metrics sampler) only starts when a library is chosen, and the monitor
// page needs it. It stays empty: nothing is downloaded, converted or started.
const lib = `${base}/proof-motion-library`;
rmSync(lib, { recursive: true, force: true });
mkdirSync(lib, { recursive: true });
// First run already finished, light theme: the tutorial must not open over the captures.
writeFileSync(`${profile}/desktop-ui.json`, JSON.stringify({ theme: 'light', onboarding: { done: true, step: 8, choices: {} }, current_model: null }));
writeFileSync(`${profile}/settings.json`, JSON.stringify({
  schema: 1, library_root: lib, library_roots: [lib], active_library: lib,
  endpoints: ['https://hf-mirror.com', 'https://huggingface.co'],
  gateway_port: 17870, language: 'zh-CN', telemetry: false,
}));

/* ---------- contact sheets, drawn in headless Edge (no image library in the project) ---------- */
let sheetBrowser;
/** PNG size from the IHDR header, so a narrow crop is not blown up into a tall column. */
function pngSize(file) {
  const b = readFileSync(file).subarray(0, 24);
  return { w: b.readUInt32BE(16), h: b.readUInt32BE(20) };
}
async function sheet(frames, out, { width = 300 } = {}) {
  if (!sheetBrowser) sheetBrowser = await chromium.launch({ channel: 'msedge', headless: true });
  const first = pngSize(frames[0]);
  const cell = Math.min(width, first.w);
  const cols = first.w < 240 ? 6 : 4;
  const rows = Math.ceil(frames.length / cols);
  const page = await sheetBrowser.newPage({ viewport: { width: cols * (cell + 10) + 10, height: rows * 80 } });
  const cells = frames.map((f, i) => `<figure><img src="file://${f.replace(/\\/g, '/')}"><figcaption>${i + 1}</figcaption></figure>`).join('');
  const file = path.join(base, 'motion-sheet.html');
  writeFileSync(file, `<!doctype html><meta charset="utf-8"><style>
    body { margin: 0; padding: 8px; background: #f4f5f5; font: 11px system-ui, sans-serif; color: #333; }
    main { display: grid; grid-template-columns: repeat(${cols}, ${cell}px); gap: 8px; align-items: start; }
    figure { margin: 0; background: #fff; border-radius: 6px; overflow: hidden; }
    img { display: block; width: ${cell}px; height: auto; }
    figcaption { padding: 2px 6px; font-variant-numeric: tabular-nums; }
  </style><main>${cells}</main>`);
  await page.goto(`file://${file.replace(/\\/g, '/')}`, { waitUntil: 'load' });
  await page.screenshot({ path: out, fullPage: true });
  await page.close();
}

/* ---------- the app ---------- */
const app = await launch({ data: profile, port: 9346, env: { PLINTH_CHECK_DELAY_SECS: '99999' } });
const { page } = app;
await page.setViewportSize({ width: 1280, height: 800 });
await page.waitForTimeout(3000);
const cdp = await page.context().newCDPSession(page);
await cdp.send('Animation.enable');
await cdp.send('Animation.setPlaybackRate', { playbackRate: 0.1 });
const theme = (mode) => page.evaluate((m) => { document.documentElement.dataset.theme = m; }, mode);

/** Waits until every finite animation and transition on the page has finished (never disables motion). */
async function settle(limit = 9000) {
  await page.evaluate((ms) => new Promise((done) => {
    const t0 = performance.now();
    const tick = () => {
      const running = document.getAnimations().filter((a) => a.playState === 'running' && (a.effect?.getTiming().iterations ?? 1) !== Infinity);
      if (!running.length || performance.now() - t0 > ms) done();
      else requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);
  }), limit);
}

const rect = (sel, pad = 16, extraBottom = 0) => page.evaluate(([s, p, b]) => {
  const el = document.querySelector(s);
  if (!el) return null;
  el.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  const r = el.getBoundingClientRect();
  const x = Math.max(0, r.x - p), y = Math.max(0, r.y - p);
  return { x: Math.round(x), y: Math.round(y), width: Math.round(Math.min(innerWidth - x, r.width + p * 2)), height: Math.round(Math.min(innerHeight - y, r.height + p * 2 + b)) };
}, [sel, pad, extraBottom]);

async function go(hash) {
  await page.evaluate((h) => { location.hash = h; }, hash);
  await settle();
  await page.waitForTimeout(150);
}

/**
 * Captures `count` frames with `gap` ms between them while `start` runs. Returns the frames plus how many animations
 * were in flight, so a strip that caught nothing fails instead of shipping an empty sheet.
 */
async function strip(name, mode, { start, clip, count = 12, gap = 60, hold = null, release = null, measure = null, rate = null, pause = 0, tail = 0 } = {}) {
  const dir = path.join(rawDir, mode);
  mkdirSync(dir, { recursive: true });
  const frames = [];
  const values = [];
  let seen = 0;
  const grab = async () => {
    const f = path.join(dir, `${name}-${String(frames.length + 1).padStart(2, '0')}.png`);
    await page.screenshot({ path: f, ...(clip ? { clip } : {}) });
    frames.push(f);
  };
  // A fast-starting spring covers most of its distance in the first tenth: those strips are slowed further so the
  // frames can show the path, not only the landing.
  if (rate) await cdp.send('Animation.setPlaybackRate', { playbackRate: rate });
  const trigger = start ? start() : Promise.resolve();
  if (hold) await hold();
  for (let i = 0; i < count; i++) {
    await grab();
    seen = Math.max(seen, await page.evaluate(() => document.getAnimations().filter((a) => (a.effect?.getTiming().iterations ?? 1) !== Infinity).length));
    if (measure) values.push(await measure());
    await page.waitForTimeout(gap);
  }
  // a second act (a toast dwell then its fall): the pause is left unphotographed on purpose
  if (pause) await page.waitForTimeout(pause);
  for (let i = 0; i < tail; i++) {
    await grab();
    if (measure) values.push(await measure());
    await page.waitForTimeout(gap);
  }
  if (release) await release();
  await trigger;
  if (rate) await cdp.send('Animation.setPlaybackRate', { playbackRate: 0.1 });
  await settle();
  const out = path.join(shots, `${name}-${mode}.png`);
  sheets.push({ frames, out });
  report.app[`${name}-${mode}`] = { frames: frames.length, animations: seen, sheet: path.relative(shots, out).replace(/\\/g, '/') };
  check(`${name} (${mode}) caught motion`, seen > 0, `${frames.length} frames, ${seen} animation(s) in flight`);
  // a number tween or a path redraw is driven by requestAnimationFrame, not by an Animation: sample the value instead
  if (measure) check(`${name} (${mode}) moved between frames`, new Set(values).size > 1, `${new Set(values).size} distinct value(s)${new Set(values).size > 1 ? '' : ': ' + JSON.stringify([...new Set(values)].slice(0, 3))}`);
  return frames;
}

const SUBSTRATE = (el, key, value) => page.evaluate(([e, k, v]) => { const n = document.querySelector(e); if (n) n.style.setProperty(k, v); }, [el, key, value]);

try {
  await theme('light');
  await go('#/workspace');

  for (const mode of ['light', 'dark']) {
    await theme(mode);
    await page.emulateMedia({ colorScheme: mode });
    // put the theme switch itself on the default so the appearance pill starts from a known place
    await page.evaluate((m) => { window.__TAURI_INTERNALS__.invoke('settings_set', { req: { patch: { theme: m } } }); }, mode);
    await settle();

    // 1 + 2. a screen switch, and the rail indicator that glides with it (same trigger, two crops)
    const rail = { x: 0, y: 0, width: 380, height: 780 };
    await strip('screen-switch', mode, { start: () => page.evaluate(() => { location.hash = '#/settings'; }) });
    await go('#/workspace');
    await strip('rail-indicator', mode, { clip: rail, start: () => page.evaluate(() => { location.hash = '#/settings'; }), count: 10 });
    await go('#/workspace');

    // 3. press feedback: held down (squash) then released (spring back)
    const btn = await rect('[data-action="refresh-all"]', 20);
    const b = await page.evaluate(() => { const r = document.querySelector('[data-action="refresh-all"]').getBoundingClientRect(); return { x: r.x + r.width / 2, y: r.y + r.height / 2 }; });
    await page.mouse.move(b.x, b.y);
    await strip('button-press', mode, {
      clip: btn, count: 10, gap: 80,
      hold: async () => { await page.mouse.down(); },
      release: async () => { await page.mouse.up(); },
    });
    await settle();

    // 4. a switch: the knob has weight and settles
    await go('#/chat');
    const sw = await rect('.chat-opts .switch .track', 18);
    await strip('switch', mode, { clip: sw, start: () => page.evaluate(() => document.querySelector('input[data-chat="thinking"]').click()), count: 10 });
    await page.evaluate(() => document.querySelector('input[data-chat="thinking"]').click());
    await settle();

    // 5 + 6. a dialog opens and closes on the same path
    await strip('dialog-open', mode, { start: () => page.evaluate(() => document.querySelector('.chat-stats button.hint').click()), count: 12, gap: 80 });
    await settle();
    const dlg = await rect('#dlg-term', 0);
    await strip('dialog-close', mode, { clip: dlg, start: () => page.keyboard.press('Escape'), count: 10 });

    // 7. a toast drops in from above and falls away (the refresh action shows one after its work)
    await go('#/workspace');
    const toasts = { x: 500, y: 700, width: 280, height: 96 };
    await strip('toast', mode, { clip: toasts, start: () => page.evaluate(() => document.querySelector('[data-action="refresh-all"]').click()), count: 16, gap: 60, pause: 2600, tail: 10 });
    await page.waitForTimeout(800);

    // 8. an accordion: grid rows open, the chevron settles
    await go('#/help');
    await page.evaluate(() => document.querySelector('#term-vram')?.scrollIntoView({ block: 'center' }));
    await page.waitForTimeout(120);
    const acc = await rect('#term-vram', 6, 170);
    await strip('accordion', mode, { clip: acc, start: () => page.evaluate(() => document.querySelector('#term-vram .acc-head').click()), count: 12, gap: 80 });
    await page.evaluate(() => document.querySelector('#term-vram .acc-head').click());
    await settle();

    // 9. a progress bar retargets from where it is (scaleX), it never restarts
    await go('#/workspace');
    const bar = await rect('[data-view="workspace"] .card .bar', 24);
    await strip('progress-retarget', mode, {
      clip: bar, count: 10,
      start: async () => { await SUBSTRATE('[data-view="workspace"] .card .bar', '--p', '0'); await page.waitForTimeout(120); await SUBSTRATE('[data-view="workspace"] .card .bar', '--p', '0.72'); },
      measure: () => page.evaluate(() => getComputedStyle(document.querySelector('[data-view="workspace"] .card .bar > i')).transform),
    });

    // 10. a segmented control: one pill glides to the chosen label
    await go('#/settings');
    const seg = await page.evaluate(() => {
      const s = [...document.querySelectorAll('.seg')].find((x) => x.querySelector('input[name="theme"]'));
      if (!s) return null;
      s.scrollIntoView({ block: 'center' });
      // the labels, not the (stretched) control: the pill's travel is the subject
      const ls = [...s.querySelectorAll('label')].map((l) => l.getBoundingClientRect());
      const x0 = Math.min(...ls.map((r) => r.left)), x1 = Math.max(...ls.map((r) => r.right));
      const y0 = Math.min(...ls.map((r) => r.top)), y1 = Math.max(...ls.map((r) => r.bottom));
      return { x: Math.max(0, x0 - 16), y: Math.max(0, y0 - 16), width: Math.min(innerWidth - x0 + 16, x1 - x0 + 32), height: y1 - y0 + 32 };
    });
    if (seg) {
      await strip('segmented-glide', mode, { clip: seg, start: () => page.evaluate(() => document.querySelector('.seg input[name="theme"][value="system"]').click()), count: 12, rate: 0.02 });
      await page.evaluate((m) => { window.__TAURI_INTERNALS__.invoke('settings_set', { req: { patch: { theme: m } } }); }, mode);
      await settle();
    }

    // 11 + 12. the monitor: a live number tweens to its sample, and a state badge lands instead of blinking
    await go('#/monitor');
    await page.waitForTimeout(1400);
    const badge = await rect('#m-pill', 12);
    await go('#/settings');
    await strip('model-badge', mode, { clip: badge, start: () => page.evaluate(() => { location.hash = '#/monitor'; }), count: 8 });
    await page.waitForTimeout(1600);
    const kpi = await rect('#m-cards .mon-card', 6);
    const pathOf = () => page.evaluate(() => document.querySelector('#m-cards .spark .line')?.getAttribute('d') || '');
    // a live sample lands once a second: the strip starts on the one that redraws the chart. If the sampler went quiet
    // (the window lost visibility), re-entering the page asks for a fresh snapshot first.
    const waitSample = async (limit = 15000) => {
      const before = await pathOf();
      try { await page.waitForFunction((b) => (document.querySelector('#m-cards .spark .line')?.getAttribute('d') || '') !== b, before, { timeout: limit, polling: 60 }); return true; } catch { return false; }
    };
    let live = await waitSample();
    if (!live) { await go('#/settings'); await page.waitForTimeout(400); await go('#/monitor'); await page.waitForTimeout(800); live = await waitSample(); }
    if (!live) skip(`monitor-update (${mode}) starts on a live sample`, 'the sampler sent nothing for 30 s (window not visible?)');
    const reading = () => page.evaluate(() => { const d = document.querySelector('#m-cards .spark .line')?.getAttribute('d') || ''; return `${document.getElementById('mv-vram')?.textContent} | ${d} | ${window.__plinth?.S?.mon?.series?.ts?.length}`; });
    await strip('monitor-update', mode, { clip: kpi, count: 16, gap: 60, measure: reading });
    await go('#/settings');
  }

  // the values the strips are judged by, read from the running page
  report.measured = await page.evaluate(() => {
    const read = (n) => getComputedStyle(document.documentElement).getPropertyValue(n).trim();
    const knob = document.querySelector('.switch .track');
    return {
      tokens: ['--motion-instant', '--motion-fast', '--motion-short', '--motion-base', '--motion-medium', '--motion-slow', '--motion-long', '--motion-expressive', '--motion-ease-enter', '--motion-spring-soft'].reduce((o, k) => ({ ...o, [k]: read(k) }), {}),
      buttonRelease: getComputedStyle(document.querySelector('.btn') || document.body).transitionDuration,
      railIndicator: getComputedStyle(document.querySelector('.rail-ind') || document.body).transitionDuration,
      switchKnob: knob ? getComputedStyle(knob, '::after').transitionDuration : null,
      progress: getComputedStyle(document.querySelector('.bar > i') || document.body).transitionDuration,
    };
  });
  writeFileSync(path.join(shots, 'report.json'), JSON.stringify(report, null, 2));} catch (e) {
  check('the app run completed', false, e.message);
  await page.screenshot({ path: path.join(shots, 'failed.png') }).catch(() => {});
} finally {
  await app.close();
}

/* ---------- the website ---------- */
const server = createServer((req, res) => {
  const u = decodeURIComponent((req.url || '/').split('?')[0]);
  const f = path.join(SITE, u === '/' ? 'index.html' : u.replace(/^\/+/, ''));
  if (!f.startsWith(SITE) || !existsSync(f) || !statSync(f).isFile()) { res.writeHead(404); res.end('no'); return; }
  const type = { '.html': 'text/html', '.css': 'text/css', '.js': 'text/javascript', '.svg': 'image/svg+xml', '.png': 'image/png', '.woff2': 'font/woff2' }[path.extname(f)] || 'application/octet-stream';
  res.writeHead(200, { 'content-type': type });
  createReadStream(f).pipe(res);
});
await new Promise((r) => server.listen(0, '127.0.0.1', r));
const port = server.address().port;
const site = await chromium.launch({ channel: 'msedge', headless: true });
try {
  for (const mode of ['light', 'dark']) {
    const p = await site.newPage({ viewport: { width: 1280, height: 800 } });
    await p.addInitScript((m) => { try { localStorage.setItem('plinth-theme', m); localStorage.setItem('plinth-lang', 'zh'); } catch { /* first paint */ } }, mode);
    const s = await p.context().newCDPSession(p);
    await s.send('Animation.enable');
    await s.send('Animation.setPlaybackRate', { playbackRate: 0.1 });
    await p.goto(`http://127.0.0.1:${port}/`, { waitUntil: 'load' });
    await p.waitForTimeout(400);
    // the load moment is over by the time the slows are in place: run the same entrance again from its gate
    await p.evaluate(() => { document.documentElement.classList.remove('js-ready'); void document.documentElement.offsetWidth; document.documentElement.classList.add('js-ready'); });
    const dirt = path.join(rawDir, `site-${mode}`);
    mkdirSync(dirt, { recursive: true });
    const frames = [];
    let seen = 0;
    for (let i = 0; i < 12; i++) {
      const f = path.join(dirt, `hero-${String(i + 1).padStart(2, '0')}.png`);
      await p.screenshot({ path: f, clip: { x: 0, y: 68, width: 1280, height: 640 } });
      frames.push(f);
      seen = Math.max(seen, await p.evaluate(() => document.getAnimations().filter((a) => (a.effect?.getTiming().iterations ?? 1) !== Infinity).length));
      await p.waitForTimeout(60);
    }
    sheets.push({ frames, out: path.join(siteShots, `hero-${mode}.png`) });
    report.site[`hero-${mode}`] = { frames: frames.length, animations: seen };
    check(`website hero (${mode}) caught motion`, seen > 0, `${frames.length} frames, ${seen} animation(s)`);

    // a section revealed on scroll: the observer adds is-in once, the section rises and stays
    await p.evaluate(() => { document.documentElement.style.scrollBehavior = 'auto'; window.scrollTo(0, 0); });
    await p.waitForTimeout(200);
    await p.evaluate(() => { const el = document.getElementById('engines'); if (el) { el.classList.remove('is-in'); el.scrollIntoView({ block: 'center', behavior: 'instant' }); } });
    await p.waitForTimeout(120);
    const rframes = [];
    let rseen = 0;
    await p.evaluate(() => { document.getElementById('engines')?.classList.remove('is-in'); });
    await p.waitForTimeout(80);
    await p.evaluate(() => { const el = document.getElementById('engines'); el?.classList.add('is-in'); });
    for (let i = 0; i < 10; i++) {
      const f = path.join(dirt, `reveal-${String(i + 1).padStart(2, '0')}.png`);
      await p.screenshot({ path: f, clip: { x: 0, y: 80, width: 1280, height: 660 } });
      rframes.push(f);
      rseen = Math.max(rseen, await p.evaluate(() => document.getAnimations().filter((a) => (a.effect?.getTiming().iterations ?? 1) !== Infinity).length));
      await p.waitForTimeout(60);
    }
    sheets.push({ frames: rframes, out: path.join(siteShots, `section-reveal-${mode}.png`) });
    report.site[`reveal-${mode}`] = { frames: rframes.length, animations: rseen };
    check(`website section reveal (${mode}) caught motion`, rseen > 0, `${rframes.length} frames, ${rseen} animation(s)`);

    // reduced motion: the same page must show the final state without travel
    const rm = await site.newPage({ viewport: { width: 1280, height: 800 }, reducedMotion: 'reduce' });
    await rm.goto(`http://127.0.0.1:${port}/`, { waitUntil: 'load' });
    await rm.waitForTimeout(500);
    const still = await rm.evaluate(() => {
      const slab = document.querySelector('.hero .basalt-slab');
      const hero = document.querySelector('.hero-top');
      const cs = getComputedStyle(slab), ch = getComputedStyle(hero);
      return { ready: document.documentElement.classList.contains('js-ready'), slabOpacity: cs.opacity, heroOpacity: ch.opacity, transition: ch.transitionDuration };
    });
    check('website reduced motion: the hero is shown without an entrance', !still.ready && still.slabOpacity === '1' && still.heroOpacity === '1', JSON.stringify(still));
    await rm.screenshot({ path: path.join(siteShots, 'reduced-motion.png') });
    await rm.close();
    await p.close();
  }
} catch (e) {
  check('the website run completed', false, e.message);
} finally {
  await site.close();
  server.close();
}

/* ---------- the app under reduced motion ---------- */
const rmProfile = `${base}/proof-motion-rm`;
rmSync(rmProfile, { recursive: true, force: true });
mkdirSync(rmProfile, { recursive: true });
writeFileSync(`${rmProfile}/desktop-ui.json`, JSON.stringify({ theme: 'light', onboarding: { done: true, step: 8 }, current_model: null }));
writeFileSync(`${rmProfile}/settings.json`, JSON.stringify({ schema: 1, library_root: lib, library_roots: [lib], active_library: lib, gateway_port: 17870, language: 'zh-CN', telemetry: false }));
const rmApp = await launch({ data: rmProfile, port: 9347, env: { PLINTH_CHECK_DELAY_SECS: '99999' } });
try {
  await rmApp.page.setViewportSize({ width: 1280, height: 800 });
  await rmApp.page.emulateMedia({ reducedMotion: 'reduce' });
  await rmApp.page.waitForTimeout(3200);
  await rmApp.page.evaluate(() => { location.hash = '#/settings'; });
  await rmApp.page.waitForTimeout(600);
  const rm = await rmApp.page.evaluate(() => ({
    reduce: matchMedia('(prefers-reduced-motion: reduce)').matches,
    shift: getComputedStyle(document.documentElement).getPropertyValue('--motion-shift-lg').trim(),
    spring: getComputedStyle(document.documentElement).getPropertyValue('--motion-spring-soft').trim(),
    pressScale: getComputedStyle(document.documentElement).getPropertyValue('--motion-press-scale').trim(),
  }));
  check('app reduced motion: distances and springs collapse, nothing is motion-only', rm.reduce && rm.shift === '0px' && rm.pressScale === '1' && !/linear\(/.test(rm.spring), JSON.stringify(rm));
  report.reducedMotion = rm;
  await rmApp.page.screenshot({ path: path.join(shots, 'reduced-motion.png') });
} catch (e) {
  check('the reduced-motion run completed', false, e.message);
} finally {
  await rmApp.close();
}

for (const sh of sheets) await sheet(sh.frames, sh.out);
writeFileSync(path.join(shots, 'report.json'), JSON.stringify(report, null, 2));
if (sheetBrowser) await sheetBrowser.close();
const failed = results.filter((r) => !r.ok);
say(`${results.length - failed.length}/${results.length} checks passed; sheets in screenshots/motion and site/screenshots/motion`);
process.exit(failed.length ? 1 : 0);
