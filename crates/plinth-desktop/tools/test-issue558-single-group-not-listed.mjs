// issue #558 — targeted synthetic Node tests for the single-group not-listed preview hint.
// Real models.js/i18n modules, no backend/library/settings/network/files; new test file only.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const uiDir = fileURLToPath(new URL('../ui', import.meta.url));
const input = { value: '' };
const view = { innerHTML: '', querySelectorAll: () => [], querySelector: () => null };
const toasts = { append() {}, children: [] };
const requests = [];
let preview;
let failure = null;
const candidate = (id, format = 'gguf') => ({
  id, rel: id.split('/').pop(), file_count: 2, size_gb: 0.001, format,
});
const withFiles = (id, entries, format = 'gguf') => ({
  ...candidate(id, format),
  files: entries.map(([name, kind = 'model']) => ({ name, kind, size_gb: 0.001, bindable: false })),
});

globalThis.window = {
  addEventListener() {},
  matchMedia: () => ({ matches: true }),
  __TAURI__: {
    event: { listen: async () => () => {} },
    core: { invoke: async (command, { req } = {}) => {
      if (command === 'catalog_starters') return { tier: 16, picks: [] };
      if (command === 'hub_call') return { status: 200, body: { data: [] } };
      if (command === 'library_list') return [];
      assert.equal(command, 'library_import_folder');
      requests.push(req);
      if (failure) { const f = failure; failure = null; throw f; }
      return { ...preview, path: req.path, added: req.confirm };
    } },
  },
};
const elements = { '#imp-path': input, '[data-view=models]': view, '#toasts': toasts };
globalThis.document = {
  addEventListener() {},
  querySelector: (sel) => elements[sel] ?? null,
  querySelectorAll: () => [],
  createElement: () => ({ remove() {} }),
  documentElement: { dataset: {} },
};
globalThis.location = { hash: '#/models/find' };

const { render, actions } = await import('../ui/js/screens/models.js');
const { setCatalogs, setLanguage, t, escHtml } = await import('../ui/js/i18n.js');
const languages = ['en', 'zh-CN'];
setCatalogs(Object.fromEntries(languages.map((lang) => [
  lang, JSON.parse(readFileSync(path.join(uiDir, 'i18n', lang + '.json'), 'utf8')),
])));

const scanPayload = async (lang, payload) => {
  requests.length = 0;
  failure = null;
  setLanguage(lang);
  preview = payload;
  input.value = 'F:/synthetic-fixture';
  view.innerHTML = '';
  render();
  await actions['imp-scan']();
  assert.deepEqual(requests, [{ path: input.value, confirm: false, only: [], replace: false }]);
};
const hintLine = () => view.innerHTML.match(/<p class="t-meta" id="import-single-group-not-listed-hint" role="status">.*?<\/p>/)?.[0];
const missingHintLine = () => view.innerHTML.match(/<p class="t-meta" id="import-missing-shards-hint" role="status">.*?<\/p>/)?.[0];
const insideLine = () => view.innerHTML.match(/<p class="t-meta" id="import-inside-library-hint" role="status">.*?<\/p>/)?.[0];
const candidateRows = () => (view.innerHTML.match(/class="imp-cand"/g) || []).length;

test('only second or first shard shows the opposite part number bilingually, without false disk-missing claim', async () => {
  for (const lang of languages) {
    const secondOnly = withFiles('local/Model', [['Model-00002-of-00002.gguf']]);
    secondOnly.file_count = 1; // the real scan counts only the one listed second shard
    secondOnly.not_listed_shard_parts = { total: 2, not_listed_parts: [1] };
    await scanPayload(lang, {
      candidates: [secondOnly], folder_hint: null, source_inside_library: true,
      local_model_top_level: { status: 'unconfirmed', file_count: 1 },
      local_registration: { status: 'unknown', verification: 'not_performed', reason: 'direct_filename_set_incomplete_or_ambiguous' },
    });
    const line = hintLine();
    assert.ok(line, `${lang}: second-only hint renders`);
    assert.ok(line.includes(escHtml(t('models.import_single_group_not_listed', { parts: ['1'], total: 2 }))));
    assert.match(line, lang === 'en' ? /only not listed in this scan|Not listed in this scan/i : /本次扫描未列出/);
    assert.match(line, lang === 'en' ? /does not prove the files are missing on disk/i : /不表示磁盘上缺少文件/);
    assert.ok(!line.includes('Model-00002-of-00002.gguf'), 'hint must not expose file names');
    assert.ok(!line.includes('F:/'), 'hint must not expose paths');
    assert.equal(candidateRows(), 1, 'existing candidate row stays one; no fabricated candidate');
    assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/, 'existing Add action remains enabled');
    assert.ok(insideLine()?.includes(escHtml(t('msg.lib_import_inside'))), 'existing inside hint remains');

    const firstOnly = withFiles('local/Model', [['Model-00001-of-00002.gguf']]);
    firstOnly.not_listed_shard_parts = { total: 2, not_listed_parts: [2] };
    await scanPayload(lang, { candidates: [firstOnly], folder_hint: null, source_inside_library: true });
    const firstLine = hintLine();
    assert.ok(firstLine?.includes(escHtml(t('models.import_single_group_not_listed', { parts: ['2'], total: 2 }))), `${lang}: first-only says part 2`);
    assert.equal(candidateRows(), 1);
  }
});

