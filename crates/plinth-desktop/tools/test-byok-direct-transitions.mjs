// Direct-transition regression while BYOK composition is still open:
// configuration revoke, clear, return-local, and Check again (same/changed target).
// Uses real public page actions/frontend events and in-memory bridge/Fake DOM.
// Fake DOM limitation: no real WebView2 IME/focus/IPC/native undo behavior.
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { test } from 'node:test';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const UI = path.resolve(HERE, '..', 'ui');
const JS = path.join(UI, 'js');
assert.ok(existsSync(path.join(JS, 'screens/chat.js')) && existsSync(path.join(JS, 'compose.js')) &&
  existsSync(path.join(JS, 'screens/byok-rounds.mjs')) && existsSync(path.join(JS, 'api.js')));
const catalogs = {
  en: JSON.parse(readFileSync(path.join(UI, 'i18n', 'en.json'), 'utf8')),
  'zh-CN': JSON.parse(readFileSync(path.join(UI, 'i18n', 'zh-CN.json'), 'utf8')),
};

// ---------- in-memory guards + synthetic bridge ----------
const blocked = [];
const forbid = (name) => () => { blocked.push(name); throw new Error(`forbidden external call: ${name}`); };
globalThis.fetch = forbid('fetch');
globalThis.XMLHttpRequest = class { constructor() { forbid('XMLHttpRequest')(); } };
globalThis.WebSocket = class { constructor() { forbid('WebSocket')(); } };
globalThis.EventSource = class { constructor() { forbid('EventSource')(); } };
globalThis.window = globalThis;
globalThis.addEventListener = () => {};
globalThis.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
globalThis.requestAnimationFrame = () => 1;
globalThis.cancelAnimationFrame = () => {};
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.MutationObserver = class { observe() {} disconnect() {} };
globalThis.HTMLDialogElement = class {};
globalThis.location = { hash: '#/chat' };

const calls = [];
let handler = async () => { throw new Error('bridge not configured'); };
globalThis.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args && Object.prototype.hasOwnProperty.call(args, 'req') ? structuredClone(args.req) : undefined;
      calls.push({ cmd, req });
      return await handler(cmd, req);
    },
  },
  event: { listen: async () => () => {} },
};

// ---------- fake events/targets/DOM with focus + activeElement ----------
let docRef = null;
class FakeEvent {
  constructor(type, init = {}) {
    this.type = type;
    this.target = null;
    this.currentTarget = null;
    this.isComposing = !!init.isComposing;
    this.keyCode = init.keyCode;
    this.defaultPrevented = false;
    this.propagationStopped = false;
  }
  preventDefault() { this.defaultPrevented = true; }
  stopPropagation() { this.propagationStopped = true; }
}
class FakeTarget {
  constructor(id = '') {
    this.id = id;
    this._listeners = new Map();
  }
  addEventListener(type, fn, options) {
    if (typeof fn !== 'function') return;
    const capture = typeof options === 'boolean' ? options : !!options?.capture;
    const list = this._listeners.get(type) || [];
    list.push({ fn, capture, once: !!options?.once });
    this._listeners.set(type, list);
  }
  removeEventListener(type, fn, options) {
    const capture = typeof options === 'boolean' ? options : !!options?.capture;
    const list = this._listeners.get(type);
    if (!list) return;
    this._listeners.set(type, list.filter((l) => !(l.fn === fn && l.capture === capture)));
  }
  _listenersFor(type, capture) {
    return (this._listeners.get(type) || []).filter((l) => l.capture === capture);
  }
  dispatchEvent(evt) {
    if (!evt.target) evt.target = this;
    for (const capture of [true, false]) {
      const snapshot = (this._listeners.get(evt.type) || []).filter((l) => l.capture === capture);
      for (const l of snapshot) {
        if (evt.propagationStopped) return false;
        l.fn.call(this, evt);
        if (l.once) this.removeEventListener(evt.type, l.fn, capture);
      }
    }
    return !evt.defaultPrevented;
  }
}
class FakeElement extends FakeTarget {
  constructor(id = '') {
    super(id);
    this.value = '';
    this.checked = false;
    this.disabled = false;
    this.hidden = false;
    this.open = false;
    this.dataset = {};
    this.children = [];
    this.classList = { add() {}, remove() {}, contains: () => false };
    this.style = { setProperty() {} };
    this._view = null;
    this._connected = false;
  }
  get isConnected() { return this._connected; }
  focus() { if (docRef) docRef.activeElement = this; }
  blur() { if (docRef && docRef.activeElement === this) docRef.activeElement = null; }
  click() { this.dispatchEvent(new FakeEvent('click')); }
  select() {}
  setSelectionRange() {}
  setAttribute() {}
  getAttribute() { return null; }
  append() {}
  remove() { this._connected = false; this._view = null; }
  replaceChildren() {}
  querySelector() { return null; }
  querySelectorAll() { return []; }
  closest() { return null; }
  contains() { return false; }
  animate() { return { finished: Promise.resolve(), cancel() {} }; }
  getAnimations() { return []; }
  getBoundingClientRect() { return { height: 0, width: 0 }; }
}
class FakeDocument extends FakeTarget {
  constructor() {
    super('');
    this.documentElement = { lang: 'zh-CN', style: { setProperty() {} } };
    this.body = new FakeElement('body');
    this.hidden = false;
    this.activeElement = null;
  }
  querySelector(sel) {
    if (sel === '[data-view=chat]') return view;
    if (sel === '#byok-text') return dom.box;
    if (sel === '#byok-review') return dom.review;
    if (sel === '#byok-use-previous') return dom.checkbox;
    if (sel === '#byok-round-preview') return dom.previewButton;
    if (sel === '#byok-round-preview-text') return dom.previewNode;
    return null;
  }
  querySelectorAll() { return []; }
  createElement() { return new FakeElement(); }
  getAnimations() { return []; }
}

