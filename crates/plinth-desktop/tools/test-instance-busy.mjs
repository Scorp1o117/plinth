// Issue #144: a failed start leaves `S.instance.state = "error"`, and every lock in the interface tested "not stopped",
// so the engine list, the add-engine-folder button, "start" and the Parameters page stayed locked until the app was
// restarted. The state has no process, no PID and no video memory, so only `starting`, `running` and `stopping` mean
// "an engine holds resources". The one helper for that question is `instanceBusy()` in store.js, and the screens use it.
//
// The real modules run in Node (temp copy, the way test-tuning-revision.mjs loads them); window.__TAURI__ is the stub,
// and the hub (management) calls are answered by it. The error itself must still be drawn where it was.
// Run: node --test tools/test-instance-busy.mjs
import assert from 'node:assert/strict';
import { mkdtempSync, writeFileSync, cpSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const js = path.join(here, '..', 'ui', 'js');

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
const viewEl = {
  innerHTML: '',
  textContent: '',
  querySelector: () => null,
  querySelectorAll: () => [],
  contains: () => false,
  closest: () => null,
};
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (s) => (s.startsWith('[data-view=') ? viewEl : fakeEl()),
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
  getElementById: () => null,
};
globalThis.location = { hash: '#/workspace' };

const calls = [];
globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      calls.push([cmd, args?.req]);
      switch (cmd) {
        case 'settings_get': return { presets: {}, current_model: null };
        case 'settings_set': return {};
        case 'hub_probe': return { layers: 32, ctx_train: 32768, kv_heads: 8, head_dim: 64 };
        case 'hub_call': return { status: 200, body: {} };
        default: return {};
      }
    },
  },
  event: { listen: async () => {} },
};

// load the real modules from a temp copy (relative imports intact)
const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-instance-busy-'));
cpSync(js, dir, { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const file = (n) => new URL(`file:///${path.join(dir, n).replace(/\\/g, '/')}`);
const store = await import(file('store.js'));
const hub = await import(file('hub.js'));
const workspace = await import(file(path.join('screens', 'workspace.js')));
const engines = await import(file(path.join('screens', 'engines.js')));
const tuning = await import(file(path.join('screens', 'tuning.js')));
const { S, instanceBusy } = store;
const { H } = hub;

const REPO = 'o/r';
const FILE = 'm.gguf';
const ENGINE = { id: 'llama_cpp', name: 'llama.cpp', note: { code: 'engine_note_llama' }, installed: true, size_mb: 0, support: { level: 'works', reasons: [] } };
const STRATA = { id: 'strata', name: 'Strata', note: { code: 'engine_note_strata' }, installed: true, size_mb: 0, support: { level: 'works', reasons: [] } };
const btn = (name) => ({ dataset: { name, eng: name }, classList: { add() {}, remove() {} }, addEventListener() {} });

function setup(state) {
  calls.length = 0;
  S.instance = { state, engine: 'llama_cpp', message: { code: 'start_port_in_use', params: {} } };
  S.current = { repo: REPO, file: FILE, engine: 'llama_cpp' };
  S.settings = { presets: {} };
  S.library = [{ id: `${REPO}/${FILE}`, repo: REPO, files: [{ name: FILE, id: `${REPO}/${FILE}` }] }];
  S.libraryIndexing = false;
  S.cards.clear();
  S.cards.set(REPO, {
    repo: REPO, name: 'R', recommended: 0, engines: ['llama_cpp', 'strata'], engine_order: [],
    files: [{ name: FILE, size_gb: 4, quant: 'q4', verdict: { ctx: 8192, gpu_layers: 99, cpu_moe: false, level: 'fast' } }],
  });
  S.engines = [ENGINE, STRATA];
  S.engineScan = { folders: [], env: [] };
  S.foundUse = null;
  // A running install draws the page without FLIP (which needs layout the stub has none of); the rows are what this test reads.
  S.engineTask = { state: 'running', engine: 'strata', pct: 0.1 };
  S.hw = { gpus: [{ name: 'GPU', vram_gb: 16 }], ram: { total_gb: 32 } };
  S.savedGb = 0;
  H.ready = true; H.loading = true; H.benchAsked = true; H.error = null;
  viewEl.innerHTML = '';
}

const tags = (html, action) => [...html.matchAll(new RegExp(`<button[^>]*data-action="${action}"[^>]*>`, 'g'))].map((m) => m[0]);
const lockedRows = (html) => tags(html, 'select-engine').filter((t) => t.includes('aria-disabled="true"'));

test('instanceBusy() is true only while an engine really holds resources', () => {
  for (const state of ['starting', 'running', 'stopping']) {
    S.instance = { state };
    assert.equal(instanceBusy(), true, `${state} means busy`);
  }
  for (const state of ['stopped', 'error']) {
    S.instance = { state };
    assert.equal(instanceBusy(), false, `${state} holds nothing`);
  }
});

test('an error instance leaves the engine list and the add-folder button usable; a live one locks them', async () => {
  for (const state of ['starting', 'running', 'stopping']) {
    setup(state);
    engines.render();
    const rows = tags(viewEl.innerHTML, 'select-engine');
    assert.equal(rows.length, 2, `${state}: both engine rows are drawn`);
    assert.equal(lockedRows(viewEl.innerHTML).length, 2, `${state}: every row is locked`);
    assert.match(tags(viewEl.innerHTML, 'scan-add')[0], /aria-disabled="true"/, `${state}: adding an engine folder waits`);
  }
  for (const state of ['stopped', 'error']) {
    setup(state);
    engines.render();
    assert.equal(tags(viewEl.innerHTML, 'select-engine').length, 2, `${state}: both engine rows are drawn`);
    assert.deepEqual(lockedRows(viewEl.innerHTML), [], `${state}: the engine rows are clickable`);
    assert.doesNotMatch(tags(viewEl.innerHTML, 'scan-add')[0], /aria-disabled="true"/, `${state}: an engine folder can be added`);
  }
});

test('after a failed start another engine can be picked and started without a stop', async () => {
  setup('error');
  await engines.actions['select-engine'](btn('strata'));
  assert.equal(S.current.engine, 'strata', 'the pick was kept');
  await workspace.actions['ws-main'](btn('strata'));
  const starts = calls.filter(([c]) => c === 'instance_start');
  assert.equal(starts.length, 1, `expected one start, got ${JSON.stringify(starts)}`);
  assert.equal(starts[0][1].engine, 'strata');

  // still refused while an engine is live
  setup('running');
  await engines.actions['select-engine'](btn('strata'));
  assert.equal(S.current.engine, 'llama_cpp', 'a running instance still refuses the switch');
});

test('an error instance keeps showing its error after the list unlocks', async () => {
  setup('error');
  workspace.render();
  assert.match(viewEl.innerHTML, /start_port_in_use/, 'the failure is still on the page');
});

test('Parameters is unlocked after a failed start and locked while an engine is live', async () => {
  for (const state of ['starting', 'running', 'stopping']) {
    setup(state);
    await tuning.render();
    const start = tags(viewEl.innerHTML, 'tune-start');
    assert.equal(start.length, 1, `${state}: the start button is drawn`);
    assert.match(start[0], /aria-disabled="true"/, `${state}: Parameters is locked`);
  }
  for (const state of ['stopped', 'error']) {
    setup(state);
    await tuning.render();
    const start = tags(viewEl.innerHTML, 'tune-start');
    assert.equal(start.length, 1, `${state}: the start button is drawn`);
    assert.doesNotMatch(start[0], /aria-disabled="true"/, `${state}: Parameters can start the model`);
  }
});
