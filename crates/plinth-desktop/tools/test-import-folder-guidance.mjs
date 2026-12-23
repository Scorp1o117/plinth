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
const missingHintLine = () => view.innerHTML.match(/<p class="t-meta" id="import-missing-shards-hint" role="status">.*?<\/p>/)?.[0];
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

test('mixed_weights without file metadata keeps the fixed generic bilingual advice and stays non-blocking', async () => {
  for (const lang of languages) {
    await scan(lang, 'mixed_weights', candidate('local/mixed'));
    const line = hintLine();
    assert.ok(line?.includes(t('models.import_mixed_weights')));
    assert.ok(!line.includes(t('models.import_mixed_weights_independent')));
    assert.ok(!line.includes(t('models.import_mixed_weights_shards')));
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

test('mixed_weights with plain GGUF names gives provisional bilingual advice without confirming', async () => {
  for (const lang of languages) {
    const candidateWithFiles = withFiles('local/mixed', [
      ['Alpha-Q4_K_M.gguf', 'model'],
      ['Beta-Q8_0.gguf', 'model'],
      // Real preview kind is 'model' for Main-role support files too; the hint must not rely on kind alone.
      ['tokenizer.json', 'model'],
      ['config.json', 'model'],
    ]);
    await scan(lang, 'mixed_weights', candidateWithFiles);
    const line = hintLine();
    assert.ok(line?.includes(t('models.import_mixed_weights_independent')));
    assert.ok(!line.includes(t('models.import_mixed_weights_shards')));
    assert.ok(!line.includes(t('models.import_mixed_weights')));
    const text = t('models.import_mixed_weights_independent');
    if (lang === 'en') {
      assert.match(text, /may contain multiple standalone GGUF files/i);
      assert.match(text, /non-standard names cannot be ruled out/i);
      assert.match(text, /preview alone/i);
      assert.match(text, /put each one in its own folder/i);
      assert.match(text, /shards and companion files together/i);
      assert.match(text, /parts of one model/i);
      assert.match(text, /continue with this preview/i);
    } else {
      assert.match(text, /可能包含多个独立 GGUF 文件/);
      assert.match(text, /仅凭预览无法排除/);
      assert.match(text, /命名不规范的分片模型/);
      assert.match(text, /一个独立模型单独放在一个文件夹/);
      assert.match(text, /完整分片和配套文件放在一起/);
      assert.match(text, /同一模型的分片/);
      assert.match(text, /按当前预览继续导入/);
    }
    assert.ok(view.innerHTML.indexOf('id="import-folder-hint"') < view.innerHTML.indexOf('class="items imp-cands"'));
    assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/);
    await actions['imp-add']();
    assert.deepEqual(requests.at(-1), { path: input.value, confirm: true, only: ['local/mixed'], replace: false });
    assert.equal(hintLine(), undefined);
  }
});

test('mixed_weights keeps provisional advice for part/shard words that are not shard signs', async () => {
  const candidateWithFiles = withFiles('local/mixed', [
    ['Department-Q8_0.gguf', 'model'],
    ['Partner-Q4_K_M.gguf', 'model'],
  ]);
  for (const lang of languages) {
    await scan(lang, 'mixed_weights', candidateWithFiles);
    assert.ok(hintLine()?.includes(t('models.import_mixed_weights_independent')));
    assert.ok(!hintLine().includes(t('models.import_mixed_weights_shards')));
  }
});

test('mixed_weights with shards or companions gives bilingual complete-shard advice without guessing', async () => {
  const cases = [
    ['mixed shard sets', withFiles('local/mixed', [
      ['a-00001-of-00002.gguf', 'model'],
      ['a-00002-of-00002.gguf', 'model'],
      ['b-00001-of-00002.gguf', 'model'],
    ])],
    ['non-standard part names', withFiles('local/mixed', [
      ['Model-part1.gguf', 'model'],
      ['Model-part2.gguf', 'model'],
    ])],
    ['uppercase OF shard names', withFiles('local/mixed', [
      ['a-00001-OF-00002.gguf', 'model'],
      ['a-00002-OF-00002.gguf', 'model'],
      ['b-00001-OF-00002.gguf', 'model'],
    ])],
    ['non-five-digit shard names', withFiles('local/mixed', [
      ['a-0001-of-0002.gguf', 'model'],
      ['b-0001-of-0002.gguf', 'model'],
    ])],
    ['plain GGUF plus mmproj', withFiles('local/mixed', [
      ['first.gguf', 'model'],
      ['second.gguf', 'model'],
      ['mmproj-F16.gguf', 'mmproj'],
    ])],
    ['plain GGUF plus MTP draft', withFiles('local/mixed', [
      ['first.gguf', 'model'],
      ['second.gguf', 'model'],
      ['first-MTP.gguf', 'draft'],
    ])],
    ['plain GGUF plus PLE', withFiles('local/mixed', [
      ['first.gguf', 'model'],
      ['second.gguf', 'model'],
      ['Qwen4-35B-A3B-PLE-Q4.gguf', 'ple'],
    ])],
    ['mixed native packs', withFiles('local/packs', [
      ['Compact.strata', 'model'],
      ['Balanced.strata', 'model'],
    ], 'strata')],
  ];
  for (const lang of languages) {
    for (const [name, candidateWithFiles] of cases) {
      await scan(lang, 'mixed_weights', candidateWithFiles);
      const line = hintLine();
      assert.ok(line?.includes(t('models.import_mixed_weights_shards')), name);
      assert.ok(!line.includes(t('models.import_mixed_weights_independent')), name);
      assert.ok(!line.includes(t('models.import_mixed_weights')), name);
      const text = t('models.import_mixed_weights_shards');
      if (lang === 'en') {
        assert.match(text, /names that may indicate split parts or companion files/i);
        assert.match(text, /cannot be confirmed as separate standalone GGUF models/i);
        assert.match(text, /complete shards and companion files/i);
        assert.match(text, /missing shard/i);
        assert.match(text, /continue with this preview/i);
      } else {
        assert.match(text, /文件名可能表示分片/);
        assert.match(text, /无法确认它们是独立 GGUF 模型/);
        assert.match(text, /完整分片和配套文件放在一起/);
        assert.match(text, /补齐缺片/);
        assert.match(text, /按当前预览继续导入/);
      }
      assert.ok(view.innerHTML.indexOf('id="import-folder-hint"') < view.innerHTML.indexOf('class="items imp-cands"'));
      assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/);
      await actions['imp-add']();
      assert.deepEqual(requests.at(-1), { path: input.value, confirm: true, only: [candidateWithFiles.id], replace: false });
    }
  }
});

test('mixed_weights refinement checks the mixed entry and ignores an unrelated complete split entry', async () => {
  const split = withFiles('local/Split', [
    ['Split-00001-of-00002.gguf', 'model'],
    ['Split-00002-of-00002.gguf', 'model'],
  ]);
  const flat = withFiles('local/Flat', [
    ['Alpha.gguf', 'model'],
    ['Beta.gguf', 'model'],
  ]);
  for (const lang of languages) {
    await scan(lang, 'mixed_weights', split, flat);
    assert.ok(hintLine()?.includes(t('models.import_mixed_weights_independent')));
    assert.ok(!hintLine().includes(t('models.import_mixed_weights_shards')));
  }
});

test('mixed_weights with incomplete file metadata falls back to the fixed generic message', async () => {
  for (const lang of languages) {
    await scan(lang, 'mixed_weights', { ...candidate('local/mixed'), files: [{ name: 'Alpha.gguf' }] });
    const line = hintLine();
    assert.ok(line?.includes(t('models.import_mixed_weights')));
    assert.ok(!line.includes(t('models.import_mixed_weights_independent')));
    assert.ok(!line.includes(t('models.import_mixed_weights_shards')));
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
    assert.ok(!view.innerHTML.includes(t('models.import_mixed_weights_independent')));
    assert.ok(!view.innerHTML.includes(t('models.import_mixed_weights_shards')));
    assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/);
    requireGuidance(guidanceLine(), lang);
  }
});

