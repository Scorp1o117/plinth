// Synthetic regression for the explicit truncation-marker display layer only.
// Pure in-memory fake DOM + synthetic bridge; no filesystem writes, network,
// environment reads, real IPC, native window, or host command changes.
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
let ticketSeq = 0;
let versionSeq = 0;
let lastVersion = null;
const usedVersions = new Set();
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
        const id = `sim-ticket-${++ticketSeq}`;
        prepared.push({ id, referenced: req?.keyRef, text: req?.text, expectedVersion: req?.expectedVersion });
        return id;
      }
      case 'byok_review_turn': {
        const item = reviewQueue.shift();
        if (item && typeof item === 'object' && item.__throw) throw item.__throw;
        return item;
      }
      case 'byok_cancel_turn': return true;
      case 'settings_get': return {};
      default: throw new Error(`unexpected bridge call ${cmd}`);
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
const compose = await import(new URL('../ui/js/compose.js', import.meta.url).href);

function query(selector) { return miniDocument.querySelector(selector); }
async function settle(n = 32) { for (let i = 0; i < n; i++) await Promise.resolve(); }
function noteText(id) {
  const el = query(`#${id}`);
  return el ? el.textContent : null;
}
function visiblePreviewText() {
  const pre = query('#byok-round-preview-text');
  if (!pre) return null;
  const raw = pre.textContent;
  return raw.startsWith('\n') ? raw.slice(1) : raw;
}
function typeDraft(value) {
  const box = query('#byok-text');
  assert.ok(box, 'BYOK textarea should exist');
  box.value = value;
  box.dispatchEvent(makeEvent('input', { inputType: 'insertText', isComposing: false, target: box }));
}
function togglePrevious(checked) {
  const cb = query('#byok-use-previous');
  assert.ok(cb, 'previous-round checkbox should exist');
  cb.checked = checked;
  cb.dispatchEvent(makeEvent('change', { target: cb }));
}
function click(selector) {
  const el = query(selector);
  assert.ok(el, `missing click target ${selector}`);
  assert.equal(el.disabled, false, `must not click disabled ${selector}`);
  assert.equal(el.click(), true, `click should dispatch ${selector}`);
}
function answerDiv(answer) { return `<div class="msg assistant"><p>${answer}</p></div>`; }

async function reset() {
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
  await chat.actions['chat-byok']();
  await settle();
}

test('strict true marker renders separate localized notes and never enters preview or prepare bytes', async () => {
  await reset();
  reviewQueue.push({ answer: 'R1 ANSWER', finishReason: 'length' }, 'R2 NORMAL');
  typeDraft('R1 draft');
  click('#byok-review');
  await settle();
  assert.equal(prepared[0].text, 'R1 draft');
  assert.equal(prepared[0].referenced, profile.keyRef);
  assert.ok(root.innerHTML.includes(answerDiv('R1 ANSWER')));
  assert.equal(noteText('byok-turn-truncated'), en['chat.turn_truncated']);
  assert.equal(statusTexts.includes(en['chat.turn_reply']), true);
  assert.equal(statusTexts.includes(en['chat.turn_truncated']), true);
  const answerIdx = root.innerHTML.indexOf(answerDiv('R1 ANSWER'));
  const noteIdx = root.innerHTML.indexOf('id="byok-turn-truncated"');
  assert.ok(noteIdx >= 0 && noteIdx !== answerIdx, 'note must be outside the answer element');
  assert.ok(noteIdx < answerIdx || noteIdx >= answerIdx + answerDiv('R1 ANSWER').length);

  i18n.setLanguage('zh-CN');
  chat.render();
  await settle(4);
  assert.equal(noteText('byok-turn-truncated'), zh['chat.turn_truncated']);
  assert.ok(root.innerHTML.includes(answerDiv('R1 ANSWER')));
  i18n.setLanguage('en');
  chat.render();

  typeDraft('R2 draft');
  const beforeSelect = calls.length;
  togglePrevious(true);
  const expectedR2 =
    'Previous round (selected Q&A)\n' +
    'User:\nR1 draft\n' +
    'Assistant:\nR1 ANSWER\n' +
    'Current message (round 2):\nR2 draft';
  assert.equal(calls.length, beforeSelect, 'selection makes no bridge calls');
  assert.equal(visiblePreviewText(), expectedR2);
  assert.equal(noteText('byok-round-truncated'), en['chat.round_truncated']);
  assert.equal(noteText('byok-turn-truncated'), en['chat.turn_truncated']);
  assert.equal(expectedR2.includes(en['chat.turn_truncated']), false);
  assert.equal(expectedR2.includes(en['chat.round_truncated']), false);
  const roundNoteIdx = root.innerHTML.indexOf('id="byok-round-truncated"');
  const preIdx = root.innerHTML.indexOf('id="byok-round-preview-text"');
  assert.ok(roundNoteIdx >= 0 && preIdx >= 0 && roundNoteIdx < preIdx, 'round note stays outside preview pre');

  click('#byok-review');
  await settle();
  assert.equal(prepared[1].text, expectedR2);
  assert.equal(prepared[1].text.includes('truncated'), false);
  assert.notEqual(prepared[1].id, prepared[0].id);
  assert.ok(root.innerHTML.includes(answerDiv('R2 NORMAL')));
  assert.equal(query('#byok-turn-truncated'), null);
  assert.equal(query('#byok-round-truncated'), null);
  assert.equal(query('#byok-round-preview-text'), null);
  assert.equal(query('#byok-use-previous').checked, false);
});

