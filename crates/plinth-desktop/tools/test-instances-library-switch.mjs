// Targeted synthetic red test for the real library-switch entry not covered by the overlapping
// instances_list refresh test (#592): Settings -> Storage changes the active library through
// library_root_activate and only refreshes ['library', 'engines'], not instances. The real UI
// store/api/instances modules run against a deferred synthetic Tauri bridge; no real process,
// service, library, credential or file is touched.
// Run: node --test tools/test-instances-library-switch.mjs
import assert from 'node:assert/strict';
import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-instances-library-switch-'));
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
const instanceOps = [];
let instanceListCalls = 0;
globalThis.window.__TAURI__ = {
  core: {
    invoke: (cmd, args) => {
      if (cmd === 'instances_list') {
        instanceListCalls += 1;
        return new Promise((resolve, reject) => pending.push({ resolve, reject }));
      }
      if (cmd === 'instances_start' || cmd === 'instances_stop' || cmd === 'instances_restart') {
        instanceOps.push({ cmd, alias: args?.req?.alias });
        return Promise.resolve({});
      }
      if (cmd === 'library_list' || cmd === 'engine_list') return Promise.resolve([]);
      if (cmd === 'task_active') return Promise.resolve({ tasks: [] });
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
const payload = (instances, library) => ({
  schema: 1,
  instances,
  library,
  routing: false,
  refused: null,
  migration: null,
});
const oldRow = row('old-library-only', 'old-model-alias', 'running', 6101, 17881);
const newRow = row('new-library-only', 'new-model-alias', 'stopped', null, null);
const reset = (overrides = {}) => {
  S.settings = { library_root: 'C:/old-lib', library_roots_info: [] };
  S.gateway = { listening: true, address: '127.0.0.1:17870', base_url: 'http://127.0.0.1:17870/v1' };
  S.library = [];
  S.downloads = new Map();
  S.run = null;
  S.instances = {
    rows: [], library: '', routing: false, routingSource: 'desktop', refused: null, migration: null,
    loaded: true, reading: false, busy: null, error: null, opError: null, logs: null, ...overrides,
  };
  pending.length = 0;
  instanceOps.length = 0;
  instanceListCalls = 0;
  viewEl.innerHTML = '';
};
const flush = async (rounds = 30) => { for (let i = 0; i < rounds; i += 1) await Promise.resolve(); };
const resolvePending = (value) => {
  for (const req of pending.splice(0)) req.resolve(value);
};
const rejectPending = (raw) => {
  for (const req of pending.splice(0)) req.reject(raw);
};
const codedFailure = (code, detail) => JSON.stringify({ code, params: { detail } });

// The Settings action that completes the real library path switch (settings.js storage-path-only):
// activate the root, assign S.settings, then refresh only library and engines - never instances.
const settingsSrc = readFileSync(new URL('../ui/js/screens/settings.js', import.meta.url), 'utf8');
const switchAction = settingsSrc.slice(
  settingsSrc.indexOf("async 'storage-path-only'"),
  settingsSrc.indexOf("async 'storage-move'"),
);

test('a completed library switch must not keep old-library instance rows and actions visible without a new-library read', async () => {
  assert.match(switchAction, /libraryRootActivate\(path, 'path'\)/, 'the real switch activates the path root');
  assert.match(switchAction, /refresh\(\['library', 'engines'\]\)/, 'the real switch refreshes library and engines');
  assert.doesNotMatch(switchAction, /instances/, 'the real switch never invalidates or rereads instances');

  reset({ rows: [oldRow], library: 'C:/old-lib', loaded: true });
  const beforeCalls = instanceListCalls;
  S.settings = { library_root: 'C:/new-lib', library_roots_info: [] };
  const switching = store.refresh(['library', 'engines']);
  await flush(5);
  // A candidate fix that refreshes instances during the switch gets the new library's answer.
  resolvePending(payload([newRow], 'C:/new-lib'));
  await switching;
  await flush();
  const callsAfterSwitch = instanceListCalls - beforeCalls;
  screen.render();
  await flush(5);
  resolvePending(payload([newRow], 'C:/new-lib'));
  await flush();
  screen.render();
  const html = viewEl.innerHTML;
  assert.ok(!html.includes(oldRow.alias), `old-library alias/actions remain after the switch (instances_list calls after switch: ${callsAfterSwitch})`);
  assert.ok(!html.includes(`data-action="ins-stop" data-alias="${oldRow.alias}"`), 'an old-library stop action remains visible after the switch');
});

test('an old-library instances_list response settling after a library switch must not backfill without a new-library read', async () => {
  reset({ rows: [], library: '', loaded: false, reading: false });
  S.settings.library_root = 'C:/old-lib';
  const oldRead = store.loadInstances();
  assert.equal(pending.length, 1, 'the old-library read is in flight before the switch');
  const oldRequest = pending[0];
  const beforeCalls = instanceListCalls;
  S.settings = { library_root: 'C:/new-lib', library_roots_info: [] };
  const switching = store.refresh(['library', 'engines']);
  await flush(5);
  // Resolve only any new request a candidate fix may have issued during the switch.
  for (let idx = pending.length - 1; idx >= 0; idx -= 1) {
    if (pending[idx] !== oldRequest) {
      const [req] = pending.splice(idx, 1);
      req.resolve(payload([newRow], 'C:/new-lib'));
    }
  }
  await switching;
  await flush();
  const callsAfterSwitch = instanceListCalls - beforeCalls;
  // The old library's read now settles late, after S.settings already points at the new library.
  const oldIdx = pending.indexOf(oldRequest);
  if (oldIdx >= 0) pending.splice(oldIdx, 1);
  oldRequest.resolve(payload([oldRow], 'C:/old-lib'));
  await oldRead;
  await flush();
  screen.render();
  await flush(5);
  resolvePending(payload([newRow], 'C:/new-lib'));
  await flush();
  screen.render();
  const html = viewEl.innerHTML;
  assert.ok(!html.includes(oldRow.alias), `the late old-library answer backfilled old rows after the switch (instances_list calls after switch: ${callsAfterSwitch})`);
});

test('a failed new-library instances_list read must not leave old-library rows and enabled actions usable', async () => {
  reset({ rows: [oldRow], library: 'C:/old-lib', loaded: true });
  S.settings = { library_root: 'C:/new-lib', library_roots_info: [] };
  const switching = store.refresh(['library', 'engines']);
  await flush(5);
  // If a candidate fix issues an instances read during the switch, fail that new-library read too.
  rejectPending(codedFailure('library_unavailable', 'new library unreadable'));
  await switching;
  await flush();
  const failed = store.loadInstances();
  await flush(5);
  rejectPending(codedFailure('library_unavailable', 'new library unreadable'));
  await failed;
  await flush();
  assert.equal(S.instances.error?.code, 'library_unavailable', 'the failed read is kept on the state');
  screen.render();
  const html = viewEl.innerHTML;
  assert.match(html, /data-code="library_unavailable"/, 'the failure is shown');
  assert.ok(!html.includes(`data-action="ins-restart" data-alias="${oldRow.alias}"`), 'old-library restart action remains enabled under the failed new-library read');
  assert.ok(!html.includes(oldRow.alias), 'old-library rows remain visible under the failed new-library read');
});
