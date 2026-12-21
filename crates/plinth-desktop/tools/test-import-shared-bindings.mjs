// Import preview explicit shared companions: no guessing or preselection, cancel writes nothing,
// confirm sends only explicit picks, and kept existing choices are shown instead of overwritten.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const input = { value: '' };
const view = { innerHTML: '', querySelectorAll: () => [], querySelector: () => null };
const toasts = { append() {}, children: [] };
const requests = [];
let preview;
let confirmResponse;
let confirmError;
let libraryReads = 0;
const candidate = (id) => ({
  id, rel: '', folder: id.split('/').pop(), format: 'gguf', family: '', file_count: 5, bytes: 100, size_gb: 0.001, warnings: [],
  files: [
    { name: 'Model-Q4_K_M.gguf', kind: 'model', size_gb: 0.01, bindable: true },
    { name: 'Model-Q8_0.gguf', kind: 'model', size_gb: 0.01, bindable: true },
    { name: 'Model-MTP-Q8_0.gguf', kind: 'draft', size_gb: 0.001, bindable: true },
    { name: 'mmproj-F16.gguf', kind: 'mmproj', size_gb: 0.001, bindable: true },
    { name: 'Qwen4-35B-A3B-PLE-Q4.gguf', kind: 'ple', size_gb: 0.001, bindable: true },
  ],
});
globalThis.window = {
  addEventListener() {},
  matchMedia: () => ({ matches: true }),
  __TAURI__: {
    event: { listen: async () => () => {} },
    core: { invoke: async (command, { req } = {}) => {
      if (command === 'catalog_starters') return { tier: 16, picks: [] };
      if (command === 'hub_call') return { status: 200, body: { data: [] } };
      if (command === 'library_list') { libraryReads++; return []; }
      assert.equal(command, 'library_import_folder');
      requests.push(req);
      if (req.confirm && confirmError) throw confirmError;
      if (req.confirm && confirmResponse) return { ...preview, ...confirmResponse, path: req.path, added: true };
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
  documentElement: { dataset: {}, style: { setProperty() {} } },
};
globalThis.location = { hash: '#/models/find' };

const { render, actions, onChange, onInput } = await import('../ui/js/screens/models.js');
const { setCatalogs, setLanguage, t, ta } = await import('../ui/js/i18n.js');
const languages = ['en', 'zh-CN'];
setCatalogs(Object.fromEntries(languages.map((lang) => [
  lang, JSON.parse(readFileSync(new URL('../ui/i18n/' + lang + '.json', import.meta.url), 'utf8')),
])));
const ref = (candidateId, file) => JSON.stringify({ candidate: candidateId, file });
const scan = async (lang, candidates = [candidate('local/Mixed')]) => {
  requests.length = 0;
  confirmResponse = null;
  confirmError = null;
  setLanguage(lang);
  preview = { candidates, folder_hint: 'mixed_weights' };
  input.value = 'C:\\synthetic-fixture';
  render();
  await actions['imp-scan']();
  assert.deepEqual(requests, [{ path: input.value, confirm: false, only: [], replace: false }]);
};
const enable = (role) => onChange({ target: { dataset: { sharedRole: role }, checked: true } });
const choose = (role, refValue) => onChange({ target: { dataset: { sharedCompanion: role }, value: refValue } });
const tick = (role, file, checked = true) => onChange({
  target: { dataset: { sharedModel: role, sharedCandidate: 'local/Mixed', sharedFile: file }, checked },
});

test('both languages offer explicit shared companion controls, unchecked by default', async () => {
  for (const lang of languages) {
    await scan(lang);
    assert.ok(view.innerHTML.includes('id="imp-shared"'));
    assert.ok(view.innerHTML.includes(t('models.shared_title')));
    assert.ok(view.innerHTML.includes(t('models.shared_help')));
    assert.ok(view.innerHTML.includes(t('models.shared_role_draft')));
    assert.ok(view.innerHTML.includes(t('models.shared_role_vision')));
    assert.ok(view.innerHTML.includes(t('models.shared_role_ple')));
    // Every role checkbox starts unchecked and no target is checked before the person acts.
    for (const role of ['draft', 'vision', 'ple']) {
      assert.match(view.innerHTML, new RegExp(`data-shared-role="${role}"(?! checked)`));
      assert.doesNotMatch(view.innerHTML, new RegExp(`data-shared-model="${role}"[^>]* checked`));
    }
    assert.equal(requests.length, 1, 'scanning is read-only');
  }
});

test('confirm sends only explicitly selected roles, companions and model versions', async () => {
  await scan('en');
  enable('draft');
  assert.match(view.innerHTML, /data-action="imp-add" aria-disabled="true"/, 'incomplete selection blocks confirm');
  assert.ok(view.innerHTML.includes(t('models.shared_incomplete')));
  onInput({ target: { dataset: { sharedProfile: 'draft' }, value: 'MTP Shared' } });
  choose('draft', ref('local/Mixed', 'Model-MTP-Q8_0.gguf'));
  tick('draft', 'Model-Q4_K_M.gguf');
  tick('draft', 'Model-Q8_0.gguf');
  enable('vision');
  choose('vision', ref('local/Mixed', 'mmproj-F16.gguf'));
  tick('vision', 'Model-Q4_K_M.gguf');
  tick('vision', 'Model-Q8_0.gguf');
  enable('ple');
  choose('ple', ref('local/Mixed', 'Qwen4-35B-A3B-PLE-Q4.gguf'));
  tick('ple', 'Model-Q4_K_M.gguf');
  tick('ple', 'Model-Q8_0.gguf');
  assert.doesNotMatch(view.innerHTML, /data-action="imp-add" aria-disabled="true"/);
  await actions['imp-add']();
  assert.equal(requests.length, 2);
  const req = requests.at(-1);
  assert.equal(req.confirm, true);
  assert.deepEqual(req.only, ['local/Mixed']);
  assert.deepEqual(req.shared_bindings, [
    {
      role: 'draft',
      companion: { candidate: 'local/Mixed', file: 'Model-MTP-Q8_0.gguf' },
      models: [
        { candidate: 'local/Mixed', file: 'Model-Q4_K_M.gguf' },
        { candidate: 'local/Mixed', file: 'Model-Q8_0.gguf' },
      ],
      profile: 'MTP Shared',
    },
    {
      role: 'vision',
      companion: { candidate: 'local/Mixed', file: 'mmproj-F16.gguf' },
      models: [
        { candidate: 'local/Mixed', file: 'Model-Q4_K_M.gguf' },
        { candidate: 'local/Mixed', file: 'Model-Q8_0.gguf' },
      ],
    },
    {
      role: 'ple',
      companion: { candidate: 'local/Mixed', file: 'Qwen4-35B-A3B-PLE-Q4.gguf' },
      models: [
        { candidate: 'local/Mixed', file: 'Model-Q4_K_M.gguf' },
        { candidate: 'local/Mixed', file: 'Model-Q8_0.gguf' },
      ],
    },
  ]);
});

test('confirm with no shared selection keeps the old request shape and adds no bindings', async () => {
  await scan('en');
  await actions['imp-add']();
  assert.deepEqual(requests.at(-1), { path: input.value, confirm: true, only: ['local/Mixed'], replace: false });
});

test('cancelling the preview sends no confirm request and writes no binding', async () => {
  await scan('en');
  enable('vision');
  choose('vision', ref('local/Mixed', 'mmproj-F16.gguf'));
  tick('vision', 'Model-Q4_K_M.gguf');
  actions['imp-cancel']();
  assert.equal(requests.length, 1);
  assert.equal(requests[0].confirm, false);
  assert.equal(requests[0].shared_bindings, undefined);
  assert.ok(!view.innerHTML.includes('id="imp-shared"'));
  assert.ok(!view.innerHTML.includes('id="import-shared-result"'));
});

test('confirmation shows kept existing choices and refusals in both languages', async () => {
  for (const lang of languages) {
    await scan(lang);
    enable('vision');
    choose('vision', ref('local/Mixed', 'mmproj-F16.gguf'));
    tick('vision', 'Model-Q4_K_M.gguf');
    tick('vision', 'Model-Q8_0.gguf');
    confirmResponse = {
      selected: ['local/Mixed'],
      shared_bindings: [{
        role: 'vision',
        companion: { candidate: 'local/Mixed', file: 'mmproj-F16.gguf', id: 'local/Mixed/imported/mmproj-F16.gguf' },
        models: [
          { candidate: 'local/Mixed', file: 'Model-Q4_K_M.gguf', id: 'local/Mixed/imported/Model-Q4_K_M.gguf', state: 'kept_existing', detail: 'vision is explicitly off' },
          { candidate: 'local/Mixed', file: 'Model-Q8_0.gguf', id: 'local/Mixed/imported/Model-Q8_0.gguf', state: 'bound', detail: null },
        ],
        recovery_files: ['synthetic/<old>/plinth.model.json'],
        bound: 1, already_bound: 0, kept_existing: 1, refused: 0,
      }],
    };
    await actions['imp-add']();
    assert.ok(view.innerHTML.includes('id="import-shared-result"'));
    assert.ok(view.innerHTML.includes(t('models.shared_result_title')));
    assert.ok(view.innerHTML.includes(t('models.shared_recovery_files')));
    assert.ok(view.innerHTML.includes('synthetic/&lt;old&gt;/plinth.model.json'));
    assert.ok(view.innerHTML.includes(t('models.shared_state_kept_existing')));
    assert.ok(view.innerHTML.includes(t('models.shared_state_bound')));
    assert.ok(view.innerHTML.includes('vision is explicitly off'));
    assert.ok(ta('models.shared_title').length > 0);
    assert.ok(!view.innerHTML.includes('id="imp-shared"'), 'controls disappear after the receipt');
  }
});

test('failed confirmation shows applied, unapplied, conflicts, localized recovery and re-reads without blind retry', async () => {
  for (const lang of languages) {
    await scan(lang);
    enable('draft');
    onInput({ target: { dataset: { sharedProfile: 'draft' }, value: 'MTP Shared' } });
    choose('draft', ref('local/Mixed', 'Model-MTP-Q8_0.gguf'));
    tick('draft', 'Model-Q4_K_M.gguf');
    enable('vision');
    choose('vision', ref('local/Mixed', 'mmproj-F16.gguf'));
    tick('vision', 'Model-Q8_0.gguf');
    confirmError = JSON.stringify({
      code: 'settings_not_saved',
      params: {
        detail: 'disk full while binding',
        shared_binding: {
          state: 'partial', stage: 'write', reread: true,
          detail: 'disk full while binding',
          applied: [{
            role: 'draft', companion: 'local/Mixed/imported/Model-MTP-Q8_0.gguf',
            companion_candidate: 'local/Mixed', companion_file: 'Model-MTP-Q8_0.gguf',
            profile: 'MTP Shared', model: 'local/Mixed/imported/Model-Q4_K_M.gguf',
            candidate: 'local/Mixed', file: 'Model-Q4_K_M.gguf', state: 'applied', reason: null, detail: null,
          }],
          unapplied: [{
            role: 'vision', companion: 'local/Mixed/imported/mmproj-F16.gguf',
            companion_candidate: 'local/Mixed', companion_file: 'mmproj-F16.gguf',
            profile: null, model: 'local/Mixed/imported/Model-Q8_0.gguf',
            candidate: 'local/Mixed', file: 'Model-Q8_0.gguf', state: 'not_applied',
            reason: 'conflict_preserved', detail: 'external_modified: newer value saved',
          }],
          conflicts: [{ folder: 'C:\\lib\\models\\local\\Mixed\\main', kind: 'external_modified', detail: 'newer value was kept' }],
        },
      },
    });
    const readsBefore = libraryReads;
    await actions['imp-add']();
    assert.ok(libraryReads > readsBefore, 'library is re-read after the failed transaction');
    assert.ok(view.innerHTML.includes('id="import-shared-failure"'));
    assert.ok(view.innerHTML.includes('data-shared-reread="1"'));
    assert.ok(view.innerHTML.includes(t('models.shared_failure_title')));
    assert.ok(view.innerHTML.includes('disk full while binding'));
    assert.ok(view.innerHTML.includes(t('models.shared_applied')));
    assert.ok(view.innerHTML.includes(t('models.shared_unapplied')));
    assert.ok(view.innerHTML.includes(t('models.shared_state_bound')));
    assert.ok(view.innerHTML.includes(t('models.shared_reason_conflict_preserved')));
    assert.ok(view.innerHTML.includes(t('models.shared_conflict_external_modified')));
    assert.ok(view.innerHTML.includes(t('models.shared_recovery_conflicts')));
    assert.ok(view.innerHTML.includes(t('models.shared_recovery_partial')));
    assert.ok(view.innerHTML.includes(t('models.shared_reread')));
    assert.ok(view.innerHTML.includes('Model-Q4_K_M.gguf'));
    assert.ok(view.innerHTML.includes('Model-Q8_0.gguf'));
    assert.match(view.innerHTML, /data-action="imp-add" aria-disabled="true"/, 'the failed transaction disables blind retry');
    assert.ok(!view.innerHTML.includes('id="imp-shared"'), 'the old controls are not offered while the conflict is unresolved');
    const confirmed = requests.filter((r) => r.confirm).length;
    await actions['imp-add']();
    assert.equal(requests.filter((r) => r.confirm).length, confirmed, 'clicking add again does not blindly retry');
    await actions['imp-scan']();
    assert.ok(!view.innerHTML.includes('id="import-shared-failure"'), 're-checking the folder clears the stale failure block');
  }
});

test('unchecking a companion source drops its option and stale selections, including select none', async () => {
  const other = { ...candidate('local/Other'), files: [{ name: 'other-mmproj.gguf', kind: 'mmproj', bindable: true }] };
  await scan('en', [candidate('local/Mixed'), other]);
  enable('vision');
  const option = ref(other.id, other.files[0].name);
  choose('vision', option);
  tick('vision', 'Model-Q4_K_M.gguf');
  assert.match(view.innerHTML, /<option [^>]*>local\/Other · other-mmproj.gguf/);
  onChange({ target: { dataset: { imp: other.id }, checked: false } });
  assert.doesNotMatch(view.innerHTML, /<option [^>]*>local\/Other · other-mmproj.gguf/);
  choose('vision', option);
  await actions['imp-add']();
  assert.equal(requests.length, 1);
  actions['imp-toggle']({ dataset: { mode: 'none' } });
  assert.doesNotMatch(view.innerHTML, /data-shared-companion=/);
  actions['imp-toggle']({ dataset: { mode: 'all' } });
  await actions['imp-add']();
  assert.equal(requests.length, 2);
  assert.equal(requests.at(-1).shared_bindings, undefined);
});

test('only preview-bindable GGUF files and first shards are offered as binding targets', async () => {
  const mixed = candidate('local/Mixed');
  for (const name of [
    'a-00001-of-00002.gguf',
    'a-00002-of-00002.gguf',
    'a-00001-of-00002 (1).gguf',
    'a-00002-of-00002 (1).gguf',
    'support.json',
    'native.strata',
  ]) {
    const bindable = ['a-00001-of-00002.gguf', 'a-00001-of-00002 (1).gguf'].includes(name);
    mixed.files.push({ name, kind: 'model', bindable });
  }
  mixed.files.push({ name: 'draft.strata', kind: 'draft', bindable: false });
  mixed.files.push({ name: 'legacy-no-field.gguf', kind: 'model' });
  await scan('en', [mixed]);
  enable('draft');
  assert.match(view.innerHTML, /data-shared-file="a-00001-of-00002.gguf"/);
  assert.match(view.innerHTML, /data-shared-file="a-00001-of-00002 \(1\)\.gguf"/);
  assert.doesNotMatch(view.innerHTML, /data-shared-file="a-00002-of-00002.gguf"/);
  assert.doesNotMatch(view.innerHTML, /data-shared-file="a-00002-of-00002 \(1\)\.gguf"/);
  assert.doesNotMatch(view.innerHTML, /data-shared-file="legacy-no-field\.gguf"/);
  assert.doesNotMatch(view.innerHTML, /data-shared-file="(?:support.json|native.strata)"/);
  assert.doesNotMatch(view.innerHTML, /<option [^>]*>local\/Mixed · draft.strata/);
});

test('cancel during confirmation cannot discard a successful receipt or library refresh', async () => {
  await scan('en');
  const before = libraryReads;
  const pending = actions['imp-add']();
  actions['imp-cancel']();
  await pending;
  assert.ok(libraryReads > before);
  assert.match(view.innerHTML, /data-action="imp-use"/);
});

test('a parent projector is opt-in and cannot be imported without a model', async () => {
  const extra = { ...candidate('local/Parent-projectors'), companion_only: true,
    files: [{ name: 'parent.gguf', kind: 'mmproj', bindable: true }] };
  await scan('en', [candidate('local/Mixed'), extra]);
  assert.doesNotMatch(view.innerHTML, /data-imp="local\/Parent-projectors" checked/);
  onChange({ target: { dataset: { imp: extra.id }, checked: true } });
  onChange({ target: { dataset: { imp: 'local/Mixed' }, checked: false } });
  await actions['imp-add']();
  assert.equal(requests.length, 1);
  onChange({ target: { dataset: { imp: 'local/Mixed' }, checked: true } });
  enable('vision');
  choose('vision', ref(extra.id, 'parent.gguf'));
  tick('vision', 'Model-Q4_K_M.gguf');
  await actions['imp-add']();
  assert.deepEqual(requests.at(-1).only, ['local/Mixed', extra.id]);
  assert.equal(requests.at(-1).shared_bindings[0].companion.candidate, extra.id);
});
