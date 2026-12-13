// Issue #361: the same-timing edges around a current-model save.
//
// The switch writes `library_files`, then `current_model`. Two orderings are not reachable with a visible click in a
// short run, so they are pinned here with a simulated bridge and the real UI modules: a Start pressed while the
// `current_model` write is still in flight (the page has painted the choice but the backend has not saved it), and a
// failure whose follow-up settings read answers late (after a newer click). A refusal must restore the confirmed
// selection at once and word it, a stale read must not replace newer settings (including `library_files`), and no
// Start may name a model the backend has not saved — nor may a refused or superseded click start the old one later.
// Run: node --test tools/test-current-model-race.mjs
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
// The toast's own timer is not what is under test: run it as soon as it is scheduled.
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
    set textContent(v) { node.innerHTML = v; }, ...extra,
  };
  return node;
}
const toasts = [];
const toastHost = fakeEl({ id: 'toasts' });
toastHost.append = (el) => { toasts.push(el); };
globalThis.document = {
  documentElement: { lang: 'en', dataset: {}, style: { setProperty() {} } },
  hidden: false, activeElement: null, addEventListener() {},
  querySelector: (s) => (s === '#toasts' ? toastHost : fakeEl()),
  querySelectorAll: () => [], createElement: () => fakeEl(), body: fakeEl(), getElementById: () => null,
};
globalThis.location = { hash: '#/models/downloaded' };

const clone = (v) => structuredClone(v);
const FILE = 'model-Q4_K_M.gguf';
const OLD = { repo: 'acme/twin', file: FILE, engine: 'llama_cpp' };
const A = { repo: 'acme/other', file: FILE, engine: 'llama_cpp', library_id: 'acme/other/main/model-Q4_K_M.gguf' };
const B = { repo: 'acme/twin', file: FILE, engine: 'llama_cpp', revision: '0123456789abcdef0123456789abcdef01234567' };
const C = { repo: 'acme/other', file: FILE, engine: 'llama_cpp', revision: '2222222222222222222222222222222222222222' };
const ROW_OTHER = { id: 'acme/other@main', repo: 'acme/other', path: 'X:\\models\\acme\\other', size_gb: 3.6, files: [{ name: FILE, size_gb: 3.6, kind: 'model', id: 'acme/other/main/model-Q4_K_M.gguf' }] };
const ROW_TWIN = { id: 'acme/twin@main', repo: 'acme/twin', path: 'X:\\models\\acme\\twin', size_gb: 3.6, files: [{ name: FILE, size_gb: 3.6, kind: 'model', id: 'acme/twin/main/model-Q4_K_M.gguf' }] };
const ROW_TWIN_PIN = { id: `acme/twin@${B.revision}`, repo: 'acme/twin', revision: B.revision, path: 'X:\\models\\acme\\twin', size_gb: 3.6, files: [{ name: FILE, size_gb: 3.6, kind: 'model', id: `acme/twin/${B.revision}/model-Q4_K_M.gguf` }] };
const ROW_OTHER_PIN = { id: `acme/other@${C.revision}`, repo: 'acme/other', revision: C.revision, path: 'X:\\models\\acme\\other', size_gb: 3.6, files: [{ name: FILE, size_gb: 3.6, kind: 'model', id: `acme/other/${C.revision}/model-Q4_K_M.gguf` }] };
const REFUSAL = JSON.stringify({ code: 'settings_not_saved', params: { detail: 'Access is denied. (os error 5)' } });

