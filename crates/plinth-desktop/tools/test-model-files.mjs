// Issue #163: one model family may hold several files. The library lists every file with its role, size and
// quantization, a row with more than one model file opens a picker, a companion (an MTP draft layer, a vision
// projector) is never the model, and a choice made while a model runs becomes an explicit switch
// (`instance_switch`) instead of a silent nothing. Parameters offers Auto / Off for the MTP draft layer of
// llama.cpp, and Off is the only choice that leaves it out.
//
// The real modules run in Node (a temp copy, window.__TAURI__ stubbed, the way test-instance-busy.mjs loads them).
// Run: node --test tools/test-model-files.mjs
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
globalThis.setTimeout = () => 1;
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
    showModal() { node.open = true; }, close() { node.open = false; },
    get textContent() { return String(node.innerHTML || '').replace(/<[^>]*>/g, ' ').trim(); },
    set textContent(v) { node.innerHTML = v; },
    ...extra,
  };
  return node;
}

const viewEl = fakeEl({ id: 'view', innerHTML: '' });
const dialogs = new Map();
const dialog = (id) => {
  if (!dialogs.has(id)) dialogs.set(id, fakeEl({ id }));
  return dialogs.get(id);
};
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (s) => (s.startsWith('[data-view=') ? viewEl : s.startsWith('#') ? dialog(s.slice(1)) : fakeEl()),
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
  getElementById: () => null,
};
globalThis.location = { hash: '#/models/downloaded' };

const calls = [];
let switchAnswer = null;
globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      calls.push([cmd, args?.req]);
      switch (cmd) {
        case 'settings_get': return { presets: {}, current_model: null, library_files: {} };
        case 'settings_set': return args?.req?.patch || {};
        case 'hub_probe': return { layers: 32, ctx_train: 32768, kv_heads: 8, head_dim: 64 };
        case 'hub_search': return [];
        case 'hub_call': return { status: 200, body: { data: [] } };
        case 'instance_switch':
          if (switchAnswer) throw switchAnswer;
          return null;
        default: return {};
      }
    },
  },
  event: { listen: async () => {} },
};

// The real modules from a temp copy, so their relative imports resolve.
const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-model-files-'));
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
const tuning = await import(file(path.join('screens', 'tuning.js')));
const { S } = store;

const REPO = 'local/Qwen3-8B';
const ROW = {
  id: `${REPO}@main`, repo: REPO, name: 'Qwen3-8B', revision: 'main', path: 'X:\\models\\Qwen3-8B', size_gb: 5.5, source: 'import',
  files: [
    { name: 'Qwen3-8B-Q4_K_M.gguf', size_gb: 4.5, kind: 'model', hash_state: 'ok', id: `${REPO}/main/Qwen3-8B-Q4_K_M.gguf` },
    { name: 'Qwen3-8B-Q8_0.gguf', size_gb: 8, kind: 'model', hash_state: 'ok', id: `${REPO}/main/Qwen3-8B-Q8_0.gguf` },
    { name: 'Qwen3-8B-MTP-Q8_0.gguf', size_gb: 0.4, kind: 'draft', hash_state: 'ok', id: `${REPO}/main/Qwen3-8B-MTP-Q8_0.gguf` },
    { name: 'mmproj-Qwen3-8B-F16.gguf', size_gb: 0.9, kind: 'mmproj', hash_state: 'ok', id: `${REPO}/main/mmproj-Qwen3-8B-F16.gguf` },
  ],
};

function setup(instance = { state: 'stopped' }) {
  calls.length = 0;
  switchAnswer = null;
  S.instance = { state: 'stopped', ...instance };
  S.current = null;
  S.settings = { presets: {}, library_files: {} };
  S.library = [{ ...ROW, files: ROW.files.map((f) => ({ ...f })) }];
  S.libraryIndexing = false;
  S.cards.clear();
  S.cards.set(REPO, {
    repo: REPO, name: 'Qwen3-8B', recommended: 0, engines: ['llama_cpp'], engine_order: [],
    files: [{ name: 'Qwen3-8B-Q4_K_M.gguf', size_gb: 4.5, quant: 'Q4_K_M', verdict: { ctx: 8192, gpu_layers: 99, level: 'smooth', engine: 'llama_cpp' } }],
  });
  S.engines = [{ id: 'llama_cpp', name: 'llama.cpp', installed: true, size_mb: 0, support: { level: 'works', reasons: [] } }];
  S.engineScan = { folders: [], env: [] };
  S.foundUse = null;
  S.engineTask = null;
  S.hw = { gpus: [{ name: 'GPU', vram_gb: 16, engine_index: 0 }], ram: { total_gb: 32 } };
  S.savedGb = 0;
  viewEl.innerHTML = '';
  dialogs.forEach((d) => { d.innerHTML = ''; d.open = false; });
}

