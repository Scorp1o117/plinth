// Independent synthetic regression for Chat -> Settings -> Chat after A was handed off.
// Uses only an in-memory synthetic Tauri bridge and a fake view; no temp files, WebView,
// real IPC, network, persistence, message resend/retry or settings write is performed.
// Static candidate for the accompanying chat.js navigation-warning patch.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const js = path.join(ui, 'js');

const timers = [];
globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: true });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setTimeout = (fn, ms) => { const id = timers.length + 1; timers.push({ id, fn, ms }); return id; };
globalThis.clearTimeout = () => {};
globalThis.MutationObserver = class { observe() {} disconnect() {} };
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.HTMLDialogElement = class {};
const fakeEl = () => ({
  classList: { add() {}, remove() {}, contains: () => false },
  style: { setProperty() {} },
  dataset: {}, children: [], offsetWidth: 0, hidden: false,
  append() {}, remove() {}, replaceChildren() {},
  animate: () => ({ finished: Promise.resolve() }),
  addEventListener() {}, setAttribute() {}, getAttribute: () => null,
  querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
});
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } },
  hidden: false, addEventListener() {},
  querySelector: () => null, querySelectorAll: () => [], createElement: () => fakeEl(), body: fakeEl(),
};

const calls = [];
const listeners = {};
let versionSeq = 0;
let lastVersion = null;
const usedVersions = new Set();
let handler = async () => { throw new Error('unexpected bridge call'); };
globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args?.req;
      calls.push([cmd, req === undefined ? undefined : structuredClone(req)]);
      if (cmd === 'byok_get_turn_version') {
        assert.deepEqual(args, {}, 'byok_get_turn_version must carry no request fields');
        versionSeq += 1;
        lastVersion = `opaque-version-${versionSeq}`;
        return lastVersion;
      }
      if (cmd === 'byok_prepare_turn') {
        assert.deepEqual(Object.keys(req || {}).sort(), ['expectedVersion', 'keyRef', 'text'],
          'conditional prepare request has exact keyRef/text/expectedVersion fields');
        assert.equal(typeof req.expectedVersion, 'string', 'expectedVersion must be an opaque string');
        assert.equal(req.expectedVersion, lastVersion, 'prepare must use the immediately preceding version');
        assert.equal(usedVersions.has(req.expectedVersion), false, 'each transaction has a fresh opaque version');
        usedVersions.add(req.expectedVersion);
      }
      if (cmd === 'byok_review_turn') {
        assert.deepEqual(Object.keys(req || {}), ['id'], 'review request remains exactly ticket id');
      }
      return handler(cmd, req);
    },
  },
  event: { listen: async (name, fn) => { listeners[name] = (payload) => fn({ payload }); } },
};
const compose = await import(pathToFileURL(path.join(js, 'compose.js')).href);
const store = await import(pathToFileURL(path.join(js, 'store.js')).href);
const chat = await import(pathToFileURL(path.join(js, 'screens/chat.js')).href);
const apiModule = await import(pathToFileURL(path.join(js, 'api.js')).href);
const { byokChanges } = apiModule;
const i18n = await import(pathToFileURL(path.join(js, 'i18n.js')).href);
const { S } = store;
const { actions } = chat;
const en = JSON.parse(readFileSync(path.join(ui, 'i18n', 'en.json'), 'utf8'));
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n', 'zh-CN.json'), 'utf8'));
i18n.setCatalogs({ 'zh-CN': zh, en });
await store.wire();
const flush = async (n = 32) => { for (let i = 0; i < n; i += 1) await Promise.resolve(); };
const profileA = { keyRef: 'ref-route-A', baseUrl: 'https://route-a.invalid/v1', model: 'Model-Route-A' };
const profileB = { keyRef: 'ref-route-B', baseUrl: 'https://route-b.invalid/v1', model: 'Model-Route-B' };
const localDraft = 'LOCAL-DRAFT-MUST-STAY-OUTSIDE';
const noSendOrSettings = () => calls.every(([cmd]) => cmd !== 'chat_send' && cmd !== 'set_settings' && cmd !== 'byok_save' && cmd !== 'byok_delete');
const warningKey = 'chat.turn_stopped';
const cancelledKey = 'chat.byok_cancelled_after_uncertain';

function decodeHtml(s) {
  return s.replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&quot;/g, '"').replace(/&#39;/g, "'").replace(/&amp;/g, '&');
}

function installView() {
  const view = fakeEl();
  let html = '';
  let box = null;
  let button = null;
  let status = null;
  Object.defineProperty(view, 'innerHTML', {
    get: () => html,
    set: (value) => {
      html = String(value);
      box = html.includes('id="byok-text"') ? new EventTarget() : null;
      if (box) compose.watchInput(box, () => {});
      if (html.includes('id="byok-review"')) {
        const self = new EventTarget();
        self.click = () => self.dispatchEvent(new Event('click'));
        button = self;
      } else button = null;
      const match = html.match(/<p\b[^>]*\bdata-byok-turn-status="turn"[^>]*>([\s\S]*?)<\/p>/);
      status = match ? {
        tagName: 'P', id: '',
        attributes: { role: 'status', 'data-byok-turn-status': 'turn' },
        textContent: decodeHtml(match[1]),
        getAttribute(k) { return Object.prototype.hasOwnProperty.call(this.attributes, k) ? this.attributes[k] : null; },
        setAttribute(k, v) { this.attributes[k] = String(v); },
      } : null;
    },
  });
  view.querySelector = (sel) => {
    if (sel === '[data-byok-turn-status="turn"]' || sel === '[data-byok-turn-status]') return status;
    if (sel === '#byok-review') return button;
    if (sel === '#byok-text') return box;
    return null;
  };
  view.contains = (node) => Boolean(node && (node === box || node === button || node === status));
  document.querySelector = (sel) => ({
    '[data-view=chat]': view,
    '#byok-text': box,
    '#byok-review': button,
  })[sel] || null;
  return {
    view,
    get html() { return html; },
    get box() { return box; },
    get button() { return button; },
    get status() { return status; },
    get statusText() { return status?.textContent || ''; },
  };
}

function resetFixture() {
  handler = async () => { throw new Error('unexpected bridge call'); };
  chat.destroy();
  chat.clearChat();
  calls.length = 0;
  versionSeq = 0;
  lastVersion = null;
  usedVersions.clear();
  S.chat = { messages: [{ role: 'user', content: 'LOCAL-HISTORY-MUST-STAY-OUTSIDE', done: true }], busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null };
  S.instance = { state: 'stopped' };
  S.settings = { chat: {} };
  chat.onInput({ target: { id: 'chat-in', value: localDraft } });
}

async function openPreview(lang, nextHandler) {
  handler = nextHandler;
  i18n.setLanguage(lang);
  const active = installView();
  await actions['chat-local']();
  await actions['chat-byok']();
  await flush();
  return active;
}

function typeInBox(active, value) {
  active.box.value = value;
  active.box.dispatchEvent(new Event('input', { bubbles: true }));
}

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

function routeHandler(state, reviewPromise, cancelPromise, profile = profileA) {
  return async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return typeof profile === 'function' ? profile() : profile;
    if (cmd === 'byok_prepare_turn') {
      state.prepares.push(req.text);
      return state.prepares.length === 1 ? state.ticketA : state.ticketB;
    }
    if (cmd === 'byok_review_turn') {
      state.reviews.push(req.id);
      if (req.id === state.ticketA) return reviewPromise();
      if (req.id === state.ticketB) return state.reviewB.promise;
      throw new Error('unexpected ticket ' + req.id);
    }
    if (cmd === 'byok_cancel_turn') {
      state.cancels.push(req.id);
      return cancelPromise();
    }
    throw new Error('unexpected bridge call ' + cmd);
  };
}

test('real destroy of handed-off A keeps possible-sent warning on same-target return and ignores late success', async () => {
  resetFixture();
  const review = deferred();
  const cancel = deferred();
  const state = { prepares: [], reviews: [], cancels: [], ticketA: 'ticket-A', ticketB: 'ticket-B' };
  handler = routeHandler(state, () => review.promise, () => cancel.promise);
  const active = await openPreview('en', handler);
  await flush();
  typeInBox(active, 'A handed off draft');
  active.button.click();
  await flush();
  assert.deepEqual(state.reviews, ['ticket-A']);
  assert.deepEqual(state.cancels, []);
  chat.destroy();
  await flush();
  assert.deepEqual(state.cancels, ['ticket-A'], 'leaving Chat sends at most one old-ticket cancel');
  await actions['chat-byok']();
  await flush();
  assert.equal(active.box.value, '', 'in-flight text is not restored as an unsent draft');
  assert.equal(active.html.includes(en[warningKey]), true, 'A handed-off warning survives real destroy and same-target return');
  assert.equal(active.statusText.includes(en[warningKey]), true);
  assert.deepEqual(state.prepares, ['A handed off draft'], 'no automatic prepare replay');
  assert.deepEqual(state.reviews, ['ticket-A'], 'no automatic review replay');
  assert.deepEqual(state.cancels, ['ticket-A'], 'only the leave-triggered cancel is sent');
  review.resolve('LATE A SUCCESS ANSWER MUST NOT SURFACE');
  await flush();
  assert.equal(active.html.includes('LATE A SUCCESS ANSWER MUST NOT SURFACE'), false);
  assert.equal(active.statusText.includes(en[warningKey]), true);
  typeInBox(active, 'A fresh draft');
  await flush();
  cancel.resolve(true);
  await flush();
  assert.equal(active.box.value, 'A fresh draft', 'late cancel handed receipt does not overwrite fresh draft');
  assert.equal(active.statusText.includes(en[warningKey]), true, 'handed-off receipt keeps conservative warning');
  assert.deepEqual(state.prepares, ['A handed off draft']);
  assert.deepEqual(state.reviews, ['ticket-A']);
  assert.deepEqual(state.cancels, ['ticket-A']);
  assert.equal(noSendOrSettings(), true);
});

