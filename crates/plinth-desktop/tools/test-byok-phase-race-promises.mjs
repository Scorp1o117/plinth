// Adapted for conditional-write candidate api.js 9cdadcfe and chat.js 97eb2560 via shared version-protocol wrapper.
// Independent synthetic read-only-closure regression tests for the cbd70723 chat.js phase races.
// Uses pre-staged relative UI modules and only an in-memory synthetic Tauri bridge;
// no temp directory, file writes, WebView, real IPC, network or user data are used.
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
  querySelector: () => null, querySelectorAll: () => [],
  createElement: () => fakeEl(), body: fakeEl(),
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
        assert.equal(req.expectedVersion, lastVersion,
          'prepare must use the immediately preceding per-transaction version');
        assert.equal(usedVersions.has(req.expectedVersion), false,
          'each transaction uses an independent single-use opaque version');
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
const REMINDER_KEY = 'chat.byok_cancelled_after_uncertain';
const flush = async (n = 32) => { for (let i = 0; i < n; i += 1) await Promise.resolve(); };
const profile = { keyRef: 'ref-post-finish-stop', baseUrl: 'https://postfinish.invalid/v1', model: 'Model-PostFinish' };
const localHistory = { role: 'user', content: 'LOCAL-HISTORY-MUST-STAY-OUTSIDE', done: true };
const localDraft = 'LOCAL-DRAFT-MUST-STAY-OUTSIDE';
const oldDraft = '旧草稿 before host finish';
const composingValue = '中文组字中 zh';
const finalDraft = '新草稿 中文😼\n第二行 final';
const oldSuccessAnswer = 'OLD HOST-COMPLETED ANSWER MUST NOT SURFACE';
const newAnswer = 'NEW CONFIRMED ANSWER 中文😼';

function decodeHtml(s) {
  return s.replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&quot;/g, '"').replace(/&#39;/g, "'").replace(/&amp;/g, '&');
}

function compositionInput() {
  const ev = new Event('input', { bubbles: true });
  try { Object.defineProperty(ev, 'isComposing', { value: true }); } catch {}
  return ev;
}

function installView() {
  const view = fakeEl();
  let html = '';
  let box = null;
  let button = null;
  let checkbox = null;
  let previewButton = null;
  let previewNode = null;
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
      if (html.includes('id="byok-use-previous"')) {
        const self = new EventTarget();
        self.checked = html.includes('id="byok-use-previous" checked');
        checkbox = self;
      } else checkbox = null;
      if (html.includes('id="byok-round-preview"')) {
        const self = new EventTarget();
        self.click = () => self.dispatchEvent(new Event('click'));
        previewButton = self;
      } else previewButton = null;
      previewNode = html.includes('id="byok-round-preview-text"')
        ? { remove() { html = html.replace(/<pre[^>]*id="byok-round-preview-text"[\s\S]*?<\/pre>/, ''); } }
        : null;
      const match = html.match(/<p\b[^>]*\bdata-byok-turn-status="turn"[^>]*>([\s\S]*?)<\/p>/);
      status = match ? {
        tagName: 'P',
        id: '',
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
    if (sel === '#byok-round-preview') return previewButton;
    if (sel === '#byok-round-preview-text') return previewNode;
    return null;
  };
  view.contains = (node) => Boolean(node && (node === box || node === button || node === previewButton || node === previewNode || node === status));
  document.querySelector = (sel) => ({
    '[data-view=chat]': view,
    '#byok-text': box,
    '#byok-review': button,
    '#byok-use-previous': checkbox,
    '#byok-round-preview': previewButton,
    '#byok-round-preview-text': previewNode,
  })[sel] || null;
  return {
    view,
    get html() { return html; },
    get box() { return box; },
    get button() { return button; },
    get checkbox() { return checkbox; },
    get previewButton() { return previewButton; },
    get status() { return status; },
  };
}

function controlsOperable(active, catalog) {
  if (!active.box || !active.button || !active.previewButton) return false;
  const html = active.html;
  const ta = html.match(/<textarea[^>]*\bid="byok-text"[^>]*>/);
  if (!ta || /\breadonly\b/.test(ta[0])) return false;
  const pb = html.match(/<button[^>]*\bid="byok-round-preview"[^>]*>/);
  if (!pb || /\bdisabled\b/.test(pb[0])) return false;
  if (/id="byok-use-previous"[^>]*\bdisabled\b/.test(html)) return false;
  const rb = html.match(/<button[^>]*\bid="byok-review"[^>]*>([\s\S]*?)<\/button>/);
  if (!rb || /\bdisabled\b/.test(rb[0])) return false;
  return decodeHtml(rb[1]).trim() === catalog['chat.turn_review'];
}

function resetFixture() {
  handler = async () => { throw new Error('unexpected bridge call'); };
  chat.destroy();
  chat.clearChat();
  calls.length = 0;
  versionSeq = 0;
  lastVersion = null;
  usedVersions.clear();
  S.chat = {
    messages: [{ ...localHistory }],
    busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null,
  };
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

const profileA = { keyRef: 'ref-phase-race-A', baseUrl: 'https://race-a.invalid/v1', model: 'Model-Race-A' };
const profileB = { keyRef: 'ref-phase-race-B', baseUrl: 'https://race-b.invalid/v1', model: 'Model-Race-B' };
const noSendOrSettings = () => calls.every(([cmd]) => cmd !== 'chat_send' && cmd !== 'set_settings');

test('prepare pending Stop then explicit Review does not wait; late old prepare only cancels its own ticket', async () => {
  // Scenario A: the old prepare promise never settles.
  resetFixture();
  const firstPrepare = deferred();
  const secondReview = deferred();
  const state = { prepares: [], reviews: [], cancels: [], checks: 0 };
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
    if (cmd === 'byok_prepare_turn') {
      state.prepares.push(req.text);
      if (state.prepares.length === 1) return firstPrepare.promise;
      return 'ticket-2';
    }
    if (cmd === 'byok_review_turn') {
      state.reviews.push(req.id);
      if (req.id === 'ticket-2') return secondReview.promise;
      throw new Error('unexpected old review');
    }
    if (cmd === 'byok_cancel_turn') {
      state.cancels.push(req.id);
      return false;
    }
    throw new Error('unexpected bridge call ' + cmd);
  };
  const active = await openPreview('en', handler);
  await flush();
  typeInBox(active, 'prepare race draft');
  active.button.click();
  await flush();
  assert.deepEqual(state.prepares, ['prepare race draft']);
  active.button.click(); // Stop while prepareTurn is pending (no ticket id)
  await flush();
  assert.deepEqual(state.cancels, []);
  assert.equal(controlsOperable(active, en), true, 'Stop without id renders recoverable controls immediately');
  assert.equal(active.box.value, 'prepare race draft');
  active.button.click(); // explicit second review must not wait for a hung old prepare
  await flush();
  assert.deepEqual(state.prepares, ['prepare race draft', 'prepare race draft'], 'second prepare starts without waiting on hung old prepare');
  assert.deepEqual(state.reviews, ['ticket-2'], 'only explicit ticket2 reaches review');
  assert.deepEqual(state.cancels, []);
  assert.equal(active.box.value, 'prepare race draft');
  secondReview.resolve('PREPARE RACE NEW ANSWER');
  await flush();
  assert.equal(active.html.includes('PREPARE RACE NEW ANSWER'), true);
  assert.deepEqual(state.prepares, ['prepare race draft', 'prepare race draft']);
  assert.deepEqual(state.reviews, ['ticket-2']);
  assert.equal(noSendOrSettings(), true);

  // Scenario B: second review is already pending when old prepare arrives late;
  // its cleanup cancel never settles and must only touch the old ticket.
  resetFixture();
  const latePrepare = deferred();
  const cleanupCancel = deferred();
  const secondReviewLate = deferred();
  const late = { prepares: [], reviews: [], cancels: [], checks: 0 };
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
    if (cmd === 'byok_prepare_turn') {
      late.prepares.push(req.text);
      if (late.prepares.length === 1) return latePrepare.promise;
      return 'ticket-2';
    }
    if (cmd === 'byok_review_turn') {
      late.reviews.push(req.id);
      if (req.id === 'ticket-2') return secondReviewLate.promise;
      throw new Error('unexpected old review');
    }
    if (cmd === 'byok_cancel_turn') {
      late.cancels.push(req.id);
      return cleanupCancel.promise;
    }
    throw new Error('unexpected bridge call ' + cmd);
  };
  const active2 = await openPreview('en', handler);
  await flush();
  typeInBox(active2, 'late prepare draft');
  active2.button.click();
  await flush();
  active2.button.click(); // Stop before old prepare resolves (no id)
  await flush();
  active2.button.click(); // explicit second review
  await flush();
  assert.deepEqual(late.reviews, ['ticket-2']);
  latePrepare.resolve('ticket-1');
  await flush();
  assert.deepEqual(late.cancels, ['ticket-1'], 'late old prepare cleans only its own ticket');
  assert.deepEqual(late.reviews, ['ticket-2'], 'late old prepare never enters review');
  assert.equal(late.cancels.includes('ticket-2'), false);
  assert.equal(active2.box.value, 'late prepare draft');
  secondReviewLate.resolve('LATE PREPARE NEW ANSWER');
  await flush();
  assert.equal(active2.html.includes('LATE PREPARE NEW ANSWER'), true);
  assert.deepEqual(late.prepares, ['late prepare draft', 'late prepare draft']);
  assert.deepEqual(late.reviews, ['ticket-2']);
  assert.deepEqual(late.cancels, ['ticket-1']);
  assert.equal(noSendOrSettings(), true);
});

