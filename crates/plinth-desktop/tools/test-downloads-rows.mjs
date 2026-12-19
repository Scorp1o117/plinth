// The downloads rows of a finished transfer (review of #274, R3 and the legacy localStorage records): which library a
// row belongs to, what a row that cannot open a model shows instead of a dead button, and the upgrade of the records a
// build without per-library history left behind. The real `store.js` and `screens/downloads.js` are imported against a
// stubbed bridge, so the rows, the upgrade and the wording are the ones that ship.
// Run: node --test tools/test-downloads-rows.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');

/* ---------- the bridge and the page ---------- */
const noop = () => {};
const calls = [];
const kept = new Map(); // this window's localStorage
const view = {
  innerHTML: '', children: [],
  append() {}, remove() {}, setAttribute() {}, closest: () => null,
  querySelector: () => null, querySelectorAll: () => [],
  classList: { add() {}, remove() {}, contains: () => false },
};
const toasts = { ...view, append() {}, matches: () => false, hidePopover() {}, showPopover() {} };
globalThis.window = {
  addEventListener: noop,
  matchMedia: () => ({ matches: false, addEventListener: noop, removeEventListener: noop }),
  localStorage: {
    getItem: (k) => (kept.has(k) ? kept.get(k) : null),
    setItem: (k, v) => kept.set(k, String(v)),
    removeItem: (k) => kept.delete(k),
  },
  __TAURI__: {
    core: { invoke: async (cmd, args) => { calls.push([cmd, args]); return {}; } },
    event: { listen: async () => noop },
  },
};
globalThis.document = {
  hidden: false,
  addEventListener: noop,
  createElement: () => ({ animate: () => ({ finished: Promise.resolve() }), remove() {}, classList: { add() {}, remove() {} } }),
  querySelector: (sel) => (sel === '#toasts' ? toasts : sel === '[data-view=downloads]' ? view : null),
  querySelectorAll: () => [],
  getElementById: () => null,
  documentElement: { dataset: {}, style: { setProperty() {} } },
};
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.location = { hash: '' };

const store = await import('../ui/js/store.js');
const downloads = await import('../ui/js/screens/downloads.js');
const i18n = await import('../ui/js/i18n.js');
const { S } = store;
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));
const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
i18n.setCatalogs({ 'zh-CN': zh, en });
i18n.setLanguage('en');

const repo = 'o/r', file = 'f.gguf';
const main = { repo, id: repo + '@main', files: [{ name: file }], path: 'D:\\Plinth\\models\\o\\r\\main' };
const row = (over = {}) => ({ id: 'A', repo, file, smart_source_commit: 'a'.repeat(40), outcome: 'done', ended_ms: Date.now() - 3600e3, ...over });
const KEY = 'plinth.downloads.recent';
const saved = (list) => kept.set(KEY, JSON.stringify(list));
const stored = () => JSON.parse(kept.get(KEY) || '[]');

/** A page settled on one library, with the history the backend answered for it. */
function page({ history = [], legacy = [], library = [main], error = false, root = 'D:\\Plinth', resolved = 'D:\\Plinth', settings = null, indexing = false } = {}) {
  S.settings = settings || { library_root: resolved, library_roots_info: [{ path: root, resolved, active: true }] };
  S.library = library;
  S.libraryIndexing = indexing;
  S.history = history;
  S.historyError = error;
  S.historyRoot = root;
  S.historyRootResolved = resolved;
  S.downloads.clear();
  S.run = null;
  S.modelsFocus = null;
  kept.clear();
  if (legacy.length) saved(legacy);
  calls.length = 0;
  view.innerHTML = '';
}

test('a finished row of the library on screen opens its model', () => {
  page({ history: [row()] });
  downloads.render();
  assert.match(view.innerHTML, /data-action="dl-open-model"/, 'the row offers the model it can open');
  assert.doesNotMatch(view.innerHTML, /data-action="dl-locate"/);
  downloads.actions['dl-open-model']({ dataset: { record: 'A' } });
  assert.equal(S.modelsFocus, main.id);
});

