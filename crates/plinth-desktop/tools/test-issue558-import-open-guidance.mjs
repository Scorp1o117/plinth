// task_9f1eef153b8a — targeted synthetic Node tests for the import-open guidance values.
// No product tree writes, no real library/settings/backend, no network; loads the local UI modules and
// two selected i18n catalogs (candidate file defaults to ../ui/i18n; local red/green runs override via env).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import path from 'node:path';

const uiDir = process.env.PLINTH_TEST_UI_DIR
  ? path.resolve(process.env.PLINTH_TEST_UI_DIR)
  : fileURLToPath(new URL('../ui', import.meta.url));
const catalogDir = process.env.PLINTH_TEST_CATALOG_DIR
  ? path.resolve(process.env.PLINTH_TEST_CATALOG_DIR)
  : path.join(uiDir, 'i18n');
const languages = ['en', 'zh-CN'];
const catalogs = Object.fromEntries(languages.map((lang) => [
  lang, JSON.parse(readFileSync(path.join(catalogDir, lang + '.json'), 'utf8')),
]));

// Shared DOM/TAURI stubs for the real assets.js/models.js modules.
const input = {
  value: '',
  focused: 0,
  focus() { this.focused += 1; },
  closest() { return { scrollIntoView() {} }; },
};
const viewModels = { innerHTML: '', querySelectorAll: () => [], querySelector: () => null };
const viewAssets = { innerHTML: '', querySelectorAll: () => [], querySelector: () => null };
const toasts = { append() {}, children: [] };
const requests = [];
let preview;
let failure = null;
let focusedPath = 0;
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
      if (command === 'library_import_folder') {
        requests.push(req);
        if (failure) { const f = failure; failure = null; throw f; }
        return { ...preview, path: req.path, added: req.confirm };
      }
      return {};
    } },
  },
};
const elements = {
  '#imp-path': input,
  '[data-view=models]': viewModels,
  '[data-view=assets]': viewAssets,
  '#toasts': toasts,
};
globalThis.document = {
  addEventListener() {},
  querySelector: (sel) => {
    if (sel === '#imp-path' || sel.endsWith(' #imp-path')) { focusedPath += 1; if (typeof input.focus === 'function') input.focus(); return input; }
    return elements[sel] ?? null;
  },
  querySelectorAll: () => [],
  createElement: () => ({ remove() {} }),
  documentElement: { dataset: {} },
};
globalThis.location = { hash: '#/models/downloaded' };

const { setCatalogs, setLanguage, t, escHtml } = await import(pathToFileURL(path.join(uiDir, 'js/i18n.js')).href);
const { S } = await import(pathToFileURL(path.join(uiDir, 'js/store.js')).href);
const models = await import(pathToFileURL(path.join(uiDir, 'js/screens/models.js')).href);
const assets = await import(pathToFileURL(path.join(uiDir, 'js/screens/assets.js')).href);
setCatalogs(catalogs);

function assertOldGuidancePhrases(text, lang) {
  if (lang === 'en') {
    for (const re of [/outside the library/i, /one independent model/i, /shards/i, /companion files/i,
      /not guaranteed to be discovered/i, /refreshing does not register/i, /manifest/i, /delete or move/i]) {
      assert.match(text, re, `old guidance phrase preserved: ${re}`);
    }
  } else {
    for (const re of [/模型库外的原始模型文件夹/, /一个独立模型/, /完整分片/, /配套文件/,
      /不保证能被发现/, /刷新不等于登记/, /manifest/i, /删除或移动/]) {
      assert.match(text, re, `old guidance phrase preserved: ${re}`);
    }
  }
}

