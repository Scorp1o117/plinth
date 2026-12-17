// Issue #291, the selection half: a multi-quantisation row's file picker names one file, and that file must be the
// selection that is saved. A live/local card lists one file of a model (the recommended one), so the card lookup must
// not turn a chosen Q8 into the Q4 the card recommends. The same rule holds when the file comes from a catalogue card
// (a variant id spelling), and a file neither the card nor the library row holds is refused instead of replaced.
//
// The real modules run in Node (a temp copy, the `window.__TAURI__` bridge stubbed), the way
// tools/test-current-model-save.mjs loads them. No webview, no disk outside the temp copy, no network.
// Run: node --test tools/test-model-selection-291.mjs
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
    append() {}, remove() {}, animate: () => ({ finished: Promise.resolve(), cancel() {} }),
    addEventListener() {}, setAttribute() {}, getAttribute: () => null, removeAttribute() {},
    querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
    focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {}, close() { node.open = false; },
    get textContent() { return String(node.innerHTML || '').replace(/<[^>]*>/g, ' ').replace(/\s+/g, ' ').trim(); },
    set textContent(v) { node.innerHTML = v; },
    ...extra,
  };
  return node;
}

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
const Q4 = 'Eight-Q4_K_M.gguf';
const Q8 = 'Eight-Q8_0.gguf';
const OLD = { repo: 'local/Twins', file: Q4, engine: 'llama_cpp' };
const TWINS = {
  id: 'local/Twins@imported', repo: 'local/Twins', name: 'Twins', source: 'import', size_gb: 8.2,
  path: 'X:\\models\\local\\Twins\\imported',
  files: [
    { name: Q4, size_gb: 4.1, kind: 'model', id: 'local/Twins/imported/Eight-Q4_K_M.gguf' },
    { name: Q8, size_gb: 4.1, kind: 'model', id: 'local/Twins/imported/Eight-Q8_0.gguf' },
  ],
};
// What a live/local card answers for this row today: one file, the recommended Q4. It is not a list of every file.
const CARD = {
  repo: 'local/Twins', name: 'Twins', local: true, offline: false, recommended: 0,
  engines: ['llama_cpp'], engine_default: 'llama_cpp',
  files: [{
    name: Q4, variant_id: '', size_gb: 4.1, quant: 'Q4_K_M', split: 1, recommended: true,
    verdict: { level: 'smooth', engine: 'llama_cpp', ctx: 65536 },
  }],
};
const REFUSAL = JSON.stringify({ code: 'settings_not_saved', params: { detail: 'Access is denied. (os error 5)' } });

let settings = clone({ current_model: OLD, theme: 'light', library_files: {}, presets: {} });
let calls = [];
let failWrite = () => false;
let resolveParams = null;
const applyPatch = (patch) => {
  if ('current_model' in patch) {
    const v = patch.current_model;
    if (v == null || (typeof v === 'object' && Object.keys(v).length === 0)) delete settings.current_model;
    else settings.current_model = clone(v);
  }
  if ('library_files' in patch) settings.library_files = clone(patch.library_files);
  if ('theme' in patch) settings.theme = patch.theme;
};
let cards = {};
globalThis.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args?.req;
      calls.push([cmd, req]);
      if (cmd === 'settings_get') return clone(settings);
      if (cmd === 'settings_set') {
        const patch = req?.patch || {};
        if (failWrite(patch)) throw REFUSAL;
        applyPatch(patch);
        return clone(settings);
      }
      if (cmd === 'hub_call' && req?.path === '/models/params' && resolveParams) {
        return { status: 200, body: await resolveParams(req.query) };
      }
      if (cmd === 'hub_call' && req?.path === '/models/settings') {
        return { status: 200, body: { profiles: [] } };
      }
      if (cmd === 'hub_search') {
        const c = cards[req?.query];
        // `api.search` answers a list of cards (the raw bridge shape); `card()` takes the first one.
        if (c) return [clone(c)];
        throw JSON.stringify({ code: 'hub_unreachable', params: {} });
      }
      return {};
    },
  },
  event: { listen: async () => () => {} },
};

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-model-selection-291-'));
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
const { S } = store;

function setup({ current = OLD, library = [TWINS], card = CARD } = {}) {
  settings = clone({ current_model: current, theme: 'light', library_files: {}, presets: {} });
  calls = [];
  failWrite = () => false;
  resolveParams = null;
  cards = card ? { [card.repo]: clone(card) } : {};
  S.current = clone(current);
  S.settings = clone(settings);
  S.library = clone(library);
  S.instance = { state: 'stopped' };
  S.run = null;
  S.downloads.clear();
  S.cards.clear();
  toasts.length = 0;
  location.hash = '#/models/downloaded';
}

const saved = () => settings.current_model;
const writes = (key) => calls.filter(([cmd, req]) => cmd === 'settings_set' && req?.patch && key in req.patch).map(([, req]) => req.patch);

