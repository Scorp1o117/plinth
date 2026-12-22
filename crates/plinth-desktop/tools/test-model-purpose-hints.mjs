// Synthetic targeted regression for the OCR / image-generation purpose hints on Prepare: the library row's
// explicit GGUF architecture (or the card's architecture before the file is on disk) must reach the Prepare
// page in both languages, and an unknown or shared architecture must show no purpose claim. The hints are
// display-only: the ordinary plan and start choices stay offered.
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
const bridge = async (cmd) => (cmd === 'prepare_plan' ? currentPlan : {});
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
  S.downloads.clear(); S.run = null; S.planRead = null;
  S.library = [{
    id: `local/${file.name}`, repo: `local/${file.name}`, name: file.name, path: 'D:\\Plinth\\models\\local\\x',
    files: [{ ...file, id: `local/${file.name}/imported/${file.name}` }],
  }];
  currentPlan = plan(file);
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

test('an OCR or image library row reaches Prepare without adding a refusal or changing the offered action', async () => {
  for (const [lang, arch, title, hint, id] of [
    ['zh-CN', 'paddleocr', 'assets.file_role_ocr', 'prepare.role_ocr_hint', 'model-purpose-ocr'],
    ['en', 'paddleocr', 'assets.file_role_ocr', 'prepare.role_ocr_hint', 'model-purpose-ocr'],
    ['zh-CN', 'qwen_image21', 'assets.file_role_image', 'prepare.role_image_hint', 'model-purpose-image'],
    ['en', 'qwen_image21', 'assets.file_role_image', 'prepare.role_image_hint', 'model-purpose-image'],
  ]) {
    I.setLanguage(lang);
    const file = { name: 'model.gguf', kind: 'model', gguf_arch: arch, size_gb: 1, size_bytes: 1, verdict: { level: 'slow' } };
    setSelection(file);
    await prepare.render();
    assert.match(el.innerHTML, new RegExp(id));
    assert.match(el.innerHTML, re(I.t(title)), `${lang} ${arch}`);
    assert.match(el.innerHTML, re(I.t(hint)), `${lang} ${arch}`);
    assert.match(el.innerHTML, /data-action="prep-run"/, `${lang} ${arch}: the ordinary action stays`);
  }
});

test('an unknown library row keeps the ordinary Prepare page with no purpose claim', async () => {
  for (const lang of LANGS) {
    I.setLanguage(lang);
    setSelection({ name: 'model.gguf', kind: 'model', gguf_arch: 'future-arch', size_gb: 1, size_bytes: 1, verdict: { level: 'slow' } });
    await prepare.render();
    assert.doesNotMatch(el.innerHTML, /model-purpose-/);
    assert.match(el.innerHTML, /data-action="prep-run"/);
  }
});