function assertNewGuidanceSemantics(text, lang) {
  if (lang === 'en') {
    assert.match(text, /Previewing a selected folder is read-only/i);
    assert.match(text, /folder inside the library can be selected only for that preview/i);
    assert.match(text, /does not register, move, or change files/i);
    assert.match(text, /cannot be imported or added from this screen/i);
    assert.match(text, /To actually import, choose the original model folder outside the library/i);
    assert.match(text, /import adds it to the library/i);
    // Read-only is about preview, never the actual external import.
    for (const sentence of text.split(/(?<=[.!?])\s+/)) {
      assert.ok(!(/\bimport/i.test(sentence) && /read-only/i.test(sentence)),
        `read-only must not describe actual import: ${sentence}`);
    }
  } else {
    assert.match(text, /预览是只读的/);
    assert.match(text, /模型库内的文件夹也可以选择[^。]*仅用于该预览/);
    assert.match(text, /预览不会登记、移动或改动文件/);
    assert.match(text, /也不能在此导入或收录/);
    assert.match(text, /实际导入仍需选择模型库外的原始模型文件夹/);
    assert.match(text, /导入会把模型加入模型库/);
    for (const sentence of text.split('。').filter(Boolean)) {
      assert.ok(!(sentence.includes('导入') && sentence.includes('只读')),
        `read-only must not describe actual import: ${sentence}`);
    }
  }
  assert.doesNotMatch(text, /直接收录|directly (add|include|import)/i, 'must not imply in-library files are directly included');
}

const guidanceLine = () => viewModels.innerHTML.match(/<p class="t-meta" id="import-folder-guidance">.*?<\/p>/)?.[0];
const insideLine = () => viewModels.innerHTML.match(/<p class="t-meta" id="import-inside-library-hint" role="status">.*?<\/p>/)?.[0];
const errorBlock = () => viewModels.innerHTML.match(/<div class="err-block"[^>]*role="alert"[^>]*>.*?<\/div>/)?.[0];
const hasImportOpen = (html) => (html.match(/data-action="import-open"/g) || []).length;

const scanPayload = async (lang, payload) => {
  requests.length = 0;
  failure = null;
  setLanguage(lang);
  preview = payload;
  input.value = payload.source_inside_library ? 'F:/library/models/local/Model' : 'F:/outside/Model';
  viewModels.innerHTML = '';
  models.render();
  await models.actions['imp-scan']();
  assert.deepEqual(requests, [{ path: input.value, confirm: false, only: [], replace: false }]);
};