test('old host strings and non-true marker values do not show notes; clearChat removes marker state', async () => {
  const cases = [
    'PLAIN ANSWER',
    { answer: 'OLD SIMULATED FIELD', truncated: true },
    { answer: 'MISSING FINISH' },
    { answer: 'UNKNOWN FINISH', finishReason: 'content_filter' },
    { answer: 'STOP FINISH', finishReason: 'stop' },
    { answer: 'STRING FINISH', finishReason: 'true' },
    { answer: 'NUMBER FINISH', finishReason: 1 },
    { answer: 'NULL FINISH', finishReason: null },
    { answer: 'BOOL FINISH', finishReason: true },
  ];
  for (const reply of cases) {
    await reset();
    reviewQueue.push(reply);
    typeDraft('raw draft');
    click('#byok-review');
    await settle();
    assert.equal(prepared[0].text, 'raw draft');
    assert.equal(query('#byok-turn-truncated'), null);
    assert.equal(query('#byok-round-truncated'), null);
    assert.equal(statusTexts.includes(en['chat.turn_truncated']), false);
    assert.equal(statusTexts.includes(en['chat.turn_reply']), true);
  }

  await reset();
  reviewQueue.push({ answer: 'MARKED', finishReason: 'length' });
  typeDraft('marked draft');
  click('#byok-review');
  await settle();
  assert.equal(noteText('byok-turn-truncated'), en['chat.turn_truncated']);
  chat.clearChat();
  assert.equal(query('#byok-turn-truncated'), null);
  assert.equal(query('#byok-round-truncated'), null);
  assert.equal(query('#byok-text'), null);
  await chat.actions['chat-byok']();
  await settle();
  assert.equal(query('#byok-use-previous'), null);
  assert.equal(query('#byok-turn-truncated'), null);
});