test('late review failure after return leaves A warning and fresh draft intact without retry', async () => {
  resetFixture();
  const review = deferred();
  const cancel = deferred();
  const state = { prepares: [], reviews: [], cancels: [], ticketA: 'ticket-A', ticketB: 'ticket-B' };
  handler = routeHandler(state, () => review.promise, () => cancel.promise);
  const active = await openPreview('en', handler);
  await flush();
  typeInBox(active, 'A failure timing draft');
  active.button.click();
  await flush();
  assert.deepEqual(state.reviews, ['ticket-A']);
  chat.destroy();
  await actions['chat-byok']();
  await flush();
  assert.equal(active.box.value, '');
  assert.equal(active.statusText.includes(en[warningKey]), true, 'handed-off warning shown before late failure');
  typeInBox(active, 'A draft kept across late failure');
  await flush();
  review.reject({ raw: 'byok_after_handoff' });
  await flush();
  assert.equal(active.box.value, 'A draft kept across late failure');
  assert.equal(active.statusText.includes(en[warningKey]), true, 'late failure never clears or transfers old warning');
  assert.equal(active.html.includes('byok_after_handoff'), false);
  cancel.resolve(false);
  await flush();
  assert.equal(active.box.value, 'A draft kept across late failure', 'pre-handoff receipt clears only warning, not new draft');
  assert.equal(active.statusText.includes(en[warningKey]), false, 'late false receipt proves pre-handoff and clears warning');
  assert.deepEqual(state.prepares, ['A failure timing draft']);
  assert.deepEqual(state.reviews, ['ticket-A']);
  assert.deepEqual(state.cancels, ['ticket-A']);
  assert.equal(noSendOrSettings(), true);
});

test('destroy before any ticket keeps no possible-sent warning and late prepare only cancels its own ticket', async () => {
  resetFixture();
  const prepare = deferred();
  const cancel = deferred();
  const state = { prepares: [], reviews: [], cancels: [], ticketA: 'ticket-A', ticketB: 'ticket-B' };
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
    if (cmd === 'byok_prepare_turn') { state.prepares.push(req.text); return prepare.promise; }
    if (cmd === 'byok_review_turn') { state.reviews.push(req.id); throw new Error('old review must not start'); }
    if (cmd === 'byok_cancel_turn') { state.cancels.push(req.id); return cancel.promise; }
    throw new Error('unexpected bridge call ' + cmd);
  };
  const active = await openPreview('en', handler);
  await flush();
  typeInBox(active, 'A before ticket draft');
  active.button.click();
  await flush();
  assert.deepEqual(state.reviews, []);
  assert.deepEqual(state.cancels, []);
  chat.destroy();
  await flush();
  assert.deepEqual(state.cancels, [], 'pre-ticket destroy has no ticket to cancel');
  await actions['chat-byok']();
  await flush();
  assert.equal(active.box.value, '');
  assert.equal(active.statusText.includes(en[warningKey]), false, 'no possible-sent warning before a ticket exists');
  prepare.resolve('ticket-late');
  await flush();
  assert.deepEqual(state.cancels, ['ticket-late'], 'late prepare ticket is cancelled as cleanup only');
  assert.deepEqual(state.reviews, []);
  assert.equal(active.statusText.includes(en[warningKey]), false);
  assert.equal(active.html.includes('ticket-late'), false);
  assert.deepEqual(state.prepares, ['A before ticket draft']);
  assert.equal(noSendOrSettings(), true);
});

test('cancel receipt timing clears definite pre-handoff and keeps warning for true, rejected or pending cancel', async () => {
  const modes = ['false-before-return', 'false-after-return', 'true-after-return', 'reject-after-return', 'never-settles'];
  for (const mode of modes) {
    resetFixture();
    const review = deferred();
    const cancel = deferred();
    const state = { prepares: [], reviews: [], cancels: [], ticketA: 'ticket-A', ticketB: 'ticket-B' };
    handler = routeHandler(state, () => review.promise, () => cancel.promise);
    const active = await openPreview('en', handler);
    await flush();
    typeInBox(active, `A timing ${mode}`);
    active.button.click();
    await flush();
    chat.destroy();
    await flush();
    if (mode === 'false-before-return') {
      cancel.resolve(false);
      await flush();
      await actions['chat-byok']();
      await flush();
      assert.equal(active.statusText.includes(en[warningKey]), false, `${mode}: definite pre-handoff cancel suppresses warning`);
      assert.equal(active.statusText.includes(en[cancelledKey]), false, `${mode}: no uncertain warning text`);
      review.resolve('OLD ANSWER NOT SHOWN');
      await flush();
      assert.equal(active.html.includes('OLD ANSWER NOT SHOWN'), false);
      assert.equal(active.box.value, '');
    } else {
      await actions['chat-byok']();
      await flush();
      assert.equal(active.statusText.includes(en[warningKey]), true, `${mode}: initial conservative warning`);
      typeInBox(active, `A fresh draft ${mode}`);
      await flush();
      if (mode === 'false-after-return') {
        cancel.resolve(false);
        await flush();
        assert.equal(active.statusText.includes(en[warningKey]), false, `${mode}: late false proves pre-handoff`);
        assert.equal(active.statusText.includes(en[cancelledKey]), false, `${mode}: no leftover uncertain copy`);
      } else if (mode === 'true-after-return') {
        cancel.resolve(true);
        await flush();
        assert.equal(active.statusText.includes(en[warningKey]), true, `${mode}: handed-off keeps warning`);
      } else if (mode === 'reject-after-return') {
        cancel.reject(new Error('cancel rejected'));
        await flush();
        assert.equal(active.statusText.includes(en[warningKey]), true, `${mode}: rejected cancel keeps conservative warning`);
      } else {
        assert.equal(active.statusText.includes(en[warningKey]), true, `${mode}: pending cancel keeps conservative warning`);
      }
      review.resolve('OLD ANSWER NOT SHOWN');
      await flush();
      assert.equal(active.html.includes('OLD ANSWER NOT SHOWN'), false, `${mode}: late reply never renders`);
      assert.equal(active.box.value, `A fresh draft ${mode}`, `${mode}: late reply/cancel does not overwrite draft`);
      assert.equal(state.prepares.length, 1, `${mode}: no automatic resend`);
      assert.equal(state.reviews.length, 1, `${mode}: no automatic re-review`);
    }
    assert.deepEqual(state.cancels, ['ticket-A']);
    assert.equal(noSendOrSettings(), true);
  }
});

test('Settings target switch clears A warning and late A receipts never enter B draft or B warning', async () => {
  resetFixture();
  const reviewA = deferred();
  const cancelA = deferred();
  const reviewB = deferred();
  const state = { prepares: [], reviews: [], cancels: [], ticketA: 'ticket-A', ticketB: 'ticket-B', current: profileA, reviewB };
  handler = routeHandler(state, () => reviewA.promise, () => cancelA.promise, () => state.current);
  const active = await openPreview('en', handler);
  await flush();
  typeInBox(active, 'A draft before switch');
  active.button.click();
  await flush();
  assert.deepEqual(state.reviews, ['ticket-A']);
  chat.destroy();
  await flush();
  state.current = profileB;
  byokChanges.dispatchEvent(new Event('change'));
  await flush();
  await actions['chat-byok']();
  await flush();
  assert.match(active.html, /route-b\.invalid\/v1/);
  assert.equal(active.statusText.includes(en[warningKey]), false, 'A warning never attaches to B');
  assert.equal(active.box.value, '');
  typeInBox(active, 'B draft');
  await flush();
  assert.deepEqual(state.prepares, ['A draft before switch'], 'B is not auto-prepared');
  cancelA.resolve(false);
  reviewA.resolve('OLD A ANSWER MUST NOT SURFACE');
  await flush();
  assert.equal(active.box.value, 'B draft', 'late A receipts never overwrite B draft');
  assert.equal(active.statusText.includes(en[warningKey]), false, 'late A receipts never add A warning to B');
  assert.match(active.html, /route-b\.invalid\/v1/);
  assert.equal(active.html.includes('OLD A ANSWER MUST NOT SURFACE'), false);
  active.button.click();
  await flush();
  assert.deepEqual(state.prepares, ['A draft before switch', 'B draft']);
  assert.deepEqual(state.reviews, ['ticket-A', 'ticket-B']);
  assert.equal(active.statusText.includes(en[warningKey]), false);
  reviewB.resolve('B NEW ANSWER');
  await flush();
  assert.equal(active.html.includes('B NEW ANSWER'), true);
  assert.equal(active.html.includes('OLD A ANSWER MUST NOT SURFACE'), false);
  assert.deepEqual(state.cancels, ['ticket-A']);
  assert.equal(noSendOrSettings(), true);
});

