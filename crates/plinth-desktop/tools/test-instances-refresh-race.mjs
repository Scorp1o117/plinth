// Targeted synthetic regression for overlapping instances_list reads (real UI store/api/screen
// modules over a synthetic Tauri bridge): only the latest request may write back or finish loading,
// covering late success/failure, a newer failure, library switch, post-action refresh and loading
// settlement. No real process, service, file or credential is touched.
// Run: node --test tools/test-instances-refresh-race.mjs
import assert from 'node:assert/strict';
import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-instances-race-'));
cpSync(path.join(ui, 'js'), dir, { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const file = (name) => pathToFileURL(path.join(dir, name));

const timers = [];
globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: true });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setInterval = () => 1;
globalThis.clearInterval = () => {};
globalThis.setTimeout = (fn, ms) => { const id = timers.length + 1; timers.push({ id, fn, ms }); return id; };
globalThis.clearTimeout = () => {};
globalThis.MutationObserver = class { observe() {} disconnect() {} };
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.HTMLDialogElement = class {};
const fakeEl = () => ({
  classList: { add() {}, remove() {}, contains: () => false, toggle() {} },
  style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0,
  append() {}, remove() {}, animate: () => ({ finished: Promise.resolve() }),
  addEventListener() {}, setAttribute() {}, getAttribute: () => null, removeAttribute() {},
  querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
  focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {},
});
const viewEl = { innerHTML: '', textContent: '', querySelector: () => null, querySelectorAll: () => [], contains: () => false, closest: () => null, focus() {} };
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } }, hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (s) => (s.startsWith('[data-view=') ? viewEl : fakeEl()),
  querySelectorAll: () => [], createElement: () => fakeEl(), body: fakeEl(), getElementById: () => null,
};
globalThis.location = { hash: '#/instances' };

const pending = [];
let instanceStops = 0;
globalThis.window.__TAURI__ = {
  core: {
    invoke: (cmd) => {
      if (cmd === 'instances_list') return new Promise((resolve, reject) => pending.push({ resolve, reject }));
      if (cmd === 'instances_stop') { instanceStops += 1; return Promise.resolve({}); }
      return Promise.resolve({});
    },
  },
  event: { listen: async () => {} },
};

const i18n = await import(file('i18n.js'));
i18n.setCatalogs({
  'zh-CN': JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8')),
  en: JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8')),
});
const store = await import(file('store.js'));
const screen = await import(file(path.join('screens', 'instances.js')));
const { S } = store;
const notes = [];
store.subscribe((what) => { if (what === 'instances') notes.push(what); });
after(() => rmSync(dir, { recursive: true, force: true }));

const definition = (alias, modelAlias) => ({
  schema: 1,
  alias,
  model_alias: modelAlias,
  created_at: '2026-12-11T00:00:00Z',
  updated_at: '2026-12-11T00:00:00Z',
  engine: { id: 'llama_cpp', version: 'b12110', backend: 'cpu', commit: null, build_dir: 'engines/llama_cpp/b12110-cpu' },
  model: { sha256: null, library_id: 'local/chat25/imported/model.gguf', name: 'model.gguf', size_bytes: 4, shards: 1 },
});
const row = (alias, modelAlias, state, pid, port) => ({
  alias,
  model_alias: modelAlias,
  state,
  published: state === 'running',
  port,
  pid,
  run_dir: `runs/${alias}`,
  last_exit: null,
  error: null,
  definition: definition(alias, modelAlias),
});
const payload = (instances, library = 'C:/lib') => ({
  schema: 1,
  instances,
  library,
  routing: false,
  refused: null,
  migration: null,
});
const summary = (rows) => rows.map((r) => ({
  alias: r.alias,
  model_alias: r.model_alias,
  state: r.state,
  pid: r.pid,
  port: r.port,
}));
const reset = (overrides = {}) => {
  S.settings = { gateway_port: 17870, library_root: 'C:/lib' };
  S.gateway = { listening: true, address: '127.0.0.1:17870', base_url: 'http://127.0.0.1:17870/v1' };
  S.instances = {
    rows: [], library: 'C:/lib', routing: false, routingSource: 'desktop', refused: null, migration: null,
    loaded: true, reading: false, busy: null, error: null, opError: null, logs: null, ...overrides,
  };
  pending.length = 0;
  notes.length = 0;
  instanceStops = 0;
};
const codedError = (code, detail) => JSON.stringify({ code, params: { detail } });

