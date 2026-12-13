// Evidence for the typed number fields (the Bilibili report: typing 1024 into the conversation cache redraws the page
// on every digit). This drives the REAL ui/js modules in an isolated Chromium (a throwaway user-data-dir, a local
// static server, a stubbed `window.__TAURI__`), types with a pause longer than the screens' own 120 ms redraw, and
// counts what the page does: full redraws of the view, `/models/fit` asks, and writes (settings_set, POST
// /models/params, instance_start).
//
//   node tools/measure-numeric-input.mjs <out dir> [--label before|after]
//
// No dependency: the browser is driven over the DevTools protocol with Node's own WebSocket.
import { createServer } from 'node:http';
import { spawn } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const args = process.argv.slice(2);
const outDir = path.resolve(args.find((a) => !a.startsWith('--')) || path.join(here, '..', '..', '..', 'tmp', 'numeric-input'));
const label = (args.find((a) => a.startsWith('--label=')) || '--label=run').slice(8);
mkdirSync(outDir, { recursive: true });

const CHROME = [
  process.env.PLINTH_CHROME,
  path.join(process.env.LOCALAPPDATA || '', 'ms-playwright', 'chromium-1200', 'chrome-win64', 'chrome.exe'),
  path.join(process.env.LOCALAPPDATA || '', 'ms-playwright', 'chromium-1140', 'chrome-win', 'chrome.exe'),
  'C:/Program Files/Google/Chrome/Application/chrome.exe',
  'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',
].find((p) => p && existsSync(p));
if (!CHROME) throw new Error('no Chromium found; set PLINTH_CHROME');

const REPO = 'Qwen/Qwen3-8B-GGUF';
const FILE = 'Qwen3-8B-Q4_K_M.gguf';
const ID = `${REPO}/main/${FILE}`;
const KEY = 'conversation_cache_mib';