const insideHintLine = () => view.innerHTML.match(/<p class="t-meta" id="import-inside-library-hint" role="status">.*?<\/p>/)?.[0];
const scanPayload = async (lang, payload) => {
  requests.length = 0;
  setLanguage(lang);
  preview = payload;
  input.value = 'C:\\synthetic-fixture';
  render();
  await actions['imp-scan']();
  assert.deepEqual(requests, [{ path: input.value, confirm: false, only: [], replace: false }]);
};
test('source_inside_library previews fixed bilingual #559 handling guidance without blocking', async () => {
  for (const lang of languages) {
    const candidates = [withFiles('local/M', [['M-00001-of-00002.gguf'], ['M-00002-of-00002.gguf']])];
    await scanPayload(lang, { candidates, folder_hint: null, source_inside_library: true });
    const line = insideHintLine();
    assert.ok(line, 'inside flag shows the preview hint');
    assert.ok(line.includes(escHtml(t('msg.lib_import_inside'))));
    requireGuidance(line, lang);
    assert.ok(guidanceLine()?.includes(t('models.import_folder_guidance')), 'fixed no-write guidance remains');
    assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/);
    await actions['imp-add']();
    assert.deepEqual(requests.at(-1), { path: input.value, confirm: true, only: ['local/M'], replace: false });
    assert.equal(insideHintLine(), undefined, 'preview hint clears after added');
    for (const extra of [{ source_inside_library: false }, {}, { source_inside_library: 'true' }]) {
      await scanPayload(lang, { candidates, folder_hint: null, ...extra });
      assert.equal(insideHintLine(), undefined, 'ordinary/indeterminate previews keep no inside hint');
      assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/);
    }
  }
});

test('mixed_weights lists unlisted standard shard parts bilingually without claiming disk absence', async () => {
  for (const lang of languages) {
    const c = withFiles('local/MixedFlat', [
      ['Model-00001-of-00003.gguf'],
      ['Model-00003-of-00003.gguf'],
      ['Other-Q4_K_M.gguf'],
    ]);
    await scan(lang, 'mixed_weights', c);
    assert.ok(hintLine()?.includes(t('models.import_mixed_weights_shards')));
    const line = missingHintLine();
    assert.ok(line, 'missing shard detail line shown');
    const expectedGroup = t('models.import_mixed_weights_missing_group', { base: 'Model', parts: ['2'], total: 3 });
    assert.ok(line.includes(expectedGroup), `${lang}: shows part 2 of 3`);
    assert.ok(line.includes(t('models.import_mixed_weights_missing_shards', { groups: expectedGroup })));
    if (lang === 'en') {
      assert.match(line, /does not prove the files are missing on disk/i);
      assert.match(line, /still continue with this preview/i);
    } else {
      assert.match(line, /不表示磁盘上一定缺少文件/);
      assert.match(line, /仍可按当前预览导入/);
    }
    assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/);
    await actions['imp-add']();
    assert.deepEqual(requests.at(-1), { path: input.value, confirm: true, only: [c.id], replace: false });
    assert.equal(missingHintLine(), undefined, 'detail is hidden after confirm');
  }
});

