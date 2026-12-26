// Independent offline synthetic-DOM regression for the fixed 163-byte BYOK
// selected-round preview vector. Real frontend modules run over an in-memory
// fake DOM and fake invoke; no filesystem writes, network, env, child
// processes, timers, real IPC, or real WebView/Tauri measurement is claimed.
// HTML display expectations simulate HTML newline normalization (CRLF and
// lone CR -> LF), but the simulated parsed preview is checked against the
// independent fixed display digest/length (10cc275f..., 162B, no CR) rather
// than a locally normalized expectation. Raw internal/prepare bytes remain
// fixed raw vector bytes and are locked separately. Cancellation coverage is
// limited to the simulated bridge receiving no automatic second prepare/meta
// call.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const chatUrl = new URL('../ui/js/screens/chat.js', import.meta.url).href;
const i18nUrl = new URL('../ui/js/i18n.js', import.meta.url).href;
const apiUrl = new URL('../ui/js/api.js', import.meta.url).href;
const en = JSON.parse(readFileSync(new URL('../ui/i18n/en.json', import.meta.url), 'utf8'));
const zh = JSON.parse(readFileSync(new URL('../ui/i18n/zh-CN.json', import.meta.url), 'utf8'));

const profile = {
  keyRef: 'ref-fixed-vector',
  baseUrl: 'https://127.0.0.1:9443/team/%E7%94%B2/v1',
  model: '模型/甲-"A"',
};
const A1 = '第一轮问题';
const CR = String.fromCharCode(13);
const LF = String.fromCharCode(10);
const CRLF = CR + LF;
const BACKSLASH = String.fromCharCode(92);
const A2 = '第一轮回答' + CRLF + '第二行' + CR + '第三行' + LF + '字面' + BACKSLASH + 'r不是回车';
const DRAFT2 = '第二轮正文';
const A3 = 'Previous round (selected Q&A)' + LF + 'User:' + LF + A1 + LF + 'Assistant:' + LF + A2 + LF + 'Current message (round 2):' + LF + DRAFT2;
const SHA = {
  A1: 'e256b609252bc86662ca7bcc9a4144318a226e5d4eccfef9045b30373180f7e5',
  A2: '74f06d63f64a93ae99359344cb313750feb609457e201ecb30f606c09f379ade',
  A3: '2de672ca4aca1766704d0577df79a8cf4a8a4d9d618864ff2fefb9fa6ee1c8cf',
  A4: '10cc275f3ad041fc5cb78663b0a2e5dffce298072a42951605be8401f1b50666',
};
const sha256 = (text) => createHash('sha256').update(Buffer.from(text, 'utf8')).digest('hex');
function independentA4Oracle(text) {
  return typeof text === 'string'
    && Buffer.byteLength(text, 'utf8') === 162
    && !text.includes(CR)
    && sha256(text) === SHA.A4;
}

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
let statusTexts = [];

