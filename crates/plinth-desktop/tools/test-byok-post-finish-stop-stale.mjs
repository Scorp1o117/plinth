// Independent synthetic regression test for the post-finish Stop window:
// the host review has completed successfully, Stop's cancel returns
// byok_stale, and the old success arrives before or after the Stop receipt.
// It reuses the real frontend modules and real compose.js copied into a
// disposable tmp directory with an in-memory synthetic Tauri bridge.
// No WebView, real IPC, network, credentials, settings, models or user data
// are exercised. No cleanup is done, so failure evidence remains in tmp.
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

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-byok-post-finish-'));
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
const profile = { keyRef: 'ref-post-finish-stop', baseUrl: 'https://postfinish.invalid/v1', model: 'Model-PostFinish' };
const localHistory = { role: 'user', content: 'LOCAL-HISTORY-MUST-STAY-OUTSIDE', done: true };
const localDraft = 'LOCAL-DRAFT-MUST-STAY-OUTSIDE';
const oldDraft = '旧草稿 before host finish';
const composingValue = '中文组字中 zh';
const finalDraft = '新草稿 中文😼\n第二行 final';
const oldSuccessAnswer = 'OLD HOST-COMPLETED ANSWER MUST NOT SURFACE';
const newAnswer = 'NEW CONFIRMED ANSWER 中文😼';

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

