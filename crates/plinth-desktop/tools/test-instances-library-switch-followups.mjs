// Follow-up synthetic red tests for the real library-switch scope gaps left after the three cases
// in 8925a0e9. Uses only the real UI modules over a deferred synthetic Tauri bridge; never calls
// a real action, process, service, library, migration, delete or settings write.
// Run: node --test tools/test-instances-library-switch-followups.mjs
import assert from 'node:assert/strict';
import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-instances-switch-followups-'));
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

const listeners = {};
const fakeEl = () => {
  const node = {
    classList: { add() {}, remove() {}, contains: () => false, toggle() {} },
    style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0, open: false,
    append() {}, remove() {}, animate: () => ({ finished: Promise.resolve(), cancel() {} }),
    addEventListener() {}, setAttribute() {}, getAttribute: () => null, removeAttribute() {},
    querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
    focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {}, close() { node.open = false; },
  };
  return node;
};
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
const pendingLogs = [];
const instanceOps = [];
let instanceListCalls = 0;
let logCalls = 0;
let settingsRoot = 'C:/old-lib';
const settingsFor = (root) => ({ library_root: root, library_roots_info: [] });
globalThis.window.__TAURI__ = {
  core: {
    invoke: (cmd, args) => {
      if (cmd === 'instances_list') {
        instanceListCalls += 1;
        return new Promise((resolve, reject) => pendingInstances.push({ resolve, reject }));
      }
      if (cmd === 'instance_logs') {
        logCalls += 1;
        return new Promise((resolve, reject) => pendingLogs.push({ resolve, reject, req: args?.req }));
      }
      if (cmd === 'instances_start' || cmd === 'instances_stop' || cmd === 'instances_restart') {
        instanceOps.push({ cmd, alias: args?.req?.alias });
        return Promise.resolve({});
      }
      if (cmd === 'settings_get') return Promise.resolve(settingsFor(settingsRoot));
      if (cmd === 'library_list' || cmd === 'engine_list') return Promise.resolve([]);
      if (cmd === 'task_active') return Promise.resolve({ tasks: [] });
      return Promise.resolve({});
    },
  },
  event: {
    listen: (event, fn) => {
      listeners[event] = fn;
      return Promise.resolve(() => {});
    },
  },
};

const i18n = await import(file('i18n.js'));
i18n.setCatalogs({
  'zh-CN': JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8')),
  en: JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8')),
});
await import(file(path.join('screens', 'settings.js')));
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
const codedFailure = (code, detail, alias = null) => JSON.stringify({
  code,
  params: { ...(alias ? { alias } : {}), detail },
});

const reset = ({ rows = [], loaded = true, reading = false, logs = null } = {}) => {
  S.settings = settingsFor('C:/old-lib');
  settingsRoot = 'C:/old-lib';
  S.gateway = { listening: true, address: '127.0.0.1:17870', base_url: 'http://127.0.0.1:17870/v1' };
  S.library = [];
  S.downloads = new Map();
  S.run = null;
  S.current = null;
  S.instances = {
    rows, library: rows.length ? 'C:/old-lib' : '', routing: false, routingSource: 'desktop', refused: null, migration: null,
    loaded, reading, busy: null, error: null, opError: null, logs,
  };
  pendingInstances.length = 0;
  pendingLogs.length = 0;
  instanceOps.length = 0;
  instanceListCalls = 0;
  logCalls = 0;
  viewEl.innerHTML = '';
};
const flush = async (rounds = 60) => { for (let i = 0; i < rounds; i += 1) await Promise.resolve(); };
const flushUntil = async (fn, rounds = 300) => {
  for (let i = 0; i < rounds; i += 1) {
    await Promise.resolve();
    if (fn()) return true;
  }
  return fn();
};
const resolveNewInstances = (value) => {
  for (const req of pendingInstances.splice(0)) req.resolve(value);
};
const switchPathRefresh = async (newPayload) => {
  S.settings = settingsFor('C:/new-lib');
  settingsRoot = 'C:/new-lib';
  const switching = store.refresh(['library', 'engines']);
  await flush(5);
  resolveNewInstances(newPayload);
  await switching;
  await flush();
};
const settleScreen = async (newPayload) => {
  screen.render();
  await flush(5);
  if (pendingInstances.length) {
    resolveNewInstances(newPayload);
    await flush();
  }
  screen.render();
};

test('migration done callback leaves old-library instance rows and actions without a new instances read', async () => {
  assert.equal(typeof listeners['library://move'], 'function', 'real settings.js registered the move listener');
  const oldRow = row('old-move-alias', 'old-model');
  const newRow = row('new-move-alias', 'new-model', 'stopped');
  reset({ rows: [oldRow], loaded: true });
  settingsRoot = 'C:/new-lib';
  const beforeCalls = instanceListCalls;
  listeners['library://move']({ payload: { state: 'done', left_behind: [] } });
  const refreshed = await flushUntil(() => S.settings?.library_root === 'C:/new-lib');
  assert.equal(refreshed, true, 'the done callback refreshed settings to the new root');
  await flush();
  const callsAfter = instanceListCalls - beforeCalls;
  await settleScreen(payload([newRow], 'C:/new-lib'));
  const html = viewEl.innerHTML;
  assert.ok(!html.includes(oldRow.alias), `migration done callback kept old-library rows/actions (instances_list calls after callback: ${callsAfter})`);
});

