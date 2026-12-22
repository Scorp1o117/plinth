// Synthetic targeted regression for the OCR / image-generation purpose hints on Prepare: the library row's
// explicit GGUF architecture (or the card's architecture before the file is on disk) must reach the Prepare
// page exactly once in both languages, while the plan is still loading and after it loads, and an unknown or
// shared architecture or the ambiguous-download page must show no purpose claim. The hints are display-only:
// the ordinary plan and start choices stay offered.
// Run: node --test tools/test-model-purpose-hints.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const el = {
  innerHTML: '', children: [], append() {}, matches: () => false, hidePopover() {}, showPopover() {},
  querySelectorAll: () => [], querySelector: () => null, setAttribute() {}, closest: () => null,
};
let currentPlan = null;
let planHold = null;
const bridge = async (cmd) => {
  if (cmd !== 'prepare_plan') return {};
  if (planHold) await planHold;
  return currentPlan;
};
globalThis.window = {
  addEventListener() {},
  matchMedia: () => ({ matches: false }),
  __TAURI__: { event: { listen: async () => () => {} }, core: { invoke: bridge } },
};
globalThis.document = {
  addEventListener() {},
  createElement: () => ({ animate: () => ({ finished: Promise.resolve() }), remove() {}, classList: { add() {}, remove() {} } }),
  querySelector: () => el,
  querySelectorAll: () => [],
  documentElement: { dataset: {}, style: { setProperty() {} } },
};
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.location = { hash: '' };

const I = await import('../ui/js/i18n.js');
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));
const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
I.setCatalogs({ 'zh-CN': zh, en });
const prepare = await import('../ui/js/screens/prepare.js');
const store = await import('../ui/js/store.js');
const { S } = store;
const LANGS = ['zh-CN', 'en'];
const re = (text) => new RegExp(String(text).replace(/[.*+?^${}()|[\]\\]/g, '\\$&'));
const countOf = (html, text) => String(html).split(String(text)).length - 1;

const plan = (file) => ({
  repo: `local/${file.name}`, file: file.name, engine: 'llama_cpp', ok: true, problems: [],
  downloads: [], download_gb: 0, reuse_gb: 1, disk_needed_gb: 1, free_gb: 100, library_root: 'D:\\Plinth',
  engine_install: { needed: false, label: 'llama.cpp', size_mb: 0 },
  multimodal: { understands_images: false, turned_off: false, projector_present: false, projector_fetchable: false, kind: 'projector', projector: null },
  run_vision: { requested: false, engine: 'unknown' },
  source_order: 'huggingface_only', source_plan: [], source_authority: 'huggingface', source_authority_endpoint: '',
  steps: { check: { state: 'todo' }, download: { state: 'todo' }, convert: { state: 'todo' }, launch: { state: 'todo' } },
});

function setSelection(file) {
  prepare.invalidatePlan();
  S.cards.clear();
  S.current = { repo: `local/${file.name}`, file: file.name, engine: 'llama_cpp', library_id: `local/${file.name}/imported/${file.name}` };
  S.settings = { library_root: 'D:\\Plinth' };
  S.engines = [];
  S.enginesRev = 0;
  S.instance = { state: 'stopped' };
  S.hw = { volumes: [] };
  S.downloads.clear(); S.ambiguousTasks = []; S.run = null; S.planRead = null;
  S.library = [{
    id: `local/${file.name}`, repo: `local/${file.name}`, name: file.name, path: 'D:\\Plinth\\models\\local\\x',
    files: [{ ...file, id: `local/${file.name}/imported/${file.name}` }],
  }];
  currentPlan = plan(file);
  planHold = null;
  el.innerHTML = '';
}

test('the Prepare page shows the OCR and image purpose hints from an explicit GGUF architecture', () => {
  for (const lang of LANGS) {
    I.setLanguage(lang);
    const ocr = prepare.purposeNotice({ kind: 'model', gguf_arch: 'paddleocr' });
    assert.match(ocr, /model-purpose-ocr/);
    assert.match(ocr, re(I.t('assets.file_role_ocr')));
    assert.match(ocr, re(I.t('prepare.role_ocr_hint')));
    const image = prepare.purposeNotice({ kind: 'model', gguf_arch: 'qwen_image21' });
    assert.match(image, /model-purpose-image/);
    assert.match(image, re(I.t('assets.file_role_image')));
    assert.match(image, re(I.t('prepare.role_image_hint')));
    // A shared or unknown architecture makes no purpose claim.
    for (const arch of ['deepseek2-ocr', 'qwen2', 'glm4', 'future']) {
      assert.equal(prepare.purposeNotice({ kind: 'model', gguf_arch: arch }), '', `${lang} ${arch}`);
    }
  }
});

