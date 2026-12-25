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
