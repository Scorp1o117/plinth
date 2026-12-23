// 0.1.8: the Engines page list is one compact card per engine — name, state, one summary line and (when it is not
// installed) its own install button with a one-line plan. The full note, the reason the engine is in the order and the
// package list live behind the card's Details disclosure; there is no second "Install <engine>" block below the list.
// Run: node --test tools/test-engine-cards.mjs
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, writeFileSync, cpSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const js = path.join(ui, 'js');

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
globalThis.location = { hash: '#/workspace' };
globalThis.window.__TAURI__ = {
  core: { invoke: async (cmd) => (cmd === 'settings_get' ? { presets: {}, current_model: null } : {}) },
  event: { listen: async () => {} },
};

// the real modules, from a temp copy (relative imports stay intact), with both catalogs loaded
const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-engine-cards-'));
cpSync(js, dir, { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const file = (n) => new URL(`file:///${path.join(dir, n).replace(/\\/g, '/')}`);
const i18n = await import(file('i18n.js'));
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));
const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
i18n.setCatalogs({ 'zh-CN': zh, en });
i18n.setLanguage('zh-CN');
const { t } = i18n;
const store = await import(file('store.js'));
const hub = await import(file('hub.js'));
const engines = await import(file(path.join('screens', 'engines.js')));
const { S } = store;
const { H } = hub;

const REPO = 'demo/engine-cards';
const FILE = 'Qwen4-35B-A3B-Q4_K_XL.gguf';
const ENGINE = { id: 'llama_cpp', name: 'llama.cpp', note: { code: 'engine_note_llama' }, installed: true, size_mb: 0, support: { level: 'works', reasons: [] }, install_parts: [] };
const STRATA = { id: 'strata', name: 'Strata', note: { code: 'engine_note_strata' }, installed: true, size_mb: 0, support: { level: 'recommended', reasons: [] }, install_parts: [] };
const POLY = {
  id: 'polystrata', name: 'PolyStrata', note: { code: 'engine_note_polystrata' }, installed: false, size_mb: 2410,
  support: { level: 'works', reasons: [] }, ram: { need_gb: 12, free_gb: 24 },
  install_parts: [
    { name: 'control', label: 'shared control folder', bytes: 214000000, present: true },
    { name: 'engine', label: 'PolyStrata engine, CUDA 13 package (polystrata-0.7.1-cuda13.zip)', bytes: 1930000000, present: false },
    { name: 'runtime', label: 'NVIDIA runtime libraries', bytes: 480000000, present: false },
  ],
};

function setup() {
  S.instance = { state: 'stopped' };
  S.current = { repo: REPO, file: FILE, engine: 'strata' };
  S.library = [{ id: `${REPO}/${FILE}`, repo: REPO, files: [{ name: FILE, id: `${REPO}/${FILE}` }] }];
  S.cards.clear();
  S.cards.set(REPO, {
    repo: REPO, name: 'Qwen4-35B-A3B', recommended: 0, engines: ['strata', 'polystrata', 'llama_cpp'], engine_default: 'strata',
    engine_order: [
      { engine: 'strata', reason: { code: 'engine_choice_strata' } },
      { engine: 'polystrata', reason: { code: 'engine_choice_unlisted', params: { engine: 'PolyStrata' } } },
      { engine: 'llama_cpp', reason: { code: 'engine_choice_fallback' }, fallback: true },
    ],
    files: [{ name: FILE, size_gb: 18, quant: 'Q4_K_XL', verdict: { ctx: 8192, gpu_layers: 99, cpu_moe: false, level: 'smooth', vram_gb: 14, ram_gb: 4, estimate: false } }],
  });
  S.engines = [ENGINE, STRATA, POLY];
  S.engineScan = { folders: [], env: [] };
  S.foundUse = null;
  S.engineTask = null;
  S.hw = { gpus: [{ name: 'GPU', vram_gb: 16 }], ram: { total_gb: 32 } };
  S.savedGb = 0;
  H.ready = true; H.loading = true; H.benchAsked = true; H.error = null;
  viewEl.innerHTML = '';
}

