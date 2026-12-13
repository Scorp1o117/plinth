// Basalt's Parameters page (issue #362): the context the page opens with is the one a start writes (`control::context_for`:
// 2048 on Balanced, 1024 on Low video memory), not the card's recommendation (4096/8192) — the recommendation is said beside
// the control and is never written by a save that did not set it. The preview and the generated config agree: the same
// `engine.max-context` (and `models[0].kv`) the writer puts in basalt_config.json. The request-slot count (`max-running`) is
// one instance's concurrency, is shown for Basalt too, and is written only when the person sets it.
//
// The real modules run in Node (a temp copy, window.__TAURI__ stubbed, the way test-279-params.mjs loads them); the
// management routes are answered by the stub. Run: node --test tools/test-basalt-params-362.mjs
import assert from 'node:assert/strict';
import { cpSync, mkdtempSync, readFileSync } from 'node:fs';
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

const viewEl = fakeEl({ id: 'view', innerHTML: '' });
const toasts = fakeEl({ id: 'toasts' });
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (s) => (s.startsWith('[data-view=') ? viewEl : s === '#toasts' ? toasts : null),
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
  getElementById: () => null,
};
globalThis.location = { hash: '#/models/downloaded' };

const REPO = 'SC117/Qwen4-35B-A3B-Basalt';
const REV = 'main';
let serial = 0;
let FILE = '';
let ID = '';
const nextModel = (name) => { FILE = name || `Qwen4-35B-A3B-${++serial}.basalt`; ID = `${REPO}/${REV}/${FILE}`; return ID; };

const spec = (key, group, label, why, extra = {}) => ({ key, group, kind: 'text', advanced: false, label, description: why, unit: 'none', default: null, options: [], requires_restart: true, engines: ['basalt'], formats: ['basalt'], supported: true, why_not: null, notes: [], ...extra });
const CATALOG = [
  spec('context', 'basics', 'params.context', 'params.context_why', { kind: 'number' }),
  spec('preset', 'basics', 'params.preset', 'params.preset_why', { kind: 'enum' }),
  spec('tuning.parallel', 'speed', 'params.parallel', 'params.parallel_why_basalt', { kind: 'number', unit: 'requests' }),
  spec('tuning.cache_type', 'speed', 'params.cache_type', 'params.cache_type_why', { kind: 'enum', options: ['f16', 'q8_0', 'q4_0', 'nvfp4'] }),
];

const onDisk = new Map();
const saveCalls = [];
let version = 0;
const fingerprint = () => ({ identity: 'fixture', mtime_ms: 1000 + ++version, size: 100 + version, sha256: `sha-${version}` });
const calls = [];
globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args?.req;
      calls.push([cmd, req]);
      switch (cmd) {
        case 'settings_get': return { presets: {}, current_model: null, library_files: {} };
        case 'hub_search': return [];
        case 'library': return [];
        case 'download_cancel': return null;
        case 'settings_set': return req?.patch || {};
        case 'hub_probe': return { layers: 41, ctx_train: 1048576, ctx_source: 'native_pack_header', kv_heads: 2, head_dim: 256 };
        case 'hub_call': {
          const { method, path: p } = req;
          if (p === '/models') return { status: 200, body: { data: [] } };
          if (p === '/params/catalog') {
            const engine = decodeURIComponent((req.query.match(/engine=([^&]*)/) || [])[1] || 'basalt');
            return { status: 200, body: { schemaVersion: 1, engine, native: false, owned_flags: [], params: CATALOG.filter((x) => (x.engines || []).includes(engine)) } };
          }
          if (p === '/models/fit') return { status: 200, body: { fits: true, estimated: true, need_vram_bytes: 8e9, need_ram_bytes: 2e9, offload: 'All on the GPU' } };
          if (p === '/models/settings' && method === 'GET') return { status: 200, body: { model: ID, settings: { profiles: [] } } };
          if (p === '/models/params' && method === 'GET') {
            const id = decodeURIComponent((req.query.match(/model=(.*)$/) || [])[1] || '');
            const file = onDisk.get(id) || null;
            return { status: 200, body: { model: id, path: `C:\\params\\${id}.launch.json`, exists: !!file, file, fingerprint: file ? fingerprint() : null } };
          }
          if (p === '/models/params' && method === 'POST') {
            saveCalls.push(req.body);
            onDisk.set(req.body.model, req.body.file);
            return { status: 200, body: { model: req.body.model, path: `C:\\params\\${req.body.model}.launch.json`, exists: true, file: req.body.file, fingerprint: fingerprint() } };
          }
          return { status: 200, body: {} };
        }
        default: return {};
      }
    },
  },
  event: { listen: async () => {} },
};

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-362-'));
cpSync(js, dir, { recursive: true });
const file = (n) => new URL(`file:///${path.join(dir, n).replace(/\\/g, '/')}`);
const I = await import(file('i18n.js'));
I.setCatalogs({ en: EN, 'zh-CN': ZH });
I.setLanguage('en');
const store = await import(file('store.js'));
const params = await import(file(path.join('screens', 'params.js')));
const { S } = store;