function createPostFinishHandler() {
  let versionSeq = 0;
  let lastVersion = null;
  const usedVersions = new Set();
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

async function runScenario(lang, order) {
  resetFixture();
  const state = createPostFinishHandler();
  const active = await openPreview(lang, state.handler);
  const catalog = lang === 'en' ? en : zh;
  const context = `${lang}/${order}`;

  // Start the old confirmation. The host has already completed it, but its
  // success response is still pending at the frontend until we settle it.
  typeInBox(active, oldDraft);
  active.button.click();
  await flush();
  assert.equal(state.prepared.length, 1, `${context}: old prepare once`);
  assert.equal(state.prepared[0].ticket, 'ticket-1');
  assert.equal(state.prepared[0].text, oldDraft, `${context}: old prepare exact draft`);
  assert.deepEqual(state.versions, ['opaque-version-1'], `${context}: first explicit review reads one opaque version`);
  assert.equal(state.prepared[0].expectedVersion, 'opaque-version-1');
  assert.deepEqual(state.reviews, ['ticket-1']);
  assert.equal(typeof state.reviewControls['ticket-1']?.resolve, 'function');
  assert.equal(controlsOperable(active, catalog), false, `${context}: old confirmation UI is read-only/busy`);
  const oldReply = state.reviewControls['ticket-1'];

  // Page Stop while old success is still in flight; cancel will return byok_stale.
  const busyBox = active.box;
  const busyButton = active.button;
  active.button.click();
  await flush();
  assert.deepEqual(state.cancels, ['ticket-1'], `${context}: Stop calls cancel on old ticket`);
  assert.equal(typeof state.cancelControls['ticket-1']?.reject, 'function');
  assert.notEqual(active.box, busyBox, `${context}: Stop retires the old busy textarea DOM before receipt`);
  assert.notEqual(active.button, busyButton, `${context}: Stop retires the old busy review button before receipt`);
  assert.equal(controlsOperable(active, catalog), true, `${context}: new stopped DOM is editable/reviewable before receipt`);
  assert.equal(active.box.value, oldDraft, `${context}: stopped draft stays visible/editable before receipt`);
  assert.equal(active.html.includes(catalog['chat.turn_stopped']), true, `${context}: possible-send warning shown before receipt`);
  assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${context}: not marked definitely unsent before receipt`);
  const stopReceipt = state.cancelControls['ticket-1'];
  const callsBeforeStopEvents = calls.length;

  let stopDelivered = false;
  const deliverStopReceipt = async () => {
    assert.equal(stopDelivered, false, `${context}: stop receipt delivered once`);
    stopDelivered = true;
    stopReceipt.reject('byok_stale');
    await flush();
  };

  if (order === 'old-success-before-stop-receipt') {
    // Old success arrives while the Stop/cancel receipt is pending.
    oldReply.resolve(oldSuccessAnswer);
    await flush();
    assert.equal(calls.length, callsBeforeStopEvents, `${context}: old success makes no bridge calls`);
    assert.equal(state.prepared.length, 1, `${context}: old success does not prepare`);
    assert.deepEqual(state.reviews, ['ticket-1']);
    assert.deepEqual(state.cancels, ['ticket-1']);
    assert.equal(active.html.includes(oldSuccessAnswer), false, `${context}: old success answer must not surface`);

    // Start Chinese composition only when controls are actually operable.
    // Baseline 84e redraws stopped controls on old success (before receipt);
    // fixed layout keeps controls non-operable until the Stop receipt arrives.
    if (!controlsOperable(active, catalog)) await deliverStopReceipt();
    assert.equal(controlsOperable(active, catalog), true, `${context}: controls must be operable before composition`);
    assert.equal(active.html.includes(catalog['chat.turn_stopped']), true, `${context}: Stop risk warning rendered`);
    assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${context}: not marked definitely unsent`);
  } else {
    // Stop receipt (byok_stale) arrives first; controls become operable only now.
    await deliverStopReceipt();
    assert.equal(controlsOperable(active, catalog), true, `${context}: controls must be operable before composition`);
    assert.equal(active.html.includes(catalog['chat.turn_stopped']), true, `${context}: Stop risk warning rendered`);
    assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${context}: not marked definitely unsent`);
    assert.equal(calls.length, callsBeforeStopEvents, `${context}: cancel receipt makes no new bridge calls`);
    assert.deepEqual(state.reviews, ['ticket-1']);
    assert.deepEqual(state.cancels, ['ticket-1']);
  }

  // Begin Chinese composition only now that controls are operable.
  const box = active.box;
  box.dispatchEvent(new Event('compositionstart', { bubbles: true }));
  box.value = composingValue;
  box.dispatchEvent(compositionInput());
  assert.equal(active.box, box, `${context}: composing input must not redraw`);
  assert.equal(active.box.value, composingValue, `${context}: composition value kept in active box`);
  assert.equal(state.prepared.length, 1, `${context}: composition start makes no prepare`);
  assert.deepEqual(state.reviews, ['ticket-1']);

  if (order === 'old-success-before-stop-receipt') {
    if (!stopDelivered) {
      // This is the baseline precondition: old success made controls operable,
      // so composition legitimately started before the delayed Stop receipt.
      await deliverStopReceipt();
    }
    assert.equal(active.box, box, `${context}: delayed Stop receipt must not replace active composition box`);
    assert.equal(active.box.value, composingValue, `${context}: delayed Stop receipt must not overwrite in-progress composition`);
    assert.equal(active.html.includes(catalog['chat.turn_stopped']), true, `${context}: Stop risk warning remains`);
    assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${context}: still not definitely unsent`);
  } else {
    // Old success arrives after the Stop receipt, while composition is active.
    const callsBeforeOldReply = calls.length;
    oldReply.resolve(oldSuccessAnswer);
    await flush();
    assert.equal(calls.length, callsBeforeOldReply, `${context}: late old success makes no bridge calls`);
    assert.equal(state.prepared.length, 1, `${context}: late old success makes no prepare`);
    assert.deepEqual(state.reviews, ['ticket-1']);
    assert.deepEqual(state.cancels, ['ticket-1']);
    assert.equal(active.html.includes(oldSuccessAnswer), false, `${context}: late old answer must not surface`);
    assert.equal(active.box, box, `${context}: late old success must not replace active composition box`);
    assert.equal(active.box.value, composingValue, `${context}: late old success must not overwrite in-progress composition`);
    assert.equal(active.html.includes(catalog['chat.turn_stopped']), true, `${context}: Stop risk warning remains`);
    assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${context}: still not definitely unsent`);
  }

  // Finish the composition; final Chinese/emoji/LF text is committed without any implicit prepare.
  box.value = finalDraft;
  box.dispatchEvent(new Event('compositionend', { bubbles: true }));
  box.dispatchEvent(new Event('input', { bubbles: true }));
  await flush();
  assert.equal(active.box, box, `${context}: finishing composition must not redraw`);
  assert.equal(active.box.value, finalDraft, `${context}: final Chinese text kept in box`);
  assert.equal(controlsOperable(active, catalog), true, `${context}: controls remain operable`);
  assert.equal(active.html.includes(catalog['chat.turn_stopped']), true, `${context}: Stop risk warning retained before retry`);
  assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${context}: definitely-unsent still not shown`);
  assert.equal(active.html.includes(catalog[REMINDER_KEY]), false);
  assert.equal(active.html.includes(oldSuccessAnswer), false);
  assert.equal(previewText(active), null, `${context}: composition commit invalidates old preview`);
  assert.equal(state.prepared.length, 1, `${context}: composition end makes no implicit prepare`);
  assert.deepEqual(state.reviews, ['ticket-1']);
  assert.deepEqual(state.cancels, ['ticket-1']);

  // Explicit fresh preview: no prepare and exact final UTF-8/LF text.
  const callsBeforePreview = calls.length;
  active.previewButton.click();
  assert.equal(calls.length, callsBeforePreview, `${context}: explicit preview makes no bridge calls`);
  assert.equal(state.prepared.length, 1, `${context}: explicit preview makes no prepare`);
  const newPreview = previewText(active);
  assert.equal(newPreview, finalDraft, `${context}: explicit preview exact final text`);
  assert.equal(newPreview.includes('\r'), false, `${context}: final preview uses LF only`);
  assert.equal(newPreview.includes('中文😼'), true, `${context}: Unicode preserved in preview`);
  assert.equal(Buffer.from(newPreview, 'utf8').toString('utf8'), newPreview, `${context}: preview UTF-8 round-trip`);
  assert.equal(active.html.includes(catalog['chat.turn_stopped']), true, `${context}: warning retained after explicit preview`);

  // Explicit re-confirmation: fresh ticket and exact final text.
  active.button.click();
  await flush();
  assert.equal(state.prepared.length, 2, `${context}: explicit review prepares once`);
  assert.equal(state.prepared[1].ticket, 'ticket-2');
  assert.notEqual(state.prepared[1].ticket, state.prepared[0].ticket, `${context}: new ticket differs from old`);
  assert.equal(state.prepared[1].keyRef, profile.keyRef);
  assert.equal(state.prepared[1].text, finalDraft, `${context}: new prepare exact final text`);
  assert.equal(Buffer.compare(Buffer.from(state.prepared[1].text, 'utf8'), Buffer.from(finalDraft, 'utf8')), 0,
    `${context}: new prepare exact UTF-8 bytes`);
  assert.deepEqual(state.versions, ['opaque-version-1', 'opaque-version-2'], `${context}: explicit retry reads a fresh independent version`);
  assert.equal(state.prepared[1].expectedVersion, 'opaque-version-2');
  assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2']);
  assert.deepEqual(state.cancels, ['ticket-1']);
  assert.equal(typeof state.reviewControls['ticket-2']?.resolve, 'function');
  assert.equal(active.html.includes(catalog['chat.turn_wait']), true);
  assert.equal(active.box.value, finalDraft);
  assert.equal(active.html.includes(oldSuccessAnswer), false, `${context}: old success must not overwrite new pending reply`);
  assert.equal(active.html.includes(oldDraft), false, `${context}: old draft absent from new confirmation`);

  // Resolve the new reply; old success must not overwrite it and nothing retries implicitly.
  const newReply = state.reviewControls['ticket-2'];
  newReply.resolve(newAnswer);
  await flush();
  assert.equal(active.html.includes(newAnswer), true, `${context}: new reply displayed`);
  assert.equal(active.html.includes(oldSuccessAnswer), false, `${context}: old success must not overwrite new reply`);
  assert.equal(active.html.includes(oldDraft), false, `${context}: old draft absent after new reply`);
  assert.equal(active.html.includes(catalog['chat.turn_stopped']), false, `${context}: stopped warning not shown after new reply`);
  assert.deepEqual(state.prepared.map((p) => p.ticket), ['ticket-1', 'ticket-2']);
  assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2']);
  assert.deepEqual(state.cancels, ['ticket-1']);
  const afterComplete = calls.length;
  await flush(10);
  assert.equal(calls.length, afterComplete, `${context}: no automatic retry after new reply`);
  assert.equal(state.prepared.length, 2);
  assert.equal(state.reviews.length, 2);
  assert.equal(state.cancels.length, 1);
  noSendOrSettings();
  assert.equal(chat.draftText(), localDraft);
  assert.deepEqual(S.chat.messages, [localHistory]);
}

