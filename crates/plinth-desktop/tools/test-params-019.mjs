// Issue #219: the per-model launch editor reads and writes `<data dir>/params/<model id>.launch.json`, refuses a save
// when the file changed outside Plinth, and never lets a raw flag and a structured control claim the same option.
//
// The real modules run in Node (a temp copy, window.__TAURI__ stubbed, the way test-model-files.mjs loads them); the
// management routes the page uses (/models/params, /params/catalog, /models/fit) are answered by the stub.
// Run: node --test tools/test-params-019.mjs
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
const clipboardWrites = [];
const clipboardFallbacks = [];
Object.defineProperty(globalThis, 'navigator', {
  value: { platform: 'Win32', clipboard: { writeText: async (text) => { clipboardWrites.push(String(text)); } } },
  configurable: true,
});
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
// the one text field the actions read through `$('#id')`: the profile name. Everything else stays absent, so the
// extra-arguments parser (which `extraOk` would consult) is not entered by a save this test drives.
const profName = { value: '' };
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener() {},
  // The page's own element for `[data-view=params]`, the toast host, and nothing else: `$('#p-extra_args')` must be
  // absent so the extra-arguments parser is not consulted on a save this test drives.
  querySelector: (s) => (s.startsWith('[data-view=') ? viewEl : s === '#toasts' ? toasts : s === '#params-prof-name' ? profName : s === '#dlg-confirm' ? dialog : s.startsWith('#dc-') ? fakeEl() : null),
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  execCommand: (cmd) => { clipboardFallbacks.push(String(cmd)); return true; },
  body: fakeEl(),
  getElementById: () => null,
};
globalThis.location = { hash: '#/models/downloaded' };

const REPO = 'Qwen/Qwen3-8B-GGUF';
const REV = 'main';
// One file per scenario: the screen loads a model's file once and keeps it, so every test opens a model it alone uses.
const FILES = ['Qwen3-8B-Q2_K.gguf', 'Qwen3-8B-Q3_K_S.gguf', 'Qwen3-8B-Q4_K_M.gguf', 'Qwen3-8B-Q5_K_M.gguf', 'Qwen3-8B-Q6_K.gguf', 'Qwen3-8B-Q8_0.gguf', 'Qwen3-8B-IQ4_XS.gguf', 'Qwen3-8B-Q4_0.gguf', 'Qwen3-8B-Q5_0.gguf', 'Qwen3-8B-Build-A.gguf', 'Qwen3-8B-Build-B.gguf', 'Qwen3-8B-Build-C.gguf', 'Qwen3-8B-Build-D.gguf', 'Qwen3-8B-Build-E.gguf', 'Qwen3-8B-Build-F.gguf', 'Qwen3-8B-Build-G.gguf', 'Qwen3-8B-Build-H.gguf', 'Qwen3-8B-Build-I.gguf'];
const ID = (f) => `${REPO}/${REV}/${f}`;
const launchPath = (f) => `C:\\Users\\pc\\AppData\\Roaming\\Plinth\\params\\Qwen\\Qwen3-8B-GGUF\\main\\${f}.launch.json`;

// What the page reads from disk (GET), and every write it really made (POST). A conflict stub answers 409 and leaves
// `onDisk`/`writes` untouched, so "nothing was written" is checkable.
const onDisk = new Map();
let broken = null;
let decision = false;
const dialog = fakeEl({ innerHTML: 'Confirm', addEventListener(type, cb) {
  if (type === 'close') queueMicrotask(() => { dialog.returnValue = decision ? 'ok' : ''; dialog.open = false; cb(); });
} });
const writes = [];
const saveCalls = [];
const profilePosts = [];
const savedProfiles = new Map(); // library id -> [{ name }] the backend holds
let profilesUnreadable = false;
let conflictWith = null;
let version = 0;

const launchFile = (id, extra = {}) => ({ schemaVersion: 1, model: id, engine: 'llama_cpp', preset: 'balanced', ...extra });
const fingerprint = () => ({ identity: 'fixture', mtime_ms: 1000 + ++version, size: 100 + version, sha256: `sha-${version}` });

// What `/params/catalog` says llama.cpp really has, in the shape the backend answers (crates/plinth-engines/src/params.rs):
// `label`/`description` are i18n keys, so both languages draw the same controls in the same groups.
const spec = (key, group, label, why, extra = {}) => ({ key, group, kind: 'text', advanced: false, label, description: why, unit: 'none', default: null, options: [], requires_restart: true, engines: ['llama_cpp'], formats: ['gguf'], supported: true, why_not: null, ...extra });
const CATALOG = [
  spec('context', 'basics', 'params.context', 'params.context_why', { kind: 'number' }),
  spec('preset', 'basics', 'params.preset', 'params.preset_why', { kind: 'enum' }),
  spec('gpu_layers', 'memory', 'params.gpu_layers', 'params.gpu_layers_why', { kind: 'number' }),
  spec('alias', 'basics', 'params.alias', 'params.alias_why'),
  spec('tuning.devices', 'speed', 'params.devices', 'params.devices_why', { kind: 'cards' }),
  spec('tuning.cache_type', 'speed', 'params.cache_type', 'params.cache_type_why', { kind: 'enum', options: ['f16', 'q8_0', 'q4_0'] }),
  spec('tuning.flash_attn', 'speed', 'params.flash_attn', 'params.flash_attn_why', { kind: 'bool' }),
  spec('tuning.batch', 'speed', 'params.batch', 'params.batch_why', { kind: 'enum', options: ['128', '256', '512', '1024', '2048'], unit: 'tokens' }),
  spec('tuning.threads', 'speed', 'params.threads', 'params.threads_why', { kind: 'number' }),
  // An option llama.cpp has no counterpart for: the page draws it disabled and says why, and never invents a flag.
  spec('tuning.projector_on_cpu', 'advanced', 'params.projector_on_cpu', 'params.projector_on_cpu_why', { kind: 'bool', supported: false, why_not: 'engine_no_option' }),
  spec('extra_args', 'advanced', 'params.extra_args', 'params.extra_args_why', { kind: 'raw', engines: ['llama_cpp', 'strata', 'polystrata', 'basalt'] }),
];

const calls = [];
globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args?.req;
      calls.push([cmd, req]);
      switch (cmd) {
        case 'settings_get': return { presets: {}, current_model: null, library_files: {} };
        case 'hub_search': return [{ repo: String(req?.query || '').split('@')[0], engines: ['llama_cpp'], name: 'model' }];
        case 'library': return [];
        case 'download_cancel': return null;
        case 'settings_set': return req?.patch || {};
        case 'hub_probe': return { layers: 32, ctx_train: 32768, kv_heads: 8, head_dim: 64 };
        case 'hub_call': {
          const { method, path: p } = req;
          if (p === '/models') return { status: 200, body: { data: [] } };
          if (p === '/params/catalog') return { status: 200, body: { schemaVersion: 1, engine: 'llama_cpp', native: false, owned_flags: ['-m', '--model', '--host', '--port', '-a', '--alias', '--embedding', '--embeddings', '-ot', '--override-tensor', '-mm', '--mmproj', '--mmproj-auto', '--no-mmproj', '--no-mmproj-auto', '-md', '--model-draft', '--spec-draft-model', '--webui', '--ui', '--no-webui', '--no-ui'], params: CATALOG } };
          if (p === '/models/fit') return { status: 200, body: { fits: true, estimated: true, need_vram_bytes: 8e9, need_ram_bytes: 2e9, offload: 'All on the GPU' } };
          if (p === '/models/settings' && method === 'GET') {
            if (profilesUnreadable) return { status: 500, body: { error: { code: 'internal', params: { detail: 'the store did not answer' }, message: 'the store did not answer' } } };
            const id = decodeURIComponent((req.query.match(/model=(.*)$/) || [])[1] || '');
            return { status: 200, body: { model: id, settings: { profiles: savedProfiles.get(id) || [] } } };
          }
          if (p === '/models/profiles' && method === 'POST') {
            profilePosts.push(req.body);
            const list = savedProfiles.get(req.body.model) || [];
            savedProfiles.set(req.body.model, [...list.filter((x) => x.name !== req.body.profile.name), { name: req.body.profile.name }]);
            return { status: 200, body: { model: req.body.model, settings: { profiles: savedProfiles.get(req.body.model) } } };
          }
          if (p.startsWith('/models/params') && broken) {
            if (!req.body?.recover || broken.reject) return { status: 422, body: { error: { code: 'params_file_invalid', params: broken } } };
            writes.push(req.body);
            if (req.body.file) onDisk.set(req.body.model, req.body.file);
            else onDisk.delete(req.body.model);
            broken = null;
            return { status: 200, body: { backup: 'fixture.json.bak' } };
          }
          if (p === '/models/params' && method === 'GET') {
            const id = decodeURIComponent((req.query.match(/model=(.*)$/) || [])[1] || '');
            const file = onDisk.get(id) || null;
            return { status: 200, body: { model: id, path: launchPath(id.split('/').pop()), exists: !!file, file, fingerprint: file ? fingerprint() : null } };
          }
          if (p === '/models/params' && method === 'POST') {
            saveCalls.push(req.body);
            if (conflictWith) {
              const disk = conflictWith;
              return { status: 409, body: { error: { code: 'params_file_conflict', params: { path: launchPath(req.body.model.split('/').pop()), disk }, message: 'the file changed outside Plinth' } } };
            }
            onDisk.set(req.body.model, req.body.file);
            writes.push(req.body);
            return { status: 200, body: { model: req.body.model, path: launchPath(req.body.model.split('/').pop()), exists: true, file: req.body.file, fingerprint: fingerprint() } };
          }
          return { status: 200, body: {} };
        }
        default: return {};
      }
    },
  },
  event: { listen: async () => {} },
};

