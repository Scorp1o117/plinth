// Issue #389 Hub card neutral wording candidate (frontend-only, synthetic Node regression).
//
// Hub card data is the repository file listing, not the pack manifest. The two backend missing-companion details
// assert Qwen4 PLE/companions or a family from the path/file name alone; these preview/detail cards now render a
// neutral bilingual message that keeps the explicit missing file list, while sidecar-only structural checks,
// metadata failures, support errors and unverified-pack details keep their original wording. No fetch, manifest
// read, backend change or card operation change is involved.
//
// Run only this file: node --test tools/test-389-hub-neutral-copy.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));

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
    getAnimations: () => [], focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {},
    close() { node.open = false; },
    get textContent() { return String(node.innerHTML || '').replace(/<[^>]*>/g, ' ').replace(/\s+/g, ' ').trim(); },
    set textContent(v) { node.innerHTML = v; },
    ...extra,
  };
  return node;
}

const viewEl = fakeEl({ id: 'view-models', innerHTML: '' });
const qInput = { value: '' };
const toastHost = fakeEl({ id: 'toasts' });
let dialogHtml = '';
const dlg = {
  ...fakeEl(),
  get innerHTML() { return dialogHtml; },
  set innerHTML(v) { dialogHtml = v; },
  get textContent() { return dialogHtml.replace(/<[^>]*>/g, ' ').replace(/\s+/g, ' ').trim(); },
  set textContent(v) { dialogHtml = v; },
  showModal() { this.open = true; },
  querySelector: () => null,
};
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } }, hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (s) => {
    if (s === '[data-view=models]') return viewEl;
    if (s === '#q') return qInput;
    if (s === '#toasts') return toastHost;
    if (s === '#dlg-model') return dlg;
    return null;
  },
  querySelectorAll: () => [], createElement: () => fakeEl(), body: fakeEl(), getElementById: () => null,
};
globalThis.location = { hash: '#/models/find' };

let searchCards = [];
const hubCommands = [];
globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args?.req;
      hubCommands.push([cmd, req]);
      if (cmd === 'hub_search_page') return { cards: searchCards, next: null, has_more: false };
      if (cmd === 'hub_search') return [];
      if (cmd === 'hub_call') return { status: 200, body: { data: [] } };
      if (cmd === 'catalog_starters') return { tier: 'high', picks: [] };
      if (cmd === 'settings_get') return { current_model: null, library_files: {}, presets: {} };
      if (cmd === 'library_list') return [];
      if (cmd === 'engine_list') return [];
      if (cmd === 'hub_probe') return new Promise(() => {}); // leave detail in its first draw
      return {};
    },
  },
  event: { listen: async () => () => {} },
};

const i18n = await import('../ui/js/i18n.js');
i18n.setCatalogs({ en, 'zh-CN': zh });
const { escHtml, msgText, setLanguage, t } = i18n;
const store = await import('../ui/js/store.js');
const models = await import('../ui/js/screens/models.js');
const { S } = store;

const tick = () => new Promise((r) => setImmediate(r));
async function until(check, label = 'condition') {
  for (let i = 0; i < 200; i++) {
    if (check()) return;
    await tick();
  }
  throw new Error(`timed out waiting for ${label}: ${viewEl.innerHTML.slice(0, 400)}`);
}

const KEY = 'msg.hub_pack_unconfirmed_companions';
const repo = 'acme/renamed-strata';
const fileName = 'renamed/model.strata';
const QWEN_FILES = 'Qwen4-35B-A3B-PLE-Q4.gguf, tokenizer/chat_template.jinja, tokenizer/generation_config.json, tokenizer/tokenizer.json, tokenizer/tokenizer_config.json';
const HINT_DETAIL = `Qwen4 companion ${QWEN_FILES} is missing beside ${fileName}. The path or name also contains Inkling 2, which may indicate a Inkling 2 Strata native pack; if it is one, this build does not support that shape, and the Qwen4 PLE table and tokenizer files do not apply to it. Nothing was downloaded.`;
const SIMPLE_DETAIL = 'Strata requires Qwen4-35B-A3B-PLE-Q4.gguf beside the pack.';
const SIDECAR_DETAIL = 'This is the Vision companion of the pack, not a model. Choose the main pack MTP/model.strata instead.';
const METADATA_DETAIL = 'Hugging Face did not publish a size and SHA-256 for this pack.';

const hubCard = (reason) => {
  const verdict = { level: 'unsupported', reason, engine: 'strata', disk_gb: 0.001, verified: false, estimate: false };
  return {
    repo, name: 'Renamed Strata', recommended: 0, engines: ['strata'], engine_default: 'strata', engine_order: [],
    files: [{ name: fileName, native_engine: 'strata', variant_id: fileName, revision: 'a'.repeat(40), quant: 'Strata', size_gb: 0.001, split: 1, verdict }],
    verdict, summary: { code: 'models.summary' }, downloads: 0, likes: 0, verified: false, task: 'text', moe: false, source: 'huggingface',
  };
};

const reasonFor = (detail, engine = 'Strata') => ({
  code: 'hub_pack_unavailable', params: { file: fileName, engine, detail },
});

const showCard = async (card) => {
  S.cards.clear(); S.library = []; S.current = null; S.instance = { state: 'stopped' }; S.engines = [];
  searchCards = [card];
  qInput.value = 'hub-neutral-fixture';
  models.actions['models-search']();
  await until(() => viewEl.innerHTML.includes(`data-repo="${card.repo}"`), 'search card');
  return viewEl.innerHTML;
};

