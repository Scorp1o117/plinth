// Issue #291, the launch-profile half: a model imported in place keeps its bytes outside the library, and its launch
// identity is the file its model folder lists. A saved launch profile belongs to that model's main file: a selection of
// a family companion (the draft layer, projector or PLE table a start prepares beside the model) reads and writes the
// main file's profile, never the companion's own entry; a selection no start can tie to a listed file borrows no other
// file's profile; and the refusal for a name the library cannot tie to the start's file names both the profile and the
// file and offers the Models page.
//
// The real modules run in Node (a temp copy, the `window.__TAURI__` bridge stubbed). No webview, no disk outside the
// temp copy, no network.
// Run: node --test tools/test-ref-profile-291.mjs
import assert from 'node:assert/strict';
import { cpSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const js = path.join(here, '..', 'ui', 'js');
const i18nDir = path.join(here, '..', 'ui', 'i18n');

globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: true });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setInterval = () => 1;
globalThis.clearInterval = () => {};
globalThis.setTimeout = (fn) => { queueMicrotask(fn); return 1; };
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
    focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {}, showModal() {}, close() {},
    get textContent() { return String(node.innerHTML || '').replace(/<[^>]*>/g, ' ').replace(/\s+/g, ' ').trim(); },
    set textContent(v) { node.innerHTML = v; },
    ...extra,
  };
  return node;
}

