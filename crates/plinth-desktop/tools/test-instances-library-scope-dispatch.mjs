// Targeted synthetic checks for instance scope at action dispatch: a stale old-library button held
// across an async confirmation must not dispatch a same-alias action into the new library, and an
// old action's late completion/finally must not clear or unlock a new-library operation.
// Uses only real UI modules over a deferred synthetic Tauri bridge; no real action/process/service.
// Run: node --test tools/test-instances-library-scope-dispatch.mjs
import assert from 'node:assert/strict';
import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-instances-scope-dispatch-'));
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
globalThis.CSS = { escape: (s) => String(s) };
const fakeEl = () => ({
  classList: { add() {}, remove() {}, contains: () => false, toggle() {} },
  style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0,
  append() {}, remove() {}, animate: () => ({ finished: Promise.resolve() }),
  addEventListener() {}, setAttribute() {}, getAttribute: () => null, removeAttribute() {},
  querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
  focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {},
});
const viewEl = { innerHTML: '', textContent: '', querySelector: () => null, querySelectorAll: () => [], contains: () => false, closest: () => null, focus() {} };
const toastHost = fakeEl();
toastHost.append = () => {};
globalThis.document = {
  documentElement: { lang: 'en', dataset: {}, style: { setProperty() {} } }, hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (s) => (s === '#toasts' ? toastHost : s.startsWith('[data-view=') ? viewEl : fakeEl()),
  querySelectorAll: () => [], createElement: () => fakeEl(), body: fakeEl(), getElementById: () => null,
};
globalThis.location = { hash: '#/instances' };

const pendingInstances = [];
const instanceOps = [];
let instanceListCalls = 0;
let settingsRoot = 'C:/old-lib';
const settingsFor = (root) => ({ library_root: root, library_roots_info: [] });
globalThis.window.__TAURI__ = {
  core: {
    invoke: (cmd, args) => {
      if (cmd === 'instances_list') {
        instanceListCalls += 1;
        return new Promise((resolve, reject) => pendingInstances.push({ resolve, reject }));
      }
      if (cmd === 'instances_start' || cmd === 'instances_stop' || cmd === 'instances_restart') {
        return new Promise((resolve, reject) => {
          instanceOps.push({ cmd, alias: args?.req?.alias, resolve, reject });
        });
      }
      if (cmd === 'settings_get') return Promise.resolve(settingsFor(settingsRoot));
      if (cmd === 'library_list' || cmd === 'engine_list') return Promise.resolve([]);
      if (cmd === 'task_active') return Promise.resolve({ tasks: [] });
      return Promise.resolve({});
    },
  },
  event: { listen: async () => () => {} },
};

const i18n = await import(file('i18n.js'));
i18n.setCatalogs({
  'zh-CN': JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8')),
  en: JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8')),
});
const store = await import(file('store.js'));
const screen = await import(file(path.join('screens', 'instances.js')));
const { S } = store;
after(() => rmSync(dir, { recursive: true, force: true }));

const definition = (alias, modelAlias) => ({
  schema: 1,
  alias,
  model_alias: modelAlias,
  created_at: '2026-12-11T00:00:00Z',
  updated_at: '2026-12-11T00:00:00Z',
  engine: { id: 'llama_cpp', version: 'b12110', backend: 'cpu', commit: null, build_dir: 'engines/llama_cpp/b12110-cpu' },
  model: { sha256: null, library_id: `local/imported/${modelAlias}.gguf`, name: `${modelAlias}.gguf`, size_bytes: 4, shards: 1 },
});
const row = (alias, modelAlias, state = 'running', pid = 6101, port = 17881) => ({
  alias,
  model_alias: modelAlias,
  state,
  published: state === 'running',
  port: state === 'running' ? port : null,
  pid: state === 'running' ? pid : null,
  run_dir: `runs/${alias}`,
  last_exit: null,
  error: null,
  definition: definition(alias, modelAlias),
});
const payload = (instances, library) => ({
  schema: 1,
  instances,
  library,
  routing: false,
  refused: null,
  migration: null,
});

const reset = ({ rows = [], loaded = true } = {}) => {
  S.settings = settingsFor('C:/old-lib');
  settingsRoot = 'C:/old-lib';
  S.gateway = { listening: true, address: '127.0.0.1:17870', base_url: 'http://127.0.0.1:17870/v1' };
  S.library = [];
  S.downloads = new Map();
  S.run = null;
  S.current = null;
  S.instances = {
    rows, library: rows.length ? 'C:/old-lib' : '', routing: false, routingSource: 'desktop', refused: null, migration: null,
    loaded, reading: false, busy: null, error: null, opError: null, logs: null,
  };
  pendingInstances.length = 0;
  instanceOps.length = 0;
  instanceListCalls = 0;
  viewEl.innerHTML = '';
};
const flush = async (rounds = 60) => { for (let i = 0; i < rounds; i += 1) await Promise.resolve(); };
const resolvePendingInstances = (value) => {
  for (const req of pendingInstances.splice(0)) req.resolve(value);
};
const switchPathRefresh = async (newPayload) => {
  S.settings = settingsFor('C:/new-lib');
  settingsRoot = 'C:/new-lib';
  const switching = store.refresh(['library', 'engines']);
  await flush(5);
  resolvePendingInstances(newPayload);
  await switching;
  await flush();
};
const settleScreen = async (newPayload) => {
  screen.render();
  await flush(5);
  if (pendingInstances.length) {
    resolvePendingInstances(newPayload);
    await flush();
  }
  screen.render();
};
const extractButton = (html, action, alias) => {
  const re = new RegExp(`<button[^>]*data-action="${action}"[^>]*data-alias="${alias}"[^>]*>`);
  const tag = html.match(re)?.[0];
  assert.ok(tag, `button ${action} for ${alias} is rendered`);
  const scope = tag.match(/data-scope="([^"]*)"/)?.[1];
  const button = { dataset: { alias, ...(scope !== undefined ? { scope } : {}) } };
  return { tag, button, scope };
};