test('repeated same-target navigation keeps warning and explicit local return clears it', async () => {
  resetFixture();
  const review = deferred();
  const cancel = deferred();
  const state = { prepares: [], reviews: [], cancels: [], ticketA: 'ticket-A', ticketB: 'ticket-B' };
  handler = routeHandler(state, () => review.promise, () => cancel.promise);
  const active = await openPreview('en', handler);
  await flush();
  typeInBox(active, 'A repeated navigation draft');
  active.button.click();
  await flush();
  chat.destroy();
  await actions['chat-byok']();
  await flush();
  assert.equal(active.statusText.includes(en[warningKey]), true, 'first return keeps warning');
  chat.destroy();
  await actions['chat-byok']();
  await flush();
  assert.equal(active.statusText.includes(en[warningKey]), true, 'second return keeps warning-only state');
  await actions['chat-local']();
  await flush();
  await actions['chat-byok']();
  await flush();
  assert.equal(active.statusText.includes(en[warningKey]), false, 'explicit local return clears parked warning');
  cancel.resolve(false);
  review.resolve('OLD ANSWER AFTER LOCAL RETURN');
  await flush();
  assert.equal(active.statusText.includes(en[warningKey]), false);
  assert.equal(active.html.includes('OLD ANSWER AFTER LOCAL RETURN'), false);
  assert.equal(active.box.value, '');
  assert.deepEqual(state.prepares, ['A repeated navigation draft']);
  assert.deepEqual(state.reviews, ['ticket-A']);
  assert.deepEqual(state.cancels, ['ticket-A']);
  assert.equal(noSendOrSettings(), true);
});

test('prior uncertain warning survives ticketless busy destroy, repeated return, late prepare cleanup, and target switch', async () => {
  resetFixture();
  const prepare2 = deferred();
  const state = { prepares: [], reviews: [], cancels: [], current: profileA };
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return state.current;
    if (cmd === 'byok_prepare_turn') {
      state.prepares.push(req.text);
      return state.prepares.length === 1 ? 'ticket-A1' : prepare2.promise;
    }
    if (cmd === 'byok_review_turn') {
      state.reviews.push(req.id);
      if (req.id === 'ticket-A1') throw 'byok_after_handoff';
      throw new Error('unexpected early review ' + req.id);
    }
    if (cmd === 'byok_cancel_turn') {
      state.cancels.push(req.id);
      return true;
    }
    throw new Error('unexpected bridge call ' + cmd);
  };
  const active = await openPreview('en', handler);
  await flush();
  typeInBox(active, 'A uncertain draft');
  active.button.click();
  await flush();
  assert.deepEqual(state.reviews, ['ticket-A1']);
  assert.equal(active.statusText.includes(en['chat.turn_discarded']), true, 'first attempt establishes prior uncertain warning');
  assert.equal(active.box.value, 'A uncertain draft');
  typeInBox(active, 'A explicit retry draft');
  active.button.click();
  await flush();
  assert.deepEqual(state.prepares, ['A uncertain draft', 'A explicit retry draft']);
  assert.deepEqual(state.reviews, ['ticket-A1']);
  assert.deepEqual(state.cancels, []);
  chat.destroy();
  await flush();
  assert.deepEqual(state.cancels, [], 'ticketless busy destroy has no ticket to cancel');
  await actions['chat-byok']();
  await flush();
  assert.equal(active.box.value, '', 'in-flight retry text is not restored as an unsent draft');
  assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), true, 'prior uncertain reminder survives ticketless busy destroy and return');
  assert.equal(active.statusText.includes(en['chat.turn_wait']), false);
  chat.destroy();
  await actions['chat-byok']();
  await flush();
  assert.equal(active.box.value, '');
  assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), true, 'prior reminder survives repeated same-target navigation');
  prepare2.resolve('ticket-late');
  await flush();
  assert.deepEqual(state.cancels, ['ticket-late'], 'late prepare ticket is cancelled as cleanup only');
  assert.deepEqual(state.prepares, ['A uncertain draft', 'A explicit retry draft']);
  assert.deepEqual(state.reviews, ['ticket-A1']);
  assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), true, 'late prepare cleanup keeps prior reminder');
  assert.equal(active.box.value, '');
  state.current = profileB;
  byokChanges.dispatchEvent(new Event('change'));
  await flush();
  await actions['chat-byok']();
  await flush();
  assert.match(active.html, /route-b\.invalid\/v1/);
  assert.equal(active.box.value, '');
  assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), false, 'prior reminder never crosses to target B');
  assert.equal(active.statusText.includes(en[warningKey]), false);
  typeInBox(active, 'B clean draft');
  await flush();
  assert.equal(active.box.value, 'B clean draft');
  assert.deepEqual(state.prepares, ['A uncertain draft', 'A explicit retry draft'], 'no automatic prepare retry on B');
  assert.deepEqual(state.reviews, ['ticket-A1'], 'no automatic review retry on B');
  assert.deepEqual(state.cancels, ['ticket-late']);
  assert.equal(noSendOrSettings(), true);
});

test('ticket retry exact pre-handoff cancel false clears current risk but keeps prior warning before and after return', async () => {
  for (const prior of [false, true]) {
    for (const mode of ['before-return', 'after-return']) {
      resetFixture();
      const review2 = deferred();
      const cancel = deferred();
      let prepareCount = 0;
      const state = { prepares: [], reviews: [], cancels: [] };
      handler = async (cmd, req) => {
        if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
        if (cmd === 'byok_prepare_turn') {
          state.prepares.push(req.text);
          prepareCount += 1;
          if (prior && prepareCount === 1) return 'ticket-prior';
          return 'ticket-retry';
        }
        if (cmd === 'byok_review_turn') {
          state.reviews.push(req.id);
          if (req.id === 'ticket-prior') throw 'byok_after_handoff';
          if (req.id === 'ticket-retry') return review2.promise;
          throw new Error('unexpected review ' + req.id);
        }
        if (cmd === 'byok_cancel_turn') {
          state.cancels.push(req.id);
          return cancel.promise;
        }
        throw new Error('unexpected bridge call ' + cmd);
      };
      const active = await openPreview('en', handler);
      await flush();
      if (prior) {
        typeInBox(active, 'prior uncertain draft');
        active.button.click();
        await flush();
        assert.deepEqual(state.reviews, ['ticket-prior']);
        assert.equal(active.statusText.includes(en['chat.turn_discarded']), true, 'prior warning established');
      }
      typeInBox(active, 'retry ticket draft');
      active.button.click();
      await flush();
      assert.equal(state.reviews.at(-1), 'ticket-retry');
      assert.deepEqual(state.cancels, []);
      chat.destroy();
      await flush();
      assert.deepEqual(state.cancels, ['ticket-retry']);
      if (mode === 'before-return') {
        cancel.resolve(false);
        await flush();
        await actions['chat-byok']();
        await flush();
        assert.equal(active.box.value, '');
        if (prior) {
          assert.equal(active.statusText.includes(en[cancelledKey]), true, 'prior reminder remains after definite pre-handoff cancel before return');
          assert.equal(active.statusText.includes(en[warningKey]), false, 'current ticket risk cleared before return');
        } else {
          assert.equal(active.statusText.includes(en[warningKey]), false, 'no false ticket warning without prior');
          assert.equal(active.statusText.includes(en[cancelledKey]), false, 'no false prior warning without prior');
          assert.equal(active.statusText.trim(), '');
        }
      } else {
        await actions['chat-byok']();
        await flush();
        assert.equal(active.box.value, '');
        assert.equal(active.statusText.includes(en[warningKey]), true, 'conservative current warning before late false receipt');
        if (prior) assert.equal(active.statusText.includes(en[cancelledKey]), false, 'prior dedicated copy not shown before receipt');
        typeInBox(active, 'fresh draft during cancel');
        await flush();
        cancel.resolve(false);
        await flush();
        if (prior) {
          assert.equal(active.statusText.includes(en[cancelledKey]), true, 'prior reminder remains after definite pre-handoff cancel after return');
          assert.equal(active.statusText.includes(en[warningKey]), false, 'current risk cleared after return');
        } else {
          assert.equal(active.statusText.includes(en[warningKey]), false, 'no false ticket warning without prior after return');
          assert.equal(active.statusText.includes(en[cancelledKey]), false, 'no false prior warning without prior after return');
          assert.equal(active.statusText.trim(), '');
        }
        assert.equal(active.box.value, 'fresh draft during cancel', 'definite cancel keeps fresh draft');
      }
      review2.resolve('LATE RETRY ANSWER MUST NOT SURFACE');
      await flush();
      assert.equal(active.html.includes('LATE RETRY ANSWER MUST NOT SURFACE'), false);
      if (prior) assert.equal(active.statusText.includes(en[cancelledKey]), true, 'late old reply preserves prior reminder');
      else assert.equal(active.statusText.includes(en[warningKey]), false, 'late old reply never adds warning');
      assert.equal(state.prepares.length, prior ? 2 : 1);
      assert.equal(state.reviews.length, prior ? 2 : 1);
      assert.deepEqual(state.cancels, ['ticket-retry']);
      assert.equal(noSendOrSettings(), true);
    }
  }
});

