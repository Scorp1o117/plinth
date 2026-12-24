// Targeted synthetic IME cross-round test for the verified 84e27f1e chat.js copy.
// It reuses the previous-round fixture and real compose.js, with real chat.js
// handlers over a fake DOM and an in-memory synthetic Tauri bridge. No WebView,
// real IPC, network, credentials, settings, models, engines or user data.
//
// No cleanup is performed: the copied modules live in this run's exclusive tmp
// directory so failure evidence is preserved.
import assert from 'node:assert/strict';
import { cpSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const js = path.join(ui, 'js');

const timers = [];
globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: true });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setTimeout = (fn, ms) => { const id = timers.length + 1; timers.push({ id, fn, ms }); return id; };
globalThis.clearTimeout = () => {};
globalThis.MutationObserver = class { observe() {} disconnect() {} };
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.HTMLDialogElement = class {};
const fakeEl = () => ({
  classList: { add() {}, remove() {}, contains: () => false },
  style: { setProperty() {} },
  dataset: {}, children: [], offsetWidth: 0, hidden: false,
  append() {}, remove() {}, replaceChildren() {},
  animate: () => ({ finished: Promise.resolve() }),
  addEventListener() {}, setAttribute() {}, getAttribute: () => null,
  querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
});
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } },
  hidden: false, addEventListener() {},
  querySelector: () => null, querySelectorAll: () => [],
  createElement: () => fakeEl(), body: fakeEl(),
};

