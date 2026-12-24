// Late capability-resolution regression for the IME BYOK path. Exercises public
// page/store actions: local Chat render while running starts chat_capabilities,
// switch to BYOK via rendered enabled action, compose, then resolve capability
// after switching. Uses real compose.js/chat.js/store.js and synthetic in-memory
// bridge/DOM only. Fake DOM limitation: no real WebView2 IME/focus/task ordering.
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

const pendingCaps = [];
const CAPS_RUNNING_MODEL = PROFILE.model;
const [RUNNING_INSTANCE, RESTARTED_INSTANCE] = [
  Object.freeze({
    state: 'running', name: CAPS_RUNNING_MODEL, alias: CAPS_RUNNING_MODEL,
    file: 'caps-model.gguf', pid: 1234, started_ms: 1000, ctx: 4096, vram_mb: 1024, port: 8080,
  }),
  Object.freeze({
    state: 'running', name: CAPS_RUNNING_MODEL, alias: CAPS_RUNNING_MODEL,
    file: 'caps-model.gguf', pid: 2345, started_ms: 2000, ctx: 4096, vram_mb: 1024, port: 8081,
  }),
];
let backendInstance = RUNNING_INSTANCE;

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

handler = async (cmd, req) => {
  switch (cmd) {
    case 'instance_status':
      return { instance: { ...backendInstance }, launch_spec: null };
    case 'gateway_status':
      return { listening: true, base_url: 'http://127.0.0.1:8080', mock: false };
    case 'settings_get':
      return { chat: {} };
    case 'settings_set':
      return {};
    case 'chat_capabilities': {
      const wait = deferred();
      pendingCaps.push(wait);
      return wait.promise;
    }
    case 'byok_get':
      return { ...PROFILE };
    case 'byok_check_target':
      return { ...PROFILE };
    case 'byok_prepare_turn':
      return 'ticket-caps-unexpected';
    case 'byok_review_turn':
      return ANSWER1;
    case 'byok_cancel_turn':
      return true;
    case 'chat_cancel':
      return undefined;
    default:
      throw new Error(`unexpected synthetic bridge command ${cmd}`);
  }
};

function countBridge(cmd) { return calls.filter((c) => c.cmd === cmd).length; }

function assertEnabledActionButton(action) {
  const re = new RegExp('<button\\b[^>]*\\bdata-action="' + action + '"[^>]*>');
  const m = html.match(re);
  assert.ok(m, `rendered button [data-action="${action}"] must exist`);
  assert.equal(/\bdisabled(?:\s|=|>)|aria-disabled="true"/.test(m[0]), false,
    `rendered action ${action} must be enabled (no disabled bypass)`);
  return m[0];
}

async function invokePublicAction(action) {
  assertEnabledActionButton(action);
  assert.equal(typeof actions[action], 'function', `public action ${action}`);
  const result = actions[action]();
  if (result && typeof result.then === 'function') await result;
  await settle();
}

function assertEnabledPreviewButton() {
  const m = html.match(/<button\b[^>]*\bid="byok-round-preview"[^>]*>/);
  assert.ok(m, 'rendered #byok-round-preview button must exist');
  assert.equal(/\bdisabled(?:\s|=|>)|\baria-disabled="true"/.test(m[0]), false,
    'rendered preview button must be enabled (no disabled bypass)');
  assert.ok(dom.previewButton, 'preview button element');
}