test('multiple bounded not-listed parts are sorted and formatted bilingually', async () => {
  for (const lang of languages) {
    const c = withFiles('local/Model', [['Model-00001-of-00005.gguf']]);
    c.not_listed_shard_parts = { total: 5, not_listed_parts: [4, 2], base: 'SecretBase', path: 'C:/secret/Model.gguf' };
    await scanPayload(lang, { candidates: [c], folder_hint: null, source_inside_library: true });
    const line = hintLine();
    const expected = escHtml(t('models.import_single_group_not_listed', { parts: ['2', '4'], total: 5 }));
    assert.ok(line?.includes(expected), `${lang}: parts [2,4] are formatted/sorted`);
    assert.ok(!line.includes('SecretBase') && !line.includes('C:/secret') && !line.includes('Model.gguf'), 'extra backend fields are ignored, never rendered');
    assert.equal(candidateRows(), 1);
  }
});

test('no candidates never renders the hint or fabricates an importable row', async () => {
  for (const lang of languages) {
    // Defensive UI-only simulation: a real empty directory returns the coded lib_no_weights
    // error before any preview payload (crates/plinth-desktop/src/real/library.rs:2206-2218).
    await scanPayload(lang, {
      candidates: [], folder_hint: null, source_inside_library: true,
      // A stray response-level field cannot create a candidate or a hint.
      not_listed_shard_parts: { total: 2, not_listed_parts: [1] },
    });
    assert.equal(hintLine(), undefined);
    assert.equal(candidateRows(), 0, 'no candidate rows fabricated');
    assert.ok(!view.innerHTML.includes('data-action="imp-add"'), 'no import action for an empty candidate list');
    assert.ok(!view.innerHTML.includes('import-single-group-not-listed-hint'));
  }
});

test('legacy absent, malformed, multi-candidate and companion-only payloads fall back without hint', async () => {
  for (const lang of languages) {
    const base = withFiles('local/Model', [['Model-00001-of-00002.gguf']]);
    await scanPayload(lang, { candidates: [base], folder_hint: null, source_inside_library: true });
    assert.equal(hintLine(), undefined, 'legacy payload without the field stays unchanged');
    assert.ok(candidateRows() === 1 && /data-action="imp-add"(?! aria-disabled="true")/.test(view.innerHTML));

    const malformed = [
      null, '1', 2, [], {}, { total: 2 }, { total: 1, not_listed_parts: [2] },
      { total: 65, not_listed_parts: [2] }, { total: 2.5, not_listed_parts: [2] },
      { total: '2', not_listed_parts: ['2'] }, { total: 2, not_listed_parts: [] },
      { total: 2, not_listed_parts: '1' }, { total: 2, not_listed_parts: [0] },
      { total: 2, not_listed_parts: [3] }, { total: 2, not_listed_parts: [1, 1] },
      { total: 3, not_listed_parts: [1, 2, 3, 4, 5] },
    ];
    for (const field of malformed) {
      const c = withFiles('local/Model', [['Model-00001-of-00002.gguf']]);
      c.not_listed_shard_parts = field;
      await scanPayload(lang, { candidates: [c], folder_hint: null, source_inside_library: true });
      assert.equal(hintLine(), undefined, `${lang}: malformed ${JSON.stringify(field)} must not show a hint`);
      assert.equal(candidateRows(), 1);
      assert.ok(!view.innerHTML.includes('SecretBase') && !view.innerHTML.includes('C:/secret'));
    }

    const multiA = withFiles('local/A', [['Model-00001-of-00002.gguf']]);
    multiA.not_listed_shard_parts = { total: 2, not_listed_parts: [2] };
    const multiB = withFiles('local/B', [['Other-00001-of-00002.gguf']]);
    multiB.not_listed_shard_parts = { total: 2, not_listed_parts: [2] };
    await scanPayload(lang, { candidates: [multiA, multiB], folder_hint: null, source_inside_library: true });
    assert.equal(hintLine(), undefined, 'multiple candidates do not share a single global hint');
    assert.equal(candidateRows(), 2, 'existing candidate rows remain');

    const companion = { ...withFiles('local/Only', [['M.gguf']]), companion_only: true, not_listed_shard_parts: { total: 2, not_listed_parts: [2] } };
    await scanPayload(lang, { candidates: [companion], folder_hint: null, source_inside_library: true });
    assert.equal(hintLine(), undefined, 'companion-only candidate never shows model missing-part hint');
  }
});