test('selected previous marker and cost warning survive failure, explicit fresh-ticket resend clears stale note', async () => {
  await reset();
  reviewQueue.push({ answer: 'R1 PARTIAL', finishReason: 'length' }, { __throw: 'byok_after_handoff' }, 'R2 NORMAL');
  typeDraft('R1 draft');
  click('#byok-review');
  await settle();
  assert.equal(noteText('byok-turn-truncated'), en['chat.turn_truncated']);
  typeDraft('R2 draft');
  togglePrevious(true);
  const expectedR2 =
    'Previous round (selected Q&A)\n' +
    'User:\nR1 draft\n' +
    'Assistant:\nR1 PARTIAL\n' +
    'Current message (round 2):\nR2 draft';
  assert.equal(visiblePreviewText(), expectedR2);
  const beforeFailure = calls.length;
  click('#byok-review');
  await settle();
  await settle();
  assert.equal(calls.length, beforeFailure + 3);
  assert.equal(prepared[1].text, expectedR2);
  assert.equal(statusTexts.includes(en['chat.turn_discarded']), true);
  assert.equal(statusTexts.includes(en['chat.turn_wait']), false);
  assert.equal(statusTexts.includes(en['chat.turn_not_sent']), false);
  assert.equal(statusTexts.includes(en['chat.turn_cancelled']), false);
  assert.equal(statusTexts.includes(en['chat.turn_truncated']), false);
  assert.equal(query('#byok-text').value, 'R2 draft');
  assert.equal(query('#byok-turn-truncated'), null);
  assert.equal(noteText('byok-round-truncated'), en['chat.round_truncated']);
  assert.equal(visiblePreviewText(), expectedR2);
  await settle();
  assert.equal(calls.length, beforeFailure + 3, 'no automatic resend');
  const beforeResend = calls.length;
  click('#byok-review');
  await settle();
  assert.equal(calls.length, beforeResend + 3);
  assert.equal(prepared[2].text, expectedR2);
  assert.notEqual(prepared[2].id, prepared[1].id);
  assert.ok(root.innerHTML.includes(answerDiv('R2 NORMAL')));
  assert.equal(query('#byok-turn-truncated'), null);
  assert.equal(query('#byok-round-truncated'), null);
  assert.equal(statusTexts.includes(en['chat.turn_discarded']), false);
});

test('normal round then truncated round continuously replaces marker and clears on next normal reply', async () => {
  await reset();
  reviewQueue.push('R1 NORMAL', { answer: 'R2 PARTIAL', finishReason: 'length' }, 'R3 NORMAL');
  typeDraft('R1 draft');
  click('#byok-review');
  await settle();
  assert.equal(prepared[0].text, 'R1 draft');
  assert.ok(root.innerHTML.includes(answerDiv('R1 NORMAL')));
  assert.equal(query('#byok-turn-truncated'), null);
  assert.equal(statusTexts.includes(en['chat.turn_truncated']), false);

  typeDraft('R2 draft');
  click('#byok-review');
  await settle();
  assert.equal(prepared[1].text, 'R2 draft');
  assert.ok(root.innerHTML.includes(answerDiv('R2 PARTIAL')));
  assert.equal(noteText('byok-turn-truncated'), en['chat.turn_truncated']);
  assert.equal(query('#byok-round-truncated'), null);

  typeDraft('R3 draft');
  togglePrevious(true);
  const expectedR3 =
    'Previous round (selected Q&A)\n' +
    'User:\nR2 draft\n' +
    'Assistant:\nR2 PARTIAL\n' +
    'Current message (round 3):\nR3 draft';
  assert.equal(visiblePreviewText(), expectedR3);
  assert.equal(noteText('byok-round-truncated'), en['chat.round_truncated']);
  assert.equal(expectedR3.includes(en['chat.round_truncated']), false);
  click('#byok-review');
  await settle();
  assert.equal(prepared[2].text, expectedR3);
  assert.ok(root.innerHTML.includes(answerDiv('R3 NORMAL')));
  assert.equal(query('#byok-turn-truncated'), null);
  assert.equal(query('#byok-round-truncated'), null);
  assert.equal(query('#byok-round-preview-text'), null);
  assert.equal(query('#byok-use-previous').checked, false);
});

