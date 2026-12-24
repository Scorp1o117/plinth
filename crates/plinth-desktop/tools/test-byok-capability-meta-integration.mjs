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
let ticketSeq = 0;
const bridge = {
  async invoke(cmd, payload) {
    const req = payload && Object.prototype.hasOwnProperty.call(payload, 'req') ? payload.req : null;
    calls.push({ cmd, req: req == null ? null : JSON.parse(JSON.stringify(req)) });
    switch (cmd) {
      case 'byok_review_capabilities':
        return { reviewTurnMeta: true };
      case 'byok_get':
      case 'byok_check_target':
        return JSON.parse(JSON.stringify(profile));
      case 'byok_prepare_turn': {
        const id = 'sim-ticket-' + (++ticketSeq);
        prepared.push({ id, referenced: req?.keyRef, text: req?.text });
        return id;
      }
      case 'byok_review_turn_meta': {
        const item = reviewQueue.shift();
        if (item && typeof item === 'object' && item.__throw) throw item.__throw;
        return item;
      }
      case 'byok_cancel_turn':
        return true;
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

test('startup capability true drives real api and chat through one meta review path with exact calls and no legacy fallback', async () => {
  chat.clearChat();
  i18n.setCatalogs({ 'zh-CN': zh, en });
  i18n.setLanguage('en');
  calls.length = 0;
  prepared.length = 0;
  reviewQueue = [];
  ticketSeq = 0;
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
    'byok_prepare_turn', 'byok_review_turn_meta',
  ]);
  assert.deepEqual(calls[3].req, { keyRef: profile.keyRef, text: 'Round 1 draft' });
  assert.deepEqual(calls[4].req, { id: 'sim-ticket-1' });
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
    'byok_prepare_turn', 'byok_review_turn_meta',
    'byok_prepare_turn', 'byok_review_turn_meta',
  ]);
  assert.deepEqual(calls[5].req, { keyRef: profile.keyRef, text: 'Round 2 draft' });
  assert.deepEqual(calls[6].req, { id: 'sim-ticket-2' });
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
    'byok_prepare_turn', 'byok_review_turn_meta',
    'byok_prepare_turn', 'byok_review_turn_meta',
    'byok_prepare_turn', 'byok_review_turn_meta',
  ]);
  assert.deepEqual(calls[7].req, { keyRef: profile.keyRef, text: 'Round 3 draft' });
  assert.deepEqual(calls[8].req, { id: 'sim-ticket-3' });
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