const showDetail = async (card) => {
  S.cards.set(card.repo, card);
  dlg.open = false; dialogHtml = '';
  models.actions['model-detail']({ dataset: { repo: card.repo } });
  await tick();
  assert.equal(dlg.open, true, 'detail dialog opens');
  return dialogHtml;
};

models.render();
await until(() => viewEl.innerHTML.includes('models-results'), 'initial render');

test('catalog: Hub missing-companion neutral copy is bilingual, keeps the missing list, names no family or Qwen4 requirement, and promises nothing runnable', () => {
  for (const [lang, cat] of [['en', en], ['zh-CN', zh]]) {
    const text = cat[KEY];
    assert.equal(typeof text, 'string', `${lang}: key exists`);
    assert.match(text, /\{file\}/);
    assert.match(text, /\{engine\}/);
    assert.match(text, /\{missing\}/);
    assert.doesNotMatch(text, /Inkling|Qwen4|\bPLE\b|tokenizer\//i, `${lang}: template names no family or Qwen4 companion`);
    assert.doesNotMatch(text, /requires Qwen4|can run|保证可以运行|一定可以运行/i, `${lang}: no requirement or runnable claim`);
    if (lang === 'en') assert.doesNotMatch(text, /[\u3400-\u9fff]/, 'en: no CJK');
    else assert.doesNotMatch(text, /。$/u, 'zh-CN: no trailing full stop');
    assert.ok(cat['msg.hub_pack_unavailable'], `${lang}: old wrapper key remains for other details`);
  }
});

test('Hub card and detail: filename/listing-based missing-companion details become neutral bilingual copy while keeping the explicit missing list', async () => {
  for (const lang of ['en', 'zh-CN']) {
    setLanguage(lang);
    for (const [label, detail, missing] of [
      ['fallback', SIMPLE_DETAIL, 'Qwen4-35B-A3B-PLE-Q4.gguf'],
      ['hinted', HINT_DETAIL, QWEN_FILES],
    ]) {
      const card = hubCard(reasonFor(detail));
      const cardHtml = await showCard(card);
      const neutral = escHtml(t(KEY, { file: fileName, engine: 'Strata', missing }));
      assert.ok(cardHtml.includes(neutral), `${lang} ${label}: card shows neutral bilingual text`);
      assert.match(cardHtml, /data-action="model-use"/, `${lang} ${label}: original card action remains`);
      assert.match(cardHtml, /data-action="model-detail"/, `${lang} ${label}: original detail action remains`);
      assert.ok(cardHtml.includes(missing.split(', ')[0]), `${lang} ${label}: explicit missing file list kept on card`);
      assert.doesNotMatch(cardHtml, /Inkling|requires Qwen4|Qwen4 companion|may indicate|do not apply|缺少 Qwen4 所需的配套文件/i,
        `${lang} ${label}: card does not assert a family or Qwen4 requirement from the name`);
      const detailHtml = await showDetail(card);
      assert.ok(detailHtml.includes(neutral), `${lang} ${label}: detail dialog shows neutral bilingual text`);
      assert.match(detailHtml, /data-action="model-pick"/, `${lang} ${label}: original detail pick action remains`);
      assert.ok(detailHtml.includes(missing.split(', ')[0]), `${lang} ${label}: explicit missing file list kept in detail`);
      assert.doesNotMatch(detailHtml, /Inkling|requires Qwen4|Qwen4 companion|may indicate|do not apply|缺少 Qwen4 所需的配套文件/i,
        `${lang} ${label}: detail does not assert a family or Qwen4 requirement from the name`);
    }
  }
  setLanguage('en');
});

test('Hub card: structural sidecar, metadata, support and non-Strata details, and unverified packs stay unchanged', async () => {
  for (const lang of ['en', 'zh-CN']) {
    setLanguage(lang);
    for (const detail of [SIDECAR_DETAIL, METADATA_DETAIL, 'Strata cannot use this pack on this PC (support detail).']) {
      const reason = reasonFor(detail);
      const expected = escHtml(msgText(reason));
      const card = hubCard(reason);
      const cardHtml = await showCard(card);
      assert.ok(cardHtml.includes(expected), `${lang}: original card detail kept: ${detail}`);
      assert.doesNotMatch(cardHtml, new RegExp(escHtml(t(KEY, { file: fileName, engine: 'Strata', missing: 'Qwen4-35B-A3B-PLE-Q4.gguf' })).replace(/[.*+?^${}()|[\]\\]/g, '\\$&')),
        `${lang}: structural/other detail is not replaced by neutral copy`);
      const detailHtml = await showDetail(card);
      assert.ok(detailHtml.includes(expected), `${lang}: original detail kept in dialog: ${detail}`);
    }
    // Other engine or other reason code is not touched.
    for (const reason of [
      reasonFor('NInfer native packs are downloaded from Hugging Face only.', 'NInfer'),
      { code: 'hub_pack_unverified', params: { engine: 'Strata' } },
    ]) {
      const card = hubCard(reason);
      if (reason.code === 'hub_pack_unverified') card.verdict.level = 'slow';
      const cardHtml = await showCard(card);
      assert.ok(cardHtml.includes(escHtml(msgText(reason))), `${lang}: non-target reason renders unchanged: ${reason.code}`);
      assert.doesNotMatch(cardHtml, new RegExp(escHtml(t(KEY, { file: fileName, engine: 'Strata', missing: 'Qwen4-35B-A3B-PLE-Q4.gguf' })).replace(/[.*+?^${}()|[\]\\]/g, '\\$&')),
        `${lang}: non-target reason gets no neutral replacement`);
    }
  }
  setLanguage('en');
});
