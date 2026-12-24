// Adapted for conditional-write candidate api.js 9cdadcfe and chat.js 97eb2560 via shared version-protocol wrapper.
// Read-only synthetic regression tests for the delayed cancel receipt while the
// stopped BYOK textarea is being edited or composing IME text.
// Uses only pre-staged relative UI modules and an in-memory Tauri bridge; no
// temp directory, file writes, timers, WebView, network or user data.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const js = path.join(ui, 'js');

globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: true });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setTimeout = () => 1;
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
  addEventListener() {},
  attributes: {},
  setAttribute(k, v) { this.attributes[k] = String(v); },
  getAttribute(k) { return Object.prototype.hasOwnProperty.call(this.attributes, k) ? this.attributes[k] : null; },
  querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
});
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } },
  hidden: false, addEventListener() {},
  querySelector: () => null, querySelectorAll: () => [],
  createElement: () => fakeEl(), body: fakeEl(), activeElement: null,
};

const calls = [];
const listeners = {};
let versionSeq = 0;
let lastVersion = null;
const usedVersions = new Set();
let handler = async () => { throw new Error('unexpected bridge call'); };
globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args?.req;
      calls.push([cmd, req === undefined ? undefined : structuredClone(req)]);
      if (cmd === 'byok_get_turn_version') {
        assert.deepEqual(args, {}, 'byok_get_turn_version must carry no request fields');
        versionSeq += 1;
        lastVersion = `opaque-version-${versionSeq}`;
        return lastVersion;
      }
      if (cmd === 'byok_prepare_turn') {
        assert.deepEqual(Object.keys(req || {}).sort(), ['expectedVersion', 'keyRef', 'text'],
          'conditional prepare request has exact keyRef/text/expectedVersion fields');
        assert.equal(typeof req.expectedVersion, 'string', 'expectedVersion must be an opaque string');
        assert.equal(req.expectedVersion, lastVersion,
          'prepare must use the immediately preceding per-transaction version');
        assert.equal(usedVersions.has(req.expectedVersion), false,
          'each transaction uses an independent single-use opaque version');
        usedVersions.add(req.expectedVersion);
      }
      if (cmd === 'byok_review_turn') {
        assert.deepEqual(Object.keys(req || {}), ['id'], 'review request remains exactly ticket id');
      }
      return handler(cmd, req);
    },
  },
  event: { listen: async (name, fn) => { listeners[name] = (payload) => fn({ payload }); } },
};

const compose = await import(pathToFileURL(path.join(js, 'compose.js')).href);
const store = await import(pathToFileURL(path.join(js, 'store.js')).href);
const chat = await import(pathToFileURL(path.join(js, 'screens/chat.js')).href);
const i18n = await import(pathToFileURL(path.join(js, 'i18n.js')).href);
const { S } = store;
const { actions } = chat;
const en = JSON.parse(readFileSync(path.join(ui, 'i18n', 'en.json'), 'utf8'));
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n', 'zh-CN.json'), 'utf8'));
i18n.setCatalogs({ 'zh-CN': zh, en });
i18n.setLanguage('en');
await store.wire();

const flush = async (n = 48) => { for (let i = 0; i < n; i += 1) await Promise.resolve(); };
const profile = { keyRef: 'ref-ime-status', baseUrl: 'https://ime-status.invalid/v1', model: 'Model-Ime-Status' };
const noSendOrSettings = () => calls.every(([cmd]) => cmd !== 'chat_send' && cmd !== 'set_settings');

