// Issue #378: the library row's "launch parameters" entry must take the target model's own engine, never the engine of
// the model that happened to be selected before. It also opens the identity a start really reads (an unpinned selection
// prefers `main`), keeps an existing selection untouched, and keeps the download-cancel, save-failure and pending-save
// guards of the entry.
//
// The real assets.js and params.js run in Node on a synthetic library; window.__TAURI__ is the stub, and the management
// routes the page uses (/models/params, /params/catalog, /models/fit, /models) are answered by it. No engine is started.
// Run: node --test tools/test-strata-params-engine.mjs
import assert from 'node:assert/strict';
import { cpSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const js = path.join(here, '..', 'ui', 'js');
const i18nDir = path.join(here, '..', 'ui', 'i18n');

globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: true });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setInterval = () => 1;
globalThis.clearInterval = () => {};
globalThis.setTimeout = (fn) => { queueMicrotask(fn); return 1; };
globalThis.clearTimeout = () => {};
globalThis.MutationObserver = class { observe() {} disconnect() {} };
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.HTMLDialogElement = class {};
globalThis.CSS = { escape: (s) => String(s).replace(/["\\]/g, '\\$&') };

function fakeEl(extra = {}) {
  const node = {
    classList: { add() {}, remove() {}, contains: () => false, toggle() {} },
    style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0, open: false,
    append(child) { node.children.push(child); }, remove() {},
    animate: () => ({ finished: Promise.resolve(), cancel() {} }),
    addEventListener() {}, setAttribute() {}, getAttribute: () => null, removeAttribute() {},
    querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
    focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {}, showModal() { node.open = true; }, close() { node.open = false; },
    get textContent() { return String(node.innerHTML || '').replace(/<[^>]*>/g, ' ').replace(/\s+/g, ' ').trim(); },
    set textContent(v) { node.innerHTML = v; },
    ...extra,
  };
  return node;
}

const paramsView = fakeEl({ innerHTML: '' });
const toasts = [];
const toastHost = fakeEl({ id: 'toasts' });
toastHost.append = (el) => { toasts.push(el); };
const dc = { t: fakeEl(), body: fakeEl(), ok: fakeEl(), cancel: fakeEl() };
let confirmAnswer = true;
const dialog = fakeEl({ id: 'dlg-confirm', returnValue: '' });
// The real confirmDialog waits for a `close` event; every open is answered at once with the test's answer.
dialog.addEventListener = (type, cb) => {
  if (type === 'close') queueMicrotask(() => { dialog.returnValue = confirmAnswer ? 'ok' : ''; dialog.open = false; cb(); });
};
globalThis.document = {
  documentElement: { lang: 'en', dataset: {}, style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (s) => {
    if (s === '[data-view=params]') return paramsView;
    if (s === '#toasts') return toastHost;
    if (s === '#dlg-confirm') return dialog;
    if (s === '#dc-t') return dc.t;
    if (s === '#dc-body') return dc.body;
    if (s === '#dc-ok') return dc.ok;
    if (s === '#dc-cancel') return dc.cancel;
    return null;
  },
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
  getElementById: () => null,
};
globalThis.location = { hash: '#/models/downloaded' };

const EN = JSON.parse(readFileSync(path.join(i18nDir, 'en.json'), 'utf8'));
const ZH = JSON.parse(readFileSync(path.join(i18nDir, 'zh-CN.json'), 'utf8'));
const REFUSAL = JSON.stringify({ code: 'settings_not_saved', params: { detail: 'Access is denied. (os error 5)' } });
const clone = (v) => structuredClone(v);

const FILE = 'model-Q4_K_M.gguf';
const LLAMA = 'acme/llama';
const STRATA = 'acme/strata';
const VERSIONS = 'acme/versions';
const LLAMA_ROW = { id: `${LLAMA}@main`, repo: LLAMA, name: 'llama', path: 'X:\\models\\acme\\llama', size_gb: 4, source: 'download', files: [{ id: `${LLAMA}/main/${FILE}`, name: FILE, size_gb: 4, kind: 'model' }] };
const STRATA_ROW = { id: `${STRATA}@main`, repo: STRATA, name: 'strata', path: 'X:\\models\\acme\\strata', size_gb: 4, source: 'download', files: [{ id: `${STRATA}/main/${FILE}`, name: FILE, size_gb: 4, kind: 'model' }] };
const PIN = 'c'.repeat(40);
const VERSIONS_MAIN_ROW = { id: `${VERSIONS}@main`, repo: VERSIONS, name: 'versions', path: 'X:\\models\\acme\\versions\\main', size_gb: 4, source: 'download', files: [{ id: `${VERSIONS}/main/${FILE}`, name: FILE, size_gb: 4, kind: 'model' }] };
const VERSIONS_V2_ROW = { ...VERSIONS_MAIN_ROW, id: `${VERSIONS}@v2`, path: 'X:\\models\\acme\\versions\\v2', files: [{ id: `${VERSIONS}/v2/${FILE}`, name: FILE, size_gb: 4, kind: 'model' }] };
const VERSIONS_PIN_ROW = { ...VERSIONS_MAIN_ROW, id: `${VERSIONS}@${PIN}`, revision: PIN, path: `X:\models\acme\versions\${PIN}`, files: [{ id: `${VERSIONS}/${PIN}/${FILE}`, name: FILE, size_gb: 4, kind: 'model' }] };
const cards = {
  [LLAMA]: { repo: LLAMA, name: 'llama', engines: ['llama_cpp'], engine_default: 'llama_cpp', files: [{ name: FILE, size_gb: 4, verdict: { engine: 'llama_cpp', ctx: 32768 } }], recommended: 0 },
  [STRATA]: { repo: STRATA, name: 'strata', engines: ['strata', 'llama_cpp'], engine_default: 'strata', files: [{ name: FILE, size_gb: 4, verdict: { engine: 'strata', ctx: 32768 } }], recommended: 0 },
  [VERSIONS]: { repo: VERSIONS, name: 'versions', engines: ['llama_cpp'], engine_default: 'llama_cpp', files: [{ name: FILE, size_gb: 4, verdict: { engine: 'llama_cpp', ctx: 32768 } }], recommended: 0 },
};
const launchFiles = {}; // library id -> { engine, context, model }

let settings = clone({ current_model: { repo: LLAMA, file: FILE, engine: 'llama_cpp' }, presets: {}, library_files: {} });
let failCurrent = false;
let holdCurrent = null;
let calls = [];
let settingsCalls = [];
let launchWrites = [];

function reset() {
  settings = clone({ current_model: { repo: LLAMA, file: FILE, engine: 'llama_cpp' }, presets: {}, library_files: {} });
  calls = []; settingsCalls = []; launchWrites = [];
  failCurrent = false; holdCurrent = null; confirmAnswer = true;
  toasts.length = 0; paramsView.innerHTML = '';
  location.hash = '#/models/downloaded';
  S.current = clone(settings.current_model);
  S.settings = clone(settings);
  S.library = [LLAMA_ROW, STRATA_ROW, VERSIONS_V2_ROW, VERSIONS_MAIN_ROW];
  S.cards.clear();
  S.instance = { state: 'stopped' };
  S.run = null;
  S.downloads.clear();
}
const applyPatch = (patch) => {
  if ('current_model' in patch) {
    const v = patch.current_model;
    if (v == null || (typeof v === 'object' && Object.keys(v).length === 0)) delete settings.current_model;
    else settings.current_model = clone(v);
  }
  if ('presets' in patch) settings.presets = clone(patch.presets);
  if ('library_files' in patch) settings.library_files = clone(patch.library_files);
};

globalThis.window.__TAURI__ = globalThis.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args?.req;
      calls.push([cmd, req]);
      switch (cmd) {
        case 'settings_get': return clone(settings);
        case 'settings_set': {
          const patch = req?.patch || {};
          settingsCalls.push(patch);
          if (holdCurrent && 'current_model' in patch) await holdCurrent(patch);
          if (failCurrent && 'current_model' in patch) throw REFUSAL;
          applyPatch(patch);
          return clone(settings);
        }
        case 'hub_call': {
          const { method, path: route, query, body } = req;
          if (route === '/models') return { status: 200, body: { data: [] } };
          if (route === '/models/params' && method === 'GET') {
            const id = decodeURIComponent((query.match(/model=([^&]+)/) || [])[1] || '');
            const f = launchFiles[id];
            return { status: 200, body: f ? { exists: true, file: { ...f, model: id } } : { exists: false, model: id } };
          }
          if (route === '/models/params' && method === 'POST') { launchWrites.push(body?.model || ''); return { status: 200, body: { file: body, fingerprint: { sha256: 'f' } } }; }
          if (route === '/params/catalog') return { status: 200, body: { params: [
            { key: 'context', group: 'basics', kind: 'number', label: 'params.context', description: 'params.context_why', supported: true, engines: ['llama_cpp', 'strata'] },
            { key: 'preset', group: 'basics', kind: 'enum', label: 'params.preset', description: 'params.preset_why', supported: true, options: ['balanced', 'long_context', 'low_vram'] },
            { key: 'extra_args', group: 'advanced', kind: 'raw', label: 'params.extra_args', description: 'params.extra_args_why', supported: true, engines: ['llama_cpp', 'strata'] },
          ] } };
          if (route === '/models/fit') return { status: 200, body: { report: { fits: true, need_vram_bytes: 0, need_ram_bytes: 0 } } };
          if (route === '/models/settings') return { status: 200, body: { settings: { profiles: [], default_profile: '' } } };
          return { status: 200, body: {} };
        }
        case 'hub_probe': return { layers: 32, ctx_train: 32768, kv_heads: 8, head_dim: 64, experts: 0 };
        case 'hub_search': return [cards[req.query]].filter(Boolean);
        case 'instance_start': return {};
        default: return {};
      }
    },
  },
  event: { listen: async () => () => {} },
};

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-strata-params-engine-'));
cpSync(js, dir, { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const file = (n) => new URL(`file:///${path.join(dir, n).replace(/\\/g, '/')}`);
const I = await import(file('i18n.js'));
I.setCatalogs({ en: EN, 'zh-CN': ZH });
I.setLanguage('en');
const store = await import(file('store.js'));
const assets = await import(file(path.join('screens', 'assets.js')));
const params = await import(file(path.join('screens', 'params.js')));
const workspace = await import(file(path.join('screens', 'workspace.js')));
const { S } = store;

const action = (row) => assets.actions['asset-params']({ dataset: { id: row.id } });
const pageId = (id) => decodeURIComponent((String(location.hash).match(/^#\/models\/params\/(.+)$/) || [])[1] || '');
const engineOf = () => (/strata\.exe/.test(paramsView.innerHTML) ? 'strata' : /llama-server\.exe/.test(paramsView.innerHTML) ? 'llama_cpp' : '');
const preview = () => {
  const m = paramsView.innerHTML.match(/<pre class="code"[^>]*>([\s\S]*?)<\/pre>/);
  return m ? m[1].replace(/&quot;/g, '"').replace(/&amp;/g, '&').replace(/&lt;/g, '<').replace(/&gt;/g, '>').trim() : '';
};
const openRow = async (row) => { await action(row); await params.render(); };
const currentWrites = () => settingsCalls.filter((p) => 'current_model' in p).map((p) => p.current_model);

// 1. A row whose card recommends Strata, after a llama.cpp selection: the card's engine, not the old one.
test('a Strata card after a llama.cpp selection takes Strata into the edited identity and its command plan', async () => {
  reset();
  await openRow(STRATA_ROW);
  assert.equal(pageId(), `${STRATA}/main/${FILE}`, 'the page opens the row the start reads');
  assert.equal(settings.current_model.repo, STRATA, 'the target row is the selection');
  assert.equal(settings.current_model.engine, 'strata', 'the target card decides the engine, not the previous llama.cpp one');
  assert.equal(S.current.engine, 'strata');
  assert.equal(engineOf(), 'strata', 'the page draws the Strata parameter set');
  assert.match(preview(), /strata\.exe --model .* --max-context/, 'the real command plan is the Strata one');
  assert.doesNotMatch(preview(), /llama-server\.exe/, 'no llama.cpp command is drawn for a Strata model');
});

test('the reverse move takes the llama.cpp default, not the Strata engine just used', async () => {
  reset();
  S.current = { repo: STRATA, file: FILE, engine: 'strata' };
  S.settings = clone(settings = { ...settings, current_model: clone(S.current) });
  await openRow(LLAMA_ROW);
  assert.equal(pageId(), `${LLAMA}/main/${FILE}`);
  assert.equal(settings.current_model.engine, 'llama_cpp', 'the llama.cpp row does not inherit the Strata engine');
  assert.equal(S.current.engine, 'llama_cpp');
  assert.equal(engineOf(), 'llama_cpp');
  assert.match(preview(), /llama-server\.exe -m .* -c 8192/, "the real command plan is the llama.cpp one (the default context, not the Strata one)");
  assert.doesNotMatch(preview(), /strata\.exe/);
});

test('an existing launch file binding wins over the card recommendation', async () => {
  reset();
  // The file is the person's saved choice; the card says llama.cpp, the file says strata.
  cards[STRATA].engines = ['llama_cpp'];
  cards[STRATA].engine_default = 'llama_cpp';
  cards[STRATA].files[0].verdict.engine = 'llama_cpp';
  launchFiles[`${STRATA}/main/${FILE}`] = { engine: 'strata', context: 4096, schemaVersion: 1, preset: 'balanced' };
  try {
    await openRow(STRATA_ROW);
    assert.equal(settings.current_model.engine, 'strata', 'the saved binding is not overridden by a card guess');
    assert.match(preview(), /strata\.exe --model .* --max-context 4096/);
  } finally {
    delete launchFiles[`${STRATA}/main/${FILE}`];
    cards[STRATA].engines = ['strata', 'llama_cpp'];
    cards[STRATA].engine_default = 'strata';
    cards[STRATA].files[0].verdict.engine = 'strata';
  }
});

test('opening the row that is already the selection changes nothing, not even its engine', async () => {
  reset();
  S.current = { repo: STRATA, file: FILE, engine: 'strata' };
  S.settings = clone(settings = { ...settings, current_model: clone(S.current) });
  await openRow(STRATA_ROW);
  assert.equal(pageId(), `${STRATA}/main/${FILE}`);
  assert.equal(currentWrites().length, 0, 'the same identity is a read, not a current_model write');
  assert.equal(S.current.engine, 'strata');
});

// 2. A revisionless folder named v2 is a row of its own: its file id names the folder, so the parameters page, its
// save, a reopen and the start all mean v2 — never main, even when main holds a file with the same name. A pinned row
// still names its commit, and an identityless Prepare request (no row information) still takes the backend's main default.
const btn = () => ({ classList: { add() {}, remove() {} } });
const savePage = async () => { await params.actions['params-save'](btn()); };
const reopen = async (row) => { location.hash = '#/models/downloaded'; await openRow(row); };
const startNow = async () => {
  await workspace.actions['ws-main'](btn());
  const reqs = calls.filter(([c]) => c === 'instance_start');
  return reqs.length ? reqs[reqs.length - 1][1] : null;
};
const lastWrite = () => launchWrites[launchWrites.length - 1] || '';
const toastTexts = () => toasts.map((x) => x.textContent);

for (const [label, library] of [
  ['v2 listed first', [VERSIONS_V2_ROW, VERSIONS_MAIN_ROW]],
  ['main listed first', [VERSIONS_MAIN_ROW, VERSIONS_V2_ROW]],
]) {
  test(`main/v2, ${label}: the v2 row opens, saves and starts v2, and the main row stays main`, async () => {
    reset();
    S.library = [...library, LLAMA_ROW, STRATA_ROW];
    S.current = { repo: LLAMA, file: FILE, engine: 'llama_cpp' };
    S.settings = clone(settings = { ...settings, current_model: clone(S.current) });
    // The clicked v2 row names its own folder through the listing's file id.
    await openRow(VERSIONS_V2_ROW);
    assert.equal(pageId(), `${VERSIONS}/v2/${FILE}`, 'the v2 row opens the v2 page');
    assert.equal(settings.current_model.repo, VERSIONS, 'the target row becomes the selection');
    assert.equal(settings.current_model.library_id, `${VERSIONS}/v2/${FILE}`, 'the selection carries the clicked row');
    assert.equal(settings.current_model.revision, undefined, 'v2 is a folder name, not a revision');
    assert.equal(S.current.library_id, `${VERSIONS}/v2/${FILE}`);
    await savePage();
    assert.equal(lastWrite(), `${VERSIONS}/v2/${FILE}`, 'the v2 row saves its own launch file');
    await reopen(VERSIONS_V2_ROW);
    assert.equal(pageId(), `${VERSIONS}/v2/${FILE}`, 'a reopen names the same row');
    const started = await startNow();
    assert.equal(started.repo, VERSIONS);
    assert.equal(started.file, FILE);
    assert.equal(started.library_id, `${VERSIONS}/v2/${FILE}`, 'the start names the clicked row, not main');
    assert.equal(started.revision, undefined, 'a folder name is never sent as a revision');
    assert.ok(!launchWrites.includes(`${VERSIONS}/main/${FILE}`), 'no main launch file is written for the v2 row');
    // The main row keeps its own identity; a start of it names main's own file id.
    await openRow(VERSIONS_MAIN_ROW);
    assert.equal(pageId(), `${VERSIONS}/main/${FILE}`);
    assert.equal(settings.current_model.library_id, `${VERSIONS}/main/${FILE}`);
    await savePage();
    assert.equal(lastWrite(), `${VERSIONS}/main/${FILE}`, 'the main row saves main');
    await reopen(VERSIONS_MAIN_ROW);
    assert.equal(pageId(), `${VERSIONS}/main/${FILE}`);
    const mainStarted = await startNow();
    assert.equal(mainStarted.library_id, `${VERSIONS}/main/${FILE}`);
    assert.equal(mainStarted.revision, undefined);
  });
}

test('an identityless Prepare request keeps the backend default: main for a revisionless selection', async () => {
  reset();
  S.library = [VERSIONS_V2_ROW, VERSIONS_MAIN_ROW, LLAMA_ROW];
  S.current = { repo: VERSIONS, file: FILE, engine: 'llama_cpp' };
  S.settings = clone(settings = { ...settings, current_model: clone(S.current) });
  assert.equal(params.currentId(), `${VERSIONS}/main/${FILE}`, 'the no-row entry names the row a start reads');
  assert.equal(settingsCalls.length, 0, 'resolving the id is a read, not a current_model write');
});

for (const [label, library] of [
  ['main listed first', [VERSIONS_MAIN_ROW, VERSIONS_PIN_ROW]],
  ['commit listed first', [VERSIONS_PIN_ROW, VERSIONS_MAIN_ROW]],
]) {
  test(`a fixed commit, ${label}: the explicit revision survives the page, its save and the start plan`, async () => {
    reset();
    S.library = [...library, LLAMA_ROW, STRATA_ROW];
    S.current = { repo: LLAMA, file: FILE, engine: 'llama_cpp' };
    S.settings = clone(settings = { ...settings, current_model: clone(S.current) });
    await openRow(VERSIONS_PIN_ROW);
    assert.equal(pageId(), `${VERSIONS}/${PIN}/${FILE}`, 'the page is the pinned revision, not main');
    assert.equal(S.current.revision, PIN, 'the selection keeps the revision');
    await savePage();
    assert.equal(lastWrite(), `${VERSIONS}/${PIN}/${FILE}`, 'the save writes the pinned launch file');
    await reopen(VERSIONS_PIN_ROW);
    assert.equal(pageId(), `${VERSIONS}/${PIN}/${FILE}`, 'reopening the commit row keeps the revision');
    assert.equal(S.current.revision, PIN);
    const started = await startNow();
    assert.equal(started.repo, VERSIONS);
    assert.equal(started.revision, PIN, 'the next explicit start sends the pinned revision');
    assert.ok(!launchWrites.includes(`${VERSIONS}/main/${FILE}`), 'the commit save never writes main');
  });
}

// 3. The guards of the entry.
test('a running download asks before the selection changes, and a declined answer leaves it alone', async () => {
  reset();
  S.run = { task_id: 'task-1', plan: { repo: STRATA, file: FILE }, steps: { download: { state: 'running' } }, finished: false };
  confirmAnswer = false;
  await action(STRATA_ROW);
  assert.equal(settings.current_model.repo, LLAMA, 'the saved selection is untouched when the stop is declined');
  assert.equal(S.current.repo, LLAMA);
  assert.equal(location.hash, '#/models/downloaded', 'nothing opened');
  assert.equal(settingsCalls.length, 0, 'no selection was written');
});

test('a refused save keeps the saved selection and does not open the page', async () => {
  reset();
  failCurrent = true;
  await action(STRATA_ROW);
  assert.equal(settings.current_model.repo, LLAMA, 'the backend kept the old selection');
  assert.equal(S.current.repo, LLAMA, 'the page is restored to what is really saved');
  assert.equal(location.hash, '#/models/downloaded', 'a refused click is not a navigation');
  assert.equal(toasts.length, 1);
  assert.match(toasts[0].textContent, /was not saved|not saved/i);
});

test('the page waits for the selection write; a click while it is pending is not a second model', async () => {
  reset();
  let release;
  let held = false;
  holdCurrent = async () => { if (!held) { held = true; await new Promise((r) => { release = r; }); } };
  const clicked = action(STRATA_ROW);
  for (let i = 0; i < 30 && !held; i++) await new Promise((r) => setImmediate(r));
  assert.equal(held, true, 'the current_model write was held');
  assert.equal(S.current.repo, STRATA, 'the page paints the clicked row at once');
  assert.equal(S.current.engine, 'strata', 'and paints the engine the target binding resolves');
  assert.equal(location.hash, '#/models/downloaded', 'the page is not opened before the write answers');
  release();
  await clicked;
  assert.equal(settings.current_model.engine, 'strata', 'the held write lands with the target engine');
  assert.match(location.hash, /^#\/models\/params\//, 'and only then the page opens');
});
