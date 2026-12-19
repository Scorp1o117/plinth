// Issue #374: an ordinary search card (unpinned: its files carry no revision) must plan a not-yet-downloaded GGUF
// through llama.cpp first, exactly like a pinned file link. Specialist engines read GGUF files from the library only,
// so auto-selecting one before the files are here leaves Prepare at `plan_needs_files` and no way to download.
// Explicit engine choices and already-in-library files keep their engine; native Strata packs are never rerouted.
// Run: node --test tools/test-search-first-download-374.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const calls = [];
const toasts = [];
const settings = { current_model: null, smart_source: false, library_files: {}, presets: {} };
const toastHost = { append: (el) => toasts.push(el), children: [], matches: () => false, showPopover() {}, hidePopover() {} };
const node = () => ({
  classList: { add() {}, remove() {}, contains: () => false },
  style: { setProperty() {} }, dataset: {}, children: [], append() {}, remove() {},
  animate: () => ({ finished: Promise.resolve(), cancel() {} }),
  addEventListener() {}, setAttribute() {}, getAttribute: () => null, removeAttribute() {},
  querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
  focus() {}, matches: () => false, open: false,
});

globalThis.window = {
  addEventListener() {},
  matchMedia: () => ({ matches: true }),
  __TAURI__: {
    core: {
      invoke: async (cmd, args) => {
        const req = args?.req;
        calls.push([cmd, req]);
        if (cmd === 'settings_set') { Object.assign(settings, req?.patch || {}); return { ...settings }; }
        if (cmd === 'settings_get') return { ...settings };
        return {};
      },
    },
    event: { listen: async () => () => {} },
  },
};
globalThis.document = {
  documentElement: { lang: 'en', dataset: {}, style: { setProperty() {} } },
  hidden: false, activeElement: null, body: node(),
  addEventListener() {},
  querySelector: (s) => (s === '#toasts' ? toastHost : node()),
  querySelectorAll: () => [],
  createElement: node,
  getElementById: () => null,
};
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.location = { hash: '' };

const I = await import('../ui/js/i18n.js');
I.setCatalogs({
  en: JSON.parse(readFileSync(new URL('../ui/i18n/en.json', import.meta.url), 'utf8')),
  'zh-CN': JSON.parse(readFileSync(new URL('../ui/i18n/zh-CN.json', import.meta.url), 'utf8')),
});
I.setLanguage('en');
const { S } = await import('../ui/js/store.js');
const models = await import('../ui/js/screens/models.js');

const REPO = 'synthetic/Qwen4-Demo-GGUF';
const Q4 = 'Qwen4-Demo-Q4_K_M.gguf';
const Q5 = 'Qwen4-Demo-Q5_K_M.gguf';

/** An ordinary free-text search card: no pinned revision on any GGUF file. */
function searchCard(over = {}) {
  return {
    repo: REPO, name: 'Qwen4-Demo-GGUF', recommended: 0,
    engines: ['strata', 'llama_cpp'], engine_default: 'strata',
    source: 'huggingface', source_explicit: false,
    files: [
      { name: Q4, quant: 'Q4_K_M', size_gb: 20, split: 1, verdict: { level: 'smooth', engine: 'llama_cpp' } },
      { name: Q5, quant: 'Q5_K_M', size_gb: 23, split: 1, verdict: { level: 'smooth', engine: 'llama_cpp' } },
    ],
    ...over,
  };
}

function libraryRow(files, over = {}) {
  return {
    id: `${REPO}@main`, repo: REPO, name: 'Qwen4-Demo-GGUF', source: 'download', path: 'X:\\library\\models\\synthetic\\Qwen4-Demo-GGUF\\main',
    files: files.map((name) => ({ name, size_gb: 20, id: `${REPO}/main/${name}`, kind: name.includes('mmproj') ? 'mmproj' : 'model' })),
    ...over,
  };
}

function reset(card = searchCard(), library = [], current = null) {
  settings.current_model = null;
  calls.length = 0;
  toasts.length = 0;
  S.current = current;
  S.cards.clear();
  if (card) S.cards.set(card.repo, card);
  S.library = library;
  S.instance = { state: 'stopped' };
}

const toastTexts = () => toasts.map((el) => String(el.innerHTML || '').replace(/<[^>]*>/g, ' ').trim());
const savedSelection = () => calls.filter(([cmd, req]) => cmd === 'settings_set' && req?.patch?.current_model).at(-1)?.[1].patch.current_model;

test('ordinary search card without a revision plans its first GGUF download through llama.cpp and says why', async () => {
  reset();
  assert.equal(await models.pick(REPO, null, 'prepare'), true);
  assert.deepEqual(S.current, { repo: REPO, file: Q4, engine: 'llama_cpp' });
  assert.equal('revision' in savedSelection(), false, 'an ordinary selection keeps its unpinned identity');
  assert.equal('source' in savedSelection(), false, 'automatic provenance is not saved as an explicit source');
  assert.equal(location.hash, '#/prepare');
  const texts = toastTexts();
  assert.ok(texts.some((x) => /llama\.cpp downloads the files first/.test(x)), texts.join(' | '));
  assert.ok(texts.some((x) => /Pick Strata on Prepare once they are here/.test(x)), 'the card engine is still named: ' + texts.join(' | '));
});