function decodeHtml(s) {
  return String(s).replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&quot;/g, '"').replace(/&#39;/g, "'").replace(/&amp;/g, '&');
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
  let previewButton = null;
  let status = null;
  let insertions = 0;
  const parent = {
    insertBefore(node) {
      insertions += 1;
      status = node;
      node.parentNode = parent;
      if (button) button.nextElementSibling = node;
      return node;
    },
  };
  Object.defineProperty(view, 'innerHTML', {
    get: () => html,
    set: (value) => {
      html = String(value);
      box = html.includes('id="byok-text"') ? new EventTarget() : null;
      if (box) {
        box.value = '';
        box.readOnly = /\bid="byok-text"[^>]*\breadonly\b/.test(html);
        box.selectionStart = null;
        box.selectionEnd = null;
        compose.watchInput(box, () => {});
      }
      if (html.includes('id="byok-review"')) {
        const self = new EventTarget();
        self.tagName = 'BUTTON';
        self.id = 'byok-review';
        self.parentNode = parent;
        self.nextSibling = null;
        self.nextElementSibling = null;
        self.click = () => self.dispatchEvent(new Event('click'));
        button = self;
      } else button = null;
      if (html.includes('id="byok-round-preview"')) {
        const self = new EventTarget();
        self.click = () => self.dispatchEvent(new Event('click'));
        previewButton = self;
      } else previewButton = null;
      const match = html.match(/<p\b[^>]*\bdata-byok-turn-status="turn"[^>]*>([\s\S]*?)<\/p>/);
      status = match ? {
        tagName: 'P',
        id: '',
        parentNode: parent,
        attributes: { role: 'status', 'data-byok-turn-status': 'turn' },
        textContent: decodeHtml(match[1]),
        getAttribute(k) { return Object.prototype.hasOwnProperty.call(this.attributes, k) ? this.attributes[k] : null; },
        setAttribute(k, v) { this.attributes[k] = String(v); },
      } : null;
      if (button) button.nextElementSibling = status;
      document.activeElement = null;
    },
  });
  view.querySelector = (sel) => {
    if (sel === '[data-byok-turn-status="turn"]' || sel === '[data-byok-turn-status]') return status;
    if (sel === '#byok-review') return button;
    if (sel === '#byok-text') return box;
    if (sel === '#byok-round-preview') return previewButton;
    return null;
  };
  view.contains = (node) => Boolean(node && (node === box || node === button || node === previewButton || node === status));
  document.querySelector = (sel) => ({
    '[data-view=chat]': view,
    '#byok-text': box,
    '#byok-review': button,
    '#byok-round-preview': previewButton,
    '[data-byok-turn-status]': status,
  })[sel] || null;
  return {
    view,
    get html() { return html; },
    get box() { return box; },
    get button() { return button; },
    get previewButton() { return previewButton; },
    get status() { return status; },
    get insertions() { return insertions; },
    dropStatus() {
      status = null;
      if (button) button.nextElementSibling = null;
    },
  };
}

function resetFixture() {
  handler = async () => { throw new Error('unexpected bridge call'); };
  chat.destroy();
  chat.clearChat();
  calls.length = 0;
  versionSeq = 0;
  lastVersion = null;
  usedVersions.clear();
  S.chat = {
    messages: [], busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null,
  };
  S.instance = { state: 'stopped' };
  S.settings = { chat: {} };
  document.activeElement = null;
}
async function openPreview() {
  i18n.setLanguage('en');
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
function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}
function makeHandler(state) {
  return async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
    if (cmd === 'byok_prepare_turn') {
      state.prepares.push(req.text);
      return 'ticket-' + state.prepares.length;
    }
    if (cmd === 'byok_review_turn') {
      state.reviews.push(req.id);
      if (req.id === 'ticket-1') return state.review1.promise;
      if (req.id === 'ticket-2') return state.review2.promise;
      throw new Error('unexpected review');
    }
    if (cmd === 'byok_cancel_turn') {
      state.cancels.push(req.id);
      return state.cancel1.promise;
    }
    throw new Error('unexpected bridge call ' + cmd);
  };
}
async function startPendingReview() {
  resetFixture();
  const state = {
    prepares: [], reviews: [], cancels: [],
    review1: deferred(), review2: deferred(), cancel1: deferred(),
  };
  handler = makeHandler(state);
  const active = await openPreview();
  typeInBox(active, 'ORIGINAL DRAFT');
  active.button.click();
  await flush();
  assert.deepEqual(state.reviews, ['ticket-1']);
  return { active, state };
}

