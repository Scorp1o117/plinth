// Issue #389 local import receipt immutability regression (frontend-only, synthetic Node).
//
// After a successful/already-in-library import, the receipt must show the backend imported IDs as read-only ticks,
// hide the bulk toggle, and ignore late change/toggle events and duplicate submission. Unticked entries keep their
// not-imported wording, count and missing facts; failure, cancel and a fresh rescan keep the preview selectable.
//
// Run only this file: node --test tools/test-389-import-receipt-readonly.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));

const input = { value: '' };
const view = { innerHTML: '', querySelectorAll: () => [], querySelector: () => null };
const toasts = { append() {}, children: [] };
const requests = [];
let preview;
let confirmFailure = null;
let confirmRefreshed = false;
globalThis.window = {
  addEventListener() {},
  matchMedia: () => ({ matches: true }),
  __TAURI__: {
    event: { listen: async () => () => {} },
    core: {
      invoke: async (command, { req } = {}) => {
        if (command === 'catalog_starters') return { tier: 16, picks: [] };
        if (command === 'hub_call') return { status: 200, body: { data: [] } };
        if (command === 'library_list') return [];
        if (command === 'settings_get') return {};
        if (command === 'engine_list') return [];
        if (command === 'library_import_folder') {
          requests.push(req);
          if (req.confirm && confirmFailure) {
            const f = confirmFailure;
            confirmFailure = null;
            throw f;
          }
          const only = Array.isArray(req.only) ? req.only : [];
          const refreshed = req.confirm && confirmRefreshed;
          const imported = (req.confirm ? only : []).map((id) => ({
            id, repo: id, refreshed, bytes_total: 1, bytes_linked: 1, bytes_referenced: 0, source_independent: true,
          }));
          return {
            ...preview, path: req.path, added: req.confirm, refreshed,
            repo: imported[0]?.id || preview?.candidates?.[0]?.id || '', imported,
          };
        }
        throw new Error(`unexpected command in focused test: ${command}`);
      },
    },
  },
};
const elements = { '#imp-path': input, '[data-view=models]': view, '#toasts': toasts };
globalThis.document = {
  addEventListener() {},
  querySelector: (sel) => elements[sel] ?? null,
  querySelectorAll: () => [],
  createElement: () => ({ remove() {} }),
  documentElement: { dataset: {}, style: { setProperty() {} } },
};
globalThis.location = { hash: '#/models/find' };

const { render, update, actions, onChange } = await import('../ui/js/screens/models.js');
const i18n = await import('../ui/js/i18n.js');
const { escHtml, msgText, setCatalogs, setLanguage, t } = i18n;
const { candidateRows } = await import('../ui/js/util.js');
setCatalogs({ en, 'zh-CN': zh });
setLanguage('en');

const PREVIEW_KEY = 'models.import_strata_unconfirmed_companions';
const IMPORTED_KEY = 'models.import_strata_unconfirmed_imported';
const UNTICKED_KEY = 'models.import_strata_unconfirmed_unticked';
const RECEIPT_UNTICKED_KEY = 'models.import_receipt_unticked';
const QWEN_FILES = 'Qwen4-35B-A3B-PLE-Q4.gguf, tokenizer/chat_template.jinja, tokenizer/generation_config.json, tokenizer/tokenizer.json, tokenizer/tokenizer_config.json';
const SHAPE_MISSING = 'Qwen4-35B-A3B-PLE-Q4.gguf / Qwen4-35B-A3B-PLE-Q8_0.gguf';

const strataCandidate = (id, warnings = []) => ({
  id, rel: id.split('/').pop(), folder: id.split('/').pop(), format: 'strata', family: '',
  file_count: 1, size_gb: 0.001, files: ['model.strata'], warnings,
});
const A = strataCandidate('local/a', [{ code: 'import_strata_companions', params: { folder: 'C:/synthetic/a', files: QWEN_FILES } }]);
const B = strataCandidate('local/b', [{ code: 'strata_shape_unsupported', params: { shape: 'Inkling 2', file: 'b.strata', missing: SHAPE_MISSING } }]);