let settings = clone({ current_model: OLD, theme: 'light', library_files: {}, presets: {} });
let calls = [];
let writeSeq = 0;
let readSeq = 0;
let readStarted = 0;
let failWrite = () => false;
let beforeWrite = async () => {};
let readHook = null; // async (snapshot, n) => void: called after the snapshot was taken, before it answers
let startCalls = 0;
let lastStart = null;
let switchCalls = 0;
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
      if (cmd === 'settings_get') {
        const snap = clone(settings);
        const n = ++readSeq;
        if (readHook) { readStarted += 1; await readHook(snap, n); }
        return snap;
      }
      if (cmd === 'settings_set') {
        const patch = req?.patch || {};
        const n = ++writeSeq;
        await beforeWrite(patch, n);
        if (failWrite(patch, n)) throw REFUSAL;
        applyPatch(patch);
        return clone(settings);
      }
      if (cmd === 'instance_switch') { switchCalls += 1; return {}; }
      if (cmd === 'instance_start') { startCalls += 1; lastStart = req; return {}; }
      return {};
    },
  },
  event: { listen: async () => () => {} },
};

// The real modules from a temp copy, so their relative imports resolve.
const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-current-model-race-'));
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
const workspace = await import(file(path.join('screens', 'workspace.js')));
const { S } = store;
const notes = [];
store.subscribe((what) => notes.push(what));
const tick = () => new Promise((r) => setImmediate(r));
const flush = async (n = 8) => { for (let i = 0; i < n; i++) await tick(); };
const patched = (key) => calls.filter(([cmd, req]) => cmd === 'settings_set' && req?.patch && key in req.patch).map(([, req]) => req.patch);
const toastTexts = () => toasts.map((t) => t.textContent);
const btn = () => ({ classList: { add() {}, remove() {} } });

function reset({ current = OLD, library = null, instance = { state: 'stopped' } } = {}) {
  settings = clone({ current_model: current, theme: 'light', library_files: {}, presets: {} });
  calls = []; writeSeq = 0; readSeq = 0; readStarted = 0;
  failWrite = () => false; beforeWrite = async () => {}; readHook = null;
  startCalls = 0; lastStart = null; switchCalls = 0;
  S.current = clone(current); S.settings = clone(settings); S.library = library ? clone(library) : [];
  S.instance = clone(instance); S.run = null; S.downloads.clear(); S.cards.clear();
  toasts.length = 0; notes.length = 0; location.hash = '#/models/downloaded';
}

test('a Start pressed while the current-model write is in flight is refused, and the refusal starts nothing later', async () => {
  reset({ library: [ROW_OTHER, ROW_TWIN] });
  let releaseWrite;
  let held = false;
  beforeWrite = async (patch) => { if ('current_model' in patch && !held) { held = true; await new Promise((resolve) => { releaseWrite = resolve; }); } };
  failWrite = (patch) => 'current_model' in patch;
  const use = assets.actions['asset-use']({ dataset: { id: ROW_OTHER.id } });
  await flush();
  try {
    assert.deepEqual(S.current, A, 'the page paints the choice before the save answers');
    assert.equal(startCalls, 0);

    // Manual navigation to the Studio, then Start inside the pending window.
    await workspace.actions['ws-main'](btn());
    await flush();
    assert.equal(startCalls, 0, 'no Start request may name a selection the backend has not saved');
    assert.equal(toasts.length, 1, 'the blocked Start is worded, not silent');
    assert.match(toastTexts()[0], /still being saved/);
    assert.deepEqual(calls.filter(([cmd]) => cmd === 'instance_start'), [], 'nothing reached the backend');
  } finally { releaseWrite(); }
  await use;
  await flush();
  assert.deepEqual(S.current, OLD, 'the page is back on the saved model');
  assert.equal(startCalls, 0, 'neither the refused nor the saved model is started on this click');
  assert.equal(toastTexts().filter((x) => /not saved/.test(x)).length, 1, 'one refusal message');
  assert.deepEqual(patched('current_model').map((p) => p.current_model.repo), ['acme/other'], 'one attempted write, no automatic repeat');

  // The next explicit click is a normal Start and names the saved model.
  await workspace.actions['ws-main'](btn());
  await flush();
  assert.equal(startCalls, 1);
  assert.equal(lastStart.repo, OLD.repo);
  assert.equal(lastStart.file, FILE);
  assert.equal(lastStart.engine, OLD.engine);
  assert.equal(lastStart.revision, OLD.revision);
});