test('a record of a build without per-library history is upgraded when the backend history vouches for it', () => {
  const old = row();
  page({ history: [old], legacy: [old] });
  downloads.render();
  // The upgrade is written back: the record now names the library the backend resolved, and it is not stamped twice.
  assert.equal(stored()[0].library_root_resolved, 'D:\\Plinth');
  assert.equal(stored()[0].library_root, 'D:\\Plinth');
  assert.match(view.innerHTML, /data-action="dl-open-model"/, 'the upgraded row opens its model');
  downloads.actions['dl-open-model']({ dataset: { record: 'A' } });
  assert.equal(S.modelsFocus, main.id);
  const before = kept.get(KEY);
  downloads.render();
  assert.equal(kept.get(KEY), before, 'a settled page writes nothing');
});

test('a record nothing vouches for stays in the list, says why, and offers the folder to look in', async () => {
  const old = row();
  page({ history: [], legacy: [old] });
  downloads.render();
  assert.match(view.innerHTML, /data-record-id="A"/, 'the row is kept: the history is not dropped');
  assert.doesNotMatch(view.innerHTML, /data-action="dl-open-model"/, 'no button that can only report a failure');
  assert.match(view.innerHTML, /data-action="dl-locate"/, 'the way to find the files by hand');
  assert.match(view.innerHTML, new RegExp(en['downloads.row_library_unknown'].slice(0, 24).replace(/[.*+?^${}()|[\]\\]/g, '\\$&')), 'the reason is worded on the row');
  assert.deepEqual(stored(), [old], 'nothing is stamped and nothing is rewritten');
  // The entry does something real: it opens the folder of the model the row names, or the library.
  await downloads.actions['dl-locate']({ dataset: { record: 'A' } });
  assert.deepEqual(calls.at(-1), ['reveal_path', { req: { path: main.path } }]);
  // Clicking the model of a row that cannot open it never navigates.
  downloads.actions['dl-open-model']({ dataset: { record: 'A' } });
  assert.equal(S.modelsFocus, null);
});

test('a record stamped for another library stays closed after a library switch', async () => {
  const old = { ...row(), library_root: 'D:\\Plinth', library_root_resolved: 'D:\\Plinth' };
  page({ legacy: [old], root: 'E:\\Other', resolved: 'E:\\Other', library: [{ ...main, path: 'E:\\Other\\models\\o\\r\\main' }] });
  downloads.render();
  assert.doesNotMatch(view.innerHTML, /data-action="dl-open-model"/);
  assert.match(view.innerHTML, /data-action="dl-locate"/);
  downloads.actions['dl-open-model']({ dataset: { record: 'A' } });
  assert.equal(S.modelsFocus, null, 'the row of the library that is no longer on screen opens nothing');
  // The folder to look in is the library the row came from, not the one on screen.
  await downloads.actions['dl-locate']({ dataset: { record: 'A' } });
  assert.deepEqual(calls.at(-1), ['reveal_path', { req: { path: 'D:\\Plinth' } }]);
});

test('while the library is still being read a row claims nothing it cannot know', () => {
  page({ history: [row()], library: [], indexing: true });
  downloads.render();
  assert.doesNotMatch(view.innerHTML, /data-action="dl-open-model"/);
  assert.doesNotMatch(view.innerHTML, /data-action="dl-locate"/);
  assert.doesNotMatch(view.innerHTML, /not in this model library any more/, 'no sentence about a library that is still being read');
  assert.match(view.innerHTML, /data-action="dl-details"/, 'the row keeps what is always true');
  // The same row once the library has landed says what it knows.
  page({ history: [row()], library: [] });
  downloads.render();
  assert.match(view.innerHTML, /data-action="dl-locate"/);
});