test('matched ticket cancel rejecting byok_stale keeps the conservative warning before and after return', async () => {
  for (const mode of ['reject-before-return', 'reject-after-return']) {
    resetFixture();
    const review = deferred();
    const cancel = deferred();
    const state = { prepares: [], reviews: [], cancels: [] };
    handler = async (cmd, req) => {
      if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
      if (cmd === 'byok_prepare_turn') { state.prepares.push(req.text); return 'ticket-stale-cancel'; }
      if (cmd === 'byok_review_turn') { state.reviews.push(req.id); return review.promise; }
      if (cmd === 'byok_cancel_turn') { state.cancels.push(req.id); return cancel.promise; }
      throw new Error('unexpected bridge call ' + cmd);
    };
    const active = await openPreview('en', handler);
    await flush();
    typeInBox(active, 'stale cancel draft');
    active.button.click();
    await flush();
    assert.deepEqual(state.reviews, ['ticket-stale-cancel']);
    chat.destroy();
    await flush();
    assert.deepEqual(state.cancels, ['ticket-stale-cancel']);
    if (mode === 'reject-before-return') {
      cancel.reject('byok_stale');
      await flush();
      await actions['chat-byok']();
      await flush();
    } else {
      await actions['chat-byok']();
      await flush();
      assert.equal(active.statusText.includes(en[warningKey]), true, 'conservative warning before cancel rejection');
      cancel.reject('byok_stale');
      await flush();
    }
    assert.equal(active.box.value, '');
    assert.equal(active.statusText.includes(en[warningKey]), true, `${mode}: byok_stale cancel rejection keeps conservative warning`);
    assert.equal(active.statusText.includes(en[cancelledKey]), false, `${mode}: not treated as pre-handoff cancellation`);
    assert.equal(active.statusText.includes(en['chat.turn_cancelled']), false, `${mode}: no cancelled copy`);
    assert.equal(active.statusText.includes(en['chat.turn_not_sent']), false, `${mode}: not treated as not sent`);
    review.resolve('LATE STALE REVIEW ANSWER MUST NOT SURFACE');
    await flush();
    assert.equal(active.html.includes('LATE STALE REVIEW ANSWER MUST NOT SURFACE'), false);
    assert.equal(active.statusText.includes(en[warningKey]), true, `${mode}: late reply cannot clear warning`);
    assert.deepEqual(state.prepares, ['stale cancel draft']);
    assert.deepEqual(state.reviews, ['ticket-stale-cancel']);
    assert.deepEqual(state.cancels, ['ticket-stale-cancel']);
    assert.equal(noSendOrSettings(), true);
  }
});

test('old A cancel and review receipts released after B explicit Review starts do not affect B reminder draft or result', async () => {
  for (const oldCancel of [false, true]) {
    resetFixture();
    const reviewA = deferred();
    const cancelA = deferred();
    const reviewB = deferred();
    const state = { prepares: [], reviews: [], cancels: [], current: profileA };
    handler = async (cmd, req) => {
      if (cmd === 'byok_get' || cmd === 'byok_check_target') return state.current;
      if (cmd === 'byok_prepare_turn') {
        state.prepares.push(req.text);
        return req.text === 'A old draft' ? 'ticket-A' : 'ticket-B';
      }
      if (cmd === 'byok_review_turn') {
        state.reviews.push(req.id);
        if (req.id === 'ticket-A') return reviewA.promise;
        if (req.id === 'ticket-B') return reviewB.promise;
        throw new Error('unexpected review ' + req.id);
      }
      if (cmd === 'byok_cancel_turn') {
        state.cancels.push(req.id);
        if (req.id === 'ticket-A') return cancelA.promise;
        return false;
      }
      throw new Error('unexpected bridge call ' + cmd);
    };
    const active = await openPreview('en', handler);
    await flush();
    typeInBox(active, 'A old draft');
    active.button.click();
    await flush();
    assert.deepEqual(state.reviews, ['ticket-A']);
    chat.destroy();
    await flush();
    assert.deepEqual(state.cancels, ['ticket-A']);
    state.current = profileB;
    byokChanges.dispatchEvent(new Event('change'));
    await flush();
    await actions['chat-byok']();
    await flush();
    assert.match(active.html, /route-b\.invalid\/v1/);
    assert.equal(active.statusText.includes(en[warningKey]), false, 'A warning does not attach to B preview');
    typeInBox(active, 'B explicit draft');
    await flush();
    assert.deepEqual(state.prepares, ['A old draft'], 'B explicit Review has not started yet');
    active.button.click();
    await flush();
    assert.deepEqual(state.prepares, ['A old draft', 'B explicit draft']);
    assert.deepEqual(state.reviews, ['ticket-A', 'ticket-B'], 'B explicit Review is pending before old A receipts release');
    assert.equal(active.statusText.includes(en['chat.turn_wait']), true, 'B waiting status is active before old A receipts release');
    assert.equal(active.box.value, 'B explicit draft');
    const beforeRelease = calls.length;
    cancelA.resolve(oldCancel);
    reviewA.resolve('OLD A ANSWER MUST NOT SURFACE');
    await flush();
    assert.equal(calls.length, beforeRelease, 'old A receipts trigger no extra bridge calls');
    assert.equal(active.statusText.includes(en['chat.turn_wait']), true, 'old A receipt does not clear B waiting status');
    assert.equal(active.statusText.includes(en[warningKey]), false, 'A stop warning never attaches to B');
    assert.equal(active.statusText.includes(en[cancelledKey]), false, 'A cancelled-after-uncertain never attaches to B');
    assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), false, 'A prior warning never attaches to B');
    assert.equal(active.statusText.includes(en['chat.turn_cancelled']), false);
    assert.equal(active.statusText.includes(en['chat.turn_not_sent']), false);
    assert.equal(active.box.value, 'B explicit draft', 'old A receipts do not overwrite B draft');
    assert.equal(active.html.includes('OLD A ANSWER MUST NOT SURFACE'), false);
    assert.match(active.html, /route-b\.invalid\/v1/);
    assert.deepEqual(state.prepares, ['A old draft', 'B explicit draft']);
    assert.deepEqual(state.reviews, ['ticket-A', 'ticket-B']);
    assert.deepEqual(state.cancels, ['ticket-A']);
    reviewB.resolve('B NEW RESULT');
    await flush();
    assert.equal(active.html.includes('B NEW RESULT'), true);
    assert.equal(active.html.includes('OLD A ANSWER MUST NOT SURFACE'), false);
    assert.equal(active.statusText.includes(en[warningKey]), false);
    assert.equal(active.statusText.includes(en[cancelledKey]), false);
    assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), false);
    assert.equal(state.prepares.length, 2);
    assert.equal(state.reviews.length, 2);
    assert.deepEqual(state.cancels, ['ticket-A']);
    assert.equal(noSendOrSettings(), true);
    const after = calls.length;
    await flush();
    assert.equal(calls.length, after, 'no automatic retry after B result');
  }
});

function installPreviewView() {
  const view = fakeEl();
  let html = '';
  let box = null;
  let button = null;
  let previewButton = null;
  let status = null;
  let statusWrites = 0;
  Object.defineProperty(view, 'innerHTML', {
    get: () => html,
    set: (value) => {
      html = String(value);
      box = html.includes('id="byok-text"') ? new EventTarget() : null;
      if (box) compose.watchInput(box, () => {});
      if (html.includes('id="byok-review"')) {
        const self = new EventTarget();
        self.click = () => self.dispatchEvent(new Event('click'));
        button = self;
      } else button = null;
      if (html.includes('id="byok-round-preview"')) {
        const self = new EventTarget();
        self.click = () => self.dispatchEvent(new Event('click'));
        previewButton = self;
      } else previewButton = null;
      const match = html.match(/<p\b[^>]*\bdata-byok-turn-status="turn"[^>]*>([\s\S]*?)<\/p>/);
      status = null;
      if (match) {
        let value = decodeHtml(match[1]);
        status = {
          tagName: 'P', id: '',
          attributes: { role: 'status', 'data-byok-turn-status': 'turn' },
          get textContent() { return value; },
          set textContent(next) { statusWrites += 1; value = String(next); },
          getAttribute(k) { return Object.prototype.hasOwnProperty.call(this.attributes, k) ? this.attributes[k] : null; },
          setAttribute(k, v) { this.attributes[k] = String(v); },
        };
      }
    },
  });
  view.querySelector = (sel) => {
    if (sel === '[data-byok-turn-status="turn"]' || sel === '[data-byok-turn-status]') return status;
    if (sel === '#byok-review') return button;
    if (sel === '#byok-text') return box;
    if (sel === '#byok-round-preview') return previewButton;
    return null;
  };
  view.contains = (node) => Boolean(node && (node === box || node === button || node === previewButton || node === status));
  document.querySelector = (sel) => ({
    '[data-view=chat]': view,
    '#byok-text': box,
    '#byok-review': button,
    '#byok-round-preview': previewButton,
  })[sel] || null;
  return {
    view,
    get html() { return html; },
    get box() { return box; },
    get button() { return button; },
    get previewButton() { return previewButton; },
    get status() { return status; },
    get statusText() { return status?.textContent || ''; },
    get statusWrites() { return statusWrites; },
  };
}

function assertLocalUntouched(context) {
  assert.equal(chat.draftText(), localDraft, `${context}: local draft untouched`);
  assert.deepEqual(S.chat.messages,
    [{ role: 'user', content: 'LOCAL-HISTORY-MUST-STAY-OUTSIDE', done: true }],
    `${context}: local history untouched`);
}

async function openPreviewView(lang, nextHandler) {
  handler = nextHandler;
  i18n.setLanguage(lang);
  const active = installPreviewView();
  await actions['chat-local']();
  await actions['chat-byok']();
  await flush();
  return active;
}

function delayedOldCancelHandler(state, oldReview, oldCancel, newReview) {
  return async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
    if (cmd === 'byok_prepare_turn') {
      state.prepares.push(req.text);
      if (state.tickets) return state.tickets[state.prepares.length - 1];
      return state.prepares.length === 1 ? 'ticket-A1' : 'ticket-B';
    }
    if (cmd === 'byok_review_turn') {
      state.reviews.push(req.id);
      if (req.id === 'ticket-A1') return oldReview.promise;
      if (req.id === 'ticket-B') return newReview.promise;
      throw new Error('unexpected ticket ' + req.id);
    }
    if (cmd === 'byok_cancel_turn') {
      state.cancels.push(req.id);
      if (req.id === 'ticket-A1') return oldCancel.promise;
      return false;
    }
    throw new Error('unexpected bridge call ' + cmd);
  };
}