test('a stale old-library same-alias button held across an async confirmation cannot dispatch after a switch', async () => {
  const oldShared = row('shared', 'old-model', 'running', 6201, 17891);
  const newShared = row('shared', 'new-model', 'running', 7301, 17892);
  const stoppedShared = row('shared', 'new-model', 'stopped');
  reset({ rows: [oldShared], loaded: true });
  screen.render();
  const oldButton = extractButton(viewEl.innerHTML, 'ins-stop', 'shared');
  let confirm;
  const confirmation = new Promise((resolve) => { confirm = resolve; });
  // The old row's action waits on an async confirmation dialog; while it is open, the active library switches.
  await switchPathRefresh(payload([newShared], 'C:/new-lib'));
  await settleScreen(payload([newShared], 'C:/new-lib'));
  confirm(true);
  const accepted = await confirmation;
  assert.equal(accepted, true);
  const staleAction = screen.actions['ins-stop'](oldButton.button);
  await flush(10);
  const staleDispatches = instanceOps.length;
  if (staleDispatches) {
    // Only reached by the pre-fix code: resolve the wrongly dispatched operation so the test can report it cleanly.
    for (const op of instanceOps.splice(0)) op.resolve({});
    await flush();
    if (pendingInstances.length) resolvePendingInstances(payload([stoppedShared], 'C:/new-lib'));
    await flush();
    await staleAction;
  } else {
    await staleAction;
  }
  assert.equal(staleDispatches, 0, `stale old-library button dispatched into the new library (old button scope: ${oldButton.scope ?? 'missing'})`);
  assert.ok(oldButton.scope !== undefined, 'rendered instance action carries the scope it was drawn under');

  // A button rendered for the new library's same-alias row must still work.
  screen.render();
  const freshButton = extractButton(viewEl.innerHTML, 'ins-stop', 'shared');
  const freshAction = screen.actions['ins-stop'](freshButton.button);
  await flush(10);
  assert.equal(instanceOps.length, 1, 'the current same-alias row dispatches normally');
  const freshOp = instanceOps[0];
  assert.equal(freshOp.alias, 'shared');
  freshOp.resolve({});
  await flush();
  if (pendingInstances.length) resolvePendingInstances(payload([stoppedShared], 'C:/new-lib'));
  await flush();
  await freshAction;
  assert.equal(S.instances.busy, null);
});

test('an old action finally cannot clear or unlock a new-library operation after a switch', async () => {
  const oldRow = row('old-op', 'old-model', 'running', 6401, 17894);
  const newRow = row('new-op', 'new-model', 'running', 7501, 17895);
  const stoppedNew = row('new-op', 'new-model', 'stopped');
  reset({ rows: [oldRow], loaded: true });
  screen.render();
  const oldButton = extractButton(viewEl.innerHTML, 'ins-stop', 'old-op');
  const oldAction = screen.actions['ins-stop'](oldButton.button);
  await flush(5);
  assert.equal(instanceOps.length, 1, 'old-library operation is in flight');
  assert.equal(S.instances.busy?.alias, 'old-op');
  const oldOp = instanceOps[0];

  await switchPathRefresh(payload([newRow], 'C:/new-lib'));
  await settleScreen(payload([newRow], 'C:/new-lib'));
  screen.render();
  const newButton = extractButton(viewEl.innerHTML, 'ins-stop', 'new-op');
  const newAction = screen.actions['ins-stop'](newButton.button);
  await flush(5);
  assert.equal(instanceOps.length, 2, 'new-library operation is in flight');
  const newOp = instanceOps[1];
  assert.equal(S.instances.busy?.alias, 'new-op');

  oldOp.reject(JSON.stringify({ code: 'instances_unavailable', params: { detail: 'old operation failed late' } }));
  await oldAction;
  await flush();
  assert.equal(S.instances.busy?.alias, 'new-op', 'old action finally must not clear the new-library busy lock');
  assert.equal(S.instances.opError, null, 'old action error must not land on the new library');
  assert.equal(pendingInstances.length, 0, 'old action completion must not trigger a new-library read');

  newOp.resolve({});
  await flush();
  assert.equal(pendingInstances.length, 1, 'new-library action issues its own post-action refresh');
  resolvePendingInstances(payload([stoppedNew], 'C:/new-lib'));
  await flush();
  await newAction;
  assert.equal(S.instances.busy, null, 'the new-library action clears its own busy lock');
  assert.equal(S.instances.rows[0]?.state, 'stopped');
});