/* ---------- the page ---------- */
const harness = () => `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>numeric input harness</title>
<link rel="stylesheet" href="vendor/tokens.css"><link rel="stylesheet" href="css/fonts.css"><link rel="stylesheet" href="css/desktop.css">
<style>/* the motion tokens vendor/tokens.css carries in a build (the UI reads them at call time) */
:root{--motion-ease-enter:cubic-bezier(.2,.8,.2,1);--motion-ease-exit:cubic-bezier(.4,0,1,1);--motion-short:120ms;--motion-fast:90ms;--motion-shift-lg:8px;--motion-shift-xl:12px;--motion-scale-in:.98}
body{font:14px/1.4 system-ui,sans-serif;margin:8px}#main{height:520px;overflow:auto;border:1px solid #ccc;padding:8px}
input,select{padding:2px 4px}.save-bar{margin-top:8px}</style></head>
<body>
<div id="main"><div data-view="tuning"></div><div data-view="params" hidden></div></div>
<div id="toasts"></div>
<script>
window.__counts = { renders: { tuning: 0, params: 0 }, fit: 0, persist: 0, start: 0, refused: 0, saves: [], fits: [], stacks: [], log: [] };
window.__saved = null;
const C = window.__counts;
const delay = (ms) => new Promise((r) => setTimeout(r, ms));
const FILE = ${JSON.stringify(FILE)}, REPO = ${JSON.stringify(REPO)}, ID = ${JSON.stringify(ID)};
const gpu = { name: 'Test GPU', vram_gb: 12, engine_index: 0 };
const hw = { gpus: [gpu], cpu: { cores: 16, threads: 32 }, ram_gb: 64 };
const settings = { theme: 'system', presets: {} };
const launchFile = { schemaVersion: 1, model: ID, engine: 'polystrata', preset: 'balanced', context: 8192, alias: null, embedding: false, extra_args: [], tuning: {} };
let fingerprint = 'fp-1';
const catalog = [
  ['context', 'basics'], ['preset', 'basics'], ['gpu_layers', 'memory'], ['alias', 'basics'], ['embedding', 'basics'],
  ['tuning.cache_type', 'memory'], ['tuning.vram_reserve_mib', 'memory'], ['tuning.ram_keep_gib', 'memory'],
  ['tuning.conversation_cache_mib', 'memory'], ['tuning.threads', 'speed'], ['tuning.batch', 'speed'], ['tuning.parallel', 'speed'],
  ['tuning.prefill', 'speed'], ['tuning.pool_workers', 'advanced'], ['tuning.drafting', 'advanced'],
  ['tuning.projector_on_cpu', 'advanced'], ['tuning.devices', 'advanced'], ['extra_args', 'advanced'],
].map(([key, group]) => ({ key, group, label: 'params.field.' + key.replace('tuning.', ''), description: 'params.field.' + key.replace('tuning.', '') + '.why', supported: true, unit: 'none' }));
const invoke = async (cmd, args) => {
  const req = (args && args.req) || {};
  if (cmd === 'hardware_profile') return hw;
  if (cmd === 'settings_get') return settings;
  if (cmd === 'settings_set') {
    const patch = req.patch || {};
    if (patch.presets) { C.persist++; C.saves.push({ via: 'settings_set', tuning: patch.presets[REPO]?.[FILE]?.tuning ?? patch.presets[REPO]?.[FILE] }); }
    Object.assign(settings, patch);
    window.__saved = patch.presets ? (patch.presets[REPO]?.[FILE] || null) : window.__saved;
    return settings;
  }
  if (cmd === 'hub_probe') return { layers: 32, ctx_train: 32768, kv_heads: 8, head_dim: 128, size_gb: 5 };
  if (cmd === 'library_list') return [{ id: REPO + '@main', repo: REPO, name: 'Qwen3 8B', revision: 'main', path: REPO, size_gb: 5, files: [{ id: ID, name: FILE, size_gb: 5, kind: 'model', hash_state: 'ok' }] }];
  if (cmd === 'engine_list') return [{ id: 'polystrata', name: 'PolyStrata', ok: true }];
  if (cmd === 'instance_status') return { state: 'stopped' };
  if (cmd === 'instance_start') { C.start++; C.saves.push({ via: 'instance_start', preset: req.preset }); return { state: 'starting' }; }
  if (cmd === 'hub_call') {
    const m = req.method, p = req.path;
    const ok = (body) => ({ status: 200, body });
    if (p === '/models') return ok({ data: [{ id: ID, api_name: 'qwen3', vision: false, auto_load: 'allow', profiles: [], default_profile: '' }] });
    if (p === '/models/settings') return ok({ settings: { profiles: [], default_profile: '' }, model: { id: ID } });
    if (p === '/models/params' && m === 'GET') return ok({ exists: true, file: launchFile, fingerprint, path: 'C:/tmp/params/' + FILE + '.launch.json' });
    if (p === '/models/params' && m === 'POST') {
      C.persist++; C.saves.push({ via: 'params', tuning: req.body?.file?.tuning || {} });
      window.__saved = req.body?.file || null;
      fingerprint = 'fp-' + (C.persist + 1);
      return ok({ file: req.body.file, fingerprint, path: 'C:/tmp/params/' + FILE + '.launch.json' });
    }
    if (p === '/params/catalog') return ok({ params: catalog, owned_flags: [] });
    if (p === '/models/fit') {
      C.fit++; C.fits.push(req.body?.tuning || {});
      await delay(40);
      return ok({ report: { fits: true, need_vram_bytes: 6.2e9, need_ram_bytes: 9e9, offload: 'fully on the GPU', extras: [], message: 'ok', notes: [],
        gpus: { memory_known: true, total_mib: 12288, single: false, requested_cards: 1, effective_names: ['Test GPU'] } } });
    }
    if (p === '/models/profiles') return ok({ settings: { profiles: [], default_profile: '' }, model: { id: ID } });
    C.log.push('unanswered ' + m + ' ' + p);
    return ok({});
  }
  C.log.push('unanswered ' + cmd);
  return {};
};
window.addEventListener('unhandledrejection', (e) => C.log.push('rejection: ' + (e.reason?.stack || e.reason)));
window.addEventListener('error', (e) => C.log.push('error: ' + e.message));
window.__TAURI__ = { core: { invoke }, event: { listen: async () => () => {} } };
</script>
<script type="module">
const C = window.__counts;
for (const v of document.querySelectorAll('[data-view]')) {
  const d = Object.getOwnPropertyDescriptor(Element.prototype, 'innerHTML');
  Object.defineProperty(v, 'innerHTML', { configurable: true, get() { return d.get.call(this); }, set(x) { C.renders[v.dataset.view]++; C.stacks.push(new Error().stack.split(String.fromCharCode(10)).slice(2, 7).map((l) => l.trim().replace(/[(]http[^)]*[/]/, '(')).join(' <- ')); d.set.call(this, x); } });
}
// The fold a person opened stays open here, so the measurement is about the number field alone: a redraw that closes
// the fold under the field is a consequence of the same redraw, and the page's own focus restore would then have
// nothing to focus. Everything else (the redraw itself, the caret it leaves, the fit it asks for) is the real code.
const realFocus = HTMLElement.prototype.focus;
HTMLElement.prototype.focus = function (...a) {
  for (let d = this.closest?.('details'); d; d = d.parentElement?.closest('details')) d.open = true;
  return realFocus.apply(this, a);
};
const { loadCatalogs, resolve } = await import('./js/i18n.js');
await loadCatalogs();
resolve('en', 'en');
const { S, subscribe } = await import('./js/store.js');
const { watchInput } = await import('./js/compose.js');
const tuning = await import('./js/screens/tuning.js');
const params = await import('./js/screens/params.js');
const { dropFits } = await import('./js/hub.js');
const screens = { tuning, params };
const registry = [tuning.actions, params.actions];
let current = 'tuning';
// the shell's own wiring (js/main.js): the click fan-out, the IME-safe input fan-out, change and keydown.
document.addEventListener('click', (e) => {
  const el = e.target.closest('[data-action]');
  if (!el || el.disabled) return;
  if (el.getAttribute('aria-disabled') === 'true') { C.refused++; return; }
  for (const r of registry) if (r[el.dataset.action]) { C.log.push('click ' + el.dataset.action); r[el.dataset.action](el, e); return; }
});
const fan = (e) => { for (const s of Object.values(screens)) s.onInput?.(e); };
watchInput(document, fan);
document.addEventListener('change', (e) => { for (const s of Object.values(screens)) s.onChange?.(e); });
document.addEventListener('keydown', (e) => { for (const s of Object.values(screens)) s.onKey?.(e); });
subscribe((what) => { const s = screens[current]; if (s?.update) s.update(what); else s?.render(what); });

const card = { repo: ${JSON.stringify(REPO)}, name: 'Qwen3 8B', moe: false, engines: ['polystrata', 'strata', 'llama_cpp'],
  files: [{ id: ${JSON.stringify(ID)}, name: ${JSON.stringify(FILE)}, quant: 'Q4_K_M', size_gb: 5, verdict: { ctx: 8192, gpu_layers: 99, cpu_moe: false, verified: true, level: 'smooth' } }] };
S.hw = { gpus: [{ name: 'Test GPU', vram_gb: 12, engine_index: 0 }], cpu: { cores: 16, threads: 32 }, ram_gb: 64 };
S.settings = { theme: 'system', presets: {} };
S.engines = [{ id: 'polystrata', name: 'PolyStrata', ok: true }];
S.instance = { state: 'stopped' };
S.cards.set(card.repo, card);
S.library = [{ id: card.repo + '@main', repo: card.repo, name: 'Qwen3 8B', revision: 'main', path: card.repo, size_gb: 5,
  files: [{ id: ${JSON.stringify(ID)}, name: ${JSON.stringify(FILE)}, size_gb: 5, kind: 'model', hash_state: 'ok', quant: 'Q4_K_M' }] }];
S.libraryIndexing = false;
S.current = { repo: card.repo, file: ${JSON.stringify(FILE)}, engine: 'polystrata', revision: 'main' };

window.__open = async (which) => {
  current = which;
  document.querySelector('[data-view=tuning]').hidden = which !== 'tuning';
  document.querySelector('[data-view=params]').hidden = which !== 'params';
  // the shell empties the other parameter view when one of them opens (js/main.js, route()): ids are unique on the page
  document.querySelector('[data-view=' + (which === 'tuning' ? 'params' : 'tuning') + ']').replaceChildren();
  if (which === 'params') location.hash = '#/models/params/' + encodeURIComponent(${JSON.stringify(ID)});
  C.renders[which] = 0; C.fit = 0; C.persist = 0; C.start = 0; C.refused = 0; C.saves = []; C.fits = []; C.stacks = [];
  dropFits(); // every run starts with a cold resource-check cache, so each ask it makes is counted
  await screens[which].render();
  for (let i = 0; i < 40; i++) { // let the first fit answer and its redraw land
    await new Promise((r) => setTimeout(r, 100));
    const before = C.renders[which] + C.fit;
    await new Promise((r) => setTimeout(r, 250));
    if (C.renders[which] + C.fit === before) break;
  }
  C.renders[which] = 0; C.fit = 0; C.persist = 0; C.start = 0; C.refused = 0; C.saves = []; C.fits = []; C.stacks = [];
  return true;
};
window.__snap = () => JSON.parse(JSON.stringify(C));
window.__field = () => { const f = document.querySelector('[data-view=' + current + '] #p-' + ${JSON.stringify(KEY)}); return f ? { value: f.value, focused: document.activeElement === f } : null; };
window.__ready = true;
</script>
</body></html>`;

