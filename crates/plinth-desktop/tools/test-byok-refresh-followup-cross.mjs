// Independent synthetic cross test for the merged IME/refresh follow-up UI:
// post-finish Stop returning byok_stale, a late old success, a selected
// previous round while Chinese composition is open with focus moved out,
// and a real chat.update() unrelated refresh in between.
// Uses real frontend modules + real compose.js copied to tmp and an in-memory
// synthetic Tauri bridge only. No real WebView, IPC, network, credentials,
// settings, models or user data are exercised. No cleanup is performed.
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
let docActiveElement = null;
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } },
  hidden: false, addEventListener() {},
  querySelector: () => null, querySelectorAll: () => [],
  createElement: () => fakeEl(), body: fakeEl(),
};
Object.defineProperty(globalThis.document, 'activeElement', {
  configurable: true,
  get: () => docActiveElement,
  set: (value) => { docActiveElement = value; },
});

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

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-byok-refresh-cross-'));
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
const PRIOR_KEY = 'chat.byok_prior_uncertain';
const flush = async (n = 8) => { for (let i = 0; i < n; i++) await new Promise((r) => setImmediate(r)); };
const profile = { keyRef: 'ref-refresh-followup-cross', baseUrl: 'https://refresh.invalid/v1', model: 'Model-Refresh' };
const localHistory = { role: 'user', content: 'LOCAL-HISTORY-MUST-STAY-OUTSIDE', done: true };
const localDraft = 'LOCAL-DRAFT-MUST-STAY-OUTSIDE';
const round1Ask = '第一轮问题\n中文😼 line';
const round1Answer = '第一轮回答 中文😼';
const oldDraft = '旧草稿 before host finish';
const composingValue = '中文组字中 zh';
const finalDraft = '新草稿 中文😼\n第二行 final';
const oldSuccessAnswer = 'OLD HOST-COMPLETED ANSWER MUST NOT SURFACE';
const newAnswer = 'NEW CONFIRMED ANSWER 中文😼';
const expectedPreview = `Previous round (selected Q&A)\nUser:\n${round1Ask}\nAssistant:\n${round1Answer}\nCurrent message (round 2):\n${finalDraft}`;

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
      if (box) {
        box.id = 'byok-text';
        compose.watchInput(box, () => {});
      }
      if (html.includes('id="byok-review"')) {
        const self = new EventTarget();
        self.id = 'byok-review';
        self.click = () => self.dispatchEvent(new Event('click'));
        button = self;
      } else button = null;
      if (html.includes('id="byok-use-previous"')) {
        const self = new EventTarget();
        self.id = 'byok-use-previous';
        self.checked = html.includes('id="byok-use-previous" checked');
        checkbox = self;
      } else checkbox = null;
      if (html.includes('id="byok-round-preview"')) {
        const self = new EventTarget();
        self.id = 'byok-round-preview';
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

function controlsOperable(active, catalog) {
  if (!active.box || !active.button || !active.previewButton) return false;
  const html = active.html;
  const ta = html.match(/<textarea[^>]*\bid="byok-text"[^>]*>/);
  if (!ta || /\breadonly\b/.test(ta[0])) return false;
  const pb = html.match(/<button[^>]*\bid="byok-round-preview"[^>]*>/);
  if (!pb || /\bdisabled\b/.test(pb[0])) return false;
  if (/id="byok-use-previous"[^>]*\bdisabled\b/.test(html)) return false;
  const rb = html.match(/<button[^>]*\bid="byok-review"[^>]*>([\s\S]*?)<\/button>/);
  if (!rb || /\bdisabled\b/.test(rb[0])) return false;
  return decodeHtml(rb[1]).trim() === catalog['chat.turn_review'];
}

function resetFixture() {
  handler = async () => { throw new Error('unexpected bridge call'); };
  docActiveElement = null;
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

function previewText(active) {
  const match = active.html.match(/id="byok-round-preview-text"[^>]*>([\s\S]*?)<\/pre>/);
  return match ? decodeHtml(match[1]) : null;
}

function createRefreshHandler() {
  const usedVersions = new Set();
  let versionSeq = 0;
  let lastVersion = null;
  const state = {
    nextTicket: 0,
    versions: [],
    prepared: [],
    reviews: [],
    cancels: [],
    reviewControls: {},
    cancelControls: {},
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
      if (req.id === 'ticket-1') return round1Answer;
      const control = {};
      state.reviewControls[req.id] = control;
      return new Promise((resolve, reject) => { control.resolve = resolve; control.reject = reject; });
    }
    if (cmd === 'byok_cancel_turn') {
      state.cancels.push(req.id);
      const control = {};
      state.cancelControls[req.id] = control;
      return new Promise((resolve, reject) => { control.resolve = resolve; control.reject = reject; });
    }
    if (cmd === 'settings_get') return {};
    throw new Error(`unexpected bridge call ${cmd}`);
  };
  return state;
}

function noSendOrSettings() {
  assert.equal(calls.some(([cmd]) => cmd === 'chat_send' || cmd === 'set_settings'), false,
    'synthetic bridge must not receive local chat_send or set_settings');
}

async function runCrossScenario(lang) {
  resetFixture();
  const state = createRefreshHandler();
  const active = await openPreview(lang, state.handler);
  const catalog = lang === 'en' ? en : zh;
  const context = `${lang}/refresh-followup-cross`;

  // Seed a completed first round so the include-previous control exists.
  typeInBox(active, round1Ask);
  active.button.click();
  await flush();
  assert.equal(state.prepared.length, 1, `${context}: round 1 prepare once`);
  assert.equal(state.prepared[0].ticket, 'ticket-1');
  assert.equal(state.prepared[0].text, round1Ask, `${context}: round 1 exact text`);
  assert.deepEqual(state.versions, ['opaque-version-1'], `${context}: first explicit review reads one opaque version`);
  assert.equal(state.prepared[0].expectedVersion, 'opaque-version-1');
  assert.deepEqual(state.reviews, ['ticket-1']);
  assert.equal(active.html.includes(round1Answer), true);
  assert.ok(active.checkbox, `${context}: previous-round checkbox available`);

  // Old second-round review: host completed successfully but reply is held at frontend.
  typeInBox(active, oldDraft);
  active.button.click();
  await flush();
  assert.equal(state.prepared.length, 2, `${context}: old prepare once`);
  assert.equal(state.prepared[1].ticket, 'ticket-2');
  assert.equal(state.prepared[1].text, oldDraft, `${context}: old prepare exact draft`);
  assert.deepEqual(state.versions, ['opaque-version-1', 'opaque-version-2'], `${context}: second explicit review reads a fresh opaque version`);
  assert.equal(state.prepared[1].expectedVersion, 'opaque-version-2');
  assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2']);
  assert.equal(controlsOperable(active, catalog), false, `${context}: old review UI busy`);
  const oldReply = state.reviewControls['ticket-2'];
  assert.equal(typeof oldReply?.resolve, 'function');

  // Stop before the old success reaches the frontend; cancel returns byok_stale.
  active.button.click();
  await flush();
  assert.deepEqual(state.cancels, ['ticket-2'], `${context}: Stop cancels old ticket once`);
  const stopReceipt = state.cancelControls['ticket-2'];
  assert.equal(typeof stopReceipt?.reject, 'function');
  stopReceipt.reject('byok_stale');
  await flush();
  assert.equal(controlsOperable(active, catalog), true, `${context}: controls operable after Stop receipt`);
  assert.equal(active.html.includes(catalog['chat.turn_stopped']), true, `${context}: stopped risk warning shown`);
  assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${context}: not definitely unsent`);
  assert.deepEqual(state.prepared.map((p) => p.ticket), ['ticket-1', 'ticket-2']);
  assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2']);
  assert.deepEqual(state.cancels, ['ticket-2']);
  const callsAfterStop = calls.length;

  // Begin Chinese composition while controls are operable.
  const box = active.box;
  document.activeElement = box;
  box.dispatchEvent(new Event('compositionstart', { bubbles: true }));
  box.value = composingValue;
  box.dispatchEvent(compositionInput());
  assert.equal(active.box, box, `${context}: composing input does not redraw`);
  assert.equal(active.box.value, composingValue, `${context}: composing text stays in box`);

  // Include previous round while composition is open (563 composing toggle path).
  active.checkbox.checked = true;
  active.checkbox.dispatchEvent(new Event('change', { bubbles: true }));
  assert.equal(active.checkbox.checked, true);
  assert.equal(active.box, box, `${context}: toggle while composing does not redraw`);
  assert.equal(active.box.value, composingValue, `${context}: toggle preserves in-progress composition`);
  assert.equal(previewText(active), null, `${context}: toggle invalidates old preview`);
  assert.equal(calls.length, callsAfterStop, `${context}: toggle makes no bridge calls`);
  assert.deepEqual(state.prepared.map((p) => p.ticket), ['ticket-1', 'ticket-2']);
  assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2']);
  assert.deepEqual(state.cancels, ['ticket-2']);

  // Focus leaves the textarea while composition is still open.
  document.activeElement = active.checkbox;
  box.dispatchEvent(new Event('focusout', { bubbles: true }));
  box.dispatchEvent(new Event('blur', { bubbles: true }));
  assert.equal(document.activeElement.id, 'byok-use-previous');
  assert.notEqual(document.activeElement.id, 'byok-text');

  // main.js:440-464 forwards only chat/instance/refresh to chat.update while
  // current === 'chat' (line 458); settings is filtered out. Mirror that
  // filter around the real store.subscribe/notify path; do not run main.js.
  const htmlBeforeUpdate = active.html;
  const received = { refresh: 0, chat: 0, instance: 0, settings: 0 };
  const forwarded = { refresh: 0, chat: 0, instance: 0, settings: 0 };
  const updateCalls = [];
  let unsubscribe = null;
  try {
    unsubscribe = store.subscribe((what) => {
      received[what] = (received[what] || 0) + 1;
      if (!['chat', 'instance', 'refresh'].includes(what)) return;
      forwarded[what] = (forwarded[what] || 0) + 1;
      updateCalls.push(what);
      chat.update(what);
    });
    store.notify('refresh');
    store.notify('settings');
    store.notify('chat');
    store.notify('instance');
    assert.deepEqual(received, { refresh: 1, chat: 1, instance: 1, settings: 1 },
      `${context}: real store notified each event once`);
    assert.deepEqual(forwarded, { refresh: 1, chat: 1, instance: 1, settings: 0 },
      `${context}: main chat filter forwards refresh/chat/instance and drops settings`);
    assert.deepEqual(updateCalls, ['refresh', 'chat', 'instance'],
      `${context}: chat.update arrived for allowed events only`);
  assert.equal(active.html, htmlBeforeUpdate, `${context}: chat.update must return without render during open composition`);
  assert.equal(active.box, box, `${context}: chat.update must not replace active textarea`);
  assert.equal(active.box.value, composingValue, `${context}: chat.update must not overwrite composition text`);
  assert.equal(active.checkbox.checked, true, `${context}: include-previous stays selected`);
  assert.equal(previewText(active), null, `${context}: preview stays invalidated after chat.update`);
  assert.equal(active.html.includes(catalog['chat.turn_stopped']), true, `${context}: risk warning retained after chat.update`);
  assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${context}: still not definitely unsent`);
  assert.equal(active.html.includes(oldSuccessAnswer), false, `${context}: old success must not surface at update`);
  assert.equal(calls.length, callsAfterStop, `${context}: chat.update makes no bridge calls`);
  assert.deepEqual(state.prepared.map((p) => p.ticket), ['ticket-1', 'ticket-2']);
  assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2']);
  assert.deepEqual(state.cancels, ['ticket-2']);

  // Old host success arrives late after the unrelated refresh.
  oldReply.resolve(oldSuccessAnswer);
  await flush();
  assert.equal(calls.length, callsAfterStop, `${context}: late old success makes no bridge calls`);
  assert.equal(active.box, box, `${context}: late old success must not replace active composition box`);
  assert.equal(active.box.value, composingValue, `${context}: late old success must not overwrite composition text`);
  assert.equal(active.html.includes(oldSuccessAnswer), false, `${context}: late old answer must not surface`);
  assert.equal(active.html.includes(catalog['chat.turn_stopped']), true, `${context}: risk warning retained after old success`);
  assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${context}: not marked definitely unsent`);
  assert.equal(active.html.includes(catalog[REMINDER_KEY]), false, `${context}: no prior-uncertain reminder leaked`);
  assert.deepEqual(state.prepared.map((p) => p.ticket), ['ticket-1', 'ticket-2']);
  assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2']);
  assert.deepEqual(state.cancels, ['ticket-2']);

  // Finish composition; final Chinese/emoji/LF bytes are committed without any prepare.
  box.value = finalDraft;
  box.dispatchEvent(new Event('compositionend', { bubbles: true }));
  box.dispatchEvent(new Event('input', { bubbles: true }));
  await flush();
  assert.equal(active.box, box, `${context}: finishing composition must not redraw`);
  assert.equal(active.box.value, finalDraft, `${context}: final text kept in box`);
  assert.equal(controlsOperable(active, catalog), true, `${context}: controls operable after composition`);
  assert.equal(active.html.includes(catalog['chat.turn_stopped']), true, `${context}: risk warning retained after composition`);
  assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${context}: not definitely unsent after composition`);
  assert.equal(active.html.includes(oldSuccessAnswer), false);
  assert.equal(previewText(active), null, `${context}: old preview stays invalidated until explicit preview`);
  assert.equal(calls.length, callsAfterStop, `${context}: composition end makes no bridge calls`);
  assert.equal(state.prepared.length, 2, `${context}: composition end makes no implicit prepare`);
  assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2']);
  assert.deepEqual(state.cancels, ['ticket-2']);

  // Explicit preview must show previous Q&A + exact final bytes, with no prepare.
  active.previewButton.click();
  assert.equal(calls.length, callsAfterStop, `${context}: explicit preview makes no bridge calls`);
  assert.equal(state.prepared.length, 2, `${context}: explicit preview makes no prepare`);
  const shownPreview = previewText(active);
  assert.equal(shownPreview, expectedPreview, `${context}: explicit preview exact composed text`);
  assert.equal(shownPreview.includes(oldDraft), false, `${context}: old draft excluded from preview`);
  assert.equal(shownPreview.includes(composingValue), false, `${context}: unfinished composition excluded from preview`);
  assert.equal(shownPreview.includes('\r'), false, `${context}: preview uses LF only`);
  assert.equal(Buffer.from(shownPreview, 'utf8').toString('utf8'), shownPreview, `${context}: preview UTF-8 round-trip`);
  assert.equal(active.html.includes(catalog['chat.turn_stopped']), true, `${context}: risk warning retained after preview`);
  assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${context}: not definitely unsent after preview`);

  // Explicit re-confirm: distinct new ticket and exact expected prepare bytes.
  active.button.click();
  await flush();
  assert.equal(state.prepared.length, 3, `${context}: explicit review prepares once`);
  assert.equal(state.prepared[2].ticket, 'ticket-3');
  assert.notEqual(state.prepared[2].ticket, state.prepared[1].ticket, `${context}: new ticket differs from old`);
  assert.equal(state.prepared[2].keyRef, profile.keyRef);
  assert.equal(state.prepared[2].text, expectedPreview, `${context}: new prepare exact expected text`);
  assert.deepEqual(state.versions, ['opaque-version-1', 'opaque-version-2', 'opaque-version-3'], `${context}: explicit retry reads one fresh opaque version`);
  assert.equal(state.prepared[2].expectedVersion, 'opaque-version-3');
  assert.equal(Buffer.compare(Buffer.from(state.prepared[2].text, 'utf8'), Buffer.from(expectedPreview, 'utf8')), 0,
    `${context}: new prepare exact UTF-8 bytes`);
  assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2', 'ticket-3']);
  assert.deepEqual(state.cancels, ['ticket-2']);
  const newReply = state.reviewControls['ticket-3'];
  assert.equal(typeof newReply?.resolve, 'function');
  assert.equal(active.html.includes(catalog['chat.turn_wait']), true);
  assert.equal(active.html.includes(catalog[PRIOR_KEY]), true, `${context}: prior risk warning carried into pending reconfirm`);
  assert.equal(active.box.value, finalDraft);
  assert.equal(active.html.includes(oldSuccessAnswer), false, `${context}: old success must not overwrite new pending reply`);
  assert.equal(active.html.includes(oldDraft), false, `${context}: old draft absent from new confirmation`);
  assert.equal(active.html.includes(composingValue), false, `${context}: unfinished composition absent from new confirmation`);

  // New reply resolves; old success must not overwrite it and no automatic retry occurs.
  newReply.resolve(newAnswer);
  await flush();
  assert.equal(active.html.includes(newAnswer), true, `${context}: new reply displayed`);
  assert.equal(active.html.includes(oldSuccessAnswer), false, `${context}: old success must not overwrite new reply`);
  assert.equal(active.html.includes(oldDraft), false, `${context}: old draft absent after new reply`);
  assert.equal(active.html.includes(composingValue), false);
  assert.equal(active.html.includes(catalog['chat.turn_stopped']), false, `${context}: stopped warning gone after new reply`);
  assert.deepEqual(state.prepared.map((p) => p.ticket), ['ticket-1', 'ticket-2', 'ticket-3']);
  assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2', 'ticket-3']);
  assert.deepEqual(state.cancels, ['ticket-2']);
  const afterComplete = calls.length;
  await flush(10);
  assert.equal(calls.length, afterComplete, `${context}: no automatic retry after new reply`);
  assert.equal(state.prepared.length, 3);
  assert.equal(state.reviews.length, 3);
  assert.equal(state.cancels.length, 1);
  noSendOrSettings();
  assert.equal(chat.draftText(), localDraft);
  assert.deepEqual(S.chat.messages, [localHistory]);

    assert.deepEqual(received, { refresh: 1, chat: 1, instance: 1, settings: 1 },
      `${context}: notification arrival counts unchanged through scenario`);
    assert.deepEqual(forwarded, { refresh: 1, chat: 1, instance: 1, settings: 0 },
      `${context}: forwarded counts unchanged through scenario`);
    assert.deepEqual(updateCalls, ['refresh', 'chat', 'instance'],
      `${context}: exactly three allowed arrivals through scenario`);
  } finally {
    if (unsubscribe) unsubscribe();
  }
}

for (const lang of ['en', 'zh-CN']) {
  test(`Refresh follow-up cross (${lang}): post-finish Stop stale, late old success, previous-round composition focus-out and chat.update refresh`, async () => {
    await runCrossScenario(lang);
  });
}