for (const mode of ['false-before-recheck', 'false-after-recheck', 'true-after-recheck', 'never-settles']) {
  test(`ticket cancel target recheck stays recoverable without waiting on cancel receipt (${mode})`, async () => {
    resetFixture();
    const review1 = deferred();
    const review2 = deferred();
    const cancel1 = deferred();
    const state = { prepares: [], reviews: [], cancels: [], checks: 0 };
    handler = async (cmd, req) => {
      if (cmd === 'byok_get') return profileA;
      if (cmd === 'byok_check_target') { state.checks += 1; return profileA; }
      if (cmd === 'byok_prepare_turn') {
        state.prepares.push(req.text);
        return state.prepares.length === 1 ? 'ticket-1' : 'ticket-2';
      }
      if (cmd === 'byok_review_turn') {
        state.reviews.push(req.id);
        if (req.id === 'ticket-1') return review1.promise;
        if (req.id === 'ticket-2') return review2.promise;
        throw new Error('unexpected ticket');
      }
      if (cmd === 'byok_cancel_turn') {
        state.cancels.push(req.id);
        return cancel1.promise;
      }
      throw new Error('unexpected bridge call ' + cmd);
    };
    const active = await openPreview('en', handler);
    await flush();
    typeInBox(active, 'cancel race draft');
    active.button.click();
    await flush();
    assert.deepEqual(state.reviews, ['ticket-1']);

    active.button.click(); // Stop with ticket; cancel receipt not awaited
    await flush();
    assert.deepEqual(state.cancels, ['ticket-1']);
    assert.equal(controlsOperable(active, en), true, 'Stop renders editable/reviewable stopped state immediately');
    assert.equal(active.box.value, 'cancel race draft');
    assert.equal(active.html.includes(en['chat.turn_stopped']), true, 'ticket Stop preserves possible-send warning');
    if (mode === 'false-before-recheck') {
      const stoppedBox = active.box;
      const stoppedStatus = active.status;
      assert.ok(stoppedStatus, 'turn status node exists while stopped');
      cancel1.resolve(false);
      await flush();
      assert.equal(active.box, stoppedBox, 'late false receipt does not replace active textarea');
      assert.equal(active.status, stoppedStatus, 'late false receipt updates existing status node in place');
      assert.equal(active.status.textContent.includes(en['chat.turn_cancelled']), true, 'pre-handoff receipt clears warning while same stopped context is current');
      assert.equal(active.status.textContent.includes(en['chat.turn_stopped']), false);
      assert.equal(active.html.includes(en['chat.turn_cancelled']), false, 'late false receipt does not rebuild innerHTML');
    }
    const checksBefore = state.checks;
    const pendingRecheck = actions['chat-byok']();
    await flush();
    assert.equal(state.checks, checksBefore + 1, 'target recheck proceeds without waiting for cancel receipt');
    await pendingRecheck;
    await flush();
    assert.equal(active.box.value, 'cancel race draft');
    assert.equal(controlsOperable(active, en), true);
    assert.deepEqual(state.prepares, ['cancel race draft']);
    assert.deepEqual(state.reviews, ['ticket-1']);
    if (mode === 'false-before-recheck') {
      assert.equal(active.html.includes(en['chat.turn_stopped']), false);
      assert.equal(active.html.includes(en['chat.turn_cancelled']), false, 'ordinary pre-handoff cancel remains cleared across recheck');
    } else {
      assert.equal(active.html.includes(en['chat.turn_stopped']), true, 'unsettled/late cancel keeps conservative warning after recheck');
      if (mode !== 'never-settles') {
        cancel1.resolve(mode === 'true-after-recheck');
        await flush();
      }
      assert.equal(active.html.includes(en['chat.turn_stopped']), true);
    }
    assert.deepEqual(state.prepares, ['cancel race draft']);
    assert.deepEqual(state.reviews, ['ticket-1']);

    active.button.click(); // explicit new confirmation only
    await flush();
    assert.deepEqual(state.prepares, ['cancel race draft', 'cancel race draft']);
    assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2']);
    if (mode === 'false-before-recheck') {
      assert.equal(active.html.includes(en['chat.byok_prior_uncertain']), false);
    } else {
      assert.equal(active.html.includes(en['chat.byok_prior_uncertain']), true, 'explicit retry keeps prior warning');
    }
    review1.resolve('OLD TICKET ANSWER MUST NOT SURFACE');
    await flush();
    assert.equal(active.html.includes('OLD TICKET ANSWER MUST NOT SURFACE'), false);
    assert.equal(active.box.value, 'cancel race draft');
    review2.resolve('NEW TICKET ANSWER');
    await flush();
    assert.equal(active.html.includes('NEW TICKET ANSWER'), true);
    assert.equal(active.html.includes('OLD TICKET ANSWER MUST NOT SURFACE'), false);
    assert.deepEqual(state.cancels, ['ticket-1']);
    assert.equal(noSendOrSettings(), true);
  });
}

for (const mode of ['false-after-restore', 'true-after-restore', 'never-settles']) {
  test(`busy target recheck restores draft without waiting on old cancel and isolates old reply (${mode})`, async () => {
    resetFixture();
    const review1 = deferred();
    const review2 = deferred();
    const cancel1 = deferred();
    const state = { prepares: [], reviews: [], cancels: [], checks: 0 };
    handler = async (cmd, req) => {
      if (cmd === 'byok_get') return profileA;
      if (cmd === 'byok_check_target') { state.checks += 1; return profileA; }
      if (cmd === 'byok_prepare_turn') {
        state.prepares.push(req.text);
        return state.prepares.length === 1 ? 'ticket-1' : 'ticket-2';
      }
      if (cmd === 'byok_review_turn') {
        state.reviews.push(req.id);
        if (req.id === 'ticket-1') return review1.promise;
        if (req.id === 'ticket-2') return review2.promise;
        throw new Error('unexpected ticket');
      }
      if (cmd === 'byok_cancel_turn') {
        state.cancels.push(req.id);
        return cancel1.promise;
      }
      throw new Error('unexpected bridge call ' + cmd);
    };
    const active = await openPreview('en', handler);
    await flush();
    typeInBox(active, 'busy target draft');
    active.button.click();
    await flush();
    assert.deepEqual(state.reviews, ['ticket-1']);
    assert.equal(state.checks, 1);
    const checksBefore = state.checks;
    const pendingRecheck = actions['chat-byok']();
    await flush();
    assert.deepEqual(state.cancels, ['ticket-1']);
    await pendingRecheck; // must settle even when cancel1 is still pending
    await flush();
    assert.equal(state.checks, checksBefore + 1);
    assert.equal(active.box.value, 'busy target draft', 'busy target recheck restores draft without waiting for cancel');
    assert.equal(controlsOperable(active, en), true);
    assert.equal(active.html.includes(en['chat.turn_stopped']), true, 'unresolved old ticket keeps conservative warning');
    assert.deepEqual(state.prepares, ['busy target draft']);
    assert.deepEqual(state.reviews, ['ticket-1']);
    if (mode !== 'never-settles') {
      cancel1.resolve(mode === 'true-after-restore');
      await flush();
      assert.ok(active.status, 'restored status node remains present after late cancel receipt');
      assert.equal(active.status.textContent.includes(en['chat.turn_stopped']),
        mode === 'true-after-restore',
        mode === 'true-after-restore'
          ? 'late handed receipt keeps conservative warning on current status node'
          : 'late explicit not-handed receipt clears warning on current status node');
      assert.equal(active.status.textContent.includes(en['chat.turn_cancelled']), false);
      assert.deepEqual(state.prepares, ['busy target draft']);
      assert.deepEqual(state.reviews, ['ticket-1']);
    }
    review1.resolve('OLD BUSY ANSWER MUST NOT SURFACE');
    await flush();
    assert.equal(active.html.includes('OLD BUSY ANSWER MUST NOT SURFACE'), false);
    assert.equal(active.box.value, 'busy target draft');
    active.button.click();
    await flush();
    assert.deepEqual(state.prepares, ['busy target draft', 'busy target draft']);
    assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2']);
    review2.resolve('NEW BUSY ANSWER');
    await flush();
    assert.equal(active.html.includes('NEW BUSY ANSWER'), true);
    assert.equal(active.html.includes('OLD BUSY ANSWER MUST NOT SURFACE'), false);
    assert.deepEqual(state.cancels, ['ticket-1']);
    assert.equal(noSendOrSettings(), true);
  });
}

test('busy target change via byokChanges still drops the old target draft', async () => {
  resetFixture();
  const review1 = deferred();
  const cancel1 = deferred();
  const state = { current: profileA, prepares: [], reviews: [], cancels: [] };
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return state.current;
    if (cmd === 'byok_prepare_turn') { state.prepares.push(req.text); return 'ticket-A1'; }
    if (cmd === 'byok_review_turn') { state.reviews.push(req.id); return review1.promise; }
    if (cmd === 'byok_cancel_turn') { state.cancels.push(req.id); return cancel1.promise; }
    throw new Error('unexpected bridge call ' + cmd);
  };
  const active = await openPreview('en', handler);
  await flush();
  typeInBox(active, 'A busy draft');
  active.button.click();
  await flush();
  assert.deepEqual(state.reviews, ['ticket-A1']);

  state.current = profileB;
  byokChanges.dispatchEvent(new Event('change'));
  await flush();
  await actions['chat-byok']();
  await flush();
  assert.match(active.html, /race-b\.invalid\/v1/);
  assert.equal(active.box.value, '');
  assert.equal(active.html.includes('A busy draft'), false);
  assert.equal(active.html.includes(en['chat.turn_stopped']), false);
  cancel1.resolve(false);
  review1.resolve('OLD A ANSWER');
  await flush();
  assert.match(active.html, /race-b\.invalid\/v1/);
  assert.equal(active.box.value, '');
  assert.equal(active.html.includes('OLD A ANSWER'), false);
  assert.deepEqual(state.cancels, ['ticket-A1']);
  assert.equal(noSendOrSettings(), true);
});

test('prepare rejection cannot block or overwrite an explicit second Review', async () => {
  resetFixture();
  const firstPrepare = deferred();
  const secondReview = deferred();
  const state = { prepares: [], reviews: [], cancels: [], checks: 0 };
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
    if (cmd === 'byok_prepare_turn') {
      state.prepares.push(req.text);
      if (state.prepares.length === 1) return firstPrepare.promise;
      return 'ticket-2';
    }
    if (cmd === 'byok_review_turn') {
      state.reviews.push(req.id);
      if (req.id === 'ticket-2') return secondReview.promise;
      throw new Error('unexpected old review');
    }
    if (cmd === 'byok_cancel_turn') {
      state.cancels.push(req.id);
      return false;
    }
    throw new Error('unexpected bridge call ' + cmd);
  };
  const active = await openPreview('en', handler);
  await flush();
  typeInBox(active, 'prepare reject draft');
  active.button.click();
  await flush();
  active.button.click(); // Stop while prepare pending
  await flush();
  active.button.click(); // explicit second review starts immediately
  await flush();
  assert.deepEqual(state.prepares, ['prepare reject draft', 'prepare reject draft'], 'second prepare does not wait for old prepare rejection');
  assert.deepEqual(state.reviews, ['ticket-2']);
  firstPrepare.reject('byok_request_failed');
  await flush();
  assert.deepEqual(state.cancels, [], 'rejected prepare has no ticket to cancel');
  assert.deepEqual(state.prepares, ['prepare reject draft', 'prepare reject draft']);
  assert.deepEqual(state.reviews, ['ticket-2'], 'old prepare rejection does not affect explicit second review');
  assert.equal(active.box.value, 'prepare reject draft');
  secondReview.resolve('PREPARE REJECTION SECOND ANSWER');
  await flush();
  assert.equal(active.html.includes('PREPARE REJECTION SECOND ANSWER'), true);
  assert.deepEqual(state.reviews, ['ticket-2']);
  assert.equal(noSendOrSettings(), true);
});