test('mixed_weights lists sorted unlisted standard shard groups and parts within bounds', async () => {
  for (const lang of languages) {
    const c = withFiles('local/MixedFlat', [
      ['Alpha-00001-of-00003.gguf'],
      ['Beta-00002-of-00002.gguf'],
    ]);
    await scan(lang, 'mixed_weights', c);
    const line = missingHintLine();
    assert.ok(line);
    const alpha = t('models.import_mixed_weights_missing_group', { base: 'Alpha', parts: ['2', '3'], total: 3 });
    const beta = t('models.import_mixed_weights_missing_group', { base: 'Beta', parts: ['1'], total: 2 });
    assert.ok(line.includes(alpha));
    assert.ok(line.includes(beta));
    assert.ok(line.indexOf(alpha) < line.indexOf(beta), 'groups sorted by base');
    assert.ok(line.length < 600, `bounded line length (${line.length})`);
    assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/);
  }
});

test('mixed_weights skips unlisted shard parts when metadata or limits are unreliable', async () => {
  const cases = [
    ['conflicting totals', [['Conf-00001-of-00002.gguf'], ['Conf-00002-of-00003.gguf'], ['Other.gguf']]],
    ['renamed suffix', [['Model-00001-of-00003 (1).gguf'], ['Model-00003-of-00003.gguf'], ['Other.gguf']]],
    ['non-standard part names', [['Model-part1.gguf'], ['Model-part2.gguf'], ['Other.gguf']]],
    ['too many missing parts', [['Gap-00001-of-00064.gguf'], ['Other.gguf']]],
    ['too many groups', [['A-00001-of-00002.gguf'], ['B-00001-of-00002.gguf'], ['C-00001-of-00002.gguf']]],
    ['overlong base', [[`${'X'.repeat(65)}-00001-of-00002.gguf`], ['Other.gguf']]],
  ];
  for (const lang of languages) {
    for (const [name, entries] of cases) {
      const c = withFiles('local/MixedFlat', entries);
      await scan(lang, 'mixed_weights', c);
      assert.ok(hintLine()?.includes(t('models.import_mixed_weights_shards')), `${lang} ${name}: generic shard advice remains`);
      assert.equal(missingHintLine(), undefined, `${lang} ${name}: no guessed unlisted-part list`);
      assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/);
    }
  }
});

test('mixed_weights unlisted shard parts escape base text and keep the hint line bounded', async () => {
  for (const lang of languages) {
    const base = 'Model<&Q4';
    const c = withFiles('local/MixedFlat', [[`${base}-00001-of-00002.gguf`], ['Other.gguf']]);
    await scan(lang, 'mixed_weights', c);
    const line = missingHintLine();
    assert.ok(line);
    const expected = t('models.import_mixed_weights_missing_group', { base, parts: ['2'], total: 2 });
    assert.ok(line.includes(escHtml(expected)));
    assert.ok(!line.includes(base), 'raw filename text is not injected');
    assert.ok(line.length < 500, `bounded escaped line length (${line.length})`);
    assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/);
  }
});

test('mixed_weights incremental boundaries keep candidate and relative-prefix shards separate without exposing paths', async () => {
  for (const lang of languages) {
    const one = withFiles('local/One', [['Model-00001-of-00002.gguf'], ['OtherOne.gguf']]);
    const two = withFiles('local/Two', [['Model-00002-of-00002.gguf'], ['OtherTwo.gguf']]);
    await scan(lang, 'mixed_weights', one, two);
    assert.ok(hintLine()?.includes(t('models.import_mixed_weights_shards')));
    assert.equal(missingHintLine(), undefined, 'same displayed basename in distinct mixed entries falls back to generic shard advice');
    assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/);

    const splitDirs = withFiles('local/MixedFlat', [
      ['left/Model-00001-of-00002.gguf'],
      ['right/Model-00002-of-00002.gguf'],
      ['Other.gguf'],
    ]);
    await scan(lang, 'mixed_weights', splitDirs);
    assert.ok(hintLine()?.includes(t('models.import_mixed_weights_shards')));
    assert.equal(missingHintLine(), undefined, 'shards under different relative prefixes are never combined');
    assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/);

    const nestedOne = withFiles('local/MixedFlat', [
      ['private/secret/SecretModel-00001-of-00003.gguf'],
      ['Other.gguf'],
    ]);
    await scan(lang, 'mixed_weights', nestedOne);
    const nested = missingHintLine();
    assert.ok(nested);
    assert.ok(nested.includes(t('models.import_mixed_weights_missing_group', { base: 'SecretModel', parts: ['2', '3'], total: 3 })));
    assert.ok(!nested.includes('private') && !nested.includes('secret'), 'relative directories are not displayed');
    assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/);
  }
});

test('mixed_weights cross-candidate same displayed basename falls back bilingually', async () => {
  const missingPart2 = withFiles('local/One', [['M-00001-of-00002.gguf'], ['OtherOne.gguf']]);
  const missingPart1 = withFiles('local/Two', [['M-00002-of-00002.gguf'], ['OtherTwo.gguf']]);
  const complete = withFiles('local/Two', [
    ['M-00001-of-00002.gguf'],
    ['M-00002-of-00002.gguf'],
    ['OtherTwo.gguf'],
  ]);
  const completeOnly = withFiles('local/Two', [['M-00001-of-00002.gguf'], ['M-00002-of-00002.gguf']]);
  const cases = [
    ['complementary groups', missingPart2, missingPart1],
    ['complementary groups swapped', missingPart1, missingPart2],
    ['second group complete', missingPart2, complete],
    ['second group complete only', missingPart2, completeOnly],
    ['first group complete (order swapped)', complete, missingPart2],
  ];
  for (const lang of languages) {
    for (const [name, first, second] of cases) {
      await scan(lang, 'mixed_weights', first, second);
      assert.ok(hintLine()?.includes(t('models.import_mixed_weights_shards')), `${lang} ${name}: #564 generic shard advice remains`);
      assert.equal(missingHintLine(), undefined, `${lang} ${name}: same displayed basename cannot be attributed to one entry`);
      assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/);
    }
  }
});