test('an OCR or image library row renders exactly one purpose notice, before and after the plan loads', async () => {
  for (const [lang, arch, title, hint, id] of [
    ['zh-CN', 'paddleocr', 'assets.file_role_ocr', 'prepare.role_ocr_hint', 'model-purpose-ocr'],
    ['en', 'paddleocr', 'assets.file_role_ocr', 'prepare.role_ocr_hint', 'model-purpose-ocr'],
    ['zh-CN', 'qwen_image21', 'assets.file_role_image', 'prepare.role_image_hint', 'model-purpose-image'],
    ['en', 'qwen_image21', 'assets.file_role_image', 'prepare.role_image_hint', 'model-purpose-image'],
  ]) {
    I.setLanguage(lang);
    const file = { name: 'model.gguf', kind: 'model', gguf_arch: arch, size_gb: 1, size_bytes: 1, verdict: { level: 'slow' } };
    setSelection(file);
    let release;
    planHold = new Promise((resolve) => { release = resolve; });
    const pending = prepare.render();
    const loading = el.innerHTML;
    const hintText = I.t(hint);
    const titleText = I.t(title);
    assert.match(loading, /data-action="prep-run"/, `${lang} ${arch}: the loading page is drawn`);
    assert.equal(countOf(loading, `id="${id}"`), 1, `${lang} ${arch}: exactly one purpose id while the plan has not loaded`);
    assert.equal(countOf(loading, hintText), 1, `${lang} ${arch}: one hint text while the plan has not loaded`);
    assert.equal(countOf(loading, 'id="model-purpose-'), 1, `${lang} ${arch}: no duplicate purpose id while loading`);
    release();
    planHold = null;
    await pending;
    const loaded = el.innerHTML;
    assert.equal(countOf(loaded, `id="${id}"`), 1, `${lang} ${arch}: exactly one purpose id after the plan loads`);
    assert.equal(countOf(loaded, hintText), 1, `${lang} ${arch}: one hint text after the plan loads`);
    assert.equal(countOf(loaded, 'model-purpose-'), 1, `${lang} ${arch}: exactly one purpose notice after loading`);
    assert.equal(countOf(loaded, titleText), 1, `${lang} ${arch}: one role title after loading`);
    assert.match(loaded, /data-action="prep-run"/, `${lang} ${arch}: the ordinary action stays`);
  }
});

test('an unknown or shared architecture renders no purpose claim and keeps the ordinary action', async () => {
  for (const lang of LANGS) {
    I.setLanguage(lang);
    for (const arch of ['future-arch', 'deepseek2-ocr', 'qwen2', 'glm4', 'lumina2']) {
      setSelection({ name: 'model.gguf', kind: 'model', gguf_arch: arch, size_gb: 1, size_bytes: 1, verdict: { level: 'slow' } });
      await prepare.render();
      assert.equal(countOf(el.innerHTML, 'id="model-purpose-'), 0, `${lang} ${arch}: no purpose id`);
      assert.equal(countOf(el.innerHTML, 'model-purpose-'), 0, `${lang} ${arch}: no purpose notice`);
      assert.match(el.innerHTML, /data-action="prep-run"/, `${lang} ${arch}: the ordinary action stays`);
    }
  }
});

test('the ambiguous-downloads page renders no purpose notice', async () => {
  for (const lang of LANGS) {
    I.setLanguage(lang);
    setSelection({ name: 'model.gguf', kind: 'model', gguf_arch: 'paddleocr', size_gb: 1, size_bytes: 1, verdict: { level: 'slow' } });
    S.ambiguousTasks = ['task-a', 'task-b'];
    S.downloads.set('task-a', {});
    S.downloads.set('task-b', {});
    await prepare.render();
    assert.match(el.innerHTML, re(I.t('prepare.multiple_tasks')));
    assert.equal(countOf(el.innerHTML, 'id="model-purpose-'), 0, `${lang}: no purpose id on the ambiguous page`);
    assert.equal(countOf(el.innerHTML, 'model-purpose-'), 0, `${lang}: no purpose notice on the ambiguous page`);
  }
});