const root = new MiniEl('div');
root.hidden = false;
Object.defineProperty(root, 'innerHTML', {
  get() { return htmlSource; },
  set(value) {
    htmlSource = String(value);
    generation += 1;
    statusTexts = [];
    for (const piece of htmlSource.split('<p').slice(1)) {
      const openEnd = piece.indexOf('>');
      if (openEnd < 0) continue;
      const openTag = '<p' + piece.slice(0, openEnd + 1);
      if (!openTag.includes('role="status"') && !openTag.includes("role='status'")) continue;
      const close = piece.indexOf('</p>');
      if (close >= 0) statusTexts.push(decodeEntities(piece.slice(openEnd + 1, close)));
    }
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
    for (const id of ['byok-turn-truncated', 'byok-round-truncated']) {
      const noteSource = tagOf('p', id);
      if (!noteSource) continue;
      const note = makeEl('p', id, noteSource);
      const noteStart = htmlSource.indexOf('>', htmlSource.indexOf(noteSource)) + 1;
      const noteClose = htmlSource.indexOf('</p>', noteStart);
      if (noteClose >= 0) note.textContent = decodeEntities(htmlSource.slice(noteStart, noteClose));
    }
    const crHintMatch = /<p\b[^>]*\bid=["']byok-round-cr-hint["'][^>]*>([\s\S]*?)<\/p>/i.exec(htmlSource);
    if (crHintMatch) {
      const hint = makeEl('p', 'byok-round-cr-hint', crHintMatch[0]);
      hint.textContent = decodeEntities(crHintMatch[1]);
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

const calls = [];
const prepared = [];
let reviewQueue = [];
let ticketSeq = 0;
let versionSeq = 0;
let lastVersion = null;
const usedVersions = new Set();
const bridge = {
  async invoke(cmd, payload) {
    const wirePayload = payload == null ? {} : JSON.parse(JSON.stringify(payload));
    const req = wirePayload && Object.prototype.hasOwnProperty.call(wirePayload, 'req') ? wirePayload.req : null;
    calls.push({ cmd, req: req == null ? null : JSON.parse(JSON.stringify(req)) });
    if (cmd === 'byok_get_turn_version') assert.deepEqual(payload, {}, 'byok_get_turn_version must carry no request fields');
    switch (cmd) {
      case 'byok_review_capabilities':
        return { reviewTurnMeta: true };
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
        const id = 'sim-ticket-' + (++ticketSeq);
        prepared.push({ id, referenced: req?.keyRef, text: req?.text, expectedVersion: req?.expectedVersion });
        return id;
      }
      case 'byok_review_turn_meta': {
        const item = reviewQueue.shift();
        if (item && typeof item === 'object' && item.__throw) throw item.__throw;
        return item === undefined ? undefined : JSON.parse(JSON.stringify(item));
      }
      case 'byok_cancel_turn':
        return true;
      default:
        throw new Error('unexpected bridge call ' + cmd);
    }
  },
};

globalThis.window = {
  __TAURI__: { core: { invoke: bridge.invoke.bind(bridge) }, event: { listen: async () => () => {} } },
  matchMedia() { return { matches: false, addEventListener() {}, removeEventListener() {} }; },
  addEventListener() {},
  removeEventListener() {},
  innerHeight: 800,
};
globalThis.document = miniDocument;
globalThis.MutationObserver = undefined;
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.requestAnimationFrame = () => 0;

const chat = await import(chatUrl);
const i18n = await import(i18nUrl);
const api = await import(apiUrl);

function query(selector) { return miniDocument.querySelector(selector); }
function typeDraft(value) {
  const box = query('#byok-text');
  assert.ok(box, 'BYOK textarea should exist');
  box.value = value;
  box.dispatchEvent(makeEvent('input', { inputType: 'insertText', isComposing: false, target: box }));
}
function clickReview() {
  const el = query('#byok-review');
  assert.ok(el, 'missing review button');
  assert.equal(el.disabled, false, 'must not click disabled review');
  assert.equal(el.click(), true, 'review click should dispatch');
}
function togglePrevious(checked) {
  const cb = query('#byok-use-previous');
  assert.ok(cb, 'previous-round checkbox should exist');
  cb.checked = checked;
  cb.dispatchEvent(makeEvent('change', { target: cb }));
}
function noteText(id) {
  const el = query('#' + id);
  return el ? el.textContent : null;
}
async function settle(n = 48) { for (let i = 0; i < n; i++) await Promise.resolve(); }

test('fixed 163-byte selected-round preview and prepare bytes differ from simulated HTML display and cancel never auto-resends', async () => {
  chat.clearChat();
  i18n.setCatalogs({ 'zh-CN': zh, en });
  i18n.setLanguage('en');
  calls.length = 0;
  prepared.length = 0;
  reviewQueue = [];
  ticketSeq = 0;
  versionSeq = 0;
  lastVersion = null;
  usedVersions.clear();
  chat.onInput({ target: { id: 'chat-in', value: 'LOCAL_DRAFT' } });
  await api.probeReviewCapabilities();
  calls.length = 0;
  prepared.length = 0;
  reviewQueue = [];
  ticketSeq = 0;
  versionSeq = 0;
  lastVersion = null;
  usedVersions.clear();
  await chat.actions['chat-byok']();
  await settle();
  assert.deepEqual(calls.map((c) => c.cmd), ['byok_get', 'byok_check_target']);

  const notices = [
    en['chat.turn_truncated'], zh['chat.turn_truncated'],
    en['chat.round_truncated'], zh['chat.round_truncated'],
  ];
  assert.equal(Buffer.byteLength(A1, 'utf8'), 15);
  assert.equal(Buffer.byteLength(A2, 'utf8'), 57);
  assert.equal(Buffer.byteLength(A3, 'utf8'), 163);
  assert.equal(sha256(A1), SHA.A1);
  assert.equal(sha256(A2), SHA.A2);
  assert.equal(sha256(A3), SHA.A3);
  assert.equal(composePreview(A1, A2, DRAFT2, 2), A3);
  for (const notice of notices) {
    assert.equal(A1.includes(notice), false);
    assert.equal(A2.includes(notice), false);
    assert.equal(A3.includes(notice), false);
  }

  reviewQueue.push({ answer: A2, finishReason: 'length' });
  typeDraft(A1);
  clickReview();
  await settle();
  assert.deepEqual(calls.map((c) => c.cmd), [
    'byok_get', 'byok_check_target', 'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
  ]);
  assert.deepEqual(calls[3].req, { keyRef: profile.keyRef, text: A1, expectedVersion: 'opaque-version-1' });
  assert.deepEqual(calls[4].req, { id: 'sim-ticket-1' });
  assert.deepEqual(prepared, [{ id: 'sim-ticket-1', referenced: profile.keyRef, text: A1, expectedVersion: 'opaque-version-1' }]);
  assert.equal(calls.some((c) => c.cmd === 'byok_review_turn'), false);
  const rawAnswer = decodeEntities(escHtml(A2));
  assert.equal(rawAnswer, A2, 'original answer bytes preserved internally');
  assert.equal(sha256(rawAnswer), SHA.A2);
  assert.equal(root.innerHTML.includes('<div class="msg assistant"><p>' + escHtml(A2) + '</p></div>'), true);
  assert.equal(normalizeHtmlNewlines(escHtml(A2)), normalizeHtmlNewlines(A2), 'simulated parsed answer display is LF-only');
  assert.equal(normalizeHtmlNewlines(A2).includes(CR), false);
  assert.equal(root.innerHTML.includes('id="byok-turn-truncated"'), true);
  assert.equal(root.innerHTML.includes('id="byok-round-truncated"'), false);
  assert.equal(noteText('byok-turn-truncated'), en['chat.turn_truncated']);
  assert.equal(noteText('byok-round-truncated'), null);

  typeDraft(DRAFT2);
  togglePrevious(true);
  assert.equal(calls.length, 5, 'selection makes no bridge call');
  const pre = query('#byok-round-preview-text');
  assert.ok(pre, 'preview should render');
  assert.equal(lastRawPreviewInner, escHtml(A3));
  assert.equal(decodeEntities(lastRawPreviewInner), A3, 'raw internal preview text equals fixed A3 vector');
  assert.equal(sha256(decodeEntities(lastRawPreviewInner)), SHA.A3);
  assert.equal(Buffer.byteLength(decodeEntities(lastRawPreviewInner), 'utf8'), 163);
  const productPreviewInner = lastRawPreviewInner;
  assert.equal(typeof productPreviewInner, 'string', 'actual product preview inner HTML is captured at the preview render point');
  assert.equal(visibleFromHtmlFragment(productPreviewInner), pre.textContent, 'captured product inner HTML is the layer parsed into pre.textContent');
  assert.equal(independentA4Oracle(pre.textContent), true, 'simulated parse of actual product preview HTML matches independent fixed A4 length/hash/no CR');
  assert.equal(sha256(pre.textContent), SHA.A4);
  assert.equal(Buffer.byteLength(pre.textContent, 'utf8'), 162);
  assert.equal(pre.textContent.includes(CR), false, 'simulated HTML visible preview contains no CR');
  assert.equal(lastRawPreviewHtml.includes(CRLF), true);
  assert.equal(lastRawPreviewHtml.split(CRLF).join('').includes(CR), true);
  const enCrHint = query('#byok-round-cr-hint');
  assert.ok(enCrHint, 'actual-CR preview shows the CR/CRLF display hint');
  assert.equal(enCrHint.textContent, en['chat.round_cr_display_hint'], 'English CR hint uses the bilingual catalog text');
  assert.equal(pre.textContent.includes(en['chat.round_cr_display_hint']), false, 'CR hint stays outside the preview body');
  assert.equal(lastRawPreviewInner.includes(en['chat.round_cr_display_hint']), false, 'CR hint never enters the raw preview body');
  assert.equal(lastRawPreviewHtml.includes('id="byok-round-truncated"'), false);
  assert.equal(noteText('byok-round-truncated'), en['chat.round_truncated']);
  assert.equal(noteText('byok-turn-truncated'), en['chat.turn_truncated']);
  for (const notice of notices) {
    assert.equal(lastRawPreviewInner.includes(notice), false);
    assert.equal(pre.textContent.includes(notice), false);
  }

  // Cancellation coverage is limited to this simulated bridge: after the
  // injected byok_cancelled result, it records no automatic second prepare or
  // meta call. Native dialog/host cancellation and network zero-send are not
  // observed or claimed here.
  const beforeCancel = calls.length;
  reviewQueue.push({ __throw: 'byok_cancelled' });
  clickReview();
  await settle();
  assert.deepEqual(calls.slice(beforeCancel).map((c) => c.cmd), ['byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta']);
  assert.equal(calls[beforeCancel].req, null, 'version read carries no request fields');
  assert.deepEqual(calls[beforeCancel + 1].req, { keyRef: profile.keyRef, text: A3, expectedVersion: 'opaque-version-2' });
  assert.deepEqual(calls[beforeCancel + 2].req, { id: 'sim-ticket-2' });
  assert.equal(calls[beforeCancel + 1].req.text, A3);
  assert.equal(sha256(calls[beforeCancel + 1].req.text), SHA.A3);
  assert.equal(Buffer.byteLength(calls[beforeCancel + 1].req.text, 'utf8'), 163);
  assert.equal(prepared.length, 2);
  assert.deepEqual(prepared[1], { id: 'sim-ticket-2', referenced: profile.keyRef, text: A3, expectedVersion: 'opaque-version-2' });
  for (const notice of notices) assert.equal(calls[beforeCancel + 1].req.text.includes(notice), false);
  assert.equal(chat.draftText(), 'LOCAL_DRAFT');
  assert.equal(query('#byok-text').value, DRAFT2);
  assert.equal(query('#byok-text').readOnly !== true, true);
  assert.equal(query('#byok-use-previous').checked, true);
  assert.equal(query('#byok-use-previous').disabled, false);
  assert.equal(decodeEntities(lastRawPreviewInner), A3);
  assert.equal(independentA4Oracle(query('#byok-round-preview-text').textContent), true, 'simulated DOM after cancel still matches independent fixed A4 oracle');
  assert.equal(noteText('byok-round-truncated'), en['chat.round_truncated']);
  assert.equal(noteText('byok-turn-truncated'), null);
  assert.equal(statusTexts.includes(en['chat.turn_cancelled']), true);
  assert.equal(statusTexts.includes(en['chat.turn_discarded']), false);
  assert.equal(statusTexts.includes(en['chat.turn_failed']), false);
  assert.equal(statusTexts.includes(en['chat.turn_wait']), false);
  assert.equal(calls.length, beforeCancel + 3, 'simulated bridge saw one version, one prepare and one meta call before injected cancel');
  await settle();
  assert.equal(calls.length, beforeCancel + 3, 'simulated bridge sees no automatic prepare or meta call after cancel error');
  assert.equal(calls.filter((c) => c.cmd === 'byok_prepare_turn').length, 2);
  assert.equal(calls.filter((c) => c.cmd === 'byok_review_turn_meta').length, 2);
  assert.equal(calls.filter((c) => c.cmd === 'byok_cancel_turn').length, 0);
  assert.equal(calls.some((c) => c.cmd === 'byok_review_turn'), false);

  reviewQueue.push({ answer: '第二轮最终回答' });
  const beforeResend = calls.length;
  clickReview();
  await settle();
  assert.equal(calls.length, beforeResend + 3);
  assert.deepEqual(calls.map((c) => c.cmd), [
    'byok_get', 'byok_check_target', 'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
    'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
    'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
  ]);
  assert.equal(calls[beforeResend].req, null, 'version read carries no request fields');
  assert.deepEqual(calls[beforeResend + 1].req, { keyRef: profile.keyRef, text: A3, expectedVersion: 'opaque-version-3' });
  assert.deepEqual(calls[beforeResend + 2].req, { id: 'sim-ticket-3' });
  assert.equal(prepared.length, 3);
  assert.deepEqual(prepared[2], { id: 'sim-ticket-3', referenced: profile.keyRef, text: A3, expectedVersion: 'opaque-version-3' });
  assert.notEqual(prepared[2].id, prepared[1].id);
  assert.equal(sha256(prepared[2].text), SHA.A3);
  assert.equal(root.innerHTML.includes('<div class="msg assistant"><p>第二轮最终回答</p></div>'), true);
  assert.equal(query('#byok-text').value, '');
  assert.equal(query('#byok-use-previous').checked, false);
  assert.equal(query('#byok-use-previous').disabled, false);
  assert.equal(query('#byok-round-preview-text'), null);
  assert.equal(noteText('byok-turn-truncated'), null);
  assert.equal(noteText('byok-round-truncated'), null);
  assert.equal(statusTexts.includes(en['chat.turn_reply']), true);
  assert.equal(statusTexts.includes(en['chat.turn_cancelled']), false);
  assert.equal(statusTexts.includes(en['chat.turn_truncated']), false);
  assert.equal(chat.draftText(), 'LOCAL_DRAFT');
  assert.equal(calls.filter((c) => c.cmd === 'byok_prepare_turn').length, 3);
  assert.equal(calls.filter((c) => c.cmd === 'byok_review_turn_meta').length, 3);
  assert.equal(calls.filter((c) => c.cmd === 'byok_review_capabilities').length, 0);
  assert.equal(calls.filter((c) => c.cmd === 'byok_review_turn').length, 0);
  assert.equal(calls.filter((c) => c.cmd === 'byok_cancel_turn').length, 0);
  const finalStable = calls.length;
  await settle();
  assert.equal(calls.length, finalStable);

  // Minimal negative counterexample: a one-character deviation in the actual
  // product-rendered inner HTML (lastRawPreviewInner layer, the exact input
  // consumed by the fake DOM pre.textContent parser visibleFromHtmlFragment)
  // must be rejected by the independent fixed-A4 digest/length/no-CR oracle.
  const tamperedPreviewInner = productPreviewInner.replace(
    'Current message (round 2):',
    'Current message (round 9):',
  );
  assert.notEqual(tamperedPreviewInner, productPreviewInner);
  const tamperedParsedText = visibleFromHtmlFragment(tamperedPreviewInner);
  assert.equal(Buffer.byteLength(tamperedParsedText, 'utf8'), 162);
  assert.equal(tamperedParsedText.includes(CR), false);
  assert.equal(sha256(tamperedParsedText) === SHA.A4, false, 'independent fixed A4 digest rejects actual HTML content deviation');
  assert.equal(independentA4Oracle(tamperedParsedText), false);
  assert.equal(independentA4Oracle(A3), false, 'raw unnormalized A3 with CR is not accepted as simulated DOM A4');
});

test('CR display hint is shown only for a valid preview containing actual CR and clears when invalidated in both languages', async () => {
  const LF_ONLY_ANSWER = 'LF-only answer' + LF + 'second line';
  const LITERAL_R_ANSWER = 'Literal backslash r: ' + BACKSLASH + 'r is not CR';
  const CR_ANSWER = 'CR answer' + CRLF + 'second' + CR + 'third';
  const DRAFT = 'hint draft';
  for (const lang of ['en', 'zh-CN']) {
    const catalog = lang === 'en' ? en : zh;
    chat.clearChat();
    i18n.setCatalogs({ 'zh-CN': zh, en });
    i18n.setLanguage(lang);
    calls.length = 0;
    prepared.length = 0;
    reviewQueue = [];
    ticketSeq = 0;
    versionSeq = 0;
    lastVersion = null;
    usedVersions.clear();
    chat.onInput({ target: { id: 'chat-in', value: 'LOCAL_DRAFT' } });
    await api.probeReviewCapabilities();
    calls.length = 0;
    prepared.length = 0;
    reviewQueue = [];
    ticketSeq = 0;
    versionSeq = 0;
    lastVersion = null;
    usedVersions.clear();
    await chat.actions['chat-byok']();
    await settle();

    // Round 1 answer with LF only: the selected preview must show no CR hint.
    reviewQueue.push({ answer: LF_ONLY_ANSWER });
    typeDraft('round 1 question');
    clickReview();
    await settle();
    assert.equal(query('#byok-round-cr-hint'), null, `${lang}: LF-only completed answer leaves no hint`);
    typeDraft(DRAFT);
    togglePrevious(true);
    const lfPreview = query('#byok-round-preview-text');
    assert.ok(lfPreview, `${lang}: LF-only previous preview renders`);
    assert.equal(lfPreview.textContent.includes(CR), false, `${lang}: LF-only preview has no CR`);
    assert.equal(lfPreview.textContent.includes(LF_ONLY_ANSWER), true, `${lang}: LF-only preview keeps previous answer`);
    assert.equal(query('#byok-round-cr-hint'), null, `${lang}: LF-only valid preview shows no CR hint`);

    // Round 2 answer with literal backslash + r (not an actual CR): still no hint.
    reviewQueue.push({ answer: LITERAL_R_ANSWER });
    clickReview();
    await settle();
    assert.equal(query('#byok-round-cr-hint'), null, `${lang}: literal backslash-r completion leaves no hint`);
    typeDraft(DRAFT);
    togglePrevious(true);
    const literalPreview = query('#byok-round-preview-text');
    assert.ok(literalPreview, `${lang}: literal backslash-r previous preview renders`);
    assert.equal(literalPreview.textContent.includes(LITERAL_R_ANSWER), true, `${lang}: literal backslash-r preserved in preview`);
    assert.equal(literalPreview.textContent.includes(BACKSLASH + 'r'), true, `${lang}: literal backslash-r remains literal text`);
    assert.equal(literalPreview.textContent.includes(CR), false, `${lang}: literal backslash-r is not CR`);
    assert.equal(query('#byok-round-cr-hint'), null, `${lang}: literal backslash-r preview shows no CR hint`);

    // Round 3 answer with actual CRLF and lone CR: the valid preview shows the hint outside the body.
    reviewQueue.push({ answer: CR_ANSWER });
    clickReview();
    await settle();
    assert.equal(query('#byok-round-cr-hint'), null, `${lang}: completed CR round leaves no stale hint before next preview`);
    typeDraft(DRAFT);
    togglePrevious(true);
    const crPreview = query('#byok-round-preview-text');
    const crHint = query('#byok-round-cr-hint');
    assert.ok(crPreview, `${lang}: CR previous preview renders`);
    assert.ok(crHint, `${lang}: actual-CR valid preview shows the hint`);
    assert.equal(crHint.textContent, catalog['chat.round_cr_display_hint'], `${lang}: CR hint is localized`);
    assert.equal(crPreview.textContent.includes(catalog['chat.round_cr_display_hint']), false, `${lang}: hint stays outside preview body`);
    assert.equal(lastRawPreviewInner.includes(catalog['chat.round_cr_display_hint']), false, `${lang}: hint never enters raw preview body`);
    assert.equal(lastRawPreviewInner.includes(CR), true, `${lang}: raw preview body still carries the actual CR`);
    assert.equal(crPreview.textContent.includes(CR), false, `${lang}: parsed preview text is LF normalized`);

    // Editing commits a draft change and removes both the old preview and its hint.
    typeDraft('edited after CR preview');
    assert.equal(query('#byok-round-preview-text'), null, `${lang}: edit removes old preview`);
    assert.equal(query('#byok-round-cr-hint'), null, `${lang}: edit invalidation removes old CR hint`);

    // Explicit fresh preview with the still-selected CR historical answer restores both.
    const previewButton = query('#byok-round-preview');
    assert.ok(previewButton && !previewButton.disabled, `${lang}: explicit preview is available after edit`);
    assert.equal(previewButton.click(), true, `${lang}: explicit preview clicks`);
    const refreshedPreview = query('#byok-round-preview-text');
    const refreshedHint = query('#byok-round-cr-hint');
    assert.ok(refreshedPreview, `${lang}: fresh preview renders`);
    assert.ok(refreshedHint, `${lang}: fresh CR preview restores hint`);
    assert.equal(refreshedHint.textContent, catalog['chat.round_cr_display_hint'], `${lang}: refreshed hint localized`);

    // Unticking previous round invalidates the preview and must not leave the hint behind.
    togglePrevious(false);
    assert.equal(query('#byok-round-preview-text'), null, `${lang}: unticking removes preview`);
    assert.equal(query('#byok-round-cr-hint'), null, `${lang}: unticking removes CR hint`);
  }
});