/** The card markup with the disclosures taken out: what a person sees without opening Details. */
const visiblePart = (html) => html.replace(/<details[\s\S]*?<\/details>/g, '');

test('one card per engine: the name, state and one summary line; the note and the reason are behind Details', () => {
  setup();
  engines.render();
  const html = viewEl.innerHTML;
  const seen = visiblePart(html);
  assert.equal((html.match(/class="row eng-card/g) || []).length, 3, 'one card per engine, no second install block');
  assert.ok(!html.includes('id="eng-install"'), 'the separate install list is gone');
  assert.ok(html.includes(t('studio.engine_summary_strata')), 'each card carries its one-line summary');
  assert.ok(!seen.includes(t('msg.engine_note_strata')), 'the full note is not on the card face');
  assert.ok(!seen.includes(t('msg.engine_choice_unlisted', { engine: 'PolyStrata' })), 'the unlisted reason is not on the card face');
  assert.ok(!seen.includes('NVIDIA runtime libraries'), 'the package list is not on the card face');
  assert.ok(html.includes(t('msg.engine_note_strata')), 'the note is in the disclosure');
  assert.ok(html.includes(t('msg.engine_choice_unlisted', { engine: 'PolyStrata' })), 'the reason is in the disclosure');
  assert.ok(html.includes('NVIDIA runtime libraries'), 'the packages are in the disclosure');
  assert.ok(html.includes(`<summary class="t-meta">${t('hub.details')}</summary>`), 'the disclosure says Details in the current language');
  assert.ok(visiblePart(html).includes(t('studio.engine_recommended')), 'the first engine is marked recommended');
});

test('an uninstalled engine has its own install button and one plan line; installed ones do not repeat it', () => {
  setup();
  engines.render();
  const html = viewEl.innerHTML;
  assert.equal((html.match(/data-action="eng-install"/g) || []).length, 1, 'only the uninstalled engine offers Install');
  assert.match(visiblePart(html), /2 个安装包 · 2\.41 GB/, 'the plan is one line: package count and size');
});

test('the summaries stay one-liners in both languages; the notes keep the verified facts', () => {
  const keys = ['llama', 'strata', 'polystrata', 'basalt'];
  for (const k of keys) {
    const key = `studio.engine_summary_${k}`;
    assert.ok(en[key] && zh[key], `${key} exists in both catalogs`);
    assert.ok(en[key].length <= 90, `en ${key} is at most 90 characters (${en[key].length})`);
    assert.ok([...zh[key]].length <= 60, `zh ${key} is at most 60 characters (${[...zh[key]].length})`);
    assert.doesNotMatch(en[key] + zh[key], /v0\.7\.1|no version lock|不锁版本/, `${key} leaves the version facts to the note`);
  }
  assert.match(zh['msg.engine_note_basalt'], /v0\.7\.1/, 'the Basalt note keeps the verified version');
  assert.match(zh['msg.engine_note_basalt'], /同版转换器/, 'the Basalt note explains the pairing requirement');
  assert.match(en['msg.engine_note_basalt'], /v0\.7\.1/, 'the English Basalt note keeps the verified version');
  // The summary and conversion notes name the CPU conversion step and the Blackwell main card the pack needs to run.
  for (const [lang, cat] of [['en', en], ['zh-CN', zh]]) {
    assert.match(cat['studio.engine_summary_basalt'], /CPU/, `${lang} summary names the CPU conversion`);
    assert.match(cat['studio.engine_summary_basalt'], lang === 'en' ? /Blackwell main card/ : /Blackwell 主卡/, `${lang} summary names the Blackwell main card`);
    for (const key of ['msg.basalt_gguf_compat', 'msg.engine_choice_basalt_converted', 'msg.engine_note_basalt']) {
      assert.match(cat[key], /CPU/, `${lang} ${key} marks conversion as the CPU step`);
      assert.match(cat[key], lang === 'en' ? /Blackwell main card/ : /Blackwell 主卡/, `${lang} ${key} names the Blackwell main card for running`);
    }
  }
  // Conversion space separates the final pack from the temporary peak; the SC117 UD-Q4_K_XL + MTP numbers stay conditioned.
  assert.match(zh['msg.engine_note_basalt'], /SC117 UD-Q4_K_XL 文件集（含 MTP，默认 down 专家设置）/);
  assert.match(zh['msg.engine_note_basalt'], /最终包约 38\.7 GB/);
  assert.match(zh['msg.engine_note_basalt'], /写入峰值约 47\.3 GB（含约 8\.6 GB 临时文件/);
  assert.match(en['msg.engine_note_basalt'], /SC117 UD-Q4_K_XL file set with MTP and the default down-expert setting/);
  assert.match(en['msg.engine_note_basalt'], /final pack is about 38\.7 GB/);
  assert.match(en['msg.engine_note_basalt'], /writes peak at about 47\.3 GB including about 8\.6 GB of temporary files/);
  assert.doesNotMatch(zh['msg.engine_note_basalt'] + en['msg.engine_note_basalt'], /about 37 GB|37 GB/, 'the old single 37 GB conversion size is gone');
  // The stale-pack message points at checking the plan and estimated write amount before confirming; it must not
  // promise a separate final/temporary breakdown on Prepare, imply automatic conversion or fallback, or call the total
  // write the free space required.
  for (const [lang, cat] of [['zh-CN', zh], ['en', en]]) {
    const text = cat['msg.start_pack_too_old.why'];
    assert.match(text, lang === 'zh-CN' ? /确认前请在准备页查看转换计划和预计写入量/ : /review the conversion plan and the estimated write amount in Prepare before confirming/, `${lang} stale-pack message points to the conversion plan and write amount before confirming`);
    assert.match(text, lang === 'zh-CN' ? /Plinth 不会自己开始转换/ : /Plinth never starts that by itself/, `${lang} stale-pack message does not imply an automatic conversion`);
    assert.match(text, lang === 'zh-CN' ? /还装着的旧版 Basalt 上继续运行/ : /keeps running on the older Basalt build if it is installed/, `${lang} stale-pack message keeps the existing model on the old build`);
    assert.doesNotMatch(text, lang === 'zh-CN' ? /分别显示|最终包体积|临时空间峰值|所需空闲空间|自动切回|自动恢复/ : /separate temporary peak|final pack size|required free space|free space needed|automatic(?:ally)? (?:switch|restore|fall back)/i, `${lang} stale-pack message no longer misstates the Prepare page or implies fallback/free-space total`);
  }
  assert.doesNotMatch(zh['msg.start_pack_too_old.why'] + en['msg.start_pack_too_old.why'], /about 37 GB|37 GB/);
});

test('the official-import missing-parts summary keeps Basalt details out of the shared text and does not promise serving Python', () => {
  for (const [lang, cat] of [['en', en], ['zh-CN', zh]]) {
    const generic = cat['official.missing_parts'];
    assert.match(generic, /\{list\}/, `${lang} shared summary keeps the list placeholder`);
    assert.doesNotMatch(generic, /Basalt|\.basalt|Python|converter|转换器|转换/i, `${lang} shared summary contains no Basalt-specific explanation`);
    const basalt = cat['official.missing_parts_basalt'];
    assert.ok(basalt, `${lang} has the Basalt-only missing-parts text`);
    assert.match(basalt, lang === 'en' ? /existing compatible Basalt pack needs no GGUF conversion or converter/ : /已有兼容的 Basalt 包不需要 GGUF 转换或转换器/, `${lang} states only the conversion/converter exemption`);
    assert.match(basalt, lang === 'en' ? /serving Python is separate and depends on this build's environment/ : /服务 Python 另计，取决于这个版本的环境/, `${lang} keeps serving Python as a separate environment check`);
    assert.match(basalt, /uv\.lock/, `${lang} names the version lock check where it applies`);
    assert.match(basalt, lang === 'en' ? /does not guarantee it starts as it is/ : /不能保证它能直接启动/, `${lang} does not promise direct startup`);
    assert.doesNotMatch(basalt, /needs no Python|不需要 Python|runs as it is and needs no|照原样运行，不需要 Python|basalt-converter-071/i, `${lang} overclaim or old converter hint is gone`);
  }
});

test('the current-engine hero does not call a failed start “in use”', () => {
  setup();
  S.instance = { state: 'error', engine: 'strata' };
  engines.render();
  let html = viewEl.innerHTML;
  assert.ok(html.includes(t('engines.state_error')), 'a failed start says Start failed');
  assert.ok(!html.includes(`<span class="badge sage">${t('engines.running_now')}</span>`), 'a failed start is not In use');

  setup();
  S.instance = { state: 'running', engine: 'strata' };
  engines.render();
  html = viewEl.innerHTML;
  assert.ok(html.includes(t('engines.running_now')), 'the live engine is In use');

  setup();
  engines.render();
  html = viewEl.innerHTML;
  assert.ok(html.includes(t('engines.selected_for_model')), 'a stopped selected engine stays a selection');
});

test('Engines and Settings share four model-independent update rows, retry, progress and rollback', async () => {
  setup();
  const { engUpdCard, engUpdActions } = await import(file('engupd.js'));
  for (const language of ['zh-CN', 'en']) {
    i18n.setLanguage(language);
    S.engUpd = { checked_ms: Date.now(), engines: [
      { id: 'llama_cpp', installed: true, installed_version: 'b13132', latest_version: 'b12977', blocked: 'ahead', previous: { version: 'b12971' } },
      { id: 'strata', installed: true, installed_version: '0.1.77', blocked: 'offline', latest_version: '0.1.78' },
      { id: 'polystrata', installed: true, installed_version: 'poly.12', latest_version: 'poly.13', can_update: true, update_available: true },
      { id: 'basalt', installed: true, installed_version: 'v0.7.1', upstream_version: 'v0.7.3', blocked: 'converter', problem: 'raw internal failure' },
    ] };
    S.engUpdRun = { busy: false };
    engines.render();
    const card = engUpdCard('engines');
    assert.ok(card.includes('id="engines-sec-engupd"') && !card.includes('id="sec-engupd"'));
    assert.ok(engUpdCard().includes('id="sec-engupd"'));
    assert.ok(viewEl.innerHTML.includes(card));
    assert.equal(engines.actions['engupd-check'], engUpdActions['engupd-check']);
    for (const key of ['badge.ahead', 'badge.offline', 'blocked.converter', 'retry']) assert.ok(card.includes(t('engupd.' + key)));
    assert.ok(card.includes('v0.7.3') && !card.includes('raw internal failure'));
    assert.equal((card.match(/data-action="engupd-update"/g) || []).length, 1);
    assert.ok(card.includes('data-action="engupd-back"'));
    Object.assign(S.engUpd.engines[0], { blocked: null, upstream_version: 'b999999', verified_version: 'b13132', latest_version: 'b13132' });
    assert.ok(engUpdCard().includes(t('engupd.badge.compatible')));
    assert.ok(engUpdCard().includes(t('engupd.incomplete')));
    S.engUpdRun = { busy: true, engine: 'polystrata', progress: { stage: 'download', pct: 0.48 } };
    assert.match(engUpdCard(), /data-engine="polystrata"[^]*aria-valuenow="48"/);
  }
});

test('Strata 0.1.85 Control repair is not worded as an engine version update (#423)', async () => {
  setup();
  const { engUpdCard } = await import(file('engupd.js'));
  for (const [language, badge, action, update] of [
    ['en', 'Control repair available', 'Repair Control for 0.1.85', 'Update to 0.1.85'],
    ['zh-CN', '可修复 Control', '修复 0.1.85 的 Control', '更新到 0.1.85'],
  ]) {
    i18n.setLanguage(language);
    S.engUpdRun = { busy: false };
    S.engUpd = { checked_ms: Date.now(), engines: [{
      id: 'strata', installed: true, installed_version: '0.1.85', installed_backend: 'hip_rdna4',
      upstream_version: 'v0.2.35', verified_version: '0.1.85', latest_version: '0.1.85',
      update_available: true, can_update: true, control_repair: true, trust: 'github_official', download_bytes: 10_000_000,
    }] };
    const repair = engUpdCard();
    assert.ok(repair.includes(badge), repair);
    assert.ok(repair.includes(action), repair);
    assert.ok(!repair.includes(update), repair);
    assert.ok(repair.includes('data-control-repair="true"'), repair);
    assert.equal((repair.match(/data-action="engupd-update"/g) || []).length, 1, 'the explicit verified repair stays available');

    S.engUpd.engines[0].installed_version = '0.1.84';
    S.engUpd.engines[0].control_repair = false;
    const upgrade = engUpdCard();
    assert.ok(upgrade.includes(update), upgrade);
    assert.ok(!upgrade.includes(action), upgrade);

    Object.assign(S.engUpd.engines[0], { installed_version: '0.1.85', update_available: false, can_update: false });
    const healthy = engUpdCard();
    assert.ok(!healthy.includes('data-action="engupd-update"'), healthy);
    assert.ok(healthy.includes(t('engupd.badge.latest')), healthy);

    S.engUpdRun = { busy: false, last: { kind: 'update', state: 'updated', engine: 'strata', result: {
      outcome: 'updated', engine: 'strata', from: '0.1.85', to: '0.1.85',
    } } };
    const result = engUpdCard();
    assert.ok(result.includes(language === 'en' ? 'Repaired the Control companion for Strata 0.1.85' : '已修复 Strata 0.1.85 的 Control 组件'), result);
    assert.ok(!result.includes(language === 'en' ? 'Updated Strata from 0.1.85 to 0.1.85' : 'Strata 已从 0.1.85 更新到 0.1.85'), result);

    for (const key of ['repair_title', 'repair_body1', 'repair_running', 'repair_ok']) {
      const text = t(`engupd.confirm.${key}`, { engine: 'Strata', version: '0.1.85', size: '10 MB', model: 'Qwen4' });
      assert.ok(text.includes('Control'), `${language} ${key}: ${text}`);
      assert.ok(!text.includes('{'), `${language} ${key}: ${text}`);
    }
  }
});

test('Strata repair confirmation shows dynamic values as text without new elements (#431)', async () => {
  setup();
  const { engUpdConfirmBody } = await import(file('engupd.js'));
  const decode = (s) => s.replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&quot;/g, '"').replace(/&#39;/g, "'").replace(/&amp;/g, '&');
  const version = '0.1.85 <b>ordinary</b> & "quoted" \'single\'';
  for (const language of ['en', 'zh-CN']) {
    i18n.setLanguage(language);
    const body = engUpdConfirmBody({ control_repair: true, latest_version: version, download_bytes: 10_000_000 }, 'strata', null);
    const tags = [...body.matchAll(/<([a-z][\w:-]*)(?:\s[^>]*)?>/g)].map((m) => m[1]);
    assert.deepEqual(tags, ['p', 'p'], body);
    assert.ok(!body.includes('<b>ordinary</b>'), body);
    assert.ok(decode(body).includes(version), body);
    assert.ok(!body.includes('10 MB'), body);

    const withModel = engUpdConfirmBody({ control_repair: true, latest_version: version, download_bytes: 10_000_000 }, 'strata', 'Qwen4 <i>label</i>');
    assert.deepEqual([...withModel.matchAll(/<([a-z][\w:-]*)(?:\s[^>]*)?>/g)].map((m) => m[1]), ['p', 'p', 'p'], withModel);
    assert.ok(decode(withModel).includes('Qwen4 <i>label</i>'), withModel);
  }
  i18n.setLanguage('en');
  const update = engUpdConfirmBody({ control_repair: false, latest_version: '0.1.86', download_bytes: 10_000_000 }, 'strata', null);
  assert.ok(update.includes('10 MB'), update);
  assert.ok(!update.includes('engupd.confirm.repair_body1'), update);
});

test('switching either direction updates only the visible card and its progress bar', async () => {
  const { paintEngUpd } = await import(file('engupd.js'));
  const query = document.querySelector;
  const cards = ['engines','settings'].map((surface) => ({
    dataset: { updateCard: surface }, parentElement: fakeEl(), outerHTML: '', querySelector: () => null,
  }));
  try {
    for (const index of [0, 1, 0]) {
      const visible = cards[index], hidden = cards[1 - index];
      hidden.outerHTML = 'untouched';
      document.querySelector = (selector) => selector === '[data-view]:not([hidden]) [data-update-card]' ? visible : null;
      S.engUpdRun = { busy: true, engine: 'basalt', progress: { stage: 'download', pct: 0.25 } };
      assert.ok(paintEngUpd());
      assert.ok(visible.outerHTML.includes('aria-valuenow="25"'));
      assert.ok(visible.outerHTML.includes('data-update-card="' + visible.dataset.updateCard + '"'));
      assert.equal(hidden.outerHTML, 'untouched');
    }
  } finally { document.querySelector = query; }
});

test('an unlisted build stays selectable and a sample failure offers another GGUF without losing engine output', () => {
  setup();
  S.engUpd = null; S.engUpdRun = { busy: false };
  const root = 'D:/llama-b12971-bin-win-cuda-13.5-x64';
  S.engines = [{ ...ENGINE, found: [{ root, engine: 'llama_cpp', name: 'llama.cpp', version: 'b12971', backend: 'CUDA 13', size_bytes: 1000 }] },
    { ...POLY, id: 'basalt', name: 'Basalt', support: { level: 'unsupported', reasons: ['unverified'] } }];
  S.foundUse = { state: 'done', root, result: { ok: false, smoke: { kind: 'model', passed: false, model: 'sample.gguf',
    steps: [{ name: 'version', ok: true }, { name: 'ready', ok: false }], failure: 'token_embd.weight missing' } } };
  for (const language of ['zh-CN', 'en']) {
    i18n.setLanguage(language);
    engines.render();
    const html = viewEl.innerHTML;
    assert.ok(html.includes(t('engupd.sample_failed_title')));
    assert.ok(html.includes('token_embd.weight missing'));
    assert.ok(html.includes('data-pick="true"') && html.includes('data-health="true"'));
    assert.match(html, /data-action="select-engine" data-eng="basalt"\s*>/);
  }
});

test('Install asks only for an engine; an unidentified Radeon never suggests switching models (#307)', async () => {
  setup();
  const bridge = globalThis.__TAURI__;
  const { invoke } = bridge.core, { listen } = bridge.event;
  const calls = [];
  let progress, failureAt;
  const params = { engine: 'Strata', gpu: 'AMD Radeon(TM) Graphics' };
  const error = { code: 'engine_package_unknown_radeon', params, next: [{ key: 'act.open_logs', action: 'open_logs' }] };
  S.engines = [{ ...STRATA, installed: false, support: { level: 'limited', reasons: [] } }];
  try {
    bridge.event.listen = async (name, callback) => { if (name === 'task://progress') progress = callback; };
    bridge.core.invoke = async (cmd, args) => {
      if (cmd === 'engine_list') return S.engines;
      calls.push([cmd, args.req]);
      if (cmd === failureAt) throw JSON.stringify(error);
      return cmd === 'engine_install_plan' ? { confirm: { required: false } } : 'install-307';
    };
    await store.wire();
    const ultra = { repo: REPO, file: 'Qwen4-35B-A3B-Ultra.strata', engine: 'strata' };
    for (const [current, stage] of [[null, 'engine_install_plan'], [ultra, 'engine_install_plan'], [ultra, 'engine_install'], [ultra, 'progress']]) {
      S.current = current;
      S.engineTask = null;
      failureAt = stage;
      calls.length = 0;
      await engines.actions['eng-install']({ ...fakeEl(), dataset: { eng: 'strata' } });
      const expected = [['engine_install_plan', { engine: 'strata' }]];
      if (stage !== 'engine_install_plan') expected.push(['engine_install', { engine: 'strata', confirm: false }]);
      assert.deepEqual(calls, expected);
      if (stage === 'progress') progress({ payload: { kind: 'engine', task_id: 'install-307', state: 'error', error } });
      assert.equal(S.engineTask?.state, 'error');
      for (const language of ['zh-CN', 'en']) {
        i18n.setLanguage(language);
        engines.render();
        const alert = viewEl.innerHTML.split('class="alert-row eng-install-error">')[1]?.split('</div></div></div>')[0] || '';
        assert.ok(alert.includes(t('msg.engine_package_unknown_radeon.what', params).replaceAll("'", '&#39;')));
        assert.ok(alert.includes(params.gpu) && alert.includes('gfx'));
        assert.match(alert, /data-action="report-issue"/);
        assert.match(alert, /data-action="open-logs"/);
        assert.doesNotMatch(alert, /Qwen4|choose-file/);
      }
      assert.equal(S.current, current);
    }
  } finally {
    bridge.core.invoke = invoke;
    bridge.event.listen = listen;
  }
});

test('Strata RC/final desktop can_update gates the Update button and keeps latest distinct from verified (#554)', async () => {
  setup();
  const { engUpdCard } = await import(file('engupd.js'));
  const base = {
    id: 'strata', installed: true, installed_backend: 'hip_rdna4', support: 'automatic', control_repair: false,
    trust: 'github_official', download_bytes: 10_000_000, problem: null, previous: { version: '0.1.85' },
  };
  const row = (card, id = 'strata') => card.split(`<li data-engine="${id}"`)[1]?.split('</li>')[0] || '';
  for (const language of ['zh-CN', 'en']) {
    i18n.setLanguage(language);
    S.engUpdRun = { busy: false };
    // RC -> trusted final: backend can_update=true renders the Update button.
    S.engUpd = { checked_ms: Date.now(), engines: [{ ...base, installed_version: '0.1.89-rc.1', latest_version: '0.1.89', upstream_version: '0.1.89', verified_version: '0.1.89', update_available: true, can_update: true, blocked: null }] };
    let r = row(engUpdCard());
    assert.ok(r.includes('data-action="engupd-update"') && r.includes('data-can-update="true"'), r);
    assert.ok(r.includes(t('engupd.action.update', { version: '0.1.89', size: '10 MB' })), r);
    assert.ok(r.includes('0.1.89') && !r.includes(t('engupd.blocked.ahead')), r);
    // Final -> candidate RC: backend blocked=ahead/can_update=false renders no Update button.
    S.engUpd = { checked_ms: Date.now(), engines: [{ ...base, installed_version: '0.1.89', latest_version: '0.1.89-rc.1', upstream_version: '0.1.89-rc.1', verified_version: '0.1.89-rc.1', update_available: false, can_update: false, blocked: 'ahead' }] };
    r = row(engUpdCard());
    assert.ok(!r.includes('data-action="engupd-update"') && r.includes('data-can-update="false"'), r);
    assert.ok(r.includes(t('engupd.badge.ahead')) && r.includes(t('engupd.blocked.ahead')), r);
    // Same-version companion repair still shows the repair action.
    S.engUpd = { checked_ms: Date.now(), engines: [{ ...base, installed_version: '0.1.89', latest_version: '0.1.89', upstream_version: '0.1.89', verified_version: '0.1.89', update_available: true, can_update: true, control_repair: true, blocked: null }] };
    r = row(engUpdCard());
    assert.ok(r.includes('data-action="engupd-update"') && r.includes('data-control-repair="true"'), r);
    assert.ok(r.includes(t('engupd.action.repair_nosize', { version: '0.1.89' })), r);
    // Unknown version, offline cache and untrusted latest stay blocked with no Update button.
    for (const [blocked, trusted, verified] of [['unknown_version', 'github_official', '0.1.89'], ['offline', 'github_official', '0.1.89'], ['mirror_only', 'mirror_only', null]]) {
      S.engUpd = { checked_ms: Date.now(), engines: [{ ...base, installed_version: '0.1.89-rc.1', latest_version: '0.1.89', upstream_version: '0.1.89', verified_version: verified, update_available: true, can_update: false, blocked, trust: trusted }] };
      r = row(engUpdCard());
      assert.ok(!r.includes('data-action="engupd-update"') && r.includes('data-can-update="false"'), `${blocked}: ${r}`);
      assert.ok(r.includes(t(`engupd.blocked.${blocked}`)), `${blocked}: ${r}`);
      if (!verified) assert.ok(!r.includes(t('engupd.verified', { version: '0.1.89' })), `untrusted latest is not shown as verified: ${r}`);
    }
  }
});

test('a failed engine check shows a fixed bilingual retry hint without raw error details (#551)', async () => {
  setup();
  const { engUpdCard } = await import(file('engupd.js'));
  const rawSensitive = 'GitHub could not be reached: https://user:secret@mirror.example/private/path?token=abc /home/alice/.config/plinth C:\Users\alice\AppData\plinth';
  const hostile = 'remote said <img src=x onerror=alert(1)> & https://mirror.example/leak token=abc';
  const engineRow = (card, id) => card.split(`<li data-engine="${id}"`)[1]?.split('</li>')[0] || '';
  for (const language of ['zh-CN', 'en']) {
    i18n.setLanguage(language);
    S.engUpdRun = { busy: false };
    const fixed = t('engupd.problem');
    assert.ok(fixed && !fixed.includes('{detail}') && !fixed.includes('{'), `${language} fixed hint has no detail placeholder: ${fixed}`);
    assert.notEqual(fixed, t('engupd.retry_hint'), `${language} fixed hint does not blame the network`);
    S.engUpd = { checked_ms: Date.now(), engines: [
      { id: 'strata', installed: true, installed_version: '0.1.85', installed_backend: 'hip_rdna4', problem: rawSensitive, previous: { version: '0.1.83' } },
      { id: 'basalt', installed: true, installed_version: 'v0.7.1', blocked: 'converter', problem: hostile },
      { id: 'polystrata', installed: true, installed_version: 'poly.12', problem: hostile },
    ] };
    const card = engUpdCard();
    const strata = engineRow(card, 'strata');
    assert.ok(strata.includes(t('engupd.badge.unknown')), card);
    assert.ok(strata.includes(fixed), card);
    assert.ok(strata.includes('data-action="engupd-check"'), `${language} retry action remains: ${strata}`);
    for (const raw of ['GitHub could not be reached', 'user:secret', 'mirror.example', 'private/path', 'token=abc', '/home/alice', 'C:\Users\alice', rawSensitive]) {
      assert.ok(!strata.includes(raw), `${language} raw problem detail leaked (${raw}): ${strata}`);
    }
    assert.ok(strata.includes(t('engupd.action.back', { version: '0.1.83' })), card);
    const basalt = engineRow(card, 'basalt');
    assert.ok(basalt.includes(t('engupd.blocked.converter')), card);
    assert.ok(!basalt.includes('remote said') && !basalt.includes('mirror.example'), card);
    const polystrata = engineRow(card, 'polystrata');
    assert.ok(polystrata.includes(fixed), card);
    assert.ok(polystrata.includes('data-action="engupd-check"'), polystrata);
    assert.ok(!polystrata.includes('<img') && !polystrata.includes('mirror.example') && !polystrata.includes('token=abc'), polystrata);
    // Network failures also show only the fixed hint, never the raw hostname/URL/path.
    S.engUpd.engines = [{ id: 'strata', installed: true, installed_version: '0.1.85', installed_backend: 'hip_rdna4', problem: 'GitHub could not be reached: api.github.com did not answer (https://api.github.com/repos/Niko1221/Strata /tmp/cache)' }];
    const net = engineRow(engUpdCard(), 'strata');
    assert.ok(net.includes(fixed), net);
    assert.ok(net.includes('data-action="engupd-check"'), net);
    for (const raw of ['api.github.com', 'https://', '/tmp/cache', 'GitHub could not be reached']) assert.ok(!net.includes(raw), `${language} raw network detail leaked (${raw}): ${net}`);
  }
});