test('truncated current note is removed by clearChat and byokChanges config invalidation', async () => {
  await reset();
  reviewQueue.push({ answer: 'CUT ONE', finishReason: 'length' });
  typeDraft('draft one');
  click('#byok-review');
  await settle();
  assert.equal(noteText('byok-turn-truncated'), en['chat.turn_truncated']);
  typeDraft('next draft');
  togglePrevious(true);
  assert.equal(noteText('byok-round-truncated'), en['chat.round_truncated']);
  chat.clearChat();
  assert.equal(query('#byok-turn-truncated'), null);
  assert.equal(query('#byok-round-truncated'), null);
  assert.equal(query('#byok-round-preview-text'), null);

  await reset();
  reviewQueue.push({ answer: 'CUT TWO', finishReason: 'length' });
  typeDraft('draft two');
  click('#byok-review');
  await settle();
  assert.equal(noteText('byok-turn-truncated'), en['chat.turn_truncated']);
  api.byokChanges.dispatchEvent(new Event('change'));
  await settle();
  assert.equal(query('#byok-turn-truncated'), null);
  assert.equal(query('#byok-round-truncated'), null);
  assert.equal(root.innerHTML.includes(en['chat.turn_truncated']), false);
  assert.equal(root.innerHTML.includes(en['chat.round_truncated']), false);
});

// Portable host-envelope fixture: review returns { answer, finishReason? }; only the
// exact string finishReason === 'length' marks truncation. This appended increment is
// expected to fail on the old display layer until the normalization alignment lands;
// it was not executed here.
function lengthMarkedAnswer(answer) {
  return { answer, finishReason: 'length' };
}

async function setupSelectedTruncatedTargetA() {
  await reset();
  reviewQueue.push(lengthMarkedAnswer('A R1 PARTIAL'));
  typeDraft('A R1 draft');
  click('#byok-review');
  await settle();
  assert.equal(noteText('byok-turn-truncated'), en['chat.turn_truncated']);
  assert.equal(query('#byok-turn-truncated') !== null, true);

  typeDraft('A R2 draft');
  togglePrevious(true);
  const preview = (
    'Previous round (selected Q&A)\n' +
    'User:\nA R1 draft\n' +
    'Assistant:\nA R1 PARTIAL\n' +
    'Current message (round 2):\nA R2 draft'
  );
  assert.equal(visiblePreviewText(), preview);
  assert.equal(noteText('byok-round-truncated'), en['chat.round_truncated']);
  assert.equal(noteText('byok-turn-truncated'), en['chat.turn_truncated']);
  assert.equal(query('#byok-use-previous').checked, true);
  return preview;
}