test('only the latest instances_list read writes back and finishes loading across races', async () => {
  // 1. Library switch: the old library's late response must not replace the new library's rows/aliases.
  reset({ library: 'C:/old-lib' });
  S.settings.library_root = 'C:/old-lib';
  const oldLibrary = store.loadInstances();
  const switched = store.refresh(['instances']);
  assert.equal(pending.length, 2, 'old read and post-switch refresh are both in flight');
  assert.equal(S.instances.reading, true, 'reading is owned by the store');
  S.settings.library_root = 'C:/new-lib';
  const freshA = [row('beta', 'beta-new', 'stopped', null, null)];
  pending[1].resolve(payload(freshA, 'C:/new-lib'));
  await switched;
  assert.deepEqual(summary(S.instances.rows), summary(freshA));
  assert.equal(S.instances.library, 'C:/new-lib');
  assert.equal((S.instances.loaded && !S.instances.reading), true);
  assert.equal(notes.length, 1);
  pending[0].resolve(payload([row('alpha', 'alpha-old', 'running', 1111, 17881)], 'C:/old-lib'));
  await oldLibrary;
  assert.deepEqual(summary(S.instances.rows), summary(freshA), 'late old-library success must not overwrite');
  assert.equal(S.instances.library, 'C:/new-lib', 'library identity stays the newer one');
  assert.equal(notes.length, 1, 'stale success does not notify');

  // 2. Late older failure after a newer success: error stays null, fresh rows stay, no stale notification.
  reset();
  const oldFailure = store.loadInstances();
  const freshSuccess = store.loadInstances();
  const freshB = [row('alpha', 'alpha-new', 'stopped', null, null)];
  pending[1].resolve(payload(freshB));
  await freshSuccess;
  pending[0].reject(codedError('old_failure', 'old request failed late'));
  await oldFailure;
  assert.deepEqual(summary(S.instances.rows), summary(freshB));
  assert.equal(S.instances.error, null, 'late failure does not set error over fresh success');
  assert.equal((S.instances.loaded && !S.instances.reading), true);
  assert.equal(notes.length, 1, 'stale failure does not notify');

  // 3. Newer failure wins over an older success that arrives late; error and previous rows are kept.
  const previous = row('prev', 'prev-chat', 'stopped', null, null);
  reset({ rows: [previous], loaded: true });
  const earlierSuccess = store.loadInstances();
  const newerFailure = store.loadInstances();
  pending[1].reject(codedError('new_failure', 'newer request failed'));
  await newerFailure;
  assert.equal(S.instances.error?.code, 'new_failure');
  assert.deepEqual(summary(S.instances.rows), summary([previous]), 'a failed read keeps the previous rows');
  assert.equal((S.instances.loaded && !S.instances.reading), true);
  assert.equal(notes.length, 1);
  pending[0].resolve(payload([row('stale', 'stale-chat', 'running', 3333, 17883)]));
  await earlierSuccess;
  assert.equal(S.instances.error?.code, 'new_failure', 'late older success must not clear the newer error');
  assert.deepEqual(summary(S.instances.rows), summary([previous]), 'late older success must not write stale rows');
  assert.equal((S.instances.loaded && !S.instances.reading), true);
  assert.equal(notes.length, 1);

  // 4. Loading settlement: an older response settling first must not finish loading; the latest one does.
  reset({ rows: [], loaded: false, reading: false });
  const olderLoading = store.loadInstances();
  assert.equal(S.instances.reading, true, 'the first read marks loading');
  const latestLoading = store.loadInstances();
  pending[0].resolve(payload([row('old', 'old-chat', 'running', 4444, 17884)], 'C:/old-lib'));
  await olderLoading;
  assert.equal(S.instances.loaded, false, 'stale completion does not mark the list loaded');
  assert.equal(S.instances.reading, true, 'stale completion does not clear the newer loading flag');
  assert.deepEqual(summary(S.instances.rows), [], 'stale rows are not written');
  assert.equal(notes.length, 0);
  const freshD = [row('new', 'new-chat', 'stopped', null, null)];
  pending[1].resolve(payload(freshD, 'C:/new-lib'));
  await latestLoading;
  assert.equal(S.instances.loaded, true);
  assert.equal(S.instances.reading, false);
  assert.deepEqual(summary(S.instances.rows), summary(freshD));
  assert.equal(S.instances.library, 'C:/new-lib');
  assert.equal(notes.length, 1, 'only the latest completion notifies');

  // 5. Action-triggered refresh: the post-stop reload wins over an older in-flight read; busy ends.
  const running = row('alpha', 'alpha-old', 'running', 5555, 17885);
  reset({ rows: [running], loaded: true });
  const olderBeforeAction = store.loadInstances();
  screen.render();
  const stopTag = viewEl.innerHTML.match(/<button[^>]*data-action="ins-stop"[^>]*data-alias="alpha"[^>]*>/)?.[0] || '';
  const renderedScope = stopTag.match(/data-scope="([^"]*)"/)?.[1];
  assert.ok(renderedScope, 'the simulated stop button uses the scope from the real rendered button');
  const action = screen.actions['ins-stop']({ dataset: { alias: 'alpha', scope: renderedScope } });
  for (let i = 0; i < 50 && pending.length < 2; i += 1) await Promise.resolve();
  assert.equal(instanceStops, 1, 'the action ran through the synthetic bridge');
  assert.equal(pending.length, 2, 'the action issued its own post-action instances_list read');
  const stopped = row('alpha', 'alpha-old', 'stopped', null, null);
  pending[1].resolve(payload([stopped]));
  await action;
  assert.equal(S.instances.busy, null, 'busy ends after the action');
  assert.deepEqual(summary(S.instances.rows), summary([stopped]));
  pending[0].resolve(payload([running]));
  await olderBeforeAction;
  assert.deepEqual(summary(S.instances.rows), summary([stopped]), 'the post-action refresh cannot be overwritten');
  assert.equal(S.instances.busy, null);

  // 6. Initial screen load() settles through loadInstances and clears reading on the latest result.
  reset({ rows: [], loaded: false, reading: false });
  screen.render();
  assert.equal(pending.length, 1, 'screen render starts the initial read');
  assert.equal(S.instances.reading, true);
  const initial = [row('loaded', 'loaded-chat', 'stopped', null, null)];
  pending[0].resolve(payload([initial]));
  for (let i = 0; i < 50 && !S.instances.loaded; i += 1) await Promise.resolve();
  assert.equal(S.instances.loaded, true);
  assert.equal(S.instances.reading, false, 'initial loading finishes cleanly');
  assert.deepEqual(summary(S.instances.rows), summary([initial]));
});
