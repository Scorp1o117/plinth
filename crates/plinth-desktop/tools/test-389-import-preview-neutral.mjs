// Issue #389 local import-preview warning + receipt candidate (frontend-only, preview call site only).
//
// The folder scan has names, sizes and formats only: no Strata manifest content. At the import preview call site,
// uncertain companion warnings keep the explicit missing-file evidence from the scan, but do not guess a family
// from a file name, do not state that those files are required companions for any family, and do not promise that
// importing makes the model runnable. A successful receipt names only the imported entries; unticked entries stay
// not-imported, and failure/cancel keep the preview wording. Other warnings (sidecar-only no-model folders) stay as-is.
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

// Minimal DOM/Tauri stubs before loading the Models screen and its helpers (same pattern as test-import-folder-guidance).
const input = { value: '' };
const view = { innerHTML: '', querySelectorAll: () => [], querySelector: () => null };
const toasts = { append() {}, children: [] };
const requests = [];
let preview;
let confirmFailure = null;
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
          const imported = (req.confirm ? only : []).map((id) => ({
            id, repo: id, refreshed: false, bytes_total: 1, bytes_linked: 1, bytes_referenced: 0, source_independent: true,
          }));
          return {
            ...preview, path: req.path, added: req.confirm, refreshed: false,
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

const { render, actions, onChange } = await import('../ui/js/screens/models.js');
const i18n = await import('../ui/js/i18n.js');
const { escHtml, msgText, setCatalogs, setLanguage, t } = i18n;
const { candidateRows } = await import('../ui/js/util.js');
setCatalogs({ en, 'zh-CN': zh });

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

const scanPreview = async (lang, ...candidates) => {
  requests.length = 0;
  confirmFailure = null;
  setLanguage(lang);
  preview = { candidates, folder_hint: null };
  input.value = 'C:\\synthetic-fixture';
  render();
  await actions['imp-scan']();
  assert.deepEqual(requests, [{ path: input.value, confirm: false, only: [], replace: false }]);
  return view.innerHTML;
};

test('catalog: neutral warning/receipt copy is bilingual, keeps missing facts, has no family/Qwen4 claims, and does not promise runnable', () => {
  for (const [lang, cat] of [['en', en], ['zh-CN', zh]]) {
    for (const key of [PREVIEW_KEY, IMPORTED_KEY, UNTICKED_KEY]) {
      const text = cat[key];
      assert.equal(typeof text, 'string', `${lang}: ${key} exists`);
      assert.match(text, /\{missing\}/, `${lang}: ${key} carries explicit missing files`);
      assert.doesNotMatch(text, /Inkling|Qwen4|\bPLE\b|tokenizer\//i, `${lang}: ${key} template names no guessed family/Qwen4 companion`);
      assert.match(text, /Strata/, `${lang}: ${key} names the pack format`);
      if (lang === 'en') assert.doesNotMatch(text, /[\u3400-\u9fff]/, `en ${key}: no CJK`);
      else assert.doesNotMatch(text, /。$/u, `zh-CN ${key}: no trailing full stop`);
    }
    assert.match(cat[PREVIEW_KEY], lang === 'en' ? /The preview does not change files; importing does not verify that the model can run\./ : /预览不会修改文件，导入也不代表已验证可以运行/);
    assert.match(cat[IMPORTED_KEY], lang === 'en' ? /Importing does not verify that the model can run\./ : /导入也不代表已验证可以运行/);
    assert.match(cat[UNTICKED_KEY], lang === 'en' ? /was not imported/ : /没有导入/);
    assert.doesNotMatch(cat[PREVIEW_KEY], /Nothing was changed|没有改动任何内容/);
    const note = cat[RECEIPT_UNTICKED_KEY];
    assert.match(note, /\{n\}/, `${lang}: receipt note has explicit count`);
    assert.doesNotMatch(note, /Inkling|Qwen4|will run|保证可以运行/i, `${lang}: receipt note makes no family/runnable claim`);
    if (lang === 'en') assert.doesNotMatch(note, /[\u3400-\u9fff]/);
    else assert.doesNotMatch(note, /。$/u);
  }
  assert.ok(!('models.import_strata_unknown_companions' in en) && !('models.import_strata_unknown_companions' in zh));
});

test('import preview (before confirm): both uncertain Strata warnings keep explicit missing-file facts but never claim a family or required Qwen4 companions', async () => {
  const candidate = strataCandidate('local/renamed-pack', [
    { code: 'import_strata_companions', params: { folder: 'C:/synthetic/renamed-pack', files: QWEN_FILES } },
    // shape is only a filename-derived hint from the backend: the preview must not repeat it as fact.
    { code: 'strata_shape_unsupported', params: { shape: 'Inkling 2', file: 'model.strata', missing: SHAPE_MISSING } },
  ]);
  for (const lang of ['en', 'zh-CN']) {
    const html = await scanPreview(lang, candidate);
    assert.match(html, /data-imp="local\/renamed-pack" checked/, `${lang}: candidate stays selectable for import`);
    assert.equal(html.split(escHtml(t(PREVIEW_KEY, { missing: QWEN_FILES }))).length - 1, 1, `${lang}: first warning uses preview wording with missing list`);
    assert.equal(html.split(escHtml(t(PREVIEW_KEY, { missing: SHAPE_MISSING }))).length - 1, 1, `${lang}: second warning uses preview wording with missing list`);
    assert.ok(html.includes('Qwen4-35B-A3B-PLE-Q4.gguf') && html.includes('tokenizer/tokenizer.json'), `${lang}: explicit missing file names are not hidden`);
    assert.doesNotMatch(html, /Inkling/, `${lang}: shape hint must not become a family claim`);
    assert.doesNotMatch(html, /Strata requires Qwen4|Qwen4 companion|缺少 Qwen4 所需的配套文件|cannot run until these files are added|要先把这些文件加到|才能运行/i,
      `${lang}: neutral wording must not assert the missing files are required Qwen4 companions`);
    assert.match(html, lang === 'en' ? /The preview does not change files; importing does not verify that the model can run/ : /预览不会修改文件，导入也不代表已验证可以运行/,
      `${lang}: preview wording is accurate before any import`);
    assert.doesNotMatch(html, /Nothing was changed|没有改动任何内容/, `${lang}: preview copy does not contradict a later import receipt`);
  }
  setLanguage('en');
});

test('import confirm: bilingual imp-scan -> imp-add shows imp-use, keeps missing facts, and marks only imported vs unticked entries without a runnability promise', async () => {
  for (const lang of ['en', 'zh-CN']) {
    const ticked = strataCandidate('local/selected-pack', [
      { code: 'import_strata_companions', params: { folder: 'C:/synthetic/selected-pack', files: QWEN_FILES } },
    ]);
    const unticked = strataCandidate('local/unticked-pack', [
      { code: 'strata_shape_unsupported', params: { shape: 'Inkling 2', file: 'other.strata', missing: SHAPE_MISSING } },
    ]);
    const html0 = await scanPreview(lang, ticked, unticked);
    assert.ok(html0.includes(escHtml(t(PREVIEW_KEY, { missing: QWEN_FILES }))), `${lang}: preview is neutral before confirm`);
    // Import only the first candidate; the second stays unticked and must not look imported.
    onChange({ target: { dataset: { imp: unticked.id }, checked: false } });
    await actions['imp-add']();
    assert.equal(requests.length, 2, `${lang}: preview then confirm`);
    assert.deepEqual(requests[1], { path: input.value, confirm: true, only: [ticked.id], replace: false }, `${lang}: confirmation names only the ticked candidate`);
    const html = view.innerHTML;
    assert.ok(html.includes(t('models.added_to_the_model_library')), `${lang}: success badge is shown`);
    assert.match(html, /data-action="imp-use"/, `${lang}: receipt keeps imp-use`);
    // Missing facts are preserved for both entries (not covered up by the receipt).
    assert.ok(html.includes('Qwen4-35B-A3B-PLE-Q4.gguf') && html.includes('tokenizer/tokenizer.json'), `${lang}: imported missing facts remain visible`);
    assert.ok(html.includes('Qwen4-35B-A3B-PLE-Q8_0.gguf'), `${lang}: unticked missing facts remain visible`);
    assert.doesNotMatch(html, /Inkling/, `${lang}: filename shape hint is still ignored in the receipt`);
    assert.doesNotMatch(html, /Nothing was changed|没有改动任何内容/i, `${lang}: success receipt does not contradict itself with nothing-changed wording`);
    // Imported vs unticked are worded distinctly; the receipt never implies the unticked candidate was imported.
    assert.ok(html.includes(escHtml(t(IMPORTED_KEY, { missing: QWEN_FILES }))), `${lang}: ticked entry gets the receipt wording`);
    assert.ok(html.includes(escHtml(t(UNTICKED_KEY, { missing: SHAPE_MISSING }))), `${lang}: unticked entry is explicitly not imported`);
    assert.ok(html.includes(escHtml(t(RECEIPT_UNTICKED_KEY, { n: 1 }))), `${lang}: receipt counts the unticked entry as not added`);
    assert.ok(!html.includes(escHtml(t(PREVIEW_KEY, { missing: QWEN_FILES }))), `${lang}: post-confirm receipt does not reuse the preview wording`);
    assert.doesNotMatch(html, /will run|guaranteed to run|保证可以运行|一定可以运行/i, `${lang}: receipt does not promise the model can run`);
    assert.doesNotMatch(html, /cannot run until these files are added|要先把这些文件加到|才能运行/i, `${lang}: receipt does not claim those files are required to run`);
  }
  setLanguage('en');
});

test('import confirm failure and cancel keep preview wording and never show a success receipt', async () => {
  for (const lang of ['en', 'zh-CN']) {
    const candidate = strataCandidate('local/selected-pack', [
      { code: 'import_strata_companions', params: { folder: 'C:/synthetic/selected-pack', files: QWEN_FILES } },
    ]);
    await scanPreview(lang, candidate);
    confirmFailure = JSON.stringify({ code: 'lib_import_inside', params: {} });
    await actions['imp-add']();
    assert.equal(requests.length, 2, `${lang}: failure reached confirm`);
    assert.equal(requests[1].confirm, true, `${lang}: failure was after confirmation`);
    const html = view.innerHTML;
    assert.match(html, /err-block/, `${lang}: failure block is shown`);
    assert.ok(html.includes(escHtml(t(PREVIEW_KEY, { missing: QWEN_FILES }))), `${lang}: failure keeps preview wording and missing facts`);
    assert.ok(!html.includes('data-action="imp-use"'), `${lang}: no success receipt after failure`);
    assert.ok(!html.includes(t('models.added_to_the_model_library')), `${lang}: no success badge after failure`);
    assert.doesNotMatch(html, /Nothing was changed|没有改动任何内容/i);

    // A clean scan followed by cancel clears the preview and shows neither warning nor success receipt.
    await scanPreview(lang, candidate);
    actions['imp-cancel']();
    const afterCancel = view.innerHTML;
    assert.ok(!afterCancel.includes(escHtml(t(PREVIEW_KEY, { missing: QWEN_FILES }))), `${lang}: cancel clears the preview warning`);
    assert.ok(!afterCancel.includes('data-action="imp-use"'), `${lang}: cancel has no success receipt`);
    assert.ok(!afterCancel.includes(t('models.added_to_the_model_library')), `${lang}: cancel has no success badge`);
  }
  setLanguage('en');
});

test('shared helper: candidateRows keeps its existing warning wording by default for any other caller', async () => {
  const warning = { code: 'import_strata_companions', params: { folder: 'C:/synthetic/renamed-pack', files: QWEN_FILES } };
  const candidate = strataCandidate('local/renamed-pack', [warning]);
  for (const lang of ['en', 'zh-CN']) {
    setLanguage(lang);
    const html = candidateRows([candidate], [candidate.id]);
    assert.ok(html.includes(escHtml(msgText(warning))), `${lang}: default candidateRows uses msgText`);
    assert.ok(!html.includes(escHtml(t(PREVIEW_KEY, { missing: QWEN_FILES }))), `${lang}: default caller gets no preview override`);
  }
  setLanguage('en');
});

test('import preview: explicit structural sidecar-only warning is preserved unchanged', async () => {
  const sidecar = {
    id: 'local/MTP', rel: 'MTP', folder: 'MTP', format: 'strata', family: '',
    file_count: 1, size_gb: 0.001, files: ['MTP/draft.strata'],
    warnings: [{ code: 'import_strata_sidecar_only', params: { folder: 'C:/synthetic/MTP', files: 'draft.strata' } }],
  };
  for (const lang of ['en', 'zh-CN']) {
    const html = await scanPreview(lang, sidecar);
    assert.ok(html.includes(escHtml(msgText(sidecar.warnings[0]))), `${lang}: sidecar-only structural warning is preserved`);
    assert.ok(!html.includes(escHtml(t(PREVIEW_KEY, { missing: 'draft.strata' }))), `${lang}: sidecar-only is not neutralized`);
  }
  setLanguage('en');
});
