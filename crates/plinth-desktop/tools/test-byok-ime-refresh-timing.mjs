// Targeted timing probes for the IME deferred-rerender fix: second composition
// before a queued rerender microtask, final input after the microtask, and
// configuration revocation after a queued rerender. Uses real compose.js,
// real store.notify/chat.update and synthetic in-memory bridge/DOM only.
// main.js is not in this minimal UI layout; subscribe/change guards are copied
// from the reviewed main.js record. Fake DOM limitation: it does not emit
// implicit blur/compositionend on focus changes or node removal; all event
// orders below are supplied explicitly by the test.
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
      if (cmd === 'byok_get_turn_version') assert.deepEqual(args, {}, 'byok_get_turn_version must carry no request fields');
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
  let versionSeq = 0;
  let lastVersion = null;
  const usedVersions = new Set();
  handler = async (cmd, req) => {
    switch (cmd) {
      case 'byok_get': return { ...PROFILE };
      case 'byok_check_target': return { ...PROFILE };
      case 'byok_get_turn_version':
        assert.equal(req, undefined, 'version read carries no request fields');
        versionSeq += 1;
        lastVersion = `opaque-version-${versionSeq}`;
        return lastVersion;
      case 'byok_prepare_turn':
        assert.deepEqual(Object.keys(req).sort(), ['expectedVersion', 'keyRef', 'text'], 'prepare request carries exact keyRef, text, expectedVersion fields');
        assert.equal(req.expectedVersion, lastVersion, 'prepare must use the immediately preceding per-transaction version');
        assert.equal(usedVersions.has(req.expectedVersion), false, 'opaque version is single-use per transaction');
        usedVersions.add(req.expectedVersion);
        return `ticket-ime-${++ticketSeq}`;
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
  const round1Review = await clickReviewNow();
  assert.deepEqual(round1Review.map((c) => c.cmd), ['byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn'],
    'round 1 explicit review must read one version then prepare exactly once and review once');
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
const COMPEND_TEXT = '组合结束文本-compend';
const SECOND_COMP_TEXT = '第二次组字-input';
const LATE_FINAL_TEXT = '微任务后尾随-input';
const waitMacrotask = () => new Promise((resolve) => setImmediate(resolve));

test('timing-probe/1-second-composition-begins-before-queued-rerender-microtask', async () => {
  resetForScenario();
  const { box } = await setupScenario();
  const rendersBefore = viewRenders;
  const callsBefore = calls.length;
  startComposition(box);
  box.value = COMPEND_TEXT;
  dispatchDomEvent(box, 'input', { isComposing: true });
  store.notify('instance'); // patched update sets deferredByokBox and returns
  // Queue deferred rerender microtask from compositionend, then synchronously
  // start a second composition on the same box before yielding to microtasks.
  dispatchDomEvent(box, 'compositionend', {});
  dispatchDomEvent(box, 'compositionstart', {});
  box.value = '第二次组字中';
  dispatchDomEvent(box, 'input', { isComposing: true });
  box.value = SECOND_COMP_TEXT;
  dispatchDomEvent(box, 'input', { isComposing: true });
  const boxBeforeMicrotask = dom.box;
  await waitMacrotask(); // queued renderPreview microtask runs here
  const boxAfterMicrotask = dom.box;
  const valueAfterMicrotask = dom.box?.value ?? null;
  const replacedDuringSecond = boxAfterMicrotask !== boxBeforeMicrotask;
  finishComposition(box, true); // second composition ends on old/detached box after render
  const valueAfterSecondEnd = dom.box?.value ?? null;
  const record = {
    scenario: 'second-composition-before-queued-rerender',
    fakeDomLimitation: 'second compositionstart is dispatched synchronously in the same task after compositionend queued the microtask; Fake DOM does not model real WebView2 IME/event-loop ordering',
    firstCompEndValue: COMPEND_TEXT,
    secondCompText: SECOND_COMP_TEXT,
    renderDuringSecondComposition: replacedDuringSecond,
    renderPasses: viewRenders - rendersBefore,
    boxValueAfterMicrotask: valueAfterMicrotask,
    boxValueAfterSecondCompositionEnd: valueAfterSecondEnd,
    automaticCallCommands: calls.slice(callsBefore).map((c) => c.cmd),
  };
  console.log('IME_TIMING_PROBE_CASE_1 ' + JSON.stringify(record));
  assert.equal(replacedDuringSecond, false,
    'queued deferred rerender must not replace the textarea while a second composition is open');
  assert.equal(valueAfterMicrotask, SECOND_COMP_TEXT,
    'second composition input must remain in the active textarea');
  assert.equal(valueAfterSecondEnd, SECOND_COMP_TEXT,
    'second composition final input must survive its compositionend');
  assert.equal(record.automaticCallCommands.length, 0, 'no automatic bridge calls');
});

test('timing-probe/2-final-input-arrives-after-queued-rerender-microtask', async () => {
  resetForScenario();
  const { box } = await setupScenario();
  const callsBefore = calls.length;
  startComposition(box);
  box.value = COMPEND_TEXT;
  dispatchDomEvent(box, 'input', { isComposing: true });
  store.notify('instance'); // sets deferredByokBox while composition is open
  dispatchDomEvent(box, 'compositionend', {}); // syncDraft + queue deferred renderPreview
  await waitMacrotask(); // renderPreview microtask replaces the textarea
  const boxAfterMicrotask = dom.box;
  const valueAfterMicrotask = dom.box?.value ?? null;
  // Late final input arrives only after the microtask, targeting the old detached box.
  box.value = LATE_FINAL_TEXT;
  dispatchDomEvent(box, 'input', { isComposing: false });
  const valueAfterLateInput = dom.box?.value ?? null;
  const record = {
    scenario: 'final-input-after-queued-rerender-microtask',
    fakeDomLimitation: 'late final input is dispatched to the old detached box after yielding a macrotask; Fake DOM supplies target/value and does not model real WebView2 task scheduling or detached-node delivery',
    compendValue: COMPEND_TEXT,
    lateFinalValue: LATE_FINAL_TEXT,
    boxReplacedAfterMicrotask: boxAfterMicrotask !== box,
    boxValueAfterMicrotask: valueAfterMicrotask,
    boxValueAfterLateInput: valueAfterLateInput,
    automaticCallCommands: calls.slice(callsBefore).map((c) => c.cmd),
  };
  console.log('IME_TIMING_PROBE_CASE_2 ' + JSON.stringify(record));
  assert.equal(valueAfterLateInput, LATE_FINAL_TEXT,
    'final input arriving after the deferred render microtask must not be lost');
  assert.equal(record.automaticCallCommands.length, 0, 'no automatic bridge calls');
});

test('timing-probe/3-configuration-revoke-clears-deferred-and-queued-microtask', async () => {
  resetForScenario();
  const { box } = await setupScenario();
  const rendersBefore = viewRenders;
  const callsBefore = calls.length;
  startComposition(box);
  box.value = COMPEND_TEXT;
  dispatchDomEvent(box, 'input', { isComposing: true });
  store.notify('instance'); // deferredByokBox is set while composition is open
  // Queue deferred rerender from compend, then revoke configuration synchronously
  // in the same task before yielding to the queued microtask.
  dispatchDomEvent(box, 'compositionend', {});
  byokChanges.dispatchEvent(new Event('change'));
  const rendersAfterRevoke = viewRenders;
  const boxAfterRevoke = dom.box;
  const previewAfterRevoke = dom.previewText;
  const htmlAfterRevoke = html;
  await waitMacrotask();
  const record = {
    scenario: 'configuration-revoke-after-queued-deferred-microtask',
    fakeDomLimitation: 'byokChanges change event is dispatched synchronously after compositionend in the same task; real config mutation IPC/event timing is not modeled',
    compendValue: COMPEND_TEXT,
    rendersImmediatelyAfterRevoke: rendersAfterRevoke - rendersBefore,
    staleMicrotaskRenderPassesAfterRevoke: viewRenders - rendersAfterRevoke,
    boxPresentAfterRevoke: boxAfterRevoke !== null,
    previewPresentAfterRevoke: previewAfterRevoke !== null,
    boxPresentAfterWait: dom.box !== null,
    previewPresentAfterWait: dom.previewText !== null,
    visibleCompendAfterRevoke: htmlAfterRevoke.includes(COMPEND_TEXT),
    visibleCompendAfterWait: html.includes(COMPEND_TEXT),
    visibleOldDraftAfterRevoke: htmlAfterRevoke.includes(DRAFT_BASE),
    automaticCallCommands: calls.slice(callsBefore).map((c) => c.cmd),
  };
  console.log('IME_TIMING_PROBE_CASE_3 ' + JSON.stringify(record));
  assert.equal(boxAfterRevoke, null, 'configuration revoke must replace the verified BYOK view');
  assert.equal(previewAfterRevoke, null, 'configuration revoke must not keep the old preview');
  assert.equal(viewRenders, rendersAfterRevoke,
    'queued deferred microtask must not render again after configuration revoke');
  assert.equal(dom.box, null);
  assert.equal(dom.previewText, null);
  assert.equal(html.includes(COMPEND_TEXT), false,
    'configuration revoke must not restore the old composition draft');
  assert.equal(html.includes(DRAFT_BASE), false,
    'configuration revoke must not restore the old draft text');
  assert.equal(record.automaticCallCommands.length, 0, 'no automatic bridge calls');
});