test('mixed_weights incremental boundaries fall back on duplicate canonical entries and huge totals', async () => {
  const cases = [
    ['duplicate canonical part', [['Dup-00001-of-00002.gguf'], ['Dup-00001-of-00002.gguf'], ['Other.gguf']]],
    ['huge total', [['Huge-00001-of-99999.gguf'], ['Other.gguf']]],
  ];
  for (const lang of languages) {
    for (const [name, entries] of cases) {
      await scan(lang, 'mixed_weights', withFiles('local/MixedFlat', entries));
      assert.ok(hintLine()?.includes(t('models.import_mixed_weights_shards')), `${lang} ${name}: generic shard advice remains`);
      assert.equal(missingHintLine(), undefined, `${lang} ${name}: falls back without guessing`);
      assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/);
    }
  }
});

test('mixed_weights pre-review keeps case-sensitive relative directory prefixes separate', async () => {
  for (const lang of languages) {
    const c = withFiles('local/MixedFlat', [
      ['A/M-00001-of-00003.gguf'],
      ['a/M-00003-of-00003.gguf'],
      ['Other.gguf'],
    ]);
    await scan(lang, 'mixed_weights', c);
    assert.ok(hintLine()?.includes(t('models.import_mixed_weights_shards')));
    assert.equal(missingHintLine(), undefined, `${lang}: A/ and a/ must not combine into one shard sequence`);
    assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/);
  }
});

test('mixed_weights pre-review does not display backslash path-like names', async () => {
  for (const lang of languages) {
    const c = withFiles('local/MixedFlat', [
      ['folder\\secret\\Model-00001-of-00003.gguf'],
      ['Other.gguf'],
    ]);
    await scan(lang, 'mixed_weights', c);
    assert.ok(hintLine()?.includes(t('models.import_mixed_weights_shards')));
    assert.equal(missingHintLine(), undefined, `${lang}: backslash path-like name must fall back instead of leaking a path`);
    assert.ok(!view.innerHTML.includes('secret') && !view.innerHTML.includes('folder\\secret'), 'backslash path text is not displayed');
    assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/);
  }
});

test('source_inside_library and mixed shard detail coexist bilingually without paths or blocking', async () => {
  for (const lang of languages) {
    const candidates = [withFiles('local/MixedFlat', [
      ['private/secret/Model-00001-of-00003.gguf'],
      ['private/secret/Model-00003-of-00003.gguf'],
      ['Other-Q4_K_M.gguf'],
    ])];
    await scanPayload(lang, { candidates, folder_hint: 'mixed_weights', source_inside_library: true });
    const inside = insideHintLine();
    const missing = missingHintLine();
    assert.ok(inside, 'inside-library preview hint renders');
    assert.ok(missing, 'mixed shard missing-part hint renders on the same screen');
    const group = t('models.import_mixed_weights_missing_group', { base: 'Model', parts: ['2'], total: 3 });
    assert.ok(inside.includes(escHtml(t('msg.lib_import_inside'))));
    assert.ok(missing.includes(group));
    assert.ok(missing.includes(t('models.import_mixed_weights_missing_shards', { groups: group })));
    requireGuidance(inside, lang);
    if (lang === 'en') {
      assert.match(missing, /does not prove the files are missing on disk/i);
      assert.match(missing, /still continue with this preview/i);
    } else {
      assert.match(missing, /不表示磁盘上一定缺少文件/);
      assert.match(missing, /仍可按当前预览导入/);
    }
    for (const line of [inside, missing]) {
      assert.ok(!line.includes('private') && !line.includes('secret'), 'relative path prefix not displayed in hints');
      const visible = line.replace(/<[^>]+>/g, '');
      assert.ok(!visible.includes('C:') && !visible.includes('synthetic-fixture'), 'input path not displayed in hints');
      assert.ok(!visible.includes('/') && !visible.includes('\\'), 'no path separator displayed in hint text');
    }
    assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/);
    await actions['imp-add']();
    assert.deepEqual(requests.at(-1), { path: input.value, confirm: true, only: ['local/MixedFlat'], replace: false });
    assert.equal(insideHintLine(), undefined);
    assert.equal(missingHintLine(), undefined);
  }
});

const topLevelHintLine = () => view.innerHTML.match(/<p class="t-meta" id="import-local-model-top-level-hint" role="status">.*?<\/p>/)?.[0];

