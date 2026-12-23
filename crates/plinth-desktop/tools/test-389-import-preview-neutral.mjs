// Issue #389 local import-preview warning review candidate (frontend-only, preview call site only).
//
// The folder scan has names, sizes and formats only: no Strata manifest content. At the import preview call site,
// uncertain companion warnings therefore keep the explicit missing-file evidence from the scan, but do not guess a
// family from a file name, do not state that those files are required companions for any family, and do not promise
// that importing makes the model runnable. Other warnings (such as a sidecar-only folder with no model) stay as-is.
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
        if (command === 'library_import_folder') {
          requests.push(req);
          return { ...preview, path: req.path, added: req.confirm };
        }
        if (command === 'engine_list') return [];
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

const { render, actions } = await import('../ui/js/screens/models.js');
const i18n = await import('../ui/js/i18n.js');
const { escHtml, msgText, setCatalogs, setLanguage, t } = i18n;
const { candidateRows } = await import('../ui/js/util.js');
setCatalogs({ en, 'zh-CN': zh });

const NEUTRAL_KEY = 'models.import_strata_unconfirmed_companions';
const QWEN_FILES = 'Qwen4-35B-A3B-PLE-Q4.gguf, tokenizer/chat_template.jinja, tokenizer/generation_config.json, tokenizer/tokenizer.json, tokenizer/tokenizer_config.json';
const SHAPE_MISSING = 'Qwen4-35B-A3B-PLE-Q4.gguf / Qwen4-35B-A3B-PLE-Q8_0.gguf';

const scanPreview = async (lang, ...candidates) => {
  requests.length = 0;
  setLanguage(lang);
  preview = { candidates, folder_hint: null };
  input.value = 'C:\\synthetic-fixture';
  render();
  await actions['imp-scan']();
  assert.deepEqual(requests, [{ path: input.value, confirm: false, only: [], replace: false }]);
  return view.innerHTML;
};

test('catalog: neutral warning names explicit missing files, has no family/Qwen4 claims, and does not promise runnable', () => {
  for (const [lang, cat] of [['en', en], ['zh-CN', zh]]) {
    const text = cat[NEUTRAL_KEY];
    assert.equal(typeof text, 'string', `${lang}: key exists`);
    assert.match(text, /\{missing\}/, `${lang}: carries the explicit missing-file parameter`);
    assert.doesNotMatch(text, /Inkling|Qwen4|\bPLE\b|tokenizer\//i, `${lang}: template names no guessed family or Qwen4 companion`);
    assert.match(text, /Strata/, `${lang}: names the pack format`);
    if (lang === 'en') {
      assert.doesNotMatch(text, /[\u3400-\u9fff]/, 'en: no CJK');
      assert.match(text, /importing does not verify that the model can run/i, 'en: no promise of runnability');
    } else {
      assert.doesNotMatch(text, /。$/u, 'zh-CN: no trailing full stop');
      assert.match(text, /导入也不代表已验证可以运行/, 'zh-CN: no promise of runnability');
    }
  }
  assert.ok(!('models.import_strata_unknown_companions' in en) && !('models.import_strata_unknown_companions' in zh));
});

test('import preview: both uncertain Strata warnings keep explicit missing-file facts but never claim a family or required Qwen4 companions', async () => {
  const candidate = {
    id: 'local/renamed-pack', rel: 'renamed-pack', folder: 'renamed-pack', format: 'strata', family: '',
    file_count: 1, size_gb: 0.001, files: ['model.strata'],
    warnings: [
      { code: 'import_strata_companions', params: { folder: 'C:/synthetic/renamed-pack', files: QWEN_FILES } },
      // shape is only a filename-derived hint from the backend: the preview must not repeat it as fact.
      { code: 'strata_shape_unsupported', params: { shape: 'Inkling 2', file: 'model.strata', missing: SHAPE_MISSING } },
    ],
  };
  for (const lang of ['en', 'zh-CN']) {
    const html = await scanPreview(lang, candidate);
    assert.match(html, /data-imp="local\/renamed-pack" checked/, `${lang}: candidate stays selectable for import`);
    // Both explicit missing lists remain visible (no evidence is covered up).
    const first = escHtml(t(NEUTRAL_KEY, { missing: QWEN_FILES }));
    const second = escHtml(t(NEUTRAL_KEY, { missing: SHAPE_MISSING }));
    assert.equal(html.split(first).length - 1, 1, `${lang}: first warning renders the neutral text with its missing list`);
    assert.equal(html.split(second).length - 1, 1, `${lang}: second warning renders the neutral text with its missing list`);
    assert.ok(html.includes('Qwen4-35B-A3B-PLE-Q4.gguf'), `${lang}: explicit missing file names are not hidden`);
    assert.ok(html.includes('tokenizer/tokenizer.json'), `${lang}: missing file list preserved`);
    // No unnamed evidence claim from the filename hint, and no claim that the pack needs these files to run.
    assert.doesNotMatch(html, /Inkling/, `${lang}: shape hint must not become a family claim`);
    assert.doesNotMatch(html, /Strata requires Qwen4|Qwen4 companion|缺少 Qwen4 所需的配套文件|cannot run until these files are added|要先把这些文件加到|才能运行/i,
      `${lang}: neutral wording must not assert the missing files are required Qwen4 companions`);
    assert.match(html, lang === 'en' ? /importing does not verify that the model can run/i : /导入也不代表已验证可以运行/,
      `${lang}: import does not promise the model can run`);
  }
  setLanguage('en');
});

test('shared helper: candidateRows keeps its existing warning wording by default for any other caller', async () => {
  const warning = { code: 'import_strata_companions', params: { folder: 'C:/synthetic/renamed-pack', files: QWEN_FILES } };
  const candidate = {
    id: 'local/renamed-pack', rel: 'renamed-pack', folder: 'renamed-pack', format: 'strata', family: '',
    file_count: 1, size_gb: 0.001, files: ['model.strata'], warnings: [warning],
  };
  for (const lang of ['en', 'zh-CN']) {
    setLanguage(lang);
    const html = candidateRows([candidate], [candidate.id]);
    assert.ok(html.includes(escHtml(msgText(warning))), `${lang}: default candidateRows uses msgText`);
    assert.ok(!html.includes(escHtml(t(NEUTRAL_KEY, { missing: QWEN_FILES }))), `${lang}: default caller gets no preview override`);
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
    assert.ok(!html.includes(escHtml(t(NEUTRAL_KEY, { missing: 'draft.strata' }))), `${lang}: sidecar-only is not neutralized`);
  }
  setLanguage('en');
});
