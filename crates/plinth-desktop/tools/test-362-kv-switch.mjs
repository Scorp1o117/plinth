// Issue #362 follow-up: a cache word saved for one engine and carried to another, and an estimate that has no basis.
//
// The real modules run in Node (a temp copy, `window.__TAURI__` stubbed, the way test-tuning-kv-basalt.mjs loads them);
// the management routes are answered by the stub. Run: node --test tools/test-362-kv-switch.mjs
import assert from 'node:assert/strict';
import { cpSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const js = path.join(here, '..', 'ui', 'js');
const i18nDir = path.join(here, '..', 'ui', 'i18n');
const EN = JSON.parse(readFileSync(path.join(i18nDir, 'en.json'), 'utf8'));
const ZH = JSON.parse(readFileSync(path.join(i18nDir, 'zh-CN.json'), 'utf8'));

globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: true });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setInterval = () => 1;
globalThis.clearInterval = () => {};
globalThis.setTimeout = () => 1;
globalThis.clearTimeout = () => {};
globalThis.MutationObserver = class { observe() {} disconnect() {} };
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.HTMLDialogElement = class {};
globalThis.CSS = { escape: (s) => String(s).replace(/["\\]/g, '\\$&') };

function fakeEl(extra = {}) {
  const node = {
    classList: { add() {}, remove() {}, contains: () => false, toggle() {} },
    style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0, open: false,
    append() {}, remove() {}, animate: () => ({ finished: Promise.resolve(), cancel() {} }),
    addEventListener() {}, setAttribute() {}, getAttribute: () => null, removeAttribute() {},
    querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
    focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {},
    showModal() { node.open = true; }, close() { node.open = false; },
    get textContent() { return String(node.innerHTML || '').replace(/<[^>]*>/g, ' ').trim(); },
    set textContent(v) { node.innerHTML = v; },
    ...extra,
  };
  return node;
}

const viewEl = fakeEl({ id: 'view-tuning', innerHTML: '' });
const paramsEl = fakeEl({ id: 'view-params', innerHTML: '' });
const toasts = fakeEl({ id: 'toasts' });
const profName = { value: 'mine' };
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (s) => (s === '[data-view=tuning]' ? viewEl : s === '[data-view=params]' ? paramsEl : s === '#toasts' ? toasts : s === '#prof-name' ? profName : null),
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
  getElementById: () => null,
};
globalThis.location = { hash: '#/prepare/config' };

const REPO = 'acme/twin';
const REV = 'main';
const FILE = 'model-Q4_K_M.gguf';
const TEN = ['f32', 'f16', 'bf16', 'f8_e4m3', 'q8_0', 'q4_0', 'q4_1', 'iq4_nl', 'q5_0', 'q5_1'];
const O = { llama_cpp: TEN, strata: ['f16', 'q8_0', 'q4_0'], polystrata: ['f16', 'q8_0', 'q4_0', 'nvfp4'], basalt: ['nvfp4'] };
const NOTE = (key) => ({ key, text: EN[key] });
const spec = (key, group, label, why, extra = {}) => ({ key, group, kind: 'text', advanced: false, label, description: why, unit: 'none', default: null, options: [], requires_restart: true, engines: ['llama_cpp'], formats: ['gguf'], supported: true, why_not: null, notes: [], ...extra });
const catalogOf = (engine) => ({
  schemaVersion: 1, engine, native: false, owned_flags: [],
  params: [
    spec('context', 'basics', 'params.context', 'params.context_why', { kind: 'number' }),
    spec('tuning.cache_type', 'speed', 'params.cache_type', 'params.cache_type_why', { kind: 'enum', options: O[engine] || O.strata }),
    spec('extra_args', 'advanced', 'params.extra_args', 'params.extra_args_why', { kind: 'raw', engines: Object.keys(O) }),
  ],
});

const calls = [];
const fitCalls = [];
const profileWrites = [];
let settings = { presets: {} };
const reportFor = (body) => (body.extra_args || []).includes('q3_k')
  ? { fits: true, estimated: false, code: null, params: {}, context: body.context, need_vram_bytes: 0, need_ram_bytes: 2e9, extras: [], notes: ['Plinth cannot size q3_k from your extra arguments, so the memory estimate is marked unknown and the engine decides at start; nothing is refused.'], message: 'No estimate: the conversation-memory type cannot be sized. Only the engine\'s own limits were checked.' }
  : { fits: true, estimated: true, code: null, params: {}, context: body.context, need_vram_bytes: 8e9, need_ram_bytes: 2e9, offload: 'All on the GPU', extras: [], notes: [], message: '' };

globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args?.req;
      calls.push([cmd, req]);
      switch (cmd) {
        case 'settings_get': return settings;
        case 'settings_set': settings = { ...settings, ...req.patch }; return settings;
        case 'hub_search': return [];
        case 'library_list': return [];
        case 'hub_probe': return { layers: 40, ctx_train: 32768, kv_heads: 8, head_dim: 128 };
        case 'instance_start': return {};
        case 'hub_call': {
          const { method, path: p, query } = req;
          if (p === '/models') return { status: 200, body: { data: [] } };
          if (p === '/models/settings' && method === 'GET') return { status: 200, body: { settings: null } };
          if (p === '/models/fit') { fitCalls.push(req.body); return { status: 200, body: { report: reportFor(req.body) } }; }
          if (p === '/models/profiles' && method === 'POST') { profileWrites.push(req.body); return { status: 200, body: { settings: { profiles: [req.body.profile] } } }; }
          if (p === '/params/catalog') return { status: 200, body: catalogOf(new URLSearchParams(query || '').get('engine') || 'llama_cpp') };
          return { status: 200, body: {} };
        }
        default: return {};
      }
    },
  },
  event: { listen: async () => {} },
};

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-362-kv-'));
cpSync(js, dir, { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const file = (n) => new URL(`file:///${path.join(dir, n).replace(/\\/g, '/')}`);
const I = await import(file('i18n.js'));
I.setCatalogs({ en: EN, 'zh-CN': ZH });
I.setLanguage('en');
const store = await import(file('store.js'));
const hub = await import(file('hub.js'));
const { S } = store;
const CARD = { repo: REPO, name: 'twin', engines: ['llama_cpp', 'strata', 'polystrata', 'basalt'], recommended: 0, files: [{ name: FILE, size_gb: 0.0001, quant: 'Q4_K_M', verdict: { ctx: 32768, gpu_layers: 99, cpu_moe: false } }] };
const ROW = { id: `${REPO}@${REV}`, repo: REPO, name: 'twin', revision: REV, path: 'I:\\models\\twin', size_gb: 0.0001, source: 'download', files: [{ id: `${REPO}/${REV}/${FILE}`, name: FILE, size_gb: 0.0001, kind: 'model', hash_state: 'ok' }] };
let serial = 0;
const freshTuning = () => import(new URL(`${file(path.join('screens', 'tuning.js')).href}?n=${++serial}`));

const presetsOf = (kv, extra = {}) => ({ [REPO]: { [FILE]: { ctx: 8192, ngl: 99, cpu_moe: false, kv, fa: '', batch: '', threads: '', parallel: '', vram_reserve_mib: '', ram_keep_gib: '', pool_workers: '', prefill: '', conversation_cache_mib: '', projector_on_cpu: '', drafting: '', devices: '', extra_args: [], ...extra } } });

/** Opens the older surface on a model with no launch file; a fresh screen each time. */
async function open({ engine = 'llama_cpp', presets = {}, library = [ROW], gpus = [] } = {}) {
  settings = { presets };
  viewEl.innerHTML = '';
  calls.length = 0;
  fitCalls.length = 0;
  profileWrites.length = 0;
  S.library = library;
  S.current = { repo: REPO, file: FILE, engine, revision: REV };
  S.settings = settings;
  S.instance = { state: 'stopped' };
  S.hw = { gpus };
  S.cards = new Map([[REPO, CARD]]);
  hub.H.meta.clear(); hub.H.models.clear(); hub.H.ready = false; hub.H.loading = false; hub.H.error = null; hub.H.fits.clear();
  const screen = await freshTuning();
  await screen.render();
  // The fit answer is a real promise from the page; let it land and draw the verdict line.
  for (let i = 0; i < 6; i++) await new Promise((r) => process.nextTick(r));
  await screen.render();
  return screen;
}
const html = () => viewEl.innerHTML;
const has = (needle, label) => assert.ok(html().includes(needle), `${label}: expected ${JSON.stringify(needle)} in the page`);
const lacks = (needle, label) => assert.ok(!html().includes(needle), `${label}: ${JSON.stringify(needle)} must not be on the page`);
const text = () => html().replace(/<[^>]*>/g, ' ').replace(/&quot;/g, '"').replace(/&#39;/g, "'").replace(/&amp;/g, '&').replace(/\s+/g, ' ').trim();
const kvSelected = () => (html().match(/<select class="input" id="p-kv"[^>]*>([\s\S]*?)<\/select>/) || [])[1]?.match(/<option value="([^"]*)" selected/) ?.[1] ?? null;
const preview = () => (html().match(/<pre class="code"[^>]*>([\s\S]*?)<\/pre>/) || [])[1] || '';
const deviceSelect = () => (html().match(/<select class="input" id="p-devices-mode"[^>]*>([\s\S]*?)<\/select>/) || [])[1] || '';
const selectedDevice = () => deviceSelect().match(/<option value="([^"]*)" selected/)?.[1] ?? null;
const pickedDevices = () => [...html().matchAll(/<input type="checkbox" data-p="devices" value="(\d+)" checked/g)].map((m) => Number(m[1]));
const kvNotice = () => (html().match(/id="p-kv-not-for-engine"[^>]*>([\s\S]*?)<\/p>/) || [])[1] || '';
const localUnknown = () => html().includes('id="est-unknown"');
const localCard = () => (html().match(/<section class="card" aria-labelledby="h-est">([\s\S]*?)<\/section>/) || [])[1] || '';
const engineLine = () => (html().match(/id="est-engine"[^>]*>([\s\S]*?)<\/p>/) || [])[1] || '';
const btn = () => ({ classList: { add() {}, remove() {} }, dataset: {}, addEventListener() {} });
const box = (value, extra = {}) => {
  const node = { id: 'p-extra_args', dataset: { p: 'extra_args' }, value, type: 'text', classList: { add() {}, remove() {}, contains: () => false }, closest: () => viewEl, focus() {}, ...extra };
  viewEl.contains = (x) => x === node;
  return node;
};

test('an estimate with no basis says unknown, never 0.00 GB or f16', () => {
  const unknown = hub.fitText({ fits: true, estimated: false, need_vram_bytes: 0, need_ram_bytes: 2e9, notes: ['cannot size q3_k'], message: 'No estimate' });
  assert.equal(unknown.text, EN['hub.no_estimate_unknown']);
  assert.ok(!/0\.00 GB|f16/.test(unknown.text), unknown.text);
  assert.equal(unknown.estimated, false);
  const sized = hub.fitText({ fits: true, estimated: true, need_vram_bytes: 8e9, need_ram_bytes: 2e9, offload: 'All on the GPU' });
  assert.match(sized.text, /Fits: needs about 8\.00 GB of VRAM/);
  const refusal = hub.fitText({ fits: false, estimated: false, code: 'engine_unavailable', params: { detail: 'Strata has no q5_0 conversation memory: choose f16, q8_0 or q4_0 for Strata.' } });
  assert.match(refusal.text, /Doesn't fit/);
  assert.match(refusal.text, /Strata has no q5_0/);
  // the same words in Chinese
  I.setLanguage('zh-CN');
  const zh = hub.fitText({ fits: true, estimated: false, need_vram_bytes: 0, need_ram_bytes: 2e9 });
  assert.equal(zh.text, ZH['hub.no_estimate_unknown']);
  I.setLanguage('en');
});

test('the ten llama.cpp words survive a save and a reopen, one K and one V each', async () => {
  for (const w of TEN) {
    await open({ engine: 'llama_cpp', presets: presetsOf(w) });
    assert.equal(kvSelected(), w, `${w} is shown selected after the reopen`);
    const cmd = preview();
    assert.equal((cmd.match(/--cache-type-k/g) || []).length, 1, `${w}: one K flag: ${cmd}`);
    assert.equal((cmd.match(/--cache-type-v/g) || []).length, 1, `${w}: one V flag: ${cmd}`);
    assert.match(cmd, new RegExp(`--cache-type-k ${w}\\b`), cmd);
    assert.match(cmd, new RegExp(`--cache-type-v ${w}\\b`), cmd);
  }
});

test('a q5_0 saved for llama.cpp is kept, explained and made unknown on Strata', async () => {
  const screen = await open({ engine: 'llama_cpp', presets: presetsOf('q5_0') });
  assert.equal(kvSelected(), 'q5_0');
  assert.equal(kvNotice(), '', 'llama.cpp takes it, so no notice');

  // the engine switch: the page state is kept, as `main.js`/`update('current')` does, and the catalog is asked again
  S.current = { ...S.current, engine: 'strata' };
  await screen.render();
  for (let i = 0; i < 6; i++) await new Promise((r) => process.nextTick(r));
  await screen.render();
  assert.equal(kvSelected(), 'q5_0', 'the explicit value is kept, never replaced');
  const notice = kvNotice();
  assert.match(notice, /q5_0/);
  assert.match(notice, /Strata/);
  assert.match(notice, /f16, q8_0, q4_0/);
  assert.match(notice, /refused/);
  assert.ok(!/<select class="input" id="p-kv"[^>]*disabled/.test(html()), 'the control is not disabled because the value is not its own');
  assert.ok(localUnknown(), 'the local estimate has no basis, so it says unknown');
  const header = (localCard().match(/<header>([\s\S]*?)<\/header>/) || [])[1] || '';
  assert.match(header, /Unknown/, `the local card header says unknown: ${header}`);
  assert.ok(!/Fits/.test(header), `the local card header is not Fits: ${header}`);
  assert.match(preview(), /--kv q5_0/, 'the requested word is still shown, not silently replaced');
  // the save keeps the explicit value (the person can still switch the control or the engine)
  await screen.actions['tune-save'](btn());
  assert.equal(settings.presets?.[REPO]?.[FILE]?.kv, 'q5_0');
  // an explicit profile made from this page keeps the same engine and word; the notice above is the warning
  await screen.actions['prof-create'](btn());
  assert.deepEqual(profileWrites.at(-1)?.profile?.engine, 'strata');
  assert.equal(profileWrites.at(-1)?.profile?.tuning?.cache_type, 'q5_0');
});

test('every engine either takes the word or says why, and never silently guesses', async () => {
  for (const engine of ['strata', 'polystrata', 'basalt']) {
    await open({ engine, presets: presetsOf('q5_0') });
    assert.equal(kvSelected(), 'q5_0', `${engine}: the value is kept`);
    assert.match(kvNotice(), new RegExp(engine === 'polystrata' ? 'PolyStrata' : engine === 'basalt' ? 'Basalt' : 'Strata'));
    assert.ok(localUnknown(), `${engine}: no figure for a word it does not take`);
    assert.match(preview(), engine === 'basalt' ? /basalt_config\.json/ : /--kv q5_0/);
  }
  // a word the engine does take is sized again
  await open({ engine: 'strata', presets: presetsOf('q8_0') });
  assert.equal(kvNotice(), '');
  assert.ok(!localUnknown());
  // This tree writes the engine's own word (`CacheType::strata_word`: q8_0 is `int8` for Strata, `q8_0` for PolyStrata),
  // which is what the plan's own argv carries; the ported line was the other tree's, where no word mapping existed.
  assert.match(preview(), /--kv int8/);
  // llama.cpp does not take PolyStrata's nvfp4, and says so
  await open({ engine: 'llama_cpp', presets: presetsOf('nvfp4') });
  assert.match(kvNotice(), /nvfp4/);
  assert.ok(localUnknown());
  assert.match(preview(), /--cache-type-k nvfp4/);
  // Basalt's own default words are accepted even though its control offers only nvfp4
  await open({ engine: 'basalt', presets: presetsOf('q8_0') });
  assert.equal(kvNotice(), '', 'q8_0 is Basalt int8: accepted, not an incompatibility');
});

test('the older surface also preserves saved device choices and simulated multiple cards', async () => {
  const gpus = [
    { name: 'Synthetic card A', engine_index: 0, vram_gb: 8 },
    { name: 'Synthetic card B', engine_index: 1, vram_gb: 8 },
    { name: 'Synthetic card C', engine_index: 2, vram_gb: 8 },
  ];
  for (const c of [
    { devices: 'cpu', mode: 'cpu', picked: [] },
    { devices: '', mode: '', picked: [] },
    { devices: [0, 2], mode: 'chosen', picked: [0, 2] },
  ]) {
    let screen = await open({ presets: presetsOf('', { devices: c.devices }), gpus });
    assert.equal(selectedDevice(), c.mode, `saved ${JSON.stringify(c.devices)} is drawn as itself`);
    assert.deepEqual(pickedDevices(), c.picked);
    await screen.actions['tune-save'](btn());
    assert.deepEqual(settings.presets[REPO][FILE].devices, c.devices, 'an unchanged direct save keeps the original value and format');
    screen = await open({ presets: JSON.parse(JSON.stringify(settings.presets)), gpus });
    assert.equal(selectedDevice(), c.mode, 'a fresh screen reads back the same mode');
    assert.deepEqual(pickedDevices(), c.picked, 'a fresh screen reads back the same cards');
  }

  I.setLanguage('zh-CN');
  try {
    await open({ presets: presetsOf('', { devices: [0, 2] }), gpus });
    assert.equal(selectedDevice(), 'chosen');
    assert.ok(deviceSelect().includes(ZH['tuning.device_chosen']), 'Chinese draws the explicit-cards choice');
    assert.deepEqual(pickedDevices(), [0, 2]);
  } finally { I.setLanguage('en'); }
});

test('a hand-typed -c is one -c, and the fit question carries the typed arguments', async () => {
  const screen = await open({ engine: 'llama_cpp', presets: presetsOf('') });
  screen.onInput({ target: box('-c 4096') });
  await screen.render();
  for (let i = 0; i < 6; i++) await new Promise((r) => process.nextTick(r));
  await screen.render();
  const cmd = preview();
  assert.equal((cmd.match(/(^|\s)-c(\s|$)/g) || []).length, 1, `exactly one -c: ${cmd}`);
  assert.match(cmd, /-c 4096/, cmd);
  const asked = fitCalls.at(-1);
  assert.deepEqual(asked?.extra_args, ['-c', '4096'], `/models/fit was asked with ${JSON.stringify(asked)}`);
  assert.equal(asked?.context, 8192, 'the control is still sent; the backend lets the raw -c win');
});

test('a hand-typed unsizable cache word is unknown locally and in the engine verdict', async () => {
  const screen = await open({ engine: 'llama_cpp', presets: presetsOf('') });
  screen.onInput({ target: box('-ctk q3_k') });
  await screen.render();
  for (let i = 0; i < 6; i++) await new Promise((r) => process.nextTick(r));
  await screen.render();
  const cmd = preview();
  assert.match(cmd, /-ctk q3_k/, `the person's own word is on the line: ${cmd}`);
  assert.ok(localUnknown(), 'the local card says unknown instead of using f16');
  assert.match(engineLine(), /Unknown/, engineLine());
  assert.ok(!/0\.00 GB/.test(engineLine()), engineLine());
  assert.deepEqual(fitCalls.at(-1)?.extra_args, ['-ctk', 'q3_k']);
});
