// Issues #378/#345: a person who clicks one library row (the CLI writes `v2`, `v3` and `main` folders; only a commit is
// a revision) selects that row, and the parameters page, its save, the start, the probe and the instance info all name
// the same file. The row's exact listing file id (`owner/repo/<folder>/<file>`) is the identity; without one the old
// `main`-first default is kept, and a row that has gone is stopped instead of being replaced by another folder.
//
// The real store/assets/params/workspace modules run in Node on a synthetic library; window.__TAURI__ is the stub and the
// management routes are answered by it. No webview, no disk outside the temp copy, no network.
// Run: node --test tools/test-local-row-identity.mjs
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
const dialog = fakeEl({ id: 'dlg-confirm', returnValue: '' });
const filePicker = fakeEl({ id: 'dlg-file' });
dialog.addEventListener = (type, cb) => {
  if (type === 'close') queueMicrotask(() => { dialog.returnValue = 'ok'; dialog.open = false; cb(); });
};
globalThis.document = {
  documentElement: { lang: 'en', dataset: {}, style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (s) => {
    if (s === '[data-view=params]') return paramsView;
    if (s === '#toasts') return toastHost;
    if (s === '#dlg-confirm') return dialog;
    if (s === '#dlg-file') return filePicker;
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

const REPO = 'acme/versions';
const Q8 = 'model-Q8_0.gguf';
const Q4 = 'model-Q4_K_M.gguf';
const PIN = 'c'.repeat(40);
// A row as `library_list` writes it: the file id names the row's own folder.
const row = (folder, revision = null) => ({
  id: `${REPO}@${folder}`, repo: REPO, name: 'versions', source: 'download',
  path: `X:\\models\\acme\\versions\\${folder}`,
  files: [
    { id: `${REPO}/${folder}/${Q8}`, name: Q8, size_gb: 4, kind: 'model' },
    { id: `${REPO}/${folder}/${Q4}`, name: Q4, size_gb: 4, kind: 'model' },
  ],
  ...(revision ? { revision } : {}),
});
const MAIN = row('main');
const V2 = row('v2');
const V3 = row('v3');
const PIN_ROW = row(PIN, PIN);
const CARD = { repo: REPO, name: 'versions', engines: ['llama_cpp'], engine_default: 'llama_cpp', recommended: 0, files: [{ name: Q4, size_gb: 4, verdict: { engine: 'llama_cpp', ctx: 32768 } }] };

let settings = clone({ current_model: { repo: REPO, file: Q8, engine: 'llama_cpp' }, presets: {}, library_files: {} });
let startCalls = [];
let settingsWrites = [];
let launchWrites = [];
let probeCalls = [];
let failCurrent = false;

function reset({ library = [V2, MAIN], current = { repo: REPO, file: Q8, engine: 'llama_cpp' }, instance = { state: 'stopped' } } = {}) {
  settings = clone({ current_model: clone(current), presets: {}, library_files: {} });
  startCalls = []; settingsWrites = []; launchWrites = []; probeCalls = [];
  failCurrent = false;
  toasts.length = 0;
  location.hash = '#/models/downloaded';
  S.current = clone(current);
  S.settings = clone(settings);
  S.library = clone(library);
  S.cards.clear();
  S.cards.set(REPO, clone(CARD));
  S.instance = clone(instance);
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
      switch (cmd) {
        case 'settings_get': return clone(settings);
        case 'settings_set': {
          const patch = req?.patch || {};
          settingsWrites.push(patch);
          if (failCurrent && 'current_model' in patch) throw REFUSAL;
          applyPatch(patch);
          return clone(settings);
        }
        case 'hub_call': {
          const { method, path: route, query, body } = req;
          if (route === '/models') return { status: 200, body: { data: [] } };
          if (route === '/models/params' && method === 'GET') {
            const id = decodeURIComponent((query.match(/model=([^&]+)/) || [])[1] || '');
            return { status: 200, body: { exists: false, model: id } };
          }
          if (route === '/models/params' && method === 'POST') { launchWrites.push(body?.model || ''); return { status: 200, body: { file: body, fingerprint: { sha256: 'f' } } }; }
          if (route === '/params/catalog') return { status: 200, body: { params: [
            { key: 'context', group: 'basics', kind: 'number', label: 'params.context', description: 'params.context_why', supported: true, engines: ['llama_cpp'] },
            { key: 'preset', group: 'basics', kind: 'enum', label: 'params.preset', description: 'params.preset_why', supported: true, options: ['balanced', 'long_context', 'low_vram'] },
            { key: 'extra_args', group: 'advanced', kind: 'raw', label: 'params.extra_args', description: 'params.extra_args_why', supported: true, engines: ['llama_cpp'] },
          ] } };
          if (route === '/models/fit') return { status: 200, body: { report: { fits: true, need_vram_bytes: 0, need_ram_bytes: 0 } } };
          if (route === '/models/settings') return { status: 200, body: { settings: { profiles: [], default_profile: '' } } };
          return { status: 200, body: {} };
        }
        case 'hub_probe': { probeCalls.push(req); return { layers: 32, ctx_train: 32768, kv_heads: 8, head_dim: 64, experts: 0 }; }
        case 'hub_search': return [clone(CARD)];
        case 'instance_start': startCalls.push(req); return {};
        case 'instance_switch': startCalls.push(req); return {};
        default: return {};
      }
    },
  },
  event: { listen: async () => () => {} },
};

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-local-row-identity-'));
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
const { S, librarySelection, serverLibraryRow, isRunningSelection } = store;

const btn = () => ({ classList: { add() {}, remove() {} } });
const pageId = () => decodeURIComponent((String(location.hash).match(/^#\/models\/params\/(.+)$/) || [])[1] || '');
const currentWrites = () => settingsWrites.filter((p) => 'current_model' in p).map((p) => p.current_model);
const lastStart = () => startCalls.at(-1) || null;
const lastProbe = () => probeCalls.at(-1) || null;
const lastWrite = () => launchWrites.at(-1) || '';
const startNow = async () => { await workspace.actions['ws-main'](btn()); return lastStart(); };

test('the v2 row saves, opens, probes and starts v2 with main beside it, in both listing orders', async () => {
  for (const [n, library] of [[V2, MAIN], [MAIN, V2]].entries()) {
    reset({ library });
    // The explicit row file (the picker passes the listed entry).
    await assets.useFile(V2, V2.files[0], false);
    assert.deepEqual(settings.current_model, { repo: REPO, file: Q8, engine: 'llama_cpp', library_id: `${REPO}/v2/${Q8}` }, 'the saved selection is the clicked row, not main');
    assert.equal(location.hash, '#/workspace');
    // The Studio start names the same row; a folder is never sent as a revision.
    const started = await startNow();
    assert.equal(started.library_id, `${REPO}/v2/${Q8}`);
    assert.equal(started.revision, undefined);
    // The parameters page opens the row's own id, and its probe names that id.
    location.hash = '#/models/downloaded';
    await assets.actions['asset-params']({ dataset: { id: V2.id } });
    assert.equal(pageId(), `${REPO}/v2/${Q8}`, 'the page names v2, never main');
    assert.equal(currentWrites().at(-1)?.library_id, `${REPO}/v2/${Q8}`);
    await params.render();
    if (n === 0) {
      assert.equal(lastProbe()?.library_id, `${REPO}/v2/${Q8}`, 'the probe names the same row');
      assert.equal(lastProbe()?.file, Q8);
    }
    // Saving writes that row's launch file.
    await params.actions['params-save'](btn());
    assert.equal(lastWrite(), `${REPO}/v2/${Q8}`);
    // Reopening the same row lands on the same page.
    location.hash = '#/models/downloaded';
    await assets.actions['asset-params']({ dataset: { id: V2.id } });
    assert.equal(pageId(), `${REPO}/v2/${Q8}`);
    // The Q4 is its own file of the same row; choosing it saves the Q4 id.
    reset({ library });
    await assets.useFile(V2, V2.files[1], false);
    assert.equal(settings.current_model.file, Q4);
    assert.equal(settings.current_model.library_id, `${REPO}/v2/${Q4}`);
  }
});

test('without a main folder, the clicked v3 row saves and starts v3, in both listing orders', async () => {
  for (const library of [[V3, V2], [V2, V3]]) {
    reset({ library });
    await assets.useFile(V3, V3.files[0], false);
    assert.equal(settings.current_model.library_id, `${REPO}/v3/${Q8}`);
    const started = await startNow();
    assert.equal(started.library_id, `${REPO}/v3/${Q8}`, 'the start is v3, not the first folder on disk');
    assert.equal(started.revision, undefined);
    location.hash = '#/models/downloaded';
    await assets.actions['asset-params']({ dataset: { id: V3.id } });
    assert.equal(pageId(), `${REPO}/v3/${Q8}`);
  }
});

test('a row that has gone is refused by name: no main fallback, no start, no page, no download', async () => {
  reset({ library: [V2, MAIN] });
  await assets.useFile(V2, V2.files[0], false);
  const saved = clone(settings.current_model);
  // The library is refreshed and the row is gone; main still holds a file with the same name.
  S.library = [MAIN];
  assert.equal(librarySelection(saved), undefined, 'the vanished row is not the main row');
  assert.equal(params.currentId(), `${REPO}/v2/${Q8}`, 'the page keeps the vanished row, never main');
  // The instance that loaded v2 is still that row; a main instance with the same file name is not it.
  S.instance = { state: 'running', repo: REPO, file: Q8, engine: 'llama_cpp', library_id: `${REPO}/v2/${Q8}`, revision: null };
  assert.equal(serverLibraryRow(), null, 'a gone row is not shown as main');
  assert.equal(isRunningSelection({ repo: REPO, file: Q8, engine: 'llama_cpp', library_id: `${REPO}/v2/${Q8}` }), true, 'the running v2 is this selection');
  S.instance = { ...S.instance, library_id: `${REPO}/main/${Q8}` };
  assert.equal(serverLibraryRow(), MAIN, 'the main instance is matched by its own id');
  assert.equal(isRunningSelection({ repo: REPO, file: Q8, engine: 'llama_cpp', library_id: `${REPO}/v2/${Q8}` }), false, 'main is not the v2 selection');
  // A listing entry without an id cannot be told apart: the click stops and writes nothing.
  const blind = { ...V2, files: [{ name: Q8, size_gb: 4, kind: 'model' }, { name: Q4, size_gb: 4, kind: 'model' }] };
  reset({ library: [blind] });
  await assets.actions['asset-params']({ dataset: { id: blind.id } });
  assert.equal(location.hash, '#/models/downloaded', 'no page for a row that cannot be identified');
  assert.equal(settingsWrites.length, 0, 'nothing was written');
  assert.ok(toasts.some((x) => /cannot tell which library folder/i.test(x.textContent)), 'the refusal says it cannot tell');
});

test('a fixed commit row keeps its commit; an identityless old selection keeps main', async () => {
  reset({ library: [PIN_ROW, MAIN] });
  await assets.useFile(PIN_ROW, PIN_ROW.files[0], false);
  assert.deepEqual(settings.current_model, { repo: REPO, file: Q8, engine: 'llama_cpp', revision: PIN }, 'a pinned click is a revision, not a folder id');
  const started = await startNow();
  assert.equal(started.revision, PIN);
  assert.equal(started.library_id, undefined, 'no folder identity is needed for a commit');
  // A running commit is the selection the commit names, even though the selection carries no folder id.
  S.instance = { state: 'running', repo: REPO, file: Q8, engine: 'llama_cpp', revision: PIN, library_id: `${REPO}/${PIN}/${Q8}` };
  assert.equal(isRunningSelection({ repo: REPO, file: Q8, engine: 'llama_cpp', revision: PIN }), true);
  assert.equal(isRunningSelection({ repo: REPO, file: Q8, engine: 'llama_cpp', library_id: `${REPO}/v2/${Q8}` }), false, 'a v2 row is not the pinned commit');
  S.instance = { state: 'stopped' };
  // The parameters page of the commit saves under the commit's own id.
  location.hash = '#/models/downloaded';
  await assets.actions['asset-params']({ dataset: { id: PIN_ROW.id } });
  await params.render();
  assert.equal(pageId(), `${REPO}/${PIN}/${Q8}`);
  await params.actions['params-save'](btn());
  assert.equal(lastWrite(), `${REPO}/${PIN}/${Q8}`);

  // The old selection (no library id): the same main-first default as before.
  reset({ library: [V2, MAIN], current: { repo: REPO, file: Q8, engine: 'llama_cpp' } });
  assert.equal(params.currentId(), `${REPO}/main/${Q8}`, 'the identityless default still names main');
  assert.ok(librarySelection(S.current), 'the old selection is still one of this repository\'s rows');
  // Clicking main now records main's own id, so the row cannot stand in for v2 later.
  await assets.useFile(MAIN, MAIN.files[0], false);
  assert.equal(settings.current_model.library_id, `${REPO}/main/${Q8}`);
  assert.equal(lastStart(), null, 'a plain Use saves and navigates, and starts nothing by itself');
  assert.equal(await startNow().then((r) => r.library_id), `${REPO}/main/${Q8}`);
});

test('a refused save leaves the page on the saved row and starts nothing', async () => {
  reset({ library: [V2, MAIN] });
  failCurrent = true;
  await assets.useFile(V2, V2.files[0], false);
  assert.equal(location.hash, '#/models/downloaded', 'no navigation on a refused save');
  assert.deepEqual(S.current, { repo: REPO, file: Q8, engine: 'llama_cpp' }, 'the page is back on the saved selection');
  assert.equal(startCalls.length, 0);
  assert.ok(toasts.some((x) => /The model choice was not saved/.test(x.textContent)));
});

test('a downloaded GGUF uses its own recommended engine without replacing the clicked quant or folder', async () => {
  for (const engine of ['polystrata', 'strata']) {
    reset({ current: { repo: 'other/model', file: Q4, engine: 'llama_cpp' } });
    S.cards.set(REPO, { ...CARD, engine_default: engine, engines: [engine] });
    await assets.useFile(V2, V2.files[0], false);
    assert.deepEqual(settings.current_model, { repo: REPO, file: Q8, library_id: V2.files[0].id, engine });
  }
});

test('Launch Parameters follows the confirmed file when only the picker preference failed to save (#307)', async (t) => {
  const repo = 'local/Models';
  const files = ['Hy-MT3-1.8B-Q8_0.gguf', 'Qwen4-35B-A3B-Ultra.strata', 'Qwen4-35B-Q4_K_M.gguf', 'Gemma-Q6_K.gguf']
    .map((name) => ({ id: `${repo}/imported/${name}`, name, size_gb: 4, kind: 'model', hash_state: 'ok' }));
  const l = { id: repo + '@imported', repo, name: 'Models', path: 'X:\\models\\local\\Models\\imported', source: 'import', files, size_gb: 16 };
  const [first, chosen] = files;
  reset({ library: [l], current: null });
  S.cards.set(repo, { ...CARD, repo, name: l.name, local: true, files: [first] });
  await assets.useFile(l, first, false);
  const bridge = globalThis.__TAURI__.core, invoke = bridge.invoke, reads = [];
  t.after(() => { bridge.invoke = invoke; });
  bridge.invoke = async (cmd, args) => {
    const req = args?.req;
    if (cmd === 'settings_set' && req.patch.library_files) throw REFUSAL;
    if (cmd === 'hub_call' && req.path === '/models/params' && req.method === 'GET') {
      const model = new URLSearchParams(req.query).get('model');
      reads.push(model);
      const file = { schemaVersion: 1, model, preset: 'balanced', engine: model === chosen.id ? 'strata' : 'llama_cpp', context: model === chosen.id ? 24576 : 4096 };
      return { status: 200, body: { exists: true, model, file, fingerprint: { sha256: 'f' } } };
    }
    return invoke(cmd, args);
  };
  await assets.actions['asset-use']({ dataset: { id: l.id } });
  assets.actions['fp-file']({ dataset: { file: chosen.name } });
  await assets.actions['fp-go']();
  assert.equal(S.settings.library_files[l.id], first.name);
  assert.equal(S.current.library_id, chosen.id);
  assert.equal((await startNow()).library_id, chosen.id);
  const writes = currentWrites().length;
  location.hash = '#/models/downloaded';
  reads.length = 0;
  await assets.actions['asset-params']({ dataset: { id: l.id } });
  assert.equal(pageId(), chosen.id);
  assert.equal(currentWrites().length, writes, 'opening the current file does not secretly switch the model');
  await params.render();
  assert.equal(lastProbe()?.library_id, chosen.id);
  assert.equal(reads.at(-1), chosen.id);
  assert.match(paramsView.innerHTML, /id="ctx-num"[^>]*value="24576"/);
  await params.actions['params-save'](btn());
  assert.equal(lastWrite(), chosen.id);
  assert.equal(startCalls.length, 1);
});

test('Launch Parameters keeps the running file ahead of another confirmed selection on the same row (#307)', async () => {
  const current = { repo: REPO, file: Q8, library_id: V2.files[0].id, engine: 'llama_cpp' };
  const instance = { ...current, state: 'running', file: Q4, library_id: V2.files[1].id };
  reset({ library: [V2, MAIN], current, instance });
  S.settings.library_files[V2.id] = Q8;
  await assets.actions['asset-params']({ dataset: { id: V2.id } });
  assert.equal(pageId(), instance.library_id);
  assert.equal(startCalls.length, 0);
  assert.deepEqual(S.instance, instance);
});

test('Launch Parameters cannot borrow a selection from a different folder of the same repo (#307)', async () => {
  reset({ library: [V2, MAIN], current: { repo: REPO, file: Q4, library_id: V2.files[1].id, engine: 'llama_cpp' } });
  await assets.actions['asset-params']({ dataset: { id: MAIN.id } });
  assert.equal(pageId(), MAIN.files[0].id);
  assert.equal(startCalls.length, 0);
});