test('a pending save that lands starts nothing by itself; the next click starts the now-saved model', async () => {
  reset({ library: [ROW_TWIN_PIN, ROW_TWIN] });
  let releaseWrite;
  let held = false;
  beforeWrite = async (patch) => { if ('current_model' in patch && !held) { held = true; await new Promise((resolve) => { releaseWrite = resolve; }); } };
  const use = assets.actions['asset-use']({ dataset: { id: ROW_TWIN_PIN.id } });
  await flush();
  try {
    assert.deepEqual(S.current, B, 'the page paints the pinned choice');
    await workspace.actions['ws-main'](btn());
    await flush();
    assert.equal(startCalls, 0, 'a Start in the pending window is refused while the save is not answered');
  } finally { releaseWrite(); }
  await use;
  await flush();
  assert.deepEqual(S.current, B);
  assert.deepEqual(settings.current_model, B);
  assert.equal(startCalls, 0, 'the blocked click is not replayed after the save lands');
  await workspace.actions['ws-main'](btn());
  await flush();
  assert.equal(startCalls, 1);
  assert.equal(lastStart.repo, B.repo);
  assert.equal(lastStart.revision, B.revision, 'the request names the saved revision');
});

test('start-fallback during a pending save neither writes nor starts, and a refusal starts nothing', async () => {
  reset({ library: [ROW_OTHER, ROW_TWIN], instance: { state: 'error', repo: OLD.repo, file: OLD.file, engine: 'llama_cpp', fallback: { engine: 'strata' } } });
  let releaseWrite;
  let held = false;
  beforeWrite = async (patch) => { if ('current_model' in patch && !held) { held = true; await new Promise((resolve) => { releaseWrite = resolve; }); } };
  failWrite = (patch) => 'current_model' in patch;
  const use = assets.actions['asset-use']({ dataset: { id: ROW_OTHER.id } });
  await flush();
  const writesBefore = patched('current_model').length;
  const fallback = workspace.actions['start-fallback'](btn());
  await flush();
  try {
    assert.equal(startCalls, 0, 'the offered engine is not started while a selection save is in flight');
    assert.equal(patched('current_model').length, writesBefore, 'no second selection write is queued by the refused click');
    assert.equal(toasts.length, 1);
    assert.match(toastTexts()[0], /still being saved/);
  } finally { releaseWrite(); }
  await use;
  await flush();
  await fallback;
  await flush();
  assert.equal(startCalls, 0, 'the refusal path starts nothing');
  assert.deepEqual(S.current, OLD);
});

test('a refused save restores the confirmed selection at once; a held follow-up read changes nothing when it answers', async () => {
  reset();
  let releaseRead;
  readHook = async () => { await new Promise((resolve) => { releaseRead = resolve; }); };
  failWrite = (patch) => 'current_model' in patch;
  const refusedP = store.setCurrent(A, { loadCard: false });
  await flush();
  try {
    assert.equal(readStarted, 1, 'the follow-up read was issued');
    // The page must already be restored while the read is still held: the refusal cannot wait for it.
    assert.deepEqual(S.current, OLD, 'the page shows the saved model before the read answers');
    assert.deepEqual(S.settings.current_model, OLD);
    assert.deepEqual(notes, ['run', 'current'], 'one redraw restored the saved selection');
    assert.equal(toasts.length, 1);
    assert.match(toastTexts()[0], /The model choice was not saved/);
  } finally { releaseRead(); }
  const refused = await refusedP;
  await flush();
  assert.equal(refused.ok, false);
  assert.deepEqual(refused.selection, OLD);
  assert.deepEqual(S.current, OLD, 'the late read agrees and changes nothing');
  assert.deepEqual(S.settings.current_model, OLD);
  assert.equal(toasts.length, 1);
  assert.deepEqual(notes, ['run', 'current'], 'no second redraw for an unchanged saved value');
});

