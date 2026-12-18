// Item 429 step B, desktop UI without WebView2: the Prepare page's explicit PLE controls, cancelling changes nothing,
// confirming sends the selected file to the existing settings command, clearing restores the model's own choice, and
// both catalogs explain the choice, its cancellation, consequences and fix. Run: node --test tools/test-ple-explicit-429.mjs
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
globalThis.matchMedia = () => ({ matches: false });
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
globalThis.CSS = { escape: (s) => String(s) };

function fakeEl(extra = {}) {
  const closeHandlers = [];
  const node = {
    classList: { add() {}, remove() {}, contains: () => false, toggle() {} },
    style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0, open: false, returnValue: '',
    append() {}, remove() {}, addEventListener(ev, fn) { if (ev === 'close') closeHandlers.push(fn); },
    setAttribute() {}, getAttribute: () => null, removeAttribute() {},
    querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
    focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {}, close(v) { node.open = false; if (v !== undefined) node.returnValue = v; }, innerHTML: '',
    ...extra,
  };
  Object.defineProperty(node, 'textContent', { get() { return String(node.innerHTML || '').replace(/<[^>]*>/g, ' ').replace(/\s+/g, ' ').trim(); }, set(v) { node.innerHTML = String(v); }, configurable: true });
  node._close = () => { for (const fn of closeHandlers.splice(0)) fn(); };
  return node;
}

