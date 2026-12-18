// Automatic card provenance is not an explicit registry choice: a bare owner/model card must not
// persist or forward a locked source when Smart Source is off, while a deliberately named HF/MS
// address must keep its source locked with Smart Source on or off.
// Run: node --test tools/test-model-auto-source.mjs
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
    focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {}, scrollTop: 0,
    getBoundingClientRect: () => ({ top: 0, left: 0, width: 0, height: 0 }),
    showModal() { node.open = true; }, close() { node.open = false; },
    get textContent() { return String(node.innerHTML || '').replace(/<[^>]*>/g, ' ').replace(/\s+/g, ' ').trim(); },
    set textContent(v) { node.innerHTML = v; },
    ...extra,
  };
  return node;
}

const viewEl = fakeEl({ id: 'view', innerHTML: '' });
const inputEl = { value: '' };
const toasts = [];
const toastHost = fakeEl({ id: 'toasts' });
toastHost.append = (el) => { toasts.push(el); };
const dialogs = new Map();
const dialog = (id) => {
  if (!dialogs.has(id)) dialogs.set(id, fakeEl({ id }));
  return dialogs.get(id);
};
globalThis.document = {
  documentElement: { lang: 'en', dataset: {}, style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (s) => (s === '#imp-path' ? inputEl : s === '#toasts' ? toastHost : s.startsWith('[data-view=') ? viewEl : s.startsWith('#') ? dialog(s.slice(1)) : fakeEl()),
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
  getElementById: () => null,
};
globalThis.location = { hash: '#/models/downloaded' };

const clone = (v) => structuredClone(v);
const OLD = { repo: 'synthetic/Old-GGUF', file: 'Old-Q4_K_M.gguf', engine: 'llama_cpp' };
const FILE = 'Auto-Q4_K_M.gguf';
const card = (repo, source, source_explicit, file = FILE) => ({
  repo, name: repo.split('/').pop(), recommended: 0, offline: false,
  engines: ['llama_cpp'], engine_default: 'llama_cpp',
  files: [{
    name: file, variant_id: file, size_gb: 1.25, quant: 'Q4_K_M', split: 1, recommended: true,
    verdict: { level: 'smooth', engine: 'llama_cpp', ctx: 8192 },
  }],
  source, source_explicit,
});

let settings = clone({ current_model: OLD, theme: 'light', library_files: {}, presets: {} });
let calls = [];
let importPreview = null;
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
      if (cmd === 'settings_get') return clone(settings);
      if (cmd === 'settings_set') {
        const patch = req?.patch || {};
        applyPatch(patch);
        return clone(settings);
      }
      if (cmd === 'hub_call') return { status: 200, body: { data: [] } };
      if (cmd === 'library_import_folder') return { ...importPreview, path: req?.path, added: req?.confirm };
      if (cmd === 'catalog_starters') return { tier: 16, picks: [] };
      if (cmd === 'library_list') return [];
      if (cmd === 'hub_search') throw JSON.stringify({ code: 'hub_unreachable', params: {} });
      return {};
    },
  },
  event: { listen: async () => () => {} },
};

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-model-auto-source-'));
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
const models = await import(file('screens/models.js'));
const { S } = store;

function setup({ smart_source = false, cards = [] } = {}) {
  settings = clone({ current_model: OLD, theme: 'light', library_files: {}, presets: {}, smart_source });
  calls = [];
  importPreview = null;
  S.current = clone(OLD);
  S.settings = clone(settings);
  S.library = [];
  S.instance = { state: 'stopped' };
  S.run = null;
  S.downloads.clear();
  S.cards.clear();
  for (const c of cards) S.cards.set(c.repo, clone(c));
  toasts.length = 0;
  inputEl.value = '';
  viewEl.innerHTML = '';
  dialogs.forEach((d) => { d.innerHTML = ''; d.open = false; });
  location.hash = '#/models/downloaded';
}

const saved = () => settings.current_model;
const writes = (key) => calls.filter(([cmd, req]) => cmd === 'settings_set' && req?.patch && key in req.patch).map(([, req]) => req.patch);

