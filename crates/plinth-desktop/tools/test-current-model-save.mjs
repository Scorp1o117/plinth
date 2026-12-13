// Issue #345 follow-up: a current-model choice that cannot be saved must not become the page's model.
//
// The model switch writes two desktop settings in order (`library_files`, then `current_model`). This pins what
// the page does when either write fails: the actually saved selection is the page's, the failure is worded in the
// UI's language, nothing is started, a second quick click is not rolled back by the first one's late failure, and
// an empty selection is cleared (or restored) the same way. The real modules run in Node (a temp copy, the
// `window.__TAURI__` bridge stubbed), the way test-model-files.mjs loads them.
// Run: node --test tools/test-current-model-save.mjs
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
// The toast's own 2.8 s timer is not what is under test: run it as soon as it is scheduled so the test keeps the
// message it recorded without waiting for it.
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
    append() {}, remove() {}, animate: () => ({ finished: Promise.resolve(), cancel() {} }),
    addEventListener() {}, setAttribute() {}, getAttribute: () => null, removeAttribute() {},
    querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
    focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {},
    get textContent() { return String(node.innerHTML || '').replace(/<[^>]*>/g, ' ').replace(/\s+/g, ' ').trim(); },
    set textContent(v) { node.innerHTML = v; },
    ...extra,
  };
  return node;
}

// The toasts the page shows: `toast()` appends one element to #toasts, which is what the page reads back.
const toasts = [];
const toastHost = fakeEl({ id: 'toasts' });
toastHost.append = (el) => { toasts.push(el); };
globalThis.document = {
  documentElement: { lang: 'en', dataset: {}, style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (s) => (s === '#toasts' ? toastHost : fakeEl()),
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
  getElementById: () => null,
};
globalThis.location = { hash: '#/models/downloaded' };

const clone = (v) => structuredClone(v);
const OLD = { repo: 'acme/twin', file: 'model-Q4_K_M.gguf', engine: 'llama_cpp' };
const A = { repo: 'acme/other', file: 'model-Q4_K_M.gguf', engine: 'llama_cpp' };
const PIN = { repo: 'acme/twin', file: 'model-Q4_K_M.gguf', engine: 'llama_cpp', revision: '0123456789abcdef0123456789abcdef01234567' };
const ROW_FILE = { name: 'model-Q4_K_M.gguf', size_gb: 3.6, kind: 'model', id: 'acme/other/main/model-Q4_K_M.gguf' };
const ROW = {
  id: 'acme/other@main', repo: 'acme/other', path: 'X:\\models\\acme\\other', size_gb: 3.6,
  files: [ROW_FILE],
};
// What a click on that row saves now: the row's own file id, so a start reads that folder and not whichever folder holds
// the same file name (issue #378).
const A_ROW = { ...A, library_id: ROW_FILE.id };
const REFUSAL = JSON.stringify({ code: 'settings_not_saved', params: { detail: 'Access is denied. (os error 5)' } });

// The bridge: settings are one object, `settings_set` applies the patch unless this test refuses it, and
// `settings_get` answers what the disk would hold. `beforeWrite` lets a test hold one write open, so two clicks
// can overlap exactly as they do on the page.
let settings = clone({ current_model: OLD, theme: 'light', library_files: {}, presets: {} });
let calls = [];
let failWrite = () => false;
let beforeWrite = async () => {};
const applyPatch = (patch) => {
  if ('current_model' in patch) {
    const v = patch.current_model;
    if (v == null || (typeof v === 'object' && Object.keys(v).length === 0)) delete settings.current_model;
    else settings.current_model = clone(v);
  }
  if ('library_files' in patch) settings.library_files = clone(patch.library_files);
  if ('theme' in patch) settings.theme = patch.theme;
};
globalThis.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args?.req;
      calls.push([cmd, req]);
      if (cmd === 'settings_get') return clone(settings);
      if (cmd === 'settings_set') {
        const patch = req?.patch || {};
        if (beforeWrite) await beforeWrite(patch);
        if (failWrite(patch)) throw REFUSAL;
        applyPatch(patch);
        return clone(settings);
      }
      return {};
    },
  },
  event: { listen: async () => () => {} },
};