const view = new FakeElement('chat-view');
const PREVIEW_RE = /<pre\b[^>]*\bid="byok-round-preview-text"[^>]*>([\s\S]*?)<\/pre>/;
const decode = (s) => s.replace(/&(#x[0-9a-f]+|#\d+|amp|lt|gt|quot|apos);/gi, (m, e) => {
  const k = e.toLowerCase();
  if (k === 'amp') return '&';
  if (k === 'lt') return '<';
  if (k === 'gt') return '>';
  if (k === 'quot') return '"';
  if (k === 'apos' || k === '#39') return "'";
  if (k[0] === '#') return String.fromCodePoint(k[1] === 'x' ? Number.parseInt(k.slice(2), 16) : Number(k.slice(1)));
  return m;
});
const visiblePre = (raw) => {
  const s = decode(raw).replace(/\r\n?/g, '\n');
  return s.startsWith('\n') ? s.slice(1) : s;
};
let html = '';
let viewRenders = 0;
const dom = { box: null, review: null, checkbox: null, previewButton: null, previewNode: null, previewText: null, rawPreview: null };
const DOM_KEYS = ['box', 'review', 'checkbox', 'previewButton', 'previewNode'];
function detachDom() {
  for (const k of DOM_KEYS) {
    const n = dom[k];
    if (n) { n._connected = false; n._view = null; }
    dom[k] = null;
  }
  dom.previewText = null;
  dom.rawPreview = null;
}
Object.defineProperty(view, 'innerHTML', {
  get: () => html,
  set: (value) => {
    viewRenders++;
    detachDom();
    html = String(value);
    const mk = (id) => {
      const n = new FakeElement(id);
      n._connected = true;
      n._view = view;
      return n;
    };
    dom.box = html.includes('id="byok-text"') ? mk('byok-text') : null;
    dom.review = html.includes('id="byok-review"') ? mk('byok-review') : null;
    dom.checkbox = html.includes('id="byok-use-previous"') ? mk('byok-use-previous') : null;
    if (dom.checkbox) dom.checkbox.checked = /\bid="byok-use-previous"[^>]*\bchecked\b/.test(html);
    dom.previewButton = html.includes('id="byok-round-preview"') ? mk('byok-round-preview') : null;
    const m = html.match(PREVIEW_RE);
    if (m) {
      const pn = mk('byok-round-preview-text');
      pn.remove = () => {
        html = html.replace(PREVIEW_RE, '');
        pn._connected = false;
        pn._view = null;
        if (dom.previewNode === pn) {
          dom.previewNode = null;
          dom.rawPreview = null;
          dom.previewText = null;
        }
      };
      dom.previewNode = pn;
      dom.rawPreview = m[1];
      dom.previewText = visiblePre(m[1]);
    } else {
      dom.previewNode = null;
      dom.rawPreview = null;
      dom.previewText = null;
    }
  },
});
view.replaceChildren = () => {
  viewRenders++;
  detachDom();
  html = '';
};
view.contains = (node) => DOM_KEYS.some((k) => dom[k] === node);
view.querySelectorAll = (sel) => sel === '[id]'
  ? [dom.box, dom.review, dom.checkbox, dom.previewButton, dom.previewNode].filter((n) => n && n.id)
  : [];
view.querySelector = () => null;
const doc = new FakeDocument();
docRef = doc;
globalThis.document = doc;

function dispatchDomEvent(target, type, init = {}) {
  const evt = new FakeEvent(type, init);
  evt.target = target;
  for (const l of doc._listenersFor(type, true)) {
    if (evt.propagationStopped) break;
    evt.currentTarget = doc;
    l.fn.call(doc, evt);
    // watchInput/deferred listeners are not registered once in this harness.
  }
  if (!evt.propagationStopped) target.dispatchEvent(evt);
  if (!evt.propagationStopped) {
    for (const l of doc._listenersFor(type, false)) {
      evt.currentTarget = doc;
      l.fn.call(doc, evt);
    }
  }
  return evt;
}

// ---------- real UI modules from the copied layout ----------
const i18n = await import(pathToFileURL(path.join(JS, 'i18n.js')).href);
const store = await import(pathToFileURL(path.join(JS, 'store.js')).href);
const compose = await import(pathToFileURL(path.join(JS, 'compose.js')).href);
const chat = await import(pathToFileURL(path.join(JS, 'screens/chat.js')).href);
const { S } = store;
const { actions } = chat;
i18n.setCatalogs(catalogs);
i18n.resolve('zh-CN', 'zh-CN');