function inputFor(html, id) {
  const idx = html.indexOf(`data-imp="${id}"`);
  if (idx < 0) return '';
  const start = html.lastIndexOf('<input', idx);
  const end = html.indexOf('>', idx);
  return start >= 0 && end >= 0 ? html.slice(start, end + 1) : '';
}
const isChecked = (tag) => /\bchecked\b/.test(tag);
const isDisabled = (tag) => /\bdisabled\b/.test(tag);
const tick = () => new Promise((r) => setImmediate(r));

async function scanPreview(candidates) {
  requests.length = 0;
  confirmFailure = null;
  confirmRefreshed = false;
  preview = { candidates, folder_hint: null };
  input.value = 'C:\\synthetic-fixture';
  render();
  await actions['imp-scan']();
  assert.deepEqual(requests, [{ path: input.value, confirm: false, only: [], replace: false }]);
  return view.innerHTML;
}

async function importOnlyA({ refreshed = false } = {}) {
  await scanPreview([A, B]);
  // Untick B on the ordinary preview (still selectable before confirm).
  onChange({ target: { dataset: { imp: B.id }, checked: false } });
  confirmRefreshed = refreshed;
  await actions['imp-add']();
  assert.equal(requests.length, 2, 'preview then one confirm');
  assert.deepEqual(requests[1], { path: input.value, confirm: true, only: [A.id], replace: false });
  return view.innerHTML;
}

test('receipt renders only backend imported ids as read-only ticks and hides the bulk toggle (en + zh-CN)', async () => {
  for (const lang of ['en', 'zh-CN']) {
    setLanguage(lang);
    const html = await importOnlyA();
    assert.match(html, /data-action="imp-use"/, `${lang}: imp-use kept`);
    assert.ok(html.includes(t('models.added_to_the_model_library')), `${lang}: success badge kept`);
    assert.ok(html.includes(escHtml(t(RECEIPT_UNTICKED_KEY, { n: 1 }))), `${lang}: unticked count kept`);
    assert.ok(html.includes('Qwen4-35B-A3B-PLE-Q4.gguf') && html.includes('tokenizer/tokenizer.json'), `${lang}: missing facts kept`);
    assert.ok(html.includes(escHtml(t(IMPORTED_KEY, { missing: QWEN_FILES }))), `${lang}: imported A wording kept`);
    assert.ok(html.includes(escHtml(t(UNTICKED_KEY, { missing: SHAPE_MISSING }))), `${lang}: unticked B wording kept`);
    const a = inputFor(html, A.id), b = inputFor(html, B.id);
    assert.ok(isChecked(a) && isDisabled(a), `${lang}: imported A is a checked read-only tick: ${a}`);
    assert.ok(!isChecked(b) && isDisabled(b), `${lang}: unticked B is an unchecked read-only box: ${b}`);
    assert.ok(!html.includes('data-action="imp-toggle"'), `${lang}: bulk select/none control hidden in receipt`);
  }
  setLanguage('en');
});

test('late change and bulk-toggle events after success cannot tick B alongside its unticked receipt wording', async () => {
  await importOnlyA();
  // A late change event tries to tick B after completion; redraw the screen afterwards.
  onChange({ target: { dataset: { imp: B.id }, checked: true } });
  update('refresh');
  let html = view.innerHTML;
  let b = inputFor(html, B.id);
  assert.ok(!isChecked(b), `late change must not check B in the immutable receipt: ${b}`);
  assert.ok(isDisabled(b), `late change must not enable B: ${b}`);
  assert.ok(html.includes(escHtml(t(UNTICKED_KEY, { missing: SHAPE_MISSING }))), 'B still carries the unticked wording');
  assert.equal(requests.length, 2, 'late change sends no import request');
  // A late bulk toggle tries select all/none after completion.
  actions['imp-toggle']({ dataset: { mode: 'all' }, innerHTML: '', setAttribute() {} });
  update('refresh');
  html = view.innerHTML;
  b = inputFor(html, B.id);
  assert.ok(!isChecked(b) && isDisabled(b), `late bulk toggle must not check/enable B: ${b}`);
  const a = inputFor(html, A.id);
  assert.ok(isChecked(a) && isDisabled(a), `late bulk toggle must not change imported A: ${a}`);
  assert.ok(!html.includes('data-action="imp-toggle"'), 'bulk toggle stays hidden');
  assert.equal(requests.length, 2, 'late bulk toggle sends no import request');
});