test('the row file picker saves the Q8 the person chose, not the Q4 a one-file card recommends', async () => {
  setup();
  // The picker hands the row's own file (what `fp-go` passes): repo local/Twins, file Eight-Q8_0.gguf.
  await assets.useFile(TWINS, { name: Q8 }, false);
  assert.equal(saved()?.repo, 'local/Twins');
  assert.equal(saved()?.file, Q8, 'the chosen file is the saved selection');
  assert.equal(saved()?.engine, 'llama_cpp');
  assert.equal(writes('current_model').at(-1)?.current_model?.file, Q8, 'the disk write names the Q8 too');
  assert.equal(toasts.length, 1);
  assert.match(toasts[0].textContent, /Twins/);
});

test('the models page pick of an explicit file the card does not list keeps that file', async () => {
  setup();
  const used = await models.pick('local/Twins', Q8, 'workspace');
  assert.equal(used, true);
  assert.equal(saved()?.file, Q8);
  assert.equal(location.hash, '#/workspace');
});

test('Launch Parameters keeps a legacy repo+file selection on its imported row (#364)', async () => {
  const legacy = { repo: 'local/Twins', file: Q8, engine: 'llama_cpp' };
  setup({ current: legacy });
  // No library id, no revision, and no picker preference: an upgrade from a build before file ids existed.
  assert.equal(S.settings.library_files[TWINS.id], undefined);
  await assets.actions['asset-params']({ dataset: { id: TWINS.id } });
  assert.equal(location.hash, '#/models/params/' + encodeURIComponent(TWINS.files[1].id), 'the old current file Q8 is opened, not the first file Q4');
  assert.deepEqual(saved(), legacy, 'opening Launch Parameters does not silently change the saved selection');
  assert.equal(writes('current_model').length, 0, 'no selection write happens for the row already selected');
});

test('a Find Models selection opens Launch Parameters for the same imported file', async () => {
  setup();
  S.settings.library_files[TWINS.id] = Q4;
  assert.equal(await models.pick(TWINS.repo, Q8, 'workspace'), true);
  await assets.actions['asset-params']({ dataset: { id: TWINS.id } });
  assert.equal(saved()?.file, Q8);
  assert.equal(saved()?.library_id, TWINS.files[1].id);
  assert.equal(location.hash, '#/models/params/' + encodeURIComponent(TWINS.files[1].id));
  assert.equal(writes('current_model').length, 1);
});

test('a local catalogue pick does not bind an ambiguous imported file to the first folder', async () => {
  const other = clone(TWINS);
  other.id = TWINS.repo + '@imported-two';
  other.files = other.files.map((f) => ({ ...f, id: f.id.replace('/imported/', '/imported-two/') }));
  setup({ library: [TWINS, other] });
  assert.equal(await models.pick(TWINS.repo, Q8, 'workspace'), false);
  assert.deepEqual(saved(), OLD);
  assert.equal(writes('current_model').length, 0);
});

test('an explicit file that neither the card nor a library row holds is refused, never replaced by the card file', async () => {
  setup({ library: [] });
  const used = await models.pick('local/Twins', Q8, 'prepare');
  assert.equal(used, false, 'no other file is offered as the answer');
  assert.deepEqual(saved(), OLD, 'the saved selection is untouched');
  assert.deepEqual(writes('current_model'), [], 'nothing was written for another file');
  assert.equal(location.hash, '#/models/downloaded', 'the page stays where the person was');
});

test('a catalogue variant id still resolves to the file it names, and is not replaced by the recommendation', async () => {
  setup({
    card: { ...CARD, files: [{ ...CARD.files[0], name: 'Eight-Q8_0', variant_id: 'Eight-Q8_0', quant: 'Q8_0', verdict: { level: 'smooth', engine: 'llama_cpp', ctx: 131072 } }] },
  });
  const used = await models.pick('local/Twins', 'Eight-Q8_0', 'prepare');
  assert.equal(used, true);
  assert.equal(saved()?.file, Q8, 'the real file name of the variant is saved');
});

test('a failed save keeps the saved selection and never substitutes another file', async () => {
  setup();
  failWrite = (patch) => 'current_model' in patch;
  await assets.useFile(TWINS, { name: Q8 }, false);
  assert.deepEqual(saved(), OLD, 'the Q8 was not saved, so the saved Q4 stays');
  assert.equal(S.current?.file, Q4, 'the page shows the saved selection');
  assert.equal(location.hash, '#/models/downloaded', 'no navigation on a refused save');
  assert.equal(toasts.length, 1);
  assert.match(toasts[0].textContent, /The model choice was not saved/);
  assert.equal(writes('current_model').length, 1, 'only the refused Q8 write reached the bridge');
});

test('a pick with no file still takes the card recommendation (the models page ask is unchanged)', async () => {
  setup();
  const used = await models.pick('local/Twins', null, 'prepare');
  assert.equal(used, true);
  assert.equal(saved()?.file, Q4, 'the recommended file is the answer when no file was named');
});