// ---------- reviewed main.js wiring record (3b1269fe, lines 348-359, 430-463) ----------
let deferredComposer = null; // main.js:432
const currentView = 'chat';
const fanOutInput = (e) => { chat.onInput?.(e); }; // main.js:348 (other screens do not touch BYOK private state)
compose.watchInput(doc, fanOutInput); // main.js:351
doc.addEventListener('change', (e) => { chat.onChange?.(e); }); // main.js:352-359 for chat
doc.addEventListener('compositionend', (e) => { // main.js:430-439
  if (e.target !== deferredComposer) return;
  deferredComposer = null;
  queueMicrotask(() => {
    if (currentView === 'chat' && e.target.isConnected) chat.render();
  });
}, true);
let subscriptionNotifications = 0;
const unsubscribe = store.subscribe((what) => { // main.js:440-463 chat-relevant guard
  if (what === 'guide') return;
  if (what === 'sample' || what === 'mstate' || what === 'mrequest') return;
  if (what === 'update') return;
  if (what === 'log' && currentView !== 'monitor') return;
  if (what === 'chat' && currentView !== 'chat') return;
  if (currentView === 'chat' && !['chat', 'instance', 'refresh'].includes(what)) return;
  subscriptionNotifications++;
  if (currentView === 'chat' && doc.activeElement?.id === 'chat-in' &&
      compose.composing(null, doc.activeElement) && (what !== 'chat' || !S.chat.busy)) {
    deferredComposer = doc.activeElement;
    return;
  }
  chat.update(what); // SCREENS[current].update(what) — real chat.update, no forced render
});

const PROFILE = Object.freeze({ keyRef: 'keyref-ime-A', baseUrl: 'https://example.invalid/v1', model: 'model-ime-A' });
const LOCAL_DRAFT = 'LOCAL-DRAFT-SENTINEL';
const ASK1 = '上一轮问题';
const ANSWER1 = '上一轮回答';
const DRAFT_BASE = '旧草稿-base';
const FINAL_INPUT = '最终组合输入-final😼';
const INTERMEDIATE_INPUT = '组合中-pinyin';
let ticketSeq = 0;
function configureBridge() {
  ticketSeq = 0;
  handler = async (cmd, req) => {
    switch (cmd) {
      case 'byok_get': return { ...PROFILE };
      case 'byok_check_target': return { ...PROFILE };
      case 'byok_prepare_turn': return `ticket-ime-${++ticketSeq}`;
      case 'byok_review_turn': return ANSWER1;
      case 'byok_cancel_turn': return true;
      case 'settings_get': return {};
      default: throw new Error(`unexpected synthetic bridge command ${cmd}`);
    }
  };
}
const settle = async (n = 20) => { for (let i = 0; i < n; i++) await new Promise((r) => setImmediate(r)); };

function resetForScenario() {
  configureBridge();
  doc.activeElement = null;
  chat.destroy();
  chat.clearChat();
  doc.activeElement = null;
  i18n.resolve('zh-CN', 'zh-CN');
  doc.documentElement.lang = 'zh-CN';
  S.instance = { state: 'stopped' };
  S.settings = { chat: {} };
  S.chat = { messages: [], busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null };
  chat.onInput({ target: { id: 'chat-in', value: LOCAL_DRAFT } });
  calls.length = 0;
  ticketSeq = 0;
  deferredComposer = null;
}

function typeInput(box, value) {
  box.value = value;
  dispatchDomEvent(box, 'input', { isComposing: false });
}
function clickPreviewNow() {
  assert.ok(dom.previewButton, 'preview button must exist');
  dom.previewButton.click();
}
async function clickReviewNow() {
  assert.ok(dom.review, 'review button must exist');
  const before = calls.length;
  dom.review.click();
  await settle();
  return calls.slice(before);
}

async function setupScenario() {
  resetForScenario();
  await actions['chat-byok']();
  await settle();
  assert.ok(dom.box, 'verified BYOK textarea');
  // Complete round 1 so previousRound/checkbox exists.
  typeInput(dom.box, ASK1);
  clickPreviewNow();
  assert.equal(dom.previewText, ASK1);
  await clickReviewNow();
  assert.ok(dom.box && dom.checkbox, 'round 1 completed; checkbox available');
  assert.equal(dom.checkbox.checked, false);
  // New current draft + old draft-only preview shown before composition.
  typeInput(dom.box, DRAFT_BASE);
  clickPreviewNow();
  assert.equal(dom.previewText, DRAFT_BASE);
  assert.equal(dom.checkbox.checked, false);
  const box = dom.box;
  box.focus();
  assert.equal(doc.activeElement, box);
  return { box };
}

function startComposition(box) {
  dispatchDomEvent(box, 'compositionstart', {});
  box.value = INTERMEDIATE_INPUT;
  dispatchDomEvent(box, 'input', { isComposing: true });
  box.value = FINAL_INPUT;
  dispatchDomEvent(box, 'input', { isComposing: true });
  assert.equal(dom.box, box, 'same box while composition open');
}

