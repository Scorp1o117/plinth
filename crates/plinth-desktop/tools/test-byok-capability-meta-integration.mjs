// Synthetic capability/meta integration regression over the real api.js and chat.js
// singletons in one module instance, with fake DOM and synthetic invoke only.
// No filesystem writes, network, environment reads, real IPC, native window, or timers.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const chatUrl = new URL('../ui/js/screens/chat.js', import.meta.url).href;
const i18nUrl = new URL('../ui/js/i18n.js', import.meta.url).href;
const apiUrl = new URL('../ui/js/api.js', import.meta.url).href;
const en = JSON.parse(readFileSync(new URL('../ui/i18n/en.json', import.meta.url), 'utf8'));
const zh = JSON.parse(readFileSync(new URL('../ui/i18n/zh-CN.json', import.meta.url), 'utf8'));
const profile = { keyRef: 'ref-trunc-display', baseUrl: 'https://example.invalid/v1', model: 'Trunc-Model' };

function makeEvent(type, extra = {}) {
  return {
    type,
    bubbles: true,
    cancelable: true,
    defaultPrevented: false,
    target: null,
    preventDefault() { this.defaultPrevented = true; },
    stopPropagation() {},
    ...extra,
  };
}

function decodeEntities(text) {
  return text.replace(/&(#x[0-9a-f]+|#\d+|amp|lt|gt|quot|apos);/gi, (whole, ent) => {
    if (ent === 'amp') return '&';
    if (ent === 'lt') return '<';
    if (ent === 'gt') return '>';
    if (ent === 'quot') return '"';
    if (ent === 'apos') return "'";
    if (ent[0] === '#') return String.fromCodePoint(Number(ent[1].toLowerCase() === 'x' ? `0x${ent.slice(2)}` : ent.slice(1)));
    return whole;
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
  focus() { miniDocument.activeElement = this; }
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
const hasBooleanAttr = (tagSource, name) => new RegExp(`\\s${name}(?=[\\s>=/])`).test(tagSource);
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
    for (const [tag, id] of [
      ['button', 'byok-round-preview'],
      ['button', 'byok-review'],
      ['textarea', 'byok-text'],
      ['input', 'byok-use-previous'],
    ]) {
      const source = tagOf(tag, id);
      if (source) makeEl(tag, id, source);
    }
    for (const [tag, id] of [['p', 'byok-round-guidance'], ['p', 'byok-turn-truncated'], ['p', 'byok-round-truncated']]) {
      const source = tagOf(tag, id);
      if (!source) continue;
      const el = makeEl(tag, id, source);
      const close = htmlSource.indexOf('</p>', htmlSource.indexOf(source));
      if (close >= 0) el.textContent = decodeEntities(htmlSource.slice(htmlSource.indexOf('>', htmlSource.indexOf(source)) + 1, close));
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


const calls = [];
const prepared = [];
let reviewQueue = [];
const cancelQueue = [];
let ticketSeq = 0;
let versionSeq = 0;
let lastVersion = null;
const usedVersions = new Set();
const bridge = {
  async invoke(cmd, payload) {
    // Exercise the JSON wire boundary of invoke: arguments are serialized and
    // parsed as on the real IPC path before command handling.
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
        const next = reviewQueue.shift();
        const item = typeof next === 'function' ? await next() : next;
        if (item && typeof item === 'object' && item.__throw) throw item.__throw;
        return item === undefined ? undefined : JSON.parse(JSON.stringify(item));
      }
      case 'byok_cancel_turn':
        return cancelQueue.length ? cancelQueue.shift()() : true;
      case 'settings_get':
        return {};
      default:
        throw new Error('unexpected bridge call ' + cmd);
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

const chat = await import(chatUrl);
const i18n = await import(i18nUrl);
const api = await import(apiUrl);

function query(selector) { return miniDocument.querySelector(selector); }
async function settle(n = 32) { for (let i = 0; i < n; i++) await Promise.resolve(); }
function noteText(id) {
  const el = query('#' + id);
  return el ? el.textContent : null;
}
function typeDraft(value) {
  const box = query('#byok-text');
  assert.ok(box, 'BYOK textarea should exist');
  box.value = value;
  box.dispatchEvent(makeEvent('input', { inputType: 'insertText', isComposing: false, target: box }));
}
function click(selector) {
  const el = query(selector);
  assert.ok(el, 'missing click target ' + selector);
  assert.equal(el.disabled, false, 'must not click disabled ' + selector);
  assert.equal(el.click(), true, 'click should dispatch ' + selector);
}
function answerDiv(answer) { return '<div class="msg assistant"><p>' + answer + '</p></div>'; }
function visiblePreviewText() {
  const pre = query('#byok-round-preview-text');
  if (!pre) return null;
  const raw = pre.textContent;
  return raw.startsWith('\n') ? raw.slice(1) : raw;
}
function togglePrevious(checked) {
  const cb = query('#byok-use-previous');
  assert.ok(cb, 'previous-round checkbox should exist');
  cb.checked = checked;
  cb.dispatchEvent(makeEvent('change', { target: cb }));
}

test('startup capability true drives real api and chat through one meta review path with exact calls and no legacy fallback', async () => {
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
  await chat.actions['chat-byok']();
  await settle();
  assert.deepEqual(calls.map((c) => c.cmd), ['byok_review_capabilities', 'byok_get', 'byok_check_target']);
  assert.equal(calls[0].req, null, 'capability command takes no request parameters');
  assert.equal(calls.filter((c) => c.cmd === 'byok_review_capabilities').length, 1);

  reviewQueue.push({ answer: 'META PARTIAL', finishReason: 'length' });
  typeDraft('Round 1 draft');
  click('#byok-review');
  await settle();
  assert.deepEqual(calls.map((c) => c.cmd), [
    'byok_review_capabilities', 'byok_get', 'byok_check_target',
    'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
  ]);
  assert.deepEqual(calls[4].req, { keyRef: profile.keyRef, text: 'Round 1 draft', expectedVersion: 'opaque-version-1' });
  assert.deepEqual(calls[5].req, { id: 'sim-ticket-1' });
  assert.equal(prepared.length, 1);
  assert.equal(prepared[0].text, 'Round 1 draft');
  assert.equal(prepared[0].referenced, profile.keyRef);
  assert.ok(root.innerHTML.includes(answerDiv('META PARTIAL')));
  assert.equal(noteText('byok-turn-truncated'), en['chat.turn_truncated']);
  assert.equal(statusTexts.includes(en['chat.turn_reply']), true);
  assert.equal(statusTexts.includes(en['chat.turn_truncated']), true);
  assert.equal(prepared[0].text.includes(en['chat.turn_truncated']), false);
  assert.equal(calls.some((c) => c.cmd === 'byok_review_turn'), false);

  reviewQueue.push({ answer: 'META NORMAL' });
  typeDraft('Round 2 draft');
  click('#byok-review');
  await settle();
  assert.deepEqual(calls.map((c) => c.cmd), [
    'byok_review_capabilities', 'byok_get', 'byok_check_target',
    'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
    'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
  ]);
  assert.deepEqual(calls[7].req, { keyRef: profile.keyRef, text: 'Round 2 draft', expectedVersion: 'opaque-version-2' });
  assert.deepEqual(calls[8].req, { id: 'sim-ticket-2' });
  assert.equal(prepared[1].text, 'Round 2 draft');
  assert.ok(root.innerHTML.includes(answerDiv('META NORMAL')));
  assert.equal(noteText('byok-turn-truncated'), null, 'omitted finishReason clears current note');
  assert.equal(noteText('byok-round-truncated'), null);
  assert.equal(statusTexts.includes(en['chat.turn_truncated']), false);
  assert.equal(query('#byok-use-previous').checked, false);

  reviewQueue.push({ __throw: 'byok_after_handoff' });
  typeDraft('Round 3 draft');
  click('#byok-review');
  await settle();
  await settle();
  assert.deepEqual(calls.map((c) => c.cmd), [
    'byok_review_capabilities', 'byok_get', 'byok_check_target',
    'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
    'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
    'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
  ]);
  assert.deepEqual(calls[10].req, { keyRef: profile.keyRef, text: 'Round 3 draft', expectedVersion: 'opaque-version-3' });
  assert.deepEqual(calls[11].req, { id: 'sim-ticket-3' });
  assert.equal(calls.filter((c) => c.cmd === 'byok_review_turn').length, 0, 'never falls back to legacy command');
  assert.equal(calls.filter((c) => c.cmd === 'byok_review_turn_meta').length, 3, 'one meta review per explicit attempt');
  assert.equal(calls.filter((c) => c.cmd === 'byok_review_capabilities').length, 1, 'probe runs once');
  assert.equal(calls.filter((c) => c.cmd === 'byok_prepare_turn').length, 3, 'no automatic resend');
  assert.equal(statusTexts.includes(en['chat.turn_discarded']), true, 'cost/uncertainty warning kept');
  assert.equal(query('#byok-text').value, 'Round 3 draft');
  assert.equal(query('#byok-text').readOnly !== true, true);
  assert.equal(noteText('byok-turn-truncated'), null);
  assert.equal(noteText('byok-round-truncated'), null);
  const stable = calls.length;
  await settle();
  assert.equal(calls.length, stable, 'no retry or second review after failure');
});

test('meta invoke JSON wire preserves mixed non-ASCII whitespace-truncated answer and excludes notices from next request', async () => {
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

  const partial = '  第一轮回答\r\n第二行\r第三行\n字面\\r不是回车 😼  ';
  const notices = [
    en['chat.turn_truncated'], zh['chat.turn_truncated'],
    en['chat.round_truncated'], zh['chat.round_truncated'],
  ];
  assert.equal(partial.includes('\r\n'), true);
  assert.equal(partial.includes('\r'), true);
  assert.equal(partial.includes('\n'), true);
  assert.equal(partial.includes('\\r'), true);
  assert.equal(partial.trim().length > 0, true);
  assert.equal(partial.startsWith('  ') && partial.endsWith('  '), true);
  for (const notice of notices) assert.equal(partial.includes(notice), false);

  reviewQueue.push({ answer: partial, finishReason: 'length' });
  typeDraft('第一轮问题');
  click('#byok-review');
  await settle();
  assert.deepEqual(calls.map((c) => c.cmd), [
    'byok_get', 'byok_check_target',
    'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
  ]);
  assert.deepEqual(calls[3].req, { keyRef: profile.keyRef, text: '第一轮问题', expectedVersion: 'opaque-version-1' });
  assert.deepEqual(calls[4].req, { id: 'sim-ticket-1' });
  assert.equal(calls.some((c) => c.cmd === 'byok_review_turn'), false);
  assert.equal(prepared[0].text, '第一轮问题');
  assert.equal(prepared[0].referenced, profile.keyRef);
  assert.equal(root.innerHTML.includes(answerDiv(partial)), true);
  assert.equal(noteText('byok-turn-truncated'), en['chat.turn_truncated']);
  assert.equal(noteText('byok-round-truncated'), null);
  assert.equal(statusTexts.includes(en['chat.turn_reply']), true);
  assert.equal(statusTexts.includes(en['chat.turn_truncated']), true);

  const nextDraft = '  第二轮正文\n第二行\t';
  typeDraft(nextDraft);
  togglePrevious(true);
  const expectedPreview =
    'Previous round (selected Q&A)\n' +
    'User:\n第一轮问题\n' +
    'Assistant:\n' + partial + '\n' +
    'Current message (round 2):\n' + nextDraft;
  assert.equal(visiblePreviewText(), expectedPreview);
  assert.equal(noteText('byok-round-truncated'), en['chat.round_truncated']);
  assert.equal(noteText('byok-turn-truncated'), en['chat.turn_truncated']);
  assert.equal(calls.length, 5, 'selection makes no bridge call');
  for (const notice of notices) assert.equal(expectedPreview.includes(notice), false);

  reviewQueue.push({ answer: '第二轮最终回答' });
  click('#byok-review');
  await settle();
  assert.deepEqual(calls.map((c) => c.cmd), [
    'byok_get', 'byok_check_target',
    'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
    'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
  ]);
  assert.deepEqual(calls[6].req, { keyRef: profile.keyRef, text: expectedPreview, expectedVersion: 'opaque-version-2' });
  assert.deepEqual(calls[7].req, { id: 'sim-ticket-2' });
  assert.equal(prepared.length, 2);
  assert.equal(prepared[1].text, expectedPreview);
  const expectedBytes = Buffer.from(expectedPreview, 'utf8');
  const preparedBytes = Buffer.from(prepared[1].text, 'utf8');
  assert.equal(Buffer.compare(preparedBytes, expectedBytes), 0, 'next prepare UTF-8 bytes preserve mixed endings and non-ASCII');
  assert.equal(preparedBytes.includes(0x0d), true);
  assert.equal(preparedBytes.includes(0x0a), true);
  assert.equal(prepared[1].text.includes('\r\n'), true);
  assert.equal(prepared[1].text.replace(/\r\n/g, '').includes('\r'), true);
  for (const notice of notices) {
    assert.equal(prepared[1].text.includes(notice), false, 'notice must not enter next prepare payload');
    assert.equal(calls[6].req.text.includes(notice), false);
  }
  assert.equal(root.innerHTML.includes(answerDiv('第二轮最终回答')), true);
  assert.equal(noteText('byok-turn-truncated'), null, 'normal reply clears current note');
  assert.equal(noteText('byok-round-truncated'), null, 'normal reply clears selected note');
  assert.equal(query('#byok-use-previous').checked, false);

  // Real host mapping for empty/whitespace-only content with finish_reason
  // length: the backend parser rejects it, and because the request was already
  // handed off, HostTurns::finish exposes byok_after_handoff. The frontend does
  // not parse responses; it only maps that raw host error to chat.turn_discarded.
  // No answer, truncation note, or completed round appears.
  const beforeErrorCalls = calls.length;
  const draftBeforeError = '  空白截断后保留的草稿  ';
  typeDraft(draftBeforeError);
  const expectedErrorPreview =
    'Previous round (selected Q&A)\n' +
    'User:\n' + nextDraft + '\n' +
    'Assistant:\n第二轮最终回答\n' +
    'Current message (round 3):\n' + draftBeforeError;
  reviewQueue.push({ __throw: 'byok_after_handoff' });
  click('#byok-review');
  await settle();
  assert.deepEqual(calls.slice(beforeErrorCalls).map((c) => c.cmd), ['byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta']);
  assert.equal(calls[beforeErrorCalls].req, null, 'version read carries no request fields');
  assert.deepEqual(calls[beforeErrorCalls + 1].req, { keyRef: profile.keyRef, text: draftBeforeError, expectedVersion: 'opaque-version-3' });
  assert.deepEqual(calls[beforeErrorCalls + 2].req, { id: 'sim-ticket-3' });
  assert.equal(prepared.length, 3);
  assert.equal(prepared[2].id, 'sim-ticket-3');
  assert.equal(prepared[2].text, draftBeforeError);
  assert.equal(calls.some((c) => c.cmd === 'byok_review_turn'), false);
  assert.equal(statusTexts.includes(en['chat.turn_discarded']), true, 'actual post-handoff blank-truncation warning');
  assert.equal(statusTexts.includes(en['chat.turn_failed']), false, 'not the generic byok_request_failed warning');
  assert.equal(statusTexts.includes(en['chat.turn_wait']), false);
  assert.equal(noteText('byok-turn-truncated'), null);
  assert.equal(noteText('byok-round-truncated'), null);
  assert.equal(root.innerHTML.includes(en['chat.turn_truncated']), false);
  assert.equal(root.innerHTML.includes(en['chat.round_truncated']), false);
  assert.equal(query('#byok-text').value, draftBeforeError);
  assert.equal(query('#byok-use-previous').checked, false);
  assert.equal(calls.length, 11, 'no automatic retry or fallback after byok_after_handoff');
  await settle();
  assert.equal(calls.length, 11, 'no later retry after byok_after_handoff');

  // The error created no completed round: the still-previous normal round 2
  // builds the preview from its original ask/answer plus the retained draft;
  // selection itself makes no bridge call.
  togglePrevious(true);
  assert.equal(visiblePreviewText(), expectedErrorPreview, 'error did not create a completed round or lose draft');
  assert.equal(noteText('byok-round-truncated'), null);
  assert.equal(query('#byok-use-previous').checked, true);
  assert.equal(calls.length, 11, 'selection after error makes no bridge call');
  togglePrevious(false);
  assert.equal(visiblePreviewText(), null);
  assert.equal(calls.length, 11);

  // Independent ordinary error control: keep byok_request_failed as the
  // unrelated generic failure mapping to chat.turn_failed, proving the actual
  // post-handoff blank-truncation path above is not conflated with it.
  const beforeOrdinaryError = calls.length;
  reviewQueue.push({ __throw: 'byok_request_failed' });
  click('#byok-review');
  await settle();
  assert.deepEqual(calls.slice(beforeOrdinaryError).map((c) => c.cmd), ['byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta']);
  assert.equal(calls[beforeOrdinaryError].req, null, 'version read carries no request fields');
  assert.deepEqual(calls[beforeOrdinaryError + 1].req, { keyRef: profile.keyRef, text: draftBeforeError, expectedVersion: 'opaque-version-4' });
  assert.deepEqual(calls[beforeOrdinaryError + 2].req, { id: 'sim-ticket-4' });
  assert.equal(prepared.length, 4);
  assert.equal(prepared[3].id, 'sim-ticket-4');
  assert.notEqual(prepared[3].id, prepared[2].id, 'ticket ids remain isolated across errors');
  assert.equal(prepared[3].text, draftBeforeError);
  assert.equal(statusTexts.includes(en['chat.turn_failed']), true, 'independent generic byok_request_failed warning');
  assert.equal(statusTexts.includes(en['chat.turn_discarded']), false, 'generic failure must not reuse post-handoff warning');
  assert.equal(statusTexts.includes(en['chat.turn_wait']), false);
  assert.equal(noteText('byok-turn-truncated'), null);
  assert.equal(noteText('byok-round-truncated'), null);
  assert.equal(root.innerHTML.includes(en['chat.turn_truncated']), false);
  assert.equal(root.innerHTML.includes(en['chat.round_truncated']), false);
  assert.equal(query('#byok-text').value, draftBeforeError);
  assert.equal(query('#byok-use-previous').checked, false);
  assert.equal(calls.length, 14, 'no automatic retry or fallback after byok_request_failed');
  await settle();
  assert.equal(calls.length, 14, 'no later retry after byok_request_failed');

  // Both errors leave the same prior completed round 2 available; the ordinary
  // error also created no completed round and kept the editable draft/preview.
  togglePrevious(true);
  assert.equal(visiblePreviewText(), expectedErrorPreview, 'generic error also leaves no completed round');
  assert.equal(noteText('byok-round-truncated'), null);
  assert.equal(calls.length, 14, 'selection after generic error makes no bridge call');
  togglePrevious(false);
  assert.equal(visiblePreviewText(), null);

  // Capability singleton stayed on the one probed meta command path; ticket
  // ids 1..4 are distinct and no legacy/cancel/hidden call occurred.
  assert.equal(calls.filter((c) => c.cmd === 'byok_review_capabilities').length, 0, 'no extra capability probe');
  assert.equal(calls.filter((c) => c.cmd === 'byok_review_turn_meta').length, 4, 'exactly one meta review per explicit attempt');
  assert.equal(calls.filter((c) => c.cmd === 'byok_prepare_turn').length, 4, 'exactly one prepare per explicit attempt');
  assert.equal(calls.filter((c) => c.cmd === 'byok_review_turn').length, 0, 'legacy command never used');
  assert.equal(calls.filter((c) => c.cmd === 'byok_cancel_turn').length, 0, 'no automatic cancel');
  assert.deepEqual(prepared.map((p) => p.id), ['sim-ticket-1', 'sim-ticket-2', 'sim-ticket-3', 'sim-ticket-4']);
  assert.equal(calls.some((c) => c.cmd.startsWith('chat_') || ['byok_save', 'byok_delete', 'set_settings'].includes(c.cmd)), false, 'no hidden submit or settings call');
});

test('after third meta failure explicit fresh-ticket resend keeps original draft and selected truncated previous round with exact calls and no duplicate or cancel', async () => {
  await api.probeReviewCapabilities();
  chat.clearChat();
  await settle();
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
  await chat.actions['chat-byok']();
  await settle();
  assert.deepEqual(calls.map((c) => c.cmd), ['byok_get', 'byok_check_target']);
  assert.equal(calls.filter((c) => c.cmd === 'byok_review_capabilities').length, 0, 'capability probe settled before this scenario');

  reviewQueue.push({ answer: 'META R1 NORMAL' });
  typeDraft('Round 1 draft');
  click('#byok-review');
  await settle();
  assert.deepEqual(calls.map((c) => c.cmd), [
    'byok_get', 'byok_check_target', 'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
  ]);
  assert.deepEqual(calls[3].req, { keyRef: profile.keyRef, text: 'Round 1 draft', expectedVersion: 'opaque-version-1' });
  assert.deepEqual(calls[4].req, { id: 'sim-ticket-1' });
  assert.ok(root.innerHTML.includes(answerDiv('META R1 NORMAL')));
  assert.equal(noteText('byok-turn-truncated'), null);

  reviewQueue.push({ answer: 'META R2 PARTIAL', finishReason: 'length' });
  typeDraft('Round 2 draft');
  click('#byok-review');
  await settle();
  assert.deepEqual(calls.map((c) => c.cmd), [
    'byok_get', 'byok_check_target', 'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
    'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
  ]);
  assert.deepEqual(calls[6].req, { keyRef: profile.keyRef, text: 'Round 2 draft', expectedVersion: 'opaque-version-2' });
  assert.deepEqual(calls[7].req, { id: 'sim-ticket-2' });
  assert.ok(root.innerHTML.includes(answerDiv('META R2 PARTIAL')));
  assert.equal(noteText('byok-turn-truncated'), en['chat.turn_truncated']);

  typeDraft('Round 3 draft');
  togglePrevious(true);
  const expectedR3Preview = `Previous round (selected Q&A)
User:
Round 2 draft
Assistant:
META R2 PARTIAL
Current message (round 3):
Round 3 draft`;
  assert.equal(visiblePreviewText(), expectedR3Preview);
  assert.equal(query('#byok-use-previous').checked, true);
  assert.equal(noteText('byok-round-truncated'), en['chat.round_truncated']);
  assert.equal(calls.length, 8, 'selection only previews with no bridge call');

  reviewQueue.push({ __throw: 'byok_after_handoff' });
  click('#byok-review');
  await settle();
  await settle();
  assert.deepEqual(calls.map((c) => c.cmd), [
    'byok_get', 'byok_check_target', 'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
    'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
    'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
  ]);
  assert.deepEqual(calls[9].req, { keyRef: profile.keyRef, text: expectedR3Preview, expectedVersion: 'opaque-version-3' });
  assert.deepEqual(calls[10].req, { id: 'sim-ticket-3' });
  assert.equal(prepared.length, 3);
  assert.equal(prepared[2].id, 'sim-ticket-3');
  assert.equal(prepared[2].text, expectedR3Preview);
  assert.equal(query('#byok-text').value, 'Round 3 draft');
  assert.equal(query('#byok-text').readOnly !== true, true);
  assert.equal(query('#byok-use-previous').checked, true);
  assert.equal(query('#byok-use-previous').disabled, false);
  assert.equal(visiblePreviewText(), expectedR3Preview, 'selected truncated previous preview survives failure');
  assert.equal(noteText('byok-round-truncated'), en['chat.round_truncated']);
  assert.equal(noteText('byok-turn-truncated'), null);
  assert.equal(statusTexts.includes(en['chat.turn_discarded']), true);
  assert.equal(statusTexts.includes(en['chat.turn_wait']), false);
  assert.equal(statusTexts.includes(en['chat.turn_cancelled']), false);
  assert.equal(statusTexts.includes(en['chat.turn_not_sent']), false);
  assert.equal(chat.draftText(), 'LOCAL_DRAFT');
  assert.equal(calls.filter((c) => c.cmd === 'byok_review_turn_meta').length, 3, 'one meta review per explicit attempt');
  assert.equal(calls.filter((c) => c.cmd === 'byok_prepare_turn').length, 3, 'no automatic prepare resend');
  assert.equal(calls.filter((c) => c.cmd === 'byok_cancel_turn').length, 0, 'no automatic cancel');
  assert.equal(calls.filter((c) => c.cmd === 'byok_review_turn').length, 0, 'never falls back to legacy command');
  const afterFailure = calls.length;
  await settle();
  assert.equal(calls.length, afterFailure, 'no automatic resend or duplicate call after failure');

  reviewQueue.push({ answer: 'META R3 RESENT NORMAL' });
  const beforeResend = calls.length;
  click('#byok-review');
  await settle();
  await settle();
  assert.equal(calls.length, beforeResend + 3);
  assert.deepEqual(calls.map((c) => c.cmd), [
    'byok_get', 'byok_check_target', 'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
    'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
    'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
    'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
  ]);
  assert.deepEqual(calls[12].req, { keyRef: profile.keyRef, text: expectedR3Preview, expectedVersion: 'opaque-version-4' });
  assert.deepEqual(calls[13].req, { id: 'sim-ticket-4' });
  assert.equal(prepared.length, 4);
  assert.equal(prepared[3].id, 'sim-ticket-4');
  assert.notEqual(prepared[3].id, prepared[2].id, 'explicit resend uses a fresh ticket');
  assert.equal(prepared[3].text, expectedR3Preview);
  assert.equal(prepared[3].referenced, profile.keyRef);
  assert.ok(root.innerHTML.includes(answerDiv('META R3 RESENT NORMAL')));
  assert.equal(query('#byok-text').value, '');
  assert.equal(query('#byok-use-previous').checked, false);
  assert.equal(query('#byok-use-previous').disabled, false);
  assert.equal(query('#byok-round-preview-text'), null);
  assert.equal(noteText('byok-turn-truncated'), null);
  assert.equal(noteText('byok-round-truncated'), null);
  assert.equal(statusTexts.includes(en['chat.turn_reply']), true);
  assert.equal(statusTexts.includes(en['chat.turn_discarded']), false);
  assert.equal(statusTexts.includes(en['chat.turn_truncated']), false);
  assert.equal(chat.draftText(), 'LOCAL_DRAFT');
  assert.equal(calls.filter((c) => c.cmd === 'byok_review_turn_meta').length, 4, 'exactly four meta reviews for four explicit attempts');
  assert.equal(calls.filter((c) => c.cmd === 'byok_prepare_turn').length, 4, 'exactly four prepares for four explicit attempts');
  assert.equal(calls.filter((c) => c.cmd === 'byok_review_turn').length, 0, 'never falls back to legacy command');
  assert.equal(calls.filter((c) => c.cmd === 'byok_cancel_turn').length, 0, 'no cancel or duplicate call on resend');
  assert.equal(calls.filter((c) => c.cmd === 'byok_review_capabilities').length, 0, 'no extra probe during resend');
  assert.equal(calls.some((c) => c.cmd.startsWith('chat_') || ['byok_save', 'byok_delete', 'set_settings'].includes(c.cmd)), false, 'no hidden submit or settings call');
  const finalStable = calls.length;
  await settle();
  assert.equal(calls.length, finalStable, 'no duplicate call after explicit resend completes');
});

test('explicit native-confirm cancel on third meta review keeps selected truncated round and original draft without uncertain warning; resend uses fresh ticket', async () => {
  await api.probeReviewCapabilities();
  chat.clearChat();
  await settle();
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
  await chat.actions['chat-byok']();
  await settle();
  assert.deepEqual(calls.map((c) => c.cmd), ['byok_get', 'byok_check_target']);
  assert.equal(calls.filter((c) => c.cmd === 'byok_review_capabilities').length, 0, 'capability probe settled before this scenario');

  reviewQueue.push({ answer: 'META CANCEL R1 NORMAL' });
  typeDraft('Round 1 cancel draft');
  click('#byok-review');
  await settle();
  assert.deepEqual(calls.map((c) => c.cmd), [
    'byok_get', 'byok_check_target', 'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
  ]);
  assert.deepEqual(calls[3].req, { keyRef: profile.keyRef, text: 'Round 1 cancel draft', expectedVersion: 'opaque-version-1' });
  assert.deepEqual(calls[4].req, { id: 'sim-ticket-1' });
  assert.ok(root.innerHTML.includes(answerDiv('META CANCEL R1 NORMAL')));
  assert.equal(noteText('byok-turn-truncated'), null);

  reviewQueue.push({ answer: 'META CANCEL R2 PARTIAL', finishReason: 'length' });
  typeDraft('Round 2 cancel draft');
  click('#byok-review');
  await settle();
  assert.deepEqual(calls.map((c) => c.cmd), [
    'byok_get', 'byok_check_target', 'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
    'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
  ]);
  assert.deepEqual(calls[6].req, { keyRef: profile.keyRef, text: 'Round 2 cancel draft', expectedVersion: 'opaque-version-2' });
  assert.deepEqual(calls[7].req, { id: 'sim-ticket-2' });
  assert.ok(root.innerHTML.includes(answerDiv('META CANCEL R2 PARTIAL')));
  assert.equal(noteText('byok-turn-truncated'), en['chat.turn_truncated']);

  typeDraft('Round 3 cancel draft');
  togglePrevious(true);
  const expectedR3Preview = `Previous round (selected Q&A)
User:
Round 2 cancel draft
Assistant:
META CANCEL R2 PARTIAL
Current message (round 3):
Round 3 cancel draft`;
  assert.equal(visiblePreviewText(), expectedR3Preview);
  assert.equal(query('#byok-use-previous').checked, true);
  assert.equal(noteText('byok-round-truncated'), en['chat.round_truncated']);
  assert.equal(calls.length, 8, 'selection makes no bridge call');

  // Native confirmation cancel returns raw byok_cancelled; this cancel is before handoff and definitely unsent.
  reviewQueue.push({ __throw: 'byok_cancelled' });
  click('#byok-review');
  await settle();
  await settle();
  assert.deepEqual(calls.map((c) => c.cmd), [
    'byok_get', 'byok_check_target', 'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
    'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
    'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
  ]);
  assert.deepEqual(calls[9].req, { keyRef: profile.keyRef, text: expectedR3Preview, expectedVersion: 'opaque-version-3' });
  assert.deepEqual(calls[10].req, { id: 'sim-ticket-3' });
  assert.equal(prepared.length, 3);
  assert.equal(prepared[2].id, 'sim-ticket-3');
  assert.equal(prepared[2].text, expectedR3Preview);
  assert.equal(query('#byok-text').value, 'Round 3 cancel draft');
  assert.equal(query('#byok-text').readOnly !== true, true);
  assert.equal(query('#byok-use-previous').checked, true);
  assert.equal(query('#byok-use-previous').disabled, false);
  assert.equal(visiblePreviewText(), expectedR3Preview, 'selected truncated previous round and original answer text survive explicit cancel');
  assert.equal(root.innerHTML.includes('META CANCEL R2 PARTIAL'), true);
  assert.equal(noteText('byok-round-truncated'), en['chat.round_truncated']);
  assert.equal(noteText('byok-turn-truncated'), null);
  assert.equal(statusTexts.includes(en['chat.turn_cancelled']), true, 'explicit native-confirm cancel maps to ordinary cancelled status');
  assert.equal(statusTexts.includes(en['chat.turn_discarded']), false, 'explicit cancel is not the third-round uncertain failure warning');
  assert.equal(statusTexts.includes(en['chat.turn_failed']), false);
  assert.equal(statusTexts.includes(en['chat.turn_stopped']), false);
  assert.equal(statusTexts.includes(en['chat.turn_wait']), false);
  assert.equal(statusTexts.includes(en['chat.turn_not_sent']), false);
  assert.equal(statusTexts.includes(en['chat.byok_cancelled_after_uncertain']), false, 'no prior-uncertain cancellation warning false positive');
  assert.equal(statusTexts.includes(en['chat.byok_prior_uncertain']), false, 'no prior-uncertain warning false positive');
  assert.equal(root.innerHTML.includes(en['chat.turn_discarded']), false);
  assert.equal(root.innerHTML.includes(en['chat.turn_failed']), false);
  assert.equal(root.innerHTML.includes(en['chat.byok_cancelled_after_uncertain']), false);
  assert.equal(root.innerHTML.includes(en['chat.byok_prior_uncertain']), false);
  assert.equal(chat.draftText(), 'LOCAL_DRAFT');
  assert.equal(calls.filter((c) => c.cmd === 'byok_review_turn_meta').length, 3, 'one meta review per explicit attempt including cancelled confirmation');
  assert.equal(calls.filter((c) => c.cmd === 'byok_prepare_turn').length, 3, 'no automatic prepare or retry after cancel');
  assert.equal(calls.filter((c) => c.cmd === 'byok_cancel_turn').length, 0, 'native dialog cancellation does not send a cancel command');
  assert.equal(calls.filter((c) => c.cmd === 'byok_review_turn').length, 0, 'never falls back to legacy command');
  const afterCancel = calls.length;
  await settle();
  assert.equal(calls.length, afterCancel, 'no automatic retry or duplicate call after explicit cancel');

  reviewQueue.push({ answer: 'META CANCEL R3 RESENT NORMAL' });
  const beforeResend = calls.length;
  click('#byok-review');
  await settle();
  await settle();
  assert.equal(calls.length, beforeResend + 3);
  assert.deepEqual(calls.map((c) => c.cmd), [
    'byok_get', 'byok_check_target', 'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
    'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
    'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
    'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn_meta',
  ]);
  assert.deepEqual(calls[12].req, { keyRef: profile.keyRef, text: expectedR3Preview, expectedVersion: 'opaque-version-4' });
  assert.deepEqual(calls[13].req, { id: 'sim-ticket-4' });
  assert.equal(prepared.length, 4);
  assert.equal(prepared[3].id, 'sim-ticket-4');
  assert.notEqual(prepared[3].id, prepared[2].id, 'explicit resend after cancel uses a fresh ticket');
  assert.equal(prepared[3].text, expectedR3Preview);
  assert.equal(prepared[3].referenced, profile.keyRef);
  assert.ok(root.innerHTML.includes(answerDiv('META CANCEL R3 RESENT NORMAL')));
  assert.equal(query('#byok-text').value, '');
  assert.equal(query('#byok-use-previous').checked, false);
  assert.equal(query('#byok-use-previous').disabled, false);
  assert.equal(query('#byok-round-preview-text'), null);
  assert.equal(noteText('byok-turn-truncated'), null);
  assert.equal(noteText('byok-round-truncated'), null);
  assert.equal(statusTexts.includes(en['chat.turn_reply']), true);
  assert.equal(statusTexts.includes(en['chat.turn_cancelled']), false);
  assert.equal(statusTexts.includes(en['chat.turn_discarded']), false);
  assert.equal(statusTexts.includes(en['chat.turn_truncated']), false);
  assert.equal(chat.draftText(), 'LOCAL_DRAFT');
  assert.equal(calls.filter((c) => c.cmd === 'byok_review_turn_meta').length, 4);
  assert.equal(calls.filter((c) => c.cmd === 'byok_prepare_turn').length, 4);
  assert.equal(calls.filter((c) => c.cmd === 'byok_review_turn').length, 0);
  assert.equal(calls.filter((c) => c.cmd === 'byok_cancel_turn').length, 0);
  assert.equal(calls.filter((c) => c.cmd === 'byok_review_capabilities').length, 0);
  assert.equal(calls.some((c) => c.cmd.startsWith('chat_') || ['byok_save', 'byok_delete', 'set_settings'].includes(c.cmd)), false);
  const finalStable = calls.length;
  await settle();
  assert.equal(calls.length, finalStable, 'no duplicate call after explicit resend completes');
});

for (const finishedA of [false, true]) {
  test(`same-page B cancellation before late A meta delivery (A finished before Stop: ${finishedA})`, async (t) => {
    await api.probeReviewCapabilities();
    chat.clearChat();
    await settle();
    i18n.setCatalogs({ 'zh-CN': zh, en });
    i18n.setLanguage('en');
    prepared.length = ticketSeq = versionSeq = 0;
    lastVersion = null;
    usedVersions.clear();
    reviewQueue = [];
    t.after(() => { reviewQueue = []; cancelQueue.length = 0; });
    await chat.actions['chat-byok']();
    await settle();
    calls.length = 0;

    // Defer IPC delivery, not the user's Stop or the next explicit Review.
    let releaseA;
    reviewQueue.push(() => new Promise((resolve) => { releaseA = resolve; }));
    cancelQueue.push(() => {
      if (finishedA) throw 'byok_stale';
      return true;
    });
    typeDraft('first A');
    click('#byok-review');
    await settle();
    assert.equal(typeof releaseA, 'function');
    assert.equal(query('#byok-text').readOnly, true);
    click('#byok-review');
    await settle();
    assert.ok(statusTexts.includes(en['chat.turn_stopped']));
    assert.ok(!query('#byok-text').readOnly);
    typeDraft('edited B');
    await settle();
    assert.equal(calls.length, 4, 'editing alone must not send');

    // A has already vacated the slot before B reads its version.
    let releaseB;
    reviewQueue.push(() => new Promise((resolve) => { releaseB = resolve; }));
    click('#byok-review');
    await settle();
    assert.equal(typeof releaseB, 'function');
    assert.equal(query('#byok-text').readOnly, true);
    if (finishedA) {
      // Page Stop wins before HostTurns::take(B). The queued review is stale.
      cancelQueue.push(() => false);
      click('#byok-review');
      await settle();
      releaseB({ __throw: 'byok_stale' });
    } else {
      // Native decline consumes B without a cancel command.
      releaseB({ __throw: 'byok_cancelled' });
    }
    await settle();

    const attempt = (n, text) => [
      { cmd: 'byok_get_turn_version', req: null },
      { cmd: 'byok_prepare_turn', req: { keyRef: profile.keyRef, text, expectedVersion: 'opaque-version-' + n } },
      { cmd: 'byok_review_turn_meta', req: { id: 'sim-ticket-' + n } },
    ];
    const expected = [
      ...attempt(1, 'first A'),
      { cmd: 'byok_cancel_turn', req: { id: 'sim-ticket-1' } },
      ...attempt(2, 'edited B'),
    ];
    if (finishedA) expected.push({ cmd: 'byok_cancel_turn', req: { id: 'sim-ticket-2' } });
    const box = query('#byok-text');
    const checkCancelled = () => {
      assert.deepEqual(calls, expected);
      assert.equal(query('#byok-text'), box);
      assert.ok(!box.readOnly);
      assert.equal(box.value, 'edited B');
      assert.ok(statusTexts.includes(en['chat.byok_cancelled_after_uncertain']));
      assert.equal(query('#byok-use-previous'), null);
      assert.ok(!root.innerHTML.includes('LATE A'));
    };
    checkCancelled();
    releaseA(finishedA ? { answer: 'LATE A' } : { __throw: 'byok_after_handoff' });
    await settle();
    checkCancelled();
    click('#byok-round-preview');
    await settle();
    assert.equal(visiblePreviewText(), 'edited B');
    assert.equal(query('#byok-use-previous'), null, 'no hidden completed round on redraw');
    assert.deepEqual(calls, expected, 'no automatic retry, legacy review or local send');
  });
}

test('planR52: B reported success after escaped-NUL answer must not retain or reuse stale A selection or preview', async () => {
  const countCallsByCmd = () => {
    const counts = {};
    for (const c of calls) counts[c.cmd] = (counts[c.cmd] || 0) + 1;
    return counts;
  };
  const assertCallDelta = (before, after, expected, label) => {
    const keys = new Set([...Object.keys(before), ...Object.keys(after), ...Object.keys(expected)]);
    for (const cmd of keys) {
      assert.equal((after[cmd] || 0) - (before[cmd] || 0), expected[cmd] || 0,
        `${label} ${cmd}`);
    }
  };
  await api.probeReviewCapabilities();
  chat.clearChat();
  await settle();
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
  await chat.actions['chat-byok']();
  await settle();
  assert.equal(query('#byok-review') !== null, true, 'R52-TGT-A-PRECONDITION BYOK verified preview available');

  reviewQueue.push({ answer: 'A ANSWER FOR HISTORY' });
  typeDraft('A draft');
  click('#byok-review');
  await settle();
  assert.ok(root.innerHTML.includes(answerDiv('A ANSWER FOR HISTORY')), 'R52-TGT-A-NOT-COMPLETED A reply should render');
  assert.equal(statusTexts.includes(en['chat.turn_reply']), true, 'R52-TGT-A-NOT-REPLY A turn_reply status expected');
  assert.equal(query('#byok-use-previous') !== null, true, 'R52-TGT-A-NO-PREVIOUS checkbox for completed A expected');
  assert.equal(query('#byok-use-previous').checked, false, 'R52-TGT-A-CHECKED-INITIAL completed A starts unchecked');
  const preparedAfterA = prepared.length;
  const ticketA = preparedAfterA ? prepared[preparedAfterA - 1].id : null;
  assert.ok(preparedAfterA >= 1 && ticketA, 'R52-TGT-A-PREPARED A must have one prepared ticket');
  await settle();
  const countsAfterA = countCallsByCmd();
  assertCallDelta(countsAfterA, countCallsByCmd(), {}, 'R52-TGT-A-STABLE-NO-CALLS');

  const B_TEXT = 'B draft';
  const expectedBPreview = `Previous round (selected Q&A)
User:
A draft
Assistant:
A ANSWER FOR HISTORY
Current message (round 2):
${B_TEXT}`;
  const countsBeforeBSetup = countCallsByCmd();
  typeDraft(B_TEXT);
  togglePrevious(true);
  await settle();
  assertCallDelta(countsBeforeBSetup, countCallsByCmd(), {}, 'R52-TGT-B-SETUP-NO-CALLS');
  assert.equal(query('#byok-use-previous').checked, true, 'R52-TGT-B-SELECTED A selected before B');
  assert.equal(visiblePreviewText(), expectedBPreview, 'R52-TGT-B-PREVIEW-EXACT selected A+B preview before B');

  const countsBeforeBReview = countCallsByCmd();
  const preparedBeforeB = prepared.length;
  const NUL = '\u0000';
  const bNulAnswer = `B前${NUL}B后`;
  assert.equal(bNulAnswer.includes('\u0000'), true, 'R52-TGT-B-NUL-STRING non-empty escaped NUL answer prepared');
  assert.ok(bNulAnswer.length > 3, 'R52-TGT-B-NUL-NONEMPTY escaped NUL answer is non-empty');
  reviewQueue.push({ answer: bNulAnswer });
  assert.equal(reviewQueue.length, 1, 'R52-TGT-B-NUL-QUEUED synthetic NUL answer queued once');
  click('#byok-review');
  await settle();
  const countsAfterB = countCallsByCmd();
  assertCallDelta(countsBeforeBReview, countsAfterB, {
    byok_get_turn_version: 1,
    byok_prepare_turn: 1,
    byok_review_turn_meta: 1,
  }, 'R52-TGT-B-EXACT-CALLS');
  assert.equal(reviewQueue.length, 0, 'R52-TGT-B-NUL-DELIVERED synthetic NUL answer consumed by bridge');
  assert.equal(prepared.length, preparedBeforeB + 1, 'R52-TGT-B-NEW-TICKET one new prepared ticket for B');
  const bTicket = prepared[prepared.length - 1];
  assert.notEqual(bTicket.id, ticketA, 'R52-TGT-B-NEW-TICKET B ticket differs from A ticket');
  assert.equal(bTicket.text, expectedBPreview, 'R52-TGT-B-NEW-TICKET B prepare text is exact A+B preview');
  assert.equal(calls[calls.length - 1].cmd, 'byok_review_turn_meta', 'R52-TGT-B-REVIEW-CALL review meta is final B call');
  assert.equal(calls[calls.length - 1].req.id, bTicket.id, 'R52-TGT-B-REVIEW-CALL review meta uses B new ticket');
  const totalCallsAfterBCompletion = calls.length;
  await settle();
  const countsAfterBStable = countCallsByCmd();
  assertCallDelta(countsAfterB, countsAfterBStable, {}, 'R52-TGT-B-STABLE-NO-CALLS');
  const noAutoAfterB = calls.length === totalCallsAfterBCompletion;
  assert.equal(noAutoAfterB, true, 'R52-TGT-B-NO-AUTO-AFTER-COMPLETION no calls arrive after B completion settles');
  const totalCallsAfterB = calls.length;

  const bStatusTexts = statusTexts.slice();
  const bHtml = root.innerHTML;
  const bBox = query('#byok-text');
  const bBoxValue = bBox ? bBox.value : null;
  const bSelection = query('#byok-use-previous');
  const bSelectionChecked = bSelection ? bSelection.checked === true : false;
  const bPreviewText = visiblePreviewText();
  const bPreviewButton = query('#byok-round-preview');
  const bPreviewButtonEnabled = !!bPreviewButton && bPreviewButton.disabled === false;
  const reportedSuccess = bStatusTexts.includes(en['chat.turn_reply']);
  const draftClearedAfterB = bBoxValue === '';
  const staleSelectionAfterB = bSelectionChecked;
  const stalePreviewAfterB = bPreviewText !== null;

  const C_TEXT = 'C draft after NUL response';
  const expectedCPreview = `Previous round (selected Q&A)
User:
A draft
Assistant:
A ANSWER FOR HISTORY
Current message (round 2):
${C_TEXT}`;
  typeDraft(C_TEXT);
  await settle();
  const countsAfterCEdit = countCallsByCmd();
  assertCallDelta(countsAfterBStable, countsAfterCEdit, {}, 'R52-TGT-C-EDIT-NO-CALLS');
  await settle();
  assertCallDelta(countsAfterCEdit, countCallsByCmd(), {}, 'R52-TGT-C-EDIT-STABLE-NO-CALLS');
  const cEditPreviewGone = visiblePreviewText() === null;
  const staleSelectionAfterCEdit = query('#byok-use-previous')?.checked === true;
  const previewButton = query('#byok-round-preview');
  const previewButtonEnabled = !!previewButton && previewButton.disabled === false;
  let cPreviewText = null;
  let cPreviewCarriesA = false;
  let cPreviewCarriesC = false;
  if (previewButtonEnabled) {
    click('#byok-round-preview');
    await settle();
    cPreviewText = visiblePreviewText();
    cPreviewCarriesA = !!cPreviewText && (cPreviewText.includes('A draft') || cPreviewText.includes('A ANSWER FOR HISTORY'));
    cPreviewCarriesC = !!cPreviewText && cPreviewText.includes(C_TEXT);
  }
  const countsAfterCPreview = countCallsByCmd();
  assertCallDelta(countsAfterCEdit, countsAfterCPreview, {}, 'R52-TGT-C-PREVIEW-NO-CALLS');
  await settle();
  assertCallDelta(countsAfterCPreview, countCallsByCmd(), {}, 'R52-TGT-C-STABLE-NO-CALLS');
  const noAutoResend = noAutoAfterB && calls.length === totalCallsAfterB;

  let target = '';
  if (!noAutoResend) target = 'R52-TGT-AUTO-RESEND';
  else if (reportedSuccess && (staleSelectionAfterB || stalePreviewAfterB || !draftClearedAfterB) && cPreviewCarriesA) {
    target = 'R52-TGT-SUCCESS-STALE-A-AND-C-PREVIEW';
  } else if (reportedSuccess && (staleSelectionAfterB || stalePreviewAfterB || !draftClearedAfterB)) {
    target = 'R52-TGT-SUCCESS-STALE-A-STATE';
  } else if (reportedSuccess && cPreviewCarriesA) {
    target = 'R52-TGT-SUCCESS-C-PREVIEW-CARRIES-A';
  }
  assert.equal(target, '',
    `${target || 'R52-TGT-NONE'} reportedSuccess=${reportedSuccess} staleSelectionAfterB=${staleSelectionAfterB} stalePreviewAfterB=${stalePreviewAfterB} draftClearedAfterB=${draftClearedAfterB} staleSelectionAfterCEdit=${staleSelectionAfterCEdit} previewButtonEnabled=${previewButtonEnabled} cPreviewCarriesA=${cPreviewCarriesA} cPreviewCarriesC=${cPreviewCarriesC} noAutoResend=${noAutoResend}`);

  assert.equal(reportedSuccess, false, 'R52-TGT-B-NOT-REPLY-STATUS B completion must not report turn_reply success');
  assert.equal(bStatusTexts.includes(en['chat.turn_failed']), true, 'R52-TGT-B-TURN-FAILED-WARNING local completion failure shows uncertain turn_failed warning');
  assert.equal(bStatusTexts.includes(en['chat.turn_discarded']), false, 'R52-TGT-B-NOT-TURN-DISCARDED local completion failure is not host turn_discarded');
  assert.equal(bStatusTexts.includes(en['chat.turn_reply']), false, 'R52-TGT-B-NO-REPLY-STATUS reconstructed status remains non-success');
  assert.equal(bBoxValue, B_TEXT, 'R52-TGT-B-DRAFT-PRESERVED B draft body remains in visible textarea');
  assert.equal(bSelectionChecked, true, 'R52-TGT-B-A-SELECTION-RETAINED A checkbox selection remains checked');
  assert.equal(bPreviewText, expectedBPreview, 'R52-TGT-B-A-PREVIEW-RETAINED valid A+B preview remains exact after B failure');
  assert.equal(bPreviewButtonEnabled, true, 'R52-TGT-B-PREVIEW-BUTTON-ENABLED manual preview button remains available after B failure');
  const aReplyInHistory = !!bPreviewText && bPreviewText.includes('A ANSWER FOR HISTORY');
  const aReplyStandalone = bHtml.includes(answerDiv('A ANSWER FOR HISTORY'));
  assert.equal(aReplyInHistory, true, 'R52-TGT-B-A-REPLY-HISTORY A original reply remains visible in retained previous-round preview');
  assert.equal(aReplyStandalone || aReplyInHistory, true, 'R52-TGT-B-A-REPLY-VISIBLE A original reply visible standalone or via history preview');
  assert.equal(bHtml.includes('B前') || bHtml.includes('B后') || bHtml.includes('\u0000'), false, 'R52-TGT-B-NO-B-NUL-REPLY B escaped-NUL answer text is not rendered');
  assert.equal(bHtml.includes(answerDiv('B前\u0000B后')), false, 'R52-TGT-B-NO-B-ANSWER-DIV no B answer div is rendered');

  assert.equal(cEditPreviewGone, true, 'R52-TGT-C-EDIT-INVALIDATES-PREVIEW editing to C removes old preview');
  assert.equal(staleSelectionAfterCEdit, true, 'R52-TGT-C-EDIT-A-SELECTION-RETAINED A selection remains checked after C edit');
  assert.equal(previewButtonEnabled, true, 'R52-TGT-C-PREVIEW-BUTTON-ENABLED manual preview button is enabled and usable after C edit');
  assert.equal(cPreviewText, expectedCPreview, 'R52-TGT-C-PREVIEW-EXACT manual re-preview is exact A+C composition');
  assert.equal(cPreviewCarriesA, true, 'R52-TGT-C-PREVIEW-CARRIES-A manual A+C preview carries retained A history');
  assert.equal(cPreviewCarriesC, true, 'R52-TGT-C-PREVIEW-CARRIES-C manual A+C preview carries current C draft');
  assert.equal(!!cPreviewText && (cPreviewText.includes('B draft') || cPreviewText.includes('B前') || cPreviewText.includes('B后') || cPreviewText.includes('\u0000')), false, 'R52-TGT-C-PREVIEW-NO-B-POLLUTION manual C preview has no B draft or B NUL-answer pollution');
  assert.equal(query('#byok-use-previous').checked, true, 'R52-TGT-C-PREVIEW-A-SELECTION-RETAINED A selection remains checked after C re-preview');
  assert.equal(noAutoResend, true, 'R52-TGT-B-C-NO-AUTO-RESEND no automatic resend across B completion, C edit and C preview');
});
