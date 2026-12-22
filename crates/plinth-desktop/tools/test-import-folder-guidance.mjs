// The Models screen consumes the bounded scan's guidance without changing what can be selected or imported.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const input = { value: '' };
const view = { innerHTML: '', querySelectorAll: () => [], querySelector: () => null };
const toasts = { append() {}, children: [] };
const requests = [];
let preview;
let failure = null;
const candidate = (id, format = 'gguf') => ({
  id, rel: id.split('/').pop(), file_count: 2, size_gb: 0.001, format,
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

const { render, actions, onChange } = await import('../ui/js/screens/models.js');
const { setCatalogs, setLanguage, t, escHtml } = await import('../ui/js/i18n.js');
const languages = ['en', 'zh-CN'];
setCatalogs(Object.fromEntries(languages.map((lang) => [
  lang, JSON.parse(readFileSync(new URL('../ui/i18n/' + lang + '.json', import.meta.url), 'utf8')),
])));
const scan = async (lang, folder_hint, ...candidates) => {
  requests.length = 0;
  setLanguage(lang);
  preview = { candidates, folder_hint };
  input.value = 'C:\\synthetic-fixture';
  render();
  await actions['imp-scan']();
  assert.deepEqual(requests, [{ path: input.value, confirm: false, only: [], replace: false }]);
};
const hintLine = () => view.innerHTML.match(/<p class="t-meta" id="import-folder-hint" role="status">.*?<\/p>/)?.[0];
const guidanceLine = () => view.innerHTML.match(/<p class="t-meta" id="import-folder-guidance">.*?<\/p>/)?.[0];
const requireGuidance = (text, lang) => {
  if (lang === 'en') {
    assert.match(text, /outside the library/i);
    assert.match(text, /one independent model/i);
    assert.match(text, /shards/i);
    assert.match(text, /companion files/i);
    assert.match(text, /not guaranteed to be discovered/i);
    assert.match(text, /refreshing does not register/i);
    assert.match(text, /manifest/i);
    assert.match(text, /delete or move/i);
  } else {
    assert.match(text, /模型库外的原始模型文件夹/);
    assert.match(text, /一个独立模型/);
    assert.match(text, /完整分片/);
    assert.match(text, /配套文件/);
    assert.match(text, /不保证能被发现/);
    assert.match(text, /刷新不等于登记/);
    assert.match(text, /manifest/i);
    assert.match(text, /删除或移动/);
  }
};

test('fixed bilingual no-write guidance appears before choosing a folder and stays through preview and confirm', async () => {
  for (const lang of languages) {
    setLanguage(lang);
    preview = { candidates: [candidate('local/model')], folder_hint: null };
    input.value = '';
    render();
    const before = guidanceLine();
    assert.ok(before?.includes(t('models.import_folder_guidance')));
    requireGuidance(before, lang);
    assert.ok(view.innerHTML.indexOf('id="import-folder-guidance"') < view.innerHTML.indexOf('class="input-row"'), 'guidance is shown before choosing or scanning');
    await scan(lang, null, candidate('local/model'));
    requireGuidance(guidanceLine(), lang);
    await actions['imp-add']();
    requireGuidance(guidanceLine(), lang);
    assert.equal(requests.length, 2, 'preview then confirm only');
  }
});

test('lib_import_inside shows the bilingual no-write guidance on preview and confirm failures', async () => {
  for (const lang of languages) {
    requests.length = 0;
    setLanguage(lang);
    input.value = 'C:\\synthetic-fixture';
    failure = JSON.stringify({ code: 'lib_import_inside', params: {} });
    render();
    await actions['imp-scan']();
    assert.equal(requests.length, 1);
    assert.match(view.innerHTML, /class="err-block" role="alert"/);
    assert.ok(view.innerHTML.includes(escHtml(t('msg.lib_import_inside'))));
    requireGuidance(t('msg.lib_import_inside'), lang);
    assert.ok(view.innerHTML.includes(t('models.choose_again')));

    await scan(lang, null, candidate('local/model'));
    failure = JSON.stringify({ code: 'lib_import_inside', params: {} });
    await actions['imp-add']();
    assert.equal(requests.at(-1).confirm, true);
    assert.ok(view.innerHTML.includes(escHtml(t('msg.lib_import_inside'))));
    requireGuidance(t('msg.lib_import_inside'), lang);
  }
});

test('a mixed directory offers bilingual advice before the selection, not an error or a blocked import', async () => {
  for (const lang of languages) {
    await scan(lang, 'mixed_weights', candidate('local/mixed'));
    assert.ok(hintLine()?.includes(t('models.import_mixed_weights')));
    const mixed = t('models.import_mixed_weights');
    if (lang === 'en') {
      assert.match(mixed, /more than one independent model/i);
      assert.match(mixed, /one independent model in each folder/i);
      assert.match(mixed, /shards and companion files together/i);
      assert.match(mixed, /continue with this preview/i);
    } else {
      assert.match(mixed, /多个独立模型/);
      assert.match(mixed, /一个独立模型/);
      assert.match(mixed, /完整分片和配套文件放在一起/);
      assert.match(mixed, /按当前预览继续导入/);
    }
    assert.ok(view.innerHTML.indexOf('id="import-folder-hint"') < view.innerHTML.indexOf('class="items imp-cands"'));
    assert.ok(view.innerHTML.includes(t('models.import_entries', { n: 1 })));
    assert.ok(!view.innerHTML.includes(t('models.one_model_in_this_folder')), 'do not call an ambiguous preview one model');
    assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/);
    await actions['imp-add']();
    assert.deepEqual(requests.at(-1), { path: input.value, confirm: true, only: ['local/mixed'], replace: false });
    assert.equal(hintLine(), undefined, 'the receipt is not a second warning');
  }
});

test('nested model entries use the checklist and submit only the selected parent entry', async () => {
  for (const lang of languages) {
    const parent = candidate('local/Qwen Q4');
    const child = { ...candidate('local/NVFP4', 'basalt'), rel: 'Qwen Q4/NVFP4' };
    await scan(lang, 'multiple_folders', parent, child);
    const line = hintLine();
    assert.ok(line?.includes(t('models.import_multiple_folders')));
    assert.match(line, lang === 'en' ? /only its entry checked in this preview/ : /只勾选对应的导入项/);
    assert.doesNotMatch(line, /choose.*subfolder|直接选择/);
    assert.equal(view.innerHTML.match(/data-imp="[^"]+" checked/g)?.length, 2, 'both start ticked');
    onChange({ target: { dataset: { imp: child.id }, checked: false } });
    await actions['imp-add']();
    assert.deepEqual(requests.at(-1), { path: input.value, confirm: true, only: [parent.id], replace: false });
  }
});

test('ordinary scans and older backends render no guessed hint even for shards and companions', async () => {
  const companionHeavy = {
    ...candidate('local/model'),
    file_count: 7,
    files: [
      { name: 'Model-00001-of-00002.gguf', kind: 'model' },
      { name: 'Model-00002-of-00002.gguf', kind: 'model' },
      { name: 'Model-MTP-Q8_0.gguf', kind: 'draft' },
      { name: 'mmproj-F16.gguf', kind: 'mmproj' },
      { name: 'Qwen4-35B-A3B-PLE-Q4.gguf', kind: 'ple' },
      { name: 'tokenizer.json', kind: 'other' },
      { name: 'config.json', kind: 'other' },
    ],
  };
  for (const lang of languages) {
    for (const [folder_hint, format] of [[null, 'gguf'], [undefined, 'strata']]) {
      await scan(lang, folder_hint, candidate('local/model', format));
      assert.equal(hintLine(), undefined);
      assert.ok(view.innerHTML.includes(t('models.one_model_in_this_folder')));
      assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/);
      requireGuidance(guidanceLine(), lang);
    }
    await scan(lang, null, companionHeavy);
    assert.equal(hintLine(), undefined, 'no hint is guessed from file count, shards or companions');
    assert.ok(!view.innerHTML.includes(t('models.import_mixed_weights')));
    assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/);
    requireGuidance(guidanceLine(), lang);
  }
});