// The real modules from a temp copy, so their relative imports resolve.
const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-params-'));
cpSync(js, dir, { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const file = (n) => new URL(`file:///${path.join(dir, n).replace(/\\/g, '/')}`);
const I = await import(file('i18n.js'));
I.setCatalogs({ en: EN, 'zh-CN': ZH });
I.setLanguage('en');
const store = await import(file('store.js'));
const hub = await import(file('hub.js'));
const params = await import(file(path.join('screens', 'params.js')));
const { S } = store;

const ROW = {
  id: `${REPO}@${REV}`, repo: REPO, name: 'Qwen3-8B', revision: REV, path: 'X:\\models\\Qwen3-8B', size_gb: 20, source: 'download',
  files: FILES.map((name) => ({ id: ID(name), name, size_gb: 5, kind: 'model', hash_state: 'ok' })),
};
const btn = () => ({ classList: { add() {}, remove() {} }, dataset: {}, addEventListener() {} });

/** Open the editor for one library id, with the library, the app's current selection and the running instance the
 *  test gives it. Everything the page is allowed to do is read through the stub above. */
async function openAt(id, { disk = null, hash = null, rows = [ROW], current = null, instance = { state: 'stopped' }, cards = null } = {}) {
  if (disk) onDisk.set(id, disk);
  conflictWith = null;
  saveCalls.length = 0;
  writes.length = 0;
  profilePosts.length = 0;
  calls.length = 0;
  viewEl.innerHTML = '';
  S.library = rows;
  S.cards = cards ? new Map(cards) : new Map([[REPO, { engines: ['llama_cpp'] }]]);
  S.current = current;
  S.instance = instance;
  location.hash = hash || `#/models/params/${encodeURIComponent(id)}`;
  await params.render();
  return id;
}

/** Open the editor for one file of the first seeded library row. */
async function open(f, opts = {}) {
  const id = ID(f);
  const st = opts.state || (opts.running ? 'running' : 'stopped');
  return openAt(id, {
    ...opts,
    rows: opts.rows || [ROW],
    current: opts.current || { repo: REPO, file: f, engine: 'llama_cpp', revision: REV },
    instance: st === 'stopped'
      ? { state: 'stopped' }
      : { state: st, repo: REPO, file: f, engine: 'llama_cpp', port: 18081 },
  });
}
/** How many times one Rust command was asked for. */
const cmds = (name) => calls.filter(([c]) => c === name).length;
const html = () => viewEl.innerHTML;
const has = (needle, label) => assert.ok(html().includes(needle), `${label}: expected ${JSON.stringify(needle)} in the page`);
const lacks = (needle, label) => assert.ok(!html().includes(needle), `${label}: ${JSON.stringify(needle)} must not be on the page`);
/** The sentence the bottom bar carries, exactly as drawn. */
const barText = () => (html().match(/id="params-bar-state">([^<]*)</) || [])[1] || '';
const EN_BAR = (key, port) => EN[key].replace('{port}', String(port));
const primary = () => (html().match(/class="btn btn-primary"[^>]*data-action="(\w*(?:-\w+)*)"/) || [])[1] || '';
const hasAction = (a) => html().includes(`data-action="${a}"`);
/** A field the page will take for its own: `onInput` only accepts a target the view contains. */
const field = (props) => { const box = { dataset: {}, classList: { add() {}, remove() {}, contains: () => false }, ...props }; viewEl.contains = (x) => x === box; return box; };
const deviceSelect = () => (html().match(/<select class="input" id="p-devices-mode"[^>]*>([\s\S]*?)<\/select>/) || [])[1] || '';
const selectedDevice = () => deviceSelect().match(/<option value="([^"]*)" selected/)?.[1] ?? null;
const pickedDevices = () => [...html().matchAll(/<input type="checkbox" data-p="devices" value="(\d+)" checked/g)].map((m) => Number(m[1]));

test('saved device choices stay selected through save and reentry, including simulated multiple cards', async () => {
  S.hw = { gpus: [
    { name: 'Synthetic card A', engine_index: 0, vram_gb: 8 },
    { name: 'Synthetic card B', engine_index: 1, vram_gb: 8 },
    { name: 'Synthetic card C', engine_index: 2, vram_gb: 8 },
  ] };
  const cases = [
    { devices: 'cpu', mode: 'cpu', picked: [] },
    { devices: '', mode: '', picked: [] },
    { devices: [0, 2], mode: 'chosen', picked: [0, 2] },
  ];
  for (const [i, c] of cases.entries()) {
    const f = FILES[i];
    const disk = launchFile(ID(f), { context: 4096, tuning: c.devices === '' ? {} : { devices: c.devices } });
    await open(f, { disk });
    assert.equal(selectedDevice(), c.mode, `saved ${JSON.stringify(c.devices)} is drawn as itself`);
    assert.deepEqual(pickedDevices(), c.picked, 'exactly the saved synthetic cards are ticked');
    await params.actions['params-save'](btn());
    assert.equal(saveCalls.length, 1, 'an unchanged page can be saved directly');
    assert.deepEqual(saveCalls[0].file.tuning?.devices, c.devices === '' ? undefined : c.devices, 'a direct save does not drop or change the device value');
    await params.actions['params-reload']();
    assert.equal(selectedDevice(), c.mode, 'rereading the saved file keeps the same mode');
    assert.deepEqual(pickedDevices(), c.picked, 'rereading keeps the same cards');
    S.instance = { state: 'running', repo: REPO, file: f, engine: 'llama_cpp', port: 18081 };
    await params.render();
    assert.equal(selectedDevice(), c.mode, 'reentry while running keeps the same mode');
  }

  const f = FILES[3];
  await open(f, { disk: launchFile(ID(f), { context: 4096 }) });
  params.onInput({ target: field({ id: 'p-devices-mode', value: 'cpu' }) });
  assert.equal(selectedDevice(), 'cpu', 'choosing Processor only is not redrawn as Automatic');
  assert.match(html(), /-ngl 0/, 'the preview still records the explicit CPU choice');
  await params.actions['params-save'](btn());
  assert.equal(saveCalls[0].file.tuning.devices, 'cpu');
  await params.actions['params-reload']();
  assert.equal(selectedDevice(), 'cpu', 'the newly saved CPU choice survives a reopen');

  I.setLanguage('zh-CN');
  try {
    await open(f, { disk: launchFile(ID(f), { context: 4096, tuning: { devices: [0, 2] } }) });
    await params.actions['params-reload']();
    assert.equal(selectedDevice(), 'chosen', 'Chinese draws the same explicit cards');
    assert.ok(deviceSelect().includes(ZH['params.device_chosen']), 'the selected mode uses the Chinese catalog');
    assert.deepEqual(pickedDevices(), [0, 2]);
  } finally { I.setLanguage('en'); }
});

test('the deep link names one model, and the page draws that model\'s file and command', async () => {
  const f = FILES[0];
  assert.equal(params.pathOf(ID(f)), `models/params/${encodeURIComponent(ID(f))}`, 'the editor writes its own address, with the id URL-encoded');
  await open(f, { disk: launchFile(ID(f), { context: 8192, gpu_layers: 28, tuning: { cache_type: 'q8_0', flash_attn: true, batch: 256, devices: [0] }, extra_args: ['--temp', '0.7'] }) });
  const gets = calls.filter(([cmd, req]) => cmd === 'hub_call' && req.path === '/models/params' && req.method === 'GET');
  assert.equal(gets.length, 1, 'exactly one read of the launch file');
  assert.equal(decodeURIComponent(gets[0][1].query.match(/model=(.*)$/)[1]), ID(f), 'the read names the model in the link');
  has(launchPath(f), 'the file card names the path on disk');
  has('id="params-path"', 'the path has its own line on the page');
  has('-c 8192', 'the command preview uses the context in the file');
  has('--temp 0.7', 'the extra arguments are shown as the person wrote them');
  assert.match(html(), /class="badge sage" id="params-dirty">/, 'a file that matches the page is not "unsaved"');
  has(EN['params.file_current'], 'the save bar says the file matches this page');
  lacks('id="params-conflict"', 'a file nobody else touched is not a conflict');
  lacks('id="params-raw-conflict"', 'and there is no raw flag duplicating a control');
  has(EN['params.context'], 'the catalog\'s own label for the context control');
});

test('a save sends the fingerprint it read, and leaves unset fields out of the file', async () => {
  const f = FILES[1];
  await open(f, { disk: launchFile(ID(f), { context: 8192 }) });
  await params.actions['params-save'](btn());
  const sent = saveCalls[0];
  assert.equal(sent.model, ID(f), 'the save names the model');
  assert.ok(sent.expected?.sha256, 'the save sends the fingerprint the read answered with');
  const out = sent.file;
  assert.equal(out.schemaVersion, 1, 'the file carries its schema version');
  assert.equal(out.model, ID(f), 'the file names the model it belongs to');
  assert.equal(out.engine, 'llama_cpp');
  assert.equal(out.context, 8192, 'a set value is written');
  assert.ok(!('tuning' in out), 'a tuning field nobody set is omitted, never written as 0');
  assert.ok(!('gpu_layers' in out), 'the default layer count is omitted');
  assert.equal(out.alias, null, 'an empty alias is null, not ""');
  assert.ok(!('batch' in out), 'nothing invented the batch size');
  assert.equal(writes.length, 1, 'the matching fingerprint was accepted');
  lacks('id="params-conflict"', 'a matching fingerprint is not a conflict');
});

test('a file changed outside Plinth is a conflict: nothing is written, and the page offers the three choices', async () => {
  const f = FILES[2];
  await open(f, { disk: launchFile(ID(f), { context: 8192 }) });
  // Someone edits the file outside Plinth after the page read it: it now sets another context and another temperature.
  const disk = { path: launchPath(f), file: launchFile(ID(f), { context: 4096, extra_args: ['--temp', '0.9'] }), fingerprint: fingerprint() };
  onDisk.set(ID(f), disk.file);
  conflictWith = disk;
  await params.actions['params-save'](btn());
  assert.equal(saveCalls.length, 1, 'the page tried exactly once');
  assert.equal(writes.length, 0, 'the refused save wrote nothing');
  has('id="params-conflict"', 'the conflict is on the page');
  has('data-action="params-use-disk"', 'it offers the disk version');
  has('data-action="params-force-save"', 'it offers to keep my version');
  has('data-action="params-conflict-cancel"', 'it offers cancel');
  assert.match(html(), /id="params-save"[\s\S]{0,150}?aria-disabled="true"/, 'saving is blocked while the conflict is open');
  // "Use the disk version" reads the file again, and the page then shows what is on disk.
  conflictWith = null;
  await params.actions['params-use-disk']();
  lacks('id="params-conflict"', 'the conflict is cleared once the disk version is taken');
  has('value="4096"', 'the context on the page is the disk one');
});

test('a raw inference flag and a control are one choice, and the raw value is the one kept', async () => {
  const f = FILES[3];
  await open(f, { disk: launchFile(ID(f), { context: 8192, extra_args: ['-c', '4096'] }) });
  has('id="params-raw-conflict"', 'the duplicate is reported, not silently kept');
  has('data-action="params-raw-drop" data-k="ctx"', 'the person can remove their raw flag');
  has('data-action="params-raw-use" data-k="ctx"', 'an inference flag is theirs to keep; the engine does not reserve it');
  assert.match(html(), /id="params-save"[\s\S]{0,150}?aria-disabled="true"/, 'saving is blocked while a raw flag and a control claim the same option');
  // Keep the raw flag: the control is cleared, and the file carries only the person's own value.
  params.actions['params-raw-use']({ dataset: { k: 'ctx' }, classList: { add() {}, remove() {} } });
  lacks('id="params-raw-conflict"', 'the conflict is gone after one side is chosen');
  await params.actions['params-save'](btn());
  assert.deepEqual(saveCalls[0].file.extra_args, ['-c', '4096'], 'the raw flag and its value are kept together');
  assert.equal(saveCalls[0].file.context, null, 'the control no longer claims the option');
});

test('an owned flag is blocked even without a control and removing an inline value preserves its neighbour', async () => {
  const f = FILES[4];
  await open(f, { disk: launchFile(ID(f), { extra_args: ['--alias=other', '--temp', '0.7'] }) });
  await params.actions['params-save'](btn());
  assert.equal(saveCalls.length, 0);
  params.actions['params-raw-drop']({ dataset: { k: 'alias' } });
  await params.actions['params-save'](btn());
  assert.deepEqual(saveCalls[0].file.extra_args, ['--temp', '0.7']);
});

test('the first screen holds the presets and the context length, and the file, reset and command are one labelled fold', async () => {
  const f = FILES[5];
  await open(f, { disk: launchFile(ID(f), { context: 8192 }) });
  // The controls card is the first card of the page, and its basics group is not folded: the two choices a person comes for.
  has('id="params-controls-card"', 'the controls card is the page\'s own card');
  has('data-group="basics"', 'the basics group is drawn open');
  has('id="ctx-num"', 'the context length is a control on that page');
  has('id="p-preset"', 'and so is the preset picker');
  has('long_context', 'with the common presets in it');
  // Everything that answers for the file is behind ONE summary that names it, never a card above the controls.
  const fold = html().split('id="params-file-fold"')[1] || '';
  has('id="params-file-fold"', 'the file, reset and command live in one fold');
  has('id="params-file-summary"', 'and that fold has a summary to open it from');
  has(EN['params.advanced_file'], 'the summary names what it holds');
  has(EN['params.advanced_file_note'], 'and says where the file is, how to reset it and what the command is');
  assert.ok(fold.includes('id="params-path"'), 'the JSON path sits inside the fold, not above the controls');
  assert.ok(fold.includes('data-action="params-reset"'), 'so does reset-to-defaults');
  assert.ok(fold.includes('id="h-cmd"'), 'so does the command preview');
  const beforeFold = html().split('id="params-file-fold"')[0];
  assert.ok(!beforeFold.includes('id="params-path"'), 'the path is not drawn before the fold');
  assert.ok(!beforeFold.includes('data-action="params-copy"'), 'and neither is the command copy');
});

test('when the model is running the bar never offers a second start, and saving is named for the next start', async () => {
  const f = FILES[5];
  // Clean: nothing unsaved, so the bar says so and carries no black action at all.
  await open(f, { disk: launchFile(ID(f), { context: 8192 }), hash: '#/prepare/config', state: 'running' });
  has('id="params-running"', 'the running note is on the page');
  has(EN_BAR('params.running_note_port', 18081), 'the note names the port the model serves on');
  has(EN_BAR('params.running_bar_clean', 18081), 'the bar says what state the running model is in');
  has('id="params-apply-note"', 'the "when changes apply" card has its own line');
  has(EN_BAR('params.running_apply', 18081), 'and says a stop and a start in the Studio is what applies the change');
  has('data-to="workspace"', "the restart/move is the person's own stop and start in the Studio, named there");
  has(EN['params.go_to_studio'], 'the link says where that is');
  assert.ok(!html().includes('data-to="instances"'), 'no link sends a launch-file restart to Instances');
  assert.ok(hasAction('params-save'), 'the save is still there');
  has(EN['params.save_for_next_start'], 'and it is named for the next start, not for starting');
  assert.ok(!primary(), 'no black primary action while the model is running and clean');
  lacks('data-action="params-save-start"', 'there is no Save and start to restart or duplicate the start');
  assert.ok(!/btn-primary"[^>]*data-action="params-save"/.test(html()), 'the save is not the black action either');
  // Dirty: the next-start save becomes the one to press, still never a start.
  await open(f, { disk: launchFile(ID(f), { context: 8192 }), state: 'running' });
  params.onInput({ target: field({ id: 'p-preset', value: 'long_context' }) });
  has(EN['params.running_bar_dirty'], 'a running model with unsaved changes says where they go');
  has('id="params-save"', 'the next-start save is enabled');
  assert.match(html(), /id="params-save"[^>]*>/, 'the save button is drawn');
  assert.ok(!/aria-disabled="true"[^>]*id="params-save"/.test(html()) && !/id="params-save"[^>]*aria-disabled="true"/.test(html()), 'and it is not blocked');
  lacks('data-action="params-save-start"', 'still no Save and start');
  // Starting counts as occupied too: a start in progress must not be duplicated from here.
  await open(f, { disk: launchFile(ID(f), { context: 8192 }), state: 'starting' });
  lacks('data-action="params-save-start"', 'a model that is starting is not started a second time');
  // And the start action itself refuses, from any caller: no engine is asked to start.
  const starts = calls.filter(([cmd]) => cmd === 'instance_start').length;
  await params.actions['params-save-start'](btn());
  assert.equal(calls.filter(([cmd]) => cmd === 'instance_start').length, starts, 'Save and start asked for no start while the model is running');
  has(EN['params.start_over_running'].replace('{port}', '18081'), 'and it says why, naming the port');
  assert.equal(saveCalls.length, 0, 'and it did not save either: the guard runs first');
});

test('a running model that is not dirty still offers no start, and a stopped one keeps Save and start', async () => {
  const f = FILES[5];
  await open(f, { disk: launchFile(ID(f), { context: 8192 }), state: 'stopped' });
  has('data-action="params-save-start"', 'a stopped model gets the one-press Save and start');
  assert.equal(primary(), 'params-save-start', 'and it is the black action');
  has(EN['params.restart_note'], 'the apply card explains the file/next-start rule');
  lacks('id="params-running"', 'no running note when nothing runs');
  // Dirtying the preset counts: the preset is in the file, so it must reach the Save button.
  params.onInput({ target: field({ id: 'p-preset', value: 'low_vram' }) });
  has(EN['params.changes_not_saved'], 'a changed preset is an unsaved change');
  assert.ok(!/id="params-save"[^>]*aria-disabled="true"/.test(html()), 'and the Save button can be pressed');
  await params.actions['params-save'](btn());
  assert.equal(saveCalls[0].file.preset, 'low_vram', 'the preset reaches the file');
});

test('a conflicting file keeps a jump action and never shows a green Saved state', async () => {
  const f = FILES[2];
  await open(f, { disk: launchFile(ID(f), { context: 8192 }) });
  const disk = { path: launchPath(f), file: launchFile(ID(f), { context: 4096 }), fingerprint: fingerprint() };
  onDisk.set(ID(f), disk.file);
  conflictWith = disk;
  await params.actions['params-save'](btn());
  assert.equal(writes.length, 0, 'the refused save wrote nothing');
  // The state badge is the conflict, not "Saved": nothing may read as usable while saving is blocked.
  assert.match(html(), /class="badge rose" id="params-dirty">/, 'the state badge is the conflict');
  has(EN['params.badge_conflict'], 'and it says conflict');
  assert.ok(!/id="params-dirty">Saved</.test(html()), 'no green Saved badge while conflicted');
  assert.ok(!/class="badge sage" id="params-dirty"/.test(html()), 'and no sage badge at all');
  assert.equal((html().match(/<span class="badge rose">/g) || []).length, 2, 'the state badge and the file badge both say conflict');
  assert.ok(!/badge sage\">Saved/.test(html()), 'no plain "Saved" badge anywhere on a conflicted page');
  // The way out is a persistent action at the top and in the bar, and the bar words the block with the reason.
  has('id="params-resolve"', 'a jump action sits in the page head');
  assert.equal((html().match(/data-action="params-jump-conflict"/g) || []).length, 2, 'both the head and the bar carry it');
  has(EN['params.jump_to_conflict'], 'and it is labelled as the resolution');
  assert.equal(barText(), EN['params.conflict_bar'], 'the bar states the reason saving is blocked');
  assert.match(html(), /id="params-save"[^>]*aria-disabled="true"/, 'save stays blocked');
  has('id="params-conflict"', 'the notice is on the page');
  assert.match(html(), /id="params-conflict" role="alert" tabindex="-1"/, 'and it can take focus for the jump');
  params.actions['params-jump-conflict']();
  lacks('aria-invalid', 'nothing throws when the jump has no real notice to focus in this harness');
});

test('a raw flag that duplicates a control also keeps the jump action and its own bar sentence', async () => {
  const f = FILES[6];
  await open(f, { disk: launchFile(ID(f), { context: 8192, extra_args: ['-c', '4096'] }) });
  assert.match(html(), /class="badge sand" id="params-dirty">/, 'the state badge is the raw conflict, never "Saved"');
  has(EN['params.badge_raw_conflict'], 'and it says what is duplicated');
  assert.equal(barText(), EN['params.raw_bar'], 'the bar states the reason saving is blocked');
  assert.equal((html().match(/data-action="params-jump-conflict"/g) || []).length, 2, 'the jump action is in the head and the bar');
  assert.match(html(), /id="params-save"[^>]*aria-disabled="true"/, 'save stays blocked');
});

test('a running model says the change takes effect after a restart, and claims no hot apply', async () => {
  const f = FILES[5];
  await open(f, { disk: launchFile(ID(f), { context: 8192 }), running: true, hash: '#/prepare/config' });
  has('id="params-running"', 'the running note is on the page');
  has(EN_BAR('params.running_note_port', 18081), 'and it says the change applies at the next start');
  has(EN['params.intro'], 'the page intro says nothing here changes a running engine');
  assert.ok(!/params-apply-now|apply now/.test(html()), 'no control offers to apply a change to the running engine');
});

test('the restart guidance names the Studio in both languages, never Instances', () => {
  const pairs = [
    [EN, 'Studio', 'Instances'], [ZH, '工作台', '运行管理'],
  ];
  for (const [catalog, studio, instances] of pairs) {
    for (const key of ['params.running_apply', 'params.other_running_bar', 'params.start_over_other', 'params.start_over_running']) {
      assert.ok(catalog[key].includes(studio), `${key} names ${studio}: ${catalog[key]}`);
      assert.ok(!catalog[key].includes(instances), `${key} must not send a launch-file restart to ${instances}: ${catalog[key]}`);
    }
  }
});

test('the catalog decides which controls exist, and an option the engine lacks is disabled with its reason', async () => {
  const f = FILES[7];
  await open(f, { disk: launchFile(ID(f), { context: 8192 }) });
  const reads = calls.filter(([cmd, req]) => cmd === 'hub_call' && req.path === '/params/catalog');
  assert.equal(reads.length, 1, 'the catalog is read once for this engine');
  assert.match(decodeURIComponent(reads[0][1].query), /engine=llama_cpp/, 'it is read for the engine the file names');
  has('data-group="basics"', 'the basics group is drawn');
  has('data-group="speed"', 'the speed group is drawn');
  has('id="p-batch"', 'the batch control is drawn as its own typed control');
  has('id="params-advanced"', 'advanced options are one fold down');
  assert.match(html(), /id="p-projector_on_cpu"[^>]*disabled/, 'a field llama.cpp has no option for is disabled, not invented');
  has(EN['params.why_no_option'], 'and the page says why it is disabled');
  has('id="why-tuning.projector_on_cpu"', 'the reason sits with the control it disables');
  // And the same page in Chinese: the catalog's labels are i18n keys, so both languages draw the same controls.
  I.setLanguage('zh-CN');
  await open(f, { disk: launchFile(ID(f), { context: 8192 }) });
  has(ZH['params.why_no_option'], 'the reason is the Chinese sentence when the language is Chinese');
  has(ZH['params.file_card'], 'and so is the file card');
  has(ZH['params.context'], 'and the context label');
  I.setLanguage('en');
});

/* ---------- the review's cross-model checks: another model's parameters must change nothing ---------- */

const REPO_B = 'Qwen/Qwen3-4B-GGUF';
const FILE_B = 'Qwen3-4B-Q4_K_M.gguf';
const ID_B = `${REPO_B}/${REV}/${FILE_B}`;
const ROW_B = { id: `${REPO_B}@${REV}`, repo: REPO_B, name: 'Qwen3-4B', revision: REV, path: 'X:\models\Qwen3-4B', size_gb: 2.5, source: 'download', files: [{ id: ID_B, name: FILE_B, size_gb: 2.5, kind: 'model', hash_state: 'ok' }] };
const REPO_C = 'acme/other-GGUF';
const FILE_C = 'other-Q5_K_M.gguf';
const ID_C = `${REPO_C}/${REV}/${FILE_C}`;
const ROW_C = { id: `${REPO_C}@${REV}`, repo: REPO_C, name: 'other', revision: REV, path: 'X:\models\other', size_gb: 3, source: 'download', files: [{ id: ID_C, name: FILE_C, size_gb: 3, kind: 'model', hash_state: 'ok' }] };
const RUNNING = { state: 'running', repo: REPO, file: FILES[0], engine: 'llama_cpp', port: 18081 };

test('A: a page for another model never disturbs the running one, and offers no start behind its back', async () => {
  const rows = [ROW, ROW_B, ROW_C];
  const engineCmds = () => cmds('instance_start') + cmds('instance_switch') + cmds('instance_stop');
  const running = { ...RUNNING, name: 'Qwen3 8B' };
  // 1. the model-level address for a model that is not the running one
  await openAt(ID_B, { rows, current: { repo: REPO, file: FILES[0], engine: 'llama_cpp', revision: REV }, instance: running });
  assert.equal(engineCmds(), 0, 'no start, switch or stop was asked for by looking at another model');
  assert.equal(cmds('download_cancel'), 0, 'and no download run was abandoned');
  assert.equal(cmds('settings_set'), 0, 'the current model of the app was not rewritten');
  assert.equal(S.instance.state, 'running', 'the running model is still running');
  assert.equal(S.instance.port, 18081, 'on its own port');
  assert.equal(S.instance.repo, REPO, 'and it is still the same model');
  assert.equal(S.current.repo, REPO, 'the app is still looking at the model it runs');
  has(FILE_B, 'the page draws the model that was opened');
  // The engine is busy with another model: this page never offers a one-click start that would stop it.
  has('id="params-other-running"', 'the page says the engine is holding another model');
  has(EN['params.other_running_note'].replace('{model}', 'Qwen3 8B').replace('{port}', '18081'), 'naming it and its port');
  assert.equal(barText(), EN['params.other_running_bar'].replace('{model}', 'Qwen3 8B').replace('{port}', '18081'), 'the bar says what saving does and where the start is');
  assert.ok(!html().includes('data-action="params-save-start"'), 'no Save and start while another model runs');
  assert.ok(!html().includes('class="btn btn-primary"'), 'and no black primary action at all');
  has('data-to="workspace"', "the move is the person's own stop and start in the Studio");
  has(EN['params.go_to_studio'], 'the link says where that is');
  assert.ok(!html().includes('data-to="instances"'), 'Instances is not named as the way to apply a launch file');
  // Even reached directly, the start action refuses and asks for no engine command, naming the model in the way.
  await params.actions['params-save-start'](btn());
  assert.equal(cmds('instance_start'), 0, 'the start action asked for no start');
  assert.equal(cmds('instance_stop'), 0, 'and stopped nothing');
  has(EN['params.start_over_other'].replace('{model}', 'Qwen3 8B').replace('{port}', '18081'), 'it says which model has to move first');
  // 2. the Prepare entry (`#/prepare/config`) for a third model: the id comes from that selection's own file, and
  // the running model is untouched again.
  await openAt(ID_C, {
    rows,
    current: { repo: REPO_C, file: FILE_C, engine: 'llama_cpp', revision: REV },
    instance: running,
    hash: '#/prepare/config',
  });
  assert.equal(engineCmds(), 0, 'the Prepare entry does not touch the engine either');
  assert.equal(cmds('settings_set'), 0, 'and does not rewrite the selection it was given');
  assert.equal(S.instance.port, 18081, 'A is still serving on its port');
  const read = calls.filter(([c, r]) => c === 'hub_call' && r.path === '/models/params' && r.method === 'GET');
  assert.equal(decodeURIComponent(read[0][1].query.match(/model=(.*)$/)[1]), ID_C, "the file read is the opened model's own");
  has(FILE_C, 'the page draws the opened model');
  assert.ok(!html().includes('data-action="params-save-start"'), 'still no start behind the running back');
});

/* ---------- B: a fixed revision keeps its own quantization ---------- */

const PIN = 'rev-pinned';
const Q8 = 'Qwen3-8B-Q8_0.gguf';
const Q4 = 'Qwen3-8B-Q4_K_M.gguf';
const ID_Q8 = `${REPO}/${PIN}/${Q8}`;
const ROW_PIN = { id: `${REPO}@${PIN}`, repo: REPO, name: 'Qwen3-8B', revision: PIN, path: 'X:\models\Qwen3-8B-pinned', size_gb: 8.5, source: 'download', files: [{ id: ID_Q8, name: Q8, size_gb: 8.5, kind: 'model', hash_state: 'ok' }] };
const ROW_MAIN = { id: `${REPO}@main`, repo: REPO, name: 'Qwen3-8B', revision: 'main', path: 'X:\models\Qwen3-8B', size_gb: 5, source: 'download', files: [{ id: `${REPO}/main/${Q4}`, name: Q4, size_gb: 5, kind: 'model', hash_state: 'ok' }] };

test('B: a fixed revision\'s Q8 stays Q8 through the title, the command, the file and the start', async () => {
  // A cold start: the pinned Q8 is the selection and the library lists the same repo's Q4 row first.
  await openAt(ID_Q8, { rows: [ROW_MAIN, ROW_PIN], current: { repo: REPO, file: Q8, engine: 'llama_cpp', revision: PIN }, hash: '#/prepare/config' });
  const read = calls.filter(([c, r]) => c === 'hub_call' && r.path === '/models/params' && r.method === 'GET');
  assert.equal(read.length, 1, 'one read of one model\'s launch file');
  assert.equal(decodeURIComponent(read[0][1].query.match(/model=(.*)$/)[1]), ID_Q8, 'the pinned Q8 is the model that was read, not the Q4 row');
  has(Q8, 'the page names the pinned Q8 file');
  assert.ok(!html().includes(Q4), 'and never the sibling quantization the library happens to list first');
  has(`-m &quot;${Q8}&quot;`, 'the command preview launches the Q8 file');
  // The saved file carries the same identity.
  await params.actions['params-save'](btn());
  assert.equal(saveCalls[0].model, ID_Q8, 'the save is written for the pinned Q8 id');
  assert.equal(saveCalls[0].file.model, ID_Q8, 'and the file itself names that id');
  // The start request carries repo, revision and file together.
  await openAt(ID_Q8, { rows: [ROW_MAIN, ROW_PIN], current: { repo: REPO, file: Q8, engine: 'llama_cpp', revision: PIN } });
  await params.actions['params-save-start'](btn());
  const start = calls.find(([c]) => c === 'instance_start');
  assert.ok(start, 'the start was asked for');
  assert.equal(start[1].repo, REPO, 'the start names the repo');
  assert.equal(start[1].file, Q8, 'the Q8 file');
  assert.equal(start[1].revision, PIN, 'at the pinned revision');
  assert.equal(start[1].engine, 'llama_cpp', 'on the engine the file was written for');
});

const PIN2 = 'rev-pinned-2';
const PIN3 = 'rev-pinned-3';
const ID_Q8B = `${REPO}/${PIN2}/${Q8}`;
const ID_Q8C = `${REPO}/${PIN3}/${Q8}`;
const ROW_PIN2 = { ...ROW_PIN, id: `${REPO}@${PIN2}`, revision: PIN2, files: [{ id: ID_Q8B, name: Q8, size_gb: 8.5, kind: 'model', hash_state: 'ok' }] };

test('B: after a Q4 is on offer the pinned deep link still opens the Q8, and a missing row is an explicit state', async () => {
  // The person browsed the same repo's Q4 (the library lists it first, and the app's selection is the Q4 now).
  await openAt(ID_Q8B, { rows: [ROW_MAIN, ROW_PIN2], current: { repo: REPO, file: Q4, engine: 'llama_cpp', revision: 'main' } });
  has(Q8, 'the deep link opens the pinned Q8');
  assert.ok(!html().includes(Q4), 'the Q4 selection the app was left on is not substituted');
  const read = calls.filter(([c, r]) => c === 'hub_call' && r.path === '/models/params' && r.method === 'GET');
  assert.equal(decodeURIComponent(read[0][1].query.match(/model=(.*)$/)[1]), ID_Q8B, 'and the launch file read is the Q8\'s');
  // No row at all (the library is still indexing, or the row is gone): the page says so, and still names the id it was
  // given rather than the file of the app's selection.
  await openAt(ID_Q8, { rows: [], current: { repo: REPO, file: Q4, engine: 'llama_cpp', revision: 'main' } });
  has('id="params-nometa"', 'the page says the model is not in the library listing');
  has(EN['params.metadata_missing'], 'with its own sentence');
  has(Q8, 'the title still names the Q8 id it was handed');
  assert.ok(!html().includes(Q4), 'and never the other selection\'s file');
  has('data-action="params-reload-library"', 'with a way to read the library again');
});

/* ---------- the two data-protection regressions the review asked for ---------- */

test('opening another model\'s parameters does not cancel a download that is running', async () => {
  const rows = [ROW, ROW_B];
  // A download (a prepare run) is in flight while the app looks at its own model; the person opens B's parameters.
  S.run = { task_id: 'download-1', plan: {}, steps: [], finished: false, error: null, cancelled: false };
  await openAt(ID_B, { rows, current: { repo: REPO, file: FILES[0], engine: 'llama_cpp', revision: REV } });
  assert.equal(cmds('download_cancel'), 0, 'no download was cancelled by looking at another model');
  assert.ok(S.run && S.run.task_id === 'download-1', 'the download run is still the one that was there');
  assert.equal(cmds('settings_set'), 0, 'and the selection was not rewritten (which is what cancelled it)');
  has(FILE_B, 'the page draws the model that was opened');
});

test('a new profile cannot take the name of one that is already saved', async () => {
  const f = FILES[1];
  const id = ID(f);
  savedProfiles.set(id, [{ name: 'my-8k' }]);
  profilesUnreadable = false;
  // A cold cache is the case that used to go wrong: ensureMeta() answered nothing, the name check saw no profiles.
  hub.H.meta.clear();
  await open(f, { disk: launchFile(id, { context: 8192 }) });
  profName.value = 'MY-8K'; // the check is case-insensitive, as the backend's is
  await params.actions['params-save-profile'](btn());

  assert.equal(profilePosts.length, 0, 'nothing was posted, so nothing was overwritten');
  assert.ok(html().includes(EN['hub.a_profile_with_this_name']), 'the page says the name is taken');
  assert.equal((savedProfiles.get(id) || []).length, 1, 'the existing profile is still the only one');
  assert.equal(savedProfiles.get(id)[0].name, 'my-8k', 'and it is untouched');
  // A name nobody holds still saves: the check does not block the normal flow.
  profName.value = 'long-chats';
  await params.actions['params-save-profile'](btn());
  assert.equal(profilePosts.length, 1, 'a fresh name is saved');
  assert.equal(profilePosts[0].profile.name, 'long-chats', 'under the name that was typed');
  assert.equal((savedProfiles.get(id) || []).length, 2, 'and both profiles exist now');
});

test('when the saved profiles cannot be read, no profile is saved at all', async () => {
  const f = FILES[2];
  const id = ID(f);
  savedProfiles.set(id, [{ name: 'my-8k' }]);
  profilesUnreadable = true; // the store does not answer: an unknown list is not an empty one
  hub.H.meta.clear();
  await open(f, { disk: launchFile(id, { context: 8192 }) });
  profName.value = 'my-8k';
  await params.actions['params-save-profile'](btn());
  assert.equal(profilePosts.length, 0, 'nothing was saved on a failed read');
  assert.ok(html().includes(EN['params.profile_list_unreadable'].split('{detail}')[0]), 'the page says the list could not be read');
  profilesUnreadable = false;
});

test('a file\'s own CPU/GPU split survives an edit that does not touch it', async () => {
  const f = FILES[8];
  const id = ID(f);
  // A file written by another tool: 4 experts in RAM and 100 layers on the GPU (above this model's own count).
  await open(f, { disk: launchFile(id, { context: 8192, n_cpu_moe: 4, gpu_layers: 100 }) });
  await params.actions['params-save'](btn());
  const kept = saveCalls[0].file;
  assert.equal(kept.n_cpu_moe, 4, 'the experts-in-RAM number nobody touched is written back as it was');
  assert.equal(kept.gpu_layers, 100, 'and so is the layer count above the slider\'s range');
  // A deliberate change of one of them wins, and the other still survives.
  params.onInput({ target: field({ id: 'p-ngl', value: '16', dataset: { p: 'ngl' } }) });
  await params.actions['params-save'](btn());
  const touched = saveCalls[1].file;
  assert.equal(touched.gpu_layers, 16, 'the count the person moved to is written');
  assert.equal(touched.n_cpu_moe, 4, 'and the untouched one is still kept');
  const reads = calls.filter(([c, r]) => c === 'hub_call' && r.path === '/params/catalog');
  assert.match(decodeURIComponent(reads[0][1].query), /native=false/, 'a GGUF launch asks the GGUF catalog');
});

test('a native .strata pack asks the native capability table, not the GGUF route\'s', async () => {
  const f = 'Qwen3-8B-q4.strata';
  const repo = 'strata/qwen3-8b';
  const id = `${repo}/main/${f}`;
  const rows = [{ id: `${repo}@main`, repo, name: 'qwen3-8b', revision: 'main', path: 'X:\models\qwen3', size_gb: 8, source: 'download', files: [{ id, name: f, size_gb: 8, kind: 'model', hash_state: 'ok' }] }];
  await openAt(id, { rows, current: { repo, file: f, engine: 'strata', revision: 'main' } });
  const reads = calls.filter(([c, r]) => c === 'hub_call' && r.path === '/params/catalog');
  assert.match(decodeURIComponent(reads[0][1].query), /engine=strata&native=true/, 'the native route\'s own catalog');
  // The native route reads fewer tuning fields: the GGUF-only ones are not written by this page either.
  await params.actions['params-save'](btn());
  const out = saveCalls[0].file;
  assert.equal(out.engine, 'strata', 'the file names the native engine');
  assert.equal(out.model, id, 'and the native pack\'s own id');
});

test('a newer schema prompts an update without offering backup or reset', async () => {
  const f = FILES[8];
  broken = { newerSchema: true, recoverable: false, detail: 'newer format', path: launchPath(f), fingerprint: fingerprint() };
  await open(f);
  has(EN['params.newer_schema'], 'update prompt');
  lacks(EN['params.wrong_model'], 'same model');
  lacks('data-action="params-backup-reset"', 'no reset');
  lacks('data-action="params-backup-replace"', 'no replacement');
  broken = null;
  assert.equal(writes.length, 0);
});

test('a damaged file blocks ordinary saves and start, cancel writes nothing, a stale recovery requires reload', async () => {
  const f = FILES[0], fp = fingerprint();
  broken = { recoverable: true, detail: 'truncated <JSON>', path: launchPath(f), fingerprint: fp };
  await open(f);
  has('id="params-problem"', 'inline alert');
  has('truncated &lt;JSON&gt;', 'escaped reason');
  has('data-action="params-backup-reset"', 'recovery button');
  lacks('data-action="params-backup-replace"', 'no draft on first open');
  await params.actions['params-save-start'](btn());
  await params.actions['params-backup-reset'](btn());
  assert.equal(writes.length, 0);
  assert.equal(calls.filter(([cmd]) => cmd === 'instance_start').length, 0);
  decision = true;
  broken.reject = true;
  await params.actions['params-backup-reset'](btn());
  has(EN['params.recovery_changed'], 'new version must be read');
  lacks('data-action="params-backup-reset"', 'no blind retry');
  broken.reject = false;
  await params.actions['params-reload']();
  await params.actions['params-backup-reset'](btn());
  assert.deepEqual(writes, [{ model: ID(f), file: null, recover: true, expected: fp }]);
  has('fixture.json.bak', 'backup location remains visible');
  lacks('id="params-problem"', 'recovered');
});

test('an external break preserves a valid editor draft and replacement requires explicit confirmation', async () => {
  const f = FILES[1];
  await open(f, { disk: launchFile(ID(f), { context: 4096 }) });
  broken = { recoverable: true, detail: 'bad context', path: launchPath(f), fingerprint: fingerprint() };
  await params.actions['params-save'](btn());
  has('data-action="params-backup-replace"', 'keep editor draft');
  decision = false;
  await params.actions['params-backup-replace'](btn());
  assert.equal(writes.length, 0);
  decision = true;
  await params.actions['params-backup-replace'](btn());
  assert.equal(writes[0].file.context, 4096);
  assert.equal(writes[0].recover, true);
});

test('automatic profile applies only when the launch file is absent', async () => {
  const f = FILES[2];
  await open(f, { disk: launchFile(ID(f)) });
  hub.H.meta.set(ID(f), { default_profile: 'default', profiles: [{ name: 'default', engine: 'llama_cpp' }] });
  const choose = () => hub.defaultProfileFor(REPO, f, 'llama_cpp', REV);
  assert.equal(await choose(), null);
  broken = { detail: 'invalid' };
  assert.equal(await choose(), null);
  broken = null;
  onDisk.delete(ID(f));
  assert.equal(await choose(), 'default');
});

test('keep mine acknowledges only the latest disk version that was shown', async () => {
  const f = FILES[3];
  await open(f, { disk: launchFile(ID(f)) });
  const first = { file: launchFile(ID(f), { context: 4096 }), fingerprint: fingerprint() };
  conflictWith = first;
  await params.actions['params-save'](btn());
  const second = { file: launchFile(ID(f), { context: 8192 }), fingerprint: fingerprint() };
  conflictWith = second;
  await params.actions['params-force-save'](btn());
  assert.deepEqual(saveCalls.at(-1).expected, first.fingerprint);
  assert.equal(writes.length, 0);
  has('id="params-conflict"', 'a second change needs a new choice');
  conflictWith = null;
  await params.actions['params-force-save'](btn());
  assert.deepEqual(writes[0].expected, second.fingerprint);
});

test('Save and start forwards an explicit build selection into the direct desktop start', async () => {
  const f = FILES[9];
  await open(f, { disk: launchFile(ID(f)), current: { repo: REPO, file: f, engine: 'llama_cpp', revision: REV, build: '120a-cuda13' } });
  await params.actions['params-save-start'](btn());
  const start = calls.find(([cmd]) => cmd === 'instance_start');
  assert.ok(start, 'Save and start requested instance_start');
  assert.equal(start[1].build, '120a-cuda13', 'the previewed explicit build is the one the direct start names');
});

test('Save and start without an explicit build keeps the original start request', async () => {
  const f = FILES[10];
  await open(f, { disk: launchFile(ID(f)), current: { repo: REPO, file: f, engine: 'llama_cpp', revision: REV } });
  await params.actions['params-save-start'](btn());
  const start = calls.find(([cmd]) => cmd === 'instance_start');
  assert.ok(start, 'Save and start requested instance_start');
  assert.equal(Object.hasOwn(start[1], 'build'), false, 'no explicit choice leaves the active build default and no build field');
});

test('keeping the saved llama.cpp engine does not forward a selected Basalt build to catalog, fit or Save and start', async () => {
  const f = FILES[11];
  const selected = { repo: REPO, file: f, engine: 'basalt', revision: REV, build: 'v0.7.4-cuda13' };
  await open(f, { disk: launchFile(ID(f), { engine: 'llama_cpp' }), current: selected });
  has('id="params-engine-conflict"', 'the saved llama.cpp engine conflicts with the selected Basalt engine');
  calls.length = 0;
  await params.actions['params-engine-keep']();
  const hubCalls = (p) => calls.filter(([cmd, req]) => cmd === 'hub_call' && req.path === p);
  assert.ok(hubCalls('/params/catalog').length > 0, 'the kept engine loaded its catalog');
  assert.ok(hubCalls('/params/catalog').every(([, req]) => !String(req.query || '').includes('build=')), 'a Basalt build is not sent to the llama.cpp catalog');
  assert.ok(hubCalls('/models/fit').length > 0, 'the kept engine fitted its preview');
  assert.ok(hubCalls('/models/fit').every(([, req]) => !Object.hasOwn(req.body || {}, 'build')), 'a Basalt build is not sent to the llama.cpp fit');
  calls.length = 0;
  await params.actions['params-save-start'](btn());
  const start = calls.find(([cmd]) => cmd === 'instance_start');
  assert.ok(start, 'Save and start requested instance_start');
  assert.equal(start[1].engine, 'llama_cpp');
  assert.equal(Object.hasOwn(start[1], 'build'), false, 'keeping llama.cpp does not send the selected Basalt build');
});

test('switching Parameters to the selected Basalt engine keeps its build, and a missing same-engine build is not dropped', async () => {
  const f = FILES[12];
  await open(f, { disk: launchFile(ID(f), { engine: 'llama_cpp' }), current: { repo: REPO, file: f, engine: 'basalt', revision: REV, build: 'v0.7.4-cuda13' } });
  calls.length = 0;
  await params.actions['params-engine-switch']();
  const hubCalls = (p) => calls.filter(([cmd, req]) => cmd === 'hub_call' && req.path === p);
  assert.ok(hubCalls('/params/catalog').some(([, req]) => String(req.query || '').includes('build=v0.7.4-cuda13')), 'switching to Basalt previews its selected build');
  assert.ok(hubCalls('/models/fit').some(([, req]) => req.body?.build === 'v0.7.4-cuda13'), 'switching to Basalt fits its selected build');
  calls.length = 0;
  await params.actions['params-save-start'](btn());
  const start = calls.find(([cmd]) => cmd === 'instance_start');
  assert.ok(start, 'Save and start requested instance_start');
  assert.equal(start[1].engine, 'basalt');
  assert.equal(start[1].build, 'v0.7.4-cuda13', 'the same-engine explicit build is forwarded');

  const f2 = FILES[13];
  await open(f2, { disk: launchFile(ID(f2), { engine: 'basalt' }), current: { repo: REPO, file: f2, engine: 'basalt', revision: REV, build: 'missing-cuda13' } });
  const catalogs = calls.filter(([cmd, req]) => cmd === 'hub_call' && req.path === '/params/catalog');
  assert.ok(catalogs.some(([, req]) => String(req.query || '').includes('build=missing-cuda13')), 'a missing same-engine build stays named in the catalog query');
  const fits = calls.filter(([cmd, req]) => cmd === 'hub_call' && req.path === '/models/fit');
  assert.ok(fits.some(([, req]) => req.body?.build === 'missing-cuda13'), 'a missing same-engine build stays named in fit');
  calls.length = 0;
  await params.actions['params-save-start'](btn());
  const missingStart = calls.find(([cmd]) => cmd === 'instance_start');
  assert.ok(missingStart, 'Save and start requested instance_start');
  assert.equal(missingStart[1].engine, 'basalt');
  assert.equal(missingStart[1].build, 'missing-cuda13', 'a missing explicit build is refused by the backend rather than silently dropped to active');
});

test('selecting Basalt with a build, going Back and switching again keeps the engine id and the explicit build', async () => {
  const f = FILES[14];
  const selected = { repo: REPO, file: f, engine: 'basalt', revision: REV, build: 'v0.7.4-cuda13' };
  await open(f, { disk: launchFile(ID(f), { engine: 'llama_cpp' }), current: selected });
  has('id="params-engine-conflict"', 'the saved llama.cpp engine conflicts with the selected Basalt engine');
  has('Basalt engine', 'the conflict names the selected Basalt engine');
  await params.actions['params-engine-switch']();
  lacks('id="params-engine-conflict"', 'the first switch resolves the conflict');
  await params.actions['params-engine-back']();
  has('id="params-engine-conflict"', 'Back restores the conflict prompt');
  has('Basalt engine', 'Back keeps the actual selected Basalt engine name');
  lacks('basalt|v0.7.4-cuda13|', 'the cache identity token is not drawn as an engine id');
  const hubCalls = (p) => calls.filter(([cmd, req]) => cmd === 'hub_call' && req.path === p);
  const back = hubCalls('/params/catalog').at(-1);
  assert.ok(back && String(back[1].query || '').includes('engine=llama_cpp&'), 'Back reloads the original engine catalog with the exact engine id');
  assert.equal(String(back[1].query || '').includes('build='), false, 'Back does not inherit the Basalt build into the original engine catalog');
  hub.dropFits();
  hub.H.fitBusy.clear();
  calls.length = 0;
  await params.actions['params-engine-switch']();
  const catalogs = hubCalls('/params/catalog');
  assert.ok(catalogs.length > 0, 'the second switch requests the catalog');
  assert.ok(catalogs.every(([, req]) => String(req.query || '').includes('engine=basalt&')), 'the catalog receives the exact Basalt engine id');
  assert.ok(catalogs.every(([, req]) => !String(req.query || '').includes('%7C') && !String(req.query || '').includes('basalt|')), 'the catalog never receives the cache token as an engine id');
  assert.ok(catalogs.some(([, req]) => String(req.query || '').includes('build=v0.7.4-cuda13')), 'the second switch keeps the selected Basalt build');
  const fits = hubCalls('/models/fit');
  assert.ok(fits.length > 0, 'the second switch fits its preview');
  assert.ok(fits.every(([, req]) => req.body?.engine === 'basalt'), 'fit uses the exact Basalt engine id');
  assert.ok(fits.some(([, req]) => req.body?.build === 'v0.7.4-cuda13'), 'fit keeps the selected Basalt build');
  calls.length = 0;
  await params.actions['params-save-start'](btn());
  const start = calls.find(([cmd]) => cmd === 'instance_start');
  assert.ok(start, 'Save and start requested instance_start');
  assert.equal(start[1].engine, 'basalt', 'Save and start sends the exact Basalt engine id');
  assert.equal(start[1].build, 'v0.7.4-cuda13', 'Save and start keeps the selected Basalt build');
  assert.equal(saveCalls.at(-1)?.file?.engine, 'basalt', 'the saved launch file uses Basalt');
});

test('selecting Basalt without a build, going Back and switching again keeps the engine id and sends no build', async () => {
  const f = FILES[15];
  const selected = { repo: REPO, file: f, engine: 'basalt', revision: REV };
  await open(f, { disk: launchFile(ID(f), { engine: 'llama_cpp' }), current: selected });
  has('id="params-engine-conflict"', 'the saved llama.cpp engine conflicts with the selected Basalt engine');
  has('Basalt engine', 'the conflict names the selected Basalt engine');
  await params.actions['params-engine-switch']();
  lacks('id="params-engine-conflict"', 'the first switch resolves the conflict');
  await params.actions['params-engine-back']();
  has('id="params-engine-conflict"', 'Back restores the conflict prompt');
  has('Basalt engine', 'Back keeps the actual selected Basalt engine name');
  lacks('basalt||', 'the cache identity token is not drawn as an engine id');
  const hubCalls = (p) => calls.filter(([cmd, req]) => cmd === 'hub_call' && req.path === p);
  const back = hubCalls('/params/catalog').at(-1);
  assert.ok(back && String(back[1].query || '').includes('engine=llama_cpp&'), 'Back reloads the original engine catalog with the exact engine id');
  assert.equal(String(back[1].query || '').includes('build='), false, 'Back does not inherit a build into the original engine catalog');
  hub.dropFits();
  hub.H.fitBusy.clear();
  calls.length = 0;
  await params.actions['params-engine-switch']();
  const catalogs = hubCalls('/params/catalog');
  assert.ok(catalogs.length > 0, 'the second switch requests the catalog');
  assert.ok(catalogs.every(([, req]) => String(req.query || '').includes('engine=basalt&')), 'the catalog receives the exact Basalt engine id');
  assert.ok(catalogs.every(([, req]) => !String(req.query || '').includes('build=')), 'the no-build control sends no build to the catalog');
  const fits = hubCalls('/models/fit');
  assert.ok(fits.length > 0, 'the second switch fits its preview');
  assert.ok(fits.every(([, req]) => req.body?.engine === 'basalt'), 'fit uses the exact Basalt engine id');
  assert.ok(fits.every(([, req]) => !Object.hasOwn(req.body || {}, 'build')), 'the no-build control sends no build to fit');
  calls.length = 0;
  await params.actions['params-save-start'](btn());
  const start = calls.find(([cmd]) => cmd === 'instance_start');
  assert.ok(start, 'Save and start requested instance_start');
  assert.equal(start[1].engine, 'basalt', 'Save and start sends the exact Basalt engine id');
  assert.equal(Object.hasOwn(start[1], 'build'), false, 'the no-build control sends no build to Save and start');
  assert.equal(saveCalls.at(-1)?.file?.engine, 'basalt', 'the saved launch file uses Basalt');
});

test('a deep link to another revision never inherits the selected revision build or engine', async () => {
  const selected = { repo: REPO, file: Q8, engine: 'basalt', revision: PIN, library_id: ID_Q8, build: 'v0.7.4-cuda13' };
  const cards = new Map([[REPO, { engines: ['llama_cpp'] }]]);
  await openAt(ID_Q8B, { rows: [ROW_PIN, ROW_PIN2], current: selected, cards });
  const hubCalls = (p) => calls.filter(([cmd, req]) => cmd === 'hub_call' && req.path === p);
  const catalogs = hubCalls('/params/catalog');
  assert.ok(catalogs.length > 0, 'the target revision loaded its catalog');
  assert.ok(catalogs.every(([, req]) => !String(req.query || '').includes('build=')), 'no build from the other revision is sent to the catalog');
  assert.ok(catalogs.some(([, req]) => decodeURIComponent(String(req.query || '')).includes('engine=llama_cpp&')), 'the target row uses its own engine, not the other revision selection');
  const fits = hubCalls('/models/fit');
  assert.ok(fits.length > 0, 'the target revision fitted its preview');
  assert.ok(fits.every(([, req]) => !Object.hasOwn(req.body || {}, 'build')), 'no build from the other revision is sent to fit');
  calls.length = 0;
  await params.actions['params-save-start'](btn());
  const start = calls.find(([cmd]) => cmd === 'instance_start');
  assert.ok(start, 'Save and start requested instance_start');
  assert.equal(start[1].engine, 'llama_cpp', 'the start uses the target row engine');
  assert.equal(Object.hasOwn(start[1], 'build'), false, 'the start does not inherit the other revision build');
});

test('changing the selected engine drops an inherited build while same-engine build updates keep it', async () => {
  const previous = { settings: S.settings, current: S.current, run: S.run };
  try {
    S.settings = { presets: {}, current_model: null, library_files: {} };
    S.run = null;
    S.current = { repo: REPO, file: FILES[0], engine: 'basalt', revision: REV, build: 'v0.7.4-cuda13' };
    const changed = await store.setCurrent({ ...S.current, engine: 'llama_cpp' }, { loadCard: false, report: false });
    assert.ok(changed.ok, 'engine switch saved');
    assert.equal(S.current.engine, 'llama_cpp');
    assert.equal(Object.hasOwn(S.current, 'build'), false, 'a build from the old engine is not inherited by the new engine');
    const newBuild = await store.setCurrent({ ...S.current, engine: 'ninfer', build: '120a-cuda13' }, { loadCard: false, report: false });
    assert.ok(newBuild.ok, 'new engine build saved');
    assert.equal(S.current.build, '120a-cuda13');
    const changedBuild = await store.setCurrent({ ...S.current, engine: 'ninfer', build: '86-cuda13' }, { loadCard: false, report: false });
    assert.ok(changedBuild.ok, 'same-engine build update saved');
    assert.equal(S.current.build, '86-cuda13', 'same-engine explicit non-active build stays');
  } finally {
    S.settings = previous.settings;
    S.current = previous.current;
    S.run = previous.run;
  }
});

test('the Windows NInfer command copy is disabled while its read-only preview stays readable', async () => {
  const f = FILES[16], f2 = FILES[17];
  const previousHw = S.hw;
  clipboardWrites.length = 0;
  clipboardFallbacks.length = 0;
  try {
    S.hw = { os: 'windows' };
    await open(f, { disk: launchFile(ID(f), { engine: 'ninfer' }), current: { repo: REPO, file: f, engine: 'ninfer', revision: REV } });
    const fold = html().split('id="params-file-fold"')[1] || '';
    assert.ok(!fold.includes('data-action="params-copy"'), 'the Windows NInfer copy entry is disabled');
    assert.ok(!html().includes('data-action="params-copy"'), 'nothing else on the page offers the affected copy action');
    assert.ok(fold.includes('id="h-cmd"'), 'the command preview card stays');
    assert.match(fold, /<pre class="code"[^>]*>ninfer-serve\.exe [\s\S]*<\/pre>/, 'the read-only command preview is readable');
    assert.ok(fold.includes(EN['params.ninfer_command_shell']), 'the disabled-copy hint is drawn beside the preview');
    assert.ok(fold.includes('id="params-cmd-shell"'), 'the hint has its stable place in the card');
    await params.actions['params-copy'](btn());
    assert.equal(clipboardWrites.length, 0, 'the disabled action writes nothing to the clipboard');
    assert.equal(clipboardFallbacks.length, 0, 'the disabled action does not use the fallback clipboard command');
    I.setLanguage('zh-CN');
    await params.render();
    assert.ok(html().includes(ZH['params.ninfer_command_shell']), 'the disabled-copy hint is drawn in Chinese');
    assert.ok(!html().includes('data-action="params-copy"'), 'the Chinese page also has no affected copy entry');
    I.setLanguage('en');

    // The same NInfer preview outside Windows keeps its copy entry and action.
    S.hw = { os: 'linux' };
    await open(f, { disk: launchFile(ID(f), { engine: 'ninfer' }), current: { repo: REPO, file: f, engine: 'ninfer', revision: REV } });
    assert.ok(html().includes('data-action="params-copy"'), 'NInfer outside Windows keeps the unrelated copy entry');
    await params.actions['params-copy'](btn());
    assert.equal(clipboardWrites.length, 1, 'NInfer outside Windows still copies the preview');
    assert.match(clipboardWrites[0], /^ninfer-serve\.exe /, 'the copied text is the command preview');

    // Another engine on Windows keeps its copy entry and action.
    clipboardWrites.length = 0;
    S.hw = { os: 'windows' };
    await open(f2, { disk: launchFile(ID(f2)), current: { repo: REPO, file: f2, engine: 'llama_cpp', revision: REV } });
    assert.ok(html().includes('data-action="params-copy"'), 'another engine on Windows keeps its copy entry');
    await params.actions['params-copy'](btn());
    assert.equal(clipboardWrites.length, 1, 'another engine on Windows still copies');
    assert.match(clipboardWrites[0], /^llama-server\.exe /, 'the unrelated copied command is unchanged');
  } finally {
    I.setLanguage('en');
    S.hw = previousHw;
  }
});

test('a non-reserved raw option may still win over its matching control', async () => {
  const f = FILES[4];
  await open(f, { disk: launchFile(ID(f), { tuning: { threads: 4 }, extra_args: ['--threads', '8'] }) });
  has('data-action="params-raw-use" data-k="threads"', 'available engine option');
  params.actions['params-raw-use']({ dataset: { k: 'threads' } });
  await params.actions['params-save'](btn());
  assert.equal(writes[0].file.tuning?.threads, undefined);
  assert.deepEqual(writes[0].file.extra_args, ['--threads', '8']);
});

test('same filename at a different commit is not the running model', async () => {
  await openAt(ID_Q8B, { rows: [ROW_PIN, ROW_PIN2], current: { repo: REPO, file: Q8, engine: 'llama_cpp', revision: PIN2 },
    instance: { ...RUNNING, repo: REPO, file: Q8, revision: PIN } });
  has('id="params-other-running"', 'the running file is at a different commit');
  await openAt(ID_Q8, { rows: [ROW_PIN, ROW_PIN2], instance: { ...RUNNING, repo: REPO, file: Q8, revision: PIN } });
  assert.ok(!html().includes('id="params-other-running"'), 'the actual running commit still matches');
  await openAt(ID_Q8B, { rows: [ROW_PIN, ROW_PIN2], instance: { ...RUNNING, repo: REPO, file: Q8 } });
  has('id="params-other-running"', 'an older instance cannot identify either commit from the filename');
  assert.equal(cmds('instance_stop') + cmds('instance_switch') + cmds('instance_start'), 0);
});