const toasts = [];
const toastHost = fakeEl({ id: 'toasts' });
toastHost.append = (el) => { toasts.push(el); };
const prepareEl = fakeEl();
const confirmDlg = fakeEl();
confirmDlg.innerHTML = 'confirm dialog';
const confirmParts = { '#dc-t': fakeEl(), '#dc-body': fakeEl(), '#dc-ok': fakeEl(), '#dc-cancel': fakeEl() };
let confirmAnswer = false;
confirmDlg.showModal = () => {
  confirmDlg.open = true;
  queueMicrotask(() => {
    confirmDlg.returnValue = confirmAnswer ? 'ok' : '';
    confirmDlg.open = false;
    confirmDlg._close();
  });
};
globalThis.document = {
  documentElement: { lang: 'en', dataset: {}, style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener() {}, querySelectorAll: () => [], createElement: () => fakeEl(), body: fakeEl(), getElementById: () => null,
  querySelector: (s) => {
    if (s === '#toasts') return toastHost;
    if (s === '#dlg-confirm') return confirmDlg;
    if (s in confirmParts) return confirmParts[s];
    if (s === '[data-view=prepare]') return prepareEl;
    return fakeEl();
  },
};
globalThis.location = { hash: '' };

const clone = (v) => structuredClone(v);
const ROOT = 'D:/Plinth';
const REPO = 'acme/qwen4';
const FILE = 'set-00001-of-00002.gguf';
const MODEL_ID = 'acme/qwen4/main/set-00001-of-00002.gguf';
const PICKED = 'D:/Plinth/models/acme/qwen4/main/Alt-PLE.gguf';
let calls = [];
let pickResult = null;
let planCalls = 0;
const bridge = async (cmd, args) => {
  const req = args?.req;
  calls.push([cmd, req]);
  if (cmd === 'prepare_plan') {
    planCalls += 1;
    return {
      id: `plan-${planCalls}`, repo: req.repo, file: req.file, engine: req.engine, ok: true, problems: [],
      downloads: [], download_gb: 0, reuse_gb: 1, disk_needed_gb: 1, free_gb: 100, library_root: ROOT,
      engine_install: { needed: false, label: req.engine, size_mb: 0 },
      q4: { steps: ['Give Strata Alt-PLE.gguf as its PLE table (--ple-gguf)'], inputs: { id: 'ab', hashed: true }, warnings: [], problems: [], notices: [], ple_table: PICKED },
      steps: [],
    };
  }
  if (cmd === 'pick_ple_file') return pickResult;
  if (cmd === 'model_settings_set') return { ok: true };
  if (cmd === 'settings_get') return { library_root: ROOT, current_model: { repo: REPO, file: FILE, engine: 'strata', library_id: MODEL_ID }, library_files: {}, presets: {} };
  if (cmd === 'settings_set') return { ...req?.patch };
  return {};
};
globalThis.__TAURI__ = { event: { listen: async () => () => {} }, core: { invoke: bridge } };

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-ple-explicit-429-'));
cpSync(js, dir, { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const url = (n) => new URL('file:///' + path.join(dir, n).split(String.fromCharCode(92)).join('/'));
const I = await import(url('i18n.js'));
I.setCatalogs({
  en: JSON.parse(readFileSync(path.join(i18nDir, 'en.json'), 'utf8')),
  'zh-CN': JSON.parse(readFileSync(path.join(i18nDir, 'zh-CN.json'), 'utf8')),
});
I.setLanguage('en');
const store = await import(url('store.js'));
const prepare = await import(url('screens/prepare.js'));
const { S } = store;

const card = {
  repo: REPO, name: 'Qwen4 Split', engines: ['strata'], engine_default: 'strata', recommended: 0, offline: false, engine_order: [],
  files: [{ name: FILE, quant: 'Q4_K_XL', size_gb: 10, split: 2, verdict: { level: 'slow', engine: 'strata' } }],
};
function reset() {
  prepare.invalidatePlan();
  calls = [];
  planCalls = 0;
  pickResult = null;
  confirmAnswer = false;
  toasts.length = 0;
  S.cards.clear();
  S.cards.set(REPO, clone(card));
  S.library = [{ id: REPO + '@main', repo: REPO, path: ROOT + '/models/acme/qwen4', files: [{ name: FILE, id: MODEL_ID, kind: 'model' }] }];
  S.current = { repo: REPO, file: FILE, engine: 'strata', library_id: MODEL_ID };
  S.settings = { library_root: ROOT, current_model: S.current };
  S.instance = { state: 'stopped' };
  S.hw = { volumes: [] };
  S.downloads.clear(); S.history = null;
  S.run = null; S.planRead = null;
  prepareEl.innerHTML = '';
  confirmAnswer = false;
}

const settingsCalls = () => calls.filter(([cmd]) => cmd === 'model_settings_set').map(([, req]) => req);
const toastTexts = () => toasts.map((t) => t.textContent);

test('the Prepare page offers explicit choose and clear controls with both languages explaining choice and cancellation', async () => {
  reset();
  await prepare.render();
  assert.match(prepareEl.innerHTML, /data-action="prep-choose-ple"/);
  assert.match(prepareEl.innerHTML, /data-action="prep-clear-ple"/);
  assert.match(prepareEl.innerHTML, /ple-429-help/);
  for (const lang of ['en', 'zh-CN']) {
    I.setLanguage(lang);
    const help = I.t('prepare.ple_help');
    assert.ok(I.hasKey('prepare.ple_choose_title') && I.hasKey('prepare.ple_choose_confirm') && I.hasKey('prepare.ple_choose_ok'));
    assert.ok(I.hasKey('prepare.ple_clear_title') && I.hasKey('prepare.ple_clear_confirm') && I.hasKey('prepare.ple_choice_cancelled'));
    assert.ok(help.includes(lang === 'en' ? 'Nothing is copied' : '不会复制'), help);
    assert.ok(help.includes(lang === 'en' ? 'cancel' : '取消') || I.t('prepare.ple_choice_cancelled').includes(lang === 'en' ? 'Nothing' : '没有'), help);
  }
  I.setLanguage('en');
});

test('cancelling the picker or the confirmation changes nothing and writes no setting', async () => {
  reset();
  await prepare.render();
  // picker cancelled
  pickResult = null;
  await prepare.actions['prep-choose-ple']();
  assert.equal(settingsCalls().length, 0, 'no settings write when the file dialog is cancelled');
  assert.ok(toastTexts().some((m) => /No PLE file was chosen/.test(m)), toastTexts().join('\n'));
  // file chosen, confirmation cancelled
  pickResult = PICKED;
  confirmAnswer = false;
  calls.length = 0; toasts.length = 0;
  await prepare.actions['prep-choose-ple']();
  assert.equal(settingsCalls().length, 0, 'no settings write when the confirmation is cancelled');
  assert.ok(toastTexts().some((m) => /No PLE file was chosen/.test(m)), toastTexts().join('\n'));
});

test('confirming the choice saves the selected path through the existing settings command and replans; clear resets it', async () => {
  reset();
  await prepare.render();
  const beforePlanCalls = planCalls;
  pickResult = PICKED;
  confirmAnswer = true;
  await prepare.actions['prep-choose-ple']();
  const saved = settingsCalls();
  assert.equal(saved.length, 1, calls.map(([c]) => c).join(','));
  assert.deepEqual(saved[0], { model: MODEL_ID, ple_gguf: PICKED });
  await new Promise((r) => setImmediate(r));
  assert.ok(planCalls > beforePlanCalls, 'the plan is remade after a confirmed choice');
  assert.ok(confirmParts['#dc-body'].innerHTML.length > 0, 'the confirmation explains what will happen');
  assert.match(confirmParts['#dc-body'].innerHTML, /--ple-gguf|PLE/);

  calls.length = 0; toasts.length = 0;
  confirmAnswer = false;
  await prepare.actions['prep-clear-ple']();
  assert.equal(settingsCalls().length, 0, 'clearing can be cancelled');
  confirmAnswer = true;
  await prepare.actions['prep-clear-ple']();
  assert.deepEqual(settingsCalls(), [{ model: MODEL_ID, ple_gguf: null }]);
});

test('both catalogs explain why an unproven pairing keeps the original shard refusal and never invent a 498-row rule', () => {
  for (const lang of ['en', 'zh-CN']) {
    I.setLanguage(lang);
    const none = I.msgText({ code: 'shard_missing', params: { expected: 2, missing: 'set-00002-of-00002.gguf', renamed: '' } });
    const reason = I.msgText({ code: 'shard_missing', params: { expected: 2, missing: 'set-00002-of-00002.gguf', renamed: '', ple_reason: 'split_proof' } });
    assert.notEqual(reason, none, 'the reason explains why the chosen PLE was not paired');
    assert.ok(reason.includes(lang === 'en' ? 'prove' : '证明'), reason);
    assert.ok(!reason.includes('498'), 'the catalogs do not invent a 498-row explanation');
    assert.ok(I.hasKey('msg.strata_ple_outside_library.what') && I.hasKey('msg.strata_ple_outside_library.why'));
  }
  I.setLanguage('en');
});
