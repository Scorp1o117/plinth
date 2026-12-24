// Independent pure-in-memory scenario: late local capabilities returning changed
// after switching into BYOK, with focus in the textarea and after a paste (no IME).
// Reads only adjacent ../ui real modules via the same layout; synthetic bridge and
// synthetic input event only. No filesystem write, child process, network, real
// window/profile/credentials, or native history inference.

import { test } from 'node:test';
import assert from 'node:assert/strict';

const chatUrl = new URL('../ui/js/screens/chat.js', import.meta.url).href;
const storeUrl = new URL('../ui/js/store.js', import.meta.url).href;

const calls = [];
const simulatedInputs = [];
const profile = { keyRef: 'caps-history-key', baseUrl: 'https://caps-history.invalid/v1', model: 'sim-model' };
let resolveCaps = null;
let rejectCaps = null;
const capsPromise = new Promise((resolve, reject) => { resolveCaps = resolve; rejectCaps = reject; });
let capsQueries = 0;

function makeEvent(type, extra = {}) {
  return {
    type,
    bubbles: true,
    cancelable: type === 'click',
    defaultPrevented: false,
    target: null,
    preventDefault() { this.defaultPrevented = true; },
    stopPropagation() {},
    ...extra,
  };
}

function hasBooleanAttr(tagSource, name) {
  return new RegExp(`\\s${name}(?=[\\s>=/])`).test(tagSource);
}

function decodeEntities(text) {
  return String(text).replace(/&(#x?[0-9a-fA-F]+|[a-zA-Z]+);/g, (whole, ent) => {
    if (ent[0] === '#') {
      const hex = ent[1].toLowerCase() === 'x';
      const code = hex ? parseInt(ent.slice(2), 16) : parseInt(ent.slice(1), 10);
      try { return String.fromCodePoint(code); } catch { return whole; }
    }
    return ({ amp: '&', lt: '<', gt: '>', quot: '"', apos: "'", nbsp: '\u00a0' })[ent] ?? whole;
  });
}

class MiniEl {
  constructor(tag, id = '') {
    this.nodeType = 1;
    this.tagName = String(tag).toUpperCase();
    this.id = id;
    this.attributes = new Map();
    this.listeners = new Map();
    this.parentNode = null;
    this.hidden = false;
    this.value = '';
    this._checked = false;
    this.selectionStart = 0;
    this.selectionEnd = 0;
    this.style = { setProperty() {} };
    this.classList = { add() {}, remove() {}, contains: () => false };
    this.dataset = {};
    this.detached = false;
    this.textContent = '';
  }
  get disabled() { return this.attributes.has('disabled'); }
  set disabled(v) {
    if (v) this.attributes.set('disabled', '');
    else this.attributes.delete('disabled');
  }
  get checked() { return this._checked; }
  set checked(v) { this._checked = Boolean(v); }
  hasAttribute(name) { return this.attributes.has(name); }
  getAttribute(name) { return this.attributes.has(name) ? this.attributes.get(name) : null; }
  setAttribute(name, value) { this.attributes.set(name, String(value)); }
  addEventListener(type, fn) {
    if (!this.listeners.has(type)) this.listeners.set(type, []);
    this.listeners.get(type).push(fn);
  }
  removeEventListener(type, fn) {
    const list = this.listeners.get(type) || [];
    this.listeners.set(type, list.filter((f) => f !== fn));
  }
  dispatchEvent(evt) {
    if (!evt || typeof evt.type !== 'string') throw new TypeError('event needs a type');
    if (evt.target == null) evt.target = this;
    evt.currentTarget = this;
    for (const fn of [...(this.listeners.get(evt.type) || [])]) fn.call(this, evt);
    return true;
  }
  click() {
    if (this.disabled) return false;
    return this.dispatchEvent(makeEvent('click', { target: this }));
  }
  focus() { document.activeElement = this; }
  setSelectionRange(start, end) {
    this.selectionStart = start;
    this.selectionEnd = end;
  }
  remove() {
    if (this.id && elements[this.id] === this) elements[this.id] = null;
    this.parentNode = null;
    this.detached = true;
  }
  contains() { return false; }
  append() {}
  replaceChildren() {}
  querySelector() { return null; }
  querySelectorAll() { return []; }
  closest() { return null; }
}

let elements = {};
let htmlSource = '';
let generation = 0;

