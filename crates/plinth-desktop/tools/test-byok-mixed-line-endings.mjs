// Independent pure-memory mixed line-ending test for BYOK previous-round preview.
// Reuses the 57245339 real frontend layout and the historical paste fake-DOM pattern.
// Reads only adjacent ../ui modules; no fs writes, window, network, child process,
// real user data, or native WebView measurement. HTML visible text is simulated
// using HTML newline normalization (CRLF and lone CR -> LF) and <pre> leading-LF rule;
// raw preview/prepare bytes retain the selected previous answer's line endings.

import { test } from 'node:test';
import assert from 'node:assert/strict';

const chatUrl = new URL('../ui/js/screens/chat.js', import.meta.url).href;

const calls = [];
const clickAttempts = [];
const simulatedInputs = [];
const compositionEvents = [];
const profile = { keyRef: 'mixed-ending-key', baseUrl: 'https://mixed.invalid/v1', model: 'sim-model' };

const previousAsk = 'Previous question with "quote" & <tag>';
// Mixed line endings intentionally live in the completed previous answer:
// CRLF, lone CR, and LF.
const previousAnswer = '第一轮答复：保留 CRLF、CR 与 LF & <标签> "引号"\r\n第二行（CRLF）\r第三行（CR）\n第四行（LF）';
// Clipboard-sourced raw text for current-round pastes also has CRLF, lone CR and LF.
const pasteRaw = '粘贴原稿\r\n第二行（CRLF）\r第三行（CR）\n第四行（LF）';
// textarea.value readback normalizes CRLF and lone CR to LF.
const pasteReadback = pasteRaw.replace(/\r\n?/g, '\n');
const editRaw = '编辑稿\r\n第二行（CRLF）\r第三行（CR）\n第四行（LF）';
const editReadback = editRaw.replace(/\r\n?/g, '\n');

let reviewCount = 0;
let ticketSeq = 0;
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

function escHtml(value) {
  return String(value ?? '').replace(/[&<>"']/g, (c) => ({
    '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;',
  })[c]);
}

function normalizeHtmlNewlines(text) {
  // HTML input stream preprocessing: CRLF and lone CR become LF.
  return String(text).replace(/\r\n?/g, '\n');
}

function visibleFromHtmlFragment(fragment) {
  let visible = normalizeHtmlNewlines(fragment);
  visible = decodeEntities(visible);
  // The HTML parser ignores one LF immediately after a <pre> start tag.
  if (visible.startsWith('\n')) visible = visible.slice(1);
  return visible;
}

function composePreview(ask, answer, draft, roundNumber) {
  return (
    'Previous round (selected Q&A)\n' +
    `User:\n${ask}\n` +
    `Assistant:\n${answer}\n` +
    `Current message (round ${roundNumber}):\n${draft}`
  );
}

function expectedPreviewHtml(text) {
  const leadingLf = text.startsWith('\n') ? '\n' : '';
  // i18n has no catalogs loaded in this fixture; t('chat.turn_text') returns its key.
  return `<pre class="round-preview" id="byok-round-preview-text" role="region" tabindex="0" aria-label="chat.turn_text">${leadingLf}${escHtml(text)}</pre>`;
}