function focusAndToggleCheckbox() {
  assert.ok(dom.checkbox);
  const cb = dom.checkbox;
  cb.focus();
  assert.equal(doc.activeElement, cb);
  cb.checked = true;
  dispatchDomEvent(cb, 'input', {});
  dispatchDomEvent(cb, 'change', {});
  return cb;
}

function finishComposition(targetBox, dispatchFinalInput = true) {
  dispatchDomEvent(targetBox, 'compositionend', {});
  if (dispatchFinalInput) dispatchDomEvent(targetBox, 'input', { isComposing: false });
}

function previewSummary(label) {
  const text = dom.previewText;
  return {
    label,
    present: text !== null,
    text,
    includesFinalInput: text !== null && text.includes(FINAL_INPUT),
    includesOldDraft: text !== null && text.includes(DRAFT_BASE),
    includesPrevious: text !== null && text.startsWith('Previous round (selected Q&A)') && text.includes(ASK1) && text.includes(ANSWER1),
  };
}

const apiMod = await import(pathToFileURL(path.join(JS, 'api.js')).href);
const { byokChanges } = apiMod;
const PROFILE_B = Object.freeze({ keyRef: 'keyref-ime-B', baseUrl: PROFILE.baseUrl, model: 'model-ime-B' });
let bridgeMode = 'normal';
let targetSwitchPhase = 0;
let checkDeferred = null;

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

handler = async (cmd, req) => {
  switch (cmd) {
    case 'settings_get':
      return { chat: {} };
    case 'settings_set':
      return {};
    case 'byok_get':
      if (bridgeMode === 'target-switch' && targetSwitchPhase >= 1) return { ...PROFILE_B };
      return { ...PROFILE };
    case 'byok_check_target':
      if (bridgeMode === 'same-recheck') {
        const wait = deferred();
        checkDeferred = wait;
        return wait.promise;
      }
      if (bridgeMode === 'target-switch') {
        if (targetSwitchPhase === 0) {
          targetSwitchPhase = 1;
          throw 'byok_store';
        }
        targetSwitchPhase = 2;
        return { ...PROFILE_B };
      }
      return { ...PROFILE };
    case 'byok_prepare_turn':
      return 'ticket-direct-transitions-unexpected';
    case 'byok_review_turn':
      return ANSWER1;
    case 'byok_cancel_turn':
      return true;
    case 'chat_cancel':
      return undefined;
    default:
      throw new Error(`unexpected synthetic direct-transition bridge command ${cmd}`);
  }
};

function actionButtonTag(action) {
  const re = new RegExp('<button\\b[^>]*\\bdata-action="' + action + '"[^>]*>');
  return html.match(re)?.[0] ?? null;
}

function assertNoActionButton(action) {
  assert.equal(actionButtonTag(action), null, `no rendered [data-action="${action}"] button may be clicked`);
}

function assertEnabledAction(action) {
  const tag = actionButtonTag(action);
  assert.ok(tag, `rendered button [data-action="${action}"] must exist`);
  assert.equal(/\bdisabled(?:\s|=|>)|aria-disabled="true"/.test(tag), false,
    `rendered action ${action} must be enabled (no disabled bypass)`);
  return tag;
}

async function invokePublicAction(action) {
  assertEnabledAction(action);
  assert.equal(typeof actions[action], 'function');
  const result = actions[action]();
  if (result && typeof result.then === 'function') await result;
  await settle();
}

function assertEnabledPreviewButton() {
  const tag = html.match(/<button\b[^>]*\bid="byok-round-preview"[^>]*>/)?.[0];
  assert.ok(tag, 'rendered #byok-round-preview button must exist');
  assert.equal(/\bdisabled(?:\s|=|>)|\baria-disabled="true"/.test(tag), false,
    'rendered preview button must be enabled');
  assert.ok(dom.previewButton, 'preview button element');
}

function zeroAutoCalls() {
  return {
    prepare: calls.filter((c) => c.cmd === 'byok_prepare_turn').length,
    review: calls.filter((c) => c.cmd === 'byok_review_turn').length,
    cancel: calls.filter((c) => c.cmd === 'byok_cancel_turn').length,
  };
}

function assertNoUnauthorizedCalls(startedAt, where) {
  const slice = calls.slice(startedAt);
  assert.equal(slice.filter((c) => c.cmd === 'byok_prepare_turn').length, 0, `${where}: no unauthorized prepare`);
  assert.equal(slice.filter((c) => c.cmd === 'byok_review_turn').length, 0, `${where}: no unauthorized review`);
  assert.equal(slice.filter((c) => c.cmd === 'byok_cancel_turn').length, 0, `${where}: no unexpected cancel`);
}

function lateOldEvents(oldBox, lateValue = FINAL_INPUT) {
  oldBox.value = lateValue;
  dispatchDomEvent(oldBox, 'compositionend', {});
  dispatchDomEvent(oldBox, 'input', { isComposing: false });
}

function lateOldInput(oldBox, lateValue = FINAL_INPUT) {
  oldBox.value = lateValue;
  dispatchDomEvent(oldBox, 'input', { isComposing: false });
}

