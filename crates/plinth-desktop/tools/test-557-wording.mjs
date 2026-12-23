// Issue #557 targeted wording regression: model-CAS scope and engine-only unpacked-space notes.
// Run only this file: node --test tools/test-557-wording.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));

// Minimal DOM/Tauri stubs before importing the real UI modules (same pattern as test-engine-cards / test-prepare-plan).
const timers = [];
globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: true });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setInterval = () => 1;
globalThis.clearInterval = () => {};
globalThis.setTimeout = (fn, ms) => { const id = timers.length + 1; timers.push({ id, fn, ms }); return id; };
globalThis.clearTimeout = () => {};
globalThis.MutationObserver = class { observe() {} disconnect() {} };
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.HTMLDialogElement = class {};
const fakeEl = () => ({
  classList: { add() {}, remove() {}, contains: () => false, toggle() {} },
  style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0, innerHTML: '', textContent: '',
  append() {}, remove() {}, animate: () => ({ finished: Promise.resolve() }),
  addEventListener() {}, setAttribute() {}, getAttribute: () => null, removeAttribute() {},
  querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
  focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {},
});
const viewEl = { innerHTML: '', textContent: '', querySelector: () => null, querySelectorAll: () => [], contains: () => false, closest: () => null };
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } }, hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (s) => (s.startsWith('[data-view=') ? viewEl : fakeEl()),
  querySelectorAll: () => [], createElement: () => fakeEl(), body: fakeEl(), getElementById: () => null,
};
globalThis.location = { hash: '#/engines' };
globalThis.window.__TAURI__ = {
  core: { invoke: async () => ({}) },
  event: { listen: async () => {} },
};

const i18n = await import('../ui/js/i18n.js');
i18n.setCatalogs({ 'zh-CN': zh, en });
const { t, setLanguage } = i18n;
const glossary = await import('../ui/js/glossary.js');
const { spacePanel } = await import('../ui/js/prepare-space.js');
const store = await import('../ui/js/store.js');
const hub = await import('../ui/js/hub.js');
const prepare = await import('../ui/js/screens/prepare.js');
const engines = await import('../ui/js/screens/engines.js');
const engupd = await import('../ui/js/engupd.js');
const { S } = store;
const { H } = hub;

const keys = ['glossary.hash.long', 'prepare.engine_install_unpacked_note', 'engupd.confirm.unpacked_note'];
for (const lang of ['en', 'zh-CN']) setLanguage(lang);

test('catalog: glossary.hash.long scopes model CAS and explains hardlink conditions and copy fallback in both languages', () => {
  for (const [lang, cat] of [['en', en], ['zh-CN', zh]]) {
    const value = cat['glossary.hash.long'];
    assert.ok(value.length > 100, `${lang} glossary text exists`);
    assert.match(value, /model|模型/, `${lang} scopes model files`);
    assert.match(value, /hard link|硬链接/, `${lang} names hard links`);
    assert.match(value, /same drive|同一磁盘/, `${lang} states same-drive condition`);
    assert.match(value, /copy|副本/, `${lang} mentions copy fallback`);
    assert.match(value, /engine|引擎/, `${lang} states engine boundary`);
    assert.ok(!/[{}]/.test(value), `${lang} has no template placeholders`);
    if (lang === 'zh-CN') assert.ok(!value.endsWith('。'), 'zh-CN catalog text must not end with a full stop');
  }
  for (const [key, lang] of [['prepare.engine_install_unpacked_note', 'en'], ['engupd.confirm.unpacked_note', 'en'], ['prepare.engine_install_unpacked_note', 'zh-CN'], ['engupd.confirm.unpacked_note', 'zh-CN']]) {
    const cat = lang === 'en' ? en : zh;
    const value = cat[key];
    assert.equal(typeof value, 'string', `${lang} ${key} exists`);
    assert.match(value, /unpack|解压/i);
    assert.match(value, /space|磁盘|空间/i);
    assert.ok(!/[{}]/.test(value), `${lang} ${key} has no placeholders`);
    if (lang === 'zh-CN') assert.ok(!value.endsWith('。'), `${lang} ${key} must not end with a full stop`);
  }
});

