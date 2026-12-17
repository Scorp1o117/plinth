// Entry 430 / #338: a model row has a saved launch file for one engine, while the exact same library row is selected
// for another engine. The Parameters page must show a conflict prompt naming both engines, let the person either keep
// the original configuration or configure the newly selected engine, and never write the file, start an engine or
// trigger a conversion just by viewing/resolving/switching.
//
// The real params.js and dependencies run in Node on a temporary copy; window.__TAURI__ is a stub. No engine, disk
// outside the temp copy, or network is used. Run: node --test tools/test-engine-conflict-430.mjs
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
    _listeners: {},
    addEventListener(type, fn) { (node._listeners[type] ||= []).push(fn); },
    removeEventListener(type, fn) { node._listeners[type] = (node._listeners[type] || []).filter((f) => f !== fn); },
    dispatchEvent(ev) { for (const fn of [...(node._listeners[ev.type] || [])]) fn(ev); return true; },
    setAttribute() {}, getAttribute: () => null, removeAttribute() {},
    querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
    focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {},
    showModal() { node.open = true; }, close() { node.open = false; },
    get textContent() { return String(node.innerHTML || '').replace(/<[^>]*>/g, ' ').replace(/\s+/g, ' ').trim(); },
    set textContent(v) { node.innerHTML = v; },
    ...extra,
  };
  return node;
}

const viewEl = fakeEl({ id: 'view', innerHTML: '' });
const toasts = fakeEl({ id: 'toasts' });
const profName = { value: '' };
const dlgConfirm = fakeEl({ id: 'dlg-confirm', innerHTML: 'confirm dialog' });
let confirmResult = 'ok';
dlgConfirm.showModal = () => {
  dlgConfirm.open = true;
  Promise.resolve().then(() => {
    dlgConfirm.returnValue = confirmResult;
    dlgConfirm.open = false;
    dlgConfirm.dispatchEvent({ type: 'close' });
  });
};
const dlgEls = {
  '#dlg-confirm': dlgConfirm, '#dc-t': fakeEl(), '#dc-body': fakeEl(), '#dc-ok': fakeEl(), '#dc-cancel': fakeEl(),
};
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (s) => (s.startsWith('[data-view=') ? viewEl : s === '#toasts' ? toasts : s === '#params-prof-name' ? profName : dlgEls[s] || null),
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
  getElementById: () => null,
};
globalThis.location = { hash: '#/models/downloaded' };

const REPO = 'SC117/Qwen4-35B-A3B-abliterated';
const FILE = 'Qwen4-35B-A3B-abliterated-Q4_K_M-00001-of-00003.gguf';
const ID = `${REPO}/main/${FILE}`;
const ID_V2 = `${REPO}/v2/${FILE}`;
const launchPath = (f, rev = 'main') => `C:\\Users\\pc\\AppData\\Roaming\\Plinth\\params\\SC117\\Qwen4-35B-A3B-abliterated\\${rev}\\${f}.launch.json`;

const launchFile = (id, extra = {}) => ({
  schemaVersion: 1, model: id, engine: 'polystrata', preset: 'balanced', context: 8192,
  alias: null, embedding: false, tuning: {}, extra_args: [], ...extra,
});

const SUPPORTED = {
  llama_cpp: ['tuning.cache_type', 'tuning.flash_attn', 'tuning.batch', 'tuning.threads', 'tuning.parallel', 'tuning.projector_on_cpu', 'tuning.drafting', 'tuning.devices'],
  strata: ['tuning.cache_type', 'tuning.vram_reserve_mib', 'tuning.ram_keep_gib', 'tuning.pool_workers', 'tuning.prefill', 'tuning.conversation_cache_mib', 'tuning.devices', 'tuning.mmap_experts', 'tuning.vision_gpu', 'tuning.vision_max_tokens'],
  polystrata: ['tuning.cache_type', 'tuning.threads', 'tuning.vram_reserve_mib', 'tuning.conversation_cache_mib', 'tuning.drafting', 'tuning.devices'],
  basalt: ['tuning.cache_type', 'tuning.devices', 'tuning.parallel'],
};
const CATALOG_KEYS = [
  ['context', 'basics', 'number', 'params.context', 'params.context_why'],
  ['preset', 'basics', 'enum', 'params.preset', 'params.preset_why'],
  ['tuning.cache_type', 'speed', 'enum', 'params.cache_type', 'params.cache_type_why'],
  ['tuning.threads', 'speed', 'number', 'params.threads', 'params.threads_why'],
  ['tuning.drafting', 'speed', 'enum', 'params.drafting', 'params.drafting_why'],
  ['tuning.vram_reserve_mib', 'memory', 'number', 'params.vram_reserve', 'params.vram_reserve_why'],
  ['tuning.conversation_cache_mib', 'advanced', 'text', 'params.conversation_cache', 'params.conversation_cache_why'],
  ['tuning.devices', 'speed', 'cards', 'params.devices', 'params.devices_why'],
  ['tuning.mmap_experts', 'memory', 'bool', 'params.mmap_experts', 'params.mmap_experts_why'],
  ['extra_args', 'advanced', 'raw', 'params.extra_args', 'params.extra_args_why'],
];
const catalogFor = (engine) => CATALOG_KEYS.map(([key, group, kind, label, description]) => ({
  key, group, kind, label, description, unit: 'none', default: null, options: [], supported: key.startsWith('tuning.') ? SUPPORTED[engine]?.includes(key) : true,
}));

const onDisk = new Map();
const writes = [];
const saveCalls = [];
const calls = [];
const hubCalls = [];
const settingsWrites = [];
const resetCalls = [];
let version = 0;
const fingerprint = () => ({ identity: 'fixture', mtime_ms: 1000 + ++version, size: 100 + version, sha256: `sha-${version}` });
let settings = { presets: {}, current_model: null };
let catalogDown = false;
let catalogGate = null;
let catalogGateRelease = null;

globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args?.req;
      calls.push([cmd, req]);
      switch (cmd) {
        case 'settings_get': return settings;
        case 'hub_search': return [];
        case 'library': return [];
        case 'download_cancel': return null;
        case 'settings_set': settingsWrites.push(req?.patch || {}); settings = { ...settings, ...(req?.patch || {}) }; return settings;
        case 'hub_probe': return { layers: 32, ctx_train: 32768, kv_heads: 8, head_dim: 64 };
        case 'instance_start': return {};
        case 'hub_call': {
          hubCalls.push(req);
          const { method, path: p } = req;
          if (p === '/models') return { status: 200, body: { data: [] } };
          if (p === '/params/catalog') {
            if (catalogDown) throw new Error('catalog unavailable');
            if (catalogGate) { const gate = catalogGate; catalogGate = null; await gate; }
            const engine = decodeURIComponent((req.query.match(/engine=([^&]+)/) || [])[1] || 'llama_cpp');
            return { status: 200, body: { schemaVersion: 1, engine, native: false, owned_flags: [], params: catalogFor(engine) } };
          }
          if (p === '/models/fit') return { status: 200, body: { fits: true, estimated: true, need_vram_bytes: 8e9, need_ram_bytes: 2e9, offload: 'All on the GPU' } };
          if (p === '/models/params' && method === 'GET') {
            const id = decodeURIComponent((req.query.match(/model=(.*)$/) || [])[1] || '');
            const file = onDisk.get(id) || null;
            return { status: 200, body: { model: id, path: launchPath(id.split('/').pop(), id.split('/')[2]), exists: !!file, file, fingerprint: file ? fingerprint() : null } };
          }
          if (p === '/models/params' && method === 'POST') {
            saveCalls.push(req.body);
            onDisk.set(req.body.model, req.body.file);
            writes.push(req.body);
            return { status: 200, body: { model: req.body.model, path: launchPath(req.body.model.split('/').pop(), req.body.model.split('/')[2]), exists: true, file: req.body.file, fingerprint: fingerprint() } };
          }
          if (p === '/models/params/reset' && method === 'POST') {
            resetCalls.push(req.body);
            onDisk.delete(req.body.model);
            return { status: 200, body: { model: req.body.model, path: launchPath(req.body.model.split('/').pop(), req.body.model.split('/')[2]), exists: false, file: null, fingerprint: null } };
          }
          return { status: 200, body: {} };
        }
        default: return {};
      }
    },
  },
  event: { listen: async () => {} },
};

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-engine-conflict-430-'));
cpSync(js, dir, { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const fileUrl = (n) => new URL(`file:///${path.join(dir, n).replace(/\\/g, '/')}`);
const I = await import(fileUrl('i18n.js'));
I.setCatalogs({ en: EN, 'zh-CN': ZH });
I.setLanguage('en');
const store = await import(fileUrl('store.js'));
const params = await import(fileUrl(path.join('screens', 'params.js')));
const { S } = store;

const btn = () => ({ classList: { add() {}, remove() {} }, dataset: {}, addEventListener() {} });
const html = () => viewEl.innerHTML;
const has = (needle, label) => assert.ok(html().includes(needle), `${label}: expected ${JSON.stringify(needle)} in the page`);
const lacks = (needle, label) => assert.ok(!html().includes(needle), `${label}: ${JSON.stringify(needle)} must not be on the page`);
const rowsFor = (names, { two = false } = {}) => {
  const files = names.map((name) => ({ id: `${REPO}/main/${name}`, name, size_gb: 21.5, hash_state: 'ok', kind: 'model' }));
  const main = { id: `${REPO}@main`, repo: REPO, name: 'Qwen4-35B-A3B-abliterated', revision: 'main', path: 'X:\\models\\Qwen4', size_gb: 21.5, source: 'download', files };
  if (!two) return [main];
  const v2 = { ...main, id: `${REPO}@v2`, path: 'X:\\models\\Qwen4-v2', files: names.map((name) => ({ id: `${REPO}/v2/${name}`, name, size_gb: 21.5, hash_state: 'ok', kind: 'model' })) };
  return [v2, main];
};
let seq = 0;
async function open({
  disk = null, diskExtra = null, engine = 'strata', current = null, name = null, two = false, row = null, hash = null, repo = REPO, catalog = true, gateCatalog = false,
} = {}) {
  const fileName = name || `model-${++seq}.gguf`;
  const id = two ? `${repo}/${row || 'v2'}/${fileName}` : `${repo}/main/${fileName}`;
  const rows = rowsFor([fileName], { two });
  catalogDown = !catalog; catalogGate = null;
  if (gateCatalog) catalogGate = new Promise((resolve) => { catalogGateRelease = resolve; });
  onDisk.clear(); writes.length = 0; saveCalls.length = 0; calls.length = 0; hubCalls.length = 0; settingsWrites.length = 0; resetCalls.length = 0;
  viewEl.innerHTML = '';
  const file = disk ? { ...disk, model: id } : (diskExtra ? launchFile(id, diskExtra) : null);
  if (file) onDisk.set(id, file);
  settings = { presets: {}, current_model: { repo, file: fileName, engine, library_id: id } };
  S.library = rows;
  S.cards = new Map([[repo, { engines: ['strata', 'polystrata', 'llama_cpp'], engine_default: engine }]]);
  S.current = current || { repo, file: fileName, engine, library_id: id };
  S.settings = settings;
  S.instance = { state: 'stopped' };
  location.hash = hash || `#/models/params/${encodeURIComponent(id)}`;
  await params.render();
  return { name: fileName, id, before: file ? JSON.stringify(file) : null };
}
const diskJson = (file) => JSON.stringify(file);
const command = () => params.argv();
const conflict = () => html().includes('id="params-engine-conflict"');
const switchNote = () => html().includes('id="params-engine-switch-note"');
const waitForCatalog = async (before, label) => {
  for (let i = 0; i < 100 && hubCalls.filter((r) => r.path === '/params/catalog').length <= before; i++) await new Promise((r) => setImmediate(r));
  assert.ok(hubCalls.filter((r) => r.path === '/params/catalog').length > before, label);
};
const typeContext = async (value) => {
  const box = { id: 'ctx-num', dataset: { p: 'ctx' }, value: String(value) };
  const originalContains = viewEl.contains;
  viewEl.contains = (n) => n === box || originalContains.call(viewEl, n);
  params.onInput({ target: box });
  viewEl.contains = originalContains;
  await params.render();
};

test('a saved PolyStrata file against a Strata selection shows a conflict prompt naming both engines and writes nothing', async () => {
  const { id, before } = await open({ diskExtra: {
    context: 8192,
    tuning: { conversation_cache_mib: 'auto', vram_reserve_mib: 1024, threads: 8, drafting: 'off' },
    extra_args: ['--temp', '0.7'],
  }, engine: 'strata', hash: '#/prepare/config' });
  assert.equal(conflict(), true, 'the conflict notice is on the page');
  has('data-action="params-engine-keep"', 'keep original action');
  has('data-action="params-engine-switch"', 'configure new engine action');
  has('PolyStrata', 'the original engine is named');
  has('Strata', 'the selected engine is named');
  assert.equal(diskJson(onDisk.get(id)), before, 'the launch file is unchanged');
  assert.equal(writes.length, 0, 'no write');
  assert.equal(settingsWrites.length, 0, 'no settings write');
  assert.equal(calls.filter(([c]) => ['instance_start', 'instance_switch', 'instance_stop', 'prepare_run'].includes(c)).length, 0, 'no start/switch/stop/run');
  assert.ok(!html().includes('polystrata.exe'), 'the old engine command is not drawn as the selected configuration');
  // Save, Save and start and Save as profile are all refused while the conflict is unresolved: nothing is written.
  const curBefore = JSON.stringify(S.current), settingsBefore = JSON.stringify(settings);
  await params.actions['params-save'](btn());
  await params.actions['params-save-start'](btn());
  await params.actions['params-save-profile'](btn());
  assert.equal(conflict(), true, 'the conflict prompt stays until the person resolves it');
  assert.equal(writes.length, 0, 'no write while unresolved');
  assert.equal(saveCalls.length, 0, 'no /models/params POST while unresolved');
  assert.equal(settingsWrites.length, 0, 'no settings write while unresolved');
  assert.equal(JSON.stringify(S.current), curBefore, 'the main selection is untouched');
  assert.equal(JSON.stringify(settings), settingsBefore, 'the home selection is untouched');
  assert.equal(calls.filter(([c]) => c === 'instance_start').length, 0, 'nothing started');
});

test('keep original uses the saved engine/values, leaves the file and selection untouched', async () => {
  const { id, before } = await open({ diskExtra: {
    context: 8192,
    tuning: { conversation_cache_mib: 'auto', vram_reserve_mib: 1024, threads: 8, drafting: 'off' },
    extra_args: ['--temp', '0.7'],
  }, engine: 'strata' });
  const curBefore = JSON.stringify(S.current), settingsBefore = JSON.stringify(settings);
  await params.actions['params-engine-keep']();
  assert.equal(conflict(), false);
  assert.match(command(), /^polystrata\.exe /);
  has('value="8192"', 'context kept');
  has('value="auto"', 'auto kept for the original PolyStrata config');
  has('value="8"', 'threads kept');
  has('value="--temp 0.7"', 'explicit raw arguments kept');
  assert.equal(diskJson(onDisk.get(id)), before, 'disk file unchanged');
  assert.equal(writes.length, 0, 'no launch file write');
  assert.equal(settingsWrites.length, 0, 'no selection write');
  assert.equal(calls.filter(([c]) => c === 'instance_start').length, 0, 'nothing started');
  assert.equal(hubCalls.filter((r) => r.path === '/models/params' && r.method === 'POST').length, 0, 'no launch file POST');
  assert.equal(JSON.stringify(S.current), curBefore, 'keeping the original configuration does not change the main selection');
  assert.equal(JSON.stringify(settings), settingsBefore, 'keeping the original configuration does not rewrite the home selection');
});

test('configure for Strata creates a draft without auto/raw args, keeps numeric values, warns which values were not copied, and writes nothing', async () => {
  const { id, before } = await open({ diskExtra: {
    context: 8192,
    tuning: { conversation_cache_mib: 'auto', vram_reserve_mib: 1024, threads: 8, drafting: 'off' },
    extra_args: ['--temp', '0.7'],
  }, engine: 'strata' });
  await params.actions['params-engine-switch']();
  assert.equal(conflict(), false);
  assert.equal(switchNote(), true, 'the switch notice is drawn');
  assert.match(command(), /^strata\.exe /, 'the Strata command is drawn');
  assert.ok(!command().includes('polystrata.exe'), 'no PolyStrata command');
  assert.ok(!command().includes('--conversation-cache-mib auto'), 'structured auto is not inherited');
  assert.ok(!command().includes('--temp'), 'old raw arguments are not inherited');
  assert.match(html(), /id="ctx-num"[^>]*value="8192"/, 'numeric context is kept');
  assert.match(html(), /id="p-vram_reserve_mib"[^>]*value="1024"/, 'numeric shared tuning is kept');
  assert.match(html(), /id="p-conversation_cache_mib"[^>]*value=""/, 'structured auto is cleared');
  assert.match(html(), /id="p-threads"[^>]*value=""/, 'old engine-only threads are cleared');
  assert.match(html(), /id="p-drafting"[\s\S]{0,400}?value="off" selected/, 'Strata GGUF keeps the drafting opt-out');
  has('id="params-engine-switch-note"', 'switch note');
  has('id="params-engine-dropped"', 'the values not copied are listed');
  has('--temp 0.7', 'the explicit raw arguments are named, not silently deleted');
  has('auto', 'the structured auto is named');
  has('CPU threads = 8', 'the old engine-only threads are named');
  lacks('Speculative decoding = off', 'the honored drafting opt-out is not reported as dropped');
  assert.equal(diskJson(onDisk.get(id)), before, 'file byte-for-byte unchanged before saving');
  assert.equal(writes.length, 0, 'switching itself does not save');
  assert.equal(settingsWrites.length, 0, 'switching itself does not rewrite selection');
  assert.equal(calls.filter(([c]) => ['instance_start', 'instance_switch', 'instance_stop', 'prepare_run'].includes(c)).length, 0, 'switching does not start/convert');
  assert.equal(hubCalls.filter((r) => r.path === '/models/params' && r.method === 'POST').length, 0, 'no params POST');
});

test('a selection engine change on the config entry reloads into the conflict prompt without writing', async () => {
  const { id, before } = await open({ diskExtra: {
    context: 8192,
    tuning: { conversation_cache_mib: 'auto', vram_reserve_mib: 1024, threads: 8, drafting: 'off' },
    extra_args: ['--temp', '0.7'],
  }, engine: 'polystrata', hash: '#/prepare/config' });
  assert.equal(conflict(), false, 'same-engine selection opens the normal page');
  assert.match(command(), /^polystrata\.exe /);
  S.current = { ...S.current, engine: 'strata' };
  await params.render();
  assert.equal(conflict(), true, 'the changed selection now shows the conflict for the same exact row');
  has('PolyStrata', 'the saved engine is named');
  has('Strata', 'the newly selected engine is named');
  assert.equal(diskJson(onDisk.get(id)), before, 'the file is unchanged by the selection change');
  assert.equal(writes.length, 0, 'no write during reload');
  assert.equal(settingsWrites.length, 0, 'no selection write during reload');
  assert.equal(calls.filter(([c]) => ['instance_start', 'instance_switch', 'instance_stop', 'prepare_run'].includes(c)).length, 0, 'no start/switch/stop/run during reload');
});

test('back/cancel from a switched draft restores the original conflict view and leaves the file unchanged', async () => {
  const { id, before } = await open({ diskExtra: { tuning: { conversation_cache_mib: 'auto' }, extra_args: ['--temp', '0.7'] }, engine: 'strata' });
  await params.actions['params-engine-switch']();
  assert.equal(switchNote(), true);
  await params.actions['params-engine-back']();
  assert.equal(conflict(), true, 'the conflict is shown again');
  has('PolyStrata', 'original engine named');
  has('Strata', 'selected engine named');
  assert.equal(diskJson(onDisk.get(id)), before, 'original file unchanged');
  assert.equal(writes.length, 0);
  assert.equal(settingsWrites.length, 0, 'going back does not rewrite the main selection');
});

test('explicit Save after switching writes only on Save: Strata, numeric values kept, no auto/old raw args', async () => {
  await open({ diskExtra: {
    context: 8192,
    tuning: { conversation_cache_mib: 'auto', vram_reserve_mib: 1024, threads: 8, drafting: 'off' },
    extra_args: ['--temp', '0.7'],
  }, engine: 'strata' });
  await params.actions['params-engine-switch']();
  assert.equal(writes.length, 0, 'not written by the switch');
  await params.actions['params-save'](btn());
  assert.equal(writes.length, 1, 'one explicit save');
  const saved = saveCalls[0].file;
  assert.equal(saved.engine, 'strata');
  assert.equal(saved.context, 8192, 'numeric context preserved');
  assert.equal(saved.tuning?.vram_reserve_mib, 1024, 'numeric shared tuning preserved');
  assert.ok(!('conversation_cache_mib' in (saved.tuning || {})), 'structured auto not inherited');
  assert.ok(!('threads' in (saved.tuning || {})), 'old engine-only threads not inherited');
  assert.equal(saved.tuning?.drafting, 'off', 'Strata GGUF keeps the drafting opt-out');
  assert.deepEqual(saved.extra_args || [], [], 'old raw args not inherited');
  assert.equal(calls.filter(([c]) => c === 'instance_start').length, 0, 'save does not start');
});

test('numeric conversation cache survives switching to Strata', async () => {
  await open({ diskExtra: { tuning: { conversation_cache_mib: 4096, vram_reserve_mib: 1024 } }, engine: 'strata' });
  await params.actions['params-engine-switch']();
  assert.match(html(), /id="p-conversation_cache_mib"[^>]*value="4096"/, 'numeric cache shown');
  await params.actions['params-save'](btn());
  assert.equal(saveCalls[0].file.tuning.conversation_cache_mib, 4096, 'numeric cache kept as a number');
  assert.equal(saveCalls[0].file.tuning.vram_reserve_mib, 1024, 'shared numeric tuning kept');
});

test('a delayed catalog response from a switch cannot overwrite another model page', async () => {
  const first = await open({ diskExtra: {
    context: 8192,
    tuning: { conversation_cache_mib: 'auto', vram_reserve_mib: 1024, threads: 8, drafting: 'off' },
    extra_args: ['--temp', '0.7'],
  }, engine: 'strata', name: 'model-a.gguf' });
  let release;
  catalogGate = new Promise((resolve) => { release = resolve; });
  const switching = params.actions['params-engine-switch']();
  for (let i = 0; i < 50 && !hubCalls.some((r) => r.path === '/params/catalog'); i++) await new Promise((r) => setImmediate(r));
  assert.ok(hubCalls.some((r) => r.path === '/params/catalog'), 'the first switch is waiting for its catalog');
  const second = await open({ name: 'model-b.gguf', engine: 'llama_cpp', diskExtra: { engine: 'llama_cpp', context: 4096, alias: 'second-model', tuning: { threads: 4 } } });
  assert.match(command(), /^llama-server\.exe /);
  assert.match(html(), /id="ctx-num"[^>]*value="4096"/, 'the second model context is drawn');
  release();
  await switching;
  assert.match(command(), /^llama-server\.exe /, 'the stale switch did not draw the first model Strata draft');
  assert.match(html(), /id="ctx-num"[^>]*value="4096"/, 'the second model context is still on the page');
  assert.equal(switchNote(), false, 'no stale switch note');
  assert.equal(writes.length, 0, 'the stale continuation wrote nothing');
  await params.actions['params-save'](btn());
  assert.equal(saveCalls.length, 1, 'explicit save on the second model');
  const saved = saveCalls[0].file;
  assert.equal(saved.model, second.id, 'saved for the second model');
  assert.equal(saved.engine, 'llama_cpp', 'keeps the second engine');
  assert.equal(saved.context, 4096, 'keeps the second context');
  assert.equal(saved.alias, 'second-model', 'keeps the second alias');
  assert.equal(saved.tuning?.threads, 4, 'keeps the second threads value');
  assert.ok(!('conversation_cache_mib' in (saved.tuning || {})), 'no first-model auto leaked');
  assert.ok(!('vram_reserve_mib' in (saved.tuning || {})), 'no first-model tuning leaked');
  assert.ok(!('drafting' in (saved.tuning || {})), 'no first-model drafting leaked');
  assert.ok(!writes.some((w) => w.model === first.id), 'nothing was written for the first model');
});

test('when the catalog is unavailable, compatible serialized tuning survives via the fallback table', async () => {
  const { id, before } = await open({ diskExtra: {
    context: 8192,
    tuning: { cache_type: 'q8_0', conversation_cache_mib: 1024, threads: 8 },
  }, engine: 'strata', catalog: false });
  await params.actions['params-engine-switch']();
  assert.equal(conflict(), false);
  assert.equal(switchNote(), true);
  has('id="params-engine-dropped"', 'dropped list is drawn');
  has('CPU threads = 8', 'unsupported threads are listed');
  lacks('cache precision =', 'compatible cache precision is not reported as dropped');
  assert.equal(diskJson(onDisk.get(id)), before, 'the draft writes nothing');
  await params.actions['params-save'](btn());
  assert.equal(saveCalls.length, 1, 'one explicit save');
  assert.equal(saveCalls[0].file.engine, 'strata');
  assert.equal(saveCalls[0].file.tuning.cache_type, 'q8_0', 'cache precision survived the engine switch through the fallback table');
  assert.equal(saveCalls[0].file.tuning.conversation_cache_mib, 1024, 'numeric cache survives');
  assert.ok(!('threads' in (saveCalls[0].file.tuning || {})), 'unsupported threads not carried');
});

test('a deferred same-row switch stays non-writable until the draft is built, then saves once', async () => {
  const { id, before } = await open({ diskExtra: {
    context: 8192,
    tuning: { conversation_cache_mib: 'auto', vram_reserve_mib: 1024, threads: 8, drafting: 'off' },
    extra_args: ['--temp', '0.7'],
  }, engine: 'strata' });
  let release;
  catalogGate = new Promise((resolve) => { release = resolve; });
  const switching = params.actions['params-engine-switch']();
  for (let i = 0; i < 50 && !hubCalls.some((r) => r.path === '/params/catalog'); i++) await new Promise((r) => setImmediate(r));
  assert.ok(hubCalls.some((r) => r.path === '/params/catalog'), 'the switch is waiting for the Strata catalog');
  // A store re-render while the catalog is pending keeps the conflict prompt and its buttons disabled.
  await params.render();
  assert.equal(conflict(), true, 'the conflict prompt stays up while the draft is being built');
  assert.ok(!html().includes('id="params-save"'), 'no Save control is drawn while pending');
  assert.match(html(), /data-action="params-engine-switch"[^>]*disabled/, 'the switch action is disabled while pending');
  // Stale-view clicks on every write/start action and on the prompt actions must not write or leave the prompt.
  await params.actions['params-save'](btn());
  await params.actions['params-save-start'](btn());
  await params.actions['params-save-profile'](btn());
  await params.actions['params-engine-keep']();
  await params.actions['params-engine-back']();
  await params.actions['params-engine-switch']();
  assert.equal(writes.length, 0, 'zero POSTs while the switch draft is pending');
  assert.equal(saveCalls.length, 0, 'no /models/params POST while pending');
  assert.equal(calls.filter(([c]) => ['instance_start', 'instance_switch', 'instance_stop', 'prepare_run'].includes(c)).length, 0, 'no start/switch/stop/run while pending');
  assert.equal(conflict(), true, 'still on the conflict prompt');
  assert.equal(diskJson(onDisk.get(id)), before, 'the saved launch file is unchanged while pending');
  // Release the catalog: the draft is built with the dropped values listed, still writing nothing.
  release();
  await switching;
  assert.equal(conflict(), false, 'the switch completes after the catalog arrives');
  assert.equal(switchNote(), true, 'the dropped-values notice is drawn only once the draft exists');
  has('CPU threads = 8', 'old threads are named as dropped');
  has('--temp 0.7', 'old raw arguments are named as dropped');
  assert.ok(!command().includes('--temp'), 'old raw arguments are not in the draft');
  assert.equal(writes.length, 0, 'building the draft writes nothing');
  assert.equal(diskJson(onDisk.get(id)), before, 'the saved launch file is unchanged before explicit Save');
  await params.actions['params-save'](btn());
  assert.equal(saveCalls.length, 1, 'one explicit Save after the draft is ready');
  assert.equal(writes.length, 1, 'one launch-file POST in total');
  const saved = saveCalls[0].file;
  assert.equal(saved.engine, 'strata');
  assert.equal(saved.context, 8192);
  assert.equal(saved.tuning?.vram_reserve_mib, 1024);
  assert.ok(!('threads' in (saved.tuning || {})), 'old threads are not written');
  assert.equal(saved.tuning?.drafting, 'off', 'Strata GGUF keeps the drafting opt-out after deferred switch');
  assert.ok(!('conversation_cache_mib' in (saved.tuning || {})), 'old auto is not written');
  assert.deepEqual(saved.extra_args || [], [], 'old raw arguments are not written');
  assert.equal(calls.filter(([c]) => ['instance_start', 'instance_switch', 'instance_stop', 'prepare_run'].includes(c)).length, 0, 'save did not start/convert');
});

test('a failed catalog request during a switch ends with a fallback draft and no write before explicit Save', async () => {
  const { id, before } = await open({ diskExtra: {
    context: 8192,
    tuning: { cache_type: 'q8_0', conversation_cache_mib: 1024, threads: 8 },
    extra_args: ['--temp', '0.7'],
  }, engine: 'strata' });
  catalogDown = true;
  await params.actions['params-engine-switch']();
  assert.equal(conflict(), false, 'the switch finishes after the catalog failure');
  assert.equal(switchNote(), true, 'a draft is still built');
  has('CPU threads = 8', 'unsupported threads are listed as dropped');
  lacks('cache precision =', 'the fallback table keeps the compatible cache precision');
  assert.equal(writes.length, 0, 'the failed catalog built a draft without writing');
  assert.equal(diskJson(onDisk.get(id)), before, 'the saved file is unchanged');
  await params.actions['params-save'](btn());
  assert.equal(saveCalls.length, 1, 'one explicit Save writes the draft');
  assert.equal(saveCalls[0].file.engine, 'strata');
  assert.equal(saveCalls[0].file.context, 8192);
  assert.equal(saveCalls[0].file.tuning?.cache_type, 'q8_0');
  assert.equal(saveCalls[0].file.tuning?.conversation_cache_mib, 1024);
  assert.ok(!('threads' in (saveCalls[0].file.tuning || {})), 'unsupported threads are not written');
  assert.deepEqual(saveCalls[0].file.extra_args || [], [], 'old raw arguments are not written');
});

test('a stale switch catalog response after the same model reloads is ignored', async () => {
  const { id, before } = await open({ diskExtra: {
    context: 8192,
    tuning: { cache_type: 'q8_0', conversation_cache_mib: 'auto', vram_reserve_mib: 1024, threads: 8, drafting: 'off' },
    extra_args: ['--temp', '0.7'],
  }, engine: 'strata' });
  let release;
  catalogGate = new Promise((resolve) => { release = resolve; });
  const switching = params.actions['params-engine-switch']();
  for (let i = 0; i < 50 && !hubCalls.some((r) => r.path === '/params/catalog'); i++) await new Promise((r) => setImmediate(r));
  assert.ok(hubCalls.some((r) => r.path === '/params/catalog'), 'the Strata catalog request is pending');
  // The same exact row becomes PolyStrata again and the page reloads while the old switch response is still in flight.
  S.current = { ...S.current, engine: 'polystrata' };
  await params.render();
  assert.equal(conflict(), false, 'the saved PolyStrata file matches the new PolyStrata selection');
  assert.match(command(), /^polystrata\.exe /);
  assert.match(command(), /--threads 8/, 'the current PolyStrata catalog is loaded');
  release();
  await switching;
  await params.render();
  assert.equal(conflict(), false, 'the stale switch did not bring the conflict back');
  assert.equal(switchNote(), false, 'the stale switch did not build a draft');
  assert.equal(command().startsWith('polystrata.exe'), true, 'the stale switch did not change the engine');
  assert.match(command(), /--threads 8/, 'the stale Strata catalog response did not replace the PolyStrata catalog');
  assert.equal(writes.length, 0, 'the old response wrote nothing');
  assert.equal(diskJson(onDisk.get(id)), before, 'the saved file is unchanged');
});

test('same-engine control: Strata file + Strata selection loads normally with numbers and raw args intact', async () => {
  const { id, before } = await open({ diskExtra: { engine: 'strata', context: 4096, tuning: { conversation_cache_mib: 2048 }, extra_args: ['--temp', '0.7'] }, engine: 'strata' });
  assert.equal(conflict(), false);
  assert.match(command(), /^strata\.exe /);
  assert.match(html(), /id="p-conversation_cache_mib"[^>]*value="2048"/);
  has('value="--temp 0.7"', 'explicit raw args shown');
  assert.equal(diskJson(onDisk.get(id)), before, 'no write on open');
});

test('PolyStrata control: PolyStrata file + PolyStrata selection loads normally with auto and raw args', async () => {
  await open({ diskExtra: { tuning: { conversation_cache_mib: 'auto', threads: 8, drafting: 'off' }, extra_args: ['--temp', '0.7'] }, engine: 'polystrata' });
  assert.equal(conflict(), false);
  assert.match(command(), /^polystrata\.exe /);
  has('value="auto"', 'auto shown');
  has('value="8"', 'threads shown');
  has('value="--temp 0.7"', 'raw args shown');
});

test('no launch file control: selection engine is used, no conflict, opening writes nothing', async () => {
  await open({ engine: 'strata' });
  assert.equal(conflict(), false);
  assert.equal(switchNote(), false);
  assert.match(command(), /^strata\.exe /);
  assert.equal(writes.length, 0, 'no file created by opening');
});

test('same-name different row: the v2 selection does not inherit main\'s PolyStrata file; deep-linking main stays main\'s own file', async () => {
  const file = 'same-name.gguf';
  const mainId = `${REPO}/main/${file}`;
  const mainDisk = launchFile(mainId, { engine: 'polystrata', context: 8192, tuning: { conversation_cache_mib: 'auto' } });
  const before = diskJson(mainDisk);
  // Selection is v2, which has no launch file; main's PolyStrata file is present on disk but must not be read as v2's
  // or trigger a conflict.
  const { id: v2Id } = await open({
    disk: null, name: file, two: true, engine: 'strata',
    current: { repo: REPO, file, engine: 'strata', library_id: `${REPO}/v2/${file}` },
    hash: '#/prepare/config',
  });
  onDisk.set(mainId, mainDisk);
  await params.actions['params-reload']();
  assert.equal(conflict(), false, 'no cross-row conflict');
  assert.match(command(), /^strata\.exe /, 'v2 stays Strata');
  const readIds = hubCalls.filter((r) => r.path === '/models/params' && r.method === 'GET').map((r) => decodeURIComponent((r.query.match(/model=(.*)$/) || [])[1] || ''));
  assert.ok(readIds.every((x) => x === v2Id), `only v2 is read: ${JSON.stringify(readIds)}`);
  // Deep-link main while the selection is still v2: the page shows main's own PolyStrata file, with no conflict because
  // the selection belongs to another row.
  await open({
    disk: mainDisk, name: file, two: true, row: 'main', engine: 'strata',
    current: { repo: REPO, file, engine: 'strata', library_id: `${REPO}/v2/${file}` },
    hash: `#/models/params/${encodeURIComponent(mainId)}`,
  });
  assert.equal(conflict(), false, 'another row is not a conflict for this deep link');
  assert.match(command(), /^polystrata\.exe /, 'main keeps its own PolyStrata launch file');
  assert.equal(diskJson(onDisk.get(mainId)), before, 'main file unchanged');
  assert.equal(settingsWrites.length, 0, 'opening another row did not rewrite the selection');
});

test('a stale initial-load catalog response cannot overwrite a newer model switch draft', async () => {
  const openingA = open({ diskExtra: {
    engine: 'polystrata', context: 8192, tuning: { threads: 8, drafting: 'off' }, extra_args: ['--temp', '0.7'],
  }, engine: 'strata', name: 'stale-load-a.gguf', gateCatalog: true });
  for (let i = 0; i < 50 && !hubCalls.some((r) => r.path === '/params/catalog'); i++) await new Promise((r) => setImmediate(r));
  assert.ok(hubCalls.some((r) => r.path === '/params/catalog'), 'model A initial catalog is waiting');
  assert.ok(catalogGateRelease, 'model A catalog gate is armed');
  const b = await open({ diskExtra: {
    engine: 'polystrata', context: 4096, alias: 'second-model', tuning: { threads: 4, cache_type: 'q8_0' },
  }, engine: 'strata', name: 'stale-load-b.gguf' });
  await params.actions['params-engine-switch']();
  assert.equal(conflict(), false, 'model B switched draft is ready');
  assert.equal(switchNote(), true, 'model B switched notice is drawn');
  assert.match(command(), /^strata\.exe /, 'model B draft is Strata');
  has(EN['tuning.unsaved_changes'], 'model B draft is unsaved');
  const draftHtml = html();
  catalogGateRelease();
  await openingA;
  await params.render();
  assert.equal(conflict(), false, 'stale initial load does not bring the conflict back');
  assert.equal(switchNote(), true, 'stale initial load does not clear model B notice');
  assert.match(command(), /^strata\.exe /, 'stale initial load does not reset model B engine');
  assert.match(html(), /id="ctx-num"[^>]*value="4096"/, 'model B context stays on the page');
  has(EN['tuning.unsaved_changes'], 'model B draft stays unsaved');
  assert.equal(html(), draftHtml, 'stale initial load leaves model B rendered state and snapshot unchanged');
  assert.equal(writes.length, 0, 'stale initial load wrote nothing');
  await params.actions['params-save'](btn());
  assert.equal(saveCalls.length, 1, 'one explicit Save for model B');
  const saved = saveCalls[0].file;
  assert.equal(saved.model, b.id);
  assert.equal(saved.engine, 'strata');
  assert.equal(saved.context, 4096);
  assert.equal(saved.alias, 'second-model');
  assert.equal(saved.tuning?.cache_type, 'q8_0');
  assert.ok(!('threads' in (saved.tuning || {})), 'model B no longer carries stale model A threads');
});

test('Back keeps the page non-writable while its catalog is pending', async () => {
  const { id, before } = await open({ diskExtra: {
    context: 8192,
    tuning: { conversation_cache_mib: 'auto', vram_reserve_mib: 1024, threads: 8, drafting: 'off' },
    extra_args: ['--temp', '0.7'],
  }, engine: 'strata' });
  await params.actions['params-engine-switch']();
  assert.equal(switchNote(), true);
  const catalogsBefore = hubCalls.filter((r) => r.path === '/params/catalog').length;
  let release;
  catalogGate = new Promise((resolve) => { release = resolve; });
  const backing = params.actions['params-engine-back']();
  for (let i = 0; i < 50 && hubCalls.filter((r) => r.path === '/params/catalog').length === catalogsBefore; i++) await new Promise((r) => setImmediate(r));
  assert.ok(hubCalls.filter((r) => r.path === '/params/catalog').length > catalogsBefore, 'Back catalog is waiting');
  // A re-render while Back is waiting must not expose writable controls for the old configuration.
  await params.render();
  profName.value = 'back-pending-profile';
  await params.actions['params-save'](btn());
  await params.actions['params-save-start'](btn());
  await params.actions['params-save-profile'](btn());
  profName.value = '';
  assert.equal(writes.length, 0, 'zero launch-file POSTs while Back waits');
  assert.equal(saveCalls.length, 0, 'no /models/params POST while Back waits');
  assert.equal(settingsWrites.length, 0, 'no profile/settings write while Back waits');
  assert.equal(calls.filter(([c]) => ['instance_start', 'instance_switch', 'instance_stop', 'prepare_run'].includes(c)).length, 0, 'no start/switch/stop/run while Back waits');
  assert.equal(diskJson(onDisk.get(id)), before, 'the saved launch file is unchanged while Back waits');
  assert.equal(conflict(), true, 'the conflict prompt is up while Back waits for its catalog');
  assert.ok(!html().includes('id="params-save"'), 'no Save control is drawn while Back waits');
  release();
  await backing;
  assert.equal(conflict(), true, 'Back completes to the original conflict prompt');
  assert.equal(diskJson(onDisk.get(id)), before, 'the saved launch file is unchanged after Back');
  assert.equal(writes.length, 0, 'Back wrote nothing');
});

test('Back catalog failure stays non-writable and restores the conflict prompt without writes', async () => {
  const { id, before } = await open({ diskExtra: {
    context: 8192, tuning: { conversation_cache_mib: 'auto', threads: 8 }, extra_args: ['--temp', '0.7'],
  }, engine: 'strata' });
  await params.actions['params-engine-switch']();
  const catalogsBefore = hubCalls.filter((r) => r.path === '/params/catalog').length;
  let rejectGate;
  catalogGate = new Promise((_, reject) => { rejectGate = reject; });
  const backing = params.actions['params-engine-back']();
  for (let i = 0; i < 50 && hubCalls.filter((r) => r.path === '/params/catalog').length === catalogsBefore; i++) await new Promise((r) => setImmediate(r));
  assert.ok(hubCalls.filter((r) => r.path === '/params/catalog').length > catalogsBefore, 'Back catalog is waiting');
  await params.render();
  profName.value = 'back-failure-profile';
  await params.actions['params-save'](btn());
  await params.actions['params-save-start'](btn());
  await params.actions['params-save-profile'](btn());
  profName.value = '';
  assert.equal(writes.length, 0, 'zero launch-file POSTs before Back catalog failure');
  assert.equal(saveCalls.length, 0, 'no /models/params POST before Back catalog failure');
  assert.equal(settingsWrites.length, 0, 'no profile/settings write before Back catalog failure');
  assert.equal(calls.filter(([c]) => ['instance_start', 'instance_switch', 'instance_stop', 'prepare_run'].includes(c)).length, 0, 'no start/switch/stop/run before Back catalog failure');
  rejectGate(new Error('catalog unavailable'));
  await backing;
  assert.equal(conflict(), true, 'Back catalog failure still returns to the conflict prompt');
  assert.equal(diskJson(onDisk.get(id)), before, 'the saved launch file is unchanged after Back catalog failure');
  assert.equal(writes.length, 0, 'Back catalog failure wrote nothing');
  await params.actions['params-save'](btn());
  await params.actions['params-save-start'](btn());
  await params.actions['params-save-profile'](btn());
  assert.equal(writes.length, 0, 'the restored conflict still refuses every save after the catalog failure');
});

test('a stale Back continuation after another model opens writes and changes nothing on either model', async () => {
  await open({ diskExtra: {
    context: 8192, tuning: { conversation_cache_mib: 'auto', threads: 8 }, extra_args: ['--temp', '0.7'],
  }, engine: 'strata' });
  await params.actions['params-engine-switch']();
  const catalogsBefore = hubCalls.filter((r) => r.path === '/params/catalog').length;
  let release;
  catalogGate = new Promise((resolve) => { release = resolve; });
  const backing = params.actions['params-engine-back']();
  for (let i = 0; i < 50 && hubCalls.filter((r) => r.path === '/params/catalog').length === catalogsBefore; i++) await new Promise((r) => setImmediate(r));
  assert.ok(hubCalls.filter((r) => r.path === '/params/catalog').length > catalogsBefore, 'Back catalog is waiting');
  profName.value = 'back-race-profile';
  await params.actions['params-save'](btn());
  await params.actions['params-save-start'](btn());
  await params.actions['params-save-profile'](btn());
  profName.value = '';
  assert.equal(writes.length, 0, 'zero launch-file POSTs from the stale Back view before another model opens');
  assert.equal(saveCalls.length, 0, 'no /models/params POST from the stale Back view');
  assert.equal(settingsWrites.length, 0, 'no profile/settings write from the stale Back view');
  assert.equal(calls.filter(([c]) => ['instance_start', 'instance_switch', 'instance_stop', 'prepare_run'].includes(c)).length, 0, 'no start/switch/stop/run from the stale Back view');
  const c = await open({
    diskExtra: { engine: 'llama_cpp', context: 2048, alias: 'third-model', tuning: { threads: 2 } },
    engine: 'llama_cpp', name: 'back-race-c.gguf',
  });
  const cBefore = diskJson(onDisk.get(c.id));
  assert.equal(conflict(), false, 'model C has no conflict');
  assert.equal(switchNote(), false, 'model C has no switch notice');
  assert.match(command(), /^llama-server\.exe /, 'model C is loaded');
  release();
  await backing;
  await params.render();
  assert.equal(conflict(), false, 'stale Back did not bring a conflict back to model C');
  assert.equal(switchNote(), false, 'stale Back did not add a switch notice to model C');
  assert.match(command(), /^llama-server\.exe /, 'stale Back did not change model C engine');
  assert.match(html(), /id="ctx-num"[^>]*value="2048"/, 'stale Back did not change model C context');
  assert.equal(diskJson(onDisk.get(c.id)), cBefore, 'model C launch file is unchanged');
  assert.equal(writes.length, 0, 'stale Back wrote nothing');
  await params.actions['params-save'](btn());
  assert.equal(saveCalls.length, 1, 'model C explicit Save writes once');
  assert.equal(saveCalls[0].file.model, c.id);
  assert.equal(saveCalls[0].file.engine, 'llama_cpp');
  assert.equal(saveCalls[0].file.context, 2048);
  assert.equal(saveCalls[0].file.alias, 'third-model');
});

test('switching from PolyStrata with nvfp4 drops the cache precision Strata rejects', async () => {
  const { id, before } = await open({ diskExtra: {
    engine: 'polystrata', context: 8192, tuning: { cache_type: 'nvfp4', vram_reserve_mib: 1024 },
  }, engine: 'strata' });
  await params.actions['params-engine-switch']();
  has('Conversation cache precision = nvfp4', 'the incompatible precision is listed as dropped');
  assert.equal(diskJson(onDisk.get(id)), before, 'switching writes nothing');
  await params.actions['params-save'](btn());
  assert.equal(saveCalls.length, 1, 'one explicit Save');
  const saved = saveCalls[0].file;
  assert.equal(saved.engine, 'strata');
  assert.ok(!('cache_type' in (saved.tuning || {})), 'nvfp4 is not saved for Strata');
  assert.equal(saved.tuning?.vram_reserve_mib, 1024, 'compatible numeric tuning survives');
});

test('reset after keeping the original engine reloads the selected engine for save and start', async () => {
  const { id } = await open({ diskExtra: {
    engine: 'polystrata', context: 8192, tuning: { cache_type: 'nvfp4', drafting: 'off' },
  }, engine: 'strata' });
  await params.actions['params-engine-keep']();
  assert.match(command(), /^polystrata\.exe /, 'keep shows the original engine');
  await params.actions['params-reset']();
  assert.equal(resetCalls.length, 1, 'reset POST sent');
  assert.equal(onDisk.has(id), false, 'launch file reset');
  assert.equal(conflict(), false, 'no conflict after reset');
  assert.match(command(), /^strata\.exe /, 'reset reloads the selected Strata engine');
  await params.actions['params-save-start'](btn());
  assert.equal(saveCalls.length, 1, 'save and start saves once');
  assert.equal(saveCalls[0].file.engine, 'strata', 'recreated file uses the selected engine');
  const starts = calls.filter(([c]) => c === 'instance_start');
  assert.equal(starts.length, 1, 'one start request');
  assert.equal(starts[0][1]?.engine, 'strata', 'start uses the selected engine');
});

test('Strata GGUF switch keeps drafting off and still drops values Strata does not honor', async () => {
  await open({ diskExtra: {
    engine: 'polystrata', tuning: { drafting: 'off', threads: 8, cache_type: 'nvfp4' },
  }, engine: 'strata' });
  await params.actions['params-engine-switch']();
  lacks('Speculative decoding = off', 'honored drafting opt-out is not listed as dropped');
  has('Conversation cache precision = nvfp4', 'rejected cache precision is listed as dropped');
  has('CPU threads = 8', 'unsupported threads are listed as dropped');
  await params.actions['params-save'](btn());
  assert.equal(saveCalls.length, 1);
  assert.equal(saveCalls[0].file.tuning?.drafting, 'off', 'drafting off survives the switch');
  assert.ok(!('cache_type' in (saveCalls[0].file.tuning || {})));
  assert.ok(!('threads' in (saveCalls[0].file.tuning || {})));
});

test('Revert keeps every write entry non-writable while its catalog is pending and restores the conflict', async () => {
  const { id, before } = await open({ diskExtra: {
    context: 8192,
    tuning: { cache_type: 'nvfp4', conversation_cache_mib: 'auto', vram_reserve_mib: 1024, threads: 8, drafting: 'off' },
    extra_args: ['--temp', '0.7'],
  }, engine: 'strata' });
  assert.equal(conflict(), true);
  await params.actions['params-engine-switch']();
  assert.equal(switchNote(), true, 'switched Strata draft is ready');
  assert.match(command(), /^strata\.exe /);
  const catalogsBefore = hubCalls.filter((r) => r.path === '/params/catalog').length;
  let release;
  catalogGate = new Promise((resolve) => { release = resolve; });
  const reverting = params.actions['params-revert']();
  await waitForCatalog(catalogsBefore, 'Revert is waiting for the PolyStrata catalog');
  assert.equal(html().includes('id="params-save"'), true, 'the old draft view still has its Save button before any re-render');
  profName.value = 'revert-pending-profile';
  await params.actions['params-save'](btn());
  await params.actions['params-save-start'](btn());
  await params.actions['params-save-profile'](btn());
  await params.actions['params-reset']();
  await params.actions['params-force-save'](btn());
  await params.actions['params-engine-keep']();
  await params.actions['params-engine-back']();
  await params.actions['params-engine-switch']();
  profName.value = '';
  assert.equal(writes.length, 0, 'zero launch-file POSTs while Revert waits');
  assert.equal(saveCalls.length, 0, 'no /models/params POST while Revert waits');
  assert.equal(settingsWrites.length, 0, 'no profile/settings write while Revert waits');
  assert.equal(resetCalls.length, 0, 'no reset POST while Revert waits');
  assert.equal(calls.filter(([c]) => ['instance_start', 'instance_switch', 'instance_stop', 'prepare_run'].includes(c)).length, 0, 'no start/switch/stop/run while Revert waits');
  assert.equal(diskJson(onDisk.get(id)), before, 'saved launch file is unchanged while Revert waits');
  await params.render();
  assert.equal(conflict(), true, 'the conflict prompt returns while Revert waits');
  assert.ok(!html().includes('id="params-save"'), 'no Save control while Revert waits');
  assert.match(html(), /data-action="params-engine-keep"[^>]*disabled/, 'Keep is disabled while Revert waits');
  assert.match(html(), /data-action="params-engine-switch"[^>]*disabled/, 'Switch is disabled while Revert waits');
  release();
  await reverting;
  assert.equal(conflict(), true, 'Revert completes to the original conflict prompt');
  assert.equal(diskJson(onDisk.get(id)), before, 'the launch file is unchanged after Revert');
  assert.equal(writes.length, 0, 'Revert itself wrote nothing');
  await params.actions['params-save'](btn());
  await params.actions['params-save-start'](btn());
  await params.actions['params-save-profile'](btn());
  assert.equal(writes.length, 0, 'the restored conflict still refuses every write');
  assert.equal(resetCalls.length, 0, 'the restored conflict still refuses Reset');
});

test('Revert catalog failure stays non-writable and restores the conflict prompt without writes', async () => {
  const { id, before } = await open({ diskExtra: {
    context: 8192, tuning: { conversation_cache_mib: 'auto', threads: 8 }, extra_args: ['--temp', '0.7'],
  }, engine: 'strata' });
  await params.actions['params-engine-switch']();
  const catalogsBefore = hubCalls.filter((r) => r.path === '/params/catalog').length;
  let rejectGate;
  catalogGate = new Promise((_, reject) => { rejectGate = reject; });
  const reverting = params.actions['params-revert']();
  await waitForCatalog(catalogsBefore, 'Revert is waiting for the PolyStrata catalog');
  profName.value = 'revert-failure-profile';
  await params.actions['params-save'](btn());
  await params.actions['params-save-start'](btn());
  await params.actions['params-save-profile'](btn());
  profName.value = '';
  assert.equal(writes.length, 0, 'zero launch-file POSTs before Revert catalog failure');
  assert.equal(saveCalls.length, 0, 'no /models/params POST before Revert catalog failure');
  assert.equal(settingsWrites.length, 0, 'no profile/settings write before Revert catalog failure');
  assert.equal(calls.filter(([c]) => c === 'instance_start').length, 0, 'nothing started before Revert catalog failure');
  rejectGate(new Error('catalog unavailable'));
  await reverting;
  assert.equal(conflict(), true, 'Revert catalog failure still returns to the conflict prompt');
  assert.equal(diskJson(onDisk.get(id)), before, 'the launch file is unchanged after Revert catalog failure');
  assert.equal(writes.length, 0, 'Revert catalog failure wrote nothing');
  await params.actions['params-save'](btn());
  await params.actions['params-save-start'](btn());
  await params.actions['params-save-profile'](btn());
  assert.equal(writes.length, 0, 'the restored conflict refuses every write after the catalog failure');
});

test('cancelling Revert leaves the switched draft, snapshot and file unchanged', async () => {
  const { id, before } = await open({ diskExtra: { tuning: { conversation_cache_mib: 'auto', threads: 8 } }, engine: 'strata' });
  await params.actions['params-engine-switch']();
  await typeContext(2048);
  const draftHtml = html();
  const catalogsBefore = hubCalls.filter((r) => r.path === '/params/catalog').length;
  confirmResult = 'cancel';
  await params.actions['params-revert']();
  confirmResult = 'ok';
  assert.equal(html(), draftHtml, 'cancel leaves the switched draft page unchanged');
  assert.equal(conflict(), false, 'cancel keeps the switched draft');
  assert.equal(switchNote(), true, 'cancel keeps the switch notice');
  assert.match(command(), /^strata\.exe /, 'cancel keeps the Strata draft');
  assert.match(html(), /id="ctx-num"[^>]*value="2048"/, 'cancel keeps the unsaved edit');
  has(EN['tuning.unsaved_changes'], 'the draft is still unsaved after cancel');
  assert.equal(hubCalls.filter((r) => r.path === '/params/catalog').length, catalogsBefore, 'cancel does not request a catalog');
  assert.equal(writes.length, 0, 'cancel writes nothing');
  assert.equal(diskJson(onDisk.get(id)), before, 'cancel leaves the launch file unchanged');
});

test('a stale Revert response after the same model reloads leaves the newer pending switch untouched', async () => {
  await open({ diskExtra: {
    context: 8192, tuning: { conversation_cache_mib: 'auto', threads: 8 }, extra_args: ['--temp', '0.7'],
  }, engine: 'strata' });
  await params.actions['params-engine-switch']();
  const catalogsBeforeRevert = hubCalls.filter((r) => r.path === '/params/catalog').length;
  let releaseRevert;
  catalogGate = new Promise((resolve) => { releaseRevert = resolve; });
  const reverting = params.actions['params-revert']();
  await waitForCatalog(catalogsBeforeRevert, 'Revert is waiting for the PolyStrata catalog');
  await params.actions['params-reload']();
  assert.equal(conflict(), true, 'same-model reload returns to the conflict prompt');
  const catalogsBeforeSwitch = hubCalls.filter((r) => r.path === '/params/catalog').length;
  let releaseSwitch;
  catalogGate = new Promise((resolve) => { releaseSwitch = resolve; });
  const switching = params.actions['params-engine-switch']();
  await waitForCatalog(catalogsBeforeSwitch, 'the newer switch is waiting for its Strata catalog');
  await params.render();
  assert.match(html(), /data-action="params-engine-switch"[^>]*disabled/, 'the newer switch is pending');
  const pendingHtml = html();
  releaseRevert();
  await reverting;
  assert.equal(html(), pendingHtml, 'stale Revert did not change the newer pending view');
  assert.equal(conflict(), true, 'the newer conflict prompt is still up');
  assert.match(html(), /data-action="params-engine-switch"[^>]*disabled/, 'the newer switch is still pending');
  const catalogsAfterRevert = hubCalls.filter((r) => r.path === '/params/catalog').length;
  await params.actions['params-engine-switch']();
  assert.equal(hubCalls.filter((r) => r.path === '/params/catalog').length, catalogsAfterRevert, 'a stale click cannot start a second switch while the newer one is pending');
  profName.value = 'same-model-pending-profile';
  await params.actions['params-save'](btn());
  await params.actions['params-save-start'](btn());
  await params.actions['params-save-profile'](btn());
  profName.value = '';
  assert.equal(writes.length, 0, 'zero writes while the newer switch is pending');
  assert.equal(settingsWrites.length, 0, 'no settings write while the newer switch is pending');
  assert.equal(calls.filter(([c]) => c === 'instance_start').length, 0, 'nothing started while the newer switch is pending');
  releaseSwitch();
  await switching;
  assert.equal(conflict(), false, 'the newer switch completes after its own catalog');
  assert.equal(switchNote(), true, 'the newer switch builds its draft');
  assert.match(command(), /^strata\.exe /, 'the newer switch keeps the selected Strata engine');
});

test('a stale Revert response after another model opens and switches draft leaves the newer draft untouched', async () => {
  await open({ diskExtra: {
    context: 8192, tuning: { conversation_cache_mib: 'auto', threads: 8 }, extra_args: ['--temp', '0.7'],
  }, engine: 'strata', name: 'revert-race-a.gguf' });
  await params.actions['params-engine-switch']();
  const catalogsBefore = hubCalls.filter((r) => r.path === '/params/catalog').length;
  let releaseRevert;
  catalogGate = new Promise((resolve) => { releaseRevert = resolve; });
  const reverting = params.actions['params-revert']();
  await waitForCatalog(catalogsBefore, 'model A Revert is waiting for its catalog');
  const b = await open({
    diskExtra: { context: 4096, tuning: { conversation_cache_mib: 'auto', threads: 4 }, extra_args: ['--temp', '0.3'] },
    engine: 'strata', name: 'revert-race-b.gguf',
  });
  await params.actions['params-engine-switch']();
  await typeContext(2048);
  assert.equal(conflict(), false, 'model B shows its switched draft');
  assert.equal(switchNote(), true, 'model B switch notice is drawn');
  assert.match(command(), /^strata\.exe /, 'model B draft is Strata');
  assert.match(html(), /id="ctx-num"[^>]*value="2048"/, 'model B keeps its unsaved context edit');
  has(EN['tuning.unsaved_changes'], 'model B draft is unsaved');
  const bHtml = html();
  const bBefore = diskJson(onDisk.get(b.id));
  releaseRevert();
  await reverting;
  assert.equal(html(), bHtml, 'stale model A Revert did not change model B rendered state');
  assert.equal(conflict(), false, 'stale model A Revert did not bring a conflict to model B');
  assert.equal(switchNote(), true, 'stale model A Revert did not clear model B switch notice');
  assert.match(command(), /^strata\.exe /, 'stale model A Revert did not change model B engine');
  assert.match(html(), /id="ctx-num"[^>]*value="2048"/, 'model B unsaved context edit stays');
  has(EN['tuning.unsaved_changes'], 'model B draft stays unsaved');
  assert.equal(diskJson(onDisk.get(b.id)), bBefore, 'model B launch file is unchanged');
  assert.equal(writes.length, 0, 'stale model A Revert wrote nothing');
  assert.equal(saveCalls.length, 0, 'stale model A Revert POSTed no params');
  assert.equal(settingsWrites.length, 0, 'stale model A Revert wrote no settings');
  assert.equal(calls.filter(([c]) => c === 'instance_start').length, 0, 'stale model A Revert started nothing');
  await params.actions['params-save'](btn());
  assert.equal(saveCalls.length, 1, 'model B explicit Save writes once');
  assert.equal(saveCalls[0].file.model, b.id);
  assert.equal(saveCalls[0].file.engine, 'strata');
  assert.equal(saveCalls[0].file.context, 2048, 'model B saves its edited context');
  assert.deepEqual(saveCalls[0].file.extra_args || [], [], 'model B draft still drops the old raw args');
});

test('a stale Revert response does not clear another model\'s pending engine switch', async () => {
  await open({ diskExtra: {
    context: 8192, tuning: { conversation_cache_mib: 'auto', threads: 8 },
  }, engine: 'strata', name: 'revert-pending-a.gguf' });
  await params.actions['params-engine-switch']();
  const catalogsBefore = hubCalls.filter((r) => r.path === '/params/catalog').length;
  let releaseRevert;
  catalogGate = new Promise((resolve) => { releaseRevert = resolve; });
  const reverting = params.actions['params-revert']();
  await waitForCatalog(catalogsBefore, 'model A Revert is waiting');
  await open({ diskExtra: {
    context: 4096, tuning: { conversation_cache_mib: 'auto', threads: 4 },
  }, engine: 'strata', name: 'revert-pending-b.gguf' });
  const catalogsBeforeSwitch = hubCalls.filter((r) => r.path === '/params/catalog').length;
  let releaseSwitch;
  catalogGate = new Promise((resolve) => { releaseSwitch = resolve; });
  const switching = params.actions['params-engine-switch']();
  await waitForCatalog(catalogsBeforeSwitch, 'model B switch is waiting');
  await params.render();
  assert.match(html(), /data-action="params-engine-switch"[^>]*disabled/, 'model B switch is pending');
  const pendingHtml = html();
  releaseRevert();
  await reverting;
  assert.equal(html(), pendingHtml, 'stale model A Revert did not change model B pending view');
  assert.equal(conflict(), true, 'model B conflict prompt is still up');
  assert.match(html(), /data-action="params-engine-switch"[^>]*disabled/, 'model B switch is still pending');
  const catalogCount = hubCalls.filter((r) => r.path === '/params/catalog').length;
  await params.actions['params-engine-switch']();
  assert.equal(hubCalls.filter((r) => r.path === '/params/catalog').length, catalogCount, 'a stale click cannot start another switch');
  profName.value = 'pending-b-profile';
  await params.actions['params-save'](btn());
  await params.actions['params-save-start'](btn());
  await params.actions['params-save-profile'](btn());
  profName.value = '';
  assert.equal(writes.length, 0, 'zero writes while model B switch pending');
  assert.equal(settingsWrites.length, 0, 'no settings write while model B switch pending');
  assert.equal(calls.filter(([c]) => c === 'instance_start').length, 0, 'nothing started while model B switch pending');
  releaseSwitch();
  await switching;
  assert.equal(conflict(), false, 'model B switch finishes after its catalog');
  assert.equal(switchNote(), true, 'model B switched draft is drawn');
  assert.match(command(), /^strata\.exe /, 'model B draft is Strata');
});

test('extra arguments conflicting with a control block Save but leave launch-file Reset available and reset clears it', async () => {
  const { id, before } = await open({ diskExtra: {
    engine: 'strata', context: 8192, extra_args: ['-c', '8192'],
  }, engine: 'strata' });
  has('id="params-raw-conflict"', 'the raw conflict notice is drawn');
  const resetBtn = html().match(/<button[^>]*data-action="params-reset"[^>]*>/);
  const saveBtn = html().match(/<button[^>]*id="params-save"[^>]*>/);
  assert.ok(resetBtn && saveBtn, 'both controls are drawn');
  assert.match(saveBtn[0], /aria-disabled="true"/, 'Save stays blocked by the raw conflict');
  assert.ok(!/aria-disabled="true"/.test(resetBtn[0]), 'Reset is not disabled by the raw conflict');
  assert.equal(diskJson(onDisk.get(id)), before, 'opening with a raw conflict writes nothing');
  await params.actions['params-reset']();
  assert.equal(resetCalls.length, 1, 'Reset POST sent');
  assert.equal(onDisk.has(id), false, 'launch file removed');
  lacks('id="params-raw-conflict"', 'the raw conflict is cleared with the file');
  assert.match(command(), /^strata\.exe /, 'the selected engine is loaded after reset');
  assert.equal(writes.length, 0, 'reset does not write a launch file');
  assert.equal(settingsWrites.length, 0, 'reset does not rewrite the selection');
  assert.equal(calls.filter(([c]) => c === 'instance_start').length, 0, 'reset does not start anything');
});

test('Reset stays disabled while Keep waits for its catalog', async () => {
  const { id, before } = await open({ diskExtra: {
    engine: 'polystrata', context: 8192, tuning: { drafting: 'off' },
  }, engine: 'strata' });
  assert.equal(conflict(), true);
  const catalogsBefore = hubCalls.filter((r) => r.path === '/params/catalog').length;
  let release;
  catalogGate = new Promise((resolve) => { release = resolve; });
  const keeping = params.actions['params-engine-keep']();
  for (let i = 0; i < 50 && hubCalls.filter((r) => r.path === '/params/catalog').length <= catalogsBefore; i++) await new Promise((r) => setImmediate(r));
  assert.ok(hubCalls.filter((r) => r.path === '/params/catalog').length > catalogsBefore, 'Keep catalog is waiting');
  await params.render();
  const resetBtn = html().match(/<button[^>]*data-action="params-reset"[^>]*>/);
  assert.ok(resetBtn, 'the normal page is drawn while Keep waits');
  assert.match(resetBtn[0], /aria-disabled="true"/, 'Reset is disabled while the switch catalog is pending');
  await params.actions['params-reset']();
  assert.equal(resetCalls.length, 0, 'Reset action refuses while Keep waits');
  release();
  await keeping;
  assert.equal(diskJson(onDisk.get(id)), before, 'the launch file is unchanged after pending Keep');
});