test('existing mixed_weights warning and actions remain when the new field is absent or present separately', async () => {
  for (const lang of languages) {
    const mixed = withFiles('local/MixedFlat', [
      ['private/secret/Model-00001-of-00003.gguf'],
      ['private/secret/Model-00003-of-00003.gguf'],
      ['Other-Q4_K_M.gguf'],
    ]);
    await scanPayload(lang, { candidates: [mixed], folder_hint: 'mixed_weights', source_inside_library: true });
    assert.ok(missingHintLine(), 'existing #574 missing-shard hint still renders');
    assert.equal(hintLine(), undefined, 'new single-group hint stays absent for mixed payload');
    assert.match(missingHintLine(), lang === 'en' ? /does not prove the files are missing on disk/i : /不表示磁盘上一定缺少文件/);
    assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/);

    // The new single-group hint coexists with old inside/top-level/registration hints and leaves Add intact.
    const single = withFiles('local/Model', [['Model-00002-of-00002.gguf']]);
    single.not_listed_shard_parts = { total: 2, not_listed_parts: [1] };
    await scanPayload(lang, {
      candidates: [single], folder_hint: null, source_inside_library: true,
      local_model_top_level: { status: 'unconfirmed', file_count: 1 },
      local_registration: { status: 'no_clue', verification: 'not_performed', reason: 'no_registration_clue_direct_filename_set_only' },
    });
    assert.ok(hintLine(), 'new hint renders');
    assert.ok(insideLine()?.includes(escHtml(t('msg.lib_import_inside'))));
    assert.ok(view.innerHTML.includes(escHtml(t('models.import_local_model_top_level', { files: 1 }))));
    assert.ok(view.innerHTML.includes(escHtml(t('models.import_local_registration_no_clue'))));
    assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/);
    requests.length = 0;
    await actions['imp-add']();
    assert.deepEqual(requests.at(-1), { path: input.value, confirm: true, only: ['local/Model'], replace: false });
  }
});

test('preview hint is hidden on added receipt, error, and conflict while old actions stay', async () => {
  for (const lang of languages) {
    const c = withFiles('local/Model', [['Model-00001-of-00002.gguf']]);
    c.not_listed_shard_parts = { total: 2, not_listed_parts: [2] };
    await scanPayload(lang, { candidates: [c], folder_hint: null, source_inside_library: true });
    assert.ok(hintLine(), 'preview shows hint');
    // Simulate a receipt that still carries the preview field: UI must not show it on success.
    await actions['imp-add']();
    assert.ok(view.innerHTML.includes(escHtml(t('models.added_to_the_model_library'))));
    assert.ok(view.innerHTML.includes('data-action="imp-use"'));
    assert.equal(hintLine(), undefined, 'success receipt does not show preview hint');

    // Error: preview has a valid field but scan fails.
    requests.length = 0;
    failure = JSON.stringify({ code: 'lib_import_inside', params: {} });
    setLanguage(lang);
    preview = { candidates: [c], folder_hint: null, source_inside_library: true };
    input.value = 'F:/library/models/local/Model';
    view.innerHTML = '';
    render();
    await actions['imp-scan']();
    assert.match(view.innerHTML, /class="err-block" role="alert"/);
    assert.equal(hintLine(), undefined, 'error hides preview hint');

    // Conflict: preview has field plus conflict; conflict UI/actions remain, hint hidden.
    await scanPayload(lang, {
      candidates: [c], folder_hint: null, source_inside_library: true,
      conflict: { what: 'Conflict title', why: 'Conflict detail' },
    });
    assert.equal(hintLine(), undefined, 'conflict hides preview hint');
    assert.match(view.innerHTML, /data-action="imp-replace"/);
    assert.ok(view.innerHTML.includes('Conflict title'));
  }
});