test('ordinary search Q4 → Q5 → Q4: every missing file is routed to llama.cpp first, then the library decides', async () => {
  reset();
  assert.equal(await models.pick(REPO, Q4, 'prepare'), true);
  assert.equal(S.current.engine, 'llama_cpp');
  assert.equal(S.current.file, Q4);
  assert.equal(await models.pick(REPO, Q5, 'prepare'), true);
  assert.equal(S.current.engine, 'llama_cpp');
  assert.equal(S.current.file, Q5);
  assert.equal(await models.pick(REPO, Q4, 'prepare'), true);
  assert.equal(S.current.engine, 'llama_cpp');
  assert.equal(S.current.file, Q4);

  // Q4 arrives in the library (download only / import), Q5 still has not: the card recommendation applies to Q4 only.
  reset(searchCard(), [libraryRow([Q4])]);
  assert.equal(await models.pick(REPO, Q4, 'prepare'), true);
  assert.equal(S.current.engine, 'strata', 'a file already in the library can use the recommended specialist');
  assert.equal(await models.pick(REPO, Q5, 'prepare'), true);
  assert.equal(S.current.engine, 'llama_cpp', 'the other quantization is still missing and is fetched by llama.cpp');
  assert.equal(await models.pick(REPO, Q4, 'prepare'), true);
  assert.equal(S.current.engine, 'strata', 'returning to the local Q4 uses the recommendation again');
});

test('an explicit engine argument is kept and the page does not silently switch it', async () => {
  reset();
  assert.equal(await models.pick(REPO, Q4, 'prepare', 'strata'), true);
  assert.equal(S.current.engine, 'strata');
  assert.equal(toastTexts().some((x) => /downloads the files first/.test(x)), false);
  reset();
  assert.equal(await models.pick(REPO, Q4, 'prepare', 'basalt'), true);
  assert.equal(S.current.engine, 'basalt');
});

test('an ordinary card that is already in the library keeps the recommended engine; companions do not stand in for the model', async () => {
  reset(searchCard(), [libraryRow([Q4, 'mmproj-Qwen4-Demo-F16.gguf'])]);
  assert.equal(await models.pick(REPO, Q4, 'prepare'), true);
  assert.equal(S.current.engine, 'strata', 'the local model row selects the card recommendation');
  assert.equal(toastTexts().some((x) => /downloads the files first/.test(x)), false);

  // Only the projector companion is present: the main file is still missing, so the first download is llama.cpp's.
  reset(searchCard(), [libraryRow(['mmproj-Qwen4-Demo-F16.gguf'])]);
  assert.equal(await models.pick(REPO, Q4, 'prepare'), true);
  assert.equal(S.current.engine, 'llama_cpp', 'a companion alone never proves the model file is in the library');
});

test('a split model and its companion files: the first shard decides the library lookup and the first download', async () => {
  const first = 'Qwen4-Demo-Q4_K_M-00001-of-00002.gguf';
  const second = 'Qwen4-Demo-Q4_K_M-00002-of-00002.gguf';
  const mmproj = 'mmproj-Qwen4-Demo-F16.gguf';
  const splitCard = searchCard({
    files: [
      { name: first, quant: 'Q4_K_M', size_gb: 20, split: 2, verdict: { level: 'smooth', engine: 'llama_cpp' } },
      { name: Q5, quant: 'Q5_K_M', size_gb: 23, split: 1, verdict: { level: 'smooth', engine: 'llama_cpp' } },
    ],
  });
  reset(splitCard);
  assert.equal(await models.pick(REPO, first, 'prepare'), true);
  assert.equal(S.current.engine, 'llama_cpp');
  assert.equal(S.current.file, first);

  reset(splitCard, [libraryRow([first, second, mmproj])]);
  assert.equal(await models.pick(REPO, first, 'prepare'), true);
  assert.equal(S.current.engine, 'strata', 'a complete split row plus its projector counts as in the library');
});

test('a pinned specific-file link card keeps its revision and still plans the first download through llama.cpp', async () => {
  const revision = 'a'.repeat(40);
  const pinned = searchCard({
    source_explicit: true, selected_file: Q4,
    files: searchCard().files.map((f) => ({ ...f, revision })),
  });
  reset(pinned);
  assert.equal(await models.pick(REPO, null, 'prepare'), true);
  assert.deepEqual(S.current, { repo: REPO, file: Q4, engine: 'llama_cpp', revision, source: 'huggingface' });
  assert.ok(toastTexts().some((x) => /llama\.cpp downloads the files first/.test(x)));
});

test('a native Strata pack card keeps Strata even before its files are in the library', async () => {
  const native = searchCard({
    repo: 'synthetic/Qwen4-Strata', name: 'Qwen4-Strata', engines: ['strata'], engine_default: 'strata',
    files: [{ name: 'Qwen4-Compact.strata', quant: 'Strata', size_gb: 28, split: 1, native_engine: 'strata', revision: 'b'.repeat(40), verdict: { level: 'slow', engine: 'strata' } }],
  });
  reset(native);
  assert.equal(await models.pick('synthetic/Qwen4-Strata', null, 'prepare'), true);
  assert.equal(S.current.engine, 'strata');
  assert.equal(S.current.revision, 'b'.repeat(40));
  assert.equal(toastTexts().some((x) => /downloads the files first/.test(x)), false);
});