const root = new MiniEl('div');
root.hidden = false;
Object.defineProperty(root, 'innerHTML', {
  get() { return htmlSource; },
  set(value) {
    htmlSource = String(value);
    generation += 1;
    for (const old of Object.values(elements)) {
      if (old) { old.parentNode = null; old.detached = true; }
    }
    elements = {};
    const tagOf = (tag, id) => new RegExp(`<${tag}\\b[^>]*\\bid=["']${id}["'][^>]*>`, 'i').exec(htmlSource)?.[0] ?? null;
    const makeEl = (tag, id, tagSource) => {
      const el = new MiniEl(tag, id);
      el.parentNode = root;
      if (tagSource && hasBooleanAttr(tagSource, 'disabled')) el.attributes.set('disabled', '');
      if (tagSource && hasBooleanAttr(tagSource, 'checked')) el._checked = true;
      if (tagSource && hasBooleanAttr(tagSource, 'readonly')) el.readOnly = true;
      elements[id] = el;
      return el;
    };
    const previewBtnTag = tagOf('button', 'byok-round-preview');
    if (previewBtnTag) makeEl('button', 'byok-round-preview', previewBtnTag);
    const reviewTag = tagOf('button', 'byok-review');
    if (reviewTag) makeEl('button', 'byok-review', reviewTag);
    const textareaTag = tagOf('textarea', 'byok-text');
    if (textareaTag) makeEl('textarea', 'byok-text', textareaTag);
    const checkboxTag = tagOf('input', 'byok-use-previous');
    if (checkboxTag) makeEl('input', 'byok-use-previous', checkboxTag);
    const guidanceMatch = /<p\b[^>]*\bid=["']byok-round-guidance["'][^>]*>([\s\S]*?)<\/p>/i.exec(htmlSource);
    if (guidanceMatch) {
      const g = makeEl('p', 'byok-round-guidance', guidanceMatch[0]);
      g.textContent = decodeEntities(guidanceMatch[1]);
    }
    const preMatch = /<pre\b[^>]*\bid=["']byok-round-preview-text["'][^>]*>([\s\S]*?)<\/pre>/i.exec(htmlSource);
    if (preMatch) {
      const pre = makeEl('pre', 'byok-round-preview-text', preMatch[0]);
      pre.textContent = decodeEntities(preMatch[1]);
    }
  },
});
root.contains = (node) => {
  let cur = node;
  while (cur) {
    if (cur === root) return true;
    cur = cur.parentNode;
  }
  return false;
};
root.querySelectorAll = (selector) => (selector === '[id]' ? Object.values(elements).filter((el) => el && el.id) : []);

const miniDocument = {
  documentElement: new MiniEl('html'),
  body: new MiniEl('body'),
  hidden: false,
  activeElement: null,
  addEventListener() {},
  removeEventListener() {},
  createElement(tag) { return new MiniEl(tag); },
  querySelector(selector) {
    if (selector === '[data-view=chat]') return root;
    if (selector.startsWith('#')) return elements[selector.slice(1)] ?? null;
    return null;
  },
  querySelectorAll() { return []; },
};

const bridge = {
  async invoke(cmd, payload) {
    const req = payload && Object.prototype.hasOwnProperty.call(payload, 'req') ? payload.req : null;
    calls.push({ cmd, req: req == null ? null : JSON.parse(JSON.stringify(req)) });
    switch (cmd) {
      case 'chat_capabilities':
        capsQueries += 1;
        return capsPromise;
      case 'byok_get':
      case 'byok_check_target':
        return JSON.parse(JSON.stringify(profile));
      case 'byok_prepare_turn':
        return 'unexpected-ticket';
      case 'byok_review_turn':
        return 'unexpected-answer';
      case 'byok_cancel_turn':
        return true;
      case 'chat_send':
        return 'unexpected-chat';
      default:
        throw new Error(`unexpected bridge command in test: ${cmd}`);
    }
  },
};

globalThis.window = {
  __TAURI__: { core: { invoke: bridge.invoke }, event: { listen: async () => () => {} } },
  matchMedia() { return { matches: false, addEventListener() {}, removeEventListener() {} }; },
  addEventListener() {},
  removeEventListener() {},
  innerHeight: 800,
};
globalThis.document = miniDocument;
globalThis.MutationObserver = undefined;
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.requestAnimationFrame = () => 0;

function query(selector) { return miniDocument.querySelector(selector); }

function dispatchInput(el, value, inputType) {
  assert.ok(el, 'input target exists');
  el.value = value;
  const evt = makeEvent('input', { inputType, isComposing: false, data: null, keyCode: 0, target: el });
  simulatedInputs.push({ inputType, isComposing: false, valueAfter: value });
  el.dispatchEvent(evt);
}

function click(selector, label) {
  const el = query(selector);
  assert.ok(el, `missing click target ${selector}`);
  const disabledAtClick = el.disabled;
  const dispatched = el.click();
  return { el, label, disabledAtClick, dispatched };
}

async function settle(n = 40) {
  for (let i = 0; i < n; i++) await Promise.resolve();
}

function visiblePreviewText() {
  const pre = query('#byok-round-preview-text');
  if (!pre) return null;
  const raw = pre.textContent;
  return raw.startsWith('\n') ? raw.slice(1) : raw;
}

test('late changed local capabilities after paste must not unrelated-redraw the BYOK textarea', async () => {
  const store = await import(storeUrl);
  const chat = await import(chatUrl);
  const { S } = store;

  S.instance = { state: 'running', name: 'sim-model', alias: 'sim-model', file: 'sim.gguf', pid: 123, started_ms: 100, ctx: 4096, vram_mb: 1024 };
  S.settings = { chat: {} };
  S.chat = { messages: [], busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null };

  // 1) Local running Chat render starts the local capabilities request (pending).
  chat.render();
  assert.equal(capsQueries, 1, 'local running render starts one chat_capabilities query');
  assert.deepEqual(calls.map((c) => c.cmd), ['chat_capabilities']);

  // 2) Switch into BYOK while the local capability request is still pending.
  await chat.actions['chat-byok']();
  await settle();
  assert.equal(capsQueries, 1, 'switch to BYOK does not start another capability query');
  assert.deepEqual(calls.map((c) => c.cmd), ['chat_capabilities', 'byok_get', 'byok_check_target']);
  let box = query('#byok-text');
  assert.ok(box, 'verified BYOK textarea exists');
  assert.equal(box.value, '');

  // 3) Draft + explicit preview before the paste, so an old preview exists.
  const baseDraft = 'Draft base';
  box.focus();
  box.setSelectionRange(2, 2);
  dispatchInput(box, baseDraft, 'insertText');
  assert.equal(box.value, baseDraft);
  assert.equal(query('#byok-round-preview').disabled, false, 'typing enables preview button in place');
  const previewClick = click('#byok-round-preview', 'explicit-preview-before-paste');
  assert.equal(previewClick.dispatched, true);
  assert.equal(visiblePreviewText(), baseDraft, 'old preview exists before paste');
  assert.equal(miniDocument.activeElement?.id, 'byok-text', 'explicit preview re-render restores focus to textarea');
  const oldPreviewNode = query('#byok-round-preview-text');
  assert.ok(oldPreviewNode, 'old preview node exists');
  assert.equal(calls.length, 3, 'explicit preview makes no bridge call');

  // 4) Focus stays in the textarea; paste invalidates the old preview, draft/button stay in place.
  box = query('#byok-text');
  const boxBeforePaste = box;
  const buttonBeforePaste = query('#byok-round-preview');
  box.focus();
  box.setSelectionRange(3, 3);
  const pastedDraft = baseDraft + ' + pasted text';
  dispatchInput(box, pastedDraft, 'insertFromPaste');
  const selectionStart = 4;
  const selectionEnd = 9;
  box.setSelectionRange(selectionStart, selectionEnd);
  assert.equal(query('#byok-round-preview-text'), null, 'paste invalidates/removes old preview');
  assert.equal(oldPreviewNode.detached, true, 'old preview node detached by paste invalidation');
  assert.equal(box.value, pastedDraft, 'paste text retained in textarea');
  assert.equal(miniDocument.activeElement, box, 'focus remains in textarea after paste');
  assert.equal(query('#byok-round-preview').disabled, false, 'preview button remains enabled after paste');
  assert.equal(query('#byok-round-preview'), buttonBeforePaste, 'paste keeps same preview button node');
  assert.equal(calls.length, 3, 'paste makes no bridge call');
  const generationBeforeCaps = generation;

  // 5) The local capability response now resolves with changed=true (model differs from caps=null).
  resolveCaps({ model: 'sim-model', vision: true });
  await settle(40);

  const boxAfterCaps = query('#byok-text');
  const buttonAfterCaps = query('#byok-round-preview');
  const activeAfter = miniDocument.activeElement;
  const previewAfterCaps = query('#byok-round-preview-text');
  const record = {
    scenario: 'late-local-capabilities-changed-after-byok-switch-and-paste-noncomposing',
    simulatedOnly: 'in-memory fake DOM/bridge; synthetic input event; no real IME/native history/window/network/fs write',
    capsQueries,
    resolutionChanged: true,
    generationBeforeCaps,
    generationAfterCaps: generation,
    renderGenerationDelta: generation - generationBeforeCaps,
    textareaNodePreserved: boxAfterCaps === boxBeforePaste,
    textareaNodeReplaced: boxAfterCaps !== boxBeforePaste,
    oldTextareaDetached: boxBeforePaste.detached === true,
    activeElementBeforeCaps: boxBeforePaste.id,
    activeElementAfterCaps: activeAfter?.id ?? null,
    activeElementIsOriginalNode: activeAfter === boxBeforePaste,
    activeElementIsReplacementNode: activeAfter === boxAfterCaps,
    selectionBeforeCaps: [selectionStart, selectionEnd],
    selectionAfterCaps: [boxAfterCaps.selectionStart, boxAfterCaps.selectionEnd],
    selectionPreservedOnActiveBox: boxAfterCaps.selectionStart === selectionStart && boxAfterCaps.selectionEnd === selectionEnd,
    draftBeforeCaps: boxBeforePaste.value,
    draftAfterCaps: boxAfterCaps.value,
    draftPreserved: boxAfterCaps.value === pastedDraft,
    previewButtonNodePreserved: buttonAfterCaps === buttonBeforePaste,
    previewButtonReplaced: buttonAfterCaps !== buttonBeforePaste,
    previewButtonEnabledBefore: buttonBeforePaste.disabled === false && buttonBeforePaste.hasAttribute('disabled') === false,
    previewButtonEnabledAfter: buttonAfterCaps.disabled === false && buttonAfterCaps.hasAttribute('disabled') === false,
    oldPreviewNodeDetached: oldPreviewNode.detached === true,
    oldPreviewPresentAfterCaps: previewAfterCaps !== null,
    previewTextAfterCaps: visiblePreviewText(),
    bridgeCommands: calls.map((c) => c.cmd),
    automaticPrepareCalls: calls.filter((c) => c.cmd === 'byok_prepare_turn').length,
    automaticReviewCalls: calls.filter((c) => c.cmd === 'byok_review_turn').length,
    automaticCancelCalls: calls.filter((c) => c.cmd === 'byok_cancel_turn').length,
    automaticChatSendCalls: calls.filter((c) => c.cmd === 'chat_send').length,
    simulatedInputs,
    compositionEventsSynthesized: 0,
  };
  console.log('CAPS_HISTORY_RECORD ' + JSON.stringify(record));

  // First behavioral reproduction assertion: 2384 triggers an unrelated renderPreview node replacement.
  assert.equal(record.textareaNodePreserved, true,
    'late changed local capabilities after BYOK paste must not replace the textarea via unrelated redraw');
  assert.equal(record.activeElementIsOriginalNode, true,
    'focus must remain on the original textarea node, not a replacement');
  assert.equal(record.selectionPreservedOnActiveBox, true, 'selection must be preserved');
  assert.equal(record.draftPreserved, true, 'draft must be preserved');
  assert.equal(record.previewButtonEnabledAfter, true, 'preview button must remain enabled');
  assert.equal(record.previewButtonNodePreserved, true, 'preview button must not be rebuilt');
  assert.equal(record.oldPreviewPresentAfterCaps, false, 'old preview must not be reused after paste');
  assert.equal(record.previewTextAfterCaps, null, 'no automatic preview may appear');
  assert.deepEqual(record.bridgeCommands, ['chat_capabilities', 'byok_get', 'byok_check_target']);
  assert.equal(record.automaticPrepareCalls, 0);
  assert.equal(record.automaticReviewCalls, 0);
  assert.equal(record.automaticCancelCalls, 0);
  assert.equal(record.automaticChatSendCalls, 0);
  assert.equal(record.simulatedInputs.every((e) => e.isComposing === false), true);
});