test('old-library log success settling after switch must not show its tail or run folder under the new library', async () => {
  const oldRow = row('old-log-alias', 'old-model');
  const newRow = row('new-log-alias', 'new-model', 'stopped');
  reset({
    rows: [oldRow], loaded: true,
    logs: { alias: 'old-log-alias', loading: true, tail: '', run_dir: null, error: null },
  });
  const oldLog = store.loadInstanceLogs('old-log-alias', 20);
  assert.equal(pendingLogs.length, 1, 'old-library log read is in flight');
  const oldReq = pendingLogs.shift();
  await switchPathRefresh(payload([newRow], 'C:/new-lib'));
  oldReq.resolve({ tail: 'OLD_LIBRARY_TAIL_SECRET', run_dir: 'C:/old-lib/runs/old-log-alias', lines: 7 });
  await oldLog;
  await flush();
  await settleScreen(payload([newRow], 'C:/new-lib'));
  const html = viewEl.innerHTML;
  assert.ok(!html.includes('OLD_LIBRARY_TAIL_SECRET'), 'old-library log tail is shown after the switch');
  assert.ok(!html.includes('C:/old-lib/runs/old-log-alias'), 'old-library run folder is shown after the switch');
});

test('old-library log failure settling after switch must not set a log error under the new library', async () => {
  const oldRow = row('old-log-alias', 'old-model');
  const newRow = row('new-log-alias', 'new-model', 'stopped');
  reset({
    rows: [oldRow], loaded: true,
    logs: { alias: 'old-log-alias', loading: true, tail: '', run_dir: null, error: null },
  });
  const oldLog = store.loadInstanceLogs('old-log-alias', 20);
  assert.equal(pendingLogs.length, 1, 'old-library log read is in flight');
  const oldReq = pendingLogs.shift();
  await switchPathRefresh(payload([newRow], 'C:/new-lib'));
  oldReq.reject(codedFailure('instance_unreadable', 'old library log path failed', 'old-log-alias'));
  await oldLog;
  await flush();
  await settleScreen(payload([newRow], 'C:/new-lib'));
  const html = viewEl.innerHTML;
  assert.ok(!S.instances.logs?.error, `old log failure became the current log error (code: ${S.instances.logs?.error?.code})`);
  assert.ok(!html.includes('data-code="instance_unreadable"'), 'stale old-library log error is rendered after the switch');
});

test('old-library instances_list failure settling after switch must not set stale list error or its next action', async () => {
  const newRow = row('new-error-alias', 'new-model', 'stopped');
  reset({ rows: [], loaded: false, reading: false });
  const oldRead = store.loadInstances();
  assert.equal(pendingInstances.length, 1, 'old-library list read is in flight');
  const oldReq = pendingInstances.shift();
  await switchPathRefresh(payload([newRow], 'C:/new-lib'));
  oldReq.reject(codedFailure('instance_running', 'old library list read failed late', 'old-error-alias'));
  await oldRead;
  await flush();
  await settleScreen(payload([newRow], 'C:/new-lib'));
  const html = viewEl.innerHTML;
  assert.ok(!S.instances.error, `late old list failure became the current error (code: ${S.instances.error?.code})`);
  assert.ok(!html.includes('data-code="instance_running"'), 'stale old-library list error is rendered after the switch');
  assert.ok(!html.includes('data-action="ins-stop" data-alias="old-error-alias"'), 'stale old-library error next action is rendered');
});

test('old-library same-alias different-model row keeps a clickable lifecycle action after switch', async () => {
  const oldShared = row('shared', 'old-model', 'running', 6201, 17891);
  const newShared = row('shared', 'new-model', 'stopped');
  reset({ rows: [oldShared], loaded: true });
  await switchPathRefresh(payload([newShared], 'C:/new-lib'));
  await settleScreen(payload([newShared], 'C:/new-lib'));
  const html = viewEl.innerHTML;
  const buttons = html.match(/<button[^>]*data-action="ins-stop"[^>]*data-alias="shared"[^>]*>/g) || [];
  const enabledOldStop = buttons.some((b) => !b.includes('aria-disabled="true"'));
  assert.ok(!html.includes('old-model'), `old-library same-alias row (old-model) is still visible after the switch (enabled shared stop action: ${enabledOldStop})`);
  assert.ok(!html.includes('old-model.gguf'), 'old-library same-alias model file is still visible after the switch');
});