test('a later refusal falls back to the second click at once, and its held read does not rewrite the page', async () => {
  reset();
  let releaseRead;
  readHook = async () => { await new Promise((resolve) => { releaseRead = resolve; }); };
  failWrite = (patch, n) => n === 3 && 'current_model' in patch;
  const first = store.setCurrent(A, { loadCard: false, report: false });
  const second = store.setCurrent(B, { loadCard: false, report: false });
  const third = store.setCurrent(C, { loadCard: false });
  await flush(12);
  try {
    // The last click's fallback must be on the page while its read is still held.
    assert.deepEqual(S.current, B, 'the refused last click falls back to the second click, before its read answers');
    assert.deepEqual(S.settings.current_model, B);
    assert.deepEqual(settings.current_model, B);
    assert.equal(toasts.length, 1, 'only the latest failure reports');
    assert.equal(toastTexts().filter((x) => /not saved/.test(x)).length, 1);
    assert.deepEqual(notes, ['run', 'run', 'run', 'current'], 'one redraw for the fallback');
    assert.equal(patched('current_model').length, 3, 'three clicks, three writes, no retry write');
  } finally { releaseRead(); }
  await Promise.all([first, second, third]);
  await flush();
  assert.deepEqual(S.current, B, 'the late read of the third click does not change the page');
  assert.deepEqual(S.settings.current_model, B);
  assert.equal(toasts.length, 1);
  assert.deepEqual(notes, ['run', 'run', 'run', 'current']);
});

test('a superseded failure read cannot replace newer settings, current_model or the remembered file map', async () => {
  reset({ library: [ROW_OTHER, ROW_TWIN_PIN, ROW_OTHER_PIN] });
  let releaseRead;
  readHook = async () => { await new Promise((resolve) => { releaseRead = resolve; }); };
  // The first click's selection write fails (#2); its library_files write (#1) landed. The later clicks all save.
  failWrite = (patch, n) => n === 2 && 'current_model' in patch;
  const first = assets.actions['asset-use']({ dataset: { id: ROW_OTHER.id } });
  await flush();
  try {
    assert.equal(readStarted, 1, 'the refused click is reading the saved settings back');
    assert.deepEqual(S.current, OLD, 'the refused click already restored the saved model');
    const second = assets.actions['asset-use']({ dataset: { id: ROW_TWIN_PIN.id } });
    await second;
    await flush();
    await flush();
    assert.deepEqual(S.current, B, 'the later click saved');
    assert.deepEqual(S.settings.current_model, B);
    assert.deepEqual(S.settings.library_files, { [ROW_OTHER.id]: FILE, [ROW_TWIN_PIN.id]: FILE }, 'the later remembered file is in the live settings copy');
  } finally { releaseRead(); }
  await first;
  await flush();
  // The stale read answered after the newer click: it must not have replaced the live settings.
  assert.deepEqual(S.current, B);
  assert.deepEqual(S.settings.current_model, B, 'the stale read did not replace the newer current_model');
  assert.deepEqual(S.settings.library_files, { [ROW_OTHER.id]: FILE, [ROW_TWIN_PIN.id]: FILE }, 'the stale read did not drop the later remembered file');
  assert.equal(toasts.length, 1, 'the refused click reported once, before the newer click');
  assert.match(toastTexts()[0], /The model choice was not saved/);
  // A third click writes the live map: the later click's file must still be there on disk.
  await assets.actions['asset-use']({ dataset: { id: ROW_OTHER_PIN.id } });
  await flush();
  assert.deepEqual(settings.current_model, C);
  assert.deepEqual(settings.library_files, { [ROW_OTHER.id]: FILE, [ROW_TWIN_PIN.id]: FILE, [ROW_OTHER_PIN.id]: FILE }, 'the later remembered file survives the next write');
});