// `library_list` rows carry no verdict: the recommendation the page names is the model card's own file verdict
// (`S.cards`, filled by the local/Hub card), not a number the list row never had.
const ROW = () => ({
  id: `${REPO}@${REV}`, repo: REPO, name: 'repo', revision: REV, path: 'X:\\models\\repo', size_gb: 20, source: 'download',
  files: [{ id: ID, name: FILE, size_gb: 20, kind: 'model', hash_state: 'ok' }],
});
const btn = () => ({ classList: { add() {}, remove() {} }, dataset: {}, addEventListener() {} });
const field = (props) => { const box = { dataset: {}, classList: { add() {}, remove() {}, contains: () => false }, ...props }; viewEl.contains = (x) => x === box; return box; };

async function open({ disk = null, name = null, preset = null } = {}) {
  if (name) nextModel(name);
  if (disk) onDisk.set(ID, typeof disk === 'function' ? disk() : disk);
  saveCalls.length = 0;
  calls.length = 0;
  viewEl.innerHTML = '';
  S.library = [ROW()];
  S.cards = new Map([[REPO, { engines: ['basalt'], files: [{ name: FILE, verdict: { ctx: 4096 } }] }]]);
  S.current = { repo: REPO, file: FILE, engine: 'basalt', revision: REV };
  S.instance = { state: 'stopped' };
  location.hash = `#/models/params/${encodeURIComponent(ID)}`;
  await params.render();
  if (preset) {
    params.onInput({ target: field({ id: 'p-preset', value: preset, dataset: { p: 'preset' } }) });
    await params.render();
  }
}
const html = () => viewEl.innerHTML;
// The page escapes text for the browser; the tests compare sentences, not entities.
const text = () => html().replace(/&#39;/g, "'").replace(/&quot;/g, '"').replace(/&amp;/g, '&');
const has = (needle, label) => assert.ok(text().includes(needle), `${label}: expected ${JSON.stringify(needle)} in the page`);
const lacks = (needle, label) => assert.ok(!text().includes(needle), `${label}: ${JSON.stringify(needle)} must not be on the page`);
const command = () => {
  const raw = (html().match(/<pre class="code"[^>]*>([\s\S]*?)<\/pre>/) || [])[1] || '';
  return raw.replace(/&quot;/g, '"').replace(/&#39;/g, "'").replace(/&amp;/g, '&').replace(/&lt;/g, '<').replace(/&gt;/g, '>');
};
const noted = (key, params) => EN[key].replace(/\{(\w+)\}/g, (_, k) => String(params[k] ?? ''));

test('the page opens on the context a start writes, not on the card recommendation, and a save leaves it unset', async () => {
  nextModel('ctx-default.basalt');
  await open();
  // the adapter's own Balanced default, the value `engine.max-context` will carry
  has('value="2048"', 'the control holds the default a start writes');
  has(noted('params.ctx_basalt_default', { tokens: 2048, recommended: 4096 }), 'the recommendation is said beside it');
  const cmd = command();
  assert.match(cmd, /serve --config basalt_config\.json/, cmd);
  assert.match(cmd, /models\[0\]\.kv = "fp16"/, cmd);
  assert.match(cmd, /engine\.max-context = 2048/, `the preview and the config agree: ${cmd}`);
  // saving something else must not turn the recommendation into a setting
  await params.actions['params-save'](btn());
  assert.equal(saveCalls.length, 1, 'the page saved');
  assert.equal(saveCalls[0].file.context, null, 'nothing the person did not set is written');

  // Low video memory is 1024 in the adapter, and the page follows the preset it shows
  await open({ preset: 'low_vram' });
  has('value="1024"', 'the Low-vram default is the adapter default, not the recommendation');
  has('min="1024"', 'and the control can hold it, instead of a floor above the adapter value');
  assert.match(command(), /engine\.max-context = 1024/, command());
  // the field takes the exact 1,024 at the Low-vram floor, and it is the person's once they type it
  params.onInput({ target: field({ id: 'ctx-num', value: '1024', dataset: { p: 'ctx' } }) });
  await params.render();
  await params.actions['params-save'](btn());
  assert.equal(saveCalls.at(-1).file.context, 1024, 'typed at the floor, kept exactly');

  // an explicit length the file states is the person's and is written back exactly as it was
  nextModel('ctx-explicit.basalt');
  await open({ disk: () => ({ schemaVersion: 1, model: ID, engine: 'basalt', preset: 'balanced', context: 8192 }) });
  has('value="8192"', 'the file\'s own length is shown');
  assert.match(command(), /engine\.max-context = 8192/, command());
  lacks(noted('params.ctx_basalt_default', { tokens: 2048, recommended: 4096 }), 'the recommendation note is not drawn beside an explicit value');
  await params.actions['params-save'](btn());
  assert.equal(saveCalls.at(-1).file.context, 8192, 'a save keeps the person\'s length, never the recommendation');
});

test('a moved length is written, and the preview is the config the writer makes', async () => {
  nextModel('ctx-typed.basalt');
  await open();
  params.onInput({ target: field({ id: 'ctx-num', value: '6144', dataset: { p: 'ctx' } }) });
  await params.render();
  assert.match(command(), /engine\.max-context = 6144/, command());
  await params.actions['params-save'](btn());
  assert.equal(saveCalls.at(-1).file.context, 6144, 'the length the person moved is theirs');
});

test('the request-slot count is offered for Basalt, written only when set, and is one instance\'s concurrency', async () => {
  nextModel('slots.basalt');
  await open();
  has('id="p-parallel"', 'the control the catalog now marks supported is drawn');
  has(EN['params.parallel_why_basalt'], 'the Basalt sentence says slots of one instance, not more instances');
  lacks('engine.max-running', 'nothing is written while the person set nothing');
  params.onInput({ target: field({ id: 'p-parallel', value: '4', type: 'number', dataset: { p: 'parallel' } }) });
  await params.render();
  assert.match(command(), /engine\.max-running = 4/, command());
  has('value="4"', 'the control holds the value');
  await params.actions['params-save'](btn());
  assert.equal(saveCalls.at(-1).file.tuning.parallel, 4, 'the person\'s number is saved');
  // another model that sets nothing keeps no key, and the preview says nothing it would not write
  await open({ name: 'slots-none.basalt' });
  lacks('engine.max-running', 'no key in the preview when none is asked for');
  await params.actions['params-save'](btn());
  assert.ok(!('parallel' in (saveCalls.at(-1).file.tuning || {})), 'and none in the file');
});

test('both catalogs carry the two new sentences', () => {
  for (const cat of [EN, ZH]) {
    assert.ok(cat['params.ctx_basalt_default']?.includes('{tokens}') && cat['params.ctx_basalt_default']?.includes('{recommended}'), 'the two numbers are named');
    assert.ok(cat['params.parallel_why_basalt'], 'the Basalt request-slot sentence exists');
    assert.doesNotMatch(cat['params.parallel_why_basalt'], /context is shared|上下文由它们共享/, 'Basalt does not share one context between slots');
  }
});