test('late false cancel receipt during IME composition updates status in place without replacing textarea or selection', async () => {
  const { active, state } = await startPendingReview();
  active.button.click(); // Stop: immediate stopped warning and editable DOM
  await flush();
  assert.equal(active.html.includes(en['chat.turn_stopped']), true, 'immediate possible-send warning');
  const box = active.box;
  const statusNode = active.status;
  assert.ok(box && statusNode, 'editable box and turn status rendered');
  document.activeElement = box;
  box.selectionStart = 2;
  box.selectionEnd = 4;
  box.dispatchEvent(new Event('compositionstart', { bubbles: true }));
  box.value = '正在组字 composing';
  box.dispatchEvent(compositionInput());
  await flush();
  const callsBeforeReceipt = calls.length;

  state.cancel1.resolve(false);
  await flush();
  assert.equal(active.box, box, 'late receipt must not replace the active textarea');
  assert.equal(box.value, '正在组字 composing', 'late receipt must not overwrite in-progress composition');
  assert.equal(document.activeElement, box, 'focus remains on active textarea');
  assert.equal(box.selectionStart, 2);
  assert.equal(box.selectionEnd, 4);
  assert.equal(active.status, statusNode, 'status node updated in place');
  assert.equal(active.insertions, 0, 'existing status node is reused without insertion');
  assert.equal(statusNode.getAttribute('role'), 'status');
  assert.equal(statusNode.getAttribute('data-byok-turn-status'), 'turn');
  assert.equal(statusNode.textContent.includes(en['chat.turn_cancelled']), true, 'confirmed pre-handoff status updated');
  assert.equal(statusNode.textContent.includes(en['chat.turn_stopped']), false);
  assert.equal(calls.length, callsBeforeReceipt, 'status update makes no bridge calls');
  assert.equal(active.html.includes(en['chat.turn_cancelled']), false, 'HTML was not fully re-rendered');

  box.value = '组字完成 FINAL';
  box.dispatchEvent(new Event('compositionend', { bubbles: true }));
  box.dispatchEvent(new Event('input', { bubbles: true }));
  await flush();
  assert.equal(active.box, box);
  assert.equal(box.value, '组字完成 FINAL');
  assert.equal(calls.length, callsBeforeReceipt, 'committing composition sends nothing automatically');

  active.button.click();
  await flush();
  assert.deepEqual(state.prepares, ['ORIGINAL DRAFT', '组字完成 FINAL']);
  assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2']);
  state.review1.resolve('OLD LATE ANSWER');
  await flush();
  assert.equal(active.html.includes('OLD LATE ANSWER'), false);
  assert.equal(box.value, '组字完成 FINAL');
  state.review2.resolve('NEW CONFIRMED ANSWER');
  await flush();
  assert.equal(active.html.includes('NEW CONFIRMED ANSWER'), true);
  assert.equal(active.html.includes('OLD LATE ANSWER'), false);
  assert.equal(noSendOrSettings(), true);
});

test('late false cancel receipt preserves normal editing cursor and committed text while updating status in place', async () => {
  const { active, state } = await startPendingReview();
  active.button.click();
  await flush();
  const box = active.box;
  const statusNode = active.status;
  document.activeElement = box;
  box.value = 'edited stopped draft';
  box.dispatchEvent(new Event('input', { bubbles: true }));
  box.selectionStart = 3;
  box.selectionEnd = 7;
  await flush();
  state.cancel1.resolve(false);
  await flush();
  assert.equal(active.box, box, 'normal editing control not replaced');
  assert.equal(box.value, 'edited stopped draft');
  assert.equal(document.activeElement, box);
  assert.equal(box.selectionStart, 3);
  assert.equal(box.selectionEnd, 7);
  assert.equal(active.status, statusNode);
  assert.equal(statusNode.textContent.includes(en['chat.turn_cancelled']), true);
  assert.equal(active.html.includes(en['chat.turn_cancelled']), false, 'in-place status only');
  active.button.click();
  await flush();
  assert.deepEqual(state.prepares, ['ORIGINAL DRAFT', 'edited stopped draft']);
  assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2']);
  state.review1.resolve('OLD EDITED ANSWER');
  await flush();
  assert.equal(active.html.includes('OLD EDITED ANSWER'), false);
  state.review2.resolve('NEW EDITED ANSWER');
  await flush();
  assert.equal(active.html.includes('NEW EDITED ANSWER'), true);
  assert.equal(active.html.includes('OLD EDITED ANSWER'), false);
  assert.equal(noSendOrSettings(), true);
});

