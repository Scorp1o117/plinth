// Independent bilingual pure-in-memory test for the in-place BYOK guidance lifecycle.
// Repository-relative location: crates/plinth-desktop/tools/test-byok-history-guidance.mjs
// Reads only adjacent ../ui modules and en/zh-CN catalogs inside its layout; no task
// path, fs write, network, window, clipboard, keyboard, or real native history.
// Composition open/close uses the real compose module's imeStart/imeEnd helpers; it is
// still a simulated event sequence, not a real IME. No disabled control is clicked.

import { readFileSync } from 'node:fs';
import assert from 'node:assert/strict';
import { test } from 'node:test';

const chatUrl = new URL('../ui/js/screens/chat.js', import.meta.url).href;
const i18nUrl = new URL('../ui/js/i18n.js', import.meta.url).href;
const composeUrl = new URL('../ui/js/compose.js', import.meta.url).href;
const apiUrl = new URL('../ui/js/api.js', import.meta.url).href;
const en = JSON.parse(readFileSync(new URL('../ui/i18n/en.json', import.meta.url), 'utf8'));
const zh = JSON.parse(readFileSync(new URL('../ui/i18n/zh-CN.json', import.meta.url), 'utf8'));

const checks = [];
const bridgeCalls = [];
const clickAttempts = [];
const inputEvents = [];
const compositionEvents = [];
const profile = { keyRef: 'sim-key', baseUrl: 'https://api.example.test/v1', model: 'sim-model' };
const profileB = { keyRef: 'sim-key-B', baseUrl: 'https://api.example.test/v1', model: 'different-model-B' };
let bridgeMode = 'normal';
let targetSwitchPhase = 0;
const nativeAnswers = ['SIM_ANSWER_1', 'SIM_ANSWER_2'];
let ticketSeq = 0;
let versionSeq = 0;
let lastVersion = null;
const usedVersions = new Set();
let answerSeq = 0;
let failNextReview = false;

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
    if (this.disabled) return false; // disabled-respecting path; test never calls it on disabled controls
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
let statusTexts = [];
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
    statusTexts = [];
    for (const m of htmlSource.matchAll(/<p\b[^>]*\brole=["']status["'][^>]*>([\s\S]*?)<\/p>/gi)) {
      statusTexts.push(decodeEntities(m[1]));
    }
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
root.replaceChildren = () => {
  for (const old of Object.values(elements)) {
    if (old) { old.parentNode = null; old.detached = true; }
  }
  elements = {};
  statusTexts = [];
  htmlSource = '';
  generation += 1;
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
        if (bridgeMode === 'target-switch' && targetSwitchPhase >= 1) return JSON.parse(JSON.stringify(profileB));
        return JSON.parse(JSON.stringify(profile));
      case 'byok_check_target':
        if (bridgeMode === 'target-switch') {
          if (targetSwitchPhase === 0) { targetSwitchPhase = 1; throw 'byok_store'; }
          targetSwitchPhase = 2;
          return JSON.parse(JSON.stringify(profileB));
        }
        return JSON.parse(JSON.stringify(profile));
      case 'byok_get_turn_version':
        assert.equal(req, null, 'version read carries no request fields');
        versionSeq += 1;
        lastVersion = `opaque-version-${versionSeq}`;
        return lastVersion;
      case 'byok_prepare_turn':
        assert.deepEqual(Object.keys(req || {}).sort(), ['expectedVersion', 'keyRef', 'text'], 'prepare request carries exact keyRef, text, expectedVersion fields');
        assert.equal(req?.expectedVersion, lastVersion, 'prepare must use the immediately preceding per-transaction version');
        assert.equal(usedVersions.has(req?.expectedVersion), false, 'opaque version is single-use per transaction');
        usedVersions.add(req?.expectedVersion);
        return `sim-ticket-${++ticketSeq}`;
      case 'byok_review_turn':
        if (failNextReview) {
          failNextReview = false;
          throw 'byok_after_handoff';
        }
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
function same(name, actual, expected) { check(name, actual === expected); }

function dispatchInput(selector, value, { inputType = 'insertText', isComposing = false } = {}) {
  const el = query(selector);
  if (!el) throw new Error(`missing input target ${selector}`);
  el.value = value;
  const evt = makeEvent('input', { inputType, isComposing, data: null, keyCode: 0, target: el });
  inputEvents.push({
    inputType,
    isComposing,
    valueAfter: value,
    simulatedOnly: 'pure in-memory input event; no real clipboard/keyboard/IME/native undo',
  });
  el.dispatchEvent(evt);
  return el;
}

function click(selector, label) {
  const el = query(selector);
  if (!el) throw new Error(`missing click target ${selector}`);
  const disabledAtClick = el.disabled;
  const dispatched = el.click();
  clickAttempts.push({ label, selector, disabledAtClick, dispatched });
  return { el, dispatched, disabledAtClick };
}

function visiblePreviewText() {
  const pre = query('#byok-round-preview-text');
  if (!pre) return null;
  const raw = pre.textContent;
  return raw.startsWith('\n') ? raw.slice(1) : raw;
}

async function settle() {
  for (let i = 0; i < 32; i++) await Promise.resolve();
}

function resetSession(chat) {
  chat.clearChat();
  bridgeCalls.length = 0;
  clickAttempts.length = 0;
  inputEvents.length = 0;
  ticketSeq = 0;
  versionSeq = 0;
  lastVersion = null;
  usedVersions.clear();
  answerSeq = 0;
  failNextReview = false;
  miniDocument.activeElement = null;
}

function assertCallsAt(expected, stage) {
  eq(`bridge call count stays ${expected} during ${stage}`, bridgeCalls.length, expected);
  check(`no automatic prepare/review/chat_send during ${stage}`,
    !bridgeCalls.some((c) => c.cmd.startsWith('chat_')),
    JSON.stringify(bridgeCalls.map((c) => c.cmd)));
}

async function enterGuidanceWithRisk(chat) {
  resetSession(chat);
  bridgeMode = 'normal';
  targetSwitchPhase = 0;
  await chat.actions['chat-byok']();
  dispatchInput('#byok-text', 'First round draft', { inputType: 'insertText', isComposing: false });
  click('#byok-round-preview', 'transition-round1-preview');
  click('#byok-review', 'transition-round1-review');
  await settle();
  let box = query('#byok-text');
  box.focus();
  box.setSelectionRange(2, 2);
  dispatchInput('#byok-text', 'Review base draft', { inputType: 'insertText', isComposing: false });
  const checkbox = query('#byok-use-previous');
  checkbox.checked = true;
  checkbox.dispatchEvent(makeEvent('change', { target: checkbox }));
  failNextReview = true;
  click('#byok-review', 'transition-risk-review');
  await settle();
  dispatchInput('#byok-text', 'Review base draft + edited', { inputType: 'insertFromPaste', isComposing: false });
  click('#byok-review', 'transition-guidance-review');
  await settle();
  return { box: query('#byok-text'), guidance: query('#byok-round-guidance') };
}

for (const lang of ['en', 'zh-CN']) {
  test(`in-place guidance clears on uncheck/clear/re-preview and preserves risk/history (${lang})`, async () => {
    const chat = await import(chatUrl);
    const i18n = await import(i18nUrl);
    const compose = await import(composeUrl);
    i18n.setCatalogs({ 'zh-CN': zh, en });
    i18n.setLanguage(lang);
    resetSession(chat);

    const riskText = i18n.t('chat.turn_discarded');
    const guidanceText = i18n.t('chat.round_preview');
    const defaultHint = i18n.t('chat.round_default_no_history');
    const previousHint = i18n.t('chat.round_previous_available');
    check('selected-language risk/guidance/hints exist',
      riskText.length > 0 && guidanceText.length > 0 && defaultHint.length > 0 && previousHint.length > 0);
    eq('guidance is existing bilingual preview copy', guidanceText, lang === 'en' ? en['chat.round_preview'] : zh['chat.round_preview']);
    eq('risk is existing bilingual warning copy', riskText, lang === 'en' ? en['chat.turn_discarded'] : zh['chat.turn_discarded']);

    // Round 1 completes normally so previous-round selection is available.
    await chat.actions['chat-byok']();
    eq('entry bridge sequence', JSON.stringify(bridgeCalls.map((c) => c.cmd)),
      JSON.stringify(['byok_get', 'byok_check_target']));
    let box = query('#byok-text');
    box.focus();
    box.setSelectionRange(2, 2);
    const firstDraft = 'First round draft';
    dispatchInput('#byok-text', firstDraft, { inputType: 'insertText', isComposing: false });
    click('#byok-round-preview', 'round1-explicit-preview');
    eq('round1 preview equals draft', visiblePreviewText(), firstDraft);
    click('#byok-review', 'round1-explicit-review');
    await settle();
    eq('round1 review bridge calls', JSON.stringify(bridgeCalls.map((c) => c.cmd)),
      JSON.stringify(['byok_get', 'byok_check_target', 'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn']));
    eq('round1 prepare equals preview', bridgeCalls[3].req?.text, firstDraft);

    // Round 2: generate real risk warning via simulated after-handoff failure, then invalidate preview.
    const reviewBase = 'Review base draft';
    box = query('#byok-text');
    box.focus();
    box.setSelectionRange(2, 2);
    dispatchInput('#byok-text', reviewBase, { inputType: 'insertText', isComposing: false });
    let checkbox = query('#byok-use-previous');
    checkbox.checked = true;
    checkbox.dispatchEvent(makeEvent('change', { target: checkbox }));
    check('previous selection renders preview', query('#byok-round-preview-text') !== null);
    failNextReview = true;
    click('#byok-review', 'failed-after-handoff-review');
    await settle();
    eq('failed review attempt added version/prepare/review', bridgeCalls.length, 8);
    check('risk warning shown in status', statusTexts.includes(riskText), JSON.stringify(statusTexts));
    check('failed attempt keeps preview and draft',
      query('#byok-round-preview-text') !== null && query('#byok-text').value === reviewBase);

    let edited = reviewBase + ' + edited';
    dispatchInput('#byok-text', edited, { inputType: 'insertFromPaste', isComposing: false });
    check('edit removes preview in place', query('#byok-round-preview-text') === null);
    check('risk warning remains after edit', statusTexts.includes(riskText), JSON.stringify(statusTexts));
    assertCallsAt(8, 'setup edit');

    // Review with no valid preview shows guidance in place (ported revision).
    let boxBefore = query('#byok-text');
    let buttonBefore = query('#byok-round-preview');
    let reviewButtonBefore = query('#byok-review');
    let guidanceBefore = query('#byok-round-guidance');
    let generationBefore = generation;
    boxBefore.focus();
    boxBefore.setSelectionRange(2, 2);
    click('#byok-review', 'review-without-preview-for-guidance');
    await settle();
    same('guidance click keeps input node', query('#byok-text'), boxBefore);
    same('guidance click keeps preview button node', query('#byok-round-preview'), buttonBefore);
    same('guidance click keeps review button node', query('#byok-review'), reviewButtonBefore);
    same('guidance click updates existing guidance node', query('#byok-round-guidance'), guidanceBefore);
    eq('guidance click causes no render', generation, generationBefore);
    eq('guidance copy shown', query('#byok-round-guidance').textContent, guidanceText);
    check('guidance click leaves no old preview', query('#byok-round-preview-text') === null);
    check('guidance click preserves risk warning', statusTexts.includes(riskText));
    check('guidance click preserves existing hints',
      root.innerHTML.includes(defaultHint) && root.innerHTML.includes(previousHint));
    assertCallsAt(8, 'review click without preview');

    // A) Uncheck include-previous DURING composition: hint must clear without rendering.
    const toggleBox = query('#byok-text');
    const toggleButton = query('#byok-round-preview');
    const toggleGen = generation;
    checkbox = query('#byok-use-previous');
    check('checkbox is selected before composing toggle', checkbox.checked === true);
    compose.imeStart(toggleBox);
    compositionEvents.push({ type: 'compositionstart-simulated', target: 'byok-text' });
    toggleBox.dispatchEvent(makeEvent('compositionstart', { target: toggleBox }));
    checkbox.checked = false;
    checkbox.dispatchEvent(makeEvent('change', { target: checkbox }));
    const toggleGuidance = query('#byok-round-guidance');
    eq('uncheck during composition clears guidance text', toggleGuidance.textContent, '');
    eq('uncheck during composition causes no render', generation, toggleGen);
    same('uncheck during composition keeps input node', query('#byok-text'), toggleBox);
    same('uncheck during composition keeps preview button node', query('#byok-round-preview'), toggleButton);
    check('uncheck during composition removes/rejects preview and keeps risk',
      query('#byok-round-preview-text') === null && statusTexts.includes(riskText));
    assertCallsAt(8, 'composing uncheck');
    compose.imeEnd(toggleBox);
    compositionEvents.push({ type: 'compositionend-simulated', target: 'byok-text' });
    toggleBox.dispatchEvent(makeEvent('compositionend', { target: toggleBox }));

    // B) Re-select previous, invalidate via edit, show guidance, then same-node paste/undo/redo.
    checkbox = query('#byok-use-previous');
    checkbox.checked = true;
    checkbox.dispatchEvent(makeEvent('change', { target: checkbox }));
    check('re-select previous renders preview and keeps risk',
      query('#byok-round-preview-text') !== null && statusTexts.includes(riskText));
    assertCallsAt(8, 're-select previous');
    const currentDraft = edited + ' + sequence';
    dispatchInput('#byok-text', currentDraft, { inputType: 'insertFromPaste', isComposing: false });
    check('edit after re-select invalidates preview', query('#byok-round-preview-text') === null);
    click('#byok-review', 'review-without-preview-before-history');
    await settle();
    eq('guidance visible before same-node history', query('#byok-round-guidance').textContent, guidanceText);
    assertCallsAt(8, 'guidance before same-node history');

    const seqBox = query('#byok-text');
    const seqButton = query('#byok-round-preview');
    const seqGen = generation;
    const clicksBeforeSeq = clickAttempts.length;
    const pastedDraft = currentDraft + ' + pasted';
    dispatchInput('#byok-text', pastedDraft, { inputType: 'insertFromPaste', isComposing: false });
    eq('draft change clears guidance in place', query('#byok-round-guidance').textContent, '');
    same('paste keeps same input node', query('#byok-text'), seqBox);
    same('paste keeps same preview button node', query('#byok-round-preview'), seqButton);
    eq('paste causes no render', generation, seqGen);
    check('paste keeps old preview absent and risk present',
      query('#byok-round-preview-text') === null && statusTexts.includes(riskText));
    assertCallsAt(8, 'same-node paste');
    dispatchInput('#byok-text', currentDraft, { inputType: 'historyUndo', isComposing: false });
    eq('undo leaves guidance cleared', query('#byok-round-guidance').textContent, '');
    same('undo keeps same input node', query('#byok-text'), seqBox);
    same('undo keeps same preview button node', query('#byok-round-preview'), seqButton);
    check('undo keeps preview absent, risk present and no render',
      query('#byok-round-preview-text') === null && statusTexts.includes(riskText) &&
      generation === seqGen && seqBox.value === currentDraft);
    assertCallsAt(8, 'same-node undo');
    dispatchInput('#byok-text', pastedDraft, { inputType: 'historyRedo', isComposing: false });
    eq('redo leaves guidance cleared', query('#byok-round-guidance').textContent, '');
    same('redo keeps same original input node', query('#byok-text'), seqBox);
    same('redo keeps same preview button node', query('#byok-round-preview'), seqButton);
    check('redo keeps preview absent, risk present and no render',
      query('#byok-round-preview-text') === null && statusTexts.includes(riskText) &&
      generation === seqGen && seqBox.value === pastedDraft);
    eq('no clicks between paste/undo/redo', clickAttempts.length, clicksBeforeSeq);
    assertCallsAt(8, 'same-node redo');

    // C) Clear draft after guidance: hint clears, button disabled, no disabled click.
    click('#byok-review', 'review-without-preview-before-clear');
    await settle();
    eq('guidance visible before clear', query('#byok-round-guidance').textContent, guidanceText);
    const clearBox = query('#byok-text');
    const clearButton = query('#byok-round-preview');
    const clearGen = generation;
    dispatchInput('#byok-text', '', { inputType: 'deleteContentBackward', isComposing: false });
    eq('clear draft clears guidance', query('#byok-round-guidance').textContent, '');
    same('clear keeps same input node', query('#byok-text'), clearBox);
    same('clear keeps same preview button node', query('#byok-round-preview'), clearButton);
    check('clear disables preview button in place and keeps risk',
      clearButton.disabled === true && clearButton.hasAttribute('disabled') === true &&
      generation === clearGen && query('#byok-round-preview-text') === null &&
      statusTexts.includes(riskText));
    assertCallsAt(8, 'clear draft');
    check('no disabled control was clicked', clickAttempts.every((c) => c.disabledAtClick === false && c.dispatched === true));

    // D) Set draft, show guidance again, then explicit new preview: old hint must not remain.
    const finalDraft = pastedDraft + ' + final';
    dispatchInput('#byok-text', finalDraft, { inputType: 'insertText', isComposing: false });
    check('draft restored enables same preview button',
      query('#byok-text') === clearBox && query('#byok-round-preview') === clearButton &&
      clearButton.disabled === false && query('#byok-round-guidance').textContent === '');
    click('#byok-review', 'review-without-preview-before-fresh-preview');
    await settle();
    eq('guidance visible before fresh explicit preview', query('#byok-round-guidance').textContent, guidanceText);
    const generationBeforePreview = generation;
    click('#byok-round-preview', 'fresh-explicit-preview');
    check('fresh explicit preview renders', query('#byok-round-preview-text') !== null);
    check('fresh explicit preview is a real render', generation > generationBeforePreview);
    eq('fresh explicit preview leaves no guidance residual', query('#byok-round-guidance').textContent, '');
    const expectedPreview =
      'Previous round (selected Q&A)\n' +
      `User:\n${firstDraft}\n` +
      `Assistant:\n${nativeAnswers[0]}\n` +
      `Current message (round 2):\n${finalDraft}`;
    eq('fresh explicit preview text equals previous + final draft', visiblePreviewText(), expectedPreview);
    check('risk warning survives fresh explicit preview render',
      statusTexts.includes(riskText), JSON.stringify(statusTexts));
    assertCallsAt(8, 'fresh explicit preview');

    // Final explicit review continues and prepare text matches the shown preview.
    click('#byok-review', 'final-explicit-review');
    await settle();
    eq('final bridge sequence includes failed attempt plus final explicit review',
      JSON.stringify(bridgeCalls.map((c) => c.cmd)),
      JSON.stringify([
        'byok_get', 'byok_check_target',
        'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn',
        'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn',
        'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn',
      ]));
    eq('final prepare text equals explicit preview', bridgeCalls[9].req?.text, expectedPreview);
    eq('final review uses third ticket', bridgeCalls[10].req?.id, 'sim-ticket-3');
    check('final answer rendered and no chat_send used',
      root.innerHTML.includes(nativeAnswers[1]) && !bridgeCalls.some((c) => c.cmd.startsWith('chat_')));
    check('no Check again invoked', clickAttempts.every((c) => c.selector !== '[data-action=chat-byok]'));
    check('all synthetic inputs are non-IME/composition events',
      inputEvents.every((e) => e.isComposing === false) &&
      compositionEvents.every((e) => e.type.endsWith('-simulated')));
    check('never attempted a disabled click',
      clickAttempts.every((c) => c.disabledAtClick === false && c.dispatched === true));
  });
}

test('in-place guidance transitions clear across config revoke clearChat and target switch', async () => {
  const chat = await import(chatUrl);
  const i18n = await import(i18nUrl);
  const api = await import(apiUrl);
  i18n.setCatalogs({ 'zh-CN': zh, en });
  for (const lang of ['en', 'zh-CN']) {
    i18n.setLanguage(lang);
    const riskText = i18n.t('chat.turn_discarded');
    const guidanceText = i18n.t('chat.round_preview');

    // 1) Configuration revocation through the real byokChanges event.
    let state = await enterGuidanceWithRisk(chat);
    check(`guidance and risk visible before revoke (${lang})`,
      state.guidance.textContent === guidanceText && statusTexts.includes(riskText));
    let oldGuidance = state.guidance;
    let oldBox = state.box;
    let callsBefore = bridgeCalls.length;
    api.byokChanges.dispatchEvent(new Event('change'));
    await settle();
    check(`config revoke removes target guidance and risk (${lang})`,
      query('#byok-text') === null && query('#byok-round-guidance') === null &&
      oldGuidance.detached === true &&
      !root.innerHTML.includes(guidanceText) && !root.innerHTML.includes(riskText));
    const revokedHtml = root.innerHTML;
    oldBox.value = 'LATE_OLD_INPUT';
    oldBox.dispatchEvent(makeEvent('input', { target: oldBox }));
    check(`late old node input ignored after revoke (${lang})`,
      root.innerHTML === revokedHtml && bridgeCalls.length === callsBefore && query('#byok-text') === null);

    // 2) clearChat after in-place guidance appears.
    state = await enterGuidanceWithRisk(chat);
    check(`guidance and risk visible before clearChat (${lang})`,
      state.guidance.textContent === guidanceText && statusTexts.includes(riskText));
    oldGuidance = state.guidance;
    oldBox = state.box;
    callsBefore = bridgeCalls.length;
    chat.clearChat();
    await settle();
    check(`clearChat clears view and detaches old guidance (${lang})`,
      root.innerHTML === '' && query('#byok-text') === null &&
      query('#byok-round-guidance') === null && oldGuidance.detached === true);
    oldBox.value = 'LATE_OLD_INPUT';
    oldBox.dispatchEvent(makeEvent('input', { target: oldBox }));
    check(`late old node input ignored after clearChat (${lang})`,
      root.innerHTML === '' && bridgeCalls.length === callsBefore);

    // 3) Target switch through two public Check again actions.
    state = await enterGuidanceWithRisk(chat);
    oldGuidance = state.guidance;
    oldBox = state.box;
    callsBefore = bridgeCalls.length;
    bridgeMode = 'target-switch';
    targetSwitchPhase = 0;
    await chat.actions['chat-byok']();
    await settle();
    check(`first target check removes guidance and risk (${lang})`,
      query('#byok-text') === null && query('#byok-round-guidance') === null &&
      oldGuidance.detached === true &&
      !root.innerHTML.includes(guidanceText) && !root.innerHTML.includes(riskText));
    await chat.actions['chat-byok']();
    await settle();
    const freshGuidance = query('#byok-round-guidance');
    check(`switched target B shows fresh empty guidance and no old risk (${lang})`,
      query('#byok-text') !== null && query('#byok-text').value === '' &&
      freshGuidance !== null && freshGuidance !== oldGuidance &&
      freshGuidance.textContent === '' && oldGuidance.detached === true &&
      root.innerHTML.includes(profileB.model) && !root.innerHTML.includes(profile.model) &&
      !root.innerHTML.includes(riskText));
    eq(`target switch bridge sequence (${lang})`,
      JSON.stringify(bridgeCalls.slice(callsBefore).map((c) => c.cmd)),
      JSON.stringify(['byok_check_target', 'byok_get', 'byok_check_target']));
    const switchedHtml = root.innerHTML;
    oldBox.value = 'LATE_OLD_INPUT';
    oldBox.dispatchEvent(makeEvent('input', { target: oldBox }));
    check(`late old node input cannot pollute switched target B (${lang})`,
      root.innerHTML === switchedHtml && query('#byok-text').value === '' &&
      bridgeCalls.length === callsBefore + 3);
  }
});

test('same target Check again keeps draft clears old preview and auto rebuilds previous round preview in both languages', async () => {
  const chat = await import(chatUrl);
  const i18n = await import(i18nUrl);
  i18n.setCatalogs({ 'zh-CN': zh, en });
  for (const lang of ['en', 'zh-CN']) {
    i18n.setLanguage(lang);
    resetSession(chat);
    bridgeMode = 'normal';
    targetSwitchPhase = 0;
    await chat.actions['chat-byok']();
    dispatchInput('#byok-text', 'First round draft', { inputType: 'insertText', isComposing: false });
    click('#byok-round-preview', `same-target-round1-preview-${lang}`);
    click('#byok-review', `same-target-round1-review-${lang}`);
    await settle();

    const round2Draft = 'Second round draft';
    dispatchInput('#byok-text', round2Draft, { inputType: 'insertText', isComposing: false });
    let checkbox = query('#byok-use-previous');
    check(`previous round checkbox is offered before recheck (${lang})`, checkbox !== null);
    checkbox.checked = true;
    checkbox.dispatchEvent(makeEvent('change', { target: checkbox }));
    const oldPreview = query('#byok-round-preview-text');
    const expectedCombined =
      'Previous round (selected Q&A)\n' +
      'User:\nFirst round draft\n' +
      `Assistant:\n${nativeAnswers[0]}\n` +
      `Current message (round 2):\n${round2Draft}`;
    check(`old combined preview exists before recheck (${lang})`,
      oldPreview !== null && visiblePreviewText() === expectedCombined);

    const callsBeforeRecheck = bridgeCalls.length;
    await chat.actions['chat-byok']();
    await settle();
    eq(`same target recheck bridge commands (${lang})`,
      JSON.stringify(bridgeCalls.slice(callsBeforeRecheck).map((c) => c.cmd)),
      JSON.stringify(['byok_check_target']));
    check(`no automatic prepare review cancel or send calls during recheck (${lang})`,
      !bridgeCalls.slice(callsBeforeRecheck).some((c) =>
        ['byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn', 'byok_cancel_turn', 'chat_send'].includes(c.cmd)));

    const boxAfter = query('#byok-text');
    eq(`same target recheck keeps the draft (${lang})`,
      boxAfter === null ? null : boxAfter.value, round2Draft);
    check(`old preview is removed and detached after recheck (${lang})`,
      query('#byok-round-preview-text') === null && oldPreview.detached === true &&
      !root.innerHTML.includes('id="byok-round-preview-text"'));
    checkbox = query('#byok-use-previous');
    check(`previous round is still offered unchecked after recheck (${lang})`,
      checkbox !== null && checkbox.checked === false &&
      !/<input\b[^>]*id=["']byok-use-previous["'][^>]*\bchecked\b/i.test(root.innerHTML));

    const callsBeforeReselect = bridgeCalls.length;
    checkbox.checked = true;
    checkbox.dispatchEvent(makeEvent('change', { target: checkbox }));
    const newPreview = query('#byok-round-preview-text');
    check(`re-selecting previous round automatically creates a fresh preview (${lang})`,
      newPreview !== null && newPreview !== oldPreview && visiblePreviewText() === expectedCombined);
    check(`previous round checkbox is checked after re-selection (${lang})`,
      query('#byok-use-previous').checked === true);
    eq(`re-selecting previous round makes no bridge calls (${lang})`,
      bridgeCalls.length, callsBeforeReselect);
    check(`no automatic prepare review cancel or send calls through re-selection (${lang})`,
      !bridgeCalls.slice(callsBeforeRecheck).some((c) =>
        ['byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn', 'byok_cancel_turn', 'chat_send'].includes(c.cmd)));
    check(`no disabled control clicked (${lang})`,
      clickAttempts.every((c) => c.disabledAtClick === false && c.dispatched === true));
  }
});

function resetPostHandoffFixture(chat) {
  resetSession(chat);
  bridgeMode = 'normal';
  targetSwitchPhase = 0;
  compositionEvents.length = 0;
}

async function reachPostHandoffBranch(chat, i18n, lang, selected) {
  i18n.setCatalogs({ 'zh-CN': zh, en });
  i18n.setLanguage(lang);
  resetPostHandoffFixture(chat);
  const catalog = lang === 'en' ? en : zh;
  const label = `${lang}/${selected ? 'selected' : 'unselected'}`;
  const localDraft = 'LOCAL_CHAT_DRAFT_STAYS';
  chat.onInput({ target: { id: 'chat-in', value: localDraft } });

  await chat.actions['chat-byok']();
  eq(`post-handoff entry sequence (${label})`, JSON.stringify(bridgeCalls.map((c) => c.cmd)),
    JSON.stringify(['byok_get', 'byok_check_target']));
  const firstDraft = 'Round 1 draft';
  dispatchInput('#byok-text', firstDraft, { inputType: 'insertText', isComposing: false });
  click('#byok-review', `post-handoff-round1-review-${label}`);
  await settle();
  eq(`post-handoff round1 call sequence (${label})`, JSON.stringify(bridgeCalls.map((c) => c.cmd)),
    JSON.stringify(['byok_get', 'byok_check_target', 'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn']));
  eq(`post-handoff round1 prepare text (${label})`, bridgeCalls[3].req?.text, firstDraft);
  eq(`post-handoff round1 ticket (${label})`, bridgeCalls[4].req?.id, 'sim-ticket-1');
  check(`post-handoff round1 answer rendered and draft cleared (${label})`,
    root.innerHTML.includes(nativeAnswers[0]) && query('#byok-text')?.value === '');
  let checkbox = query('#byok-use-previous');
  check(`post-handoff previous round offered unchecked (${label})`,
    checkbox !== null && checkbox.disabled === false && checkbox.checked === false &&
    query('#byok-round-preview-text') === null &&
    root.innerHTML.includes(catalog['chat.round_previous_available']));

  const round2Draft = 'Round 2 draft';
  dispatchInput('#byok-text', round2Draft, { inputType: 'insertText', isComposing: false });
  const selectedPreview =
    'Previous round (selected Q&A)\n' +
    `User:\n${firstDraft}\n` +
    `Assistant:\n${nativeAnswers[0]}\n` +
    `Current message (round 2):\n${round2Draft}`;
  if (selected) {
    checkbox.checked = true;
    checkbox.dispatchEvent(makeEvent('change', { target: checkbox }));
    check(`post-handoff selected checkbox and preview (${label})`,
      query('#byok-use-previous').checked === true && visiblePreviewText() === selectedPreview);
  } else {
    check(`post-handoff unselected checkbox unchecked and no preview (${label})`,
      query('#byok-use-previous').checked === false && query('#byok-round-preview-text') === null);
  }
  assertCallsAt(5, `post-handoff selection ${label}`);
  failNextReview = true;
  click('#byok-review', `post-handoff-after-handoff-review-${label}`);
  await settle();
  await settle();
  assertCallsAt(8, `post-handoff failure ${label}`);
  eq(`post-handoff failure exact commands (${label})`, JSON.stringify(bridgeCalls.map((c) => c.cmd)),
    JSON.stringify([
      'byok_get', 'byok_check_target',
      'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn',
      'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn',
    ]));
  eq(`post-handoff failure prepare text (${label})`, bridgeCalls[6].req?.text,
    selected ? selectedPreview : round2Draft);
  eq(`post-handoff failure prepare keyRef (${label})`, bridgeCalls[6].req?.keyRef, profile.keyRef);
  eq(`post-handoff failure review ticket (${label})`, bridgeCalls[7].req?.id, 'sim-ticket-2');
  check(`post-handoff failure has no hidden submit/cancel/save (${label})`,
    !bridgeCalls.some((c) => c.cmd.startsWith('chat_') ||
      ['byok_save', 'byok_delete', 'set_settings', 'byok_cancel_turn'].includes(c.cmd)));
  const boxAfterFailure = query('#byok-text');
  const boxTag = /<textarea\b[^>]*\bid=["']byok-text["'][^>]*>/i.exec(root.innerHTML)?.[0] ?? '';
  check(`post-handoff failure draft kept editable (${label})`,
    boxAfterFailure?.value === round2Draft && !hasBooleanAttr(boxTag, 'readonly'));
  checkbox = query('#byok-use-previous');
  const retainedPreview = selected ? selectedPreview : round2Draft;
  check(`post-handoff failure old round offered with state and preview (${label})`,
    checkbox !== null && checkbox.disabled === false && checkbox.checked === selected &&
    query('#byok-round-preview-text') !== null && visiblePreviewText() === retainedPreview);
  if (!selected) {
    check(`post-handoff unselected preview excludes old round (${label})`,
      !retainedPreview.includes('Previous round') && !retainedPreview.includes(nativeAnswers[0]));
  }
  const guidance = query('#byok-round-guidance');
  check(`post-handoff failure hints, empty guidance and warning (${label})`,
    root.innerHTML.includes(catalog['chat.round_default_no_history']) &&
    root.innerHTML.includes(catalog['chat.round_previous_available']) &&
    guidance !== null && guidance.textContent === '' && statusTexts.includes(catalog['chat.turn_discarded']) &&
    !statusTexts.includes(catalog['chat.turn_wait']) && !statusTexts.includes(catalog['chat.turn_cancelled']) &&
    !statusTexts.includes(catalog['chat.turn_not_sent']), JSON.stringify(statusTexts));
  eq(`post-handoff failure local chat draft untouched (${label})`, chat.draftText(), localDraft);
  return { catalog, localDraft, round2Draft, retainedPreview };
}

async function explicitResendAfterHandoff(chat, lang, selected, observed) {
  const label = `${lang}/${selected ? 'selected' : 'unselected'}`;
  click('#byok-review', `post-handoff-explicit-resend-${label}`);
  await settle();
  await settle();
  assertCallsAt(11, `post-handoff explicit resend ${label}`);
  eq(`post-handoff explicit resend exact commands (${label})`, JSON.stringify(bridgeCalls.map((c) => c.cmd)),
    JSON.stringify([
      'byok_get', 'byok_check_target',
      'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn',
      'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn',
      'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn',
    ]));
  eq(`post-handoff explicit resend prepare text (${label})`, bridgeCalls[9].req?.text,
    selected ? observed.retainedPreview : observed.round2Draft);
  eq(`post-handoff explicit resend prepare keyRef (${label})`, bridgeCalls[9].req?.keyRef, profile.keyRef);
  eq(`post-handoff explicit resend fresh ticket (${label})`, bridgeCalls[10].req?.id, 'sim-ticket-3');
  check(`post-handoff explicit resend excludes old round only when unselected (${label})`,
    selected || (!bridgeCalls[9].req?.text.includes('Previous round') &&
      !bridgeCalls[9].req?.text.includes(nativeAnswers[0])));
  check(`post-handoff explicit resend has no hidden submit/cancel/save (${label})`,
    !bridgeCalls.some((c) => c.cmd.startsWith('chat_') ||
      ['byok_save', 'byok_delete', 'set_settings', 'byok_cancel_turn'].includes(c.cmd)));
  check(`post-handoff success answer rendered and state cleared (${label})`,
    root.innerHTML.includes(nativeAnswers[1]) && query('#byok-text').value === '' &&
    query('#byok-use-previous').checked === false && query('#byok-round-preview-text') === null &&
    !statusTexts.includes(observed.catalog['chat.turn_discarded']));
  eq(`post-handoff explicit resend local chat draft untouched (${label})`, chat.draftText(), observed.localDraft);
  check(`post-handoff no disabled control clicked (${label})`,
    clickAttempts.every((c) => c.disabledAtClick === false && c.dispatched === true));
}

for (const lang of ['en', 'zh-CN']) {
  test(`post-handoff direct explicit review keeps selected previous round without automatic resend (${lang})`, async () => {
    const chat = await import(chatUrl);
    const i18n = await import(i18nUrl);
    const observed = await reachPostHandoffBranch(chat, i18n, lang, true);
    await explicitResendAfterHandoff(chat, lang, true, observed);
  });

  test(`post-handoff direct explicit review without previous selection does not auto-carry old round (${lang})`, async () => {
    const chat = await import(chatUrl);
    const i18n = await import(i18nUrl);
    const observed = await reachPostHandoffBranch(chat, i18n, lang, false);
    await explicitResendAfterHandoff(chat, lang, false, observed);
  });
}

async function reachTwoRoundPostHandoff(chat, i18n, lang) {
  i18n.setCatalogs({ 'zh-CN': zh, en });
  i18n.setLanguage(lang);
  resetPostHandoffFixture(chat);
  const catalog = lang === 'en' ? en : zh;
  const localDraft = 'LOCAL_CHAT_DRAFT_STAYS';
  chat.onInput({ target: { id: 'chat-in', value: localDraft } });

  await chat.actions['chat-byok']();
  eq(`two-round entry sequence (${lang})`, JSON.stringify(bridgeCalls.map((c) => c.cmd)),
    JSON.stringify(['byok_get', 'byok_check_target']));
  const r1Draft = 'R1_Q';
  const r2Draft = 'R2_Q';
  const r3Draft = 'R3_Q';
  const r1Answer = 'SIM_ANSWER_1';
  const r2Answer = 'SIM_ANSWER_2';

  // Round 1 completes normally.
  dispatchInput('#byok-text', r1Draft, { inputType: 'insertText', isComposing: false });
  click('#byok-review', `two-round-r1-review-${lang}`);
  await settle();
  eq(`two-round R1 calls (${lang})`, JSON.stringify(bridgeCalls.map((c) => c.cmd)),
    JSON.stringify(['byok_get', 'byok_check_target', 'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn']));
  eq(`two-round R1 prepare (${lang})`, bridgeCalls[3].req?.text, r1Draft);
  eq(`two-round R1 ticket (${lang})`, bridgeCalls[4].req?.id, 'sim-ticket-1');
  check(`two-round R1 answer rendered and previous offered (${lang})`,
    root.innerHTML.includes(r1Answer) && query('#byok-text')?.value === '' &&
    query('#byok-use-previous') !== null && query('#byok-use-previous').checked === false);

  // Round 2 succeeds while explicitly selecting Round 1.
  dispatchInput('#byok-text', r2Draft, { inputType: 'insertText', isComposing: false });
  let checkbox = query('#byok-use-previous');
  checkbox.checked = true;
  checkbox.dispatchEvent(makeEvent('change', { target: checkbox }));
  const r2Preview =
    'Previous round (selected Q&A)\n' +
    `User:\n${r1Draft}\n` +
    `Assistant:\n${r1Answer}\n` +
    `Current message (round 2):\n${r2Draft}`;
  eq(`two-round R2 selected preview (${lang})`, visiblePreviewText(), r2Preview);
  assertCallsAt(5, `two-round R2 selection ${lang}`);
  click('#byok-review', `two-round-r2-review-${lang}`);
  await settle();
  eq(`two-round R2 calls (${lang})`, JSON.stringify(bridgeCalls.map((c) => c.cmd)),
    JSON.stringify([
      'byok_get', 'byok_check_target',
      'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn',
      'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn',
    ]));
  eq(`two-round R2 prepare text (${lang})`, bridgeCalls[6].req?.text, r2Preview);
  eq(`two-round R2 ticket (${lang})`, bridgeCalls[7].req?.id, 'sim-ticket-2');
  check(`two-round R2 answer rendered and state cleared (${lang})`,
    root.innerHTML.includes(r2Answer) && query('#byok-text')?.value === '' &&
    query('#byok-use-previous')?.checked === false && query('#byok-round-preview-text') === null);

  // Round 3 selects only the latest completed round (Round 2), never Round 1.
  dispatchInput('#byok-text', r3Draft, { inputType: 'insertText', isComposing: false });
  checkbox = query('#byok-use-previous');
  checkbox.checked = true;
  checkbox.dispatchEvent(makeEvent('change', { target: checkbox }));
  const expectedR3Preview =
    'Previous round (selected Q&A)\n' +
    `User:\n${r2Draft}\n` +
    `Assistant:\n${r2Answer}\n` +
    `Current message (round 3):\n${r3Draft}`;
  eq(`two-round R3 selected preview (${lang})`, visiblePreviewText(), expectedR3Preview);
  check(`two-round R3 preview has only latest previous and no round1 marker (${lang})`,
    expectedR3Preview.split('Previous round (selected Q&A)').length === 2 &&
    !expectedR3Preview.includes(r1Draft) && !expectedR3Preview.includes(r1Answer));
  assertCallsAt(8, `two-round R3 selection ${lang}`);

  // Round 3 fails after handoff; draft and Round-2-only preview are observed before explicit resend.
  failNextReview = true;
  click('#byok-review', `two-round-r3-fail-${lang}`);
  await settle();
  await settle();
  assertCallsAt(11, `two-round R3 failure ${lang}`);
  eq(`two-round R3 failure exact commands (${lang})`, JSON.stringify(bridgeCalls.map((c) => c.cmd)),
    JSON.stringify([
      'byok_get', 'byok_check_target',
      'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn',
      'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn',
      'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn',
    ]));
  eq(`two-round R3 failure prepare text (${lang})`, bridgeCalls[9].req?.text, expectedR3Preview);
  eq(`two-round R3 failure ticket (${lang})`, bridgeCalls[10].req?.id, 'sim-ticket-3');
  check(`two-round R3 failure has no hidden submit (${lang})`,
    !bridgeCalls.some((c) => c.cmd.startsWith('chat_') ||
      ['byok_save', 'byok_delete', 'set_settings', 'byok_cancel_turn'].includes(c.cmd)));
  check(`two-round R3 failure keeps round2-only preview and draft (${lang})`,
    query('#byok-text')?.value === r3Draft && query('#byok-text')?.readOnly !== true &&
    query('#byok-use-previous') !== null && query('#byok-use-previous').checked === true &&
    query('#byok-use-previous').disabled === false && visiblePreviewText() === expectedR3Preview &&
    !visiblePreviewText().includes(r1Draft) && !visiblePreviewText().includes(r1Answer));
  check(`two-round R3 failure warning/hints/guidance (${lang})`,
    statusTexts.includes(catalog['chat.turn_discarded']) &&
    root.innerHTML.includes(catalog['chat.round_previous_available']) &&
    query('#byok-round-guidance')?.textContent === '' && !statusTexts.includes(catalog['chat.turn_wait']));
  eq(`two-round R3 failure local chat draft untouched (${lang})`, chat.draftText(), localDraft);

  // No edit: explicit review uses the retained R2+current preview with a fresh ticket.
  click('#byok-review', `two-round-r3-explicit-resend-${lang}`);
  await settle();
  await settle();
  assertCallsAt(14, `two-round R3 explicit resend ${lang}`);
  eq(`two-round final exact call sequence (${lang})`, JSON.stringify(bridgeCalls.map((c) => c.cmd)),
    JSON.stringify([
      'byok_get', 'byok_check_target',
      'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn',
      'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn',
      'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn',
      'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn',
    ]));
  eq(`two-round final prepare equals expected R2-only preview (${lang})`,
    bridgeCalls[12].req?.text, expectedR3Preview);
  eq(`two-round final prepare keyRef (${lang})`, bridgeCalls[12].req?.keyRef, profile.keyRef);
  eq(`two-round final fresh ticket (${lang})`, bridgeCalls[13].req?.id, 'sim-ticket-4');
  check(`two-round final text excludes round1 marker (${lang})`,
    bridgeCalls[12].req?.text === expectedR3Preview &&
    !bridgeCalls[12].req?.text.includes(r1Draft) && !bridgeCalls[12].req?.text.includes(r1Answer));
  check(`two-round final has no hidden submit (${lang})`,
    !bridgeCalls.some((c) => c.cmd.startsWith('chat_') ||
      ['byok_save', 'byok_delete', 'set_settings', 'byok_cancel_turn'].includes(c.cmd)));
  // Third successful review uses the existing fixture fallback answer for answer index 2.
  check(`two-round final success renders fixed third answer and cleans state (${lang})`,
    root.innerHTML.includes('SIM_ANSWER_EXTRA') && query('#byok-text')?.value === '' &&
    query('#byok-use-previous')?.checked === false && query('#byok-round-preview-text') === null &&
    !statusTexts.includes(catalog['chat.turn_discarded']));
  eq(`two-round final local chat draft untouched (${lang})`, chat.draftText(), localDraft);
  check(`two-round no disabled control clicked (${lang})`,
    clickAttempts.every((c) => c.disabledAtClick === false && c.dispatched === true));
}

for (const lang of ['en', 'zh-CN']) {
  test(`post-handoff direct explicit review after two completed rounds includes only latest previous round (${lang})`, async () => {
    const chat = await import(chatUrl);
    const i18n = await import(i18nUrl);
    await reachTwoRoundPostHandoff(chat, i18n, lang);
  });
}
