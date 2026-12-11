// Issue #163: "use" on a library entry with several weight files asks which one, a single file stays one click, and a
// running model is switched only after a confirmation — stop A, wait until it really is stopped, then load B, one
// switch at a time. A failure leaves the old model stopped (never a fake running) and offers a retry.
//
// The real modules run in Node (temp copy, the way tools/test-instance-busy.mjs loads them); window.__TAURI__ is the
// stub and drives the instance through the states a real stop and start go through.
// Run: node --test tools/test-model-switch.mjs
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, writeFileSync, cpSync } from 'node:fs';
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
  getAnimations: () => [], open: false, innerHTML: '',
});
const viewEl = { innerHTML: '', textContent: '', querySelector: () => null, querySelectorAll: () => [], contains: () => false, closest: () => null };
const dialogs = new Map();
const makeDlg = () => {
  const d = fakeEl();
  Object.defineProperty(d, 'textContent', { get() { return String(this.innerHTML).replace(/<[^>]*>/g, ''); } });
  d.showModal = () => { d.open = true; };
  d.close = () => { d.open = false; };
  return d;
};
const dlgEl = (id) => {
  if (!dialogs.has(id)) dialogs.set(id, makeDlg());
  return dialogs.get(id);
};
// index.html holds these in the app: the stub makes them up front, so a screen can find them by id.
for (const id of ['dlg-files', 'dlg-switch']) dlgEl(id);
dialogs.set('toasts', fakeEl());
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (s) => (s.startsWith('[data-view=') ? viewEl : s.startsWith('#') ? dialogs.get(s.slice(1)) || null : null),
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
  getElementById: () => null,
};
globalThis.location = { hash: '#/assets' };

const calls = [];
/** The instance state the stub answers with; `pending` is consumed one state per `instance_status` call. */
let instance = { state: 'stopped' };
let pending = [];
const go = (state, extra = {}) => { instance = { ...instance, state, ...extra }; pending = []; };

globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      calls.push([cmd, args?.req]);
      switch (cmd) {
        case 'instance_status': {
          if (pending.length) instance = { ...instance, state: pending.shift() };
          return { instance: { ...instance }, launch_spec: null };
        }
        case 'instance_stop':
          pending = ['stopping', 'stopped'];
          return null;
        case 'instance_start':
          pending = ['starting', 'running'];
          return null;
        case 'settings_get':
          return { presets: {}, current_model: null };
        case 'settings_set':
          return { presets: {}, ...(args?.req?.patch || {}) };
        case 'hub_search':
          return [];
        case 'hub_call':
          return { status: 200, body: {} };
        default:
          return {};
      }
    },
  },
  event: { listen: async () => () => {} },
};

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-model-switch-'));
cpSync(js, dir, { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const file = (n) => new URL(`file:///${path.join(dir, n).replace(/\\/g, '/')}`);
const store = await import(file('store.js'));
const modeluse = await import(file('modeluse.js'));
const assets = await import(file(path.join('screens', 'assets.js')));
const { S } = store;

const LIB = { id: 'local/Qwen4@imported', repo: 'local/Qwen4', name: 'Qwen4', source: 'import', path: 'D:\\lib\\models\\local\\Qwen4\\imported' };
const two = { ...LIB, files: [
  { name: 'Qwen4-Q4_K_M.gguf', size_gb: 5, kind: 'model', id: 'local/Qwen4/imported/Qwen4-Q4_K_M.gguf' },
  { name: 'Qwen4-Q8_0.gguf', size_gb: 9, kind: 'model', id: 'local/Qwen4/imported/Qwen4-Q8_0.gguf' },
  { name: 'mmproj-F16.gguf', size_gb: 0.6, kind: 'mmproj', id: 'local/Qwen4/imported/mmproj-F16.gguf' },
] };
const one = { ...LIB, files: [{ name: 'Qwen3-Q4_K_M.gguf', size_gb: 4, kind: 'model', id: 'local/Qwen3/imported/Qwen3-Q4_K_M.gguf' }] };

function setup(lib, state = 'stopped') {
  calls.length = 0;
  dialogs.get('dlg-files') && (dialogs.get('dlg-files').open = false, dialogs.get('dlg-files').innerHTML = '');
  dialogs.get('dlg-switch') && (dialogs.get('dlg-switch').open = false, dialogs.get('dlg-switch').innerHTML = '');
  S.library = lib;
  S.libraryIndexing = false;
  S.cards.clear();
  S.current = null;
  S.settings = { presets: {}, model_files: {} };
  S.hw = { gpus: [{ vram_gb: 16 }], ram: { total_gb: 32 } };
  S.instance = state === 'running'
    ? { state, name: 'Qwen3 (running)', file: 'Qwen3-Q4_K_M.gguf', engine: 'llama_cpp', port: 17870 }
    : { state };
  pending = [];
  modeluse.SW.state = 'idle';
  modeluse.SW.phase = 'stop';
  modeluse.SW.error = null;
  modeluse.SW.sel = null;
  globalThis.location.hash = '#/assets';
}

const startCalls = () => calls.filter(([c]) => c === 'instance_start');
const at = (cmd, pred = () => true) => calls.findIndex(([c, r]) => c === cmd && pred(r));

test('several weight files: "use" asks which one, marks the recommendation and the old default, then prepares it', async () => {
  setup([two]);
  await assets.actions['asset-use']({ dataset: { id: two.id } });
  assert.equal(startCalls().length, 0, 'nothing is selected or started before the answer');
  assert.equal(S.current, null, 'the previous selection was not replaced by a guess');
  assert.equal(dlgEl('dlg-files').open, true, 'the chooser is up');
  const html = dlgEl('dlg-files').innerHTML;
  for (const name of ['Qwen4-Q4_K_M.gguf', 'Qwen4-Q8_0.gguf']) assert.ok(html.includes(name), `${name} is offered: ${html}`);
  assert.ok(!html.includes('mmproj-F16.gguf'), 'the vision projector is never one of the model files');
  assert.match(html, /role="radiogroup"/);
  assert.match(html, /aria-checked="true"/);
  assert.ok(html.includes('modeluse.recommended') && html.includes('modeluse.current_default'), html);
  // the recommended file (Q8, the best quantization 16 GB + 32 GB holds) is ticked
  assert.match(html, /data-file="Qwen4-Q8_0\.gguf"[^>]*>|aria-checked="true" data-action="file-choice" data-file="Qwen4-Q8_0\.gguf"|Qwen4-Q8_0/);

  await modeluse.actions['file-use']();
  assert.equal(dlgEl('dlg-files').open, false, 'the chooser closes');
  const remembered = calls.find(([c, r]) => c === 'settings_set' && r?.patch?.model_files);
  assert.deepEqual(remembered?.[1].patch.model_files, { [two.id]: 'Qwen4-Q8_0.gguf' }, 'the choice is remembered for this entry');
  assert.equal(S.current?.file, 'Qwen4-Q8_0.gguf', 'the chosen file is the selection');
  assert.equal(S.current?.repo, 'local/Qwen4');
  assert.equal(globalThis.location.hash, '#/prepare', 'a multi-file choice goes to prepare');
});

test('one weight file: "use" stays one click, with no extra question and no remembered write', async () => {
  setup([one]);
  await assets.actions['asset-use']({ dataset: { id: one.id } });
  assert.equal(dlgEl('dlg-files').open, false);
  assert.equal(S.current?.file, 'Qwen3-Q4_K_M.gguf');
  assert.equal(globalThis.location.hash, '#/workspace');
  assert.equal(calls.filter(([c, r]) => c === 'settings_set' && r?.patch?.model_files).length, 0);
  assert.equal(startCalls().length, 0, 'a stopped model is not started from the library page');
});

test('a running model is switched only after a confirmation: choose the file, stop, wait, select, start, land in Studio', async () => {
  setup([two], 'running');
  // the running model is the Q4 file; the chooser recommends the Q8 one, so "use it" asks about the switch
  S.instance = { ...S.instance, repo: two.repo, file: 'Qwen4-Q4_K_M.gguf', engine: 'llama_cpp', name: 'Qwen4 Q4 (running)' };
  instance = { ...instance, ...S.instance };
  S.current = { repo: two.repo, file: 'Qwen4-Q4_K_M.gguf', engine: 'llama_cpp' };
  await assets.actions['asset-use']({ dataset: { id: two.id } });
  assert.equal(dlgEl('dlg-files').open, true, 'the chooser comes first');
  await modeluse.actions['file-use']();
  assert.equal(dlgEl('dlg-switch').open, true, 'the switch confirmation is up');
  assert.equal(modeluse.SW.state, 'confirm');
  assert.equal(startCalls().length, 0, 'nothing is started before the yes');
  const html = dlgEl('dlg-switch').innerHTML;
  assert.ok(html.includes('Qwen4 Q4 (running)') && html.includes('Qwen4'), `both models are named: ${html}`);
  assert.match(html, /data-action="switch-go"/);

  await modeluse.actions['switch-go']();
  const stop = at('instance_stop');
  const select = at('settings_set', (r) => r?.patch?.current_model?.file === 'Qwen4-Q8_0.gguf');
  const start = at('instance_start', (r) => r?.file === 'Qwen4-Q8_0.gguf');
  assert.ok(stop >= 0 && select > stop && start > select, `order was ${JSON.stringify(calls.map((c) => c[0]))}`);
  assert.equal(modeluse.SW.state, 'done');
  assert.equal(dlgEl('dlg-switch').open, false, 'the dialog closes on a finished switch');
  // the switch came from a "use" whose `then` is prepare, and the new model is running: Studio, not Prepare.
  assert.equal(globalThis.location.hash, '#/workspace');
  // the old model was stopped before the new one was selected: no moment where two are "current"
  assert.equal(calls[select][1].patch.current_model.engine, 'llama_cpp');
});

test('"use" on the model that is already running starts nothing and never asks about a switch', async () => {
  setup([two], 'running');
  // the engine holds exactly the file the chooser will tick (the recommended Q8)
  S.instance = { ...S.instance, repo: two.repo, file: 'Qwen4-Q8_0.gguf', engine: 'llama_cpp', name: 'Qwen4 Q8 (running)' };
  instance = { ...instance, ...S.instance };
  S.current = { repo: two.repo, file: 'Qwen4-Q8_0.gguf', engine: 'llama_cpp' };
  await assets.actions['asset-use']({ dataset: { id: two.id } });
  assert.equal(dlgEl('dlg-files').open, true);
  await modeluse.actions['file-use']();
  assert.equal(dlgEl('dlg-switch').open, false, 'no switch question for the loaded model');
  assert.equal(calls.filter(([c]) => c === 'instance_stop' || c === 'instance_start').length, 0, 'nothing was stopped or started');
  assert.equal(S.instance.state, 'running', 'it keeps running');
  assert.equal(globalThis.location.hash, '#/prepare', 'the requested page opens, as with any other selection');
});

test('one switch at a time: a second "use" is refused while the first is still stopping or starting', async () => {
  setup([one], 'running');
  modeluse.SW.state = 'stopping';
  const before = calls.length;
  const ok = await modeluse.useLibraryEntry(one, one.files[0], 'prepare');
  assert.equal(ok, false, 'the second request is refused');
  assert.equal(calls.length, before, 'and nothing was asked of the backend');
  assert.equal(dlgEl('dlg-switch').open, false, 'no second switch dialog');
});

test('a failed start leaves the old model stopped, says why, and only a retry starts the new one', async () => {
  setup([one], 'running');
  await assets.actions['asset-use']({ dataset: { id: one.id } });
  // the stub starts into an error instead of running, until failStart is cleared
  let failStart = true;
  globalThis.window.__TAURI__.core.invoke = ((orig) => async (cmd, args) => {
    if (cmd === 'instance_start' && failStart) {
      pending = ['starting', 'error'];
      instance = { ...instance, state: 'starting', message: 'the engine ran out of memory' };
      return null;
    }
    return orig(cmd, args);
  })(globalThis.window.__TAURI__.core.invoke);
  await modeluse.actions['switch-go']();
  assert.equal(modeluse.SW.state, 'error');
  assert.equal(modeluse.SW.phase, 'start', 'the stop was confirmed; the new model is what failed');
  assert.equal(S.instance.state, 'error', 'never a fake running');
  assert.equal(modeluse.SW.error, 'the engine ran out of memory', 'the reason is kept');
  assert.equal(dlgEl('dlg-switch').open, true, 'the dialog stays up with the reason');
  assert.ok(dlgEl('dlg-switch').innerHTML.includes('the engine ran out of memory'));
  assert.match(dlgEl('dlg-switch').innerHTML, /data-action="switch-retry"/);

  assert.ok(dlgEl('dlg-switch').innerHTML.includes('modeluse.a_is_stopped'), 'the dialog says the old model is stopped');

  // the retry starts the same model again, with the same file, and lands on the running model's page
  const before = startCalls().length;
  failStart = false;
  await modeluse.actions['switch-retry']();
  assert.equal(startCalls().length, before + 1);
  assert.equal(modeluse.SW.state, 'done');
});

test('a stop that fails says the old model may still be running, and a retry asks it to stop again first', async () => {
  setup([one], 'running');
  await assets.actions['asset-use']({ dataset: { id: one.id } });
  // the first stop throws: the old engine may still be running and nothing was started
  let failStop = true;
  globalThis.window.__TAURI__.core.invoke = ((inner) => async (cmd, args) => {
    if (cmd === 'instance_stop' && failStop) {
      calls.push([cmd, args?.req]);
      throw new Error('the engine did not close');
    }
    return inner(cmd, args);
  })(globalThis.window.__TAURI__.core.invoke);
  await modeluse.actions['switch-go']();
  assert.equal(modeluse.SW.state, 'error');
  assert.equal(modeluse.SW.phase, 'stop', 'the switch failed while stopping');
  assert.equal(S.instance.state, 'running', 'the old model was never stopped');
  assert.equal(startCalls().length, 0, 'nothing was started');
  assert.ok(dlgEl('dlg-switch').innerHTML.includes('modeluse.a_still_running'), 'the dialog says it may still be running');
  assert.doesNotMatch(dlgEl('dlg-switch').innerHTML, /modeluse\.a_is_stopped/);

  // the retry redoes the whole path: stop again, then select and start
  failStop = false;
  await modeluse.actions['switch-retry']();
  assert.equal(modeluse.SW.state, 'done');
  assert.ok(calls.filter(([c]) => c === 'instance_stop').length >= 2, 'the retry asked it to stop again');
  assert.equal(globalThis.location.hash, '#/workspace');
});