for (const mode of ['true', 'reject', 'never-settles']) {
  test(`late ${mode} cancel receipt keeps possible-send warning and active composition untouched`, async () => {
    const { active, state } = await startPendingReview();
    active.button.click();
    await flush();
    const box = active.box;
    const statusNode = active.status;
    document.activeElement = box;
    box.selectionStart = 4;
    box.selectionEnd = 6;
    box.dispatchEvent(new Event('compositionstart', { bubbles: true }));
    box.value = '保留组字 keep composing';
    box.dispatchEvent(compositionInput());
    await flush();
    if (mode === 'true') state.cancel1.resolve(true);
    else if (mode === 'reject') state.cancel1.reject('byok_stale');
    await flush();
    assert.equal(active.box, box);
    assert.equal(box.value, '保留组字 keep composing');
    assert.equal(document.activeElement, box);
    assert.equal(box.selectionStart, 4);
    assert.equal(box.selectionEnd, 6);
    assert.equal(active.status, statusNode);
    assert.equal(statusNode.textContent.includes(en['chat.turn_stopped']), true, 'possible-send warning preserved');
    assert.equal(statusNode.textContent.includes(en['chat.turn_cancelled']), false);
    state.review1.resolve('LATE OLD REPLY');
    await flush();
    assert.equal(active.box, box);
    assert.equal(box.value, '保留组字 keep composing');
    assert.equal(active.html.includes('LATE OLD REPLY'), false);
    assert.equal(noSendOrSettings(), true);
  });
}

test('missing status node is repaired beside review inside Chat root while outside-root decoy is ignored and composing control is untouched', async () => {
  const { active, state } = await startPendingReview();
  active.button.click();
  await flush();
  const box = active.box;
  const button = active.button;
  const oldStatus = active.status;
  assert.ok(oldStatus && box && button, 'stopped DOM nodes present before status removal');
  active.dropStatus();
  assert.equal(active.status, null);
  const decoy = { textContent: 'OUTSIDE ROOT DECOY' };
  const originalQuery = document.querySelector;
  document.querySelector = (sel) => {
    if (sel === '[data-byok-turn-status]' || sel === '[data-byok-turn-status="turn"]') return decoy;
    return originalQuery(sel);
  };
  document.activeElement = box;
  box.selectionStart = 2;
  box.selectionEnd = 5;
  box.dispatchEvent(new Event('compositionstart', { bubbles: true }));
  box.value = '缺节点组字 missing status';
  box.dispatchEvent(compositionInput());
  await flush();
  const callsBeforeReceipt = calls.length;
  state.cancel1.resolve(false);
  await flush();
  assert.equal(active.box, box, 'missing-status repair must not replace active textarea');
  assert.equal(active.button, button, 'missing-status repair must not replace review button');
  assert.equal(box.value, '缺节点组字 missing status', 'composition value preserved');
  assert.equal(document.activeElement, box);
  assert.equal(box.selectionStart, 2);
  assert.equal(box.selectionEnd, 5);
  assert.equal(active.insertions, 1, 'one status node inserted at reliable anchor');
  assert.ok(active.status, 'status node now exists inside current Chat root');
  assert.notEqual(active.status, oldStatus);
  assert.equal(active.status.getAttribute('role'), 'status');
  assert.equal(active.status.getAttribute('data-byok-turn-status'), 'turn');
  assert.equal(active.status.textContent.includes(en['chat.turn_cancelled']), true);
  assert.equal(decoy.textContent, 'OUTSIDE ROOT DECOY', 'outside-root decoy untouched');
  assert.equal(calls.length, callsBeforeReceipt, 'repair makes no bridge call');
  assert.equal(active.html.includes(en['chat.turn_cancelled']), false, 'repair does not rebuild innerHTML');
  document.querySelector = originalQuery;
  box.value = '组字结束 final';
  box.dispatchEvent(new Event('compositionend', { bubbles: true }));
  box.dispatchEvent(new Event('input', { bubbles: true }));
  await flush();
  assert.equal(active.box, box);
  assert.equal(box.value, '组字结束 final');
  state.review1.resolve('OLD MISSING STATUS ANSWER');
  await flush();
  assert.equal(active.html.includes('OLD MISSING STATUS ANSWER'), false);
  active.button.click();
  await flush();
  assert.deepEqual(state.prepares, ['ORIGINAL DRAFT', '组字结束 final']);
  assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2']);
  state.review2.resolve('NEW MISSING STATUS ANSWER');
  await flush();
  assert.equal(active.html.includes('NEW MISSING STATUS ANSWER'), true);
  assert.equal(active.html.includes('OLD MISSING STATUS ANSWER'), false);
  assert.equal(noSendOrSettings(), true);
});