test('duplicate imp-add submission after a success receipt is refused with no second import request', async () => {
  await importOnlyA();
  const before = requests.length;
  await actions['imp-add']();
  await tick();
  assert.equal(requests.length, before, 'duplicate confirm after success must not call the import API');
  assert.equal(view.innerHTML.split('data-action="imp-use"').length - 1, 1, 'receipt remains one imp-use receipt');
  assert.ok(!view.innerHTML.includes('data-action="imp-add"'), 'no new add action is introduced');
});

test('already-in-library (refreshed) receipt is also read-only for imported ids with unticked count and missing facts kept', async () => {
  for (const lang of ['en', 'zh-CN']) {
    setLanguage(lang);
    const html = await importOnlyA({ refreshed: true });
    assert.ok(html.includes(t('models.already_in_library')), `${lang}: already-in-library badge`);
    assert.match(html, /data-action="imp-use"/, `${lang}: imp-use kept`);
    assert.ok(html.includes(escHtml(t(RECEIPT_UNTICKED_KEY, { n: 1 }))), `${lang}: unticked count kept`);
    assert.ok(html.includes('Qwen4-35B-A3B-PLE-Q4.gguf') && html.includes('tokenizer/tokenizer.json'), `${lang}: missing facts kept`);
    const a = inputFor(html, A.id), b = inputFor(html, B.id);
    assert.ok(isChecked(a) && isDisabled(a), `${lang}: refreshed imported A read-only checked: ${a}`);
    assert.ok(!isChecked(b) && isDisabled(b), `${lang}: unticked B read-only unchecked: ${b}`);
    assert.ok(!html.includes('data-action="imp-toggle"'), `${lang}: bulk toggle hidden`);
  }
  setLanguage('en');
});

test('failure, cancel and a fresh rescan keep the preview selectable', async () => {
  await scanPreview([A, B]);
  onChange({ target: { dataset: { imp: B.id }, checked: false } });
  confirmFailure = JSON.stringify({ code: 'lib_import_inside', params: {} });
  await actions['imp-add']();
  assert.equal(requests.length, 2, 'failure came from confirm');
  let html = view.innerHTML;
  assert.match(html, /err-block/, 'failure block is shown');
  let a = inputFor(html, A.id), b = inputFor(html, B.id);
  assert.ok(isChecked(a) && !isDisabled(a), `failure keeps preview A selectable: ${a}`);
  assert.ok(!isChecked(b) && !isDisabled(b), `failure keeps preview B selectable: ${b}`);
  assert.ok(html.includes('data-action="imp-toggle"'), 'failure keeps bulk toggle');
  // B can be ticked normally after failure.
  onChange({ target: { dataset: { imp: B.id }, checked: true } });
  update('refresh');
  b = inputFor(view.innerHTML, B.id);
  assert.ok(isChecked(b) && !isDisabled(b), `failure preview can tick B: ${b}`);
  assert.ok(!view.innerHTML.includes('data-action="imp-use"'), 'no receipt after failure');

  // Cancel clears the preview; a fresh scan starts with selectable preview again.
  actions['imp-cancel']();
  assert.ok(!view.innerHTML.includes('data-imp="local/a"'), 'cancel clears candidate rows');
  html = await scanPreview([A, B]);
  a = inputFor(html, A.id); b = inputFor(html, B.id);
  assert.ok(isChecked(a) && !isDisabled(a), `fresh scan A selectable: ${a}`);
  assert.ok(isChecked(b) && !isDisabled(b), `fresh scan B selectable: ${b}`);
  assert.ok(html.includes('data-action="imp-toggle"'), 'fresh scan shows bulk toggle');
  onChange({ target: { dataset: { imp: B.id }, checked: false } });
  update('refresh');
  b = inputFor(view.innerHTML, B.id);
  assert.ok(!isChecked(b) && !isDisabled(b), `fresh scan can untick B: ${b}`);
});

test('candidateRows default keeps enabled checkboxes for other callers', () => {
  const html = candidateRows([A, B], [A.id]);
  const a = inputFor(html, A.id), b = inputFor(html, B.id);
  assert.ok(isChecked(a) && !isDisabled(a), `default A enabled checked: ${a}`);
  assert.ok(!isChecked(b) && !isDisabled(b), `default B enabled unchecked: ${b}`);
});