/* ---------- a static server for the real ui/ ---------- */
const MIME = { '.js': 'text/javascript', '.json': 'application/json', '.css': 'text/css', '.svg': 'image/svg+xml', '.html': 'text/html', '.woff2': 'font/woff2' };
const server = createServer((rq, rs) => {
  let url;
  try { url = decodeURIComponent(rq.url.split('?')[0]); }
  catch { rs.writeHead(400, { 'content-type': 'text/plain' }); rs.end('bad request'); return; }
  if (url === '/__harness.html') { rs.writeHead(200, { 'content-type': 'text/html' }); rs.end(harness()); return; }
  const file = path.join(ui, url);
  if (!file.startsWith(ui) || !existsSync(file)) { rs.writeHead(404); rs.end('not found'); return; }
  rs.writeHead(200, { 'content-type': MIME[path.extname(file)] || 'application/octet-stream', 'cache-control': 'no-store' });
  rs.end(readFileSync(file));
});
await new Promise((r) => server.listen(0, '127.0.0.1', r));
const base = `http://127.0.0.1:${server.address().port}`;

/* ---------- the browser, over the DevTools protocol ---------- */
const profile = mkdtempSync(path.join(os.tmpdir(), 'plinth-numinput-'));
const proc = spawn(CHROME, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`, '--no-first-run', '--no-default-browser-check', '--disable-extensions', '--disable-gpu', 'about:blank'], { stdio: 'ignore' });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let port = null;
for (let i = 0; i < 100 && !port; i++) {
  const f = path.join(profile, 'DevToolsActivePort');
  if (existsSync(f)) port = Number(readFileSync(f, 'utf8').split('\n')[0]) || null;
  if (!port) await sleep(100);
}
if (!port) { proc.kill(); throw new Error('the browser did not open its debugging port'); }
await sleep(300); // the first page target is not always listed the moment the port answers
let target = null;
for (let i = 0; i < 150 && !target; i++) {
  try { target = (await (await fetch(`http://127.0.0.1:${port}/json/list`)).json()).find((t) => t.type === 'page'); } catch { /* not yet */ }
  if (!target) await sleep(100);
}
const ws = new WebSocket(target.webSocketDebuggerUrl);
await new Promise((r, j) => { ws.onopen = r; ws.onerror = j; });
let seq = 0;
const waiting = new Map();
const events = [];
ws.onmessage = (m) => {
  const d = JSON.parse(m.data);
  if (d.id && waiting.has(d.id)) { const { ok, no } = waiting.get(d.id); waiting.delete(d.id); d.error ? no(new Error(d.error.message)) : ok(d.result); }
  else if (d.method) events.push(d);
};
const send = (method, params = {}) => new Promise((ok, no) => { const id = ++seq; waiting.set(id, { ok, no }); ws.send(JSON.stringify({ id, method, params })); });
const evalJs = async (expression) => {
  const r = await send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
  if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text);
  return r.result.value;
};
const pageErrors = () => events.filter((e) => e.method === 'Runtime.exceptionThrown').map((e) => e.params.exceptionDetails.exception?.description || e.params.exceptionDetails.text);
const dump = async () => console.log('PAGE LOG', JSON.stringify(await evalJs('window.__counts.log')), '\nEXCEPTIONS', JSON.stringify(pageErrors()), '\nIDS', await evalJs("[...document.querySelector('[data-view]:not([hidden])').querySelectorAll('input,select')].map(e => e.id).join(',')"));
await send('Page.enable');
await send('Runtime.enable');
await send('Page.navigate', { url: `${base}/__harness.html` });
for (let i = 0; i < 100; i++) { if (await evalJs('window.__ready === true').catch(() => false)) break; await sleep(100); }
if (!(await evalJs('window.__ready === true'))) throw new Error('the harness page did not start');