const button = (dataset) => ({ dataset, classList: { add() {}, remove() {} }, addEventListener() {}, setAttribute() {}, removeAttribute() {} });

test('a row lists every file with its role, and a companion is never counted as the model', () => {
  setup();
  assets.render();
  const html = viewEl.innerHTML;
  assert.match(html, /Qwen3-8B-MTP-Q8_0\.gguf/, 'the MTP draft file is listed');
  assert.match(html, /MTP draft layer/, 'it says the file is the MTP draft layer');
  assert.match(html, /Vision projector/, 'the projector has its own role');
  assert.match(html, /2 files/, 'the row says there is more than one model file');
  assert.match(html, /data-action="asset-use"/, 'the use button is drawn');
});

test('running models distinguish choosing a quantization from switching files', () => {
  setup({ state: 'running', repo: 'local/Other', name: 'Other', file: 'o.gguf' });
  assets.render();
  assert.match(viewEl.innerHTML, /data-action="asset-use"/);
  S.library[0].files = S.library[0].files.filter((f) => f.name !== 'Qwen3-8B-Q4_K_M.gguf');
  assets.render();
  assert.match(viewEl.innerHTML, /Switch to this/);
  // the row of the running model itself is not offered as a switch again
  setup({ state: 'running', repo: REPO, name: 'Qwen3-8B', file: 'Qwen3-8B-Q4_K_M.gguf' });
  assets.render();
  assert.match(viewEl.innerHTML, /badge sage.*Running|Running/, 'the running model says so');
});