const calls = [];
const listeners = {};
let handler = async () => { throw new Error('unexpected bridge call'); };
globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args?.req;
      calls.push([cmd, req === undefined ? undefined : structuredClone(req)]);
      if (cmd === 'byok_get_turn_version') assert.deepEqual(args, {}, 'byok_get_turn_version must carry no request fields');
      return handler(cmd, req);
    },
  },
  event: { listen: async (name, fn) => { listeners[name] = (payload) => fn({ payload }); } },
};

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-byok-ime-toggle-'));
for (const file of ['motion.js', 'util.js', 'routes.js', 'i18n.js', 'api.js', 'store.js', 'downloadreg.js', 'libroot.js', 'chat-context.js', 'attachments.js', 'service-discovery.mjs', 'compose.js']) {
  writeFileSync(path.join(dir, file), readFileSync(path.join(js, file)));
}
cpSync(path.join(js, 'screens'), path.join(dir, 'screens'), { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const compose = await import(pathToFileURL(path.join(dir, 'compose.js')).href);
const store = await import(pathToFileURL(path.join(dir, 'store.js')).href);
const chat = await import(pathToFileURL(path.join(dir, 'screens/chat.js')).href);
const i18n = await import(pathToFileURL(path.join(dir, 'i18n.js')).href);
const { S } = store;
const { actions } = chat;
const en = JSON.parse(readFileSync(path.join(ui, 'i18n', 'en.json'), 'utf8'));
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n', 'zh-CN.json'), 'utf8'));
i18n.setCatalogs({ 'zh-CN': zh, en });
await store.wire();

const REMINDER_KEY = 'chat.byok_cancelled_after_uncertain';
const flush = async (n = 8) => { for (let i = 0; i < n; i++) await new Promise((r) => setImmediate(r)); };
const profile = { keyRef: 'ref-ime-toggle-late', baseUrl: 'https://ime-toggle.invalid/v1', model: 'Model-IME-Toggle' };
const localHistory = { role: 'user', content: 'LOCAL-HISTORY-MUST-STAY-OUTSIDE', done: true };
const localDraft = 'LOCAL-DRAFT-MUST-STAY-OUTSIDE';
const round1Ask = '第一轮问题\n中文😼 line';
const round1Answer = '第一轮回答 中文😼';
const oldDraft = '旧草稿\nOld line';
const composingValue = '中文组字中 zh';
const finalImeValue = '中文字符完成 😼\n末行 final';

const expectedComposed = (draft) =>
  `Previous round (selected Q&A)\nUser:\n${round1Ask}\nAssistant:\n${round1Answer}\nCurrent message (round 2):\n${draft}`;

function decodeHtml(s) {
  return s.replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&quot;/g, '"').replace(/&#39;/g, "'").replace(/&amp;/g, '&');
}

function compositionInput() {
  const ev = new Event('input', { bubbles: true });
  try { Object.defineProperty(ev, 'isComposing', { value: true }); } catch {}
  return ev;
}

function installView() {
  const view = fakeEl();
  let html = '';
  let box = null;
  let button = null;
  let checkbox = null;
  let previewButton = null;
  let previewNode = null;
  Object.defineProperty(view, 'innerHTML', {
    get: () => html,
    set: (value) => {
      html = String(value);
      box = html.includes('id="byok-text"') ? new EventTarget() : null;
      if (box) compose.watchInput(box, () => {});
      if (html.includes('id="byok-review"')) {
        const self = new EventTarget();
        self.click = () => self.dispatchEvent(new Event('click'));
        button = self;
      } else button = null;
      if (html.includes('id="byok-use-previous"')) {
        const self = new EventTarget();
        self.checked = html.includes('id="byok-use-previous" checked');
        checkbox = self;
      } else checkbox = null;
      if (html.includes('id="byok-round-preview"')) {
        const self = new EventTarget();
        self.click = () => self.dispatchEvent(new Event('click'));
        previewButton = self;
      } else previewButton = null;
      previewNode = html.includes('id="byok-round-preview-text"')
        ? { remove() { html = html.replace(/<pre[^>]*id="byok-round-preview-text"[\s\S]*?<\/pre>/, ''); } }
        : null;
    },
  });
  document.querySelector = (sel) => ({
    '[data-view=chat]': view,
    '#byok-text': box,
    '#byok-review': button,
    '#byok-use-previous': checkbox,
    '#byok-round-preview': previewButton,
    '#byok-round-preview-text': previewNode,
  })[sel] || null;
  return {
    view,
    get html() { return html; },
    get box() { return box; },
    get button() { return button; },
    get checkbox() { return checkbox; },
    get previewButton() { return previewButton; },
  };
}

function resetFixture() {
  handler = async () => { throw new Error('unexpected bridge call'); };
  chat.destroy();
  chat.clearChat();
  calls.length = 0;
  S.chat = {
    messages: [{ ...localHistory }],
    busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null,
  };
  S.instance = { state: 'stopped' };
  S.settings = { chat: {} };
  chat.onInput({ target: { id: 'chat-in', value: localDraft } });
}

async function openPreview(lang, nextHandler) {
  handler = nextHandler;
  i18n.setLanguage(lang);
  const active = installView();
  await actions['chat-local']();
  await actions['chat-byok']();
  await flush();
  return active;
}

function typeInBox(active, value) {
  active.box.value = value;
  active.box.dispatchEvent(new Event('input', { bubbles: true }));
}

function togglePrevious(active, checked) {
  assert.ok(active.checkbox, 'previous-round checkbox should be rendered');
  active.checkbox.checked = checked;
  active.checkbox.dispatchEvent(new Event('change', { bubbles: true }));
}

function previewText(active) {
  const match = active.html.match(/id="byok-round-preview-text"[^>]*>([\s\S]*?)<\/pre>/);
  return match ? decodeHtml(match[1]) : null;
}

function createRoundHandler() {
  const usedVersions = new Set();
  let versionSeq = 0;
  let lastVersion = null;
  const state = {
    nextTicket: 0,
    versions: [],
    prepared: [],
    reviews: [],
    cancels: [],
    reviewImpl: null,
    cancelImpl: null,
  };
  state.handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
    if (cmd === 'byok_get_turn_version') {
      assert.equal(req, undefined, 'version read carries no request fields');
      versionSeq += 1;
      lastVersion = `opaque-version-${versionSeq}`;
      state.versions.push(lastVersion);
      return lastVersion;
    }
    if (cmd === 'byok_prepare_turn') {
      assert.deepEqual(Object.keys(req).sort(), ['expectedVersion', 'keyRef', 'text'], 'prepare request carries exact keyRef, text, expectedVersion fields');
      assert.equal(req.expectedVersion, lastVersion, 'prepare must use the immediately preceding per-transaction version');
      assert.equal(usedVersions.has(req.expectedVersion), false, 'opaque version is single-use per transaction');
      usedVersions.add(req.expectedVersion);
      state.nextTicket += 1;
      const ticket = `ticket-${state.nextTicket}`;
      state.prepared.push({ ticket, keyRef: req.keyRef, text: req.text, expectedVersion: req.expectedVersion });
      return ticket;
    }
    if (cmd === 'byok_review_turn') {
      state.reviews.push(req.id);
      return state.reviewImpl(req.id);
    }
    if (cmd === 'byok_cancel_turn') {
      state.cancels.push(req.id);
      return state.cancelImpl(req.id);
    }
    if (cmd === 'settings_get') return {};
    throw new Error(`unexpected bridge call ${cmd}`);
  };
  state.reviewImpl = () => 'reply';
  state.cancelImpl = async () => false;
  return state;
}

function noSendOrSettings() {
  assert.equal(calls.some(([cmd]) => cmd === 'chat_send' || cmd === 'set_settings'), false,
    'synthetic bridge must not receive local chat_send or set_settings');
}

async function runImeToggleScenario(lang, direction, lateKind) {
  resetFixture();
  const state = createRoundHandler();
  let oldReview = null;
  let newReview = null;
  state.reviewImpl = (id) => {
    if (id === 'ticket-1') return round1Answer;
    if (id === 'ticket-2') return new Promise((resolve, reject) => { oldReview = { resolve, reject }; });
    if (id === 'ticket-3') return new Promise((resolve, reject) => { newReview = { resolve, reject }; });
    throw new Error(`unexpected review ${id}`);
  };
  state.cancelImpl = async () => false;
  const active = await openPreview(lang, state.handler);
  const catalog = lang === 'en' ? en : zh;
  const context = `${lang}/${direction}/${lateKind}`;

  // Reuse the same completed previous-round fixture.
  typeInBox(active, round1Ask);
  active.button.click();
  await flush();
  assert.equal(state.prepared.length, 1, `${context}: round 1 prepare once`);
  assert.equal(state.prepared[0].text, round1Ask, `${context}: round 1 exact UTF-8/LF text`);
  assert.deepEqual(state.versions, ['opaque-version-1'], `${context}: round 1 review reads one opaque version`);
  assert.equal(state.prepared[0].expectedVersion, 'opaque-version-1');
  assert.deepEqual(state.reviews, ['ticket-1']);
  assert.equal(active.html.includes(round1Answer), true);
  assert.ok(active.checkbox, `${context}: previous-round checkbox offered`);

  typeInBox(active, oldDraft);
  let oldPreview = null;
  if (direction === 'off-to-on') {
    assert.equal(active.checkbox.checked, false, `${context}: initial only-current selection`);
    active.previewButton.click();
    oldPreview = previewText(active);
    assert.equal(oldPreview, oldDraft, `${context}: initial only-current preview exact old draft`);
  } else {
    togglePrevious(active, true);
    assert.equal(active.checkbox.checked, true, `${context}: initial include-previous selection`);
    active.previewButton.click();
    oldPreview = previewText(active);
    assert.equal(oldPreview, expectedComposed(oldDraft), `${context}: initial composed preview exact old draft`);
  }
  assert.equal(oldPreview.includes('\r'), false);
  assert.equal(oldPreview.includes('LOCAL-'), false);

  // Start old confirmation, then Stop before handoff: ordinary definitely-unsent state.
  active.button.click();
  await flush();
  assert.equal(state.prepared.length, 2, `${context}: old confirmation prepare once`);
  assert.equal(state.prepared[1].ticket, 'ticket-2');
  assert.equal(state.prepared[1].text, oldPreview, `${context}: old prepare matches old shown preview`);
  assert.deepEqual(state.versions, ['opaque-version-1', 'opaque-version-2'], `${context}: old confirmation reads a fresh opaque version`);
  assert.equal(state.prepared[1].expectedVersion, 'opaque-version-2');
  assert.equal(active.html.includes(catalog['chat.turn_wait']), true);
  assert.equal(typeof oldReview?.resolve, 'function', `${context}: old review pending`);
  active.button.click();
  await flush();
  assert.deepEqual(state.cancels, ['ticket-2'], `${context}: Stop cancels old ticket once`);
  assert.equal(active.html.includes(catalog['chat.turn_cancelled']), true, `${context}: definitely-unsent copy shown`);
  assert.equal(active.html.includes(catalog['chat.turn_stopped']), false);
  assert.equal(active.html.includes(catalog[REMINDER_KEY]), false);
  assert.equal(previewText(active), oldPreview, `${context}: old preview still displayed after Stop`);

  // Begin a Chinese composition; its in-progress input is not committed.
  const box = active.box;
  const callsBeforeComposition = calls.length;
  box.dispatchEvent(new Event('compositionstart', { bubbles: true }));
  box.value = composingValue;
  box.dispatchEvent(compositionInput());
  assert.equal(active.box, box, `${context}: composing input must not redraw`);
  assert.equal(previewText(active), oldPreview, `${context}: unfinished composition does not commit or replace preview yet`);
  assert.equal(calls.length, callsBeforeComposition);
  assert.deepEqual(state.prepared.map((p) => p.ticket), ['ticket-1', 'ticket-2']);
  assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2']);
  assert.deepEqual(state.cancels, ['ticket-2']);

  // Toggle include-previous while the composition is still open.
  const targetChecked = direction === 'off-to-on';
  active.checkbox.checked = targetChecked;
  active.checkbox.dispatchEvent(new Event('change', { bubbles: true }));
  assert.equal(active.box, box, `${context}: toggle while composing must not redraw or destroy the textarea`);
  assert.equal(active.box.value, composingValue, `${context}: in-progress composition text must stay in the same box`);
  assert.equal(active.checkbox.checked, targetChecked);
  assert.equal(previewText(active), null, `${context}: toggling context while composing must invalidate/remove old preview`);
  assert.equal(calls.length, callsBeforeComposition, `${context}: toggle while composing makes no bridge calls`);
  assert.deepEqual(state.prepared.map((p) => p.ticket), ['ticket-1', 'ticket-2']);
  assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2']);
  assert.deepEqual(state.cancels, ['ticket-2']);

  // Old confirmation arrives late while the composition is still open.
  // It must not redraw the active composition or pollute the new round.
  if (lateKind === 'resolve') oldReview.resolve('LATE OLD ANSWER MUST NOT LEAK');
  else oldReview.reject('byok_cancelled');
  await flush();
  assert.equal(calls.length, callsBeforeComposition, `${context}: late old confirmation makes no bridge calls`);
  assert.deepEqual(state.prepared.map((p) => p.ticket), ['ticket-1', 'ticket-2']);
  assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2']);
  assert.deepEqual(state.cancels, ['ticket-2']);
  assert.equal(active.box, box, `${context}: late old confirmation must not redraw active composition or replace textarea`);
  assert.equal(active.box.value, composingValue, `${context}: late old confirmation must not overwrite in-progress composition`);
  assert.equal(previewText(active), null, `${context}: old preview stays invalidated after late old confirmation`);
  assert.equal(active.html.includes('LATE OLD ANSWER MUST NOT LEAK'), false);
  assert.equal(active.html.includes(catalog[REMINDER_KEY]), false);
  assert.equal(active.html.includes(catalog['chat.turn_cancelled']), true, `${context}: definitely-unsent status remains without old pollution`);

  // Finish the composition; it commits the final Chinese text once, still without any prepare/review.
  box.value = finalImeValue;
  box.dispatchEvent(new Event('compositionend', { bubbles: true }));
  box.dispatchEvent(new Event('input', { bubbles: true }));
  await flush();
  assert.equal(active.box, box, `${context}: finishing composition must not redraw`);
  assert.equal(active.box.value, finalImeValue, `${context}: final composition text remains in box`);
  assert.equal(previewText(active), null, `${context}: old preview remains invalidated until explicit fresh preview`);
  assert.equal(calls.length, callsBeforeComposition, `${context}: compositionend/input make no bridge calls or implicit prepare/review`);
  assert.deepEqual(state.prepared.map((p) => p.ticket), ['ticket-1', 'ticket-2']);
  assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2']);
  assert.deepEqual(state.cancels, ['ticket-2']);

  // Explicit fresh preview is required and must use the final UTF-8 text and current selection.
  const expectedNewPreview = direction === 'off-to-on' ? expectedComposed(finalImeValue) : finalImeValue;
  active.previewButton.click();
  assert.equal(calls.length, callsBeforeComposition, `${context}: explicit preview makes no bridge calls`);
  assert.deepEqual(state.prepared.map((p) => p.ticket), ['ticket-1', 'ticket-2']);
  const newPreview = previewText(active);
  assert.equal(newPreview, expectedNewPreview, `${context}: explicit preview exact final text and selection`);
  assert.equal(newPreview.includes(oldDraft), false, `${context}: old draft absent from new preview`);
  assert.equal(newPreview.includes(composingValue), false, `${context}: uncommitted composition text absent from new preview`);
  assert.equal(newPreview.includes('\r'), false, `${context}: final preview has LF only`);
  assert.equal(Buffer.from(newPreview, 'utf8').toString('utf8'), newPreview, `${context}: preview UTF-8 round-trips exactly`);
  assert.equal(active.checkbox.checked, targetChecked);

  // New explicit confirmation gets a distinct ticket and the exact new preview bytes.
  active.button.click();
  await flush();
  assert.equal(state.prepared.length, 3, `${context}: new confirmation prepare once`);
  assert.equal(state.prepared[2].ticket, 'ticket-3');
  assert.notEqual(state.prepared[2].ticket, state.prepared[1].ticket, `${context}: old/new tickets differ`);
  assert.equal(state.prepared[2].text, expectedNewPreview, `${context}: new prepare exact final text`);
  assert.deepEqual(state.versions, ['opaque-version-1', 'opaque-version-2', 'opaque-version-3'], `${context}: new confirmation reads a fresh opaque version`);
  assert.equal(state.prepared[2].expectedVersion, 'opaque-version-3');
  assert.equal(Buffer.compare(Buffer.from(state.prepared[2].text, 'utf8'), Buffer.from(expectedNewPreview, 'utf8')), 0,
    `${context}: new prepare exact UTF-8 bytes`);
  assert.equal(state.prepared[2].text.includes('\n'), true);
  assert.equal(state.prepared[2].text.includes('\r'), false);
  assert.equal(state.prepared[2].text.includes('😼'), true);
  assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2', 'ticket-3']);
  assert.deepEqual(state.cancels, ['ticket-2']);
  assert.equal(typeof newReview?.resolve, 'function', `${context}: new review pending`);
  assert.equal(active.html.includes(catalog['chat.turn_wait']), true);
  assert.equal(active.box.value, finalImeValue);
  assert.equal(active.html.includes('LATE OLD ANSWER MUST NOT LEAK'), false);
  assert.equal(active.html.includes(oldDraft), false);
  assert.equal(active.html.includes(composingValue), false);

  // Only the new confirmation answer may appear; no implicit retry/prepare.
  newReview.resolve('NEW IME ANSWER 中文😼');
  await flush();
  assert.equal(active.html.includes('NEW IME ANSWER 中文😼'), true);
  assert.equal(active.html.includes('LATE OLD ANSWER MUST NOT LEAK'), false);
  assert.deepEqual(state.prepared.map((p) => p.ticket), ['ticket-1', 'ticket-2', 'ticket-3']);
  assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2', 'ticket-3']);
  assert.deepEqual(state.cancels, ['ticket-2']);
  const afterComplete = calls.length;
  await flush(10);
  assert.equal(calls.length, afterComplete, `${context}: no automatic retry after completion`);
  assert.equal(state.prepared.length, 3);
  assert.equal(state.reviews.length, 3);
  assert.equal(state.cancels.length, 1);
  noSendOrSettings();
  assert.equal(chat.draftText(), localDraft);
  assert.deepEqual(S.chat.messages, [localHistory]);
}

for (const direction of ['off-to-on', 'on-to-off']) {
  for (const lateKind of ['reject', 'resolve']) {
    for (const lang of ['en', 'zh-CN']) {
      test(`IME cross-round ${direction} (${lang}, late ${lateKind}): Stop before handoff, toggle include-previous during Chinese composition, late old confirmation, finish and reconfirm`, async () => {
        await runImeToggleScenario(lang, direction, lateKind);
      });
    }
  }
}