/* ---------- driving the page the way a person does ---------- */
const KEYS = { 0: 48, 1: 49, 2: 50, 3: 51, 4: 52, 5: 53, 6: 54, 7: 55, 8: 56, 9: 57 };
const key = async (ch) => {
  const code = KEYS[ch] || ch.toUpperCase().charCodeAt(0);
  await send('Input.dispatchKeyEvent', { type: 'keyDown', key: ch, code: `Digit${ch}`, windowsVirtualKeyCode: code, nativeVirtualKeyCode: code, text: ch, unmodifiedText: ch });
  await send('Input.dispatchKeyEvent', { type: 'keyUp', key: ch, code: `Digit${ch}`, windowsVirtualKeyCode: code, nativeVirtualKeyCode: code });
};
const typeText = async (text, gapMs) => { for (const ch of text) { await key(ch); await sleep(gapMs); } };
/** A pristine page for every run: the screens keep their values between renders, so a run must not inherit the last one. */
const fresh = async () => {
  await evalJs('window.__ready = false').catch(() => {});
  await send('Page.navigate', { url: `${base}/__harness.html` });
  for (let i = 0; i < 150; i++) { if (await evalJs('window.__ready === true').catch(() => false)) break; await sleep(100); }
  if (!(await evalJs('window.__ready === true'))) throw new Error('the harness page did not start again');
};