test('local_model_top_level shows only top-level ordinary file count and unconfirmed bilingually', async () => {
  for (const lang of languages) {
    const candidates = [withFiles('local/PrivateModel', [
      ['secret-dir/private-file.gguf'],
      ['config.json'],
      ['mmproj-F16.gguf'],
    ])];
    await scanPayload(lang, {
      candidates,
      folder_hint: null,
      source_inside_library: true,
      local_model_top_level: { status: 'unconfirmed', file_count: 3 },
    });
    const line = topLevelHintLine();
    assert.ok(line, 'top-level signal hint renders');
    const expected = t('models.import_local_model_top_level', { files: 3 });
    assert.ok(line.includes(escHtml(expected)));
    if (lang === 'en') {
      assert.match(line, /Top-level regular files: 3\. Registration status: unconfirmed\./);
      assert.doesNotMatch(line, /model count|registered model|models registered/i);
    } else {
      assert.match(line, /顶层普通文件：3 个。登记状态：未确认。/);
      assert.doesNotMatch(line, /模型数|模型数量/);
    }
    assert.ok(!line.includes('secret-dir') && !line.includes('private-file') && !line.includes('config.json') && !line.includes('mmproj'), 'no file names in signal hint');
    const visible = line.replace(/<[^>]+>/g, '');
    assert.ok(!visible.includes('C:') && !visible.includes('synthetic-fixture'), 'no input path in signal hint');
    assert.ok(!visible.includes(String.fromCharCode(47)) && !visible.includes(String.fromCharCode(92)), 'no path separators in signal hint');
    assert.ok(insideHintLine()?.includes(escHtml(t('msg.lib_import_inside'))), 'existing #580 hint remains');
    assert.ok(guidanceLine()?.includes(t('models.import_folder_guidance')), 'fixed guidance remains');
    assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/);
    await actions['imp-add']();
    assert.deepEqual(requests.at(-1), { path: input.value, confirm: true, only: ['local/PrivateModel'], replace: false });
    assert.equal(topLevelHintLine(), undefined, 'signal hint clears after confirm');

    // Top-level companion files are ordinary files for the count; no model/registration inference is added.
    await scanPayload(lang, {
      candidates: [withFiles('local/M', [['mmproj-F16.gguf'], ['tokenizer.json']])],
      folder_hint: null,
      source_inside_library: true,
      local_model_top_level: { status: 'unconfirmed', file_count: 2 },
    });
    const companion = topLevelHintLine();
    assert.ok(companion?.includes(escHtml(t('models.import_local_model_top_level', { files: 2 }))), 'top-level companion files counted as ordinary files');
  }
});

test('local_model_top_level falls back unchanged for absent malformed or non-target signals', async () => {
  for (const lang of languages) {
    const candidates = [withFiles('local/M', [['Model.gguf']])];
    const invalid = [
      {},
      { source_inside_library: true },
      { source_inside_library: true, local_model_top_level: null },
      { source_inside_library: true, local_model_top_level: { status: 'unconfirmed' } },
      { source_inside_library: true, local_model_top_level: { status: 'unconfirmed', file_count: 0 } },
      { source_inside_library: true, local_model_top_level: { status: 'unconfirmed', file_count: -1 } },
      { source_inside_library: true, local_model_top_level: { status: 'unconfirmed', file_count: 1.5 } },
      { source_inside_library: true, local_model_top_level: { status: 'unconfirmed', file_count: '3' } },
      { source_inside_library: true, local_model_top_level: { status: 'registered', file_count: 3 } },
      { source_inside_library: false, local_model_top_level: { status: 'unconfirmed', file_count: 3 } },
      { local_model_top_level: { status: 'unconfirmed', file_count: 3 } },
      { source_inside_library: true, local_model_top_level: '{"status":"unconfirmed","file_count":3}' },
    ];
    for (const payload of invalid) {
      await scanPayload(lang, { candidates, folder_hint: null, ...payload });
      assert.equal(topLevelHintLine(), undefined, `${lang} invalid signal falls back: ${JSON.stringify(payload)}`);
      assert.ok(guidanceLine()?.includes(t('models.import_folder_guidance')));
      assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/);
      assert.equal(!!insideHintLine(), payload.source_inside_library === true, 'existing #580 hint behavior is unchanged');
    }
    await scanPayload(lang, {
      candidates,
      folder_hint: null,
      source_inside_library: true,
      local_model_top_level: { status: 'unconfirmed', file_count: 3, path: 'C:/secret/Model' },
    });
    const line = topLevelHintLine();
    assert.ok(line);
    assert.ok(!line.includes('secret') && !line.includes('C:') && !line.includes('Model.gguf'), 'only count/status are rendered, never extra names/paths');
  }
});

const standardSplitHintLine = () => view.innerHTML.match(/<p class="t-meta" id="import-local-model-standard-split-hint" role="status">.*?<\/p>/)?.[0];

test('standard_split_parts adds a bilingual generic filename hint with unverified content and unconfirmed registration', async () => {
  for (const lang of languages) {
    const candidates = [withFiles('local/PrivateModel', [
      ['private/secret-Model-00001-of-00002.gguf'],
      ['Model-00002-of-00002.gguf'],
      ['config.json'],
    ])];
    const signal = {
      status: 'unconfirmed',
      file_count: 3,
      standard_split_parts: 2,
      path: 'C:/private/Model-00001-of-00002.gguf',
      files: ['Model-00001-of-00002.gguf', 'Model-00002-of-00002.gguf'],
      base: 'SecretBase',
    };
    await scanPayload(lang, {
      candidates,
      folder_hint: null,
      source_inside_library: true,
      local_model_top_level: signal,
    });
    const line = standardSplitHintLine();
    assert.ok(line, 'filename hint renders');
    const expected = t('models.import_local_model_top_level_standard_split', { parts: 2 });
    assert.ok(line.includes(escHtml(expected)));
    assert.ok(topLevelHintLine()?.includes(escHtml(t('models.import_local_model_top_level', { files: 3 }))), 'existing #590 count hint remains');
    if (lang === 'en') {
      assert.match(line, /File names are continuously numbered for one standard split GGUF set \(2 parts\)\./);
      assert.match(line, /File contents and model role are not verified\./);
      assert.match(line, /Registration status: unconfirmed\./);
      assert.doesNotMatch(line, /main model|complete standard split|model count|models registered/i);
    } else {
      assert.match(line, /文件名编号连续，显示一组标准 GGUF 分片（2 片）。/);
      assert.match(line, /文件内容和模型角色未验证。/);
      assert.match(line, /登记状态：未确认。/);
      assert.doesNotMatch(line, /主模型|完整的标准|模型数|模型数量/);
    }
    const visible = line.replace(/<[^>]+>/g, '');
    for (const hidden of ['private', 'secret', 'Model-00001-of-00002.gguf', 'Model-00002-of-00002.gguf', 'SecretBase', 'config.json', 'C:/private']) {
      assert.ok(!visible.includes(hidden), `filename hint must not expose ${hidden}: ${visible}`);
    }
    assert.ok(!visible.includes('/') && !visible.includes('\\'), 'filename hint has no path separators');
    assert.ok(insideHintLine()?.includes(escHtml(t('msg.lib_import_inside'))), 'existing #580 hint remains');
    assert.ok(guidanceLine()?.includes(t('models.import_folder_guidance')), 'fixed guidance remains');
    assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/);
    await actions['imp-add']();
    assert.deepEqual(requests.at(-1), { path: input.value, confirm: true, only: ['local/PrivateModel'], replace: false });
    assert.equal(standardSplitHintLine(), undefined, 'filename hint clears after confirm');
  }
});