const toastHost = fakeEl({ id: 'toasts' });
globalThis.document = {
  documentElement: { lang: 'en', dataset: {}, style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (s) => (s === '#toasts' ? toastHost : fakeEl()),
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
  getElementById: () => null,
};
globalThis.location = { hash: '#/workspace' };

const clone = (v) => structuredClone(v);
const settingsByModel = new Map();
const asked = [];

globalThis.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args?.req;
      if (cmd === 'hub_call') {
        const { method, path: route, query } = req;
        if (route === '/models/settings' && method === 'GET') {
          const id = decodeURIComponent((query.match(/model=([^&]+)/) || [])[1] || '');
          asked.push(id);
          return { status: 200, body: { settings: settingsByModel.get(id) || { profiles: [], default_profile: '' } } };
        }
        if (route === '/models/params' && method === 'GET') return { status: 200, body: { exists: false } };
        return { status: 200, body: {} };
      }
      if (cmd === 'settings_get') return {};
      return {};
    },
  },
  event: { listen: async () => () => {} },
};

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-ref-profile-291-'));
cpSync(js, dir, { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const file = (n) => new URL(`file:///${path.join(dir, n).replace(/\\/g, '/')}`);
const I = await import(file('i18n.js'));
I.setCatalogs({
  en: JSON.parse(readFileSync(path.join(i18nDir, 'en.json'), 'utf8')),
  'zh-CN': JSON.parse(readFileSync(path.join(i18nDir, 'zh-CN.json'), 'utf8')),
});
I.setLanguage('en');
const store = await import(file('store.js'));
const hub = await import(file('hub.js'));
const params = await import(file(path.join('screens', 'params.js')));
const launch = await import(file('launchcheck.js'));
const { S } = store;

const REMOTE = 'local/Remote';
const MAIN = { name: 'Remote-Q8_0.gguf', size_gb: 4, kind: 'model', id: `${REMOTE}/imported/Remote-Q8_0.gguf` };
const DRAFT = { name: 'Remote-MTP-Q8_0.gguf', size_gb: 0.4, kind: 'draft', id: `${REMOTE}/imported/Remote-MTP-Q8_0.gguf` };
const REMOTE_ROW = {
  id: `${REMOTE}@imported`, repo: REMOTE, source: 'import', path: 'X:\\lib\\models\\local\\Remote\\imported', files: [MAIN, DRAFT],
};

const PACK_REPO = 'local/Pack';
const PACK = { name: 'Remote-Main.strata', size_gb: 20, kind: 'model', id: `${PACK_REPO}/imported/Remote-Main.strata` };
const PACK_DRAFT = {
  name: 'MTP/Qwen4-35B-A3B-MTP-ptq-Q4_K_M.strata', size_gb: 0.4, kind: 'draft',
  id: `${PACK_REPO}/imported/MTP/Qwen4-35B-A3B-MTP-ptq-Q4_K_M.strata`,
};
const PACK_BASALT = { name: 'Zz-Other.basalt', size_gb: 30, kind: 'model', id: `${PACK_REPO}/imported/Zz-Other.basalt` };
const PACK_ROW = {
  id: `${PACK_REPO}@imported`, repo: PACK_REPO, source: 'import', path: 'X:\\lib\\models\\local\\Pack\\imported', files: [PACK_BASALT, PACK, PACK_DRAFT],
};

const VERSIONS_REPO = 'acme/versions';
const Q8 = { name: 'Model-Q8_0.gguf', size_gb: 4, kind: 'model', id: `${VERSIONS_REPO}/main/Model-Q8_0.gguf` };
const OTHER = { name: 'Other-Q8_0.gguf', size_gb: 4, kind: 'model', id: `${VERSIONS_REPO}/main/Other-Q8_0.gguf` };
const VERSIONS_ROW = {
  id: `${VERSIONS_REPO}@main`, repo: VERSIONS_REPO, source: 'download', path: 'X:\\lib\\models\\acme\\versions\\main', files: [Q8, OTHER],
};
const VARIANTS_REPO = 'local/Variants';
const VQ4 = { name: 'Q4/Model-Q4.gguf', size_gb: 4, kind: 'model', id: `${VARIANTS_REPO}/imported/Q4/Model-Q4.gguf` };
const VQ8 = { name: 'Q8/Model-Q8.gguf', size_gb: 8, kind: 'model', id: `${VARIANTS_REPO}/imported/Q8/Model-Q8.gguf` };
const VQ8_DRAFT = { name: 'Q8/Model-MTP.gguf', size_gb: 0.4, kind: 'draft', id: `${VARIANTS_REPO}/imported/Q8/Model-MTP.gguf` };
const VARIANTS_ROW = {
  id: `${VARIANTS_REPO}@imported`, repo: VARIANTS_REPO, source: 'import', path: 'X:\\lib\\models\\local\\Variants\\imported', files: [VQ4, VQ8, VQ8_DRAFT],
};
const TIE_REPO = 'local/Tie';
const TIE_A = { name: 'A.strata', size_gb: 4, kind: 'model', id: `${TIE_REPO}/imported/A.strata` };
const TIE_B = { name: 'B.strata', size_gb: 4, kind: 'model', id: `${TIE_REPO}/imported/B.strata` };
const TIE_DRAFT = { name: 'Draft-MTP.strata', size_gb: 0.4, kind: 'draft', id: `${TIE_REPO}/imported/Draft-MTP.strata` };
const TIE_ROW = {
  id: `${TIE_REPO}@imported`, repo: TIE_REPO, source: 'import', path: 'X:\\lib\\models\\local\\Tie\\imported', files: [TIE_A, TIE_B, TIE_DRAFT],
};
const ORPHAN_REPO = 'local/OrphanPack';
const ORPHAN_DRAFT = { name: 'Draft-MTP.strata', size_gb: 0.4, kind: 'draft', id: `${ORPHAN_REPO}/imported/Draft-MTP.strata` };
const ORPHAN_ROW = {
  id: `${ORPHAN_REPO}@imported`, repo: ORPHAN_REPO, source: 'import', path: 'X:\\lib\\models\\local\\OrphanPack\\imported', files: [ORPHAN_DRAFT],
};
const LEGACY_REPO = 'acme/legacy';
const LEGACY_OLD_MAIN = { name: 'Model.strata', size_gb: 4, kind: 'model', id: `${LEGACY_REPO}/a-old/Model.strata` };
const LEGACY_OLD_DRAFT = { name: 'Model-MTP.gguf', size_gb: 0.4, kind: 'draft', id: `${LEGACY_REPO}/a-old/Model-MTP.gguf` };
const LEGACY_OLD_ROW = {
  id: `${LEGACY_REPO}@a-old`, repo: LEGACY_REPO, source: 'download', path: 'X:\\lib\\models\\acme\\legacy\\a-old', files: [LEGACY_OLD_MAIN, LEGACY_OLD_DRAFT],
};
const LEGACY_NEW_MAIN = { name: 'Model.strata', size_gb: 4, kind: 'model', id: `${LEGACY_REPO}/z-new/Model.strata` };
const LEGACY_NEW_DRAFT = { name: 'Model-MTP.gguf', size_gb: 0.4, kind: 'draft', id: `${LEGACY_REPO}/z-new/Model-MTP.gguf` };
const LEGACY_NEW_ROW = {
  id: `${LEGACY_REPO}@z-new`, repo: LEGACY_REPO, source: 'download', path: 'X:\\lib\\models\\acme\\legacy\\z-new', files: [LEGACY_NEW_MAIN, LEGACY_NEW_DRAFT],
};
const SAMENAME_REPO = 'local/SameName';
const SN_Q4 = { name: 'Q4/Model.strata', size_gb: 4, kind: 'model', id: `${SAMENAME_REPO}/imported/Q4/Model.strata` };
const SN_Q4_DRAFT = { name: 'Q4/MTP/Model-MTP.strata', size_gb: 0.4, kind: 'draft', id: `${SAMENAME_REPO}/imported/Q4/MTP/Model-MTP.strata` };
const SN_Q8 = { name: 'Q8/Model.strata', size_gb: 8, kind: 'model', id: `${SAMENAME_REPO}/imported/Q8/Model.strata` };
const SN_Q8_DRAFT = { name: 'Q8/MTP/Model-MTP.strata', size_gb: 0.4, kind: 'draft', id: `${SAMENAME_REPO}/imported/Q8/MTP/Model-MTP.strata` };
const SAMENAME_ROW = {
  id: `${SAMENAME_REPO}@imported`, repo: SAMENAME_REPO, source: 'import', path: 'X:\\lib\\models\\local\\SameName\\imported', files: [SN_Q4, SN_Q4_DRAFT, SN_Q8, SN_Q8_DRAFT],
};

function profile(name, context = 4096, engine = 'llama_cpp') {
  return { profiles: [{ name, engine, context }], default_profile: name };
}

function setup(current = null) {
  S.library = clone([REMOTE_ROW, PACK_ROW, VERSIONS_ROW, VARIANTS_ROW, TIE_ROW, ORPHAN_ROW, LEGACY_NEW_ROW, LEGACY_OLD_ROW, SAMENAME_ROW]);
  S.current = current ? clone(current) : null;
  S.settings = {};
  S.cards = new Map();
  hub.H.meta.clear();
  asked.length = 0;
}

test('an import in place keeps its main file identity and its saved default profile', async () => {
  settingsByModel.clear();
  settingsByModel.set(MAIN.id, profile('128k-q8', 131072));
  settingsByModel.set(DRAFT.id, profile('draft-only', 2048));
  const withId = { repo: REMOTE, file: MAIN.name, engine: 'llama_cpp', library_id: MAIN.id };
  setup(withId);
  assert.equal(params.currentId(), MAIN.id);
  assert.equal(await hub.defaultProfileFor(withId.repo, withId.file, withId.engine, null, withId.library_id), '128k-q8');
  // An old saved selection without the row's file id still names the same main file from the listing.
  const old = { repo: REMOTE, file: MAIN.name, engine: 'llama_cpp' };
  setup(old);
  assert.equal(params.currentId(), MAIN.id);
  assert.equal(await hub.defaultProfileFor(old.repo, old.file, old.engine), '128k-q8');
});

test('a saved companion selection reads and writes the main model identity, never the companion entry', async () => {
  settingsByModel.clear();
  settingsByModel.set(MAIN.id, profile('128k-q8', 131072));
  settingsByModel.set(DRAFT.id, profile('draft-only', 2048));
  const companionWithId = { repo: REMOTE, file: DRAFT.name, engine: 'llama_cpp', library_id: DRAFT.id };
  setup(companionWithId);
  assert.equal(params.currentId(), MAIN.id, 'the page writes profiles under the file the start prepares');
  assert.equal(await hub.defaultProfileFor(companionWithId.repo, companionWithId.file, companionWithId.engine, null, companionWithId.library_id), '128k-q8');
  // An old selection of the companion without a row id names the same main file.
  const companionOld = { repo: REMOTE, file: DRAFT.name, engine: 'llama_cpp' };
  setup(companionOld);
  assert.equal(params.currentId(), MAIN.id);
  assert.equal(await hub.defaultProfileFor(companionOld.repo, companionOld.file, companionOld.engine), '128k-q8');
  // A native pack's draft layer belongs to its main pack in the same way.
  settingsByModel.set(PACK.id, profile('pack-64k', 65536, 'strata'));
  settingsByModel.set(PACK_DRAFT.id, profile('wrong-pack-entry', 2048, 'strata'));
  const packCompanion = { repo: PACK_REPO, file: PACK_DRAFT.name, engine: 'strata', library_id: PACK_DRAFT.id };
  setup(packCompanion);
  assert.equal(params.currentId(), PACK.id);
  assert.equal(await hub.defaultProfileFor(packCompanion.repo, packCompanion.file, packCompanion.engine, null, packCompanion.library_id), 'pack-64k', 'the Strata draft stays on the Strata main, not the larger Basalt file');
  // A companion in one variant folder belongs to that variant's main file, never to the first variant of the row.
  settingsByModel.set(VQ4.id, profile('q4-default', 4096));
  settingsByModel.set(VQ8.id, profile('q8-default', 8192));
  settingsByModel.set(VQ8_DRAFT.id, profile('q8-draft-entry', 2048));
  const variantCompanion = { repo: VARIANTS_REPO, file: VQ8_DRAFT.name, engine: 'llama_cpp', library_id: VQ8_DRAFT.id };
  setup(variantCompanion);
  assert.equal(params.currentId(), VQ8.id);
  assert.equal(await hub.defaultProfileFor(variantCompanion.repo, variantCompanion.file, variantCompanion.engine, null, variantCompanion.library_id), 'q8-default');
  // Equal-sized main packs keep the last path, the same tie-break Rust's max_by_key uses.
  settingsByModel.set(TIE_A.id, profile('a-default', 4096, 'strata'));
  settingsByModel.set(TIE_B.id, profile('b-default', 8192, 'strata'));
  const tie = { repo: TIE_REPO, file: TIE_DRAFT.name, engine: 'strata', library_id: TIE_DRAFT.id };
  setup(tie);
  assert.equal(params.currentId(), TIE_B.id);
  assert.equal(await hub.defaultProfileFor(tie.repo, tie.file, tie.engine, null, tie.library_id), 'b-default');
});

test('a native companion with no listed main is not a launch identity and keeps no companion profile', async () => {
  settingsByModel.clear();
  settingsByModel.set(ORPHAN_DRAFT.id, profile('orphan-draft', 2048, 'strata'));
  for (const sel of [
    { repo: ORPHAN_REPO, file: ORPHAN_DRAFT.name, engine: 'strata', library_id: ORPHAN_DRAFT.id },
    { repo: ORPHAN_REPO, file: ORPHAN_DRAFT.name, engine: 'strata' },
  ]) {
    setup(sel);
    assert.equal(params.currentId(), '', `a native companion alone has no page identity: ${JSON.stringify(sel)}`);
    assert.equal(await hub.defaultProfileFor(sel.repo, sel.file, sel.engine, null, sel.library_id || null), null);
    assert.deepEqual(asked, [], 'the companion entry settings are never used as a model profile');
  }
});

test('an identityless legacy companion follows the listed row order but sends no guessed default', async () => {
  settingsByModel.clear();
  settingsByModel.set(LEGACY_NEW_MAIN.id, profile('new-default', 8192, 'strata'));
  settingsByModel.set(LEGACY_OLD_MAIN.id, profile('old-default', 4096, 'strata'));
  const legacy = { repo: LEGACY_REPO, file: LEGACY_NEW_DRAFT.name, engine: 'strata' };
  setup(legacy);
  assert.equal(params.currentId(), LEGACY_NEW_MAIN.id, 'Parameters shows the newest listed row, the same row the start resolves');
  assert.equal(await hub.defaultProfileFor(legacy.repo, legacy.file, legacy.engine), null, 'an ambiguous legacy selection leaves the default to the backend row it actually opens');
  assert.deepEqual(asked, [], 'no guessed row settings are read');
  // With only one matching row the legacy selection is unambiguous and its main default still applies.
  setup(legacy);
  S.library = clone([LEGACY_OLD_ROW]);
  assert.equal(await hub.defaultProfileFor(legacy.repo, legacy.file, legacy.engine), 'old-default');
});

test('same-named variant companions resolve to their own main ids and profiles', async () => {
  settingsByModel.clear();
  settingsByModel.set(SN_Q4.id, profile('sn-q4', 4096, 'strata'));
  settingsByModel.set(SN_Q8.id, profile('sn-q8', 8192, 'strata'));
  for (const [draft, main, want] of [[SN_Q4_DRAFT, SN_Q4, 'sn-q4'], [SN_Q8_DRAFT, SN_Q8, 'sn-q8']]) {
    const sel = { repo: SAMENAME_REPO, file: draft.name, engine: 'strata', library_id: draft.id };
    setup(sel);
    assert.equal(params.currentId(), main.id, `${draft.name} maps to its own ${main.name}`);
    assert.equal(await hub.defaultProfileFor(sel.repo, sel.file, sel.engine, null, sel.library_id), want);
  }
});

test('a selection no start can tie to a library file never borrows another file profile', async () => {
  settingsByModel.clear();
  settingsByModel.set(Q8.id, profile('q8-default'));
  settingsByModel.set(OTHER.id, profile('other-default'));
  settingsByModel.set('other/repo/main/Model-Q8_0.gguf', profile('foreign-default'));
  const selections = [
    // A name in a subfolder that does not exist: the same basename at the row's root is another file.
    { repo: VERSIONS_REPO, file: 'sub/Model-Q8_0.gguf', engine: 'llama_cpp' },
    // A row id that names another file of the row.
    { repo: VERSIONS_REPO, file: Q8.name, engine: 'llama_cpp', library_id: OTHER.id },
    // A row id that belongs to another repository.
    { repo: VERSIONS_REPO, file: Q8.name, engine: 'llama_cpp', library_id: 'other/repo/main/Model-Q8_0.gguf' },
  ];
  for (const sel of selections) {
    setup(sel);
    assert.equal(params.currentId(), '', `no page id for ${JSON.stringify(sel)}`);
    assert.equal(await hub.defaultProfileFor(sel.repo, sel.file, sel.engine, sel.revision, sel.library_id || null), null, `no profile for ${JSON.stringify(sel)}`);
    assert.deepEqual(asked, [], `no settings of another file are read for ${JSON.stringify(sel)}`);
  }
});

test('the profile refusal shows the profile name, the file and that the profile stays, and offers Models', () => {
  const err = { code: 'profile_not_in_library', params: { profile: '128k-q8', file: 'D:\\outside\\Remote-MTP-Q8_0.gguf' } };
  for (const lang of ['en', 'zh-CN']) {
    I.setLanguage(lang);
    const issue = launch.launchIssue(err);
    assert.equal(issue.action, 'choose-file', `${lang}: the next step is the Models page`);
    assert.equal(issue.reason, I.msgText(err), `${lang}: both the what and the why sentence are shown`);
    assert.match(issue.reason, /128k-q8/);
    assert.match(issue.reason, /Remote-MTP-Q8_0\.gguf/);
    const html = launch.launchNotice(err);
    assert.match(html, /data-action="choose-file"/);
    assert.match(html, /128k-q8/);
    assert.match(html, /Remote-MTP-Q8_0\.gguf/);
  }
  I.setLanguage('en');
});