test('caps-late/repro: capabilities resolved during BYOK composition must retain final text, exact preview, and make no automatic prepare', async () => {
  calls.length = 0;

  // Public local page setup: refresh store state (running instance) and render Chat.
  await store.refresh(['instance', 'gateway', 'settings']);
  await settle();
  assert.equal(pendingCaps.length, 1, 'local Chat render on running instance must start chat_capabilities');
  chat.render(); // same public route render; capsFor already matches, no second query
  await settle();
  assert.equal(pendingCaps.length, 1, 'route render must reuse the pending capabilities query');
  assert.ok(assertEnabledActionButton('chat-byok'), 'local Chat BYOK entry rendered enabled');

  // Switch to BYOK through rendered enabled action (same handler main click router calls).
  await invokePublicAction('chat-byok');
  assert.ok(dom.box, 'verified BYOK textarea rendered');
  assert.equal(pendingCaps.length, 1, 'capabilities request remains pending after switching to BYOK');

  // Type base draft into rendered #byok-text (no disabled preview bypass).
  dom.box.focus();
  typeInput(dom.box, DRAFT_BASE);
  assert.equal(dom.box.value, DRAFT_BASE);

  // Compose final text while capability request is still pending.
  const compositionBox = dom.box;
  startComposition(compositionBox); // sets composing value/intermediate + FINAL_INPUT inputs
  assert.equal(dom.box, compositionBox);

  const rendersBeforeCaps = viewRenders;
  pendingCaps[0].resolve({ model: CAPS_RUNNING_MODEL, vision: true });
  await settle(30);
  const rendersOnCapsResolve = viewRenders - rendersBeforeCaps;
  const textareaAfterCapsResolve = dom.box?.value ?? null;

  // Finish the original composition (the box that owned the composition).
  finishComposition(compositionBox, true);
  const valueAfterCompositionEnd = dom.box?.value ?? null;
  const previewAfterCompositionEnd = dom.previewText;

  // A normal post-composition background refresh (after focus leaves the textarea)
  // renders the current state and enables the rendered preview button publicly.
  dom.box?.blur();
  assert.equal(doc.activeElement, null, 'post-composition refresh occurs after focus leaves textarea');
  const rendersBeforePostEndRefresh = viewRenders;
  await store.refresh(['settings']);
  await settle();
  const postEndRefreshRenders = viewRenders - rendersBeforePostEndRefresh;
  const finalDraft = dom.box?.value ?? null;

  // Explicit preview via rendered enabled button; no review/prepare click.
  assertEnabledPreviewButton();
  dom.previewButton.click();
  await settle();
  const explicitPreviewText = dom.previewText;
  const finalDraftAfterExplicit = dom.box?.value ?? null;

  const record = {
    scenario: 'late-local-capabilities-resolve-during-byok-composition',
    publicActions: [
      'store.refresh(instance/gateway/settings) -> main-like subscribe -> chat.update local render',
      'chat.render() route render',
      'rendered enabled [data-action=chat-byok] -> actions chat-byok',
      'type base draft into rendered #byok-text',
      'compositionstart + composing inputs to final text',
      'resolve pending chat_capabilities response',
      'compositionend + final input on original box',
      'blur textarea -> normal store.refresh(settings) -> chat.update refresh render',
      'rendered enabled #byok-round-preview click -> explicit preview',
    ],
    fakeDomLimitation: 'Public actions and deferred capability promise are simulated in memory; Fake DOM has no real WebView2 IME/focus/microtask/event-loop timing and no native edit/undo history.',
    capsRequestsStartedDuringLocalRender: 1,
    textareaAfterCapsResolve,
    renderPassesOnCapsResolve: rendersOnCapsResolve,
    valueAfterCompositionEnd,
    postEndRefreshRenderPasses: postEndRefreshRenders,
    finalDraft,
    previewAfterCompositionEnd,
    explicitPreviewText,
    finalDraftAfterExplicit,
    expectedFinalDraft: FINAL_INPUT,
    expectedPreviewText: FINAL_INPUT,
    chatCapabilitiesCalls: countBridge('chat_capabilities'),
    automaticPrepareCalls: countBridge('byok_prepare_turn'),
    automaticReviewCalls: countBridge('byok_review_turn'),
    automaticCancelCalls: countBridge('byok_cancel_turn'),
    bridgeCommands: calls.map((c) => c.cmd),
  };
  console.log('IME_CAPS_LATE_CASE ' + JSON.stringify(record));

  assert.equal(record.chatCapabilitiesCalls, 1, 'capabilities queried once after local render');
  assert.equal(record.automaticPrepareCalls, 0, 'no automatic prepare call');
  assert.equal(record.automaticReviewCalls, 0, 'no automatic review call');
  assert.equal(record.automaticCancelCalls, 0, 'no automatic cancel call');
  assert.equal(record.finalDraft, FINAL_INPUT,
    'capabilities resolving during BYOK composition must retain final composition text');
  assert.equal(record.finalDraftAfterExplicit, FINAL_INPUT,
    'returning from composition with late capabilities must retain final text after explicit preview');
  assert.equal(record.explicitPreviewText, FINAL_INPUT,
    'explicit preview after late capabilities must show exact final composition text');

  // Return to local Chat through rendered enabled action: late capability state must be visible.
  await invokePublicAction('chat-local');
  const availableLabel = catalogs['zh-CN']['chat.available'];
  const noVisionHint = catalogs['zh-CN']['chat.pictures_need_a_vision_model'];
  const localAvailableCount = html.split(availableLabel).length - 1;
  const returnedLocal = {
    scenario: 'return-local-after-late-capabilities',
    fakeDomLimitation: 'Fake DOM local capability badges are rendered-template assertions only; no real WebView2/canvas host check.',
    returnedToLocal: html.includes('id="chat-in"'),
    availableBadgeOccurrences: localAvailableCount,
    visionTrueHintPresent: html.includes(noVisionHint),
    pendingCapabilitiesQueries: pendingCaps.length,
    unexpectedPrepareCalls: countBridge('byok_prepare_turn'),
    unexpectedReviewCalls: countBridge('byok_review_turn'),
  };
  console.log('IME_CAPS_LATE_LOCAL_RETURN ' + JSON.stringify(returnedLocal));
  assert.equal(returnedLocal.returnedToLocal, true, 'return action must render local Chat');
  assert.ok(returnedLocal.availableBadgeOccurrences >= 2,
    'returned local view must show text+image available from late vision=true capabilities');
  assert.equal(returnedLocal.visionTrueHintPresent, false,
    'vision=true local capabilities must not show no-vision hint');
  assert.equal(returnedLocal.pendingCapabilitiesQueries, 1,
    'returning local must reuse resolved capability state without another query');
  assert.equal(returnedLocal.unexpectedPrepareCalls, 0);
  assert.equal(returnedLocal.unexpectedReviewCalls, 0);

  // Separate normal local capability update: new running instance identity triggers a new query.
  backendInstance = RESTARTED_INSTANCE;
  const beforeLocalQueryCount = pendingCaps.length;
  await store.refresh(['instance', 'gateway', 'settings']);
  await settle();
  assert.equal(pendingCaps.length, beforeLocalQueryCount + 1,
    'refreshing to a new running instance must start a fresh capability query on local Chat');
  const localCapsQuery = pendingCaps[pendingCaps.length - 1];
  const rendersBeforeLocalResolve = viewRenders;
  localCapsQuery.resolve({ model: CAPS_RUNNING_MODEL, vision: false });
  await settle(30);
  const localRenderDelta = viewRenders - rendersBeforeLocalResolve;
  const localNormal = {
    scenario: 'local-visible-normal-capability-update',
    fakeDomLimitation: 'Fake DOM local capability badge/hint checks only; no real WebView2 host render.',
    localRenderPassesOnResolve: localRenderDelta,
    visionFalseHintVisible: html.includes(noVisionHint),
    pendingCapabilitiesQueries: pendingCaps.length,
    unexpectedPrepareCalls: countBridge('byok_prepare_turn'),
    unexpectedReviewCalls: countBridge('byok_review_turn'),
  };
  console.log('IME_CAPS_LATE_LOCAL_NORMAL ' + JSON.stringify(localNormal));
  assert.ok(localNormal.localRenderPassesOnResolve > 0,
    'capability resolution while local Chat is visible must still render locally');
  assert.equal(localNormal.visionFalseHintVisible, true,
    'local normal capability update must show vision=false UI');
  assert.equal(localNormal.unexpectedPrepareCalls, 0);
  assert.equal(localNormal.unexpectedReviewCalls, 0);
});