// Synthetic controllable-bridge frontend ordering, not a real-machine reproduction:
// before the native confirmation modal opens, only the code path allows the new Review
// to wait on the version read while the old pre-handoff cancel takes effect first; this
// ordering is not device-verified.
test('late pre-handoff cancel false during new Review waiting version clears only old prior reminder and preserves wait draft snapshot', async () => {
  resetFixture();
  const oldReview = deferred();
  const oldCancel = deferred();
  const newReview = deferred();
  const state = { prepares: [], reviews: [], cancels: [] };
  handler = delayedOldCancelHandler(state, oldReview, oldCancel, newReview);
  const bridge = window.__TAURI__.core;
  const originalInvoke = bridge.invoke;
  const versionGate = deferred();
  let versionReads = 0;
  bridge.invoke = async (cmd, args) => {
    if (cmd === 'byok_get_turn_version') {
      versionReads += 1;
      if (versionReads === 2) await versionGate.promise;
    }
    return originalInvoke(cmd, args);
  };
  try {
    const active = await openPreviewView('en', handler);
    typeInBox(active, 'A draft');
    active.button.click();
    await flush();
    assert.deepEqual(state.reviews, ['ticket-A1']);
    chat.destroy();
    await flush();
    assert.deepEqual(state.cancels, ['ticket-A1']);
    await actions['chat-byok']();
    await flush();
    assert.equal(active.box.value, '');
    assert.equal(active.statusText.includes(en[warningKey]), true, 'returned empty box starts with conservative warning');
    typeInBox(active, 'rewritten draft');
    assert.equal(active.statusText.includes(en[warningKey]), true);
    typeInBox(active, '');
    assert.equal(active.box.value, '');
    assert.equal(active.statusText.includes(en[warningKey]), true, 'warning stays after clearing box');
    typeInBox(active, 'final rewritten draft');
    assert.equal(active.statusText.includes(en[warningKey]), true);
    active.previewButton.click();
    await flush();
    assert.equal(active.html.includes('id="byok-round-preview-text"'), true, 'preview present before explicit reconfirm');
    assert.equal(active.html.includes('final rewritten draft'), true);
    assert.equal(active.statusText.includes(en[warningKey]), true, 'preview keeps warning');
    active.button.click();
    await flush();
    assert.equal(active.statusText.includes(en['chat.turn_wait']), true, 'new Review waits for version');
    assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), true, 'prior reminder shown while waiting');
    assert.deepEqual(state.reviews, ['ticket-A1']);
    assert.equal(state.prepares.length, 1);
    const waitingBox = active.box;
    const waitingStatus = active.status;
    const writesBeforeOld = active.statusWrites;
    const callsBeforeOld = calls.length;
    const oldObserved = oldCancel.promise.then(() => 'resolve', () => 'reject');
    oldCancel.resolve(false);
    assert.equal(await oldObserved, 'resolve');
    await flush();
    assert.equal(active.status, waitingStatus, 'old false updates the existing status node');
    assert.ok(active.statusWrites > writesBeforeOld, 'old false callback actually processed');
    assert.equal(calls.length, callsBeforeOld, 'old false receipt makes no bridge calls');
    assert.equal(active.statusText.includes(en['chat.turn_wait']), true, 'exact old false keeps new wait status');
    assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), false, 'exact old false clears stale prior reminder during wait');
    assert.equal(active.statusText.includes(en[warningKey]), false);
    assert.equal(active.statusText.includes(en[cancelledKey]), false);
    assert.equal(active.box, waitingBox, 'status update does not replace active busy textarea');
    assert.equal(active.box.value, 'final rewritten draft');
    assert.equal(active.html.includes('id="byok-round-preview-text"'), true, 'snapshot preview remains in busy page');
    assert.deepEqual(state.reviews, ['ticket-A1']);
    assert.equal(state.prepares.length, 1);
    assert.deepEqual(state.cancels, ['ticket-A1']);
    versionGate.resolve();
    await flush();
    assert.equal(versionReads, 2, 'exactly two version reads after waiting gate');
    assert.equal(calls.length, callsBeforeOld + 3, 'gated version read plus fresh prepare and review only');
    assert.deepEqual(state.prepares, ['A draft', 'final rewritten draft']);
    assert.deepEqual(state.reviews, ['ticket-A1', 'ticket-B']);
    assert.equal(active.statusText.includes(en['chat.turn_wait']), true);
    assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), false, 'fresh ticket wait has no old prior reminder');
    assert.equal(active.box.value, 'final rewritten draft');
    newReview.resolve('NEW REVIEW ANSWER');
    await flush();
    assert.equal(active.html.includes('NEW REVIEW ANSWER'), true);
    assert.equal(active.box.value, '');
    assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), false);
    const callsBeforeOldReview = calls.length;
    const oldReviewObserved = oldReview.promise.then(() => 'resolve', () => 'reject');
    oldReview.resolve('OLD REVIEW ANSWER MUST NOT SURFACE');
    assert.equal(await oldReviewObserved, 'resolve');
    await flush();
    assert.equal(active.html.includes('OLD REVIEW ANSWER MUST NOT SURFACE'), false);
    assert.equal(calls.length, callsBeforeOldReview, 'old review settlement makes no bridge calls');
    assert.deepEqual(state.prepares, ['A draft', 'final rewritten draft']);
    assert.deepEqual(state.reviews, ['ticket-A1', 'ticket-B']);
    assert.deepEqual(state.cancels, ['ticket-A1']);
    assert.equal(active.box.value, '');
    assert.equal(noSendOrSettings(), true);
    const finalCalls = calls.length;
    await flush(12);
    assert.equal(calls.length, finalCalls, 'no extra calls after all callbacks settle');
    assertLocalUntouched('test11');
  } finally {
    bridge.invoke = originalInvoke;
  }
});

// Synthetic controllable-bridge test, not a real-machine reproduction: only delivery of the
// old cancel receipt is delayed until after the new ticket is ready. The old pre-handoff
// cancel must take effect before the new version is read; this does not claim cancellation
// succeeds after the new ticket. Before the native confirmation modal opens, only the code
// path allows this ordering; not device-verified.
test('synthetic controlled ordering: old pre-handoff false delivered after new ticket ready clears only prior reminder', async () => {
  resetFixture();
  const oldReview = deferred();
  const oldCancel = deferred();
  const newReview = deferred();
  const state = { prepares: [], reviews: [], cancels: [] };
  handler = delayedOldCancelHandler(state, oldReview, oldCancel, newReview);
  const active = await openPreviewView('en', handler);
  typeInBox(active, 'A draft');
  active.button.click();
  await flush();
  chat.destroy();
  await flush();
  assert.deepEqual(state.cancels, ['ticket-A1']);
  await actions['chat-byok']();
  await flush();
  assert.equal(active.statusText.includes(en[warningKey]), true);
  typeInBox(active, 'synthetic new draft');
  typeInBox(active, '');
  typeInBox(active, 'synthetic final draft');
  active.previewButton.click();
  await flush();
  active.button.click();
  await flush();
  assert.deepEqual(state.prepares, ['A draft', 'synthetic final draft']);
  assert.deepEqual(state.reviews, ['ticket-A1', 'ticket-B']);
  assert.equal(active.statusText.includes(en['chat.turn_wait']), true);
  assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), true);
  const pendingBox = active.box;
  const pendingStatus = active.status;
  const writesBeforeOld = active.statusWrites;
  const callsBeforeOld = calls.length;
  const oldObserved = oldCancel.promise.then(() => 'resolve', () => 'reject');
  oldCancel.resolve(false);
  assert.equal(await oldObserved, 'resolve');
  await flush();
  assert.equal(active.status, pendingStatus, 'late old false updates existing status node');
  assert.ok(active.statusWrites > writesBeforeOld, 'late old false callback actually processed');
  assert.equal(calls.length, callsBeforeOld, 'late old false makes no bridge calls');
  assert.equal(active.statusText.includes(en['chat.turn_wait']), true, 'ticket-ready wait survives late old false');
  assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), false, 'late old false clears stale prior reminder after ticket ready');
  assert.equal(active.box, pendingBox);
  assert.equal(active.box.value, 'synthetic final draft');
  assert.equal(active.html.includes('id="byok-round-preview-text"'), true);
  assert.deepEqual(state.prepares, ['A draft', 'synthetic final draft']);
  assert.deepEqual(state.reviews, ['ticket-A1', 'ticket-B']);
  assert.deepEqual(state.cancels, ['ticket-A1']);
  const callsBeforeOldReview = calls.length;
  const oldReviewObserved = oldReview.promise.then(() => 'resolve', () => 'reject');
  oldReview.resolve('OLD SYNTHETIC ANSWER MUST NOT SURFACE');
  assert.equal(await oldReviewObserved, 'resolve');
  await flush();
  assert.equal(active.html.includes('OLD SYNTHETIC ANSWER MUST NOT SURFACE'), false);
  assert.equal(calls.length, callsBeforeOldReview);
  newReview.resolve('SYNTHETIC NEW ANSWER');
  await flush();
  assert.equal(active.html.includes('SYNTHETIC NEW ANSWER'), true);
  assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), false);
  assert.equal(noSendOrSettings(), true);
  const finalCalls = calls.length;
  await flush(12);
  assert.equal(calls.length, finalCalls, 'no extra calls after all callbacks settle');
  assertLocalUntouched('test12');
});