test('the parts of one split stay one model in the picker', async () => {
  setup();
  S.library[0].files = [
    { name: 'Qwen3-8B-Q4_K_M-00001-of-00002.gguf', size_gb: 3, kind: 'model', hash_state: 'ok', id: 'a' },
    { name: 'Qwen3-8B-Q4_K_M-00002-of-00002.gguf', size_gb: 2, kind: 'model', hash_state: 'ok', id: 'b' },
    { name: 'Qwen3-8B-Q4_K_S.gguf', size_gb: 4, kind: 'model', hash_state: 'ok', id: 'c' },
    { name: 'Qwen3-8B-MTP-Q8_0.gguf', size_gb: 0.4, kind: 'draft', hash_state: 'ok', id: 'd' },
  ];
  await assets.actions['asset-use'](button({ id: ROW.id }));
  const dlg = dialog('dlg-file');
  const choices = await Promise.resolve([...dlg.innerHTML.matchAll(/data-action="fp-file" data-file="([^"]+)"/g)].map((m) => m[1]));
  assert.deepEqual(choices, ['Qwen3-8B-Q4_K_M-00001-of-00002.gguf', 'Qwen3-8B-Q4_K_S.gguf'], 'one entry per split, plus the single model file');
  assert.match(dlg.innerHTML, /5\.00 GB/, 'the split entry shows both parts together');
  assert.match(dlg.innerHTML, /2 shards|2 个分片|2 \{/, 'the split says how many parts it has');
});

test('a row with several model files opens the picker, and the chosen file is remembered and switched to', async () => {
  setup({ state: 'running', repo: 'local/Other', name: 'Other', file: 'o.gguf' });
  await assets.actions['asset-use'](button({ id: ROW.id }));
  const dlg = dialog('dlg-file');
  assert.equal(dlg.open, true, 'the picker opened');
  assert.match(dlg.innerHTML, /Qwen3-8B-Q4_K_M\.gguf/);
  assert.match(dlg.innerHTML, /Qwen3-8B-Q8_0\.gguf/, 'each model file is a choice');
  assert.match(dlg.innerHTML, /Qwen3-8B-MTP-Q8_0\.gguf/, 'the draft layer is listed with its role');
  assert.match(dlg.innerHTML, /data-action="fp-file" data-file="Qwen3-8B-Q8_0\.gguf"/);
  // choose the second quantization, then switch
  assets.actions['fp-file'](button({ file: 'Qwen3-8B-Q8_0.gguf' }));
  await assets.actions['fp-go']();
  const saved = calls.find(([c]) => c === 'settings_set');
  assert.ok(saved, 'the chosen file is persisted in the settings');
  assert.equal(saved[1].patch.library_files[ROW.id], 'Qwen3-8B-Q8_0.gguf', JSON.stringify(saved[1]));
  const sw = calls.find(([c]) => c === 'instance_switch');
  assert.ok(sw, `the switch command is the one called: ${JSON.stringify(calls.map((c) => c[0]))}`);
  assert.equal(sw[1].repo, REPO);
  assert.equal(sw[1].file, 'Qwen3-8B-Q8_0.gguf');
  assert.equal(S.current.file, 'Qwen3-8B-Q8_0.gguf', 'the choice is the current model');
  assert.equal(dlg.open, false, 'the picker closed after the switch');
});

test('a row with one model file uses it directly; a draft is never the selected file', async () => {
  setup();
  S.library[0].files = S.library[0].files.filter((f) => f.name !== 'Qwen3-8B-Q8_0.gguf');
  await assets.actions['asset-use'](button({ id: ROW.id }));
  assert.equal(dialog('dlg-file').open, false, 'no picker for a single model file');
  assert.equal(S.current.repo, REPO);
  assert.equal(S.current.file, 'Qwen3-8B-Q4_K_M.gguf', 'the model file, not the 0.4 GB MTP draft');
  assert.ok(!calls.some(([c]) => c === 'instance_switch'), 'nothing runs, so nothing is switched');
});

test('use on the model already running only opens the Studio, it does not switch', async () => {
  setup({ state: 'running', repo: REPO, name: 'Qwen3-8B', file: 'Qwen3-8B-Q8_0.gguf', engine: 'llama_cpp', revision: ROW.revision });
  S.current = { repo: REPO, file: 'Qwen3-8B-Q8_0.gguf', engine: 'llama_cpp', revision: 'main' };
  S.library[0].files = S.library[0].files.filter((f) => f.name !== 'Qwen3-8B-Q4_K_M.gguf');
  globalThis.location.hash = '#/models/downloaded';
  await assets.actions['asset-use'](button({ id: ROW.id }));
  assert.equal(dialog('dlg-file').open, false, 'a single model file needs no picker');
  const names = calls.map(([c]) => c);
  assert.ok(!names.includes('instance_switch'), `the running model is not stopped and reloaded: ${JSON.stringify(names)}`);
  assert.ok(!names.includes('instance_stop'), 'nothing is stopped');
  assert.equal(location.hash, '#/workspace', 'the click lands on the Studio');
});

test('the running file chosen in the picker only opens the Studio too, and another file still switches', async () => {
  setup({ state: 'running', repo: REPO, name: 'Qwen3-8B', file: 'Qwen3-8B-Q4_K_M.gguf', engine: 'llama_cpp', revision: ROW.revision });
  S.current = { repo: REPO, file: 'Qwen3-8B-Q4_K_M.gguf', engine: 'llama_cpp', revision: 'main' };
  globalThis.location.hash = '#/models/downloaded';
  await assets.actions['asset-use'](button({ id: ROW.id }));
  const dlg = dialog('dlg-file');
  assert.equal(dlg.open, true, 'the row has two model files, so the picker opens');
  assert.match(dlg.innerHTML, /class="row sel"[^>]*data-file="Qwen3-8B-Q4_K_M\.gguf"/, 'the running file is the one selected');
  await assets.actions['fp-go']();
  assert.ok(!calls.some(([c]) => c === 'instance_switch'), 'the running file is not switched');
  assert.equal(dlg.open, false, 'the picker closed');
  assert.equal(location.hash, '#/workspace', 'the running file lands on the Studio');
  // another file of the same row is a real switch
  calls.length = 0;
  globalThis.location.hash = '#/models/downloaded';
  await assets.actions['asset-use'](button({ id: ROW.id }));
  assets.actions['fp-file'](button({ file: 'Qwen3-8B-Q8_0.gguf' }));
  await assets.actions['fp-go']();
  const sw = calls.find(([c]) => c === 'instance_switch');
  assert.ok(sw, `another file of the running family switches: ${JSON.stringify(calls.map((c) => c[0]))}`);
  assert.equal(sw[1].file, 'Qwen3-8B-Q8_0.gguf');
});

test('the same file on another engine is still a switch', async () => {
  setup({ state: 'running', repo: REPO, name: 'Qwen3-8B', file: 'Qwen3-8B-Q8_0.gguf', engine: 'polystrata' });
  S.current = { repo: REPO, file: 'Qwen3-8B-Q8_0.gguf', engine: 'llama_cpp', revision: 'main' };
  S.library[0].files = S.library[0].files.filter((f) => f.name !== 'Qwen3-8B-Q4_K_M.gguf');
  await assets.actions['asset-use'](button({ id: ROW.id }));
  assert.equal(dialog('dlg-file').open, true, 'switching engines asks before stopping');
  assert.ok(!calls.some(([c]) => c === 'instance_switch'));
  await assets.actions['fp-go']();
  const sw = calls.find(([c]) => c === 'instance_switch');
  assert.ok(sw, 'a different engine stops the running one and starts the file on the chosen engine');
  assert.equal(sw[1].engine, 'llama_cpp');
});

test('a dismissed picker is not redrawn by a late instance event', async () => {
  setup();
  await assets.actions['asset-use'](button({ id: ROW.id }));
  const dlg = dialog('dlg-file');
  assert.equal(dlg.open, true, 'the picker opened');
  assets.actions['fp-close']();
  assert.equal(dlg.open, false, 'Cancel closes it');
  assets.update('instance');
  assert.equal(dlg.open, false, 'an instance event arriving while the close animates does not reopen it');
});

test('the saved file of a row wins when the picker opens again', async () => {
  setup();
  S.settings.library_files = { [ROW.id]: 'Qwen3-8B-Q8_0.gguf' };
  await assets.actions['asset-use'](button({ id: ROW.id }));
  const dlg = dialog('dlg-file');
  assert.match(dlg.innerHTML, /class="row sel"[^>]*data-action="fp-file" data-file="Qwen3-8B-Q8_0\.gguf"/, 'the saved choice is selected');
});

test('Parameters offers Auto / Off for the MTP draft of llama.cpp and Off leaves the file out of the command', async () => {
  setup();
  S.library[0].files = S.library[0].files.filter((f) => f.name !== 'Qwen3-8B-Q8_0.gguf');
  S.current = { repo: REPO, file: 'Qwen3-8B-Q4_K_M.gguf', engine: 'llama_cpp', revision: 'main' };
  S.settings.presets = {};
  await tuning.render();
  const html = viewEl.innerHTML;
  assert.match(html, /id="p-drafting"/, 'the drafting control is drawn for llama.cpp');
  assert.match(html, /Automatic \(Plinth/);
  assert.match(html, /Off \(never draft\)/);
  assert.doesNotMatch(html, /value="mtp"/, 'llama.cpp is not offered PolyStrata\'s explicit MTP vocabulary choice');
  const auto = tuning.argv();
  assert.match(auto, /-md "Qwen3-8B-MTP-Q8_0\.gguf"/, `Auto pairs the draft file: ${auto}`);
  assert.match(auto, /--spec-type draft-mtp/);
  assert.match(html, /Auto pairs the MTP draft file/, 'the reason is on screen');
  // Off is a real choice and removes both the file and the speculative type
  tuning.onInput({ target: { id: 'p-drafting', dataset: { p: 'drafting' }, value: 'off', type: 'select-one', closest: () => viewEl } });
  const command = tuning.argv();
  assert.doesNotMatch(command, /-md /, `Off reads no draft: ${command}`);
  assert.doesNotMatch(command, /--spec-type/, `Off adds no speculative type: ${command}`);
});

test('a switch refusal keeps the picker open with the coded error', async () => {
  setup({ state: 'running', repo: 'local/Other', name: 'Other', file: 'o.gguf' });
  switchAnswer = JSON.stringify({ code: 'already_loading', params: { model: 'Other' } });
  await assets.actions['asset-use'](button({ id: ROW.id }));
  assets.actions['fp-file'](button({ file: 'Qwen3-8B-Q8_0.gguf' }));
  await assets.actions['fp-go']();
  const dlg = dialog('dlg-file');
  assert.equal(dlg.open, true, 'the picker stays open on a refusal');
  assert.match(dlg.innerHTML, /The model did not switch/);
  assert.match(dlg.innerHTML, /already_loading|still loading/, 'the coded reason is shown');
});

test('a different running process invalidates an open switch confirmation', async () => {
  setup({ state: 'running', repo: 'local/Other', name: 'Other', file: 'o.gguf', pid: 10 });
  await assets.actions['asset-use'](button({ id: ROW.id }));
  S.instance = { ...S.instance, pid: 11 };
  await assets.actions['fp-go']();
  assert.ok(!calls.some(([c]) => c === 'instance_switch'));
});

// #307: the folder is the library object. Only its subtitle tracks the chosen file, not the aggregate size or the file list.
const modelSubtitles = () => {
  assets.render();
  return [
    viewEl.innerHTML.match(/class="library-row[^>]*>[\s\S]*?class="t-meta mono model-sub"[^>]*>([^<]+)</)?.[1],
    viewEl.innerHTML.match(/id="model-detail"[\s\S]*?class="detail-head"[\s\S]*?<\/h2><p class="t-meta">([^<]+)</)?.[1],
  ];
};

test('a mixed imported folder shows the confirmed file on the row and in Details, matching Studio Start (#307)', async () => {
  setup();
  const repo = 'local/Models', id = repo + '@imported';
  const files = ['Hy-MT3-1.8B-Q8_0.gguf', 'Qwen4-35B-Q4_K_M.gguf', 'Gemma-Q6_K.gguf', 'Llama-Q5_K_M.gguf'].map((name) => ({
    name, id: repo + '/imported/' + name, kind: 'model', size_gb: 4, hash_state: 'ok',
  }));
  const order = files.map((f) => f.name);
  S.library = [{ ...ROW, id, repo, revision: null, name: 'Models', path: 'X:\\models\\local\\Models\\imported', files, size_gb: 16 }];
  S.cards.set(repo, { ...S.cards.get(REPO), repo, name: 'Models', local: true, files: [files[0]] });
  const chosen = files[1];
  await assets.actions['asset-use'](button({ id }));
  assets.actions['fp-file'](button({ file: chosen.name }));
  await assets.actions['fp-go']();
  assert.equal(S.current.library_id, chosen.id);
  assert.equal(S.settings.library_files[id], chosen.name);
  const studio = await import(file(path.join('screens', 'workspace.js')));
  await studio.actions['ws-main'](button({}));
  const launch = calls.find(([cmd]) => cmd === 'instance_start')?.[1];
  assert.equal(launch?.file, chosen.name);
  assert.equal(launch?.library_id, chosen.id);
  assert.deepEqual(modelSubtitles(), [chosen.name, chosen.name]);
  assert.equal((viewEl.innerHTML.match(/>16\.0 GB<\/span><span [^>]*>4 files<\/span>/g) || []).length, 2);
  assert.deepEqual(S.library[0].files.map((f) => f.name), order);
  await assets.actions['asset-use'](button({ id }));
  assets.actions['fp-file'](button({ file: files[2].name }));
  assets.actions['fp-close']();
  assert.deepEqual(modelSubtitles(), [chosen.name, chosen.name], 'a cancelled pick is not committed');
  await assets.actions['asset-use'](button({ id }));
  assets.actions['fp-file'](button({ file: files[2].name }));
  await assets.actions['fp-go']();
  assert.deepEqual(modelSubtitles(), [files[2].name, files[2].name], 'reselecting changes both subtitles');
  assert.equal((viewEl.innerHTML.match(/#fam-gemma/g) || []).length, 2);
  assert.equal(calls.filter(([cmd]) => cmd === 'instance_start').length, 1, 'redraws and picks never start a model');
});

test('the running file wins over another selection, and a remembered pick must still be runnable (#307)', () => {
  const [first, second, draft] = ROW.files;
  setup({ state: 'running', repo: REPO, revision: ROW.revision, file: second.name, engine: 'llama_cpp' });
  S.current = { repo: REPO, revision: ROW.revision, file: first.name };
  S.settings.library_files[ROW.id] = first.name;
  assert.deepEqual(modelSubtitles(), [second.name, second.name]);
  S.instance = { state: 'stopped' };
  S.settings.library_files[ROW.id] = second.name;
  assert.deepEqual(modelSubtitles(), [first.name, first.name], 'a confirmed selection beats a stale picker preference');
  S.current = null;
  assert.deepEqual(modelSubtitles(), [second.name, second.name]);
  for (const stale of [draft.name, 'removed.gguf']) {
    S.settings.library_files[ROW.id] = stale;
    assert.deepEqual(modelSubtitles(), [first.name, first.name]);
  }
});

test('another folder or revision cannot supply the subtitle just because a file shares a name (#307)', () => {
  setup();
  const [first, second] = ROW.files;
  S.current = { repo: REPO, revision: 'v2', file: second.name };
  assert.deepEqual(modelSubtitles(), [first.name, first.name]);
  S.current = { repo: REPO, library_id: REPO + '/v2/' + second.name, file: second.name };
  assert.deepEqual(modelSubtitles(), [first.name, first.name]);
  S.current.library_id = second.id;
  assert.deepEqual(modelSubtitles(), [second.name, second.name]);
});