test('late old A capability response does not overwrite B pending or effective capabilities', async () => {
  i18n.resolve('zh-CN', 'zh-CN');
  const noVisionHint = i18n.t('chat.pictures_need_a_vision_model');
  for (const bEffectiveFirst of [false, true]) {
    const aInstance = { ...RUNNING_INSTANCE, pid: 3001 + (bEffectiveFirst ? 1 : 0), started_ms: 3000 + (bEffectiveFirst ? 10 : 0) };
    const bInstance = { ...RESTARTED_INSTANCE, pid: 4001 + (bEffectiveFirst ? 1 : 0), started_ms: 4000 + (bEffectiveFirst ? 10 : 0) };
    backendInstance = aInstance;
    calls.length = 0;
    pendingCaps.length = 0;
    doc.activeElement = null;
    chat.destroy();
    chat.clearChat();
    S.settings = { chat: {} };
    S.chat = { messages: [], busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null };

    // Local Chat for instance A starts a pending A capability query.
    await store.refresh(['instance', 'gateway', 'settings']);
    await settle();
    assert.equal(pendingCaps.length, 1, 'A capability query pending');
    const aQuery = pendingCaps[0];

    // Real store refresh switches identity to B and starts a fresh pending B query.
    backendInstance = bInstance;
    await store.refresh(['instance', 'gateway', 'settings']);
    await settle();
    assert.equal(S.instance.started_ms, bInstance.started_ms, 'instance key is B');
    assert.equal(pendingCaps.length, 2, 'B capability query pending alongside A');
    const bQuery = pendingCaps[1];

    if (bEffectiveFirst) {
      bQuery.resolve({ model: CAPS_RUNNING_MODEL, vision: false });
      await settle(30);
      assert.equal(S.chat.caps?.vision, false, 'B vision=false is effective');
      assert.equal(html.includes(noVisionHint), true, 'B no-vision hint rendered');
      const htmlAfterB = html;
      const rendersAfterB = viewRenders;
      aQuery.resolve({ model: CAPS_RUNNING_MODEL, vision: true });
      await settle(30);
      assert.equal(S.chat.caps?.vision, false, 'late A vision=true must not overwrite effective B');
      assert.equal(html, htmlAfterB, 'late A must leave local HTML unchanged');
      assert.equal(viewRenders, rendersAfterB, 'late A must not redraw local Chat');
      assert.equal(html.includes(noVisionHint), true, 'B no-vision hint remains after late A');
    } else {
      const htmlWhileBPending = html;
      const rendersWhileBPending = viewRenders;
      aQuery.resolve({ model: CAPS_RUNNING_MODEL, vision: true });
      await settle(30);
      assert.equal(S.chat.caps, null, 'late A is ignored while B is pending');
      assert.equal(html, htmlWhileBPending, 'late A must leave pending-B HTML unchanged');
      assert.equal(viewRenders, rendersWhileBPending, 'late A must not redraw while B is pending');
      assert.equal(html.includes(noVisionHint), false, 'pending B does not show stale A vision hint');
      bQuery.resolve({ model: CAPS_RUNNING_MODEL, vision: false });
      await settle(30);
      assert.equal(S.chat.caps?.vision, false, 'B vision=false takes effect after ignored late A');
      assert.equal(html.includes(noVisionHint), true, 'B no-vision hint rendered after resolution');
    }
    assert.equal(calls.filter((c) => ['byok_prepare_turn', 'byok_review_turn', 'byok_cancel_turn', 'chat_send'].includes(c.cmd)).length, 0,
      'capability timing makes no prepare/review/cancel/send call');
  }
});