test('catalog values keep old phrases and add the in-library read-only preview / external import distinction bilingually', () => {
  for (const lang of languages) {
    setLanguage(lang);
    const value = t('models.import_folder_guidance');
    assertOldGuidancePhrases(value, lang);
    assertNewGuidanceSemantics(value, lang);
    // The existing inside-library guidance remains untouched and still points actual import outside.
    const inside = t('msg.lib_import_inside');
    assertOldGuidancePhrases(inside, lang);
    assert.match(inside, lang === 'en' ? /inside Plinth's model library/i : /位于 Plinth 模型库内/);
  }
});

test('empty library and existing-model library share import-open and its guidance', async () => {
  setCatalogs(catalogs);
  for (const lang of languages) {
    setLanguage(lang);
    // Empty real model library: header + empty box + empty detail each expose the existing import-open entry.
    S.library = [];
    S.libraryIndexing = false;
    S.settings = { library_root: 'F:/library', library_files: {} };
    S.instance = { state: 'stopped' };
    assets.render();
    assert.equal(hasImportOpen(viewAssets.innerHTML), 3, `${lang}: empty library has header/empty/detail import-open entries`);
    assert.ok(viewAssets.innerHTML.includes(escHtml(t('common.i_already_have_model_files'))));
    assert.ok(viewAssets.innerHTML.includes(escHtml(t('assets.the_library_is_empty'))));

    // Existing model: header keeps the same import-open entry; selected-row detail does not need a duplicate.
    S.library = [{
      id: 'local/Existing@imported', repo: 'local/Existing', name: 'Existing',
      path: 'F:/library/models/local/Existing/imported', source: 'import',
      files: [{ id: 'local/Existing/imported/Model-Q4_K_M.gguf', name: 'Model-Q4_K_M.gguf', size_gb: 1, size_bytes: 1, kind: 'model' }],
      size_gb: 1, added_ms: 0, engine: 'llama_cpp',
    }];
    assets.render();
    assert.equal(hasImportOpen(viewAssets.innerHTML), 1, `${lang}: populated library keeps header import-open`);
    assert.ok(viewAssets.innerHTML.includes(escHtml(t('common.i_already_have_model_files'))));
    assert.match(viewAssets.innerHTML, /<div class="page-head">[\s\S]*?data-action="import-open"/);

    // The existing action routes to models/find and focuses #imp-path; no new entry/action is added.
    input.focused = 0;
    globalThis.location.hash = '#/models/downloaded';
    assets.actions['import-open']();
    assert.equal(globalThis.location.hash, '#/models/find');
    await new Promise((resolve) => setTimeout(resolve, 20));
    assert.ok(input.focused >= 1, `${lang}: import-open focuses the existing path field`);
    // The destination form displays the same updated guidance for all reused entry points.
    models.render();
    const fromEntry = guidanceLine();
    assert.ok(fromEntry?.includes(escHtml(t('models.import_folder_guidance'))));
    assertNewGuidanceSemantics(fromEntry.replace(/<[^>]+>/g, ''), lang);
  }
});

test('rendered guidance appears before choosing, on outside preview and after external import', async () => {
  for (const lang of languages) {
    setLanguage(lang);
    preview = undefined;
    input.value = '';
    viewModels.innerHTML = '';
    models.render();
    const before = guidanceLine();
    assert.ok(before?.includes(escHtml(t('models.import_folder_guidance'))));
    assertNewGuidanceSemantics(before.replace(/<[^>]+>/g, ''), lang);

    await scanPayload(lang, {
      candidates: [withFiles('local/Outside', [['Model-Q4_K_M.gguf']])],
      folder_hint: null,
      source_inside_library: false,
    });
    const outside = guidanceLine();
    assert.ok(outside?.includes(escHtml(t('models.import_folder_guidance'))), 'guidance stays on outside preview');
    assert.equal(insideLine(), undefined, 'outside preview has no inside-library hint');
    assertNewGuidanceSemantics(outside.replace(/<[^>]+>/g, ''), lang);

    // External actual import stays the existing confirm action (not a read-only outcome).
    await models.actions['imp-add']();
    assert.equal(requests.at(-1).confirm, true, 'external import still sends the existing confirm request');
    assert.equal(requests.at(-1).path, input.value);
    const after = guidanceLine();
    assert.ok(after?.includes(escHtml(t('models.import_folder_guidance'))), 'guidance persists after confirm receipt');
    assertNewGuidanceSemantics(after.replace(/<[^>]+>/g, ''), lang);
  }
});

test('inside-library preview shows read-only guidance, existing inside hint and registration-unverified detail without new actions', async () => {
  for (const lang of languages) {
    await scanPayload(lang, {
      candidates: [withFiles('local/Model', [['Model-00001-of-00002.gguf'], ['Model-00002-of-00002.gguf']])],
      folder_hint: null,
      source_inside_library: true,
      local_model_top_level: { status: 'unconfirmed', file_count: 2, standard_split_parts: 2 },
      local_registration: {
        status: 'unknown',
        verification: 'not_performed',
        reason: 'direct_files_beside_registration_metadata',
      },
    });
    const guidance = guidanceLine();
    assert.ok(guidance?.includes(escHtml(t('models.import_folder_guidance'))), 'new guidance stays on inside preview');
    assertNewGuidanceSemantics(guidance.replace(/<[^>]+>/g, ''), lang);
    assert.ok(insideLine()?.includes(escHtml(t('msg.lib_import_inside'))), 'existing inside hint remains');
    assert.ok(viewModels.innerHTML.includes(escHtml(t('models.import_local_model_top_level', { files: 2 }))), 'existing count hint remains');
    assert.ok(viewModels.innerHTML.includes(escHtml(t('models.import_local_model_top_level_standard_split', { parts: 2 }))), 'existing standard split hint remains');
    assert.ok(viewModels.innerHTML.includes(escHtml(t('models.import_local_registration_unknown'))), 'existing registration-unverified detail remains');
    assert.match(viewModels.innerHTML, /data-action="imp-add"/, 'existing action unchanged');
    assert.ok(!viewModels.innerHTML.includes('data-action="imp-local-preview"'), 'no new preview action added');
    assert.ok(!viewModels.innerHTML.includes('data-action="imp-discover"'), 'no new discovery action added');
  }
});

test('inside-library scan and confirm failures preserve the new guidance and existing failure handling', async () => {
  for (const lang of languages) {
    // Scan failure on an inside-library path.
    requests.length = 0;
    failure = JSON.stringify({ code: 'lib_import_inside', params: {} });
    setLanguage(lang);
    input.value = 'F:/library/models/local/Model';
    viewModels.innerHTML = '';
    models.render();
    await models.actions['imp-scan']();
    assert.equal(requests.length, 1, 'failed scan made one existing preview request');
    assert.ok(errorBlock(), 'existing alert error block renders');
    assert.ok(viewModels.innerHTML.includes(escHtml(t('msg.lib_import_inside'))), 'existing inside failure wording renders');
    const failGuidance = guidanceLine();
    assert.ok(failGuidance?.includes(escHtml(t('models.import_folder_guidance'))), 'guidance remains on scan failure');
    assertNewGuidanceSemantics(failGuidance.replace(/<[^>]+>/g, ''), lang);

    // Confirm failure after an inside preview: both new guidance and existing error stay.
    await scanPayload(lang, {
      candidates: [withFiles('local/Model', [['Model-00001-of-00002.gguf'], ['Model-00002-of-00002.gguf']])],
      folder_hint: null,
      source_inside_library: true,
    });
    failure = JSON.stringify({ code: 'lib_import_inside', params: {} });
    await models.actions['imp-add']();
    assert.equal(requests.at(-1).confirm, true, 'confirm sends the existing request and backend refuses it');
    assert.ok(errorBlock(), 'confirm failure alert renders');
    assert.ok(viewModels.innerHTML.includes(escHtml(t('msg.lib_import_inside'))), 'inside failure wording remains');
    const confirmGuidance = guidanceLine();
    assert.ok(confirmGuidance?.includes(escHtml(t('models.import_folder_guidance'))), 'guidance remains on confirm failure');
    assertNewGuidanceSemantics(confirmGuidance.replace(/<[^>]+>/g, ''), lang);
  }
});

test('all reused import-open entries route to the same guidance and labels do not claim read-only or direct inclusion', () => {
  const assetsSrc = readFileSync(path.join(uiDir, 'js/screens/assets.js'), 'utf8');
  const workspaceSrc = readFileSync(path.join(uiDir, 'js/screens/workspace.js'), 'utf8');
  const modelsSrc = readFileSync(path.join(uiDir, 'js/screens/models.js'), 'utf8');
  assert.equal((assetsSrc.match(/data-action="import-open"/g) || []).length, 3);
  assert.equal((workspaceSrc.match(/data-action="import-open"/g) || []).length, 1);
  assert.match(assetsSrc, /['"]import-open['"]\(\)\s*\{\s*go\('models\/find'\)/);
  assert.equal((modelsSrc.match(/id="import-folder-guidance"/g) || []).length, 1);
  assert.equal((modelsSrc.match(/t\('models\.import_folder_guidance'\)/g) || []).length, 1);
  // Reused button labels stay action labels; none claims read-only or direct inclusion.
  for (const lang of languages) {
    setLanguage(lang);
    for (const key of ['common.i_already_have_model_files', 'studio.import_local']) {
      const label = t(key);
      assert.doesNotMatch(label, /read.only|只读|登记|register|收录|自动发现/i, `${lang} ${key} is not a read-only discovery claim`);
    }
  }
});