test('verified target A with selected truncated round switches to verified B clearing notes preview and history without auto send', async () => {
  const originalProfile = { ...profile };
  try {
    const previewA = await setupSelectedTruncatedTargetA();
    assert.equal(calls.length, 5, 'init + version + A marked prepare/review only; selection makes no bridge call');
    const callsBeforeSwitch = calls.length;

    // B is the saved profile now; the first public Check again rejects the old A
    // verification as changed, and the second loads and verifies B.
    Object.assign(profile, {
      keyRef: 'ref-trunc-display-b',
      baseUrl: 'https://b.example.invalid/v1',
      model: 'B-Model',
    });
    await chat.actions['chat-byok']();
    await settle();
    assert.deepEqual(calls.slice(callsBeforeSwitch).map((c) => c.cmd), ['byok_check_target']);
    assert.equal(calls.length, callsBeforeSwitch + 1);
    assert.equal(query('#byok-turn-truncated'), null);
    assert.equal(query('#byok-round-truncated'), null);
    assert.equal(query('#byok-round-preview-text'), null);
    assert.equal(query('#byok-use-previous'), null);
    assert.equal(root.innerHTML.includes(profile.model), false);
    assert.equal(root.innerHTML.includes(en['chat.turn_truncated']), false);
    assert.equal(root.innerHTML.includes(en['chat.round_truncated']), false);
    assert.equal(calls.slice(callsBeforeSwitch).some((c) => ['byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn', 'byok_cancel_turn'].includes(c.cmd) ||
      c.cmd.startsWith('chat_')), false, 'no automatic outbound on failed old-target check');

    await chat.actions['chat-byok']();
    await settle();
    assert.deepEqual(calls.slice(callsBeforeSwitch).map((c) => c.cmd),
      ['byok_check_target', 'byok_get', 'byok_check_target']);
    assert.equal(calls.length, callsBeforeSwitch + 3);
    const boxB = query('#byok-text');
    assert.ok(boxB, 'verified B renders its own box');
    assert.equal(boxB.value, '');
    assert.equal(root.innerHTML.includes(profile.model), true);
    assert.equal(root.innerHTML.includes('B-Model'), true);
    assert.equal(root.innerHTML.includes('https://b.example.invalid/v1'), true);
    assert.equal(root.innerHTML.includes('Trunc-Model'), false);
    assert.equal(root.innerHTML.includes('A R1 draft'), false);
    assert.equal(root.innerHTML.includes('A R1 PARTIAL'), false);
    assert.equal(root.innerHTML.includes(previewA.split('\n')[0]), false);
    assert.equal(root.innerHTML.includes(en['chat.turn_truncated']), false);
    assert.equal(root.innerHTML.includes(en['chat.round_truncated']), false);
    assert.equal(query('#byok-turn-truncated'), null);
    assert.equal(query('#byok-round-truncated'), null);
    assert.equal(query('#byok-round-preview-text'), null);
    assert.equal(query('#byok-use-previous'), null, 'A history selection is cleared on target B');
    assert.equal(calls.slice(callsBeforeSwitch).some((c) => ['byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn', 'byok_cancel_turn'].includes(c.cmd) ||
      c.cmd.startsWith('chat_')), false, 'no automatic outbound when B verifies');
    assert.equal(prepared.length, 1, 'only A R1 was prepared so far');
    await settle();
    assert.equal(calls.length, callsBeforeSwitch + 3, 'settling after switch causes no automatic send');

    // Explicit B attempt: its prepare text is B draft only, with no A/truncation bytes.
    // Normal host serialization omits the optional finishReason field.
    reviewQueue.push({ answer: 'B NORMAL' });
    typeDraft('B draft only');
    assert.equal(calls.length, callsBeforeSwitch + 3, 'typing B draft makes no bridge call');
    click('#byok-review');
    await settle();
    assert.equal(prepared.length, 2, 'B explicit review adds one prepare');
    assert.notEqual(prepared[1].id, prepared[0].id, 'B explicit review uses a fresh ticket');
    assert.equal(calls.length, callsBeforeSwitch + 6, 'B explicit review adds version plus prepare/review only');
    assert.deepEqual(calls.slice(callsBeforeSwitch).map((c) => c.cmd), [
      'byok_check_target', 'byok_get', 'byok_check_target',
      'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn',
    ]);
    assert.equal(prepared[1].text, 'B draft only');
    assert.equal(prepared[1].referenced, 'ref-trunc-display-b');
    assert.equal(prepared[1].text.includes('A R1'), false);
    assert.equal(prepared[1].text.includes('A R2'), false);
    assert.equal(prepared[1].text.includes('Previous round'), false);
    assert.equal(prepared[1].text.includes(en['chat.turn_truncated']), false);
    assert.equal(prepared[1].text.includes(en['chat.round_truncated']), false);
    assert.deepEqual(calls.slice(-3).map((c) => c.cmd), ['byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn']);
    assert.ok(root.innerHTML.includes(answerDiv('B NORMAL')));
    assert.equal(noteText('byok-turn-truncated'), null);
    assert.equal(noteText('byok-round-truncated'), null);
    assert.equal(query('#byok-use-previous').checked, false, 'B starts its own fresh history');
    assert.equal(root.innerHTML.includes('A R1 draft'), false);
    assert.equal(calls.some((c) => c.cmd.startsWith('chat_')), false);
  } finally {
    Object.assign(profile, originalProfile);
  }
});