test('stale cancel receipt after an explicit new Review does not rebuild DOM or overwrite the stopped/new status', async () => {
  const { active, state } = await startPendingReview();
  active.button.click();
  await flush();
  const stoppedBox = active.box;
  const stoppedStatus = active.status;
  assert.ok(stoppedBox && stoppedStatus);
  stoppedBox.value = 'STALE RECEIPT DRAFT';
  stoppedBox.dispatchEvent(new Event('input', { bubbles: true }));
  await flush();
  active.button.click(); // explicit new Review ticket-2 pending
  await flush();
  assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2']);
  const newBox = active.box;
  const newButton = active.button;
  const newStatus = active.status;
  assert.ok(newBox && newButton && newStatus);
  assert.notEqual(newBox, stoppedBox);
  assert.equal(newBox.value, 'STALE RECEIPT DRAFT');
  const callsBeforeReceipt = calls.length;
  const insertionsBeforeReceipt = active.insertions;
  state.cancel1.resolve(false); // stale receipt from old stopped context
  await flush();
  assert.equal(active.box, newBox, 'stale receipt must not rebuild textarea');
  assert.equal(active.button, newButton, 'stale receipt must not rebuild button');
  assert.equal(active.status, newStatus, 'stale receipt must not replace/update new job status');
  assert.equal(newStatus.textContent.includes(en['chat.turn_wait']), true);
  assert.equal(newStatus.textContent.includes(en['chat.byok_prior_uncertain']), true);
  assert.equal(newStatus.textContent.includes(en['chat.turn_cancelled']), false);
  assert.equal(newStatus.textContent.includes(en['chat.turn_stopped']), false);
  assert.equal(active.insertions, insertionsBeforeReceipt);
  assert.equal(calls.length, callsBeforeReceipt);
  state.review1.resolve('OLD STALE REVIEW');
  await flush();
  assert.equal(active.box, newBox);
  assert.equal(newBox.value, 'STALE RECEIPT DRAFT');
  assert.equal(active.html.includes('OLD STALE REVIEW'), false);
  state.review2.resolve('NEW AFTER STALE RECEIPT');
  await flush();
  assert.equal(active.html.includes('NEW AFTER STALE RECEIPT'), true);
  assert.equal(active.html.includes('OLD STALE REVIEW'), false);
  assert.equal(noSendOrSettings(), true);
});