test('a row whose model is gone from the library says so and offers its folder', async () => {
  page({ history: [row()], library: [] });
  downloads.render();
  assert.doesNotMatch(view.innerHTML, /data-action="dl-open-model"/);
  assert.match(view.innerHTML, /data-action="dl-locate"/);
  assert.match(view.innerHTML, /not in this model library any more/);
  downloads.actions['dl-open-model']({ dataset: { record: 'A' } });
  assert.equal(S.modelsFocus, null);
  await downloads.actions['dl-locate']({ dataset: { record: 'A' } });
  assert.deepEqual(calls.at(-1), ['reveal_path', { req: { path: 'D:\\Plinth' } }], 'with no model to point at, the library folder itself');
});

test('a row whose history the backend could not read opens nothing and is not stamped', () => {
  const old = row();
  page({ history: [], legacy: [old], error: true });
  downloads.render();
  assert.doesNotMatch(view.innerHTML, /data-action="dl-open-model"/);
  assert.deepEqual(stored(), [old], 'an unreadable history vouches for nothing');
  downloads.actions['dl-open-model']({ dataset: { record: 'A' } });
  assert.equal(S.modelsFocus, null);
});

test('a row that is no longer in the list does nothing at all', async () => {
  page({ history: [], legacy: [] });
  downloads.render();
  downloads.actions['dl-open-model']({ dataset: { record: 'gone' } });
  assert.equal(S.modelsFocus, null);
  await downloads.actions['dl-locate']({ dataset: { record: 'gone' } });
  assert.deepEqual(calls, [], 'no command is sent for a row that is not there');
});

test('every reason a row can be refused is worded in both languages', () => {
  const reasons = new Set();
  const verdictOf = (over, pageOver) => {
    page(pageOver);
    return downloads.historyVerdict(row(over));
  };
  const known = { library_root: 'D:\\Plinth', library_roots_info: [{ path: 'D:\\Plinth', resolved: 'D:\\Plinth', active: true }, { path: 'E:\\Other', resolved: 'E:\\Other', active: false }] };
  reasons.add(verdictOf({}, { history: [] }).reason);                                  // nothing vouches for the library
  reasons.add(verdictOf({ library_root: 'E:\\Other' }, { history: [row()], settings: known }).reason);   // another library
  reasons.add(verdictOf({}, { history: [], error: true }).reason);                       // history unreadable
  reasons.add(verdictOf({}, { history: [row()], library: [] }).reason);                  // model gone
  reasons.add(verdictOf({}, { history: [row(), row({ id: 'B', smart_source_commit: 'c'.repeat(40), ended_ms: Date.now() })] }).reason); // superseded main
  reasons.add(verdictOf({}, { history: [row()], library: [main, { ...main }] }).reason);  // two models of one version
  reasons.add(downloads.historyVerdict({ id: 'A', repo }).reason);                        // no file to open
  for (const key of [...reasons, 'downloads.locate_in_folder', 'downloads.locate_failed']) {
    assert.ok(key, 'every verdict names a reason');
    for (const [lang, cat] of [['en', en], ['zh-CN', zh]]) {
      assert.equal(typeof cat[key], 'string', `${key} is worded in ${lang}`);
      assert.ok(cat[key].length > 0, `${key} is not empty in ${lang}`);
    }
    assert.doesNotMatch(en[key], /[\u3400-\u9fff]/, `${key} holds no Chinese in English`);
    assert.doesNotMatch(zh[key], /。$/, `${key} ends the way zh-CN sentences end`);
  }
  assert.equal(reasons.size, 7, 'each refusal has its own reason');
});

