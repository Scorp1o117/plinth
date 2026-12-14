// The Models screen consumes the bounded scan's guidance without changing what can be selected or imported.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const input = { value: '' };
const view = { innerHTML: '', querySelectorAll: () => [], querySelector: () => null };
const toasts = { append() {}, children: [] };
const requests = [];
let preview;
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
const { setCatalogs, setLanguage, t } = await import('../ui/js/i18n.js');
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

test('a mixed directory offers bilingual advice before the selection, not an error or a blocked import', async () => {
  for (const lang of languages) {
    await scan(lang, 'mixed_weights', candidate('local/mixed'));
    assert.ok(hintLine()?.includes(t('models.import_mixed_weights')));
    assert.ok(view.innerHTML.indexOf('id="import-folder-hint"') < view.innerHTML.indexOf('class="items imp-cands"'));
    assert.ok(view.innerHTML.includes(t('models.import_entries', { n: 1 })));
    assert.ok(!view.innerHTML.includes(t('models.one_model_in_this_folder')), 'do not call an ambiguous preview one model');
    assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/);
    await actions['imp-add']();
    assert.deepEqual(requests.at(-1), { path: input.value, confirm: true, only: ['local/mixed'], replace: false });
    assert.equal(hintLine(), undefined, 'the receipt is not a second warning');
  }
});

test('multiple model folders can still be imported together or selected individually', async () => {
  await scan('en', 'multiple_folders', candidate('local/first'), candidate('local/second'));
  assert.ok(hintLine()?.includes(t('models.import_multiple_folders')));
  assert.equal(view.innerHTML.match(/data-imp="[^"]+" checked/g)?.length, 2, 'both start ticked');
  onChange({ target: { dataset: { imp: 'local/second' }, checked: false } });
  await actions['imp-add']();
  assert.deepEqual(requests.at(-1).only, ['local/first']);
});

test('ordinary scans and older backends render no additional guidance', async () => {
  for (const lang of languages) {
    for (const [folder_hint, format] of [[null, 'gguf'], [undefined, 'strata']]) {
      await scan(lang, folder_hint, candidate('local/model', format));
      assert.equal(hintLine(), undefined);
      assert.ok(view.innerHTML.includes(t('models.one_model_in_this_folder')));
      assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/);
    }
  }
});