test('the saved selection carries the row revision when the row has one', async () => {
  const pinned = { ...TWINS, id: 'SC117/Twins@main', repo: 'SC117/Twins', revision: 'main', source: 'download' };
  setup({ library: [pinned], card: { ...CARD, repo: 'SC117/Twins', local: false } });
  await assets.useFile(pinned, { name: Q8 }, false);
  assert.deepEqual(saved(), { repo: 'SC117/Twins', file: Q8, engine: 'llama_cpp', revision: 'main' });
});

const switched = () => calls.filter(([cmd]) => cmd === 'instance_switch').map(([, req]) => req);

function pickWhileRunning(row, file = Q8) {
  S.instance = { ...OLD, state: 'running', pid: 42, port: 15342 };
  assets.chooseFiles(row, true);
  assets.actions['fp-file']({ dataset: { file } });
  return assets.actions['fp-go']();
}

for (const revision of [null, 'v2']) {
  test(`a live switch uses the selected GGUF's launch binding (${revision || 'imported'})`, async () => {
    const row = clone(TWINS);
    if (revision) {
      row.revision = revision;
      row.id = row.repo + '@' + revision;
      for (const f of row.files) f.id = row.repo + '/' + revision + '/' + f.name;
    }
    const id = row.files[1].id;
    setup({ library: [row] });
    resolveParams = async (query) => {
      assert.equal(query, 'model=' + encodeURIComponent(id));
      return { exists: true, file: { engine: 'strata' } };
    };
    await pickWhileRunning(row);
    assert.deepEqual(switched(), [{
      repo: row.repo, file: Q8, engine: 'strata', preset: null, profile: null,
      revision, ...(revision ? {} : { library_id: id }),
    }]);
    assert.equal(saved()?.engine, 'strata');
    assert.equal(saved()?.file, Q8);
  });
}

test('a running process that changes during the launch-binding lookup is not switched', async () => {
  setup();
  resolveParams = async () => {
    S.instance = { ...S.instance, pid: 43 };
    return { exists: true, file: { engine: 'strata' } };
  };
  await pickWhileRunning(TWINS);
  assert.deepEqual(switched(), []);
  assert.equal(writes('current_model').length, 0);
  assert.equal(saved()?.file, Q4);
});

test('picking the already-running file does not query or restart the engine', async () => {
  const id = TWINS.files[0].id;
  setup({ current: { ...OLD, library_id: id } });
  S.instance = { ...OLD, state: 'running', pid: 42, port: 15342, library_id: id, path: TWINS.path };
  assets.chooseFiles(TWINS, true);
  assets.actions['fp-file']({ dataset: { file: Q4 } });
  await assets.actions['fp-go']();
  assert.deepEqual(switched(), []);
  assert.equal(calls.filter(([cmd, req]) => cmd === 'hub_call' && req?.path === '/models/params').length, 0);
});

for (const binding of ['llama_cpp', 'strata']) {
  test(`selecting an already-running GGUF with a stale engine choice and ${binding} binding`, async () => {
    const id = TWINS.files[0].id;
    // The person last opened Parameters for the other GGUF in this repository.
    setup({ current: { ...OLD, file: Q8, engine: 'strata', library_id: TWINS.files[1].id } });
    S.instance = { ...OLD, state: 'running', pid: 42, port: 15342, library_id: id, path: TWINS.path };
    resolveParams = async (query) => {
      assert.equal(query, 'model=' + encodeURIComponent(id));
      return { exists: true, file: { engine: binding } };
    };
    assets.chooseFiles(TWINS, true);
    assets.actions['fp-file']({ dataset: { file: Q4 } });
    await assets.actions['fp-go']();
    assert.equal(calls.filter(([cmd, req]) => cmd === 'hub_call' && req?.path === '/models/params').length, 1);
    if (binding === OLD.engine) {
      assert.deepEqual(switched(), []);
      assert.equal(writes('current_model').length, 0);
      assert.equal(saved()?.file, Q8);
    } else {
      assert.equal(switched().length, 1);
      assert.equal(switched()[0].engine, binding);
      assert.equal(switched()[0].library_id, id);
    }
    assert.equal(location.hash, '#/workspace');
  });
}

test('matching GGUF names and bindings still switch when the revisions differ', async () => {
  const row = clone(TWINS);
  row.revision = 'v2';
  row.id = row.repo + '@v2';
  for (const f of row.files) f.id = row.repo + '/v2/' + f.name;
  setup({ library: [row], current: { ...OLD, file: Q8, engine: 'strata', revision: 'main' } });
  S.instance = { ...OLD, state: 'running', pid: 42, port: 15342, revision: 'main' };
  resolveParams = async (query) => {
    assert.equal(query, 'model=' + encodeURIComponent(row.files[0].id));
    return { exists: true, file: { engine: OLD.engine } };
  };
  assets.chooseFiles(row, true);
  assets.actions['fp-file']({ dataset: { file: Q4 } });
  await assets.actions['fp-go']();
  assert.equal(switched().length, 1);
  assert.equal(switched()[0].revision, 'v2');
  assert.equal(switched()[0].engine, OLD.engine);
});
