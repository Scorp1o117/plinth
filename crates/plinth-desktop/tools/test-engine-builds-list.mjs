// Engines page installed builds list: read-only, grouped by engine, from the existing engine_list data.
// Exercises multiple builds, one build, empty/unavailable lists and ambiguous fields; never marks a role by order.
// Run: node --test tools/test-engine-builds-list.mjs
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, writeFileSync, cpSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const js = path.join(ui, 'js');

globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: true });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setInterval = () => 1;
globalThis.clearInterval = () => {};
globalThis.setTimeout = () => 1;
globalThis.clearTimeout = () => {};
globalThis.MutationObserver = class { observe() {} disconnect() {} };
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.HTMLDialogElement = class {};
const fakeEl = () => ({
  classList: { add() {}, remove() {}, contains: () => false, toggle() {} },
  style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0,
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
  core: { invoke: async (cmd) => (cmd === 'settings_get' ? { presets: {}, current_model: null } : {}) },
  event: { listen: async () => {} },
};

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-engine-builds-list-'));
cpSync(js, dir, { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const file = (n) => new URL(`file:///${path.join(dir, n).replace(/\\/g, '/')}`);
const i18n = await import(file('i18n.js'));
const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));
i18n.setCatalogs({ 'zh-CN': zh, en });
i18n.setLanguage('en');
const { t } = i18n;
const store = await import(file('store.js'));
const hub = await import(file('hub.js'));
const engines = await import(file(path.join('screens', 'engines.js')));
const { S } = store;
const { H } = hub;

const REPO = 'demo/engine-builds';
const FILE = 'Qwen4-35B-A3B-Q4_K_XL.gguf';
const engine = (id, name, extra = {}) => ({
  id, name, note: { code: `engine_note_${id === 'llama_cpp' ? 'llama' : id}` }, installed: true, size_mb: 0,
  support: { level: 'works', reasons: [] }, install_parts: [], ...extra,
});

function setup(buildEngines) {
  S.instance = { state: 'stopped' };
  S.current = { repo: REPO, file: FILE, engine: 'polystrata' };
  S.library = [{ id: `${REPO}/${FILE}`, repo: REPO, files: [{ name: FILE, id: `${REPO}/${FILE}` }] }];
  S.cards.clear();
  S.cards.set(REPO, {
    repo: REPO, name: 'Qwen4-35B-A3B', recommended: 0, engines: ['strata', 'polystrata', 'llama_cpp'], engine_default: 'polystrata',
    engine_order: [{ engine: 'strata', reason: { code: 'engine_choice_strata' } }, { engine: 'polystrata', reason: { code: 'engine_choice_polystrata' } }],
    files: [{ name: FILE, size_gb: 18, quant: 'Q4_K_XL', verdict: { ctx: 8192, gpu_layers: 99, cpu_moe: false, level: 'smooth', vram_gb: 14, ram_gb: 4, estimate: false } }],
  });
  S.engines = buildEngines;
  S.engineScan = { folders: [], env: [] };
  S.foundUse = null;
  S.engineTask = null;
  S.engUpd = null;
  S.engUpdRun = { busy: false };
  S.engineRev = (S.engineRev || 0) + 1;
  S.enginesRev = (S.enginesRev || 0) + 1;
  S.hw = { gpus: [{ name: 'GPU', vram_gb: 16 }], ram: { total_gb: 32 } };
  S.savedGb = 0;
  H.ready = true; H.loading = true; H.benchAsked = true; H.error = null;
  viewEl.innerHTML = '';
}

const installedSection = () => {
  const m = viewEl.innerHTML.match(/<section class="card span-all" id="sec-enginstalled"[\s\S]*?<\/section>/);
  assert.ok(m, 'the Engines page has the installed builds section');
  return m[0];
};
const engineRow = (html, id) => {
  const m = html.match(new RegExp(`<div class="eng-installed-row" data-engine="${id}">[\\s\\S]*?</div>`));
  return m ? m[0] : '';
};

test('multiple installed builds: every version and backend is listed, array order alone never marks active or previous', () => {
  setup([engine('polystrata', 'PolyStrata', { builds: [
    { version: '0.2.0', backend: 'cuda13', value: '0.2.0-cuda13' },
    { version: '0.1.66', backend: 'cuda13', value: '0.1.66-cuda13' },
    { version: '0.1.60', backend: 'cpu', value: '0.1.60-cpu' },
  ] })]);
  engines.render();
  const section = installedSection();
  const row = engineRow(section, 'polystrata');
  assert.equal((row.match(/<li /g) || []).length, 3, 'all three installed builds are listed');
  for (const text of ['0.2.0 · cuda13', '0.1.66 · cuda13', '0.1.60 · cpu']) assert.ok(row.includes(text), text);
  assert.equal((row.match(/data-build-role=/g) || []).length, 0, 'list order never labels a build active or previous');
  assert.doesNotMatch(section, /<button|data-action=/, 'the list is read-only');
});

test('only an exact unique boolean flag marks a role, and the flag decides it rather than position', () => {
  setup([engine('polystrata', 'PolyStrata', { builds: [
    { version: '0.2.0', backend: 'cuda13', value: '0.2.0-cuda13' },
    { version: '0.1.66', backend: 'cuda13', value: '0.1.66-cuda13', active: true },
    { version: '0.1.60', backend: 'cpu', value: '0.1.60-cpu', previous: true },
  ] })]);
  engines.render();
  const row = engineRow(installedSection(), 'polystrata');
  assert.match(row, /data-build="0\.1\.66-cuda13" data-build-role="active"/);
  assert.match(row, /data-build="0\.1\.60-cpu" data-build-role="previous"/);
  assert.doesNotMatch(row, /data-build="0\.2\.0-cuda13" data-build-role=/);
  assert.equal((row.match(/data-build-role=/g) || []).length, 2, 'only the two reliable flags produce badges');
  assert.ok(row.includes(t('engines.build_active')) && row.includes(t('engines.build_previous')));
  assert.ok(row.indexOf('data-build-role="active"') > row.indexOf('data-build="0.2.0-cuda13"'), 'the second item is active because its flag says so');
});

test('single installed build: one row with its backend and no guessed role', () => {
  setup([engine('strata', 'Strata', { builds: [{ version: '0.1.84', backend: 'hip_rdna4', value: '0.1.84-hip_rdna4' }] })]);
  engines.render();
  const row = engineRow(installedSection(), 'strata');
  assert.equal((row.match(/<li /g) || []).length, 1, 'a single installed build is shown once');
  assert.ok(row.includes('0.1.84 · hip_rdna4'));
  assert.doesNotMatch(row, /data-build-role=/, 'one item does not become active by being first');
  assert.ok(!row.includes(t('engines.installed_builds_incomplete')), 'a complete single row is not called incomplete');
});

test('empty and unavailable build lists stay explicit, with no fabricated rows', () => {
  setup([
    engine('strata', 'Strata', { builds: [] }),
    engine('llama_cpp', 'llama.cpp'),
    engine('polystrata', 'PolyStrata', { builds: {} }),
    engine('basalt', 'Basalt', { installed: false, builds: [] }),
  ]);
  engines.render();
  const section = installedSection();
  assert.equal((section.match(/<li /g) || []).length, 0, 'empty lists create no version rows');
  assert.ok(engineRow(section, 'strata').includes(t('engines.installed_builds_none')));
  assert.ok(engineRow(section, 'llama_cpp').includes(t('engines.installed_builds_unavailable')));
  assert.ok(engineRow(section, 'polystrata').includes(t('engines.installed_builds_unavailable')), 'a non-array builds value is treated as unavailable');
  assert.equal(engineRow(section, 'basalt'), '', 'an uninstalled engine with no builds is not listed as installed');
  assert.doesNotMatch(section, /· cuda13|· cpu|· hip_rdna4/, 'no build text is invented');
});

test('ambiguous build data: malformed entries are skipped and conflicting or non-boolean flags label nothing', () => {
  setup([engine('polystrata', 'PolyStrata', { builds: [
    { version: '0.2.0', backend: 'cuda13', value: '0.2.0-cuda13', active: true },
    { version: '0.1.66', backend: 'cuda13', value: '0.1.66-cuda13', active: true },
    { version: '0.1.60', backend: 'cpu', value: '0.1.60-cpu', previous: 'yes' },
    { version: '', backend: 'cpu' },
    { version: '0.1.50', backend: 13 },
  ] })]);
  engines.render();
  let row = engineRow(installedSection(), 'polystrata');
  assert.equal((row.match(/<li /g) || []).length, 3, 'only valid version/backend pairs are listed');
  assert.equal((row.match(/data-build-role=/g) || []).length, 0, 'duplicate active and non-boolean previous flags label nothing');
  assert.ok(row.includes(t('engines.installed_builds_incomplete')), 'unreadable entries are disclosed, not silently guessed');

  setup([engine('polystrata', 'PolyStrata', { builds: [
    { version: '0.2.0', backend: 'cuda13', value: '0.2.0-cuda13', active: true, previous: true },
  ] })]);
  engines.render();
  row = engineRow(installedSection(), 'polystrata');
  assert.equal((row.match(/data-build-role=/g) || []).length, 0, 'one build claiming both active and previous is ambiguous');

  setup([engine('polystrata', 'PolyStrata', { builds: [{ version: '0.2.0', backend: 'cuda13', value: '0.2.0-cuda13', active: 'true' }] })]);
  engines.render();
  row = engineRow(installedSection(), 'polystrata');
  assert.equal((row.match(/data-build-role=/g) || []).length, 0, 'a non-boolean active value is not treated as reliable');
});

test('pointer state notes are bilingual, path-free, never guess roles and offer only the supported Prepare entry', () => {
  const cases = [
    ['absent', 'absent', ['engines.pointer.active_absent', 'engines.pointer.previous_absent']],
    ['broken', 'broken', ['engines.pointer.active_broken', 'engines.pointer.previous_broken']],
    ['missing', 'missing', ['engines.pointer.active_missing', 'engines.pointer.previous_missing']],
    ['resolved', 'same_as_active', ['engines.pointer.previous_same_as_active']],
    ['resolved', 'resolved', []],
  ];
  const pointerKeys = ['active_absent', 'active_broken', 'active_missing', 'previous_absent', 'previous_broken', 'previous_missing', 'previous_same_as_active'].map((k) => `engines.pointer.${k}`);
  const actionKeys = ['engines.pointer.open_prepare', 'engines.pointer.open_prepare_hint', 'engines.pointer.recovery_entry'];
  for (const cat of [en, zh]) {
    for (const key of [...pointerKeys, ...actionKeys]) {
      assert.ok(cat[key], key);
      assert.doesNotMatch(cat[key], /rollback|回滚|\{[^}]+\}|[\\/]/i, `${key} stays path-free and non-committal`);
    }
  }
  for (const lang of ['en', 'zh-CN']) {
    i18n.setLanguage(lang);
    for (const [activeState, previousState, expected] of cases) {
      const abnormal = ['missing', 'broken'].includes(activeState) || ['missing', 'broken', 'same_as_active'].includes(previousState);
      setup([engine('strata', 'Strata', {
        active_state: activeState, previous_state: previousState,
        builds: [{ version: '0.1.80', backend: 'cuda13', value: '0.1.80-cuda13', active: false, previous: false }],
      })]);
      engines.render();
      const section = installedSection();
      const row = engineRow(section, 'strata');
      for (const key of expected) assert.ok(row.includes(t(key)), `${lang} ${activeState}/${previousState}: ${key}`);
      const allowed = new Set(expected.map((k) => t(k)));
      for (const key of pointerKeys) {
        const text = t(key);
        if (!allowed.has(text)) assert.ok(!row.includes(text), `${lang}: unexpected ${key}`);
      }
      assert.equal((row.match(/data-build-role=/g) || []).length, 0, 'a state note never invents a role');
      if (abnormal) {
        const buttons = [...row.matchAll(/<button\b[^>]*>/g)].map((m) => m[0]);
        assert.equal(buttons.length, 1, `${lang}: abnormal note offers one navigation button`);
        assert.match(buttons[0], /data-action="goto"/);
        assert.match(buttons[0], /data-to="prepare"/);
        assert.doesNotMatch(buttons[0], /data-(?:model|build|version|root|path|engine|repo|file)=|https?:|[?#]/, 'no guessed model/build/URL parameters');
        assert.equal((row.match(/data-action=/g) || []).length, 1, `${lang}: only the existing goto action is present`);
        assert.match(row, /<details class="eng-pointer-recovery">/);
        for (const key of actionKeys) assert.ok(row.includes(t(key)), `${lang}: ${key}`);
        assert.ok(row.includes(t('engines.installed_builds_recover')), `${lang}: existing recovery steps are disclosed`);
      } else {
        assert.doesNotMatch(section, /<button|data-action=/, 'normal pointer states stay read-only');
        assert.doesNotMatch(row, /eng-pointer-recovery/, 'normal pointer states have no recovery entry');
      }
      assert.doesNotMatch(row, /C:\\|D:\\|\/Users\/|\/home\//, 'state notes do not expose paths');
    }
  }
  i18n.setLanguage('en');
});

test('uninstalled engines still show abnormal pointer notes while absent records stay hidden', () => {
  const abnormal = [
    ['active missing', { active_state: 'missing', previous_state: 'absent' }, ['engines.pointer.active_missing']],
    ['broken record', { active_state: 'broken', previous_state: 'broken' }, ['engines.pointer.active_broken', 'engines.pointer.previous_broken']],
    ['previous missing', { active_state: 'resolved', previous_state: 'missing' }, ['engines.pointer.previous_missing']],
    ['conflicting records', { active_state: 'resolved', previous_state: 'same_as_active' }, ['engines.pointer.previous_same_as_active']],
  ];
  for (const lang of ['en', 'zh-CN']) {
    i18n.setLanguage(lang);
    for (const [label, states, expected] of abnormal) {
      setup([engine('strata', 'Strata', { installed: false, builds: [], ...states })]);
      engines.render();
      const section = installedSection();
      const row = engineRow(section, 'strata');
      assert.ok(row, `${lang} ${label}: abnormal uninstalled engine remains visible`);
      for (const key of expected) assert.ok(row.includes(t(key)), `${lang} ${label}: ${key}`);
      assert.equal((section.match(/data-build-role=/g) || []).length, 0, 'abnormal state never invents a role');
      assert.doesNotMatch(section, /<button|data-action=/, 'no Prepare button when there are no selectable builds');
      assert.match(row, /<details class="eng-pointer-recovery">/, `${lang} ${label}: recovery entry remains available`);
      assert.ok(row.includes(t('engines.pointer.recovery_entry')) && row.includes(t('engines.installed_builds_recover')));
      assert.doesNotMatch(row, /C:\\|D:\\|\/Users\/|\/home\//, `${lang} ${label}: no paths in abnormal note`);
    }
    for (const states of [
      { active_state: 'absent', previous_state: 'absent' },
      {},
    ]) {
      setup([engine('strata', 'Strata', { installed: false, builds: [], ...states })]);
      engines.render();
      assert.equal(engineRow(installedSection(), 'strata'), '', `${lang}: normal uninstalled engine with absent/no record stays hidden`);
    }
  }
  i18n.setLanguage('en');
});

test('missing pointer notes require a unique match among discovered builds, not disk absence', () => {
  for (const [lang, cat] of [['en', en], ['zh-CN', zh]]) {
    for (const key of ['engines.pointer.active_missing', 'engines.pointer.previous_missing']) {
      const text = cat[key];
      assert.ok(text, `${lang} ${key}`);
      assert.doesNotMatch(text, /not in (this|the) library|不在库中|does not exist|不存在/i, `${lang} ${key}: no disk-absence claim`);
      if (lang === 'en') assert.match(text, /uniquely matched to a discovered .*build/i, text);
      else {
        assert.match(text, /唯一匹配/, text);
        assert.match(text, /已发现/, text);
      }
    }
  }
});

test('Prepare entry is limited to selectable installed builds and never carries guessed model/build or auto actions', () => {
  for (const lang of ['en', 'zh-CN']) {
    i18n.setLanguage(lang);
    const supported = eng => engine(eng, eng === 'llama_cpp' ? 'llama.cpp' : 'PolyStrata', {
      installed: true, active_state: 'missing', previous_state: 'missing',
      builds: [{ version: '0.2.0', backend: 'cuda13', value: '0.2.0-cuda13' }],
    });
    setup([supported('polystrata')]);
    engines.render();
    let section = installedSection();
    let row = engineRow(section, 'polystrata');
    assert.match(row, /data-action="goto" data-to="prepare"/, `${lang}: supported engine opens existing Prepare`);
    assert.equal((row.match(/data-action=/g) || []).length, 1);
    assert.equal(location.hash, '#/engines', `${lang}: rendering never navigates by itself`);
    const buttonTag = row.match(/<button\b[^>]*>/)?.[0] || '';
    assert.ok(!buttonTag.includes(REPO) && !buttonTag.includes(FILE) && !row.includes(REPO) && !row.includes(FILE), `${lang}: no guessed model is attached to the entry`);
    assert.doesNotMatch(buttonTag, /data-(?:model|build|version|root|path|repo|file)=|https?:|[?#]/, `${lang}: no guessed selection parameters`);

    for (const [label, e] of [
      ['llama.cpp has no build selector in Prepare', engine('llama_cpp', 'llama.cpp', { installed: true, active_state: 'missing', builds: [{ version: 'b1', backend: 'cpu', value: 'b1-cpu' }] })],
      ['no installed builds', engine('polystrata', 'PolyStrata', { installed: true, active_state: 'missing', builds: [] })],
      ['unreadable builds', engine('polystrata', 'PolyStrata', { installed: true, active_state: 'missing', builds: {} })],
      ['uninstalled engine', engine('polystrata', 'PolyStrata', { installed: false, active_state: 'broken', builds: [] })],
    ]) {
      setup([e]);
      engines.render();
      section = installedSection();
      row = engineRow(section, e.id);
      assert.ok(row, `${lang}: ${label} row remains visible`);
      assert.doesNotMatch(section, /<button|data-action=/, `${lang}: ${label} has no Prepare entry`);
      assert.ok(row.includes(t('engines.pointer.recovery_entry')) && row.includes(t('engines.installed_builds_recover')), `${lang}: ${label} still exposes recovery steps`);
    }

    setup([engine('polystrata', 'PolyStrata', {
      installed: true, active_state: 'resolved', previous_state: 'resolved',
      builds: [{ version: '0.2.0', backend: 'cuda13', value: '0.2.0-cuda13' }],
    })]);
    engines.render();
    row = engineRow(installedSection(), 'polystrata');
    assert.doesNotMatch(row, /<button|data-action=|eng-pointer-recovery/, `${lang}: normal resolved state gets no entry`);
  }
  i18n.setLanguage('en');
});

test('both languages give the view and recovery paths and warn that manual removal can strand a pinned instance', () => {
  for (const [lang, parts] of [
    ['en', [
      'Read-only list', 'plinth engine list', 'plinth engine caps', 'Prepare', 'Build selector',
      'Plinth does not delete engine builds', 'Manually removing a build folder', 'pinned to that version unable to start',
      'reinstall or import', 'plinth instance engine', '--follow-active', '--build',
    ]],
    ['zh-CN', [
      '只读列表', 'plinth engine list', 'plinth engine caps', '准备页', '构建',
      'Plinth 不会在这里或缓存清理中删除引擎构建', '在 Plinth 外手动删除构建目录', '固定使用该版本的实例无法启动',
      '重新安装或导入', 'plinth instance engine', '--follow-active', '--build',
    ]],
  ]) {
    i18n.setLanguage(lang);
    setup([engine('polystrata', 'PolyStrata', { builds: [{ version: '0.2.0', backend: 'cuda13', value: '0.2.0-cuda13' }] })]);
    engines.render();
    const section = installedSection();
    for (const part of parts) assert.ok(section.includes(part), `${lang}: ${part}`);
    assert.doesNotMatch(section, /<button|data-action=/, 'guidance is text only, no delete/switch/install action');
  }
});

test('Prepare guidance stops calling the default or first listed build active and points to real view paths', () => {
  for (const [cat, lang] of [[en, 'en'], [zh, 'zh-CN']]) {
    assert.notEqual(cat['prepare.build_active_default'], lang === 'en' ? 'Active build (default)' : '当前激活构建（默认）');
    assert.ok(cat['prepare.build_hint'].includes(lang === 'en' ? 'active build when one is set' : '有激活构建时'), lang);
    assert.ok(cat['guide.engines.body'].includes('plinth engine list'), lang);
    assert.ok(cat['guide.engines.body'].includes(lang === 'en' ? 'Specialist engines' : '部分引擎'), lang);
  }
});

test('the previous-build badge stays neutral and never promises a rollback', () => {
  assert.equal(en['engines.build_previous'], 'Previous');
  assert.equal(zh['engines.build_previous'], '上一版');
  for (const cat of [en, zh]) {
    assert.doesNotMatch(cat['engines.build_previous'], /rollback|回滚/i);
    assert.doesNotMatch(cat['engines.no_version_lock_note'], /rollback|回滚/i);
  }
});