test('late old ticket cleanup cancel rejection only touches old ticket and never affects explicit new Review', async () => {
  resetFixture();
  const firstPrepare = deferred();
  const cleanupCancel = deferred();
  const secondReview = deferred();
  const state = { prepares: [], reviews: [], cancels: [], checks: 0 };
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
    if (cmd === 'byok_prepare_turn') {
      state.prepares.push(req.text);
      if (state.prepares.length === 1) return firstPrepare.promise;
      return 'ticket-2';
    }
    if (cmd === 'byok_review_turn') {
      state.reviews.push(req.id);
      if (req.id === 'ticket-2') return secondReview.promise;
      throw new Error('unexpected old review');
    }
    if (cmd === 'byok_cancel_turn') {
      state.cancels.push(req.id);
      return cleanupCancel.promise;
    }
    throw new Error('unexpected bridge call ' + cmd);
  };
  const active = await openPreview('en', handler);
  await flush();
  typeInBox(active, 'cleanup reject draft');
  active.button.click();
  await flush();
  active.button.click(); // Stop while prepare pending
  await flush();
  active.button.click(); // explicit second review starts immediately
  await flush();
  assert.deepEqual(state.prepares, ['cleanup reject draft', 'cleanup reject draft']);
  assert.deepEqual(state.reviews, ['ticket-2']);
  firstPrepare.resolve('ticket-1');
  await flush();
  assert.deepEqual(state.cancels, ['ticket-1'], 'late old prepare cleans only its own ticket');
  cleanupCancel.reject('byok_cancel_unavailable');
  await flush();
  assert.deepEqual(state.cancels, ['ticket-1'], 'cleanup rejection cannot cancel the new ticket');
  assert.deepEqual(state.prepares, ['cleanup reject draft', 'cleanup reject draft']);
  assert.deepEqual(state.reviews, ['ticket-2']);
  assert.equal(active.box.value, 'cleanup reject draft');
  secondReview.resolve('CLEANUP REJECTION SECOND ANSWER');
  await flush();
  assert.equal(active.html.includes('CLEANUP REJECTION SECOND ANSWER'), true);
  assert.deepEqual(state.cancels, ['ticket-1']);
  assert.equal(noSendOrSettings(), true);
});

test('rejected cancel does not block target recheck or explicit new Review and keeps conservative warning', async () => {
  resetFixture();
  const review1 = deferred();
  const review2 = deferred();
  const cancel1 = deferred();
  const state = { prepares: [], reviews: [], cancels: [], checks: 0 };
  handler = async (cmd, req) => {
    if (cmd === 'byok_get') return profileA;
    if (cmd === 'byok_check_target') { state.checks += 1; return profileA; }
    if (cmd === 'byok_prepare_turn') {
      state.prepares.push(req.text);
      return state.prepares.length === 1 ? 'ticket-1' : 'ticket-2';
    }
    if (cmd === 'byok_review_turn') {
      state.reviews.push(req.id);
      if (req.id === 'ticket-1') return review1.promise;
      if (req.id === 'ticket-2') return review2.promise;
      throw new Error('unexpected ticket');
    }
    if (cmd === 'byok_cancel_turn') {
      state.cancels.push(req.id);
      return cancel1.promise;
    }
    throw new Error('unexpected bridge call ' + cmd);
  };
  const active = await openPreview('en', handler);
  await flush();
  typeInBox(active, 'cancel reject draft');
  active.button.click();
  await flush();
  active.button.click(); // Stop; cancel receipt pending
  await flush();
  assert.deepEqual(state.cancels, ['ticket-1']);
  assert.equal(controlsOperable(active, en), true);
  const checksBefore = state.checks;
  const pendingRecheck = actions['chat-byok']();
  await flush();
  assert.equal(state.checks, checksBefore + 1, 'target recheck does not wait for cancel rejection');
  cancel1.reject('byok_stale');
  await flush();
  await pendingRecheck;
  await flush();
  assert.equal(active.box.value, 'cancel reject draft');
  assert.equal(controlsOperable(active, en), true);
  assert.equal(active.html.includes(en['chat.turn_stopped']), true, 'rejected cancel keeps possible-send warning');
  assert.equal(active.html.includes(en['chat.turn_cancelled']), false);
  assert.deepEqual(state.prepares, ['cancel reject draft']);
  assert.deepEqual(state.reviews, ['ticket-1']);
  active.button.click(); // explicit retry only
  await flush();
  assert.deepEqual(state.prepares, ['cancel reject draft', 'cancel reject draft']);
  assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2']);
  assert.equal(active.html.includes(en['chat.byok_prior_uncertain']), true);
  review1.resolve('OLD REJECTED CANCEL ANSWER');
  await flush();
  assert.equal(active.html.includes('OLD REJECTED CANCEL ANSWER'), false);
  assert.equal(active.box.value, 'cancel reject draft');
  review2.resolve('RECOVERED NEW ANSWER');
  await flush();
  assert.equal(active.html.includes('RECOVERED NEW ANSWER'), true);
  assert.equal(active.html.includes('OLD REJECTED CANCEL ANSWER'), false);
  assert.deepEqual(state.cancels, ['ticket-1']);
  assert.equal(noSendOrSettings(), true);
});

test('cross-target old cancel never-settling does not replay old action or affect new target', async () => {
  resetFixture();
  const reviewA = deferred();
  const cancelA = deferred();
  const reviewB = deferred();
  const state = { current: profileA, prepares: [], reviews: [], cancels: [] };
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return state.current;
    if (cmd === 'byok_prepare_turn') {
      state.prepares.push(req.text);
      return req.text === 'A draft' ? 'ticket-A1' : 'ticket-B1';
    }
    if (cmd === 'byok_review_turn') {
      state.reviews.push(req.id);
      if (req.id === 'ticket-A1') return reviewA.promise;
      if (req.id === 'ticket-B1') return reviewB.promise;
      throw new Error('unexpected ticket');
    }
    if (cmd === 'byok_cancel_turn') {
      state.cancels.push(req.id);
      return cancelA.promise;
    }
    throw new Error('unexpected bridge call ' + cmd);
  };
  const active = await openPreview('en', handler);
  await flush();
  typeInBox(active, 'A draft');
  active.button.click();
  await flush();
  assert.deepEqual(state.reviews, ['ticket-A1']);
  active.button.click(); // Stop; cancelA never settles
  await flush();
  assert.deepEqual(state.cancels, ['ticket-A1']);
  assert.equal(controlsOperable(active, en), true);

  state.current = profileB;
  byokChanges.dispatchEvent(new Event('change'));
  await flush();
  await actions['chat-byok']();
  await flush();
  assert.match(active.html, /race-b\.invalid\/v1/);
  assert.equal(active.box.value, '');
  assert.equal(active.html.includes(en['chat.turn_stopped']), false);
  typeInBox(active, 'B draft');
  await flush();
  assert.deepEqual(state.prepares, ['A draft'], 'no old action replay or automatic B prepare');
  assert.deepEqual(state.reviews, ['ticket-A1']);
  cancelA.resolve(false); // late old cancel after switch must not render or replay
  await flush();
  assert.equal(active.box.value, 'B draft');
  assert.equal(active.html.includes(en['chat.turn_stopped']), false);
  assert.match(active.html, /race-b\.invalid\/v1/);
  assert.deepEqual(state.prepares, ['A draft']);
  assert.deepEqual(state.reviews, ['ticket-A1']);

  active.button.click(); // explicit B Review
  await flush();
  assert.deepEqual(state.prepares, ['A draft', 'B draft']);
  assert.deepEqual(state.reviews, ['ticket-A1', 'ticket-B1']);
  assert.equal(active.html.includes(en['chat.turn_stopped']), false);
  assert.equal(active.html.includes(en['chat.byok_prior_uncertain']), false);
  reviewA.resolve('OLD A ANSWER MUST NOT SURFACE');
  await flush();
  assert.equal(active.html.includes('OLD A ANSWER MUST NOT SURFACE'), false);
  assert.equal(active.box.value, 'B draft');
  reviewB.resolve('NEW B ANSWER');
  await flush();
  assert.equal(active.html.includes('NEW B ANSWER'), true);
  assert.equal(active.html.includes('OLD A ANSWER MUST NOT SURFACE'), false);
  assert.deepEqual(state.cancels, ['ticket-A1']);
  assert.equal(noSendOrSettings(), true);
});

test('destroy during pending review/cancel invalidates old intent while stopped draft stays recoverable', async () => {
  resetFixture();
  const review1 = deferred();
  const review2 = deferred();
  const cancel1 = deferred();
  const state = { prepares: [], reviews: [], cancels: [] };
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
    if (cmd === 'byok_prepare_turn') {
      state.prepares.push(req.text);
      return state.prepares.length === 1 ? 'ticket-A1' : 'ticket-A2';
    }
    if (cmd === 'byok_review_turn') {
      state.reviews.push(req.id);
      if (req.id === 'ticket-A1') return review1.promise;
      if (req.id === 'ticket-A2') return review2.promise;
      throw new Error('unexpected ticket');
    }
    if (cmd === 'byok_cancel_turn') {
      state.cancels.push(req.id);
      return cancel1.promise;
    }
    throw new Error('unexpected bridge call ' + cmd);
  };
  const active = await openPreview('en', handler);
  await flush();
  typeInBox(active, 'destroy draft');
  active.button.click();
  await flush();
  assert.deepEqual(state.reviews, ['ticket-A1']);
  active.button.click(); // Stop; stopped warning with non-busy draft; cancel1 never settles
  await flush();
  assert.deepEqual(state.cancels, ['ticket-A1']);
  assert.equal(controlsOperable(active, en), true);
  chat.destroy();
  await flush();
  cancel1.resolve(false);
  review1.resolve('OLD DESTROY ANSWER MUST NOT SURFACE');
  await flush();
  assert.deepEqual(state.prepares, ['destroy draft']);
  assert.deepEqual(state.reviews, ['ticket-A1']);
  assert.deepEqual(state.cancels, ['ticket-A1']);

  await actions['chat-byok']();
  await flush();
  assert.equal(active.box.value, 'destroy draft', 'stopped draft remains recoverable across destroy');
  assert.equal(active.html.includes(en['chat.turn_stopped']), true);
  assert.equal(controlsOperable(active, en), true);
  assert.deepEqual(state.prepares, ['destroy draft']);
  assert.deepEqual(state.reviews, ['ticket-A1']);

  active.button.click(); // explicit new Review for new ticket
  await flush();
  assert.deepEqual(state.prepares, ['destroy draft', 'destroy draft']);
  assert.deepEqual(state.reviews, ['ticket-A1', 'ticket-A2']);
  assert.equal(active.html.includes('OLD DESTROY ANSWER MUST NOT SURFACE'), false);
  review2.resolve('NEW AFTER DESTROY ANSWER');
  await flush();
  assert.equal(active.html.includes('NEW AFTER DESTROY ANSWER'), true);
  assert.equal(active.html.includes('OLD DESTROY ANSWER MUST NOT SURFACE'), false);
  assert.deepEqual(state.cancels, ['ticket-A1']);
  assert.equal(noSendOrSettings(), true);
});