test('standard_split_parts falls back on malformed or non-target signals while preserving the count hint', async () => {
  for (const lang of languages) {
    const candidates = [withFiles('local/M', [
      ['Model-00001-of-00002.gguf'],
      ['Model-00002-of-00002.gguf'],
      ['config.json'],
    ])];
    const malformed = [
      { status: 'unconfirmed', file_count: 3 },
      { status: 'unconfirmed', file_count: 3, standard_split_parts: 0 },
      { status: 'unconfirmed', file_count: 3, standard_split_parts: 1 },
      { status: 'unconfirmed', file_count: 3, standard_split_parts: -2 },
      { status: 'unconfirmed', file_count: 3, standard_split_parts: 1.5 },
      { status: 'unconfirmed', file_count: 3, standard_split_parts: '2' },
      { status: 'unconfirmed', file_count: 3, standard_split_parts: null },
      { status: 'unconfirmed', file_count: 3, standard_split_parts: 4 },
      { status: 'unconfirmed', file_count: 3, standard_split_parts: 99999 },
      { status: 'unconfirmed', file_count: 3, standard_split_parts: 2, path: 'C:/secret/Model.gguf' },
    ];
    for (const signal of malformed.slice(0, -1)) {
      await scanPayload(lang, {
        candidates,
        folder_hint: null,
        source_inside_library: true,
        local_model_top_level: signal,
      });
      assert.equal(standardSplitHintLine(), undefined, `${lang} malformed filename hint falls back: ${JSON.stringify(signal)}`);
      assert.ok(topLevelHintLine()?.includes(escHtml(t('models.import_local_model_top_level', { files: 3 }))), 'existing #590 count hint stays on fallback');
    }
    for (const payload of [
      { source_inside_library: false, local_model_top_level: { status: 'unconfirmed', file_count: 3, standard_split_parts: 2 } },
      { local_model_top_level: { status: 'unconfirmed', file_count: 3, standard_split_parts: 2 } },
      { source_inside_library: true, local_model_top_level: { status: 'registered', file_count: 3, standard_split_parts: 2 } },
      { source_inside_library: true, local_model_top_level: { status: 'unconfirmed', file_count: 0, standard_split_parts: 2 } },
      { source_inside_library: true, local_model_top_level: '{"status":"unconfirmed","file_count":3,"standard_split_parts":2}' },
    ]) {
      await scanPayload(lang, { candidates, folder_hint: null, ...payload });
      assert.equal(standardSplitHintLine(), undefined, `${lang} non-target filename hint falls back: ${JSON.stringify(payload)}`);
    }
    // Valid parts still render only numbers/status when extra names/paths are attached to the signal.
    await scanPayload(lang, {
      candidates,
      folder_hint: null,
      source_inside_library: true,
      local_model_top_level: malformed.at(-1),
    });
    const line = standardSplitHintLine();
    assert.ok(line);
    assert.ok(!line.includes('secret') && !line.includes('C:') && !line.includes('Model.gguf'), 'only parts/status are rendered, never extra names/paths');
  }
});

test('standard_split_numbering_hint_is_continuity_only_bilingual_and_no_name_gate', async () => {
  for (const lang of languages) {
    const candidates = [withFiles('local/PrivateModel', [
      ['private/secret-Model-00001-of-00002.gguf'],
      ['Model-00002-of-00002.gguf'],
      ['config.json'],
    ])];
    await scanPayload(lang, {
      candidates,
      folder_hint: null,
      source_inside_library: true,
      local_model_top_level: {
        status: 'unconfirmed',
        file_count: 3,
        standard_split_parts: 2,
        path: 'C:/private/Model-00001-of-00002.gguf',
        files: ['mmproj-F16-00001-of-00002.gguf', 'Model-MTP-00001-of-00002.gguf'],
        base: 'SecretBase',
      },
    });
    const line = standardSplitHintLine();
    assert.ok(line, 'standard split numbering hint renders');
    const expected = t('models.import_local_model_top_level_standard_split', { parts: 2 });
    assert.ok(line.includes(escHtml(expected)));
    assert.ok(topLevelHintLine()?.includes(escHtml(t('models.import_local_model_top_level', { files: 3 }))), 'existing #590 count hint remains');
    assert.ok(insideHintLine()?.includes(escHtml(t('msg.lib_import_inside'))), 'existing #580 hint remains');
    assert.ok(guidanceLine()?.includes(t('models.import_folder_guidance')), 'fixed guidance remains');
    if (lang === 'en') {
      assert.match(line, /File names are continuously numbered for one standard split GGUF set \(2 parts\)\./);
      assert.match(line, /File contents and model role are not verified\./);
      assert.match(line, /Registration status: unconfirmed\./);
      assert.doesNotMatch(line, /main model|complete standard split|model count|models registered/i);
    } else {
      assert.match(line, /文件名编号连续，显示一组标准 GGUF 分片（2 片）。/);
      assert.match(line, /文件内容和模型角色未验证。/);
      assert.match(line, /登记状态：未确认。/);
      assert.doesNotMatch(line, /主模型|完整的标准|模型数|模型数量/);
    }
    const visible = line.replace(/<[^>]+>/g, '');
    for (const hidden of ['private', 'secret', 'Model-00001-of-00002.gguf', 'mmproj-F16-00001-of-00002.gguf', 'Model-MTP-00001-of-00002.gguf', 'SecretBase', 'C:/private']) {
      assert.ok(!visible.includes(hidden), `numbering hint must not expose ${hidden}: ${visible}`);
    }
    assert.ok(!visible.includes('/') && !visible.includes('\\'), 'numbering hint has no path separators');
    assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/);
    await actions['imp-add']();
    assert.deepEqual(requests.at(-1), { path: input.value, confirm: true, only: ['local/PrivateModel'], replace: false });
    assert.equal(standardSplitHintLine(), undefined, 'numbering hint clears after confirm');
  }
});