test('real glossary display entry (glossary.TERMS hash) shows the scoped long text in both languages', () => {
  const term = glossary.TERMS.find((x) => x.id === 'hash');
  assert.ok(term, 'hash term exists');
  for (const lang of ['en', 'zh-CN']) {
    setLanguage(lang);
    assert.equal(term.long, (lang === 'en' ? en : zh)['glossary.hash.long']);
    assert.match(term.long, /model|模型/);
    assert.match(term.long, /engine|引擎/);
  }
  setLanguage('en');
});

const space = { reuse: 0, resumed: 0, remaining: 0, volumes: [{ label: 'D:', temp: 0, cache_copy: 0, model_copy: 0, extra: 1e9, reserve: 0, peak: 1e9, minimum: 1e9, free: 9e9, estimated: false }] };
const planFor = (engineInstall) => ({
  repo: 'demo/model', revision: 'abc', file: 'm.gguf', quant: 'Q4_K_M', engine: 'polystrata',
  downloads: [{ name: 'm.gguf', size_gb: 1, reuse: false, source: 'huggingface', source_endpoint: 'https://huggingface.co' }],
  source_plan: [], source_locked: false, source_explicit: false, source_authority: 'huggingface', source_notes: [],
  space, download_gb: 1, reuse_gb: 0, disk_needed_gb: 1, free_gb: 100, library_root: 'D:\\Plinth',
  engine_install: engineInstall, problems: [], q4: null, notices: [], native_download: null,
});

test('Prepare engine-install estimate and space panel show the unpacked-space note only when an engine download is actually estimated', () => {
  for (const lang of ['en', 'zh-CN']) {
    setLanguage(lang);
    const note = t('prepare.engine_install_unpacked_note');
    const withEngine = planFor({ needed: true, label: 'PolyStrata', size_mb: 2410, download_available: true });
    const html = prepare.planHtml(withEngine);
    assert.ok(html.includes(note), `${lang} Prepare planHtml shows the engine unpacked note`);
    assert.ok(html.includes(t('prepare.download_mb', { size_mb: 2410 })), `${lang} Prepare still shows the download estimate`);
    assert.ok(spacePanel(withEngine).includes(note), `${lang} Prepare space panel shows the engine unpacked note`);

    const pureModel = planFor({ needed: false, label: 'PolyStrata', size_mb: 0, download_available: true });
    assert.ok(!prepare.planHtml(pureModel).includes(note), `${lang} pure-model plan has no engine unpacked note`);
    assert.ok(!spacePanel(pureModel).includes(note), `${lang} pure-model space panel has no engine unpacked note`);

    const missingEngine = planFor({ needed: true, label: 'NInfer', size_mb: 0, download_available: false });
    assert.ok(!prepare.planHtml(missingEngine).includes(note), `${lang} no download estimate means no unpacked note`);
    assert.ok(!spacePanel(missingEngine).includes(note), `${lang} missing-engine space panel has no note`);
  }
  setLanguage('en');
});

function setupEngines() {
  S.instance = { state: 'stopped' };
  S.current = { repo: 'demo/model', file: 'm.gguf', engine: 'strata' };
  S.library = [{ id: 'demo/model/m.gguf', repo: 'demo/model', files: [{ name: 'm.gguf', id: 'demo/model/m.gguf' }] }];
  S.cards.clear();
  S.cards.set('demo/model', {
    repo: 'demo/model', name: 'Model', recommended: 0, engines: ['strata', 'polystrata', 'llama_cpp'],
    engine_default: 'strata', engine_order: [], files: [{ name: 'm.gguf', size_gb: 1, quant: 'Q4_K_M', verdict: {} }],
  });
  S.engineScan = { folders: [], env: [] };
  S.foundUse = null;
  S.engineTask = null;
  S.hw = { gpus: [], volumes: [] };
  S.savedGb = 0;
  S.settings = {};
  H.ready = true; H.loading = true; H.benchAsked = true; H.error = null;
  viewEl.innerHTML = '';
}