// Synthetic controllable-bridge frontend ordering, not a real-machine reproduction:
// before the native confirmation modal opens, only the code path allows the new Review
// to wait on the version read while the old pre-handoff cancel takes effect first; this
// ordering is not device-verified.
test('old cancel false never erases a genuine earlier uncertain reminder on a new same-target Review', async () => {
  resetFixture();
  const oldReview = deferred();
  const oldCancel = deferred();
  const newReview = deferred();
  const state = { prepares: [], reviews: [], cancels: [], tickets: ['ticket-0', 'ticket-A1', 'ticket-B'] };
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
    if (cmd === 'byok_prepare_turn') {
      state.prepares.push(req.text);
      return state.tickets[state.prepares.length - 1];
    }
    if (cmd === 'byok_review_turn') {
      state.reviews.push(req.id);
      if (req.id === 'ticket-0') throw 'byok_after_handoff';
      if (req.id === 'ticket-A1') return oldReview.promise;
      if (req.id === 'ticket-B') return newReview.promise;
      throw new Error('unexpected ticket ' + req.id);
    }
    if (cmd === 'byok_cancel_turn') {
      state.cancels.push(req.id);
      if (req.id === 'ticket-A1') return oldCancel.promise;
      return false;
    }
    throw new Error('unexpected bridge call ' + cmd);
  };
  const bridge = window.__TAURI__.core;
  const originalInvoke = bridge.invoke;
  const versionGate = deferred();
  let versionReads = 0;
  bridge.invoke = async (cmd, args) => {
    if (cmd === 'byok_get_turn_version') {
      versionReads += 1;
      if (versionReads === 3) await versionGate.promise;
    }
    return originalInvoke(cmd, args);
  };
  try {
    const active = await openPreviewView('en', handler);
    typeInBox(active, 'earlier uncertain draft');
    active.button.click();
    await flush();
    assert.equal(active.statusText.includes(en['chat.turn_discarded']), true);
    typeInBox(active, 'retry A draft');
    active.button.click();
    await flush();
    assert.deepEqual(state.reviews, ['ticket-0', 'ticket-A1']);
    chat.destroy();
    await flush();
    await actions['chat-byok']();
    await flush();
    assert.equal(active.statusText.includes(en[warningKey]), true);
    typeInBox(active, 'earlier-preserving final draft');
    active.previewButton.click();
    await flush();
    active.button.click();
    await flush();
    assert.equal(active.statusText.includes(en['chat.turn_wait']), true);
    assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), true);
    const pendingBox = active.box;
    const pendingStatus = active.status;
    const callsBeforeOld = calls.length;
    const oldObserved = oldCancel.promise.then(() => 'resolve', () => 'reject');
    oldCancel.resolve(false);
    assert.equal(await oldObserved, 'resolve');
    await flush();
    assert.equal(active.status, pendingStatus, 'old false keeps existing status node');
    assert.equal(calls.length, callsBeforeOld, 'old false makes no bridge calls');
    assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), true, 'earlier real uncertainty remains after old attempt cancellation');
    assert.equal(active.statusText.includes(en['chat.turn_wait']), true);
    assert.equal(active.statusText.includes(en[warningKey]), false);
    assert.equal(active.box, pendingBox);
    assert.equal(active.box.value, 'earlier-preserving final draft');
    const callsBeforeOldReview = calls.length;
    const oldReviewObserved = oldReview.promise.then(() => 'resolve', () => 'reject');
    oldReview.resolve('OLD EARLIER REVIEW ANSWER MUST NOT SURFACE');
    assert.equal(await oldReviewObserved, 'resolve');
    await flush();
    assert.equal(active.html.includes('OLD EARLIER REVIEW ANSWER MUST NOT SURFACE'), false);
    assert.equal(active.box, pendingBox);
    assert.equal(calls.length, callsBeforeOldReview, 'old review settlement makes no bridge calls');
    assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), true);
    versionGate.resolve();
    await flush();
    assert.equal(versionReads, 3, 'exactly three version reads after waiting gate');
    assert.equal(calls.length, callsBeforeOld + 3, 'gated version read plus fresh prepare and review only');
    assert.deepEqual(state.reviews, ['ticket-0', 'ticket-A1', 'ticket-B']);
    assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), true, 'earlier reminder remains while fresh ticket waits');
    newReview.resolve('EARLIER PRESERVED NEW ANSWER');
    await flush();
    assert.equal(active.html.includes('EARLIER PRESERVED NEW ANSWER'), true);
    assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), false);
    assert.deepEqual(state.prepares, ['earlier uncertain draft', 'retry A draft', 'earlier-preserving final draft']);
    assert.deepEqual(state.cancels, ['ticket-A1']);
    assert.equal(noSendOrSettings(), true);
    const finalCalls = calls.length;
    await flush(12);
    assert.equal(calls.length, finalCalls, 'no extra calls after all callbacks settle');
    assertLocalUntouched('test13');
  } finally {
    bridge.invoke = originalInvoke;
  }
});

// Synthetic controllable-bridge test, not a real-machine reproduction: only delivery of the
// old cancel receipt is delayed until after the newer post-ticket failure. The old
// pre-handoff cancel must take effect before the new version is read; this does not claim
// cancellation succeeds after the new ticket. Before the native confirmation modal opens,
// only the code path allows this ordering; not device-verified.
test('old cancel false arriving after a newer post-ticket failure cannot erase that newer uncertainty', async () => {
  resetFixture();
  const oldReview = deferred();
  const oldCancel = deferred();
  const newReview = deferred();
  const state = { prepares: [], reviews: [], cancels: [], tickets: ['ticket-A1', 'ticket-B', 'ticket-C'] };
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
    if (cmd === 'byok_prepare_turn') {
      state.prepares.push(req.text);
      return state.tickets[state.prepares.length - 1];
    }
    if (cmd === 'byok_review_turn') {
      state.reviews.push(req.id);
      if (req.id === 'ticket-A1') return oldReview.promise;
      if (req.id === 'ticket-B') throw 'byok_after_handoff';
      if (req.id === 'ticket-C') return newReview.promise;
      throw new Error('unexpected ticket ' + req.id);
    }
    if (cmd === 'byok_cancel_turn') {
      state.cancels.push(req.id);
      if (req.id === 'ticket-A1') return oldCancel.promise;
      return false;
    }
    throw new Error('unexpected bridge call ' + cmd);
  };
  const active = await openPreviewView('en', handler);
  typeInBox(active, 'A old draft');
  active.button.click();
  await flush();
  chat.destroy();
  await flush();
  await actions['chat-byok']();
  await flush();
  assert.equal(active.statusText.includes(en[warningKey]), true);
  typeInBox(active, 'newer failure draft');
  active.previewButton.click();
  await flush();
  active.button.click();
  await flush();
  assert.deepEqual(state.reviews, ['ticket-A1', 'ticket-B']);
  assert.equal(active.statusText.includes(en['chat.turn_discarded']), true, 'newer post-ticket outcome is uncertain');
  assert.equal(active.box.value, 'newer failure draft');
  const failureBox = active.box;
  const failureStatus = active.status;
  const callsBeforeOld = calls.length;
  const oldObserved = oldCancel.promise.then(() => 'resolve', () => 'reject');
  oldCancel.resolve(false);
  assert.equal(await oldObserved, 'resolve');
  await flush();
  assert.equal(active.status, failureStatus, 'late old false keeps existing status node');
  assert.equal(calls.length, callsBeforeOld, 'late old false makes no bridge calls');
  assert.equal(active.box, failureBox);
  assert.equal(active.statusText.includes(en['chat.turn_discarded']), true, 'late old false cannot erase newer uncertainty');
  assert.equal(active.box.value, 'newer failure draft');
  active.button.click();
  await flush();
  assert.deepEqual(state.prepares, ['A old draft', 'newer failure draft', 'newer failure draft']);
  assert.deepEqual(state.reviews, ['ticket-A1', 'ticket-B', 'ticket-C']);
  assert.equal(active.statusText.includes(en['chat.turn_wait']), true);
  assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), true, 'newer uncertainty remains prior to next attempt');
  assert.equal(active.box.value, 'newer failure draft');
  const callsBeforeOldReview = calls.length;
  const oldReviewObserved = oldReview.promise.then(() => 'resolve', () => 'reject');
  oldReview.resolve('OLD A ANSWER MUST NOT SURFACE');
  assert.equal(await oldReviewObserved, 'resolve');
  await flush();
  assert.equal(active.html.includes('OLD A ANSWER MUST NOT SURFACE'), false);
  assert.equal(active.box.value, 'newer failure draft');
  assert.equal(calls.length, callsBeforeOldReview, 'old review settlement makes no bridge calls');
  newReview.resolve('NEWER PRESERVED ANSWER');
  await flush();
  assert.equal(active.html.includes('NEWER PRESERVED ANSWER'), true);
  assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), false);
  assert.deepEqual(state.cancels, ['ticket-A1']);
  assert.equal(noSendOrSettings(), true);
  const finalCalls = calls.length;
  await flush(12);
  assert.equal(calls.length, finalCalls, 'no extra calls after all callbacks settle');
  assertLocalUntouched('test14');
});