test('same-target recheck clears current note selection and preview but keeps truncated completed round selectable', async () => {
  const originalProfile = { ...profile };
  try {
    const previewA = await setupSelectedTruncatedTargetA();
    const callsBeforeRecheck = calls.length;
    await chat.actions['chat-byok']();
    await settle();
    assert.deepEqual(calls.slice(callsBeforeRecheck).map((c) => c.cmd), ['byok_check_target']);
    assert.equal(calls.length, callsBeforeRecheck + 1);
    assert.equal(query('#byok-turn-truncated'), null, 'current note cleared on recheck');
    assert.equal(query('#byok-round-truncated'), null, 'selected previous note cleared on recheck');
    assert.equal(query('#byok-round-preview-text'), null, 'old preview cleared on recheck');
    const checkbox = query('#byok-use-previous');
    assert.ok(checkbox, 'same-target recheck keeps completed round available');
    assert.equal(checkbox.checked, false);
    assert.equal(checkbox.disabled, false);
    assert.equal(query('#byok-text').value, 'A R2 draft');
    assert.equal(root.innerHTML.includes(profile.model), true);
    assert.equal(root.innerHTML.includes(en['chat.round_previous_available']), true);
    assert.equal(calls.slice(callsBeforeRecheck).some((c) => ['byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn', 'byok_cancel_turn'].includes(c.cmd) ||
      c.cmd.startsWith('chat_')), false, 'same-target recheck does not auto-send');

    togglePrevious(true);
    assert.equal(visiblePreviewText(), previewA);
    assert.equal(noteText('byok-round-truncated'), en['chat.round_truncated']);
    assert.equal(noteText('byok-turn-truncated'), null, 'current note stays cleared after recheck');
    assert.equal(calls.length, callsBeforeRecheck + 1, 're-selection makes no bridge call');
    await settle();
    assert.equal(calls.length, callsBeforeRecheck + 1, 'no automatic retry after recheck/reselect');
  } finally {
    Object.assign(profile, originalProfile);
  }
});


test('truncated previous hint clears on IME checkbox uncheck while normal selected body edit keeps it', async () => {
  await reset();
  reviewQueue.push({ answer: 'NORMAL EDIT PARTIAL', finishReason: 'length' });
  typeDraft('N edit R1 draft');
  click('#byok-review');
  await settle();
  typeDraft('N edit R2 draft');
  togglePrevious(true);
  assert.equal(noteText('byok-round-truncated'), en['chat.round_truncated']);
  assert.ok(query('#byok-round-preview-text'));
  typeDraft('N edit R2 edited');
  assert.equal(query('#byok-round-preview-text'), null, 'body edit removes preview');
  assert.equal(noteText('byok-round-truncated'), en['chat.round_truncated'], 'normal selected body edit keeps round truncation hint');
  assert.equal(query('#byok-use-previous').checked, true);

  await setupSelectedTruncatedTargetA();
  assert.equal(noteText('byok-round-truncated'), en['chat.round_truncated']);
  assert.equal(noteText('byok-turn-truncated'), en['chat.turn_truncated']);
  const box = query('#byok-text');
  const cb = query('#byok-use-previous');
  const callsBefore = calls.length;
  compose.imeStart(box);
  assert.equal(compose.composing(null, box), true, 'composition state is open');
  cb.checked = false;
  cb.dispatchEvent(makeEvent('change', { target: cb }));
  assert.equal(query('#byok-round-preview-text'), null, 'uncheck while composing removes old preview');
  assert.equal(noteText('byok-round-truncated'), null, 'uncheck while composing must clear old round truncation hint');
  assert.equal(noteText('byok-turn-truncated'), en['chat.turn_truncated'], 'unrelated current truncation note stays');
  compose.imeEnd(box);
  box.dispatchEvent(makeEvent('compositionend', { target: box }));
  assert.equal(box.value, 'A R2 draft');
  assert.equal(cb.checked, false);
  assert.equal(query('#byok-round-preview-text'), null);
  assert.equal(noteText('byok-round-truncated'), null, 'unchanged composition end leaves no stale round truncation hint');
  assert.equal(calls.length, callsBefore, 'composition checkbox update makes no bridge call');
  await settle();
  assert.equal(calls.length, callsBefore, 'composition end makes no automatic bridge call');
});