const focusField = async () => {
  const ok = await evalJs(`(() => { const v = document.querySelector('[data-view]:not([hidden])'); const f = v.querySelector('#p-${KEY}'); if (!f) return false; for (let d = f.closest('details'); d; d = d.parentElement?.closest('details')) d.open = true; f.focus(); f.select(); return document.activeElement === f; })()`);
  if (!ok) { await dump(); throw new Error('the field is not on the page'); }
};
const clickAt = async (x, y) => {
  await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y });
  await send('Input.dispatchMouseEvent', { type: 'mousePressed', x, y, button: 'left', clickCount: 1 });
  await send('Input.dispatchMouseEvent', { type: 'mouseReleased', x, y, button: 'left', clickCount: 1 });
};
const clickSelector = async (sel) => {
  const box = await evalJs(`(() => { const v = document.querySelector('[data-view]:not([hidden])'); const b = v.querySelector(${JSON.stringify(sel)}); if (!b) return null; b.scrollIntoView({ block: 'center' }); const r = b.getBoundingClientRect(); return { x: r.x + r.width / 2, y: r.y + r.height / 2, disabled: b.getAttribute('aria-disabled') }; })()`);
  if (!box) throw new Error('no element for ' + sel);
  await clickAt(box.x, box.y);
  return box;
};
const clickAway = async () => {
  const box = await evalJs(`(() => { const v = document.querySelector('[data-view]:not([hidden])'); const h = v.querySelector('h1'); const r = h.getBoundingClientRect(); return { x: r.x + 4, y: r.y + 4 }; })()`);
  await clickAt(box.x, box.y);
};
const snap = () => evalJs('window.__snap()');
const field = () => evalJs('window.__field()');
/** Focus any box of the open view by its id (opening the fold it sits in, the way a person who opened it sees it). */
const focusBox = async (id) => {
  const ok = await evalJs(`(() => { const v = document.querySelector('[data-view]:not([hidden])'); const f = v.querySelector('#' + ${JSON.stringify(id)}); if (!f) return false; for (let d = f.closest('details'); d; d = d.parentElement?.closest('details')) d.open = true; f.focus(); f.select(); return document.activeElement === f; })()`);
  if (!ok) { await dump(); throw new Error('no box ' + id); }
};
const press = async (name, code, text) => {
  await send('Input.dispatchKeyEvent', { type: 'keyDown', key: name, code, windowsVirtualKeyCode: code === 'Tab' ? 9 : code === 'Backspace' ? 8 : code === 'ArrowRight' ? 39 : 13, text, unmodifiedText: text });
  await send('Input.dispatchKeyEvent', { type: 'keyUp', key: name, code, windowsVirtualKeyCode: code === 'Tab' ? 9 : code === 'Backspace' ? 8 : code === 'ArrowRight' ? 39 : 13 });
};
const boxValue = (id) => evalJs(`(() => { const f = document.querySelector('[data-view]:not([hidden])').querySelector('#' + ${JSON.stringify(id)}); return f ? f.value : null; })()`);
const draftsLeft = () => evalJs(`document.querySelector('[data-view]:not([hidden])').querySelectorAll('input[data-draft]').length`);
const notice = () => evalJs(`(() => { const v = document.querySelector('[data-view]:not([hidden])'); const n = v.querySelector('#params-raw-conflict'); return n ? { text: n.innerText.replace(/[\\s]+/g, ' ').slice(0, 160), buttons: [...n.querySelectorAll('[data-action]')].map((b) => b.dataset.action) } : null; })()`);