// Synthetic controllable-bridge frontend regression, not a real-machine reproduction:
// two same-target ticket leaves create two independent pending tokens. Receipt order is
// driven by test deferreds; this is not a claim about native modal or IPC timing.
test('multiple same-target leaves keep separate tokens and out-of-order receipts clear only their own', async () => {
  for (const mode of ['oldest-first-both-false', 'latest-first-both-false', 'oldest-false-new-unknown', 'latest-false-old-unknown', 'oldest-unknown-new-false']) {
    resetFixture();
    const review1 = deferred();
    const review2 = deferred();
    const cancel1 = deferred();
    const cancel2 = deferred();
    const state = { prepares: [], reviews: [], cancels: [] };
    handler = async (cmd, req) => {
      if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
      if (cmd === 'byok_prepare_turn') {
        state.prepares.push(req.text);
        return state.prepares.length === 1 ? 'ticket-1' : 'ticket-2';
      }
      if (cmd === 'byok_review_turn') {
        state.reviews.push(req.id);
        if (req.id === 'ticket-1') return review1.promise;
        if (req.id === 'ticket-2') return review2.promise;
        throw new Error('unexpected review ' + req.id);
      }
      if (cmd === 'byok_cancel_turn') {
        state.cancels.push(req.id);
        if (req.id === 'ticket-1') return cancel1.promise;
        if (req.id === 'ticket-2') return cancel2.promise;
        throw new Error('unexpected cancel ' + req.id);
      }
      throw new Error('unexpected bridge call ' + cmd);
    };
    const active = await openPreviewView('en', handler);
    typeInBox(active, 'first draft');
    active.button.click();
    await flush();
    assert.deepEqual(state.reviews, ['ticket-1']);
    chat.destroy();
    await flush();
    assert.deepEqual(state.cancels, ['ticket-1']);
    await actions['chat-byok']();
    await flush();
    assert.equal(active.statusText.includes(en[warningKey]), true);
    typeInBox(active, 'second draft');
    active.button.click();
    await flush();
    assert.deepEqual(state.prepares, ['first draft', 'second draft']);
    assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2']);
    chat.destroy();
    await flush();
    assert.deepEqual(state.cancels, ['ticket-1', 'ticket-2']);
    await actions['chat-byok']();
    await flush();
    typeInBox(active, 'fresh draft before receipts');
    assert.equal(active.statusText, en[warningKey], `${mode}: two leaves show current possible-send warning before receipts`);
    const box = active.box;
    const statusNode = active.status;
    const callsBefore = calls.length;
    if (mode === 'oldest-unknown-new-false') {
      cancel1.resolve(true);
      await flush();
      assert.equal(active.status, statusNode);
      assert.equal(active.statusText.includes(en[warningKey]), true, `${mode}: non-false older receipt keeps warning`);
      assert.equal(calls.length, callsBefore);
      cancel2.resolve(false);
      await flush();
      assert.equal(active.status, statusNode);
      assert.equal(active.statusText.includes(en[cancelledKey]), true, `${mode}: false newer receipt leaves unknown earlier warning`);
      assert.equal(active.statusText.includes(en[warningKey]), false);
      assert.equal(calls.length, callsBefore);
    } else if (mode === 'oldest-first-both-false' || mode === 'oldest-false-new-unknown') {
      cancel1.resolve(false);
      await flush();
      assert.equal(active.status, statusNode);
      assert.equal(active.statusText.includes(en[warningKey]), true, `${mode}: newer token warning remains`);
      assert.equal(calls.length, callsBefore);
      if (mode === 'oldest-first-both-false') {
        cancel2.resolve(false);
        await flush();
        assert.equal(active.status, statusNode);
        assert.equal(active.statusText.trim(), '', `${mode}: all exact false sources clear warning`);
        assert.equal(active.statusText.includes(en[warningKey]), false);
        assert.equal(active.statusText.includes(en[cancelledKey]), false);
        assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), false);
      } else {
        cancel2.reject('byok_stale');
        await flush();
        assert.equal(active.statusText.includes(en[warningKey]), true, `${mode}: unknown newer receipt preserves warning`);
        assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), false);
      }
    } else {
      cancel2.resolve(false);
      await flush();
      assert.equal(active.status, statusNode);
      assert.equal(active.statusText.includes(en[cancelledKey]), true, `${mode}: latest canceled while earlier remains uncertain`);
      assert.equal(active.statusText.includes(en[warningKey]), false);
      assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), false);
      assert.equal(calls.length, callsBefore);
      if (mode === 'latest-first-both-false') {
        cancel1.resolve(false);
        await flush();
        assert.equal(active.status, statusNode);
        assert.equal(active.statusText.trim(), '', `${mode}: later exact false clears remaining warning`);
      } else {
        cancel1.resolve(true);
        await flush();
        assert.equal(active.statusText.includes(en[cancelledKey]), true, `${mode}: unknown earlier receipt keeps conservative warning`);
        assert.equal(active.statusText.includes(en[warningKey]), false);
      }
    }
    assert.equal(active.box, box);
    assert.equal(active.box.value, 'fresh draft before receipts');
    assert.equal(calls.length, callsBefore);
    const old1Observed = review1.promise.then(() => 'resolve', () => 'reject');
    const old2Observed = review2.promise.then(() => 'resolve', () => 'reject');
    review1.resolve('OLD FIRST ANSWER MUST NOT SURFACE');
    review2.resolve('OLD SECOND ANSWER MUST NOT SURFACE');
    assert.equal(await old1Observed, 'resolve');
    assert.equal(await old2Observed, 'resolve');
    await flush();
    assert.equal(active.html.includes('OLD FIRST ANSWER MUST NOT SURFACE'), false);
    assert.equal(active.html.includes('OLD SECOND ANSWER MUST NOT SURFACE'), false);
    assert.equal(active.box.value, 'fresh draft before receipts');
    assert.equal(calls.length, callsBefore);
    assert.deepEqual(state.prepares, ['first draft', 'second draft']);
    assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2']);
    assert.deepEqual(state.cancels, ['ticket-1', 'ticket-2']);
    assert.equal(noSendOrSettings(), true);
    const finalCalls = calls.length;
    await flush(12);
    assert.equal(calls.length, finalCalls);
    assertLocalUntouched('test15');
  }
});

// Synthetic controllable-bridge frontend regression, not a real-machine reproduction:
// the second Review is ticketless while the first destroy token is still unresolved;
// before the native modal opens only the code path allows this order, not device-verified.
test('ticketless busy destroy with an existing unresolved token keeps exact prior reminder and clears only on exact false', async () => {
  const bridge = window.__TAURI__.core;
  const originalInvoke = bridge.invoke;
  let versionReads = 0;
  let gate = null;
  bridge.invoke = async (cmd, args) => {
    if (cmd === 'byok_get_turn_version') {
      versionReads += 1;
      if (versionReads === 2 && gate) await gate.promise;
    }
    return originalInvoke(cmd, args);
  };
  try {
    for (const outcome of ['false', 'true', 'reject']) {
      resetFixture();
      versionReads = 0;
      gate = deferred();
      const review = deferred();
      const cancel = deferred();
      const state = { prepares: [], reviews: [], cancels: [] };
      handler = async (cmd, req) => {
        if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
        if (cmd === 'byok_prepare_turn') { state.prepares.push(req.text); return 'ticket-A1'; }
        if (cmd === 'byok_review_turn') { state.reviews.push(req.id); return review.promise; }
        if (cmd === 'byok_cancel_turn') { state.cancels.push(req.id); return cancel.promise; }
        throw new Error('unexpected bridge call ' + cmd);
      };
      const active = await openPreviewView('en', handler);
      typeInBox(active, 'first ticket draft');
      active.button.click();
      await flush();
      assert.deepEqual(state.reviews, ['ticket-A1']);
      chat.destroy();
      await flush();
      assert.deepEqual(state.cancels, ['ticket-A1']);
      await actions['chat-byok']();
      await flush();
      assert.equal(active.statusText.includes(en[warningKey]), true);
      typeInBox(active, 'second ticketless draft');
      active.button.click();
      await flush();
      assert.equal(active.statusText.includes(en['chat.turn_wait']), true, `${outcome}: new Review waits on version read`);
      assert.equal(active.box.value, 'second ticketless draft');
      chat.destroy();
      await flush();
      assert.deepEqual(state.cancels, ['ticket-A1'], `${outcome}: ticketless destroy sends no second cancel`);
      gate.resolve();
      await flush();
      await actions['chat-byok']();
      await flush();
      assert.equal(active.box.value, '', `${outcome}: in-flight ticketless retry text is not restored`);
      assert.equal(active.statusText, en['chat.byok_prior_uncertain'], `${outcome}: exact prior reminder before old cancel receipt`);
      typeInBox(active, 'fresh draft after prior reminder');
      assert.equal(active.statusText, en['chat.byok_prior_uncertain'], `${outcome}: typing keeps exact prior reminder`);
      const statusNode = active.status;
      const writesBefore = active.statusWrites;
      const callsBefore = calls.length;
      const observed = cancel.promise.then(() => 'resolve', () => 'reject');
      if (outcome === 'false') cancel.resolve(false);
      else if (outcome === 'true') cancel.resolve(true);
      else cancel.reject('byok_stale');
      assert.equal(await observed, outcome === 'reject' ? 'reject' : 'resolve');
      await flush();
      assert.equal(active.status, statusNode);
      assert.equal(calls.length, callsBefore, `${outcome}: old cancel receipt makes no bridge calls`);
      if (outcome === 'false') {
        assert.ok(active.statusWrites > writesBefore, `${outcome}: visible warning clear writes existing status node`);
        assert.equal(active.statusText.trim(), '', `${outcome}: exact false clears only unresolved token warning`);
      } else {
        assert.equal(active.statusText, en['chat.byok_prior_uncertain'], `${outcome}: unknown outcome preserves prior reminder`);
      }
      assert.equal(active.box.value, 'fresh draft after prior reminder');
      const oldReviewObserved = review.promise.then(() => 'resolve', () => 'reject');
      review.resolve('OLD TICKETLESS REVIEW ANSWER');
      assert.equal(await oldReviewObserved, 'resolve');
      await flush();
      assert.equal(active.html.includes('OLD TICKETLESS REVIEW ANSWER'), false);
      assert.equal(active.box.value, 'fresh draft after prior reminder');
      assert.equal(calls.length, callsBefore);
      assert.deepEqual(state.prepares, ['first ticket draft']);
      assert.deepEqual(state.reviews, ['ticket-A1']);
      assert.deepEqual(state.cancels, ['ticket-A1']);
      assert.equal(noSendOrSettings(), true);
      const finalCalls = calls.length;
      await flush(12);
      assert.equal(calls.length, finalCalls);
      assertLocalUntouched('test16/' + outcome);
    }
  } finally {
    bridge.invoke = originalInvoke;
  }
});