// The real modules from a temp copy, so their relative imports resolve.
const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-current-model-save-'));
cpSync(js, dir, { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const file = (n) => new URL(`file:///${path.join(dir, n).replace(/\\/g, '/')}`);
const I = await import(file('i18n.js'));
I.setCatalogs({
  en: JSON.parse(readFileSync(path.join(i18nDir, 'en.json'), 'utf8')),
  'zh-CN': JSON.parse(readFileSync(path.join(i18nDir, 'zh-CN.json'), 'utf8')),
});
I.setLanguage('en');
const store = await import(file('store.js'));
const assets = await import(file(path.join('screens', 'assets.js')));
const models = await import(file(path.join('screens', 'models.js')));
const engines = await import(file(path.join('screens', 'engines.js')));
const workspace = await import(file(path.join('screens', 'workspace.js')));
const { S } = store;

const notes = [];
store.subscribe((what) => notes.push(what));

function setup({ current = OLD, library = null, instance = { state: 'stopped' } } = {}) {
  settings = clone({ current_model: current, theme: 'light', library_files: {}, presets: {} });
  calls = [];
  failWrite = () => false;
  beforeWrite = async () => {};
  S.current = clone(current);
  S.settings = clone(settings);
  S.library = library ? clone(library) : [];
  S.instance = clone(instance);
  S.run = null;
  S.downloads.clear();
  S.cards.clear();
  toasts.length = 0;
  notes.length = 0;
  location.hash = '#/models/downloaded';
}

const tick = () => new Promise((r) => setImmediate(r));
const patched = (key) => calls.filter(([cmd, req]) => cmd === 'settings_set' && req?.patch && key in req.patch).map(([, req]) => req.patch);
const toastTexts = () => toasts.map((t) => t.textContent);

test('a failed current-model save returns the page to the saved selection, reports it, and notifies', async () => {
  setup();
  failWrite = (patch) => 'current_model' in patch;
  const result = await store.setCurrent(A, { loadCard: false });
  assert.equal(result.ok, false);
  assert.deepEqual(S.current, OLD, 'the page shows the selection that is actually saved');
  assert.deepEqual(settings.current_model, OLD, 'the backend/disk were not changed');
  assert.deepEqual(S.settings.current_model, OLD, 'the page copy of the settings is the saved one');
  assert.deepEqual(result.selection, OLD);
  assert.equal(result.error.code, 'settings_not_saved');
  assert.deepEqual(notes, ['run', 'current'], 'the abandoned run and one redraw for the restored selection');
  assert.equal(toasts.length, 1, 'exactly one error message');
  assert.match(toastTexts()[0], /The model choice was not saved: Access is denied\. \(os error 5\)\./);
  assert.match(toastTexts()[0], /try again/i, 'the message says the click can be retried');
  assert.deepEqual(calls.map(([cmd]) => cmd), ['settings_set', 'settings_get'], 'the failed write is followed by a read of the saved settings');
});

test('the refusal is worded in the language the page is in (zh-CN)', async () => {
  setup();
  I.setLanguage('zh-CN');
  failWrite = (patch) => 'current_model' in patch;
  try {
    const result = await store.setCurrent(A, { loadCard: false });
    assert.equal(result.ok, false);
    assert.equal(S.current.repo, OLD.repo);
    assert.equal(toasts.length, 1);
    assert.match(toastTexts()[0], /模型选择没有保存下来：Access is denied\. \(os error 5\)。/);
    assert.match(toastTexts()[0], /请再试一次/);
  } finally {
    I.setLanguage('en');
  }
});

test('a successful save publishes the backend answer and keeps the new selection', async () => {
  setup();
  const result = await store.setCurrent(PIN, { loadCard: false });
  assert.equal(result.ok, true);
  assert.deepEqual(S.current, PIN);
  assert.deepEqual(S.settings.current_model, PIN, 'the page copy follows the saved answer, not a stale mirror');
  assert.deepEqual(settings.current_model, PIN);
  assert.deepEqual(notes, ['run', 'current']);
  assert.equal(toasts.length, 0);
  assert.deepEqual(calls.map(([cmd]) => cmd), ['settings_set'], 'a successful save needs no follow-up read');
});

test('two quick choices end on the later one even when the earlier write fails last', async () => {
  setup();
  let releaseA;
  let releaseB;
  beforeWrite = (patch) => new Promise((resolve) => {
    if ('current_model' in patch && patch.current_model?.repo === 'acme/other') releaseA = resolve;
    else releaseB = resolve;
  });
  failWrite = (patch) => 'current_model' in patch && patch.current_model?.repo === 'acme/other';
  const first = store.setCurrent(A, { loadCard: false, report: false });
  await tick();
  const second = store.setCurrent(PIN, { loadCard: false, report: false });
  await tick();
  // Only the first write has reached the backend: it is held open. Release it as a failure.
  assert.equal(releaseA instanceof Function, true);
  releaseA();
  await tick();
  await tick();
  releaseB();
  await Promise.all([first, second]);
  assert.deepEqual(S.current, PIN, 'the later click is the page selection');
  assert.deepEqual(settings.current_model, PIN, 'the later write is the one saved');
  assert.deepEqual(S.settings.current_model, PIN);
  assert.equal(toasts.length, 0, 'a superseded failure does not report');
  const writes = patched('current_model');
  assert.deepEqual(writes.map((p) => p.current_model.repo), ['acme/other', 'acme/twin'], 'writes reach the disk in click order');
});

test('the later failure falls back to what the earlier click actually saved', async () => {
  setup();
  let releaseA;
  let releaseB;
  beforeWrite = (patch) => new Promise((resolve) => {
    if ('current_model' in patch && patch.current_model?.repo === 'acme/other') releaseA = resolve;
    else releaseB = resolve;
  });
  failWrite = (patch) => 'current_model' in patch && patch.current_model?.repo === 'acme/twin';
  const first = store.setCurrent(A, { loadCard: false });
  await tick();
  const second = store.setCurrent(PIN, { loadCard: false });
  await tick();
  releaseA();
  await tick();
  await tick();
  releaseB();
  const [a, b] = await Promise.all([first, second]);
  assert.equal(a.ok, true);
  assert.equal(b.ok, false);
  assert.deepEqual(S.current, A, 'the page falls back to what was saved, not to the value before both clicks');
  assert.deepEqual(settings.current_model, A);
  assert.deepEqual(S.settings.current_model, A);
  assert.deepEqual(notes.filter((w) => w === 'current'), ['current'], 'one redraw for the fallback');
  assert.equal(toasts.length, 1, 'the latest failure reports once');
});

test('an empty selection that cannot be saved restores the saved model; a clear that saves leaves none', async () => {
  setup();
  failWrite = (patch) => 'current_model' in patch;
  const refused = await store.setCurrent(null, { loadCard: false });
  assert.equal(refused.ok, false);
  assert.deepEqual(S.current, OLD, 'a refused clear keeps the saved model');
  assert.deepEqual(S.settings.current_model, OLD);
  assert.equal(toasts.length, 1);

  setup();
  const cleared = await store.setCurrent(null, { loadCard: false });
  assert.equal(cleared.ok, true);
  assert.equal(S.current, null, 'a saved clear leaves no current model');
  assert.equal(S.settings.current_model, undefined);
  assert.equal(settings.current_model, undefined);
  assert.equal(toasts.length, 0);
});

test('a library_files failure does not stop the model change; a current_model failure does not navigate', async () => {
  setup({ library: [ROW] });
  // First write (the remembered file) fails; the model choice itself still saves.
  failWrite = (patch) => 'library_files' in patch;
  await assets.actions['asset-use']({ dataset: { id: ROW.id } });
  assert.equal(location.hash, '#/workspace', 'the model change goes on when only the remembered file failed');
  assert.deepEqual(settings.current_model, A_ROW, 'the selection was saved');
  assert.deepEqual(settings.library_files, {}, 'the remembered file was not saved — and the page knows it');
  assert.deepEqual(S.current, A_ROW);
  assert.equal(toasts.length, 0, 'the model was changed, so there is no false "not saved" message');

  // Second write (the selection) fails: the page stays where it was, on the saved model.
  setup({ library: [ROW] });
  failWrite = (patch) => 'current_model' in patch;
  await assets.actions['asset-use']({ dataset: { id: ROW.id } });
  assert.equal(location.hash, '#/models/downloaded', 'a failed selection does not navigate to the Studio');
  assert.deepEqual(S.current, OLD, 'the page keeps the saved model');
  assert.deepEqual(settings.current_model, OLD);
  assert.deepEqual(settings.library_files, { [ROW.id]: ROW.files[0].name }, 'the first write did land; it is only a remembered file');
  assert.equal(toasts.length, 1);
  assert.match(toastTexts()[0], /The model choice was not saved/);

  // Both writes fail: still the saved model, one message.
  setup({ library: [ROW] });
  failWrite = () => true;
  await assets.actions['asset-use']({ dataset: { id: ROW.id } });
  assert.equal(location.hash, '#/models/downloaded');
  assert.deepEqual(S.current, OLD);
  assert.deepEqual(settings.library_files, {});
  assert.equal(toasts.length, 1);
});

test('a refused model-card choice keeps the page where it was and claims no success', async () => {
  setup({ library: [ROW] });
  const card = { repo: 'acme/other', name: 'Other', recommended: 0, engines: ['llama_cpp'], engine_default: 'llama_cpp', files: [{ name: 'model-Q4_K_M.gguf', size_gb: 3.6, quant: 'Q4_K_M', verdict: { level: 'smooth', engine: 'llama_cpp', ctx: 8192 } }] };
  S.cards.set(card.repo, card);
  failWrite = (patch) => 'current_model' in patch;
  const used = await models.pick(card.repo, 'model-Q4_K_M.gguf', 'prepare');
  assert.equal(used, null, 'the caller is told the refusal was already worded, not that the card is unusable');
  assert.equal(location.hash, '#/models/downloaded', 'no navigation on a refused save');
  assert.deepEqual(S.current, OLD);
  assert.equal(toasts.length, 1);
  assert.match(toastTexts()[0], /The model choice was not saved/);
  assert.equal(toastTexts().some((t) => /^Selected /.test(t)), false, 'no success message for a model that was not saved');
});

test('a refused engine choice neither says "Selected" nor leaves the old engine highlighted', async () => {
  setup();
  failWrite = (patch) => 'current_model' in patch;
  await engines.actions['select-engine']({ dataset: { eng: 'strata' } });
  assert.deepEqual(S.current, OLD, "the saved engine is the engine the page shows again");
  assert.equal(toasts.length, 1);
  assert.match(toastTexts()[0], /The model choice was not saved/);
  assert.equal(toastTexts().some((t) => /^Selected /.test(t)), false);
});

test('a failed selection save never starts an engine, and a saved one starts the chosen engine', async () => {
  setup({ instance: { state: 'error', repo: OLD.repo, file: OLD.file, engine: 'llama_cpp', fallback: { engine: 'strata' } } });
  failWrite = (patch) => 'current_model' in patch;
  await workspace.actions['start-fallback']({ classList: { add() {}, remove() {} } });
  assert.equal(calls.filter(([cmd]) => cmd === 'instance_start').length, 0, 'the failed save must not start anything');
  assert.deepEqual(S.current, OLD, 'the page is back on the saved model');
  assert.equal(toasts.length, 1);
  assert.match(toastTexts()[0], /The model choice was not saved/);

  setup({ instance: { state: 'error', repo: OLD.repo, file: OLD.file, engine: 'llama_cpp', fallback: { engine: 'strata' } } });
  await workspace.actions['start-fallback']({ classList: { add() {}, remove() {} } });
  const start = calls.filter(([cmd]) => cmd === 'instance_start').at(-1);
  assert.equal(start?.[1]?.engine, 'strata', 'the start names the engine that was just saved');
  assert.equal(start?.[1]?.repo, OLD.repo);
  assert.deepEqual(S.current, { ...OLD, engine: 'strata' });
});