async function resetLocalViaPublicApi() {
  if (doc.activeElement && typeof doc.activeElement.blur === 'function') doc.activeElement.blur();
  chat.clearChat();
  chat.render();
  await settle();
  assert.ok(html.includes('id="chat-in"'), 'local Chat composer rendered');
  assert.equal(dom.box, null, 'local view has no BYOK textarea');
  assert.equal(dom.previewText, null, 'local view has no BYOK preview');
}

async function setupVerifiedComposition({ mode = 'normal' } = {}) {
  bridgeMode = 'normal';
  targetSwitchPhase = 0;
  checkDeferred = null;
  await resetLocalViaPublicApi();
  assertEnabledAction('chat-byok');
  await invokePublicAction('chat-byok');
  assert.ok(dom.box, 'verified BYOK textarea rendered');
  assert.equal(pendingButtonsAbsent('chat-clear'), true);

  // Establish a committed draft and an old explicit preview.
  dom.box.focus();
  typeInput(dom.box, DRAFT_BASE);
  assert.equal(dom.box.value, DRAFT_BASE);
  dom.box.blur();
  await store.refresh(['settings']);
  await settle();
  assertEnabledPreviewButton();
  dom.previewButton.click();
  await settle();
  assert.equal(dom.previewText, DRAFT_BASE, 'old preview shown before composition');

  // Begin a real composition; the visible box value is uncommitted FINAL_INPUT.
  const compBox = dom.box;
  compBox.focus();
  startComposition(compBox);
  assert.equal(dom.box, compBox, 'composition box remains current before transition');
  assert.equal(dom.box.value, FINAL_INPUT);
  assert.equal(dom.previewText, DRAFT_BASE);
  bridgeMode = mode;
  targetSwitchPhase = 0;
  checkDeferred = null;
  return { compBox };
}

function pendingButtonsAbsent(action) {
  return actionButtonTag(action) === null;
}