// Synthetic controllable-bridge frontend regression, not a real-machine reproduction:
// third-attempt Stop and pre-ticket not-sent are driven by test deferreds/timing; only
// code paths before the native modal opens allow the ticketless/new-version ordering.
test('third attempt Stop and pre-ticket not-sent preserve only genuine earlier uncertainty after late second false', async () => {
  const bridge = window.__TAURI__.core;
  const originalInvoke = bridge.invoke;
  let gate = null;
  let gateVersion = 0;
  let versionReads = 0;
  bridge.invoke = async (cmd, args) => {
    if (cmd === 'byok_get_turn_version') {
      versionReads += 1;
      if (gate && versionReads === gateVersion) await gate.promise;
    }
    return originalInvoke(cmd, args);
  };
  try {
    for (const earlier of [false, true]) {
      for (const thirdMode of ['stop', 'not-sent']) {
        resetFixture();
        versionReads = 0;
        gate = thirdMode === 'not-sent' ? deferred() : null;
        gateVersion = 3;
        const oldReview = deferred();
        const thirdReview = deferred();
        const cancelToken = deferred();
        const cancelThird = deferred();
        const state = { prepares: [], reviews: [], cancels: [] };
        let prepareCount = 0;
        handler = async (cmd, req) => {
          if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
          if (cmd === 'byok_prepare_turn') {
            state.prepares.push(req.text);
            prepareCount += 1;
            if (!earlier && prepareCount === 1) throw 'byok_stale';
            if (earlier && prepareCount === 1) return 'ticket-prior';
            if (prepareCount === 2) return 'ticket-token';
            if (thirdMode === 'not-sent') throw 'byok_stale';
            return 'ticket-third';
          }
          if (cmd === 'byok_review_turn') {
            state.reviews.push(req.id);
            if (req.id === 'ticket-prior') throw 'byok_after_handoff';
            if (req.id === 'ticket-token') return oldReview.promise;
            if (req.id === 'ticket-third') return thirdReview.promise;
            throw new Error('unexpected review ' + req.id);
          }
          if (cmd === 'byok_cancel_turn') {
            state.cancels.push(req.id);
            if (req.id === 'ticket-token') return cancelToken.promise;
            if (req.id === 'ticket-third') return cancelThird.promise;
            throw new Error('unexpected cancel ' + req.id);
          }
          throw new Error('unexpected bridge call ' + cmd);
        };
        const active = await openPreviewView('en', handler);
        if (earlier) {
          typeInBox(active, 'prior uncertain draft');
          active.button.click();
          await flush();
          assert.deepEqual(state.reviews, ['ticket-prior']);
          assert.equal(active.statusText.includes(en['chat.turn_discarded']), true);
        } else {
          typeInBox(active, 'definite not-sent first draft');
          active.button.click();
          await flush();
          assert.deepEqual(state.reviews, []);
          assert.equal(active.statusText.includes(en['chat.turn_not_sent']), true);
          assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), false);
        }
        typeInBox(active, 'second attempt draft');
        active.button.click();
        await flush();
        assert.equal(state.reviews.at(-1), 'ticket-token');
        chat.destroy();
        await flush();
        assert.deepEqual(state.cancels, ['ticket-token']);
        await actions['chat-byok']();
        await flush();
        assert.equal(active.statusText.includes(en[warningKey]), true);
        typeInBox(active, 'third attempt draft');
        active.button.click();
        await flush();
        assert.equal(active.statusText.includes(en['chat.turn_wait']), true);
        const pendingBox = active.box;
        const pendingStatus = active.status;
        const writesBeforeOld = active.statusWrites;
        const callsBeforeOld = calls.length;
        const observedOld = cancelToken.promise.then(() => 'resolve', () => 'reject');
        cancelToken.resolve(false);
        assert.equal(await observedOld, 'resolve');
        await flush();
        assert.equal(active.status, pendingStatus);
        if (!earlier) {
          assert.ok(active.statusWrites > writesBeforeOld, `${earlier}/${thirdMode}: visible prior clear writes existing status node`);
        }
        assert.equal(calls.length, callsBeforeOld, `${earlier}/${thirdMode}: old token false makes no bridge calls`);
        assert.equal(active.box, pendingBox);
        assert.equal(active.box.value, 'third attempt draft');
        assert.equal(active.statusText.includes(en['chat.turn_wait']), true);
        if (earlier) {
          assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), true,
            `${earlier}/${thirdMode}: genuine earlier uncertainty remains`);
        } else {
          assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), false,
            `${earlier}/${thirdMode}: no earlier uncertainty remains`);
        }
        if (thirdMode === 'not-sent') {
          gate.resolve();
          await flush();
          assert.equal(versionReads, 3);
          assert.equal(calls.length, callsBeforeOld + 2, `${earlier}/${thirdMode}: gated version and failed prepare only`);
          assert.equal(state.prepares.length, 3);
          assert.equal(active.statusText.includes(en['chat.turn_not_sent']), true);
          assert.equal(active.statusText.includes(en['chat.turn_cancelled']), false);
          assert.equal(active.statusText.includes(en[cancelledKey]), false);
          assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), earlier,
            `${earlier}/${thirdMode}: prior reminder only with genuine earlier uncertainty`);
          assert.equal(active.box.value, 'third attempt draft');
        } else {
          active.button.click(); // third Stop with ticket
          await flush();
          assert.deepEqual(state.cancels, ['ticket-token', 'ticket-third']);
          assert.equal(active.statusText.includes(en[warningKey]), true, `${earlier}/${thirdMode}: third Stop shows current warning`);
          const stoppedBox = active.box;
          const writesBeforeThird = active.statusWrites;
          const callsBeforeThird = calls.length;
          const observedThird = cancelThird.promise.then(() => 'resolve', () => 'reject');
          cancelThird.resolve(false);
          assert.equal(await observedThird, 'resolve');
          await flush();
          assert.equal(active.box, stoppedBox);
          assert.ok(active.statusWrites > writesBeforeThird, `${earlier}/${thirdMode}: third cancel false processed in place`);
          assert.equal(calls.length, callsBeforeThird, `${earlier}/${thirdMode}: third cancel receipt makes no bridge calls`);
          if (earlier) {
            assert.equal(active.statusText.includes(en[cancelledKey]), true,
              `${earlier}/${thirdMode}: third pre-handoff false preserves genuine earlier uncertainty`);
            assert.equal(active.statusText.includes(en['chat.turn_cancelled']), false);
          } else {
            assert.equal(active.statusText.includes(en['chat.turn_cancelled']), true,
              `${earlier}/${thirdMode}: third pre-handoff false is ordinary when no earlier uncertainty`);
            assert.equal(active.statusText.includes(en[cancelledKey]), false);
          }
          assert.equal(active.statusText.includes(en[warningKey]), false);
          assert.equal(active.box.value, 'third attempt draft');
          assert.equal(calls.length, callsBeforeOld + 1, `${earlier}/${thirdMode}: only third Stop cancel call added`);
        }
        const callsBeforeOldReview = calls.length;
        const observedOldReview = oldReview.promise.then(() => 'resolve', () => 'reject');
        oldReview.resolve('OLD REVIEW ANSWER MUST NOT SURFACE');
        assert.equal(await observedOldReview, 'resolve');
        await flush();
        assert.equal(active.html.includes('OLD REVIEW ANSWER MUST NOT SURFACE'), false);
        assert.equal(active.box.value, 'third attempt draft');
        assert.equal(calls.length, callsBeforeOldReview, `${earlier}/${thirdMode}: old review settlement makes no bridge calls`);
        if (earlier) {
          assert.deepEqual(state.prepares, ['prior uncertain draft', 'second attempt draft', 'third attempt draft']);
          assert.deepEqual(state.reviews,
            thirdMode === 'not-sent' ? ['ticket-prior', 'ticket-token'] : ['ticket-prior', 'ticket-token', 'ticket-third']);
        } else {
          assert.deepEqual(state.prepares, ['definite not-sent first draft', 'second attempt draft', 'third attempt draft']);
          assert.deepEqual(state.reviews,
            thirdMode === 'not-sent' ? ['ticket-token'] : ['ticket-token', 'ticket-third']);
        }
        assert.equal(noSendOrSettings(), true);
        const finalCalls = calls.length;
        await flush(12);
        assert.equal(calls.length, finalCalls);
        assertLocalUntouched('test17/' + earlier + '/' + thirdMode);
      }
    }
  } finally {
    bridge.invoke = originalInvoke;
  }
});