test('Engines card shows the unpacked-space note next to a pending install estimate, not for installed engines', () => {
  for (const lang of ['en', 'zh-CN']) {
    setLanguage(lang);
    setupEngines();
    const pending = {
      id: 'polystrata', name: 'PolyStrata', note: { code: 'engine_note_polystrata' }, installed: false, size_mb: 2410,
      support: { level: 'works', reasons: [] },
      install_parts: [
        { name: 'control', label: 'shared control', bytes: 214000000, present: true },
        { name: 'engine', label: 'PolyStrata engine', bytes: 1930000000, present: false },
        { name: 'runtime', label: 'NVIDIA runtime', bytes: 480000000, present: false },
      ],
    };
    const installed = { ...pending, installed: true };
    S.engines = [pending];
    engines.render();
    const visible = viewEl.innerHTML.replace(/<details[\s\S]*?<\/details>/g, '');
    assert.ok(visible.includes(t('studio.install_plan_line', { count: 2, size: '2.41 GB' })), `${lang} card shows install plan estimate`);
    assert.ok(visible.includes(t('prepare.engine_install_unpacked_note')), `${lang} card shows unpacked-space note next to install estimate`);
    S.engines = [installed];
    engines.render();
    assert.ok(!viewEl.innerHTML.includes(t('prepare.engine_install_unpacked_note')), `${lang} installed engine card has no install unpacked note`);
  }
  setLanguage('en');
  const engineSource = readFileSync(path.join(ui, 'js/screens/engines.js'), 'utf8');
  assert.match(engineSource, /intro: `\$\{t\('studio\.this_step_has_a_lot'\)\} \$\{t\('prepare\.engine_install_unpacked_note'\)\}`/, 'engine install confirmation intro carries the unpacked-space note');
});

test('Engine update card and confirmation show the unpacked-space note for package updates, while Control repair stays unchanged', () => {
  setupEngines();
  S.engUpdRun = { busy: false };
  for (const lang of ['en', 'zh-CN']) {
    setLanguage(lang);
    const note = t('engupd.confirm.unpacked_note');
    S.engUpd = { checked_ms: Date.now(), engines: [{
      id: 'strata', installed: true, installed_version: '0.1.85', installed_backend: 'hip_rdna4',
      upstream_version: 'v0.2.35', verified_version: '0.1.86', latest_version: '0.1.86',
      update_available: true, can_update: true, control_repair: false, trust: 'github_official', download_bytes: 10_000_000,
    }] };
    const row = engupd.engUpdCard();
    assert.ok(row.includes(note), `${lang} update card shows unpacked-space note beside download size`);
    const body = engupd.engUpdConfirmBody(S.engUpd.engines[0], 'strata', null);
    assert.ok(body.includes(note), `${lang} update confirmation shows unpacked-space note`);
    assert.equal((body.match(/<p[\s>]/g) || []).length, 3, `${lang} update confirmation keeps its paragraphs plus the note`);

    S.engUpd.engines[0].control_repair = true;
    S.engUpd.engines[0].installed_version = '0.1.85';
    const repairRow = engupd.engUpdCard();
    assert.ok(!repairRow.includes(note), `${lang} Control-repair card is not labelled as an engine package update`);
    const repairBody = engupd.engUpdConfirmBody(S.engUpd.engines[0], 'strata', null);
    assert.ok(!repairBody.includes(note), `${lang} Control-repair confirmation stays unchanged`);
    assert.deepEqual([...repairBody.matchAll(/<p[\s>]/g)].length, 2, `${lang} Control-repair paragraph shape stays unchanged`);

    S.engUpd.engines[0].control_repair = false;
    S.engUpd.engines[0].download_bytes = 0;
    assert.ok(!engupd.engUpdConfirmBody(S.engUpd.engines[0], 'strata', null).includes(note), `${lang} no download estimate means no update note`);
  }
  setLanguage('en');
});

test('generic model confirmation source is untouched by engine-only unpacked notes', () => {
  const utilSource = readFileSync(path.join(ui, 'js/util.js'), 'utf8');
  assert.ok(!utilSource.includes('engine_install_unpacked_note'));
  assert.ok(!utilSource.includes('engupd.confirm.unpacked_note'));
});