test('byte ticks preserve download controls for two tasks while phase or row changes redraw', () => {
  page({});
  const rows = new Map();
  const originalQuery = view.querySelectorAll;
  const originalById = document.getElementById;
  const makeRow = (id) => {
    const attrs = {};
    const bar = { dataset: {}, style: { setProperty() {} }, setAttribute(k, v) { attrs[k] = v; } };
    const text = Object.fromEntries([
      '.download-percent strong', '.download-percent span',
      '.download-metrics > span:first-child b', '.download-metrics > span:nth-child(2) b',
    ].map(k => [k, { textContent: '' }]));
    return {
      id, dataset: { downloadRow: id.slice('download-'.length) },
      controls: [{ action: 'dl-cancel' }, { action: 'dl-details' }], attrs, text,
      getAttribute: (k) => k === 'id' ? id : null,
      hasAttribute: (k) => k === 'data-download-row',
      getBoundingClientRect: () => ({ top: 0, left: 0 }),
      querySelector: (k) => k === '.download-progress' ? bar : text[k],
    };
  };
  let markup = '';
  Object.defineProperty(view, 'innerHTML', {
    configurable: true,
    get: () => markup,
    set(value) {
      markup = value;
      rows.clear();
      for (const m of value.matchAll(/id="(download-[^"]+)" data-download-row=/g)) rows.set(m[1], makeRow(m[1]));
    },
  });
  view.querySelectorAll = (sel) => ['.download-row', '[data-download-row]'].includes(sel) ? [...rows.values()] : [];
  document.getElementById = (id) => rows.get(id) || null;
  const run = (task_id) => ({
    task_id, mode: 'download_only', plan: { repo, file },
    steps: { download: { state: 'running', phase: 'downloading', bytes_done: 1000, bytes_total: 10000 } },
  });
  try {
    const a = run('a'), b = run('b');
    S.downloads.set('a', a);
    S.downloads.set('b', b);
    downloads.render();
    const first = rows.get('download-a'), second = rows.get('download-b');
    const [cancel, details] = first.controls;
    a.steps.download.bytes_done = 3000;
    b.steps.download.bytes_done = 5000;
    downloads.update('run');
    assert.equal(rows.get('download-a')?.controls[0], cancel, 'Cancel stays mounted');
    assert.equal(rows.get('download-a')?.controls[1], details, 'Details stays mounted');
    assert.equal(rows.get('download-b'), second, 'other active task also stays mounted');
    assert.equal(first.text['.download-percent strong'].textContent, '30%');
    assert.equal(String(second.attrs['aria-valuenow']), '50');

    a.steps.download.state = 'paused';
    downloads.update('run');
    assert.notEqual(rows.get('download-a'), first, 'a phase change redraws the actions');
    assert.match(markup, /data-action="dl-resume" data-task="a"/);
    assert.match(markup, /data-action="dl-pause" data-task="b"/);

    S.downloads.delete('a');
    downloads.update('run');
    assert.equal(rows.has('download-a'), false, 'a completed or cancelled task leaves the active list');
    assert.equal(rows.has('download-b'), true);

    // The backend snapshot can arrive after removal, with no further change to task B.
    S.history = [row({ id: 'ended-a', outcome: 'cancelled', name: 'Ended download A' })];
    downloads.update('run');
    assert.match(markup, /Ended download A/);
    S.partials = [{ file: 'recoverable.gguf', bytes_done: 2000, bytes_total: 10000 }];
    downloads.update('run');
    assert.match(markup, /recoverable\.gguf/);
    S.historyError = true;
    downloads.update('run');
    assert.match(markup, /role="alert"/);

    const settled = rows.get('download-b');
    b.steps.download.bytes_done = 7000;
    downloads.update('run');
    assert.equal(rows.get('download-b'), settled, 'the new snapshot does not disable subsequent in-place ticks');
    assert.equal(settled.text['.download-percent strong'].textContent, '70%');
  } finally {
    S.partials = [];
    S.historyError = false;
    delete view.innerHTML;
    view.innerHTML = '';
    view.querySelectorAll = originalQuery;
    document.getElementById = originalById;
  }
});