function expectedVisiblePreview(text) {
  // Independent expectation: visible text comes from the raw preview text by
  // newline normalization only; do not reuse the renderer's leading-LF rule.
  return normalizeHtmlNewlines(text);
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
let lastRawPreviewHtml = null;
let lastRawPreviewInner = null;

const root = new MiniEl('div');
root.hidden = false;
Object.defineProperty(root, 'innerHTML', {
  get() { return htmlSource; },
  set(value) {
    htmlSource = String(value);
    generation += 1;
    lastRawPreviewHtml = null;
    lastRawPreviewInner = null;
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
      lastRawPreviewHtml = preMatch[0];
      lastRawPreviewInner = preMatch[1];
      const pre = makeEl('pre', 'byok-round-preview-text', preMatch[0]);
      pre.textContent = visibleFromHtmlFragment(preMatch[1]);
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
    if (cmd === 'byok_get_turn_version') assert.deepEqual(payload, {}, 'byok_get_turn_version must carry no request fields');
    switch (cmd) {
      case 'byok_get':
      case 'byok_check_target':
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
        reviewCount += 1;
        return reviewCount === 1 ? previousAnswer : 'SECOND_ROUND_ANSWER';
      case 'byok_cancel_turn':
        return true;
      case 'chat_send':
        throw new Error('unexpected chat_send call');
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
  clickAttempts.push({ label, selector, disabledAtClick, dispatched });
  return { el, label, disabledAtClick, dispatched };
}

async function settle(n = 40) {
  for (let i = 0; i < n; i++) await Promise.resolve();
}

function callsOf(cmd) { return calls.filter((c) => c.cmd === cmd); }

function resetTestState(chat) {
  // Each test starts from the module's fresh local state so shared bridge calls,
  // fake DOM nodes and chat/round/target state cannot leak across tests.
  chat.clearChat();
  calls.length = 0;
  clickAttempts.length = 0;
  simulatedInputs.length = 0;
  compositionEvents.length = 0;
  reviewCount = 0;
  ticketSeq = 0;
  versionSeq = 0;
  lastVersion = null;
  usedVersions.clear();
  miniDocument.activeElement = null;
  root.innerHTML = '';
  root.hidden = false;
  root.detached = false;
  lastRawPreviewHtml = null;
  lastRawPreviewInner = null;
  generation = 0;
}

test('mixed previous-answer CRLF/CR/LF and textarea LF paste: raw preview, visible HTML text, and prepared UTF-8 differ as expected', async () => {
  const chat = await import(chatUrl);
  resetTestState(chat);
  await chat.actions['chat-byok']();
  await settle();
  assert.deepEqual(calls.map((c) => c.cmd), ['byok_get', 'byok_check_target']);
  assert.equal(query('#byok-text').value, '');

  // Round 1 completes with a previous answer containing CRLF, lone CR and LF.
  let box = query('#byok-text');
  box.focus();
  box.setSelectionRange(2, 2);
  dispatchInput(box, previousAsk, 'insertText');
  assert.equal(query('#byok-round-preview').disabled, false, 'typing enables preview button');
  click('#byok-round-preview', 'round1-preview');
  assert.equal(query('#byok-round-preview-text').textContent, previousAsk);
  click('#byok-review', 'round1-review');
  await settle();
  assert.deepEqual(calls.map((c) => c.cmd),
    ['byok_get', 'byok_check_target', 'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn']);
  assert.equal(callsOf('byok_prepare_turn')[0].req.text, previousAsk);
  assert.equal(query('#byok-use-previous') !== null, true);
  assert.equal(query('#byok-use-previous').checked, false);
  assert.equal(query('#byok-text').value, '');

  // Round 2 paste: raw clipboard had CRLF/lone CR/LF; textarea.value readback is LF-only.
  box = query('#byok-text');
  box.focus();
  box.setSelectionRange(0, 0);
  assert.equal(pasteRaw.includes('\r\n') && pasteRaw.replace(/\r\n/g, '').includes('\r') && pasteRaw.includes('\n'), true);
  assert.equal(pasteReadback.includes('\r'), false);
  assert.equal(pasteReadback, pasteRaw.replace(/\r\n?/g, '\n'));
  dispatchInput(box, pasteReadback, 'insertFromPaste');
  assert.equal(box.value, pasteReadback);
  assert.equal(calls.length, 5, 'round2 paste makes no bridge call');
  assert.equal(query('#byok-round-preview').disabled, false, 'paste updates preview button enabled in place');
  assert.equal(query('#byok-round-preview-text'), null);

  // Select previous round: initial auto preview contains raw previous answer line endings.
  const checkbox = query('#byok-use-previous');
  checkbox.checked = true;
  checkbox.dispatchEvent(makeEvent('change', { target: checkbox }));
  const initialPre = query('#byok-round-preview-text');
  assert.ok(initialPre, 'previous-round selection renders preview');
  const initialComposed = composePreview(previousAsk, previousAnswer, pasteReadback, 2);
  assert.equal(lastRawPreviewInner, escHtml(initialComposed), 'initial raw preview HTML inner');
  assert.equal(initialPre.textContent, expectedVisiblePreview(initialComposed), 'initial visible preview text');
  assert.ok(lastRawPreviewHtml.includes('\r\n'), 'raw HTML retains CRLF from previous answer');
  assert.ok(lastRawPreviewHtml.replace(/\r\n/g, '').includes('\r'), 'raw HTML retains lone CR from previous answer');
  assert.equal(initialPre.textContent.includes('\r'), false, 'simulated parsed visible text has LF only');
  assert.equal(calls.length, 5, 'include-previous selection makes no bridge call');

  // Edit after selection: old preview must be invalidated without prepare/review/send.
  box = query('#byok-text');
  box.focus();
  box.setSelectionRange(2, 2);
  dispatchInput(box, editReadback, 'insertFromPaste');
  assert.equal(query('#byok-round-preview-text'), null, 'edit removes old preview before explicit re-preview');
  assert.equal(initialPre.detached, true, 'old preview node detached by edit');
  assert.equal(query('#byok-text').value, editReadback);
  assert.equal(query('#byok-round-preview').disabled, false, 'edit keeps preview button enabled');
  assert.equal(calls.length, 5, 'edit makes no bridge call');
  assert.equal(callsOf('byok_prepare_turn').length, 1);
  assert.equal(callsOf('byok_review_turn').length, 1);
  assert.equal(calls.some((c) => c.cmd === 'chat_send'), false);

  // Explicit re-preview: independently compare composed raw text, raw preview HTML,
  // HTML-parsed visible text, and later actual prepared UTF-8 bytes.
  const expectedComposed = composePreview(previousAsk, previousAnswer, editReadback, 2);
  const expectedRawHtml = expectedPreviewHtml(expectedComposed);
  const expectedVisible = expectedVisiblePreview(expectedComposed);
  const expectedUtf8 = Buffer.from(expectedComposed, 'utf8');
  const expectedRawHasCrlf = expectedComposed.includes('\r\n');
  const expectedRawHasLoneCr = expectedComposed.replace(/\r\n/g, '').includes('\r');
  const expectedRawHasLf = expectedComposed.includes('\n');
  assert.equal(expectedRawHasCrlf && expectedRawHasLoneCr && expectedRawHasLf, true);
  assert.equal(expectedVisible.includes('\r'), false, 'visible expectation normalizes all line endings to LF');
  assert.equal(expectedRawHtml.includes('\r\n'), true, 'raw HTML expectation retains CRLF bytes');
  assert.equal(expectedRawHtml.replace(/\r\n/g, '').includes('\r'), true, 'raw HTML expectation retains lone CR');

  click('#byok-round-preview', 'explicit-repreview');
  const finalPre = query('#byok-round-preview-text');
  assert.ok(finalPre, 'explicit re-preview renders new preview');
  assert.notEqual(finalPre, initialPre, 'explicit re-preview creates a fresh preview node');
  assert.equal(lastRawPreviewHtml, expectedRawHtml, 'raw preview HTML must match independent expected HTML byte-for-byte');
  assert.equal(lastRawPreviewInner, escHtml(expectedComposed), 'raw preview inner HTML equal independent escaped composition');
  assert.equal(finalPre.textContent, expectedVisible, 'HTML-parsed visible preview matches normalized LF visible expectation');
  assert.equal(finalPre.textContent.includes('\r'), false);
  const capturedRawPreviewHtml = lastRawPreviewHtml;
  const capturedRawPreviewInner = lastRawPreviewInner;
  const capturedVisiblePreview = finalPre.textContent;
  assert.equal(calls.length, 5, 'explicit preview click makes no bridge call');
  assert.equal(callsOf('byok_prepare_turn').length, 1);
  assert.equal(callsOf('byok_review_turn').length, 1);
  assert.equal(calls.some((c) => c.cmd === 'chat_send'), false);

  // Explicit review: actual prepare UTF-8 must match independent raw composed UTF-8,
  // preserving previous answer CRLF/lone CR raw bytes while draft stays LF-only.
  click('#byok-review', 'final-review');
  await settle();
  assert.deepEqual(calls.map((c) => c.cmd), [
    'byok_get', 'byok_check_target', 'byok_get_turn_version',
    'byok_prepare_turn', 'byok_review_turn',
    'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn',
  ]);
  const prepareCalls = callsOf('byok_prepare_turn');
  assert.equal(prepareCalls.length, 2);
  const actualPrepared = prepareCalls[1].req.text;
  const actualPreparedUtf8 = Buffer.from(actualPrepared, 'utf8');
  assert.equal(Buffer.compare(actualPreparedUtf8, expectedUtf8), 0, 'byok_prepare_turn UTF-8 equals expected composition');
  assert.equal(actualPrepared, expectedComposed);
  assert.equal(actualPreparedUtf8.includes(0x0d), true, 'raw prepared UTF-8 retains CR bytes from previous answer');
  assert.equal(actualPreparedUtf8.includes(0x0a), true, 'raw prepared UTF-8 retains LF bytes');
  assert.equal(actualPrepared.includes('\r\n'), true);
  assert.equal(actualPrepared.replace(/\r\n/g, '').includes('\r'), true);
  assert.equal(actualPreparedUtf8.length, expectedUtf8.length);
  assert.equal(actualPreparedUtf8.toString('utf8'), expectedComposed);
  assert.equal(calls.some((c) => c.cmd === 'chat_send'), false);
  assert.equal(compositionEvents.length, 0);
  assert.equal(simulatedInputs.every((e) => e.isComposing === false), true);
  assert.equal(clickAttempts.every((c) => c.disabledAtClick === false && c.dispatched === true), true,
    'never clicked disabled controls');

  console.log('MIXED_LINE_ENDINGS_RECORD ' + JSON.stringify({
    previousAsk,
    previousAnswer,
    pasteRaw,
    pasteReadback,
    editRaw,
    editReadback,
    expectedComposed,
    actualPrepared,
    expectedUtf8Bytes: expectedUtf8.length,
    expectedRawHtmlEqualsCaptured: capturedRawPreviewHtml === expectedRawHtml,
    expectedRawInnerEqualsCaptured: capturedRawPreviewInner === escHtml(expectedComposed),
    expectedVisibleEqualsParsed: capturedVisiblePreview === expectedVisible,
    rawComposedCrlf: expectedRawHasCrlf,
    rawComposedLoneCr: expectedRawHasLoneCr,
    rawComposedLf: expectedRawHasLf,
    visibleHasCr: capturedVisiblePreview.includes('\r'),
    visibleLfCount: capturedVisiblePreview.split('\n').length - 1,
    rawComposedLfCount: expectedComposed.split('\n').length - 1,
    rawComposedCrCount: expectedComposed.split('\r').length - 1,
    prepareCalls: prepareCalls.length,
    reviewCalls: callsOf('byok_review_turn').length,
    clickAttempts,
    simulatedInputs,
    compositionEvents,
    calls: calls.map((c) => c.cmd),
    simulatedOnly: 'fake in-memory DOM/bridge and simulated textarea value readback; not a real WebView measurement',
  }));
});

test('current_only_preview_preserves_leading_lf_and_consecutive_lf_visible_text', async () => {
  const chat = await import(chatUrl);
  resetTestState(chat);
  await chat.actions['chat-byok']();
  await settle();
  assert.deepEqual(calls.map((c) => c.cmd), ['byok_get', 'byok_check_target']);

  // Unchecked current-only preview: LF-leading and consecutive LF draft text
  // are reachable through textarea.value (textarea normalization maps CRLF/CR
  // to LF but keeps LF); CR/CRLF-leading drafts are not reachable here.
  let box = query('#byok-text');
  const leadingLf = '\nA';
  dispatchInput(box, leadingLf, 'insertText');
  assert.equal(query('#byok-round-preview').disabled, false, 'leading LF enables preview');
  click('#byok-round-preview', 'leading-lf-preview');
  const leadingPre = query('#byok-round-preview-text');
  assert.ok(leadingPre, 'leading LF preview exists');
  assert.equal(leadingPre.textContent, expectedVisiblePreview(leadingLf), 'leading LF visible text');
  assert.equal(leadingPre.textContent, '\nA');
  assert.equal(leadingPre.textContent.startsWith('\n'), true, 'leading LF stays visible');

  const consecutiveLf = 'A\n\nB';
  box = query('#byok-text');
  dispatchInput(box, consecutiveLf, 'insertText');
  assert.equal(query('#byok-round-preview-text'), null, 'edit removes old preview');
  assert.equal(query('#byok-round-preview').disabled, false, 'consecutive LF enables preview');
  click('#byok-round-preview', 'consecutive-lf-preview');
  const consecutivePre = query('#byok-round-preview-text');
  assert.ok(consecutivePre, 'consecutive LF preview exists');
  assert.equal(consecutivePre.textContent, expectedVisiblePreview(consecutiveLf), 'consecutive LF visible text');
  assert.equal(consecutivePre.textContent, 'A\n\nB');
  assert.equal(consecutivePre.textContent.split('\n').length - 1, 2, 'both consecutive LFs stay visible');

  assert.deepEqual(calls.map((c) => c.cmd), ['byok_get', 'byok_check_target']);
  assert.equal(calls.some((c) => c.cmd === 'chat_send'), false);
  assert.equal(calls.some((c) => c.cmd === 'byok_prepare_turn'), false);
  assert.equal(calls.some((c) => c.cmd === 'byok_review_turn'), false);
  assert.equal(clickAttempts.every((c) => c.disabledAtClick === false && c.dispatched === true), true);
});

test('R1 current-only raw draft with leading LF, CR, CRLF, consecutive blank lines, or normal text keeps preview and prepare boundary', async () => {
  const chat = await import(chatUrl);
  const { S } = await import(new URL('../ui/js/store.js', import.meta.url).href);
  const cases = [
    { label: 'normal text', raw: '普通文本\n第二行' },
    { label: 'leading LF', raw: '\nLF首行\n尾行' },
    { label: 'leading CR', raw: '\rCR首行\r尾行' },
    { label: 'leading CRLF', raw: '\r\nCRLF首行\r\n尾行' },
    { label: 'consecutive blank lines LF', raw: '\n\n连续空行LF首行' },
    { label: 'consecutive blank lines CR', raw: '\r\r连续空行CR首行' },
    { label: 'consecutive blank lines CRLF', raw: '\r\n\r\n连续空行CRLF首行\n尾行' },
  ];
  for (const { label, raw } of cases) {
    resetTestState(chat);
    S.instance = { state: 'stopped' };
    S.settings = { chat: {} };
    S.chat.messages = [{ role: 'system', content: raw, done: true }];
    assert.equal(raw.trim().length > 0, true, `${label}: fixture reaches raw summary gate`);
    // Raw ingress: summary m.content reaches previewSummary/previewRound without
    // being read from textarea.value. Real textarea readback would normalize CR/CRLF
    // to LF; this fixture intentionally exercises the raw external draft path.
    await chat.actions['chat-summary-byok']({ dataset: { i: '0' } });
    await settle();
    assert.deepEqual(calls.map((c) => c.cmd), ['byok_get', 'byok_check_target'], `${label}: only target preview checks ran`);
    assert.equal(S.chat.messages[0].content, raw, `${label}: raw summary source unchanged before preview`);
    const previewButton = query('#byok-round-preview');
    assert.ok(previewButton, `${label}: preview button exists`);
    assert.equal(previewButton.disabled, false, `${label}: preview button enabled`);
    assert.equal(previewButton.click(), true, `${label}: explicit preview clicked`);
    const preview = query('#byok-round-preview-text');
    assert.ok(preview, `${label}: preview node rendered`);
    const expectedVisible = normalizeHtmlNewlines(raw);
    const expectedCompensation = expectedVisible.startsWith('\n') ? '\n' : '';
    assert.equal(lastRawPreviewInner, expectedCompensation + escHtml(raw), `${label}: raw preview HTML inner`);
    assert.equal(lastRawPreviewInner.includes(escHtml(raw)), true, `${label}: raw CR/LF bytes retained in HTML after compensation`);
    assert.equal(preview.textContent, expectedVisible, `${label}: simulated visible preview equals normalized raw snapshot`);
    assert.equal(preview.textContent.startsWith('\n'), expectedVisible.startsWith('\n'), `${label}: leading newline visibility`);
    assert.deepEqual(calls.map((c) => c.cmd), ['byok_get', 'byok_check_target'], `${label}: preview click sends/prepares nothing`);
    const reviewButton = query('#byok-review');
    assert.ok(reviewButton, `${label}: review button exists`);
    assert.equal(reviewButton.click(), true, `${label}: explicit review clicked`);
    await settle();
    assert.deepEqual(calls.map((c) => c.cmd), [
      'byok_get', 'byok_check_target',
      'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn',
    ], `${label}: exactly one explicit review transaction`);
    const prepares = callsOf('byok_prepare_turn');
    assert.equal(prepares.length, 1, `${label}: one prepare call`);
    assert.deepEqual(Object.keys(prepares[0].req || {}).sort(), ['expectedVersion', 'keyRef', 'text'], `${label}: prepare request fields`);
    assert.equal(prepares[0].req.keyRef, profile.keyRef, `${label}: prepare keyRef`);
    assert.equal(prepares[0].req.text, raw, `${label}: prepare text equals raw snapshot`);
    assert.equal(Buffer.compare(Buffer.from(prepares[0].req.text, 'utf8'), Buffer.from(raw, 'utf8')), 0, `${label}: prepare UTF-8 bytes unchanged`);
    assert.equal(callsOf('byok_review_turn').length, 1, `${label}: one review`);
    assert.equal(calls.some((c) => c.cmd === 'chat_send'), false, `${label}: no local chat_send`);
    assert.equal(S.chat.messages[0].content, raw, `${label}: raw summary source unchanged after prepare/review`);
  }
});