for (const lang of ['en', 'zh-CN']) {
  test(`Post-finish Stop stale success before stop receipt (${lang}): warning, active composition and explicit new ticket`, async () => {
    await runScenario(lang, 'old-success-before-stop-receipt');
  });
  test(`Post-finish Stop stale success after stop receipt (${lang}): warning, active composition and explicit new ticket`, async () => {
    await runScenario(lang, 'old-success-after-stop-receipt');
  });
}

function makeTrackedDeferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

for (const oldMode of ['resolve', 'reject']) {
  for (const oldTiming of ['during-new-confirmation', 'after-new-reply']) {
    test(`Delayed old review ${oldMode} ${oldTiming}: old callback cannot replace new reply, next-round history or draft`, async () => {
      const context = `${oldMode}/${oldTiming}`;
      const nextDraft = 'NEXT-ROUND-DRAFT-MUST-SURVIVE';
      resetFixture();
      const state = createPostFinishHandler();
      const oldDeferred = makeTrackedDeferred();
      const newDeferred = makeTrackedDeferred();
      const baseHandler = state.handler;
      const handler = async (cmd, req) => {
        if (cmd === 'byok_review_turn') {
          state.reviews.push(req.id);
          if (req.id === 'ticket-1') return oldDeferred.promise;
          if (req.id === 'ticket-2') return newDeferred.promise;
          throw new Error(`unexpected review ticket ${req.id}`);
        }
        return baseHandler(cmd, req);
      };
      const active = await openPreview('en', handler);

      // Old explicit confirmation is still pending when the host has handed it off.
      typeInBox(active, oldDraft);
      active.button.click();
      await flush();
      assert.deepEqual(state.versions, ['opaque-version-1'], `${context}: one version read for old confirmation`);
      assert.equal(state.prepared.length, 1);
      assert.equal(state.prepared[0].ticket, 'ticket-1');
      assert.equal(state.prepared[0].text, oldDraft);
      assert.deepEqual(state.reviews, ['ticket-1']);
      assert.equal(active.html.includes(en['chat.turn_wait']), true);

      // Same page and same target: page Stop after handoff, then explicit fresh resend.
      active.button.click();
      await flush();
      assert.deepEqual(state.cancels, ['ticket-1'], `${context}: Stop cancels old ticket`);
      assert.equal(typeof state.cancelControls['ticket-1']?.resolve, 'function');
      const callsBeforeStopReceipt = calls.length;
      state.cancelControls['ticket-1'].resolve(true);
      await flush();
      assert.equal(calls.length, callsBeforeStopReceipt, `${context}: stop receipt makes no bridge calls`);
      assert.equal(active.html.includes(en['chat.turn_stopped']), true);
      assert.equal(active.box.value, oldDraft);

      typeInBox(active, finalDraft);
      assert.equal(active.box.value, finalDraft);
      active.button.click();
      await flush();
      assert.deepEqual(state.versions, ['opaque-version-1', 'opaque-version-2'], `${context}: explicit resend reads fresh version only`);
      assert.equal(state.prepared.length, 2);
      assert.equal(state.prepared[1].ticket, 'ticket-2');
      assert.equal(state.prepared[1].text, finalDraft);
      assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2']);
      assert.deepEqual(state.cancels, ['ticket-1']);
      assert.equal(active.html.includes(en['chat.turn_wait']), true);
      assert.equal(active.box.value, finalDraft);

      const settleOld = async () => {
        const observed = oldDeferred.promise.then(() => 'resolve', () => 'reject');
        if (oldMode === 'resolve') oldDeferred.resolve(oldSuccessAnswer);
        else oldDeferred.reject('byok_request_failed');
        assert.equal(await observed, oldMode, `${context}: old deferred callback actually settled and observed`);
        await flush();
      };
      const settleNew = async () => {
        const observed = newDeferred.promise.then(() => 'resolve', () => 'reject');
        newDeferred.resolve(newAnswer);
        assert.equal(await observed, 'resolve', `${context}: new deferred reply actually settled and observed`);
        await flush();
      };
      const assertNoThirdCalls = async () => {
        const callsAfterReply = calls.length;
        await flush(12);
        assert.equal(calls.length, callsAfterReply, `${context}: no automatic third call after old/new callbacks`);
        assert.deepEqual(state.versions, ['opaque-version-1', 'opaque-version-2'], `${context}: no third version read`);
        assert.equal(state.prepared.length, 2, `${context}: no third prepare`);
        assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2'], `${context}: no third review`);
        assert.deepEqual(state.cancels, ['ticket-1'], `${context}: no third cancel`);
        assert.equal(calls.filter(([cmd]) => cmd === 'byok_get_turn_version').length, 2);
        assert.equal(calls.filter(([cmd]) => cmd === 'byok_prepare_turn').length, 2);
        assert.equal(calls.filter(([cmd]) => cmd === 'byok_review_turn').length, 2);
        assert.equal(calls.some(([cmd]) => cmd === 'chat_send'), false, `${context}: no chat_send`);
        noSendOrSettings();
      };

      if (oldTiming === 'during-new-confirmation') {
        const pendingBox = active.box;
        const callsBeforeOld = calls.length;
        await settleOld();
        assert.equal(calls.length, callsBeforeOld, `${context}: delayed old callback makes no bridge calls during new confirmation`);
        assert.equal(active.box, pendingBox, `${context}: delayed old callback does not replace pending box`);
        assert.equal(active.html.includes(en['chat.turn_wait']), true, `${context}: new confirmation remains pending`);
        assert.equal(active.html.includes(en['chat.turn_failed']), false, `${context}: old failure does not replace pending status`);
        assert.equal(active.html.includes(oldSuccessAnswer), false, `${context}: old success does not surface while new confirmation pending`);
        assert.equal(active.box.value, finalDraft, `${context}: new draft survives old callback while pending`);
        assert.deepEqual(state.versions, ['opaque-version-1', 'opaque-version-2']);
        assert.equal(state.prepared.length, 2);
        assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2']);

        await settleNew();
        assert.equal(active.html.includes(newAnswer), true, `${context}: new reply displayed after old callback`);
        assert.equal(active.html.includes(oldSuccessAnswer), false, `${context}: old success absent after new reply`);
        assert.equal(active.html.includes(en['chat.turn_failed']), false, `${context}: old failure status absent after new reply`);
        assert.equal(active.html.includes(en['chat.turn_reply']), true, `${context}: new reply status shown after old callback`);
        assert.equal(active.html.includes(en['chat.turn_stopped']), false, `${context}: stopped warning cleared by new reply`);
        assert.equal(active.box.value, '', `${context}: completed new round clears consumed draft`);
        typeInBox(active, nextDraft);
        assert.equal(active.box.value, nextDraft);
      } else {
        await settleNew();
        assert.equal(active.html.includes(newAnswer), true, `${context}: new reply displayed before old callback`);
        assert.equal(active.html.includes(en['chat.turn_reply']), true, `${context}: new reply status shown before old callback`);
        assert.equal(active.html.includes(en['chat.turn_stopped']), false, `${context}: stopped warning cleared before old callback`);
        assert.equal(active.box.value, '', `${context}: completed new round clears consumed draft`);
        typeInBox(active, nextDraft);
        assert.equal(active.box.value, nextDraft);

        const replyBox = active.box;
        const callsBeforeOld = calls.length;
        await settleOld();
        assert.equal(calls.length, callsBeforeOld, `${context}: delayed old callback makes no bridge calls after new reply`);
        assert.equal(active.box, replyBox, `${context}: delayed old callback does not replace reply box`);
        assert.equal(active.html.includes(newAnswer), true, `${context}: old callback cannot replace new answer`);
        assert.equal(active.html.includes(oldSuccessAnswer), false, `${context}: old success cannot surface after new reply`);
        assert.equal(active.html.includes(en['chat.turn_failed']), false, `${context}: old failure status cannot replace new reply`);
        assert.equal(active.html.includes(en['chat.turn_reply']), true, `${context}: new reply status preserved`);
        assert.equal(active.html.includes(en['chat.turn_stopped']), false, `${context}: stopped warning remains cleared after old callback`);
        assert.equal(active.box.value, nextDraft, `${context}: delayed old callback cannot alter new draft`);
        assert.equal(active.html.includes(oldDraft), false, `${context}: old draft absent from new reply`);
        assert.deepEqual(state.versions, ['opaque-version-1', 'opaque-version-2']);
        assert.equal(state.prepared.length, 2);
        assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2']);
      }

      // Next-round selectable history must be exactly the completed new round, never old callback data.
      assert.equal(active.box.value, nextDraft);
      assert.ok(active.checkbox, `${context}: previous-round checkbox is available for next round`);
      active.checkbox.checked = true;
      active.checkbox.dispatchEvent(new Event('change'));
      const selectedPreview = previewText(active);
      assert.equal(selectedPreview,
        `Previous round (selected Q&A)\nUser:\n${finalDraft}\nAssistant:\n${newAnswer}\nCurrent message (round 2):\n${nextDraft}`,
        `${context}: next-round selectable history is the new round plus new draft`);
      assert.equal(selectedPreview.includes(oldDraft), false, `${context}: old draft excluded from next-round history`);
      assert.equal(selectedPreview.includes(oldSuccessAnswer), false, `${context}: old answer excluded from next-round history`);
      assert.equal(selectedPreview.includes(localDraft), false, `${context}: local draft excluded from next-round history`);
      assert.equal(selectedPreview.includes(localHistory.content), false, `${context}: local history excluded from next-round history`);
      assert.equal(selectedPreview.includes('\r'), false, `${context}: preview contains LF only`);
      assert.equal(active.box.value, nextDraft, `${context}: next-round draft remains intact after history selection`);

      await assertNoThirdCalls();
      assert.equal(chat.draftText(), localDraft);
      assert.deepEqual(S.chat.messages, [localHistory]);
    });
  }
}
