// Issue #389 local import-preview neutral wording candidate (frontend-only targeted regression).
//
// The folder scan has names, sizes and formats only: no Strata manifest content. A preview warning therefore
// must stay neutral, never name a family (Inkling 2 or otherwise) from a filename, and never imply that Qwen4
// PLE or tokenizer files are the missing companions. Importing stays allowed as it is.
//
// Run only this file: node --test tools/test-389-import-preview-neutral.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));

// Minimal DOM stubs before importing the real UI helpers (same pattern as other focused UI tests).
const fakeEl = () => ({
  classList: { add() {}, remove() {}, contains: () => false, toggle() {} },
  style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0, innerHTML: '', textContent: '',
  append() {}, remove() {}, animate: () => ({ finished: Promise.resolve() }),
  addEventListener() {}, setAttribute() {}, getAttribute: () => null, removeAttribute() {},
  querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
  focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {},
});
globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: false });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = () => 1;
globalThis.cancelAnimationFrame = () => {};
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.HTMLDialogElement = class {};
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } }, hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: () => null, querySelectorAll: () => [], createElement: fakeEl, body: fakeEl(),
  getElementById: () => null,
};
globalThis.location = { hash: '#/models/downloaded' };

const i18n = await import('../ui/js/i18n.js');
i18n.setCatalogs({ en, 'zh-CN': zh });
const { escHtml, msgText, setLanguage, t } = i18n;
const { candidateRows } = await import('../ui/js/util.js');

const QWEN_FILES = 'Qwen4-35B-A3B-PLE-Q4.gguf, tokenizer/chat_template.jinja, tokenizer/generation_config.json, tokenizer/tokenizer.json, tokenizer/tokenizer_config.json';
const NEUTRAL_KEY = 'models.import_strata_unknown_companions';

test('catalog: the neutral Strata import warning exists in both languages without parameters or family/Qwen4 claims', () => {
  for (const [lang, cat] of [['en', en], ['zh-CN', zh]]) {
    const text = cat[NEUTRAL_KEY];
    assert.equal(typeof text, 'string', `${lang}: key exists`);
    assert.ok(text.length > 40, `${lang}: wording is present`);
    assert.doesNotMatch(text, /\{[^}]+\}/, `${lang}: no parameters to leak a filename/shape/Qwen4 file list`);
    assert.doesNotMatch(text, /Inkling|Qwen4|\bPLE\b|tokenizer\//i, `${lang}: no guessed family or Qwen4 companion names`);
    assert.match(text, /Strata/, `${lang}: names the pack format`);
    if (lang === 'en') assert.doesNotMatch(text, /[\u3400-\u9fff]/, 'en: no CJK');
    else assert.doesNotMatch(text, /。$/, 'zh-CN: no trailing full stop');
  }
});

test('local import preview: Strata missing-companion warnings render the neutral text, never a family guess or Qwen4 files', () => {
  const candidate = {
    id: 'local/renamed-pack', folder: 'renamed-pack', rel: 'renamed-pack', format: 'strata', family: '',
    files: ['model.strata'], file_count: 1, size_gb: 0.001,
    warnings: [
      { code: 'import_strata_companions', params: { folder: 'C:/synthetic/renamed-pack', files: QWEN_FILES } },
      // The backend may carry a filename-derived shape/missing list; the preview must not repeat it as fact.
      { code: 'strata_shape_unsupported', params: { shape: 'Inkling 2', file: 'model.strata', missing: QWEN_FILES } },
    ],
  };
  for (const lang of ['en', 'zh-CN']) {
    setLanguage(lang);
    const html = candidateRows([candidate], [candidate.id]);
    const neutral = escHtml(t(NEUTRAL_KEY));
    assert.equal(html.split(neutral).length - 1, 2, `${lang}: both uncertain Strata warnings use the neutral text`);
    assert.match(html, /data-imp="local\/renamed-pack" checked/, `${lang}: the candidate stays selectable for import`);
    for (const forbidden of ['Inkling', 'Qwen4', 'PLE', 'tokenizer/', 'chat_template.jinja']) {
      assert.ok(!html.includes(forbidden), `${lang}: preview warning must not mention ${forbidden}: ${html}`);
    }
    assert.ok(html.includes(escHtml(candidate.id)), `${lang}: row identity remains visible`);
  }
  setLanguage('en');
});

test('local import preview: the neutral mapping is scoped to the two uncertain Strata warnings', () => {
  const sidecar = {
    format: 'strata', id: 'local/MTP', folder: 'MTP', rel: 'MTP', family: '',
    files: ['MTP/draft.strata'], file_count: 1, size_gb: 0.001,
    warnings: [{ code: 'import_strata_sidecar_only', params: { folder: 'C:/synthetic/MTP', files: 'draft.strata' } }],
  };
  for (const lang of ['en', 'zh-CN']) {
    setLanguage(lang);
    const html = candidateRows([sidecar], [sidecar.id]);
    const expected = escHtml(msgText(sidecar.warnings[0]));
    assert.ok(html.includes(expected), `${lang}: sidecar-only explanation is preserved`);
    assert.ok(!html.includes(escHtml(t(NEUTRAL_KEY))), `${lang}: sidecar-only is not replaced`);
  }
  setLanguage('en');
});