test('bare automatic Hugging Face card with Smart Source off saves no explicit source', async () => {
  const c = card('synthetic/Auto-Bare-HF-GGUF', 'huggingface', false);
  setup({ smart_source: false, cards: [c] });
  assert.equal(await models.pick(c.repo, FILE, 'workspace'), true);
  assert.equal(saved()?.file, FILE);
  assert.equal('source' in saved(), false, `automatic provenance was saved as an explicit choice: ${JSON.stringify(saved())}`);
  assert.equal('source' in writes('current_model').at(-1).current_model, false);
});

test('bare automatic ModelScope card with Smart Source off saves no explicit source', async () => {
  const c = card('synthetic/Auto-Bare-MS-GGUF', 'modelscope', false);
  setup({ smart_source: false, cards: [c] });
  assert.equal(await models.pick(c.repo, FILE, 'workspace'), true);
  assert.equal(saved()?.file, FILE);
  assert.equal('source' in saved(), false, `automatic provenance was saved as an explicit choice: ${JSON.stringify(saved())}`);
});

test('automatic card with Smart Source on still saves no explicit source', async () => {
  const c = card('synthetic/Auto-Bare-Smart-GGUF', 'huggingface', false);
  setup({ smart_source: true, cards: [c] });
  assert.equal(await models.pick(c.repo, FILE, 'workspace'), true);
  assert.equal('source' in saved(), false);
});

test('deliberately selected Hugging Face card keeps its source locked with Smart Source off', async () => {
  const c = card('synthetic/Explicit-HF-GGUF', 'huggingface', true);
  setup({ smart_source: false, cards: [c] });
  assert.equal(await models.pick(c.repo, FILE, 'workspace'), true);
  assert.equal(saved()?.source, 'huggingface');
});

test('deliberately selected ModelScope card keeps its source locked with Smart Source off', async () => {
  const c = card('synthetic/Explicit-MS-GGUF', 'modelscope', true);
  setup({ smart_source: false, cards: [c] });
  assert.equal(await models.pick(c.repo, FILE, 'workspace'), true);
  assert.equal(saved()?.source, 'modelscope');
});

test('deliberately selected Hugging Face card keeps its source locked with Smart Source on', async () => {
  const c = card('synthetic/Explicit-HF-Smart-GGUF', 'huggingface', true);
  setup({ smart_source: true, cards: [c] });
  assert.equal(await models.pick(c.repo, FILE, 'workspace'), true);
  assert.equal(saved()?.source, 'huggingface');
});

test('import preview use does not turn automatic card provenance into an explicit source', async () => {
  const c = card('synthetic/Auto-Imported-GGUF', 'huggingface', false);
  setup({ smart_source: false, cards: [c] });
  inputEl.value = 'I:\\synthetic-fixture';
  importPreview = { repo: c.repo, local_repo: null, guess_repo: null, candidates: [{ id: c.repo, rel: 'Auto', file_count: 1, size_gb: 1.25, format: 'gguf' }], folder_hint: null };
  models.render();
  await models.actions['imp-scan']();
  await models.actions['imp-use']();
  assert.equal(saved()?.repo, c.repo);
  assert.equal('source' in saved(), false, `automatic import-use provenance was saved as an explicit choice: ${JSON.stringify(saved())}`);
});

test('import preview use keeps a deliberately selected Hugging Face source locked', async () => {
  const c = card('synthetic/Explicit-Imported-GGUF', 'huggingface', true);
  setup({ smart_source: false, cards: [c] });
  inputEl.value = 'I:\\synthetic-fixture';
  importPreview = { repo: c.repo, local_repo: null, guess_repo: null, candidates: [{ id: c.repo, rel: 'Explicit', file_count: 1, size_gb: 1.25, format: 'gguf' }], folder_hint: null };
  models.render();
  await models.actions['imp-scan']();
  await models.actions['imp-use']();
  assert.equal(saved()?.repo, c.repo);
  assert.equal(saved()?.source, 'huggingface');
});