const counts = (s, view) => ({ renders: s.renders[view], fit: s.fit, persist: s.persist, start: s.start, refused: s.refused });
const diff = (a, b, view) => ({ renders: b.renders[view] - a.renders[view], fit: b.fit - a.fit, persist: b.persist - a.persist, start: b.start - a.start, refused: b.refused - a.refused });

/* ---------- the runs ---------- */
const results = [];
const record = (view, name, data) => { results.push({ view, name, ...data }); console.log(`${view.padEnd(7)} ${name.padEnd(34)} ${JSON.stringify(data)}`); };

for (const view of ['tuning', 'params']) {
  const saveSel = view === 'tuning' ? '[data-action="tune-save"]' : '#params-save';

  // 1. typing 1024 with a pause longer than the screens' own 120 ms redraw
  await fresh();
  await evalJs(`window.__open(${JSON.stringify(view)})`);
  await focusField();
  const t0 = await snap();
  await typeText('1024', 200);
  const t1 = await snap();
  const f1 = await field();
  record(view, 'typing 1024 (200 ms per key)', { during: diff(t0, t1, view), draftKept: f1.value === '1024', focused: f1.focused });
  // 2. leaving the field commits once
  await clickAway();
  await sleep(500);
  const t2 = await snap();
  const f2 = await field();
  record(view, 'leaving the field', { during: diff(t1, t2, view), field: f2.value, committed: t2.fits.at(-1)?.[KEY] ?? null });

  // 3. typing, then a direct click on Save: the first click must land and carry the final value
  await fresh();
  await evalJs(`window.__open(${JSON.stringify(view)})`);
  await focusField();
  const s0 = await snap();
  await typeText('1024', 200);
  const box = await clickSelector(saveSel);
  await sleep(600);
  const s1 = await snap();
  record(view, 'type then click Save (first click)', { buttonDisabledAttr: box.disabled, during: diff(s0, s1, view), saved: s1.saves.at(-1) ?? null, value: (await field()).value });

  // 3b. the same, but the click lands while a redraw is still pending: the first click must not be swallowed
  await fresh();
  await evalJs(`window.__open(${JSON.stringify(view)})`);
  await focusField();
  const q0 = await snap();
  await typeText('1024', 200);
  const qbox = await clickSelector(saveSel);
  await sleep(600);
  const q1 = await snap();
  record(view, 'click Save with a redraw pending', { buttonDisabledAttr: qbox.disabled, during: diff(q0, q1, view), saved: q1.saves.at(-1) ?? null });

  // 3c. leaving a field that was not changed commits nothing
  await fresh();
  await evalJs(`window.__open(${JSON.stringify(view)})`);
  await focusField();
  const n0 = await snap();
  await clickAway();
  await sleep(500);
  const n1 = await snap();
  record(view, 'leave an unchanged field', { during: diff(n0, n1, view) });

  // 4. a value that is not a number: nothing is committed and the field goes back to what it was
  await fresh();
  await evalJs(`window.__open(${JSON.stringify(view)})`);
  await focusField();
  await typeText('12x', 200);
  await clickAway();
  await sleep(500);
  const bad = await snap();
  record(view, 'illegal text 12x, left', { during: bad.renders[view] ? { renders: bad.renders[view] } : {}, field: (await field()).value, committed: bad.fits.at(-1)?.[KEY] ?? null });

  // 5. clearing the field is the default again
  await fresh();
  await evalJs(`window.__open(${JSON.stringify(view)})`);
  await focusField();
  await typeText('1024', 200);
  await clickAway();
  await sleep(400);
  await focusField();
  await send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'a', code: 'KeyA', windowsVirtualKeyCode: 65, modifiers: 2 });
  await send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'a', code: 'KeyA', windowsVirtualKeyCode: 65, modifiers: 2 });
  await send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Delete', code: 'Delete', windowsVirtualKeyCode: 46 });
  await send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Delete', code: 'Delete', windowsVirtualKeyCode: 46 });
  const c0 = await snap(); // before the screens' own 120 ms redraw could have run
  await clickAway();
  await sleep(500);
  const c1 = await snap();
  record(view, 'clear the field, left', { during: diff(c0, c1, view), field: (await field()).value, committed: c1.fits.at(-1)?.[KEY] ?? null });
}