const localRegistrationHintLine = () => view.innerHTML.match(/<p class="t-meta" id="import-local-registration-hint" role="status">.*?<\/p>/)?.[0];

test('local_registration preview detail is bilingual read-only and never claims registered runnable allowed import', async () => {
  const statuses = [
    ['clue', 'models.import_local_registration_clue', 'registration_metadata_clue_unverified'],
    ['no_clue', 'models.import_local_registration_no_clue', 'no_registration_clue_direct_filename_set_only'],
    ['unknown', 'models.import_local_registration_unknown', 'direct_files_beside_registration_metadata'],
  ];
  for (const lang of languages) {
    for (const [status, key, reason] of statuses) {
      const candidates = [withFiles('local/PrivateModel', [
        ['private/secret/Model-00001-of-00003.gguf'],
        ['private/secret/Model-00003-of-00003.gguf'],
        ['Other-Q4_K_M.gguf'],
      ])];
      await scanPayload(lang, {
        candidates,
        folder_hint: 'mixed_weights',
        source_inside_library: true,
        local_model_top_level: { status: 'unconfirmed', file_count: 3, standard_split_parts: 2, path: 'C:/secret/PrivateModel' },
        local_registration: {
          status,
          verification: 'not_performed',
          reason,
          path: 'C:/secret/PrivateModel/imported/plinth.manifest.json',
          files: ['secret.gguf'],
          manifest_id: 'local/secret',
          verified: true,
        },
      });
      const line = localRegistrationHintLine();
      assert.ok(line, `${lang} ${status}: read-only detail renders`);
      assert.ok(line.includes(escHtml(t(key))), `${lang} ${status}: uses fixed catalog text`);
      const visible = line.replace(/<[^>]+>/g, '');
      const wording = lang === 'en' ? {
        clue: [/only a clue/i, /has not been verified/i, /file contents were not checked/i, /cannot determine whether the model is registered, runnable, or allowed to import/i],
        no_clue: [/this preview found no local import metadata clue/i, /it cannot determine whether the model is registered, runnable, or allowed to import/i],
        unknown: [/could not safely check local import metadata/i, /it cannot determine whether the model is registered, runnable, or allowed to import/i],
        forbidden: [/\bunregistered\b/i, /\bnot registered\b/i, /\bnot runnable\b/i, /\bnot allowed to import\b/i, /\bunrunnable\b/i],
      } : {
        clue: [/这只是本地导入元数据的线索/, /尚未核验/, /未检查文件内容/, /无法据此判断模型是否已登记、能否运行或是否允许导入/],
        no_clue: [/本次预览在预期位置未找到本地导入元数据线索/, /无法据此判断模型是否已登记、能否运行或是否允许导入/],
        unknown: [/本次预览无法安全核对本地导入元数据/, /无法据此判断模型是否已登记、能否运行或是否允许导入/],
        forbidden: [/未登记/, /不能运行/, /不允许导入/, /不可运行/, /无法运行/],
      };
      for (const pattern of wording[status]) assert.match(visible, pattern, `${lang} ${status}: neutral wording must match ${pattern}`);
      for (const pattern of wording.forbidden) assert.doesNotMatch(visible, pattern, `${lang} ${status}: must not assert a negative/positive verdict`);
      for (const hidden of [
        'secret', 'PrivateModel', 'C:/', 'plinth.manifest.json', 'secret.gguf',
        reason, 'registration_metadata_clue_unverified',
      ]) {
        assert.ok(!visible.includes(hidden), `${lang} ${status}: detail must not expose ${hidden}: ${visible}`);
      }
      assert.ok(!visible.includes('/') && !visible.includes('\\'), 'no path separators in detail');
      assert.ok(insideHintLine()?.includes(escHtml(t('msg.lib_import_inside'))), 'existing inside-library guidance remains');
      assert.ok(topLevelHintLine()?.includes(escHtml(t('models.import_local_model_top_level', { files: 3 }))), 'existing top-level count hint remains');
      assert.ok(standardSplitHintLine()?.includes(escHtml(t('models.import_local_model_top_level_standard_split', { parts: 2 }))), 'existing split hint remains');
      assert.ok(guidanceLine()?.includes(t('models.import_folder_guidance')), 'fixed no-write guidance remains');
      assert.ok(missingHintLine(), 'existing missing-shard hint remains beside the registration detail');
      assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/);
      assert.ok(!view.innerHTML.includes('data-action="imp-local-registration"'), 'no new action is added');
      await actions['imp-add']();
      assert.deepEqual(requests.at(-1), { path: input.value, confirm: true, only: ['local/PrivateModel'], replace: false });
      assert.equal(localRegistrationHintLine(), undefined, 'detail clears after confirm receipt');
    }
  }
});

