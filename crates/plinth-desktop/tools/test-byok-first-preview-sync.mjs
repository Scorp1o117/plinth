// Portable pure-in-memory behavior test for BYOK first-preview sync.
// Repository-relative location: crates/plinth-desktop/tools/test-byok-first-preview-sync.mjs
// Discovered by the existing `node --test tools/test-*.mjs` glob from
// working-directory crates/plinth-desktop; imports only adjacent ../ui and the
// real chat.js/compose.js dependency chain. No task path or filesystem write;
// no network/window/clipboard/keyboard/IME.
//
// Models DOM disabled as a reflected boolean attribute and a disabled button's
// click() as a no-op (no click event dispatch). Never clicks Check again.

import assert from 'node:assert/strict';
import { test } from 'node:test';

const chatUrl = new URL('../ui/js/screens/chat.js', import.meta.url).href;

const checks = [];
const bridgeCalls = [];
const clickAttempts = [];
const inputEvents = [];
const compositionEvents = [];
const focusLog = [];
const profile = { keyRef: 'sim-key', baseUrl: 'https://api.example.test/v1', model: 'sim-model' };
const nativeAnswers = ['SIM_ANSWER_1', 'SIM_ANSWER_2'];
let ticketSeq = 0;
let answerSeq = 0;
let versionSeq = 0;
let lastVersion = null;
const usedVersions = new Set();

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
    this.rawText = '';
    this.textContent = '';
  }
  // HTML boolean reflection.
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
  // Real disabled semantics: click does not dispatch an event on a disabled control.
  click() {
    if (this.disabled) return false;
    return this.dispatchEvent(makeEvent('click', { target: this }));
  }
  focus() {
    focusLog.push(this.id || this.tagName);
    document.activeElement = this;
  }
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
root.parentNode = null;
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

    const preMatch = /<pre\b[^>]*\bid=["']byok-round-preview-text["'][^>]*>([\s\S]*?)<\/pre>/i.exec(htmlSource);
    if (preMatch) {
      const pre = makeEl('pre', 'byok-round-preview-text', preMatch[0]);
      pre.rawText = decodeEntities(preMatch[1]);
      pre.textContent = pre.rawText;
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
root.querySelectorAll = (selector) => {
  if (selector === '[id]') return Object.values(elements).filter((el) => el && el.id);
  return [];
};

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
    bridgeCalls.push({ cmd, req: req == null ? null : JSON.parse(JSON.stringify(req)) });
    if (cmd === 'byok_get_turn_version') assert.deepEqual(payload, {}, 'byok_get_turn_version must carry no request fields');
    switch (cmd) {
      case 'byok_get':
        return JSON.parse(JSON.stringify(profile));
      case 'byok_check_target':
        if (req?.keyRef !== profile.keyRef) throw new Error('unexpected keyRef');
        return JSON.parse(JSON.stringify(profile));
      case 'byok_get_turn_version':
        assert.equal(req, null, 'version read carries no request fields');
        versionSeq += 1;
        lastVersion = `opaque-version-${versionSeq}`;
        return lastVersion;
      case 'byok_prepare_turn': {
        assert.deepEqual(Object.keys(req || {}).sort(), ['expectedVersion', 'keyRef', 'text'], 'prepare request carries exact keyRef, text, expectedVersion fields');
        assert.equal(req?.expectedVersion, lastVersion, 'prepare must use the immediately preceding per-transaction version');
        assert.equal(usedVersions.has(req?.expectedVersion), false, 'opaque version is single-use per transaction');
        usedVersions.add(req?.expectedVersion);
        return `sim-ticket-${++ticketSeq}`;
      }
      case 'byok_review_turn':
        if (!/^sim-ticket-\d+$/.test(String(req?.id))) throw new Error('unexpected ticket');
        return nativeAnswers[answerSeq++] ?? 'SIM_ANSWER_EXTRA';
      case 'byok_cancel_turn':
        return true;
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

function check(name, cond, detail = null) {
  if (!cond) throw new Error(`CHECK FAILED: ${name}${detail ? ` — ${detail}` : ''}`);
  checks.push({ name, ok: true });
}
function eq(name, actual, expected) {
  check(name, actual === expected, `actual=${JSON.stringify(actual)} expected=${JSON.stringify(expected)}`);
}
function assertNoBridgeGrowth(expectedLength, stage) {
  eq(`no new bridge call during ${stage}`, bridgeCalls.length, expectedLength);
  const added = bridgeCalls.slice(expectedLength);
  check(`no prepare/review/chat_send during ${stage}`,
    !added.some((c) => c.cmd === 'byok_get_turn_version' || c.cmd === 'byok_prepare_turn' || c.cmd === 'byok_review_turn' || c.cmd.startsWith('chat_')),
    JSON.stringify(added.map((c) => c.cmd)));
}

function dispatchInput(selector, value, { inputType = 'insertText', isComposing = false } = {}) {
  const el = query(selector);
  if (!el) throw new Error(`missing input target ${selector}`);
  el.value = value;
  const evt = makeEvent('input', { inputType, isComposing, data: null, keyCode: 0, target: el });
  inputEvents.push({
    inputType,
    isComposing,
    valueAfter: value,
    previewPresentBefore: !!query('#byok-round-preview-text'),
    simulatedOnly: 'pure in-memory input event; no real clipboard/keyboard/IME/window',
  });
  el.dispatchEvent(evt);
  return el;
}

function dispatchCompositionStart(selector) {
  const el = query(selector);
  if (!el) throw new Error('missing composition target');
  const evt = makeEvent('compositionstart', { target: el });
  compositionEvents.push({ type: 'compositionstart', value: el.value });
  el.dispatchEvent(evt);
  return el;
}

function dispatchCompositionEnd(selector, value) {
  const el = query(selector);
  if (!el) throw new Error('missing compositionend target');
  if (value !== undefined) el.value = value;
  const evt = makeEvent('compositionend', { target: el });
  compositionEvents.push({ type: 'compositionend', value: el.value });
  el.dispatchEvent(evt);
  return el;
}

function click(selector, label) {
  const el = query(selector);
  if (!el) throw new Error(`missing click target ${selector}`);
  const disabledAtClick = el.disabled;
  const hasDisabledAttr = el.hasAttribute('disabled');
  const dispatched = el.click(); // MiniEl.click obeys disabled: no dispatch when disabled
  clickAttempts.push({ label, selector, disabledAtClick, hasDisabledAttr, dispatched });
  return { el, dispatched, disabledAtClick };
}

function visiblePreviewText() {
  const pre = query('#byok-round-preview-text');
  if (!pre) return null;
  const raw = pre.textContent;
  // Browser <pre> leading-LF visibility rule; chat.js adds one extra LF when needed.
  return raw.startsWith('\n') ? raw.slice(1) : raw;
}

async function settle() {
  for (let i = 0; i < 24; i++) await Promise.resolve();
}

test('BYOK first-preview sync keeps preview button and edit history in sync', async () => {
  const chat = await import(chatUrl);

  // 1. Enter verified preview with empty draft.
  await chat.actions['chat-byok']();
  eq('entry bridge sequence only verifies target',
    JSON.stringify(bridgeCalls.map((c) => c.cmd)),
    JSON.stringify(['byok_get', 'byok_check_target']));
  const initialBox = query('#byok-text');
  check('entry textarea exists and is empty', !!initialBox && initialBox.value === '');
  check('entry preview button disabled attribute reflects true',
    query('#byok-round-preview').disabled === true && query('#byok-round-preview').hasAttribute('disabled') === true);
  check('entry has no preview node', query('#byok-round-preview-text') === null);

  initialBox.focus();
  initialBox.setSelectionRange(4, 4);
  let buttonBefore = query('#byok-round-preview');
  let generationBefore = generation;
  let callsBefore = bridgeCalls.length;
  const firstDraft = 'First valid draft';

  // 2. First valid input enables preview in place; focus/history preserved; no auto prepare/preview.
  dispatchInput('#byok-text', firstDraft, { inputType: 'insertText', isComposing: false });
  let buttonAfter = query('#byok-round-preview');
  check('first input causes no render/node replacement', generation === generationBefore);
  check('first input preserves textarea node', query('#byok-text') === initialBox);
  check('first input updates current preview button in place (same node)', buttonAfter === buttonBefore);
  check('first input enables preview button (property + reflected attr)',
    buttonAfter.disabled === false && buttonAfter.hasAttribute('disabled') === false);
  check('first input preserves focus and selection',
    miniDocument.activeElement === initialBox && initialBox.selectionStart === 4 && initialBox.selectionEnd === 4);
  check('first input does not auto-create preview', query('#byok-round-preview-text') === null);
  assertNoBridgeGrowth(callsBefore, 'first input');

  const firstPreviewClick = click('#byok-round-preview', 'first-explicit-preview');
  check('first input: preview button click dispatches', firstPreviewClick.dispatched === true);
  assertNoBridgeGrowth(callsBefore, 'first explicit preview click');
  check('first input: explicit preview renders', query('#byok-round-preview-text') !== null);
  eq('first explicit preview text equals draft', visiblePreviewText(), firstDraft);
  check('first preview re-render keeps focus on textarea', miniDocument.activeElement?.id === 'byok-text');

  // 3. Clearing disables preview again in place; disabled click must not dispatch; no auto plan/send.
  const clearBox = query('#byok-text');
  const clearButton = query('#byok-round-preview');
  clearBox.focus();
  clearBox.setSelectionRange(0, 0);
  const generationClear = generation;
  dispatchInput('#byok-text', '', { inputType: 'deleteContentBackward', isComposing: false });
  check('clear causes no render/node replacement', generation === generationClear);
  check('clear preserves textarea node', query('#byok-text') === clearBox);
  check('clear updates current preview button in place', query('#byok-round-preview') === clearButton);
  check('clear disables preview button (property + reflected attr)',
    clearButton.disabled === true && clearButton.hasAttribute('disabled') === true);
  check('clear invalidates/removes preview node', query('#byok-round-preview-text') === null);
  check('clear preserves textarea focus', miniDocument.activeElement === clearBox);
  assertNoBridgeGrowth(callsBefore, 'clear input');

  const disabledClearClick = click('#byok-round-preview', 'disabled-preview-after-clear');
  check('clear: disabled preview click does not dispatch',
    disabledClearClick.dispatched === false && disabledClearClick.disabledAtClick === true);
  check('clear: disabled preview click creates no preview', query('#byok-round-preview-text') === null);
  assertNoBridgeGrowth(callsBefore, 'disabled preview click after clear');

  // Restore first draft and explicitly preview, then explicit review completes round 1.
  dispatchInput('#byok-text', firstDraft, { inputType: 'insertText', isComposing: false });
  check('restore draft re-enables same button node in place',
    query('#byok-round-preview') === clearButton && clearButton.disabled === false && clearButton.hasAttribute('disabled') === false);
  check('restore draft does not auto-preview', query('#byok-round-preview-text') === null);
  assertNoBridgeGrowth(callsBefore, 'restore draft input');

  click('#byok-round-preview', 'explicit-preview-before-round1-review');
  assertNoBridgeGrowth(callsBefore, 'preview click before round1 review');
  const round1Preview = visiblePreviewText();
  eq('round1 visible preview equals draft', round1Preview, firstDraft);

  click('#byok-review', 'explicit-round1-review');
  await settle();
  eq('round1 explicit review adds version then prepare/review only',
    JSON.stringify(bridgeCalls.map((c) => c.cmd)),
    JSON.stringify(['byok_get', 'byok_check_target', 'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn']));
  eq('round1 prepare text equals visible preview', bridgeCalls[3].req?.text, round1Preview);
  eq('round1 prepare used first opaque version', bridgeCalls[3].req?.expectedVersion, 'opaque-version-1');
  check('round1 simulated answer rendered', root.innerHTML.includes(nativeAnswers[0]));
  check('round1 completion leaves empty draft with disabled preview button',
    query('#byok-text').value === '' && query('#byok-round-preview').disabled === true);
  check('round1 completion clears preview node', query('#byok-round-preview-text') === null);
  check('previous-round checkbox is available unchecked',
    query('#byok-use-previous') !== null && query('#byok-use-previous').checked === false);

  // 4. IME composition end commits final value and enables preview; half-composition does not.
  const imeBox = query('#byok-text');
  const imeButton = query('#byok-round-preview');
  imeBox.focus();
  imeBox.setSelectionRange(0, 0);
  callsBefore = bridgeCalls.length;
  check('round2 starts with disabled preview button',
    imeButton.disabled === true && imeButton.hasAttribute('disabled') === true);

  dispatchCompositionStart('#byok-text');
  dispatchInput('#byok-text', 'ni', { inputType: 'insertCompositionText', isComposing: true });
  check('open IME composition does not commit draft or enable preview',
    query('#byok-round-preview') === imeButton && imeButton.disabled === true && imeButton.hasAttribute('disabled') === true);
  check('open IME composition does not auto-preview', query('#byok-round-preview-text') === null);
  assertNoBridgeGrowth(callsBefore, 'IME composition input');

  const imeDraft = '第二轮 IME 完成';
  dispatchCompositionEnd('#byok-text', imeDraft);
  check('IME end enables preview button in place (same node, reflected attr)',
    query('#byok-round-preview') === imeButton && imeButton.disabled === false && imeButton.hasAttribute('disabled') === false);
  check('IME end does not auto-preview', query('#byok-round-preview-text') === null);
  check('IME end preserves textarea node and focus',
    query('#byok-text') === imeBox && miniDocument.activeElement === imeBox);
  assertNoBridgeGrowth(callsBefore, 'IME compositionend');

  // 5. Select previous round (existing checkbox change renders preview), then paste/undo/redo.
  const previous = query('#byok-use-previous');
  previous.checked = true;
  previous.dispatchEvent(makeEvent('change', { target: previous }));
  assertNoBridgeGrowth(callsBefore, 'include previous round selection');
  check('previous round selection renders preview', query('#byok-round-preview-text') !== null);
  const previousPreview = visiblePreviewText();
  check('previous preview includes round1 Q&A and IME draft',
    previousPreview.includes('Previous round (selected Q&A)') &&
    previousPreview.includes(firstDraft) &&
    previousPreview.includes(nativeAnswers[0]) &&
    previousPreview.includes(imeDraft));

  const pasteBox = query('#byok-text');
  const pasteButton = query('#byok-round-preview');
  pasteBox.focus();
  pasteBox.setSelectionRange(5, 5);
  const generationPaste = generation;
  const pastedDraft = imeDraft + ' + pasted <seg> & "q"';

  dispatchInput('#byok-text', pastedDraft, { inputType: 'insertFromPaste', isComposing: false });
  check('paste invalidates old previous-round preview node', query('#byok-round-preview-text') === null);
  check('paste preserves textarea node/focus and enables same button in place',
    query('#byok-text') === pasteBox && miniDocument.activeElement === pasteBox &&
    query('#byok-round-preview') === pasteButton && pasteButton.disabled === false &&
    generation === generationPaste);
  assertNoBridgeGrowth(callsBefore, 'insertFromPaste');

  const undoBox = query('#byok-text');
  const undoButton = query('#byok-round-preview');
  const generationUndo = generation;
  dispatchInput('#byok-text', imeDraft, { inputType: 'historyUndo', isComposing: false });
  check('undo back to exact same old-preview value does not reuse/restore old preview',
    query('#byok-round-preview-text') === null);
  check('undo preserves node/focus and button stays enabled without render',
    query('#byok-text') === undoBox && miniDocument.activeElement === undoBox &&
    query('#byok-round-preview') === undoButton && undoButton.disabled === false &&
    generation === generationUndo && undoBox.value === imeDraft);
  assertNoBridgeGrowth(callsBefore, 'historyUndo');

  // Clicking review with previous selected and no fresh preview must not auto-plan/send.
  const reviewAfterUndo = click('#byok-review', 'review-without-fresh-preview-after-undo');
  check('review after undo click dispatches', reviewAfterUndo.dispatched === true);
  await settle();
  assertNoBridgeGrowth(callsBefore, 'review click after undo without fresh preview');
  check('review after undo keeps old preview absent and textarea undo value',
    query('#byok-round-preview-text') === null && query('#byok-text').value === imeDraft);

  const redoBox = query('#byok-text');
  const redoButton = query('#byok-round-preview');
  redoBox.focus();
  redoBox.setSelectionRange(5, 5);
  const generationRedo = generation;
  dispatchInput('#byok-text', pastedDraft, { inputType: 'historyRedo', isComposing: false });
  check('redo keeps preview absent (no stale preview reuse)',
    query('#byok-round-preview-text') === null);
  check('redo preserves node/focus and button enabled without render',
    query('#byok-text') === redoBox && miniDocument.activeElement === redoBox &&
    query('#byok-round-preview') === redoButton && redoButton.disabled === false &&
    generation === generationRedo && redoBox.value === pastedDraft);
  assertNoBridgeGrowth(callsBefore, 'historyRedo');

  // Fresh explicit preview after redo; prepare/send happen only on explicit review click.
  click('#byok-round-preview', 'fresh-explicit-preview-after-redo');
  assertNoBridgeGrowth(callsBefore, 'fresh explicit preview after redo');
  check('fresh explicit preview renders after redo', query('#byok-round-preview-text') !== null);
  const finalPreview = visiblePreviewText();
  const expectedFinalPreview =
    'Previous round (selected Q&A)\n' +
    `User:\n${firstDraft}\n` +
    `Assistant:\n${nativeAnswers[0]}\n` +
    `Current message (round 2):\n${pastedDraft}`;
  eq('fresh preview after redo equals expected previous + redo draft', finalPreview, expectedFinalPreview);

  click('#byok-review', 'explicit-round2-review');
  await settle();
  eq('final bridge sequence has only two explicit prepare/review pairs',
    JSON.stringify(bridgeCalls.map((c) => c.cmd)),
    JSON.stringify([
      'byok_get', 'byok_check_target',
      'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn',
      'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn',
    ]));
  eq('round2 prepare keyRef', bridgeCalls[6].req?.keyRef, profile.keyRef);
  eq('round2 prepare text equals visible explicit preview', bridgeCalls[6].req?.text, finalPreview);
  eq('round2 prepare text equals expected composition', bridgeCalls[6].req?.text, expectedFinalPreview);
  eq('round2 prepare used fresh opaque version', bridgeCalls[6].req?.expectedVersion, 'opaque-version-2');
  eq('round2 review ticket is second ticket', bridgeCalls[7].req?.id, 'sim-ticket-2');
  check('round2 simulated answer rendered', root.innerHTML.includes(nativeAnswers[1]));
  check('no chat_send or unexpected bridge command used',
    !bridgeCalls.some((c) => c.cmd.startsWith('chat_') || ![
      'byok_get', 'byok_check_target', 'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn', 'byok_cancel_turn',
    ].includes(c.cmd)),
    JSON.stringify(bridgeCalls.map((c) => c.cmd)));

  // Verify required synthetic input coverage is recorded with no IME leakage.
  const requiredInputs = inputEvents.filter((e) => [
    'insertFromPaste', 'historyUndo', 'historyRedo', 'insertCompositionText',
  ].includes(e.inputType));
  check('required paste/undo/redo/IME inputs were synthesized',
    JSON.stringify(requiredInputs.map((e) => e.inputType)) === JSON.stringify([
      'insertCompositionText', 'insertFromPaste', 'historyUndo', 'historyRedo',
    ]),
    JSON.stringify(requiredInputs));
  check('composition sequence ends with compositionend value',
    compositionEvents.at(-1)?.type === 'compositionend' && compositionEvents.at(-1)?.value === imeDraft);
  check('no Check again action was invoked in test',
    clickAttempts.every((c) => c.selector !== '[data-action=chat-byok]'));
});