/* ---------- a new conflict between a number box and the extra arguments ---------- */
for (const [name, sel] of [['Save and start', '#params-save-start'], ['Save as profile', '[data-action="params-save-profile"]']]) {
  await fresh();
  await evalJs(`window.__open('params')`);
  await focusBox('p-extra_args');
  await send('Input.insertText', { text: '-t 8' });
  await sleep(200);
  await press('Tab', 'Tab');
  await sleep(400);
  await focusBox('p-threads');
  await typeText('4', 150);
  const c0 = await snap();
  const box = await clickSelector(sel);
  await sleep(600);
  const c1 = await snap();
  record('params', `new conflict, click ${name}`, {
    buttonDisabledAttr: box.disabled, during: diff(c0, c1, 'params'), started: c1.start, written: c1.persist,
    notice: await notice(), threads: await boxValue('p-threads'), extraArgs: await boxValue('p-extra_args'), draftsLeft: await draftsLeft(),
  });
}

/* ---------- a number typed and typed back, then Tab: the draft must not stay ---------- */
for (const view of ['tuning', 'params']) {
  await fresh();
  await evalJs(`window.__open(${JSON.stringify(view)})`);
  const c0 = await snap();
  await focusBox('p-threads');
  await typeText('8', 150);
  await press('Backspace', 'Backspace');
  await sleep(150);
  const before = await draftsLeft();
  const during = await snap();
  await press('Tab', 'Tab');
  await sleep(400);
  const left = await draftsLeft();
  const s0 = await snap();
  await focusBox('p-ctx');
  await press('ArrowRight', 'ArrowRight');
  await sleep(500);
  const s1 = await snap();
  record(view, 'typed back, Tab, then the slider', { draftsWhileTyping: before, whileTyping: diff(c0, during, view), draftsAfterTab: left, afterTab: diff(during, s0, view), slider: diff(s0, s1, view), field: await boxValue('p-threads') });
}

// --trace: the state of the box after every keystroke, for a look at what a redraw does to a draft
if (args.includes('--trace')) {
  for (const view of ['tuning', 'params']) {
    await fresh();
    await evalJs(`window.__open(${JSON.stringify(view)})`);
    await focusField();
    for (const ch of '1024') {
      await key(ch);
      await sleep(250);
      const st = await evalJs(`(() => { const v = document.querySelector('[data-view]:not([hidden])'); const f = v.querySelector('#p-${KEY}'); const det = f.closest('details');
        return { focused: document.activeElement === f, value: f.value, caret: f.selectionStart, foldOpen: det ? det.open : null, renders: window.__counts.renders[${JSON.stringify(view)}], fit: window.__counts.fit }; })()`);
      console.log(view.padEnd(7), `after "${ch}"`, JSON.stringify(st));
    }
  }
}

const report = { label, when: new Date().toISOString(), chrome: CHROME, results, pageLog: (await snap()).log };
writeFileSync(path.join(outDir, `numeric-input-${label}.json`), JSON.stringify(report, null, 2));
console.log(`\nwrote ${path.join(outDir, `numeric-input-${label}.json`)}`);
ws.close();
proc.kill();
server.close();
await sleep(300);
try { rmSync(profile, { recursive: true, force: true }); } catch { /* the browser may still be closing */ }
process.exit(0);