test('local_registration detail falls back unchanged without valid fields and preserves conflict error and button behavior', async () => {
  for (const lang of languages) {
    const candidates = [withFiles('local/M', [['Model.gguf']])];
    await scanPayload(lang, { candidates, folder_hint: null, source_inside_library: false });
    const baseline = view.innerHTML;
    await scanPayload(lang, {
      candidates,
      folder_hint: null,
      source_inside_library: false,
      local_registration: { status: 'clue', verification: 'not_performed', reason: 'registration_metadata_clue_unverified' },
    });
    assert.equal(localRegistrationHintLine(), undefined);
    assert.equal(view.innerHTML, baseline, `${lang}: non-target field keeps the original preview unchanged`);

    const multiCandidates = [
      withFiles('local/A', [['A.gguf']]),
      withFiles('local/B', [['B.gguf']]),
    ];
    await scanPayload(lang, { candidates: multiCandidates, folder_hint: null, source_inside_library: true });
    const multiBaseline = view.innerHTML;
    await scanPayload(lang, {
      candidates: multiCandidates,
      folder_hint: null,
      source_inside_library: true,
      local_registration: { status: 'clue', verification: 'not_performed', reason: 'registration_metadata_clue_unverified' },
    });
    assert.equal(localRegistrationHintLine(), undefined, `${lang}: multiple candidates must not show a folder-level registration clue`);
    assert.equal(view.innerHTML, multiBaseline, `${lang}: multi-candidate preview stays unchanged without a mixed folder-level clue`);
    const companionOnly = [{ ...withFiles('local/Only', [['M.gguf']]), companion_only: true }];
    await scanPayload(lang, { candidates: companionOnly, folder_hint: null, source_inside_library: true });
    const companionBaseline = view.innerHTML;
    await scanPayload(lang, {
      candidates: companionOnly,
      folder_hint: null,
      source_inside_library: true,
      local_registration: { status: 'no_clue', verification: 'not_performed', reason: 'no_registration_clue_direct_filename_set_only' },
    });
    assert.equal(localRegistrationHintLine(), undefined, `${lang}: companion-only entry must not show a folder-level clue/absence`);
    assert.equal(view.innerHTML, companionBaseline, `${lang}: companion-only preview stays unchanged`);

    await scanPayload(lang, { candidates, folder_hint: null, source_inside_library: true });
    const insideBaseline = view.innerHTML;
    const malformed = [
      { source_inside_library: true, local_registration: null },
      { source_inside_library: true, local_registration: 'clue' },
      { source_inside_library: true, local_registration: ['clue'] },
      { source_inside_library: true, local_registration: { status: 'clue' } },
      { source_inside_library: true, local_registration: { status: 'clue', verification: 'content_revalidated' } },
      { source_inside_library: true, local_registration: { status: 'verified', verification: 'not_performed', reason: 'x' } },
      { source_inside_library: true, local_registration: { status: 'registered', verification: 'not_performed', reason: 'x' } },
    ];
    for (const payload of malformed) {
      await scanPayload(lang, { candidates, folder_hint: null, ...payload });
      assert.equal(localRegistrationHintLine(), undefined, `${lang} invalid/unknown-shape field adds no detail: ${JSON.stringify(payload)}`);
      assert.equal(view.innerHTML, insideBaseline, `${lang} invalid field keeps the original inside preview unchanged`);
    }

    await scanPayload(lang, {
      candidates,
      folder_hint: null,
      source_inside_library: true,
      local_registration: { status: 'clue', verification: 'not_performed', reason: 'registration_metadata_clue_unverified', path: 'C:/secret/plinth.manifest.json' },
    });
    const line = localRegistrationHintLine();
    assert.ok(line?.includes(escHtml(t('models.import_local_registration_clue'))));
    assert.ok(!line.includes('secret') && !line.includes('C:') && !line.includes('plinth.manifest.json'), 'extra fields are ignored, never rendered');
    assert.match(view.innerHTML, /data-action="imp-add"(?! aria-disabled="true")/);

    await scanPayload(lang, {
      candidates,
      folder_hint: null,
      source_inside_library: true,
      local_registration: { status: 'unknown', verification: 'not_performed', reason: 'direct_files_beside_registration_metadata' },
      conflict: { what: 'Conflict title', why: 'Conflict detail' },
    });
    assert.equal(localRegistrationHintLine(), undefined, 'conflict layout keeps the registration detail hidden');
    assert.match(view.innerHTML, /data-action="imp-replace"/, 'existing replacement conflict action remains');
    assert.ok(view.innerHTML.includes('Conflict title') && view.innerHTML.includes('Conflict detail'));

    requests.length = 0;
    setLanguage(lang);
    input.value = 'C:\\synthetic-fixture';
    preview = { candidates, folder_hint: null, source_inside_library: true, local_registration: { status: 'clue', verification: 'not_performed', reason: 'registration_metadata_clue_unverified' } };
    render();
    failure = JSON.stringify({ code: 'lib_import_inside', params: {} });
    await actions['imp-scan']();
    assert.equal(requests.length, 1);
    assert.equal(localRegistrationHintLine(), undefined, 'scan error layout keeps the registration detail hidden');
    assert.match(view.innerHTML, /class="err-block" role="alert"/);
    assert.ok(view.innerHTML.includes(escHtml(t('msg.lib_import_inside'))));
  }
});