test('historical possible-sent warning survives repeated Stop, old-DOM input, new-DOM edit and late false cancel receipt', async () => {
  for (const lang of ['en', 'zh-CN']) {
    resetFixture();
    const catalog = lang === 'en' ? en : zh;
    const reviewSecond = deferred();
    const cancelSecond = deferred();
    const reviewThird = deferred();
    const state = { prepares: [], reviews: [], cancels: [] };
    let ticketSeq = 0;
    handler = async (cmd, req) => {
      if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
      if (cmd === 'byok_prepare_turn') {
        ticketSeq += 1;
        state.prepares.push(req.text);
        return `ticket-${ticketSeq}`;
      }
      if (cmd === 'byok_review_turn') {
        state.reviews.push(req.id);
        if (req.id === 'ticket-1') throw 'byok_after_handoff';
        if (req.id === 'ticket-2') return reviewSecond.promise;
        if (req.id === 'ticket-3') return reviewThird.promise;
        throw new Error('unexpected ticket');
      }
      if (cmd === 'byok_cancel_turn') {
        state.cancels.push(req.id);
        if (req.id === 'ticket-2') return cancelSecond.promise;
        throw new Error('unexpected cancel');
      }
      throw new Error('unexpected bridge call ' + cmd);
    };
    const active = await openPreview(lang, handler);
    await flush();
    typeInBox(active, 'history draft 1');
    active.button.click();
    await flush();
    assert.deepEqual(state.reviews, ['ticket-1']);
    assert.equal(active.html.includes(catalog['chat.turn_discarded']), true, `${lang}: first possibly-sent warning shown`);
    typeInBox(active, 'history draft edited');
    assert.equal(active.html.includes(catalog['chat.turn_discarded']), true, `${lang}: warning survives same-target edit`);

    active.button.click();
    await flush();
    assert.deepEqual(state.prepares, ['history draft 1', 'history draft edited']);
    assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2']);
    assert.equal(active.html.includes(catalog['chat.turn_wait']), true, `${lang}: second review waiting`);
    assert.equal(active.html.includes(catalog['chat.byok_prior_uncertain']), true, `${lang}: prior warning before explicit new confirmation`);
    assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${lang}: not definitely unsent before confirmation`);

    const oldBox = active.box;
    const oldButton = active.button;
    active.button.click(); // Stop while ticket-2 cancellation receipt is pending
    await flush();
    const newBox = active.box;
    const newButton = active.button;
    const newStatus = active.status;
    assert.ok(newStatus, `${lang}: turn status node exists after Stop`);
    assert.equal(newStatus.getAttribute('role'), 'status');
    assert.equal(newStatus.getAttribute('data-byok-turn-status'), 'turn');
    assert.notEqual(newBox, oldBox, `${lang}: Stop redraw replaces old textarea`);
    assert.notEqual(newButton, oldButton, `${lang}: Stop redraw replaces old review button`);
    assert.deepEqual(state.cancels, ['ticket-2']);
    assert.equal(controlsOperable(active, catalog), true, `${lang}: stopped state editable/reviewable immediately`);
    assert.equal(active.html.includes(catalog['chat.turn_stopped']), true, `${lang}: ticket Stop preserves possible-send warning`);
    assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${lang}: not misleadingly unsent`);
    assert.equal(newBox.value, 'history draft edited');
    const callsAfterStop = calls.length;
    const cancelsAfterStop = state.cancels.length;

    oldBox.value = 'OLD NODE MUTATION';
    oldBox.dispatchEvent(new Event('input', { bubbles: true }));
    oldButton.click(); // repeated Stop on detached old DOM must be ignored by live()
    await flush();
    assert.equal(calls.length, callsAfterStop, `${lang}: old DOM input/repeated Stop sends no command`);
    assert.equal(state.cancels.length, cancelsAfterStop, `${lang}: old DOM repeated Stop cancels no extra ticket`);
    assert.equal(active.box, newBox, `${lang}: new DOM node remains current`);
    assert.equal(active.box.value, 'history draft edited', `${lang}: old node cannot alter new draft`);
    assert.equal(active.html.includes(catalog['chat.turn_stopped']), true, `${lang}: warning survives old DOM input`);

    typeInBox(active, 'history draft new DOM edited');
    assert.equal(active.box.value, 'history draft new DOM edited');
    assert.equal(active.html.includes(catalog['chat.turn_stopped']), true, `${lang}: new DOM edit keeps current warning before receipt`);
    assert.equal(calls.length, callsAfterStop, `${lang}: new DOM edit makes no command`);

    cancelSecond.resolve(false);
    await flush();
    assert.ok(active.status, `${lang}: turn status node must exist after late false receipt`);
    assert.equal(active.status, newStatus, `${lang}: late false receipt updates existing status node in place`);
    assert.equal(active.box, newBox, `${lang}: late false receipt must not replace active textarea`);
    assert.equal(active.button, newButton, `${lang}: late false receipt must not replace active review button`);
    assert.equal(active.status.textContent.includes(catalog['chat.byok_cancelled_after_uncertain']), true, `${lang}: late false receipt preserves historical prior-uncertain warning`);
    assert.equal(active.status.textContent.includes(catalog['chat.turn_cancelled']), false, `${lang}: must not claim nothing was ever sent`);
    assert.equal(active.status.textContent.includes(catalog['chat.turn_stopped']), false, `${lang}: replaced by explicit prior reminder`);
    assert.equal(active.status.textContent.includes(catalog['chat.turn_discarded']), false, `${lang}: old status replaced by reminder`);
    assert.equal(active.html.includes(catalog['chat.byok_cancelled_after_uncertain']), false, `${lang}: local status update does not rebuild innerHTML`);
    assert.equal(active.box.value, 'history draft new DOM edited', `${lang}: late receipt keeps new DOM edited draft`);

    oldBox.value = 'OLD NODE MUTATION 2';
    oldBox.dispatchEvent(new Event('input', { bubbles: true }));
    oldButton.click();
    await flush();
    assert.equal(active.box.value, 'history draft new DOM edited', `${lang}: detached old nodes still cannot alter draft`);
    assert.equal(calls.length, callsAfterStop, `${lang}: detached old nodes still send no command`);

    active.button.click(); // explicit next Review only
    await flush();
    assert.deepEqual(state.prepares, ['history draft 1', 'history draft edited', 'history draft new DOM edited']);
    assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2', 'ticket-3']);
    assert.equal(state.cancels.length, 1);
    assert.equal(active.html.includes(catalog['chat.turn_wait']), true, `${lang}: third review waiting`);
    assert.equal(active.html.includes(catalog['chat.byok_prior_uncertain']), true, `${lang}: prior warning remains visible before explicit confirmation`);
    assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${lang}: no definite-unsent copy before confirmation`);
    assert.equal(active.html.includes(catalog['chat.byok_cancelled_after_uncertain']), false, `${lang}: reminder not shown while new confirmation waits`);
    assert.equal(active.box.value, 'history draft new DOM edited');

    reviewThird.resolve('HISTORY NEW ANSWER');
    await flush();
    assert.equal(active.html.includes('HISTORY NEW ANSWER'), true, `${lang}: new reply shown`);
    assert.equal(active.html.includes(catalog['chat.turn_reply']), true, `${lang}: reply status shown`);
    assert.equal(active.html.includes(catalog['chat.turn_stopped']), false, `${lang}: warning clears normally after new reply`);
    assert.equal(active.html.includes(catalog['chat.byok_prior_uncertain']), false, `${lang}: prior reminder clears normally after new reply`);
    assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false);
    assert.equal(active.html.includes(catalog['chat.byok_cancelled_after_uncertain']), false);
    const callsAfterComplete = calls.length;
    await flush(10);
    assert.equal(calls.length, callsAfterComplete, `${lang}: no automatic retry after reply`);
    assert.equal(noSendOrSettings(), true, `${lang}: no local chat or settings command`);
    assert.equal(chat.draftText(), localDraft, `${lang}: local draft untouched`);
    assert.deepEqual(S.chat.messages, [localHistory], `${lang}: local history untouched`);
  }
});

// Pure-append synthetic regression: late old chat-byok/Stop callbacks after
// chat-local or clearChat cleanup and same-profile re-entry with a fresh idle draft.
// Fixture is fake-DOM/bridge only; asserts externally visible state, never GC.
const lateOldDraft = 'OLD-LATE-CALLBACK-DRAFT-MUST-NOT-RETURN';
const lateFreshDraft = 'FRESH-IDLE-DRAFT-MUST-STAY';

for (const cleanup of ['chat-local', 'clearChat']) {
  for (const oldCallback of ['chat-byok', 'stop']) {
    test(`late old ${oldCallback} callback after ${cleanup} cleanup is inert with a fresh idle draft`, async () => {
      resetFixture();
      const oldReview = deferred();
      const oldCancel = deferred();
      const oldPreview = deferred();
      const state = { checks: 0, prepares: [], reviews: [], cancels: [] };
      handler = async (cmd, req) => {
        if (cmd === 'byok_get') return profileA;
        if (cmd === 'byok_check_target') {
          state.checks += 1;
          if (oldCallback === 'chat-byok' && state.checks === 2) return oldPreview.promise;
          return profileA;
        }
        if (cmd === 'byok_prepare_turn') {
          state.prepares.push(req.text);
          return 'ticket-1';
        }
        if (cmd === 'byok_review_turn') {
          state.reviews.push(req.id);
          if (req.id === 'ticket-1') return oldReview.promise;
          throw new Error('unexpected review ticket');
        }
        if (cmd === 'byok_cancel_turn') {
          state.cancels.push(req.id);
          return oldCancel.promise;
        }
        throw new Error('unexpected bridge call');
      };
      let receiptSettled = false;
      void oldCancel.promise.then(() => { receiptSettled = true; }, () => { receiptSettled = true; });
      let previewSettled = false;
      void oldPreview.promise.then(() => { previewSettled = true; });

      const active = await openPreview('en', handler);
      await flush();
      typeInBox(active, lateOldDraft);
      active.button.click();
      await flush();
      assert.deepEqual(state.prepares, [lateOldDraft]);
      assert.deepEqual(state.reviews, ['ticket-1']);
      assert.deepEqual(state.cancels, []);

      let pendingOld = null;
      if (oldCallback === 'chat-byok') {
        pendingOld = actions['chat-byok']();
        await flush();
        assert.equal(state.checks, 2, 'old chat-byok recheck is waiting on the deferred preview');
        assert.deepEqual(state.cancels, ['ticket-1'], 'old chat-byok cancels its own busy ticket before cleanup');
      } else {
        active.button.click();
        await flush();
        assert.equal(state.checks, 1, 'Stop does not run a target recheck');
        assert.deepEqual(state.cancels, ['ticket-1'], 'Stop sends one pending cancel receipt');
        assert.equal(active.html.includes(en['chat.turn_stopped']), true, 'Stop warns while the receipt is pending');
      }

      const expectedMessages = cleanup === 'chat-local' ? [localHistory] : [];
      const expectedLocalDraft = cleanup === 'chat-local' ? localDraft : '';
      const callsBeforeCleanup = calls.length;
      if (cleanup === 'chat-local') {
        await actions['chat-local']();
      } else {
        chat.clearChat();
        chat.render();
      }
      await flush();
      const callsAfterCleanup = calls.length;
      assert.equal(callsAfterCleanup, callsBeforeCleanup, 'session cleanup adds zero bridge calls');

      await actions['chat-byok']();
      await flush();
      assert.equal(calls.length, callsAfterCleanup + 2, 'same-profile re-entry adds only byok_get and one target check call');
      assert.equal(state.checks, oldCallback === 'chat-byok' ? 3 : 2, 'same-profile re-entry performs one fresh target check');
      assert.equal(state.prepares.length, 1, 'cleanup and re-entry do not prepare the old draft');
      assert.equal(state.reviews.length, 1, 'cleanup and re-entry do not review the old ticket');
      assert.equal(state.cancels.length, 1, 'cleanup and re-entry do not add cancel calls');

      typeInBox(active, lateFreshDraft);
      await flush();
      const callsAfterFresh = calls.length;
      assert.equal(callsAfterFresh, callsAfterCleanup + 2, 'fresh idle draft input adds zero bridge calls');
      assert.equal(active.box.value, lateFreshDraft, 'fresh idle draft is in the new textarea');
      assert.equal(active.html.includes(lateOldDraft), false, 'old draft is not restored on re-entry');
      assert.equal(active.status.textContent, '', 'fresh idle draft has no old turn warning');
      assert.equal(active.html.includes(en['chat.turn_stopped']), false);
      assert.equal(active.html.includes(en['chat.turn_cancelled']), false);
      assert.equal(active.html.includes(en['chat.byok_prior_uncertain']), false);
      assert.equal(chat.draftText(), expectedLocalDraft, 'local chat draft is untouched or cleared only by clearChat');
      assert.deepEqual(S.chat.messages, expectedMessages, 'local history is untouched or cleared only by clearChat');
      assert.equal(noSendOrSettings(), true, 'no send or settings call before releasing the old callback');

      const boxBeforeRelease = active.box;
      const statusBeforeRelease = active.status;
      const htmlBeforeRelease = active.html;
      const statusTextBeforeRelease = active.status.textContent;
      const messagesBeforeRelease = S.chat.messages;
      const localDraftBeforeRelease = chat.draftText();

      oldCancel.resolve(false);
      await flush();
      assert.equal(receiptSettled, true, 'old cancel promise settles before final assertions');
      if (oldCallback === 'chat-byok') {
        oldPreview.resolve(profileA);
        await flush();
        assert.equal(previewSettled, true, 'old chat-byok preview promise settles before final assertions');
        await pendingOld;
        await flush();
      }

      assert.equal(active.box, boxBeforeRelease, 'late old callback does not replace the fresh textarea');
      assert.equal(active.status, statusBeforeRelease, 'late old callback does not replace the fresh status node');
      assert.equal(active.box.value, lateFreshDraft, 'fresh draft survives the late old callback');
      assert.equal(active.status.textContent, statusTextBeforeRelease, 'fresh idle status stays without old warning');
      assert.equal(active.html, htmlBeforeRelease, 'late old callback does not redraw the visible preview');
      assert.equal(active.html.includes(lateOldDraft), false, 'old draft never resurrects');
      assert.equal(chat.draftText(), localDraftBeforeRelease, 'late old callback does not change the local draft');
      assert.equal(S.chat.messages, messagesBeforeRelease, 'late old callback does not replace local history');
      assert.deepEqual(S.chat.messages, expectedMessages, 'late old callback leaves local history in its cleanup state');
      assert.equal(calls.length, callsAfterFresh, 'late old callback sends zero incremental bridge calls');
      assert.deepEqual(state.prepares, [lateOldDraft]);
      assert.deepEqual(state.reviews, ['ticket-1']);
      assert.deepEqual(state.cancels, ['ticket-1']);
      assert.equal(noSendOrSettings(), true, 'no automatic request or settings call after releasing the old callback');
    });
  }
}

test('control: released old cancel callbacks are observably wired for Stop and chat-byok', async () => {
  // Stop control: while the same stopped context is current, a false receipt
  // changes the visible status in place, proving the deferred release reaches the callback.
  resetFixture();
  const stopCancel = deferred();
  const stopReview = deferred();
  const stopState = { prepares: [], reviews: [], cancels: [] };
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
    if (cmd === 'byok_prepare_turn') { stopState.prepares.push(req.text); return 'ticket-1'; }
    if (cmd === 'byok_review_turn') { stopState.reviews.push(req.id); return stopReview.promise; }
    if (cmd === 'byok_cancel_turn') { stopState.cancels.push(req.id); return stopCancel.promise; }
    throw new Error('unexpected bridge call');
  };
  const stopView = await openPreview('en', handler);
  await flush();
  typeInBox(stopView, 'CONTROL STOP DRAFT');
  stopView.button.click();
  await flush();
  stopView.button.click();
  await flush();
  assert.deepEqual(stopState.cancels, ['ticket-1']);
  assert.equal(stopView.html.includes(en['chat.turn_stopped']), true);
  stopCancel.resolve(false);
  await flush();
  assert.equal(stopView.status.textContent.includes(en['chat.turn_cancelled']), true, 'same-context false Stop receipt visibly clears the warning');
  assert.equal(stopView.status.textContent.includes(en['chat.turn_stopped']), false);
  assert.equal(stopView.box.value, 'CONTROL STOP DRAFT');

  // chat-byok control: with the old recheck intent still current, a false receipt
  // clears the initially stopped parked-draft warning, proving this callback is wired too.
  resetFixture();
  const byokCancel = deferred();
  const byokPreview = deferred();
  const byokReview = deferred();
  const byokState = { checks: 0, prepares: [], reviews: [], cancels: [] };
  handler = async (cmd, req) => {
    if (cmd === 'byok_get') return profileA;
    if (cmd === 'byok_check_target') {
      byokState.checks += 1;
      if (byokState.checks === 2) return byokPreview.promise;
      return profileA;
    }
    if (cmd === 'byok_prepare_turn') { byokState.prepares.push(req.text); return 'ticket-1'; }
    if (cmd === 'byok_review_turn') { byokState.reviews.push(req.id); return byokReview.promise; }
    if (cmd === 'byok_cancel_turn') { byokState.cancels.push(req.id); return byokCancel.promise; }
    throw new Error('unexpected bridge call');
  };
  const byokView = await openPreview('en', handler);
  await flush();
  typeInBox(byokView, 'CONTROL BYOK DRAFT');
  byokView.button.click();
  await flush();
  const pendingControl = actions['chat-byok']();
  await flush();
  assert.equal(byokState.checks, 2);
  assert.deepEqual(byokState.cancels, ['ticket-1']);
  byokCancel.resolve(false);
  await flush();
  byokPreview.resolve(profileA);
  await flush();
  await pendingControl;
  await flush();
  assert.equal(byokView.box.value, 'CONTROL BYOK DRAFT');
  assert.equal(byokView.status.textContent, '', 'same-intent false chat-byok receipt clears the initial stopped warning');
  assert.equal(byokView.html.includes(en['chat.turn_stopped']), false);
  assert.equal(noSendOrSettings(), true);
});

// Pure-append synthetic regression: pending old BYOK callbacks stay inert across
// visible chat-local (local history/draft preserved), then an enabled simulated
// chat-clear action (synthetic local record and local draft cleared), then
// same-profile re-entry with a fresh idle draft before releasing the old callback.
// Fake DOM/bridge and synthetic local records only. The action functions are
// invoked directly after asserting the rendered enabled control; this does not
// exercise real main.js click dispatch, a real WebView2 click, or real clearing.
// Direct chat.clearChat() is NOT called anywhere in this appended test.
const actionOldDraft = 'OLD-ACTION-CLEAR-DRAFT-MUST-NOT-RETURN';
const actionFreshDraft = 'NEW-ACTION-CLEAR-FRESH-DRAFT-MUST-STAY';

for (const oldCallback of ['chat-byok', 'stop']) {
  test(`old ${oldCallback} callback stays inert after chat-local then enabled chat-clear action and fresh draft`, async () => {
    resetFixture();
    assert.equal(S.chat.messages.length > 0, true, 'synthetic local history starts non-empty');
    assert.equal(chat.draftText(), localDraft, 'synthetic local composer draft starts non-empty');
    const oldReview = deferred();
    const oldCancel = deferred();
    const oldPreview = deferred();
    const state = { checks: 0, prepares: [], reviews: [], cancels: [] };
    handler = async (cmd, req) => {
      if (cmd === 'byok_get') return profileA;
      if (cmd === 'byok_check_target') {
        state.checks += 1;
        if (oldCallback === 'chat-byok' && state.checks === 2) return oldPreview.promise;
        return profileA;
      }
      if (cmd === 'byok_prepare_turn') {
        state.prepares.push(req.text);
        return 'ticket-1';
      }
      if (cmd === 'byok_review_turn') {
        state.reviews.push(req.id);
        if (req.id === 'ticket-1') return oldReview.promise;
        throw new Error('unexpected review ticket');
      }
      if (cmd === 'byok_cancel_turn') {
        state.cancels.push(req.id);
        return oldCancel.promise;
      }
      throw new Error('unexpected bridge call');
    };
    let receiptSettled = false;
    void oldCancel.promise.then(() => { receiptSettled = true; }, () => { receiptSettled = true; });
    let previewSettled = false;
    void oldPreview.promise.then(() => { previewSettled = true; });

    const active = await openPreview('en', handler);
    await flush();
    typeInBox(active, actionOldDraft);
    active.button.click();
    await flush();
    assert.deepEqual(state.prepares, [actionOldDraft]);
    assert.deepEqual(state.reviews, ['ticket-1']);
    assert.deepEqual(state.cancels, []);

    let pendingOld = null;
    if (oldCallback === 'chat-byok') {
      pendingOld = actions['chat-byok']();
      await flush();
      assert.equal(state.checks, 2, 'old chat-byok recheck waits on deferred preview');
      assert.deepEqual(state.cancels, ['ticket-1'], 'old chat-byok cancels its busy ticket before cleanup');
    } else {
      active.button.click();
      await flush();
      assert.equal(state.checks, 1, 'Stop does not run a target check');
      assert.deepEqual(state.cancels, ['ticket-1'], 'Stop sends one pending cancel receipt');
      assert.equal(active.html.includes(en['chat.turn_stopped']), true, 'Stop warns while receipt is pending');
    }
    assert.equal(receiptSettled, false, 'old cancel receipt is still pending before chat-local');
    if (oldCallback === 'chat-byok') assert.equal(previewSettled, false, 'old preview is still pending before chat-local');

    // First transition: explicit public chat-local action (simulated action invocation;
    // rendered preview control exists; no real click is dispatched by this fake DOM).
    const previewLocalTag = active.html.match(/<button\b[^>]*\bdata-action="chat-local"[^>]*>/);
    assert.ok(previewLocalTag, 'preview renders the visible chat-local control');
    assert.equal(/\bdisabled\b/.test(previewLocalTag[0]), false, 'chat-local control is enabled');
    const callsBeforeLocal = calls.length;
    await actions['chat-local']();
    await flush();
    assert.equal(calls.length, callsBeforeLocal, 'chat-local action adds zero bridge calls');
    assert.equal(active.box, null, 'local Chat view has no BYOK textarea');
    assert.deepEqual(S.chat.messages, [localHistory], 'chat-local keeps synthetic local history non-empty');
    assert.equal(chat.draftText(), localDraft, 'chat-local keeps synthetic local composer draft');
    const localClearTag = active.html.match(/<button\b[^>]*\bdata-action="chat-clear"[^>]*>/);
    assert.ok(localClearTag, 'local Chat renders the chat-clear control');
    assert.equal(/\bdisabled\b/.test(localClearTag[0]), false, 'chat-clear control is enabled with non-empty local history');
    assert.equal(receiptSettled, false, 'old cancel receipt stays pending through chat-local');
    if (oldCallback === 'chat-byok') assert.equal(previewSettled, false, 'old preview stays pending through chat-local');

    // Second transition: invoke the registered chat-clear action (not chat.clearChat).
    // This simulates main.js dispatching the enabled [data-action=chat-clear] action;
    // real click dispatch is not exercised here.
    const callsBeforeClear = calls.length;
    await actions['chat-clear']();
    await flush();
    assert.equal(calls.length, callsBeforeClear, 'chat-clear action adds zero bridge calls');
    assert.deepEqual(S.chat.messages, [], 'chat-clear action clears only the synthetic local history record');
    assert.equal(chat.draftText(), '', 'chat-clear action clears the synthetic local composer draft');
    const clearedClearTag = active.html.match(/<button\b[^>]*\bdata-action="chat-clear"[^>]*>/);
    assert.ok(clearedClearTag, 'local Chat still renders the chat-clear control after clearing');
    assert.equal(/\bdisabled\b/.test(clearedClearTag[0]), true, 'chat-clear control is disabled after local history is empty');
    assert.equal(receiptSettled, false, 'old cancel receipt stays pending through chat-clear');
    if (oldCallback === 'chat-byok') assert.equal(previewSettled, false, 'old preview stays pending through chat-clear');

    // Same-profile re-entry after the enabled chat-clear action, then fresh idle draft.
    const callsBeforeReentry = calls.length;
    await actions['chat-byok']();
    await flush();
    assert.equal(calls.length, callsBeforeReentry + 2, 'same-profile re-entry adds only byok_get and one target check call');
    assert.equal(state.checks, oldCallback === 'chat-byok' ? 3 : 2, 're-entry performs one fresh check');
    assert.equal(state.prepares.length, 1, 're-entry does not prepare the old draft');
    assert.equal(state.reviews.length, 1, 're-entry does not review the old ticket');
    assert.equal(state.cancels.length, 1, 're-entry adds no cancel calls');

    typeInBox(active, actionFreshDraft);
    await flush();
    const callsAfterFresh = calls.length;
    assert.equal(callsAfterFresh, callsBeforeReentry + 2, 'typing fresh idle draft adds zero bridge calls');
    assert.equal(active.box.value, actionFreshDraft, 'fresh idle draft is in the new textarea');
    assert.equal(active.html.includes(actionOldDraft), false, 'old draft is not restored after clear and re-entry');
    assert.equal(active.status.textContent, '', 'fresh idle status has no old turn warning');
    assert.deepEqual(S.chat.messages, [], 'cleared synthetic local history does not reappear on re-entry');
    assert.equal(chat.draftText(), '', 'cleared synthetic local draft does not reappear on re-entry');
    assert.equal(noSendOrSettings(), true, 'no send or settings call before releasing old callback');

    const boxBeforeRelease = active.box;
    const statusBeforeRelease = active.status;
    const htmlBeforeRelease = active.html;
    const statusTextBeforeRelease = active.status.textContent;
    const messagesBeforeRelease = S.chat.messages;
    const localDraftBeforeRelease = chat.draftText();
    const checksBeforeRelease = state.checks;

    oldCancel.resolve(false);
    await flush();
    assert.equal(receiptSettled, true, 'old cancel promise settles before final assertions');
    if (oldCallback === 'chat-byok') {
      oldPreview.resolve(profileA);
      await flush();
      assert.equal(previewSettled, true, 'old preview promise settles before final assertions');
      await pendingOld;
      await flush();
    }

    assert.equal(active.box, boxBeforeRelease, 'late old callback does not replace fresh textarea');
    assert.equal(active.status, statusBeforeRelease, 'late old callback does not replace fresh status node');
    assert.equal(active.box.value, actionFreshDraft, 'fresh draft survives late old callback');
    assert.equal(active.status.textContent, statusTextBeforeRelease, 'fresh status stays without old warning');
    assert.equal(active.html, htmlBeforeRelease, 'late old callback does not redraw visible preview');
    assert.equal(active.html.includes(actionOldDraft), false, 'old draft never resurrects');
    assert.equal(S.chat.messages, messagesBeforeRelease, 'late old callback does not replace local history');
    assert.deepEqual(S.chat.messages, [], 'cleared local history stays empty after old callback release');
    assert.equal(chat.draftText(), localDraftBeforeRelease, 'late old callback does not change local draft');
    assert.equal(chat.draftText(), '', 'cleared local draft stays empty after old callback release');
    assert.equal(calls.length, callsAfterFresh, 'late old callback sends zero incremental bridge calls');
    assert.equal(state.checks, checksBeforeRelease, 'late old callback performs no target check');
    assert.deepEqual(state.prepares, [actionOldDraft]);
    assert.deepEqual(state.reviews, ['ticket-1']);
    assert.deepEqual(state.cancels, ['ticket-1']);
    assert.equal(noSendOrSettings(), true, 'no automatic outbound or settings call after old callback release');
  });
}

async function setupBusyTarget() {
  resetFixture();
  const review1 = deferred();
  const review2 = deferred();
  const cancel1 = deferred();
  const state = { prepares: [], reviews: [], cancels: [], checks: 0, current: profileA };
  handler = async (cmd, req) => {
    if (cmd === 'byok_get') return state.current;
    if (cmd === 'byok_check_target') { state.checks += 1; return state.current; }
    if (cmd === 'byok_prepare_turn') {
      state.prepares.push(req.text);
      return state.prepares.length === 1 ? 'ticket-1' : 'ticket-2';
    }
    if (cmd === 'byok_review_turn') {
      state.reviews.push(req.id);
      if (req.id === 'ticket-1') return review1.promise;
      if (req.id === 'ticket-2') return review2.promise;
      throw new Error('unexpected review ticket');
    }
    if (cmd === 'byok_cancel_turn') {
      state.cancels.push(req.id);
      return cancel1.promise;
    }
    throw new Error('unexpected bridge call ' + cmd);
  };
  const active = await openPreview('en', handler);
  await flush();
  typeInBox(active, 'same-target busy draft');
  active.button.click();
  await flush();
  assert.deepEqual(state.reviews, ['ticket-1']);
  const pendingRecheck = actions['chat-byok']();
  await flush();
  await pendingRecheck;
  await flush();
  assert.equal(active.box.value, 'same-target busy draft');
  assert.equal(controlsOperable(active, en), true);
  assert.equal(active.status.textContent.includes(en['chat.turn_stopped']), true,
    'before receipt the restored draft keeps the possible-send warning');
  return { active, state, review1, review2, cancel1 };
}

test('B1 late explicit false receipt after same-target restore clears warning in place', async () => {
  const { active, state, cancel1 } = await setupBusyTarget();
  const box = active.box;
  const status = active.status;
  cancel1.resolve(false);
  await flush();
  assert.equal(active.box, box, 'receipt updates status in place, not the textarea');
  assert.equal(active.status, status, 'receipt updates existing status node');
  assert.equal(active.status.textContent.includes(en['chat.turn_stopped']), false,
    'explicit not-handed receipt clears the restored possible-send warning');
  assert.equal(active.status.textContent, '', 'no prior uncertainty leaves empty status');
  assert.equal(active.box.value, 'same-target busy draft');
  assert.equal(controlsOperable(active, en), true);
  assert.deepEqual(state.prepares, ['same-target busy draft']);
  assert.deepEqual(state.reviews, ['ticket-1']);
  assert.deepEqual(state.cancels, ['ticket-1']);
  assert.equal(noSendOrSettings(), true);
});

for (const mode of ['true', 'reject', 'never']) {
  test(`B2 late ${mode} cancel receipt after restore keeps conservative warning`, async () => {
    const { active, review1, cancel1 } = await setupBusyTarget();
    if (mode === 'true') cancel1.resolve(true);
    if (mode === 'reject') cancel1.reject(new Error('synthetic cancel failure'));
    await flush();
    assert.equal(active.status.textContent.includes(en['chat.turn_stopped']), true,
      'handed off or unknown cancel retains the warning');
    assert.equal(active.box.value, 'same-target busy draft');
    review1.resolve('OLD ANSWER');
    await flush();
    assert.equal(active.html.includes('OLD ANSWER'), false);
  });
}

test('B3 late false receipt does not pollute an edit of the restored draft', async () => {
  const { active, state, cancel1 } = await setupBusyTarget();
  typeInBox(active, 'edited after restore');
  await flush();
  assert.equal(active.box.value, 'edited after restore');
  assert.equal(active.status.textContent.includes(en['chat.turn_stopped']), true,
    'edit itself keeps the current warning before the receipt');
  cancel1.resolve(false);
  await flush();
  assert.equal(active.box.value, 'edited after restore', 'edited draft stays intact');
  assert.equal(active.status.textContent.includes(en['chat.turn_stopped']), true,
    'old ticket does not clear the edited draft warning');
  assert.deepEqual(state.prepares, ['same-target busy draft']);
  assert.deepEqual(state.reviews, ['ticket-1']);
  assert.equal(noSendOrSettings(), true);
});

for (const mode of ['resend-pending', 'new-round-reply']) {
  test(`B4 late false receipt does not pollute ${mode}`, async () => {
    const { active, state, review1, review2, cancel1 } = await setupBusyTarget();
    active.button.click();
    await flush();
    assert.deepEqual(state.prepares, ['same-target busy draft', 'same-target busy draft'],
      'same-text explicit resend starts a second attempt');
    assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2']);
    assert.equal(active.status.textContent.includes(en['chat.turn_wait']), true);
    if (mode === 'new-round-reply') {
      review2.resolve('NEW ROUND ANSWER');
      await flush();
      assert.equal(active.html.includes('NEW ROUND ANSWER'), true);
      assert.equal(active.status.textContent.includes(en['chat.turn_reply']), true);
    }
    cancel1.resolve(false);
    await flush();
    if (mode === 'resend-pending') {
      assert.equal(active.status.textContent.includes(en['chat.turn_wait']), true,
        'old receipt leaves the new resend waiting');
      assert.equal(active.status.textContent.includes(en['chat.turn_stopped']), false);
      assert.equal(active.box.value, 'same-target busy draft');
    } else {
      assert.equal(active.html.includes('NEW ROUND ANSWER'), true, 'new reply stays visible');
      assert.equal(active.status.textContent.includes(en['chat.turn_reply']), true,
        'old receipt leaves the new round reply status untouched');
      assert.equal(active.status.textContent.includes(en['chat.turn_stopped']), false);
    }
    review1.resolve('OLD ANSWER MUST NOT SURFACE');
    await flush();
    assert.equal(active.html.includes('OLD ANSWER MUST NOT SURFACE'), false);
    assert.equal(noSendOrSettings(), true);
  });
}

test('B5 late false receipt does not leak across a config switch', async () => {
  const { active, state, cancel1 } = await setupBusyTarget();
  state.current = profileB;
  byokChanges.dispatchEvent(new Event('change'));
  await flush();
  await actions['chat-byok']();
  await flush();
  assert.match(active.html, /race-b\.invalid\/v1/);
  assert.equal(active.box.value, '');
  const callsBefore = calls.length;
  cancel1.resolve(false);
  await flush();
  assert.match(active.html, /race-b\.invalid\/v1/);
  assert.equal(active.box.value, '', 'old receipt does not restore the old draft');
  assert.equal(active.status.textContent.includes(en['chat.turn_stopped']), false);
  assert.equal(active.status.textContent.includes(en['chat.turn_cancelled']), false);
  assert.equal(calls.length, callsBefore, 'late receipt sends no bridge calls');
  assert.equal(noSendOrSettings(), true);
});

test('B6 false receipt while the recheck is pending still updates the restored draft', async () => {
  resetFixture();
  const review1 = deferred();
  const cancel1 = deferred();
  const check1 = deferred();
  const state = { prepares: [], reviews: [], cancels: [], checks: 0 };
  handler = async (cmd, req) => {
    if (cmd === 'byok_get') return profileA;
    if (cmd === 'byok_check_target') { state.checks += 1; return state.checks === 1 ? profileA : check1.promise; }
    if (cmd === 'byok_prepare_turn') { state.prepares.push(req.text); return 'ticket-1'; }
    if (cmd === 'byok_review_turn') { state.reviews.push(req.id); return review1.promise; }
    if (cmd === 'byok_cancel_turn') { state.cancels.push(req.id); return cancel1.promise; }
    throw new Error('unexpected bridge call ' + cmd);
  };
  const active = await openPreview('en', handler);
  await flush();
  typeInBox(active, 'pending recheck draft');
  active.button.click();
  await flush();
  assert.equal(state.checks, 1);
  const pendingRecheck = actions['chat-byok']();
  await flush();
  assert.deepEqual(state.cancels, ['ticket-1']);
  cancel1.resolve(false);
  await flush();
  check1.resolve(profileA);
  await pendingRecheck;
  await flush();
  assert.equal(active.box.value, 'pending recheck draft');
  assert.equal(active.status.textContent.includes(en['chat.turn_stopped']), false);
  assert.equal(active.status.textContent, '');
  assert.equal(noSendOrSettings(), true);
});

for (const mode of ['false-after-return', 'false-while-away', 'true-after-return', 'reject-after-return']) {
  test(`R1 same unchanged attempt keeps identity across navigation away and return (${mode})`, async () => {
    const { active, state, cancel1 } = await setupBusyTarget();
    chat.destroy();
    chat.render();
    await flush();
    assert.equal(active.box, null, 'navigation away leaves the local view');
    if (mode === 'false-while-away') {
      cancel1.resolve(false);
      await flush();
    }
    await actions['chat-byok']();
    await flush();
    assert.equal(active.box.value, 'same-target busy draft');
    assert.equal(controlsOperable(active, en), true);
    assert.equal(active.status.textContent.includes(en['chat.turn_stopped']),
      mode !== 'false-while-away',
      mode === 'false-while-away'
        ? 'early explicit false receipt clears warning before return'
        : 'returned unchanged attempt keeps warning before the late receipt');
    assert.deepEqual(state.prepares, ['same-target busy draft']);
    assert.deepEqual(state.reviews, ['ticket-1']);
    assert.deepEqual(state.cancels, ['ticket-1'], 'navigation and return add no cancel');
    const callsAfterReturn = calls.length;
    if (mode === 'false-after-return') cancel1.resolve(false);
    if (mode === 'true-after-return') cancel1.resolve(true);
    if (mode === 'reject-after-return') cancel1.reject(new Error('synthetic unknown cancel failure'));
    await flush();
    assert.ok(active.status, 'current status node still exists after late receipt');
    const live = active.status.textContent;
    if (mode.startsWith('false')) {
      assert.equal(live.includes(en['chat.turn_stopped']), false,
        'explicit not-handed receipt clears only the current warning across navigation');
      assert.equal(live, '', 'no independent prior risk leaves empty status');
    } else {
      assert.equal(live.includes(en['chat.turn_stopped']), true,
        'handed or unknown cancel keeps conservative warning across navigation');
    }
    assert.equal(active.box.value, 'same-target busy draft');
    assert.deepEqual(state.prepares, ['same-target busy draft']);
    assert.deepEqual(state.reviews, ['ticket-1']);
    assert.deepEqual(state.cancels, ['ticket-1']);
    assert.equal(calls.length, callsAfterReturn, 'late receipt adds zero bridge calls');
    assert.equal(noSendOrSettings(), true);
  });
}

for (const mode of ['false', 'true', 'reject']) {
  test(`R2 repeated Check again keeps the same attempt identity (${mode})`, async () => {
    const { active, state, cancel1 } = await setupBusyTarget();
    const callsBefore = calls.length;
    await actions['chat-byok']();
    await flush();
    assert.equal(active.box.value, 'same-target busy draft');
    assert.equal(controlsOperable(active, en), true);
    assert.equal(active.status.textContent.includes(en['chat.turn_stopped']), true,
      'repeated same-target recheck keeps warning before receipt');
    assert.equal(state.checks, 3, 'initial preview plus two same-target rechecks');
    assert.deepEqual(state.prepares, ['same-target busy draft']);
    assert.deepEqual(state.reviews, ['ticket-1']);
    assert.deepEqual(state.cancels, ['ticket-1'], 'repeated recheck reuses the one issued cancel');
    const addedCommands = calls.slice(callsBefore).map(([cmd]) => cmd)
      .filter((cmd) => ['byok_prepare_turn', 'byok_review_turn', 'byok_cancel_turn'].includes(cmd));
    assert.deepEqual(addedCommands, [], 'repeated recheck adds no send or cancel bridge call');
    const callsAfterRepeat = calls.length;
    if (mode === 'false') cancel1.resolve(false);
    if (mode === 'true') cancel1.resolve(true);
    if (mode === 'reject') cancel1.reject(new Error('synthetic unknown cancel failure'));
    await flush();
    assert.ok(active.status, 'status node exists after repeated-recheck receipt');
    if (mode === 'false') {
      assert.equal(active.status.textContent.includes(en['chat.turn_stopped']), false,
        'late explicit false clears the warning after repeated recheck');
      assert.equal(active.status.textContent, '');
    } else {
      assert.equal(active.status.textContent.includes(en['chat.turn_stopped']), true,
        'true or unknown cancel keeps conservative warning after repeated recheck');
    }
    assert.equal(active.box.value, 'same-target busy draft');
    assert.deepEqual(state.prepares, ['same-target busy draft']);
    assert.deepEqual(state.reviews, ['ticket-1']);
    assert.deepEqual(state.cancels, ['ticket-1']);
    assert.equal(calls.length, callsAfterRepeat, 'late receipt adds zero bridge calls');
    assert.equal(noSendOrSettings(), true);
  });
}

test('R3 existing independent risk is preserved when late false clears only the transient warning', async () => {
  resetFixture();
  const review2 = deferred();
  const cancel2 = deferred();
  const state = { prepares: [], reviews: [], cancels: [], checks: 0 };
  let ticketSeq = 0;
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
    if (cmd === 'byok_prepare_turn') {
      ticketSeq += 1;
      state.prepares.push(req.text);
      return 'ticket-' + ticketSeq;
    }
    if (cmd === 'byok_review_turn') {
      state.reviews.push(req.id);
      if (req.id === 'ticket-1') throw 'byok_after_handoff';
      if (req.id === 'ticket-2') return review2.promise;
      throw new Error('unexpected ticket');
    }
    if (cmd === 'byok_cancel_turn') {
      state.cancels.push(req.id);
      if (req.id === 'ticket-2') return cancel2.promise;
      throw new Error('unexpected cancel');
    }
    throw new Error('unexpected bridge call ' + cmd);
  };
  const active = await openPreview('en', handler);
  await flush();
  typeInBox(active, 'independent prior risk draft');
  active.button.click();
  await flush();
  assert.deepEqual(state.reviews, ['ticket-1']);
  assert.equal(active.status.textContent.includes(en['chat.turn_discarded']), true,
    'first independent possible-send warning is shown');
  active.button.click();
  await flush();
  assert.deepEqual(state.prepares, ['independent prior risk draft', 'independent prior risk draft']);
  assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2']);
  assert.equal(state.cancels.length, 0);
  await actions['chat-byok']();
  await flush();
  assert.deepEqual(state.cancels, ['ticket-2']);
  assert.equal(active.box.value, 'independent prior risk draft');
  assert.equal(active.status.textContent.includes(en['chat.turn_stopped']), true,
    'stacked transient warning is visible before receipt');
  cancel2.resolve(false);
  await flush();
  assert.equal(active.status.textContent.includes(en['chat.turn_stopped']), false,
    'late explicit false clears the transient stopped warning');
  assert.equal(active.status.textContent.includes(en['chat.byok_cancelled_after_uncertain']), true,
    'existing independent risk remains visible as prior-uncertain warning');
  assert.equal(active.box.value, 'independent prior risk draft');
  assert.deepEqual(state.prepares, ['independent prior risk draft', 'independent prior risk draft']);
  assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2']);
  assert.deepEqual(state.cancels, ['ticket-2']);
  review2.resolve('OLD INDEPENDENT RISK ANSWER MUST NOT SURFACE');
  await flush();
  assert.equal(active.html.includes('OLD INDEPENDENT RISK ANSWER MUST NOT SURFACE'), false);
  assert.equal(noSendOrSettings(), true);
});

function previewOnly(profile) {
  return async (cmd) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
    throw new Error('unexpected bridge call ' + cmd);
  };
}

async function parkEmptyRiskStatus(active, text, profile) {
  let releaseReview = null;
  let cancelCalls = 0;
  const cancel = deferred();
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
    if (cmd === 'byok_prepare_turn') {
      assert.deepEqual(Object.keys(req).sort(), ['expectedVersion', 'keyRef', 'text']);
      assert.equal(req.keyRef, profile.keyRef);
      assert.equal(req.text, text);
      return 'ticket-status-empty';
    }
    if (cmd === 'byok_review_turn') {
      assert.deepEqual(Object.keys(req), ['id']);
      assert.equal(req.id, 'ticket-status-empty');
      return new Promise((resolve) => { releaseReview = resolve; });
    }
    if (cmd === 'byok_cancel_turn') {
      assert.deepEqual(Object.keys(req), ['id']);
      assert.equal(req.id, 'ticket-status-empty');
      cancelCalls += 1;
      return cancel.promise;
    }
    throw new Error('unexpected bridge call ' + cmd);
  };
  await actions['chat-byok']();
  await flush();
  active.box.value = text;
  active.box.dispatchEvent(new Event('input'));
  await flush();
  active.button.click();
  await flush();
  assert.ok(releaseReview, 'busy review reached bridge with a pending ticket');
  assert.equal(cancelCalls, 0);
  chat.destroy();
  chat.render();
  assert.equal(active.box, null);
  assert.equal(cancelCalls, 1);
  return { active, cancel, releaseReview, cancelCalls: () => cancelCalls };
}

async function restoreAndRecheckEmptyRisk(active, profile) {
  handler = previewOnly(profile);
  await actions['chat-byok']();
  await flush();
  assert.equal(active.box.value, '', 'empty risk restores without old body text');
  assert.ok(active.status, 'restored preview has a persistent status node');
  assert.equal(active.status.textContent.includes(en['chat.turn_stopped']), true, 'restored warning present');
  handler = previewOnly(profile);
  await actions['chat-byok']();
  await flush();
  assert.equal(active.box.value, '', 'same-target recheck restores empty body');
  assert.ok(active.status, 'rechecked preview has a persistent status node');
  assert.equal(active.status.textContent.includes(en['chat.turn_stopped']), true, 'warning survives same-target recheck');
  return { box: active.box, button: active.button, status: active.status };
}

function assertLiveStatusOnly(live, context) {
  assert.equal(live.status.textContent.includes(en['chat.turn_stopped']), true, `${context}: warning remains in the same status node`);
  assert.equal(live.status.textContent.includes(en['chat.turn_failed']), false, `${context}: no turn_failed`);
  assert.equal(live.status.textContent.includes(en['chat.turn_cancelled']), false, `${context}: no turn_cancelled`);
  assert.equal(live.status.textContent.includes(en['chat.byok_prior_uncertain']), false, `${context}: no prior_uncertain`);
  assert.equal(live.status.textContent.includes(en['chat.byok_cancelled_after_uncertain']), false, `${context}: no cancelled_after_uncertain`);
}

test('S1 same-node status clears transient warning on late false after empty-risk recheck without replacing box or button', async () => {
  resetFixture();
  const active = await openPreview('en', async () => profileA);
  await flush();
  const parked = await parkEmptyRiskStatus(active, 'STATUS-OLD-BUSY-TEXT', profileA);
  const nodes = await restoreAndRecheckEmptyRisk(active, profileA);
  assertLiveStatusOnly(nodes, 'S1 after recheck');
  const before = calls.length;
  parked.cancel.resolve(false);
  await flush();
  assert.equal(calls.length, before, 'late false adds zero bridge calls');
  assert.equal(active.box, nodes.box, 'status update does not replace the textarea');
  assert.equal(active.button, nodes.button, 'status update does not replace the review button');
  assert.equal(active.status, nodes.status, 'status update uses the same status node');
  assert.equal(active.box.value, '', 'old busy body never returns');
  assert.equal(nodes.box.value.includes('STATUS-OLD-BUSY-TEXT'), false);
  assert.equal(nodes.status.textContent.includes(en['chat.turn_stopped']), false, 'transient warning cleared in the same node');
  assert.equal(nodes.status.textContent.includes(en['chat.turn_failed']), false);
  assert.equal(nodes.status.textContent.includes(en['chat.turn_cancelled']), false);
  assert.equal(nodes.status.textContent.includes(en['chat.byok_prior_uncertain']), false);
  assert.equal(nodes.status.textContent.includes(en['chat.byok_cancelled_after_uncertain']), false);
  assert.equal(nodes.status.textContent, '');
  parked.releaseReview('S1-LATE-REPLY');
  await flush();
  assert.equal(active.box.value, '');
});

for (const mode of ['true', 'pending', 'reject']) {
  test(`S2 same-node status keeps warning on late ${mode} receipt with zero bridge calls`, async () => {
    resetFixture();
    const active = await openPreview('en', async () => profileA);
    await flush();
    const parked = await parkEmptyRiskStatus(active, 'STATUS-TRUE-OLD-BUSY', profileA);
    const nodes = await restoreAndRecheckEmptyRisk(active, profileA);
    assertLiveStatusOnly(nodes, `S2 ${mode} after recheck`);
    const before = calls.length;
    if (mode === 'true') parked.cancel.resolve(true);
    if (mode === 'reject') parked.cancel.reject(new Error('synthetic cancel rejection'));
    await flush();
    assert.equal(calls.length, before, 'late true, pending, or rejected receipt adds zero bridge calls');
    assert.equal(active.box, nodes.box, 'box node is preserved');
    assert.equal(active.button, nodes.button, 'button node is preserved');
    assert.equal(active.status, nodes.status, 'status node is preserved');
    assertLiveStatusOnly(nodes, `S2 ${mode} after receipt`);
    assert.equal(active.box.value, '', 'old busy body never returns');
    assert.equal(nodes.box.value.includes('STATUS-TRUE-OLD-BUSY'), false);
    i18n.setLanguage('zh-CN');
    chat.render();
    assert.ok(active.status, 'zh redraw keeps a status node present');
    assert.equal(active.status.textContent.includes(zh['chat.turn_stopped']), true, 'zh warning displayed');
    assert.equal(active.status.textContent.includes(zh['chat.turn_failed']), false, 'zh no turn_failed false positive');
    assert.equal(active.box.value, '');
    parked.releaseReview('S2-LATE-REPLY');
    await flush();
    assert.equal(active.box.value, '');
  });
}

test('S3 same-node status retains independent prior risk after late false while clearing only transient warning', async () => {
  resetFixture();
  const releaseReview = { value: null };
  const cancel = deferred();
  let cancelCalls = 0;
  let ticketSeq = 0;
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
    if (cmd === 'byok_prepare_turn') {
      assert.deepEqual(Object.keys(req).sort(), ['expectedVersion', 'keyRef', 'text']);
      assert.equal(req.keyRef, profileA.keyRef);
      ticketSeq += 1;
      return 'ticket-status-prior-' + ticketSeq;
    }
    if (cmd === 'byok_review_turn') {
      assert.deepEqual(Object.keys(req), ['id']);
      if (req.id === 'ticket-status-prior-1') throw 'byok_after_handoff';
      if (req.id === 'ticket-status-prior-2') return new Promise((resolve) => { releaseReview.value = resolve; });
      throw new Error('unexpected review ticket');
    }
    if (cmd === 'byok_cancel_turn') {
      assert.deepEqual(Object.keys(req), ['id']);
      assert.equal(req.id, 'ticket-status-prior-2');
      cancelCalls += 1;
      return cancel.promise;
    }
    throw new Error('unexpected bridge call ' + cmd);
  };
  const active = await openPreview('en', handler);
  await flush();
  typeInBox(active, 'STATUS-PRIOR-BUSY');
  active.button.click();
  await flush();
  assert.equal(ticketSeq, 1);
  assert.equal(active.status.textContent.includes(en['chat.turn_discarded']), true, 'independent prior warning shown');
  active.button.click();
  await flush();
  assert.equal(ticketSeq, 2);
  assert.ok(releaseReview.value, 'busy second review reached bridge with a pending ticket');
  assert.equal(cancelCalls, 0);
  chat.destroy();
  chat.render();
  assert.equal(active.box, null);
  assert.equal(cancelCalls, 1);
  // The parked risk now has an independent prior source plus the transient token.
  const nodes = await restoreAndRecheckEmptyRisk(active, profileA);
  assertLiveStatusOnly(nodes, 'S3 after recheck');
  const before = calls.length;
  cancel.resolve(false);
  await flush();
  assert.equal(calls.length, before, 'late false adds zero bridge calls');
  assert.equal(active.box, nodes.box, 'box node is preserved');
  assert.equal(active.button, nodes.button, 'button node is preserved');
  assert.equal(active.status, nodes.status, 'status node is preserved');
  assert.equal(active.box.value, '', 'old busy body never returns');
  assert.equal(nodes.box.value.includes('STATUS-PRIOR-BUSY'), false);
  assert.equal(nodes.status.textContent.includes(en['chat.turn_stopped']), false, 'transient warning cleared');
  assert.equal(nodes.status.textContent.includes(en['chat.turn_failed']), false);
  assert.equal(nodes.status.textContent.includes(en['chat.turn_cancelled']), false);
  assert.equal(nodes.status.textContent.includes(en['chat.byok_prior_uncertain']), false);
  assert.equal(nodes.status.textContent.includes(en['chat.byok_cancelled_after_uncertain']), true, 'independent prior risk stays in the same node');
  assert.equal(nodes.status.textContent, en['chat.byok_cancelled_after_uncertain']);
  releaseReview.value('S3-LATE-REPLY');
  await flush();
  assert.equal(active.box.value, '');
});