test('direct transitions during active BYOK composition invalidate immediately and reject late old-node events', async () => {
  // 1. Configuration revocation while composition is open.
  {
    const { compBox } = await setupVerifiedComposition();
    const callStart = calls.length;
    byokChanges.dispatchEvent(new Event('change'));
    const immediateHtml = html;
    const immediate = {
      boxPresent: dom.box !== null,
      previewPresent: dom.previewText !== null,
      previewNodeInHtml: html.includes('byok-round-preview-text'),
      oldTargetModelPresent: html.includes(PROFILE.model),
      committedDraftPresent: html.includes(DRAFT_BASE),
      uncommittedDraftPresent: html.includes(FINAL_INPUT),
    };
    lateOldEvents(compBox, FINAL_INPUT);
    const record = {
      scenario: 'config-revoke-while-composing',
      entry: 'real byokChanges EventTarget change event consumed by chat.js listener',
      immediate,
      lateOldEventsIgnored: html === immediateHtml && dom.box === null && dom.previewText === null,
      afterLate: {
        boxPresent: dom.box !== null,
        previewPresent: dom.previewText !== null,
        previewNodeInHtml: html.includes('byok-round-preview-text'),
        oldTargetModelPresent: html.includes(PROFILE.model),
        committedDraftPresent: html.includes(DRAFT_BASE),
        uncommittedDraftPresent: html.includes(FINAL_INPUT),
      },
      calls: zeroAutoCalls(),
      bridgeCommands: calls.slice(callStart).map((c) => c.cmd),
      fakeDomLimitation: 'Synthetic DOM/bridge; byokChanges change event is dispatched directly in memory, no real IPC/WebView2 IME.',
    };
    console.log('IME_DIRECT_TRANSITION_CASE ' + JSON.stringify(record));
    assert.equal(record.immediate.boxPresent, false, 'config revoke immediately removes BYOK textarea');
    assert.equal(record.immediate.previewPresent, false, 'config revoke immediately removes preview');
    assert.equal(record.immediate.previewNodeInHtml, false);
    assert.equal(record.immediate.oldTargetModelPresent, false, 'old target content must disappear');
    assert.equal(record.immediate.committedDraftPresent, false);
    assert.equal(record.immediate.uncommittedDraftPresent, false);
    assert.equal(record.lateOldEventsIgnored, true, 'late old input/compositionend cannot restore old target after revoke');
    assert.equal(record.afterLate.boxPresent, false);
    assert.equal(record.afterLate.previewPresent, false);
    assert.equal(record.afterLate.oldTargetModelPresent, false);
    assert.equal(record.afterLate.committedDraftPresent, false);
    assert.equal(record.afterLate.uncommittedDraftPresent, false);
    assertNoUnauthorizedCalls(callStart, 'config-revoke');
  }

  // 2. Clear while composition is open (no chat-clear button exists in BYOK preview).
  {
    const { compBox } = await setupVerifiedComposition();
    const callStart = calls.length;
    assertNoActionButton('chat-clear'); // do not click a non-existent BYOK-preview button
    chat.clearChat(); // exported real frontend clear entry; action chat-clear delegates to it
    const immediateHtml = html;
    const immediate = {
      htmlEmpty: html === '',
      boxPresent: dom.box !== null,
      previewPresent: dom.previewText !== null,
      oldTargetModelPresent: html.includes(PROFILE.model),
      committedDraftPresent: html.includes(DRAFT_BASE),
      uncommittedDraftPresent: html.includes(FINAL_INPUT),
      previewNodeInHtml: html.includes('byok-round-preview-text'),
    };
    lateOldEvents(compBox, FINAL_INPUT);
    const record = {
      scenario: 'clear-while-composing',
      entry: 'exported chat.clearChat() (chat-clear button is absent in BYOK preview and was not clicked)',
      clearButtonInPreview: actionButtonTag('chat-clear'),
      immediate,
      lateOldEventsIgnored: html === immediateHtml && html === '' && dom.box === null && dom.previewText === null,
      afterLate: {
        htmlEmpty: html === '',
        boxPresent: dom.box !== null,
        previewPresent: dom.previewText !== null,
        oldTargetModelPresent: html.includes(PROFILE.model),
        committedDraftPresent: html.includes(DRAFT_BASE),
        uncommittedDraftPresent: html.includes(FINAL_INPUT),
      },
      calls: zeroAutoCalls(),
      bridgeCommands: calls.slice(callStart).map((c) => c.cmd),
      fakeDomLimitation: 'Synthetic DOM/bridge; clearChat is a real exported frontend API, no real IPC/WebView2 IME.',
    };
    console.log('IME_DIRECT_TRANSITION_CASE ' + JSON.stringify(record));
    assert.equal(record.clearButtonInPreview, null, 'clear button is absent in BYOK preview; nothing was clicked');
    assert.equal(record.immediate.htmlEmpty, true, 'clearChat clears BYOK view immediately');
    assert.equal(record.immediate.boxPresent, false);
    assert.equal(record.immediate.previewPresent, false);
    assert.equal(record.immediate.oldTargetModelPresent, false);
    assert.equal(record.immediate.committedDraftPresent, false);
    assert.equal(record.immediate.uncommittedDraftPresent, false);
    assert.equal(record.lateOldEventsIgnored, true, 'late old events cannot repopulate cleared view');
    assert.equal(record.afterLate.htmlEmpty, true);
    assertNoUnauthorizedCalls(callStart, 'clear');
  }

  // 3. Return to local Chat through rendered enabled chat-local button while composing.
  {
    const { compBox } = await setupVerifiedComposition();
    const callStart = calls.length;
    await invokePublicAction('chat-local');
    const immediateHtml = html;
    const immediate = {
      localComposerPresent: html.includes('id="chat-in"'),
      boxPresent: dom.box !== null,
      previewPresent: dom.previewText !== null,
      oldTargetModelPresent: html.includes(PROFILE.model),
      committedDraftPresent: html.includes(DRAFT_BASE),
      uncommittedDraftPresent: html.includes(FINAL_INPUT),
      previewNodeInHtml: html.includes('byok-round-preview-text'),
    };
    lateOldEvents(compBox, FINAL_INPUT);
    const record = {
      scenario: 'return-local-while-composing',
      entry: 'rendered enabled [data-action="chat-local"] button -> public action',
      immediate,
      lateOldEventsIgnored: html === immediateHtml && dom.box === null && dom.previewText === null,
      afterLate: {
        localComposerPresent: html.includes('id="chat-in"'),
        boxPresent: dom.box !== null,
        previewPresent: dom.previewText !== null,
        oldTargetModelPresent: html.includes(PROFILE.model),
        committedDraftPresent: html.includes(DRAFT_BASE),
        uncommittedDraftPresent: html.includes(FINAL_INPUT),
      },
      calls: zeroAutoCalls(),
      bridgeCommands: calls.slice(callStart).map((c) => c.cmd),
      fakeDomLimitation: 'Synthetic DOM/bridge; rendered chat-local action invoked after enabled check, no real IPC/WebView2 IME.',
    };
    console.log('IME_DIRECT_TRANSITION_CASE ' + JSON.stringify(record));
    assert.equal(record.immediate.localComposerPresent, true, 'return renders local Chat');
    assert.equal(record.immediate.boxPresent, false, 'return removes BYOK textarea');
    assert.equal(record.immediate.previewPresent, false, 'return removes BYOK preview');
    assert.equal(record.immediate.oldTargetModelPresent, false);
    assert.equal(record.immediate.committedDraftPresent, false);
    assert.equal(record.immediate.uncommittedDraftPresent, false);
    assert.equal(record.lateOldEventsIgnored, true, 'late old events cannot restore BYOK target after return local');
    assert.equal(record.afterLate.boxPresent, false);
    assert.equal(record.afterLate.previewPresent, false);
    assert.equal(record.afterLate.oldTargetModelPresent, false);
    assertNoUnauthorizedCalls(callStart, 'return-local');
  }

  // 4a. Check again with same identity while composing: committed draft BASE may recover,
  // uncommitted FINAL_INPUT must not; old preview and old-node events must not leak.
  {
    const { compBox } = await setupVerifiedComposition({ mode: 'same-recheck' });
    const callStart = calls.length;
    assertEnabledAction('chat-byok');
    const actionPromise = actions['chat-byok']();
    assert.ok(checkDeferred, 'deferred byok_check_target captured');
    const checkingHtml = html;
    const checking = {
      boxPresent: dom.box !== null,
      previewPresent: dom.previewText !== null,
      previewNodeInHtml: html.includes('byok-round-preview-text'),
      oldTargetModelPresent: html.includes(PROFILE.model),
      committedDraftPresent: html.includes(DRAFT_BASE),
      uncommittedDraftPresent: html.includes(FINAL_INPUT),
      checkAgainButtonPresent: actionButtonTag('chat-byok') !== null,
    };
    lateOldEvents(compBox, FINAL_INPUT); // old composition ends during checking
    const lateDuringCheckingIgnored = html === checkingHtml && dom.box === null && dom.previewText === null;
    checkDeferred.resolve({ ...PROFILE });
    await actionPromise;
    await settle();
    const restored = {
      boxPresent: dom.box !== null,
      boxValue: dom.box?.value ?? null,
      previewPresent: dom.previewText !== null,
      previewNodeInHtml: html.includes('byok-round-preview-text'),
      targetModelPresent: html.includes(PROFILE.model),
      checkAgainButtonPresent: assertEnabledAction('chat-byok') !== null,
      uncommittedDraftPresent: html.includes(FINAL_INPUT),
    };
    lateOldInput(compBox, FINAL_INPUT); // additional late old input after verification
    const afterLate = {
      boxValue: dom.box?.value ?? null,
      previewPresent: dom.previewText !== null,
      previewNodeInHtml: html.includes('byok-round-preview-text'),
      uncommittedDraftPresent: html.includes(FINAL_INPUT),
    };
    const record = {
      scenario: 'recheck-same-identity-while-composing',
      entry: 'rendered enabled [data-action="chat-byok"] button -> public action; deferred check response resolves same profile',
      checking,
      lateDuringCheckingIgnored,
      restored,
      afterLate,
      calls: zeroAutoCalls(),
      bridgeCommands: calls.slice(callStart).map((c) => c.cmd),
      fakeDomLimitation: 'Synthetic DOM/bridge; same-identity check response deferred in memory, no real IPC/WebView2 IME.',
    };
    console.log('IME_DIRECT_TRANSITION_CASE ' + JSON.stringify(record));
    assert.equal(record.checking.boxPresent, false, 'checking immediately removes active textarea');
    assert.equal(record.checking.previewPresent, false, 'checking immediately removes old preview');
    assert.equal(record.checking.previewNodeInHtml, false);
    assert.equal(record.checking.oldTargetModelPresent, false);
    assert.equal(record.checking.committedDraftPresent, false);
    assert.equal(record.checking.uncommittedDraftPresent, false);
    assert.equal(record.checking.checkAgainButtonPresent, false, 'checking view has no clickable Check again');
    assert.equal(record.lateDuringCheckingIgnored, true, 'old compositionend/input cannot write during checking');
    assert.equal(record.restored.boxPresent, true);
    assert.equal(record.restored.boxValue, DRAFT_BASE, 'same identity restores only the committed draft BASE');
    assert.equal(record.restored.previewPresent, false, 'old preview is not restored');
    assert.equal(record.restored.previewNodeInHtml, false);
    assert.equal(record.restored.targetModelPresent, true, 'same verified target shown');
    assert.equal(record.restored.checkAgainButtonPresent, true);
    assert.equal(record.restored.uncommittedDraftPresent, false, 'uncommitted FINAL_INPUT never committed/restored');
    assert.equal(record.afterLate.boxValue, DRAFT_BASE, 'late old input cannot overwrite restored committed draft');
    assert.equal(record.afterLate.previewPresent, false);
    assert.equal(record.afterLate.previewNodeInHtml, false);
    assert.equal(record.afterLate.uncommittedDraftPresent, false);
    assertNoUnauthorizedCalls(callStart, 'recheck-same');
  }

  // 4b. Check again with changed target: first check fails/unavailable invalidates old target,
  // second public Check again verifies different profile B; neither committed A draft nor
  // uncommitted composition text may carry over, and late old events remain rejected.
  {
    const { compBox } = await setupVerifiedComposition({ mode: 'target-switch' });
    const callStart = calls.length;
    assertEnabledAction('chat-byok');
    const firstCheck = actions['chat-byok'](); // previous A check -> deferred? handler throws byok_store sync handler async rejection
    const checkingHtml = html;
    const checking = {
      boxPresent: dom.box !== null,
      previewPresent: dom.previewText !== null,
      oldTargetModelPresent: html.includes(PROFILE.model),
      committedDraftPresent: html.includes(DRAFT_BASE),
      uncommittedDraftPresent: html.includes(FINAL_INPUT),
      previewNodeInHtml: html.includes('byok-round-preview-text'),
      checkAgainButtonPresent: actionButtonTag('chat-byok') !== null,
    };
    lateOldEvents(compBox, FINAL_INPUT); // old composition ends during first check
    const lateDuringCheckingIgnored = html === checkingHtml && dom.box === null && dom.previewText === null;
    await firstCheck;
    await settle();
    const unavailableView = {
      boxPresent: dom.box !== null,
      previewPresent: dom.previewText !== null,
      oldTargetModelPresent: html.includes(PROFILE.model),
      committedDraftPresent: html.includes(DRAFT_BASE),
      uncommittedDraftPresent: html.includes(FINAL_INPUT),
      previewNodeInHtml: html.includes('byok-round-preview-text'),
    };
    assertEnabledAction('chat-byok'); // rendered unavailable Check again must be enabled
    await invokePublicAction('chat-byok'); // second check: saved profile B verified
    const switched = {
      boxPresent: dom.box !== null,
      boxValue: dom.box?.value ?? null,
      previewPresent: dom.previewText !== null,
      previewNodeInHtml: html.includes('byok-round-preview-text'),
      oldTargetModelPresent: html.includes(PROFILE.model),
      newTargetModelPresent: html.includes(PROFILE_B.model),
      committedDraftPresent: html.includes(DRAFT_BASE),
      uncommittedDraftPresent: html.includes(FINAL_INPUT),
    };
    lateOldInput(compBox, FINAL_INPUT); // late old input after switched profile verified
    const afterLate = {
      boxValue: dom.box?.value ?? null,
      previewPresent: dom.previewText !== null,
      previewNodeInHtml: html.includes('byok-round-preview-text'),
      oldTargetModelPresent: html.includes(PROFILE.model),
      newTargetModelPresent: html.includes(PROFILE_B.model),
      committedDraftPresent: html.includes(DRAFT_BASE),
      uncommittedDraftPresent: html.includes(FINAL_INPUT),
    };
    const record = {
      scenario: 'recheck-changed-target-while-composing',
      entry: 'rendered enabled [data-action="chat-byok"] twice through public action: verified A -> unavailable/byok_store -> saved profile B verified',
      checking,
      lateDuringCheckingIgnored,
      unavailableView,
      switched,
      afterLate,
      calls: zeroAutoCalls(),
      bridgeCommands: calls.slice(callStart).map((c) => c.cmd),
      fakeDomLimitation: 'Synthetic DOM/bridge; target-switch responses (byok_store then B) supplied by synthetic backend, no real credentials/IPC/WebView2 IME.',
    };
    console.log('IME_DIRECT_TRANSITION_CASE ' + JSON.stringify(record));
    assert.equal(record.checking.boxPresent, false, 'first Check again removes textarea immediately');
    assert.equal(record.checking.previewPresent, false, 'first Check again removes old preview');
    assert.equal(record.checking.oldTargetModelPresent, false);
    assert.equal(record.checking.committedDraftPresent, false);
    assert.equal(record.checking.uncommittedDraftPresent, false);
    assert.equal(record.checking.previewNodeInHtml, false);
    assert.equal(record.checking.checkAgainButtonPresent, false, 'no Check again clickable while checking');
    assert.equal(record.lateDuringCheckingIgnored, true);
    assert.equal(record.unavailableView.boxPresent, false);
    assert.equal(record.unavailableView.previewPresent, false);
    assert.equal(record.unavailableView.oldTargetModelPresent, false);
    assert.equal(record.unavailableView.committedDraftPresent, false);
    assert.equal(record.unavailableView.uncommittedDraftPresent, false);
    assert.equal(record.unavailableView.previewNodeInHtml, false);
    assert.equal(record.switched.boxPresent, true);
    assert.equal(record.switched.boxValue, '', 'changed target must not inherit committed or uncommitted A draft');
    assert.equal(record.switched.previewPresent, false);
    assert.equal(record.switched.previewNodeInHtml, false);
    assert.equal(record.switched.oldTargetModelPresent, false, 'old target model/content must not remain');
    assert.equal(record.switched.newTargetModelPresent, true, 'new profile B rendered');
    assert.equal(record.switched.committedDraftPresent, false);
    assert.equal(record.switched.uncommittedDraftPresent, false);
    assert.equal(record.afterLate.boxValue, '', 'late old input cannot populate changed target');
    assert.equal(record.afterLate.previewPresent, false);
    assert.equal(record.afterLate.previewNodeInHtml, false);
    assert.equal(record.afterLate.oldTargetModelPresent, false);
    assert.equal(record.afterLate.newTargetModelPresent, true);
    assert.equal(record.afterLate.committedDraftPresent, false);
    assert.equal(record.afterLate.uncommittedDraftPresent, false);
    assertNoUnauthorizedCalls(callStart, 'recheck-changed');
  }

  assert.equal(blocked.length, 0, 'no forbidden network/process primitive used');
  console.log('IME_DIRECT_TRANSITIONS_ALL_OK ' + JSON.stringify({
    scenarios: ['config-revoke', 'clear', 'return-local', 'recheck-same-identity', 'recheck-changed-target'],
    allOldNodesRejected: true,
    allNoUnauthorizedPrepare: true,
    boundary: 'Fake DOM + synthetic Tauri bridge event order only; no real WebView2 IME/focus/IPC/native undo verification.',
  }));
});
