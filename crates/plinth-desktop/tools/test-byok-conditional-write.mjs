// Read-only synthetic bridge tests for the conditional-write frontend candidate.
// Reuses the existing round-trip fake-DOM/synthetic-bridge entry harness and targets
// actual candidate modules api.js 9cdadcfe and screens/chat.js 00f57f1a. Static only,
// not executed/imported by the authoring worker; no fs writes, temp files, network or
// timers. Version is an opaque non-empty string and never displayed or persisted.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const js = path.join(ui, 'js');

globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: true });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setTimeout = () => 1;
globalThis.clearTimeout = () => {};
globalThis.MutationObserver = class { observe() {} disconnect() {} };
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.HTMLDialogElement = class {};
globalThis.CSS = { escape: (s) => String(s) };

const PROFILE = Object.freeze({
  keyRef: 'ref-synthetic-local-boundary',
  baseUrl: 'https://roundtrip.invalid/v1',
  model: 'Model-Synthetic-Roundtrip',
});
const PROFILE_B = Object.freeze({
  keyRef: 'ref-synthetic-local-boundary-b',
  baseUrl: 'https://roundtrip-b.invalid/v1',
  model: 'Model-Synthetic-Roundtrip-B',
});
const LOCAL_DRAFT = 'LOCAL_DRAFT_ONLY_SENTINEL';
const LOCAL_HISTORY_SENTINEL = 'LOCAL_HISTORY_ONLY_SENTINEL';
const LOCAL_ANSWER_SENTINEL = 'LOCAL_ANSWER_ONLY_SENTINEL';
const VERSION_A = 'opaque-version-alpha-1';
const VERSION_B = 'opaque-version-beta-2';
const VERSION_C = 'opaque-version-gamma-3';

const calls = [];
const rawCalls = [];
const answers = [];
let ticketSeq = 0;
let currentView = null;
let localList = null;
let currentProfile = PROFILE;
let versionImpl = async () => VERSION_A;
let prepareImpl = async (req) => {
  if (typeof req?.expectedVersion !== 'string' || !req.expectedVersion) throw 'byok_stale';
  ticketSeq += 1;
  return `ticket-synthetic-${ticketSeq}`;
};
let reviewImpl = async (id) => {
  const answer = answers.shift();
  if (typeof answer !== 'string') throw 'byok_cancelled';
  return answer;
};

function clone(value) {
  return value === undefined ? undefined : structuredClone(value);
}

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args && args.req !== undefined ? clone(args.req) : undefined;
      calls.push([cmd, req]);
      rawCalls.push([cmd, clone(args)]);
      if (cmd === 'chat_capabilities') return { model: 'Model-Synthetic-Roundtrip', vision: false };
      if (cmd === 'byok_get' || cmd === 'byok_check_target') return clone(currentProfile);
      if (cmd === 'byok_get_turn_version') return await versionImpl();
      if (cmd === 'byok_prepare_turn') return await prepareImpl(req);
      if (cmd === 'byok_review_turn') return await reviewImpl(req.id);
      if (cmd === 'byok_cancel_turn') return false;
      if (cmd === 'chat_send') return 'chat-synthetic-id';
      if (cmd === 'settings_get') return {};
      throw new Error('unexpected synthetic bridge call ' + cmd);
    },
  },
  event: { listen: async () => () => {} },
};

const flush = async (n = 48) => { for (let i = 0; i < n; i += 1) await Promise.resolve(); };

function decodeHtml(s) {
  return String(s)
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'")
    .replace(/&amp;/g, '&');
}

function fakeEl(extra = {}) {
  const node = {
    classList: { add() {}, remove() {}, contains: () => false, toggle() {} },
    style: { setProperty() {} },
    dataset: {},
    children: [],
    offsetWidth: 0,
    hidden: false,
    textContent: '',
    innerHTML: '',
    append(child) { node.children.push(child); },
    remove() {},
    animate: () => ({ finished: Promise.resolve(), cancel() {} }),
    addEventListener() {},
    setAttribute() {},
    getAttribute: () => null,
    removeAttribute() {},
    querySelector: () => null,
    querySelectorAll: () => [],
    closest: () => null,
    contains: () => false,
    focus() {},
    replaceChildren() {},
    replaceWith() {},
    ...extra,
  };
  return node;
}

function control(id) {
  const c = new EventTarget();
  c.id = id;
  c.value = '';
  c.checked = false;
  c.disabled = false;
  c.classList = { add() {}, remove() {}, contains: () => false };
  c.style = { setProperty() {} };
  c.dataset = {};
  c.offsetWidth = 0;
  c.selectionStart = 0;
  c.selectionEnd = 0;
  c.focus = () => {};
  c.blur = () => {};
  c.setSelectionRange = () => {};
  c.click = () => c.dispatchEvent(new Event('click'));
  return c;
}

function tagFor(html, id) {
  const match = html.match(new RegExp('<[^>]*\\bid="' + id + '"[^>]*>'));
  return match ? match[0] : null;
}

function previewButtonDisabled(view) {
  const tag = tagFor(view.html, 'byok-round-preview');
  return !!(tag && /\bdisabled\b/.test(tag));
}

function textareaReadonly(view) {
  const tag = tagFor(view.html, 'byok-text');
  return !!(tag && /\breadonly\b/.test(tag));
}

function visiblePreview(view) {
  const match = view.html.match(/<pre\b[^>]*\bid="byok-round-preview-text"[^>]*>([\s\S]*?)<\/pre>/);
  if (!match) return null;
  const text = decodeHtml(match[1]).replace(/\r\n?/g, '\n');
  return text.startsWith('\n') ? text.slice(1) : text;
}

function composed(prevAsk, prevAnswer, current, round = 2) {
  return 'Previous round (selected Q&A)\n' +
    `User:\n${prevAsk}\n` +
    `Assistant:\n${prevAnswer}\n` +
    `Current message (round ${round}):\n${current}`;
}

function installView() {
  const view = fakeEl({ id: 'chat-view' });
  let html = '';
  let localInput = null;
  let byokText = null;
  let byokReview = null;
  let byokPreview = null;
  let byokPrevious = null;
  let previewNode = null;
  Object.defineProperty(view, 'innerHTML', {
    get: () => html,
    set: (value) => {
      html = String(value);
      localInput = null;
      byokText = null;
      byokReview = null;
      byokPreview = null;
      byokPrevious = null;
      previewNode = null;
      const ta = html.match(/<textarea\b[^>]*\bid="chat-in"[^>]*>([\s\S]*?)<\/textarea>/);
      if (ta) {
        localInput = fakeEl({ id: 'chat-in', value: decodeHtml(ta[1]) });
      }
      if (html.includes('id="byok-text"')) {
        byokText = control('byok-text');
      }
      if (html.includes('id="byok-review"')) {
        byokReview = control('byok-review');
      }
      if (html.includes('id="byok-round-preview"')) {
        byokPreview = control('byok-round-preview');
        byokPreview.disabled = previewButtonDisabled(view);
      }
      if (html.includes('id="byok-use-previous"')) {
        byokPrevious = control('byok-use-previous');
        const tag = tagFor(html, 'byok-use-previous');
        byokPrevious.checked = !!(tag && /\bchecked\b/.test(tag));
      }
      if (html.includes('id="byok-round-preview-text"')) {
        previewNode = {
          remove() {
            html = html.replace(/<pre\b[^>]*\bid="byok-round-preview-text"[^>]*>[\s\S]*?<\/pre>/, '');
          },
        };
      }
    },
  });
  view.contains = (node) => node === localInput || node === byokText || node === byokReview ||
    node === byokPreview || node === byokPrevious || node === view;
  view.replaceChildren = () => {
    html = '';
    localInput = null;
    byokText = null;
    byokReview = null;
    byokPreview = null;
    byokPrevious = null;
    previewNode = null;
  };
  Object.defineProperties(view, {
    localInput: { get: () => localInput },
    byokText: { get: () => byokText },
    byokReview: { get: () => byokReview },
    byokPreview: { get: () => byokPreview },
    byokPrevious: { get: () => byokPrevious },
    previewNode: { get: () => previewNode },
    html: { get: () => html },
  });
  return view;
}

localList = fakeEl({ id: 'chat-list', scrollTop: 0, scrollHeight: 0, clientHeight: 0 });
const toastHost = fakeEl({ id: 'toasts' });
const mainEl = fakeEl({ id: 'main', scrollTop: 0 });

globalThis.document = {
  documentElement: { lang: 'en', dataset: {}, style: { setProperty() {} } },
  hidden: false,
  activeElement: null,
  addEventListener() {},
  querySelector: (sel) => {
    if (sel === '[data-view=chat]') return currentView;
    if (sel === '#chat-list') return localList;
    if (sel === '#chat-in') return currentView ? currentView.localInput : null;
    if (sel === '#byok-text') return currentView ? currentView.byokText : null;
    if (sel === '#byok-review') return currentView ? currentView.byokReview : null;
    if (sel === '#byok-round-preview') return currentView ? currentView.byokPreview : null;
    if (sel === '#byok-use-previous') return currentView ? currentView.byokPrevious : null;
    if (sel === '#byok-round-preview-text') return currentView ? currentView.previewNode : null;
    if (sel === '#toasts') return toastHost;
    if (sel === '#main') return mainEl;
    if (sel === '#chat-space' || sel === '#chat-settings' || sel === '#chat-send') return null;
    return null;
  },
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
  getElementById: () => null,
};

const compose = await import(pathToFileURL(path.join(js, 'compose.js')).href);
const store = await import(pathToFileURL(path.join(js, 'store.js')).href);
const chat = await import(pathToFileURL(path.join(js, 'screens/chat.js')).href);
const apiModule = await import(pathToFileURL(path.join(js, 'api.js')).href);
const i18n = await import(pathToFileURL(path.join(js, 'i18n.js')).href);
const { S } = store;
const { actions } = chat;
const { api, byokChanges } = apiModule;
const en = JSON.parse(readFileSync(path.join(ui, 'i18n', 'en.json'), 'utf8'));
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n', 'zh-CN.json'), 'utf8'));
i18n.setCatalogs({ 'zh-CN': zh, en });
i18n.setLanguage('en');
await store.wire();
void compose;

async function setup() {
  chat.destroy();
  chat.clearChat();
  calls.length = 0;
  rawCalls.length = 0;
  answers.length = 0;
  ticketSeq = 0;
  currentProfile = PROFILE;
  versionImpl = async () => VERSION_A;
  prepareImpl = async (req) => {
    if (typeof req?.expectedVersion !== 'string' || !req.expectedVersion) throw 'byok_stale';
    ticketSeq += 1;
    return `ticket-synthetic-${ticketSeq}`;
  };
  reviewImpl = async (id) => {
    const answer = answers.shift();
    if (typeof answer !== 'string') throw 'byok_cancelled';
    return answer;
  };
  document.activeElement = null;
  S.settings = { chat: {} };
  S.instance = {
    state: 'running', name: 'Model-Synthetic-Roundtrip', alias: 'Model-Synthetic-Roundtrip',
    file: 'synthetic-roundtrip.gguf', pid: 4242, started_ms: 9000, ctx: 4096, vram_mb: 1024,
  };
  S.chat = {
    messages: [
      { role: 'user', content: LOCAL_HISTORY_SENTINEL, done: true },
      { role: 'assistant', content: LOCAL_ANSWER_SENTINEL, done: true },
    ],
    busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null,
  };
  currentView = installView();
  chat.onInput({ target: { id: 'chat-in', value: LOCAL_DRAFT } });
  chat.render();
  await flush(64);
  calls.length = 0;
  rawCalls.length = 0;
  return currentView;
}

async function enterByok(view) {
  await actions['chat-byok']();
  await flush(80);
  calls.length = 0;
  rawCalls.length = 0;
  return view;
}

function typeInBox(view, value) {
  assert.ok(view.byokText, 'BYOK textarea should be rendered');
  view.byokText.value = value;
  view.byokText.dispatchEvent(new Event('input', { bubbles: true }));
}

function togglePrevious(view, checked) {
  assert.ok(view.byokPrevious, 'previous-round checkbox should be rendered');
  view.byokPrevious.checked = checked;
  view.byokPrevious.dispatchEvent(new Event('change', { bubbles: true }));
}

async function clickReview(view) {
  assert.ok(view.byokReview, 'BYOK review button should be rendered');
  const before = calls.length;
  view.byokReview.click();
  await flush(96);
  return calls.slice(before);
}

test('version read has no request fields and conditional prepare/review envelopes are exact before native confirmation', async () => {
  const view = await setup();
  await enterByok(view);
  typeInBox(view, 'DRAFT_EXACT');
  answers.push('REPLY_AFTER_NATIVE_CONFIRM');
  calls.length = 0;
  rawCalls.length = 0;
  view.byokReview.click();
  await flush(128);
  assert.deepEqual(calls, [
    ['byok_get_turn_version', undefined],
    ['byok_prepare_turn', { keyRef: PROFILE.keyRef, text: 'DRAFT_EXACT', expectedVersion: VERSION_A }],
    ['byok_review_turn', { id: 'ticket-synthetic-1' }],
  ]);
  assert.deepEqual(rawCalls, [
    ['byok_get_turn_version', {}],
    ['byok_prepare_turn', { req: { keyRef: PROFILE.keyRef, text: 'DRAFT_EXACT', expectedVersion: VERSION_A } }],
    ['byok_review_turn', { req: { id: 'ticket-synthetic-1' } }],
  ]);
  assert.equal(view.html.includes('REPLY_AFTER_NATIVE_CONFIRM'), true);
  assert.equal(view.html.includes(VERSION_A), false, 'opaque version never rendered');
  assert.equal(view.byokText.value, '');
  assert.equal(calls.some((c) => c[0] === 'chat_send'), false);
});

test('missing or invalid version read fails closed without prepare; missing wrappers never fall back to legacy prepare', async () => {
  for (const badVersion of [async () => undefined, async () => '', async () => { throw 'byok_unavailable'; }]) {
    const view = await setup();
    await enterByok(view);
    typeInBox(view, 'KEEP_DRAFT_MISSING_VERSION');
    versionImpl = badVersion;
    calls.length = 0;
    rawCalls.length = 0;
    view.byokReview.click();
    await flush(96);
    assert.equal(calls.some((c) => c[0] === 'byok_prepare_turn'), false, 'no conditional prepare on missing version');
    assert.equal(calls.some((c) => c[0] === 'byok_review_turn'), false);
    assert.equal(view.byokText.value, 'KEEP_DRAFT_MISSING_VERSION');
    assert.equal(textareaReadonly(view), false, 'draft remains editable');
    assert.ok(view.html.includes(en['chat.turn_not_sent']));
    const settledCount = calls.length;
    await flush(64);
    assert.equal(calls.length, settledCount, 'no automatic retry');
  }

  for (const method of ['byokTurnVersion', 'prepareTurnConditional']) {
    const view = await setup();
    await enterByok(view);
    typeInBox(view, 'KEEP_DRAFT_MISSING_WRAPPER');
    const saved = api[method];
    delete api[method];
    try {
      calls.length = 0;
      rawCalls.length = 0;
      view.byokReview.click();
      await flush(96);
      assert.equal(calls.length, 0, 'missing wrapper must emit no version/prepare/review call');
      assert.equal(view.byokText.value, 'KEEP_DRAFT_MISSING_WRAPPER');
      assert.equal(textareaReadonly(view), false);
      assert.ok(view.html.includes(en['chat.turn_not_sent']));
    } finally {
      api[method] = saved;
    }
  }
});

test('Stop and target switch retire a pending version read; late version cannot auto-prepare', async () => {
  // Stop while waiting for version read (no ticket yet).
  let view = await setup();
  await enterByok(view);
  typeInBox(view, 'STOP_DRAFT');
  const stoppedVersion = deferred();
  versionImpl = () => stoppedVersion.promise;
  calls.length = 0;
  rawCalls.length = 0;
  view.byokReview.click();
  await flush(32);
  assert.deepEqual(calls.map((c) => c[0]), ['byok_get_turn_version']);
  view.byokReview.click();
  await flush(32);
  assert.equal(calls.some((c) => c[0] === 'byok_prepare_turn'), false);
  assert.ok(view.html.includes(en['chat.turn_cancelled']));
  stoppedVersion.resolve(VERSION_B);
  await flush(96);
  assert.equal(calls.some((c) => c[0] === 'byok_prepare_turn'), false, 'late version after Stop must not prepare');
  assert.equal(calls.some((c) => c[0] === 'byok_review_turn'), false);
  assert.equal(view.byokText.value, 'STOP_DRAFT');
  assert.ok(view.html.includes(en['chat.turn_cancelled']));

  // Target switch while waiting for version read.
  view = await setup();
  await enterByok(view);
  typeInBox(view, 'DRAFT_A');
  const switchedVersion = deferred();
  versionImpl = () => switchedVersion.promise;
  calls.length = 0;
  rawCalls.length = 0;
  view.byokReview.click();
  await flush(32);
  currentProfile = PROFILE_B;
  byokChanges.dispatchEvent(new Event('change'));
  await flush(48);
  await actions['chat-byok']();
  await flush(80);
  assert.ok(view.html.includes(PROFILE_B.model));
  const beforeLate = calls.length;
  switchedVersion.resolve(VERSION_A);
  await flush(96);
  assert.equal(calls.slice(beforeLate).some((c) => c[0] === 'byok_prepare_turn' || c[0] === 'byok_review_turn'), false);
  assert.equal(view.byokText.value, '');
  assert.ok(view.html.includes(PROFILE_B.model));
});

test('prepare STALE conflict keeps draft and prior handed warning editable with no auto retry; only explicit click re-reads and re-prepares', async () => {
  for (const lang of ['en', 'zh-CN']) {
    const catalog = lang === 'en' ? en : zh;
    for (const handedPrior of [false, true]) {
      i18n.setLanguage(lang);
      const view = await setup();
      await enterByok(view);
      const draft = handedPrior ? 'CONFLICT_DRAFT_WITH_PRIOR' : 'CONFLICT_DRAFT_NO_PRIOR';
      typeInBox(view, draft);
      let versionCalls = 0;
      let prepareCalls = 0;
      let reviewCalls = 0;
      versionImpl = async () => {
        versionCalls += 1;
        return `opaque-version-${versionCalls}`;
      };
      prepareImpl = async (req) => {
        assert.equal(typeof req.expectedVersion, 'string');
        prepareCalls += 1;
        if (handedPrior && prepareCalls === 1) { ticketSeq += 1; return `ticket-synthetic-${ticketSeq}`; }
        if (handedPrior && prepareCalls === 2) throw 'byok_stale';
        if (!handedPrior && prepareCalls === 1) throw 'byok_stale';
        ticketSeq += 1;
        return `ticket-synthetic-${ticketSeq}`;
      };
      reviewImpl = async (id) => {
        reviewCalls += 1;
        if (handedPrior && reviewCalls === 1) throw 'byok_after_handoff';
        return 'ANSWER_AFTER_EXPLICIT_RETRY';
      };
      calls.length = 0;
      rawCalls.length = 0;

      if (handedPrior) {
        // Handed contrast: an earlier handoff keeps its uncertain warning and is not not-sent.
        view.byokReview.click();
        await flush(128);
        assert.equal(versionCalls, 1);
        assert.equal(prepareCalls, 1);
        assert.equal(reviewCalls, 1);
        assert.ok(view.html.includes(catalog['chat.turn_discarded']), `${lang}: handed attempt keeps uncertain warning`);
        assert.equal(view.html.includes(catalog['chat.turn_not_sent']), false, `${lang}: handed attempt is not shown as not sent`);
        assert.equal(view.byokText.value, draft);
        assert.equal(textareaReadonly(view), false);
      }

      // Explicit click receives STALE before any ticket: definite not-sent, draft retained, no review.
      const beforeConflict = calls.length;
      view.byokReview.click();
      await flush(128);
      const expectedConflictVersion = versionCalls;
      assert.equal(versionCalls, handedPrior ? 2 : 1);
      assert.equal(prepareCalls, handedPrior ? 2 : 1);
      assert.equal(reviewCalls, handedPrior ? 1 : 0, 'STALE before ticket must not call review');
      const conflictSlice = calls.slice(beforeConflict);
      assert.deepEqual(conflictSlice.map((c) => c[0]), ['byok_get_turn_version', 'byok_prepare_turn']);
      assert.equal(conflictSlice[1][1].expectedVersion, `opaque-version-${expectedConflictVersion}`);
      assert.equal(conflictSlice.some((c) => c[0] === 'byok_review_turn'), false);
      assert.ok(view.html.includes(catalog['chat.turn_not_sent']), `${lang}: pre-ticket STALE uses existing not-sent copy`);
      assert.equal(view.html.includes(catalog['chat.turn_failed']), false, `${lang}: generic uncertain copy must not be used`);
      assert.equal(view.html.includes(catalog['chat.turn_stale']), false, `${lang}: post-ticket stale copy must not be used`);
      if (handedPrior) {
        assert.ok(view.html.includes(catalog['chat.byok_prior_uncertain']), `${lang}: prior uncertain warning kept separately`);
        assert.equal(view.html.includes(catalog['chat.turn_discarded']), false, `${lang}: prior warning replaces old status text`);
      } else {
        assert.equal(view.html.includes(catalog['chat.byok_prior_uncertain']), false, `${lang}: no prior warning when none existed`);
      }
      assert.equal(view.byokText.value, draft);
      assert.equal(textareaReadonly(view), false);
      const afterConflict = calls.length;
      await flush(96);
      assert.equal(calls.length, afterConflict, 'no automatic retry after conflict');
      assert.equal(versionCalls, handedPrior ? 2 : 1);
      assert.equal(prepareCalls, handedPrior ? 2 : 1);
      assert.equal(reviewCalls, handedPrior ? 1 : 0);

      // Only the next explicit click re-reads version, conditionally prepares, then native review.
      view.byokReview.click();
      await flush(128);
      assert.equal(versionCalls, handedPrior ? 3 : 2);
      assert.equal(prepareCalls, handedPrior ? 3 : 2);
      assert.equal(reviewCalls, handedPrior ? 2 : 1);
      const retrySlice = calls.slice(afterConflict);
      assert.deepEqual(retrySlice.map((c) => c[0]), ['byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn']);
      assert.equal(retrySlice[1][1].expectedVersion, `opaque-version-${versionCalls}`);
      assert.equal(retrySlice[2][1].id, `ticket-synthetic-${handedPrior ? 2 : 1}`);
      assert.ok(view.html.includes('ANSWER_AFTER_EXPLICIT_RETRY'));
      assert.equal(view.byokText.value, '');
      assert.equal(view.html.includes(catalog['chat.turn_not_sent']), false);
      if (handedPrior) assert.equal(view.html.includes(catalog['chat.byok_prior_uncertain']), false);
    }
  }
  i18n.setLanguage('en');
});

test('late old prepare STALE cannot overwrite new explicit input or restore old draft across target', async () => {
  // Same target: Stop old prepare attempt, new explicit input, then old STALE arrives late.
  let view = await setup();
  await enterByok(view);
  typeInBox(view, 'OLD_DRAFT');
  const oldPrepare = deferred();
  const newPrepare = deferred();
  let versionCalls = 0;
  let prepareCalls = 0;
  let reviewCalls = 0;
  versionImpl = async () => {
    versionCalls += 1;
    return versionCalls === 1 ? 'opaque-old-1' : 'opaque-new-2';
  };
  prepareImpl = async (req) => {
    prepareCalls += 1;
    if (prepareCalls === 1) return oldPrepare.promise;
    if (prepareCalls === 2) return newPrepare.promise;
    throw 'unexpected extra prepare';
  };
  reviewImpl = async () => {
    reviewCalls += 1;
    return 'NEW_ANSWER';
  };
  calls.length = 0;
  rawCalls.length = 0;
  view.byokReview.click();
  await flush(48);
  assert.equal(prepareCalls, 1);
  assert.equal(calls.filter((c) => c[0] === 'byok_prepare_turn')[0][1].expectedVersion, 'opaque-old-1');

  // Stop pending old prepare (no ticket id), then type new draft and explicitly review again.
  view.byokReview.click();
  await flush(32);
  assert.ok(view.html.includes(en['chat.turn_cancelled']));
  typeInBox(view, 'NEW_INPUT');
  view.byokReview.click();
  await flush(48);
  assert.equal(prepareCalls, 2);
  assert.equal(calls.filter((c) => c[0] === 'byok_prepare_turn').at(-1)[1].text, 'NEW_INPUT');
  assert.equal(calls.filter((c) => c[0] === 'byok_prepare_turn').at(-1)[1].expectedVersion, 'opaque-new-2');

  oldPrepare.reject('byok_stale');
  await flush(64);
  assert.equal(view.html.includes(en['chat.turn_cancelled']), false);
  assert.equal(view.html.includes(en['chat.turn_stale']), false);
  assert.equal(view.byokText.value, 'NEW_INPUT');
  assert.equal(reviewCalls, 0, 'old conflict cannot trigger review for new intent');
  assert.equal(calls.filter((c) => c[0] === 'byok_review_turn').length, 0);

  newPrepare.resolve('ticket-new-1');
  await flush(128);
  assert.equal(reviewCalls, 1);
  assert.equal(calls.filter((c) => c[0] === 'byok_review_turn').length, 1);
  assert.equal(calls.filter((c) => c[0] === 'byok_review_turn')[0][1].id, 'ticket-new-1');
  assert.ok(view.html.includes('NEW_ANSWER'));

  // Across target: old prepare STALE late cannot restore old draft on target B.
  view = await setup();
  await enterByok(view);
  typeInBox(view, 'OLD_TARGET_A');
  const oldCross = deferred();
  versionImpl = async () => 'opaque-old-cross';
  prepareImpl = async () => oldCross.promise;
  reviewImpl = async () => 'UNEXPECTED_REVIEW';
  calls.length = 0;
  rawCalls.length = 0;
  view.byokReview.click();
  await flush(48);
  assert.equal(calls.filter((c) => c[0] === 'byok_prepare_turn').length, 1);
  currentProfile = PROFILE_B;
  byokChanges.dispatchEvent(new Event('change'));
  await flush(48);
  await actions['chat-byok']();
  await flush(80);
  oldCross.reject('byok_stale');
  await flush(64);
  assert.equal(view.byokText.value, '', 'old target draft must not be restored on new target');
  assert.equal(calls.some((c) => c[0] === 'byok_review_turn'), false);
  assert.ok(view.html.includes(PROFILE_B.model));
});
// SYNTHETIC frontend-only stale-prepare / old-cancel-false cases (not native or real-machine timing).
// Backend precondition annotation for all four cases: new Review reads version V_old
// before old ticket A cancel effect C; C invalidates/clears A and bumps the slot version;
// prepare with V_old then rejects byok_stale and must not reach review. C returns exact
// false while A is pre-handoff; the old false JS receipt is delivered before or after the
// prepare rejection. The fake bridge models JS receipt order only, not host slot state.
const SYNTHETIC_EARLIER_DRAFT = 'earlier uncertain draft';
const SYNTHETIC_OLD_DRAFT = 'A old draft';
const SYNTHETIC_STALE_DRAFT = 'stale final draft';
const SYNTHETIC_OLD_ANSWER = 'OLD A ANSWER MUST NOT SURFACE';

async function syntheticWaitFor(predicate, label) {
  for (let i = 0; i < 2048; i += 1) {
    if (predicate()) return;
    await Promise.resolve();
  }
  throw new Error('synthetic bounded async condition not reached: ' + label);
}

async function syntheticBounded(promise, label) {
  let done = false;
  let value;
  let failure = null;
  promise.then(
    (settled) => { value = settled; done = true; },
    (error) => { failure = { error }; done = true; },
  );
  await syntheticWaitFor(() => done, label);
  if (failure !== null) throw failure.error;
  return value;
}

function syntheticInstallStatusProbe(view) {
  const originalQuery = view.querySelector.bind(view);
  let lastHtml = null;
  let node = null;
  let sequence = 0;
  const makeNode = (initial) => {
    const next = {
      nodeId: ++sequence,
      tagName: 'P',
      id: '',
      attributes: { role: 'status', 'data-byok-turn-status': 'turn' },
      textContent: initial,
      writeCount: 0,
      writes: [],
      getAttribute(key) {
        return Object.prototype.hasOwnProperty.call(this.attributes, key) ? this.attributes[key] : null;
      },
      setAttribute(key, value) { this.attributes[key] = String(value); },
    };
    let text = initial;
    Object.defineProperty(next, 'textContent', {
      configurable: true,
      get() { return text; },
      set(value) {
        text = String(value);
        next.writes.push(text);
        next.writeCount += 1;
      },
    });
    return next;
  };
  const sync = () => {
    if (view.html !== lastHtml || node === null) {
      lastHtml = view.html;
      const match = view.html.match(/<p\b[^>]*\bdata-byok-turn-status="turn"[^>]*>([\s\S]*?)<\/p>/);
      node = makeNode(match ? decodeHtml(match[1]) : '');
    }
    return node;
  };
  view.querySelector = (selector) => {
    if (selector === '[data-byok-turn-status="turn"]' || selector === '[data-byok-turn-status]') return sync();
    return originalQuery(selector);
  };
  return {
    text() { return sync().textContent; },
    snapshot() {
      const current = sync();
      return {
        nodeId: current.nodeId,
        text: current.textContent,
        writeCount: current.writeCount,
        writeTexts: current.writes.slice(),
        box: view.byokText,
      };
    },
  };
}

async function syntheticStalePrepareCase(earlierPrior, oldFalseTiming) {
  const context = `${earlierPrior ? 'earlier-prior' : 'no-earlier-prior'}/${oldFalseTiming}`;
  const view = await setup();
  const statusProbe = syntheticInstallStatusProbe(view);
  const savedVersionImpl = versionImpl;
  const savedPrepareImpl = prepareImpl;
  const savedReviewImpl = reviewImpl;
  await enterByok(view);
  const localDraftBefore = chat.draftText();
  const historyBefore = JSON.stringify(S.chat.messages);
  assert.equal(localDraftBefore, LOCAL_DRAFT, `${context}: local draft sentinel before`);
  assert.equal(S.chat.messages.some((m) => m.content === LOCAL_HISTORY_SENTINEL), true, `${context}: local history sentinel before`);
  assert.equal(S.chat.messages.some((m) => m.content === LOCAL_ANSWER_SENTINEL), true, `${context}: local answer sentinel before`);

  const bridge = window.__TAURI__.core;
  const originalInvoke = bridge.invoke;
  const originalCancelTurn = api.cancelTurn;
  const expectedOldVersion = earlierPrior ? 'opaque-version-3' : 'opaque-version-2';
  const events = [];
  const versions = [];
  const prepares = [];
  const reviews = [];
  const cancels = [];
  const oldReview = deferred();
  let oldReviewSettled = false;
  const prepareGate = deferred();
  prepareGate.promise.catch(() => {});
  let prepareGateSettled = false;
  const prepareReached = deferred();
  const cancelReached = deferred();
  let cancelTurnResult = null;
  let oldCancel = null;
  let oldCancelResolve = null;
  let oldCancelSettled = false;
  let cancelImpl = async () => false;
  let versionCalls = 0;
  let prepareCalls = 0;

  versionImpl = async () => {
    versionCalls += 1;
    const token = `opaque-version-${versionCalls}`;
    versions.push(token);
    events.push(`version-${versionCalls}`);
    return token;
  };
  prepareImpl = async (req) => {
    prepareCalls += 1;
    prepares.push({ text: req.text, expectedVersion: req.expectedVersion });
    events.push(`prepare-${prepareCalls}`);
    if (earlierPrior && prepareCalls === 1) {
      assert.equal(req.text, SYNTHETIC_EARLIER_DRAFT, `${context}: earlier prior draft`);
      assert.equal(req.expectedVersion, 'opaque-version-1', `${context}: earlier prior version`);
      return 'ticket-0';
    }
    if ((earlierPrior && prepareCalls === 2) || (!earlierPrior && prepareCalls === 1)) {
      assert.equal(req.text, SYNTHETIC_OLD_DRAFT, `${context}: old A draft`);
      assert.equal(req.expectedVersion, earlierPrior ? 'opaque-version-2' : 'opaque-version-1', `${context}: old A version`);
      return 'ticket-A';
    }
    if ((earlierPrior && prepareCalls === 3) || (!earlierPrior && prepareCalls === 2)) {
      assert.equal(req.text, SYNTHETIC_STALE_DRAFT, `${context}: rewritten draft`);
      assert.equal(req.expectedVersion, expectedOldVersion, `${context}: new prepare must use pre-cancel version`);
      prepareReached.resolve();
      return prepareGate.promise;
    }
    throw new Error(`${context}: unexpected prepare ${prepareCalls}`);
  };
  reviewImpl = async (id) => {
    reviews.push(id);
    events.push('review-' + id);
    if (earlierPrior && id === 'ticket-0') throw 'byok_after_handoff';
    if (id === 'ticket-A') return oldReview.promise;
    throw new Error(`${context}: unexpected review ${id}`);
  };
  cancelImpl = async (req) => {
    cancels.push(req.id);
    events.push('cancel-' + req.id);
    assert.equal(req.id, 'ticket-A', `${context}: cancel targets old ticket A`);
    oldCancel = deferred();
    oldCancelResolve = oldCancel.resolve;
    cancelReached.resolve(req.id);
    return oldCancel.promise;
  };
  api.cancelTurn = (id) => {
    const pending = originalCancelTurn(id);
    if (id === 'ticket-A') cancelTurnResult = pending;
    return pending;
  };
  bridge.invoke = async (cmd, args) => {
    if (cmd === 'byok_cancel_turn') {
      const req = args && args.req !== undefined ? clone(args.req) : undefined;
      calls.push([cmd, req]);
      rawCalls.push([cmd, clone(args)]);
      return await cancelImpl(req);
    }
    return originalInvoke(cmd, args);
  };

  try {
    if (earlierPrior) {
      typeInBox(view, SYNTHETIC_EARLIER_DRAFT);
      view.byokReview.click();
      await syntheticWaitFor(() => statusProbe.text().includes(en['chat.turn_discarded']), `${context}: earlier uncertain outcome displayed`);
      assert.equal(view.byokText.value, SYNTHETIC_EARLIER_DRAFT, `${context}: earlier draft kept editable`);
      assert.equal(textareaReadonly(view), false, `${context}: earlier draft not readonly`);
      assert.equal(chat.draftText(), LOCAL_DRAFT, `${context}: local draft untouched after earlier attempt`);
    }

    typeInBox(view, SYNTHETIC_OLD_DRAFT);
    view.byokReview.click();
    await syntheticWaitFor(() => reviews.includes('ticket-A') && statusProbe.text().includes(en['chat.turn_wait']), `${context}: old A review pending`);
    chat.destroy();
    await syntheticBounded(cancelReached.promise, `${context}: cancel invocation reached`);
    assert.ok(oldCancel, `${context}: old cancel deferred exists`);
    await actions['chat-byok']();
    await syntheticWaitFor(() => statusProbe.text().includes(en['chat.turn_stopped']), `${context}: old A warning restored on same-target return`);
    assert.equal(view.byokText.value, '', `${context}: in-flight retry text not restored as unsent draft`);
    typeInBox(view, SYNTHETIC_STALE_DRAFT);
    assert.equal(textareaReadonly(view), false, `${context}: draft editable before new Review`);
    assert.equal(chat.draftText(), LOCAL_DRAFT, `${context}: local draft untouched before new Review`);

    view.byokReview.click();
    await syntheticBounded(prepareReached.promise, `${context}: version read and prepare call reached`);
    const expectedVersions = earlierPrior
      ? ['opaque-version-1', 'opaque-version-2', 'opaque-version-3']
      : ['opaque-version-1', 'opaque-version-2'];
    const expectedPrepares = earlierPrior
      ? [
          { text: SYNTHETIC_EARLIER_DRAFT, expectedVersion: 'opaque-version-1' },
          { text: SYNTHETIC_OLD_DRAFT, expectedVersion: 'opaque-version-2' },
          { text: SYNTHETIC_STALE_DRAFT, expectedVersion: 'opaque-version-3' },
        ]
      : [
          { text: SYNTHETIC_OLD_DRAFT, expectedVersion: 'opaque-version-1' },
          { text: SYNTHETIC_STALE_DRAFT, expectedVersion: 'opaque-version-2' },
        ];
    assert.deepEqual(versions, expectedVersions, `${context}: exact version read order`);
    assert.deepEqual(prepares, expectedPrepares, `${context}: exact prepare request sequence`);
    const expectedPrefix = [
      ...(earlierPrior ? ['version-1', 'prepare-1', 'review-ticket-0'] : []),
      `version-${earlierPrior ? 2 : 1}`,
      `prepare-${earlierPrior ? 2 : 1}`,
      'review-ticket-A',
      'cancel-ticket-A',
      `version-${earlierPrior ? 3 : 2}`,
      `prepare-${earlierPrior ? 3 : 2}`,
    ];
    assert.deepEqual(events, expectedPrefix, `${context}: exact bridge event order`);
    events.push('cancel-effect-applied');
    assert.equal(view.byokText.value, SYNTHETIC_STALE_DRAFT, `${context}: draft retained before receipt`);
    assert.equal(textareaReadonly(view), true, `${context}: draft readonly while waiting before receipt`);

    if (oldFalseTiming === 'before-prepare-reject') {
      // Prior is present while new Review waits; old false receipt arrives before prepare STALE.
      assert.ok(statusProbe.text().includes(en['chat.turn_wait']), `${context}: waiting status before old false receipt`);
      assert.equal(statusProbe.text().includes(en['chat.byok_prior_uncertain']), true, `${context}: prior present while waiting before old false receipt`);
      const beforeReceipt = statusProbe.snapshot();
      oldCancelSettled = true;
      oldCancelResolve(false);
      const cancelValue = await syntheticBounded(cancelTurnResult, `${context}: old cancel IPC settled before prepare rejection`);
      assert.equal(cancelValue, false, `${context}: exact old cancel false`);
      if (earlierPrior) {
        await syntheticWaitFor(() => statusProbe.text().includes(en['chat.turn_wait']), `${context}: wait status remains after old false receipt`);
      } else {
        await syntheticWaitFor(
          () => statusProbe.text().includes(en['chat.turn_wait']) && !statusProbe.text().includes(en['chat.byok_prior_uncertain']),
          `${context}: old false receipt removes stale prior while wait remains before prepare rejection`,
        );
      }
      await flush(16);
      const afterReceipt = statusProbe.snapshot();
      const inPlaceWrite = afterReceipt.nodeId === beforeReceipt.nodeId && afterReceipt.writeCount > beforeReceipt.writeCount;
      if (inPlaceWrite) {
        assert.equal(afterReceipt.box, beforeReceipt.box, `${context}: in-place status update keeps textarea node identity`);
        assert.equal(afterReceipt.text, statusProbe.text(), `${context}: textContent write observed`);
      }
      if (!earlierPrior) {
        assert.equal(inPlaceWrite || afterReceipt.nodeId !== beforeReceipt.nodeId, true, `${context}: visible status change consumed old false receipt`);
      }
      assert.equal(statusProbe.text().includes(en['chat.byok_prior_uncertain']), earlierPrior, `${context}: reminder attribution after old false receipt while waiting`);
      assert.equal(view.byokText.value, SYNTHETIC_STALE_DRAFT, `${context}: waiting draft preserved`);
      assert.equal(textareaReadonly(view), true, `${context}: waiting draft remains readonly`);
      events.push('prepare-rejected');
      prepareGateSettled = true;
      prepareGate.reject('byok_stale');
      await syntheticWaitFor(() => statusProbe.text().includes(en['chat.turn_not_sent']), `${context}: prepare STALE rejection reaches UI`);
    } else {
      // Prepare STALE rejection arrives first; prove prior remains after rejection and before old false.
      events.push('prepare-rejected');
      prepareGateSettled = true;
      prepareGate.reject('byok_stale');
      await syntheticWaitFor(() => statusProbe.text().includes(en['chat.turn_not_sent']), `${context}: prepare STALE rejection reaches UI before old false receipt`);
      assert.equal(statusProbe.text().includes(en['chat.byok_prior_uncertain']), true, `${context}: prior remains after prepare STALE and before old false receipt`);
      assert.equal(oldCancelSettled, false, `${context}: old cancel still pending before receipt`);
      assert.equal(view.byokText.value, SYNTHETIC_STALE_DRAFT, `${context}: draft retained after rejection before old false receipt`);
      assert.equal(textareaReadonly(view), false, `${context}: draft editable after rejection before old false receipt`);
      assert.equal(statusProbe.text().includes(en['chat.turn_wait']), false, `${context}: wait retired before old false receipt`);
      const beforeReceipt = statusProbe.snapshot();
      oldCancelSettled = true;
      oldCancelResolve(false);
      const cancelValue = await syntheticBounded(cancelTurnResult, `${context}: late old cancel IPC settled after prepare rejection`);
      assert.equal(cancelValue, false, `${context}: exact late old cancel false`);
      if (earlierPrior) {
        await flush(16);
      } else {
        await syntheticWaitFor(
          () => statusProbe.text().includes(en['chat.turn_not_sent']) && !statusProbe.text().includes(en['chat.byok_prior_uncertain']),
          `${context}: late old false receipt removes stale prior after prepare STALE`,
        );
        await flush(16);
      }
      const afterReceipt = statusProbe.snapshot();
      const inPlaceWrite = afterReceipt.nodeId === beforeReceipt.nodeId && afterReceipt.writeCount > beforeReceipt.writeCount;
      if (inPlaceWrite) {
        assert.equal(afterReceipt.box, beforeReceipt.box, `${context}: late in-place status update keeps textarea node identity`);
        assert.equal(afterReceipt.text, statusProbe.text(), `${context}: late textContent write observed`);
      }
      if (!earlierPrior) {
        assert.equal(inPlaceWrite || afterReceipt.nodeId !== beforeReceipt.nodeId, true, `${context}: visible status change consumed late old false receipt`);
      }
      assert.equal(statusProbe.text().includes(en['chat.byok_prior_uncertain']), earlierPrior, `${context}: final reminder attribution after late old false receipt`);
    }
    await flush(16);

    assert.equal(statusProbe.text().includes(en['chat.turn_not_sent']), true, `${context}: current attempt definitely not sent`);
    for (const forbidden of ['chat.turn_stale', 'chat.turn_failed', 'chat.turn_stopped', 'chat.turn_cancelled', 'chat.turn_discarded']) {
      assert.equal(statusProbe.text().includes(en[forbidden]), false, `${context}: forbidden current status ${forbidden}`);
    }
    assert.equal(statusProbe.text().includes(en['chat.byok_prior_uncertain']), earlierPrior, `${context}: final reminder attribution`);
    assert.equal(statusProbe.text().includes(en['chat.turn_wait']), false, `${context}: wait status retired`);
    assert.equal(view.byokText.value, SYNTHETIC_STALE_DRAFT, `${context}: draft preserved without old draft restoration`);
    assert.equal(textareaReadonly(view), false, `${context}: draft remains editable`);
    assert.equal(view.html.includes('ticket-B'), false, `${context}: no new ticket rendered`);

    const expectedCalls = [
      ...(earlierPrior ? [
        ['byok_get_turn_version', undefined],
        ['byok_prepare_turn', { keyRef: PROFILE.keyRef, text: SYNTHETIC_EARLIER_DRAFT, expectedVersion: 'opaque-version-1' }],
        ['byok_review_turn', { id: 'ticket-0' }],
      ] : []),
      ['byok_get_turn_version', undefined],
      ['byok_prepare_turn', { keyRef: PROFILE.keyRef, text: SYNTHETIC_OLD_DRAFT, expectedVersion: earlierPrior ? 'opaque-version-2' : 'opaque-version-1' }],
      ['byok_review_turn', { id: 'ticket-A' }],
      ['byok_cancel_turn', { id: 'ticket-A' }],
      ['byok_get', undefined],
      ['byok_check_target', { keyRef: PROFILE.keyRef }],
      ['byok_get_turn_version', undefined],
      ['byok_prepare_turn', { keyRef: PROFILE.keyRef, text: SYNTHETIC_STALE_DRAFT, expectedVersion: expectedOldVersion }],
    ];
    assert.deepEqual(calls, expectedCalls, `${context}: exact full bridge calls including non-turn return calls`);
    assert.equal(rawCalls.length, expectedCalls.length, `${context}: exact raw call count`);
    assert.deepEqual(rawCalls.map(([cmd]) => cmd), expectedCalls.map(([cmd]) => cmd), `${context}: exact raw call command order`);
    assert.deepEqual(reviews, earlierPrior ? ['ticket-0', 'ticket-A'] : ['ticket-A'], `${context}: review calls only for explicit attempts`);
    assert.deepEqual(cancels, ['ticket-A'], `${context}: exactly one old cancel`);
    assert.equal(calls.some(([cmd]) => cmd === 'chat_send' || cmd === 'settings_set'), false, `${context}: no send or settings calls`);
    assert.equal(chat.draftText(), LOCAL_DRAFT, `${context}: local draft sentinel preserved`);
    assert.equal(JSON.stringify(S.chat.messages), historyBefore, `${context}: local history and answer sentinels preserved`);

    const callsBeforeOldReview = calls.length;
    oldReviewSettled = true;
    oldReview.resolve(SYNTHETIC_OLD_ANSWER);
    await syntheticBounded(oldReview.promise, `${context}: old review promise settled`);
    await flush(16);
    assert.equal(view.html.includes(SYNTHETIC_OLD_ANSWER), false, `${context}: late old answer never surfaces`);
    assert.equal(calls.length, callsBeforeOldReview, `${context}: no automatic retry or extra call after old review settlement`);
    assert.deepEqual(calls, expectedCalls, `${context}: exact calls unchanged after old review drain`);
    assert.equal(view.byokText.value, SYNTHETIC_STALE_DRAFT, `${context}: draft unchanged after old review drain`);
    assert.equal(statusProbe.text().includes(en['chat.byok_prior_uncertain']), earlierPrior, `${context}: reminder attribution unchanged after old review drain`);
    assert.equal(chat.draftText(), LOCAL_DRAFT, `${context}: local draft sentinel after old review drain`);
    assert.equal(JSON.stringify(S.chat.messages), historyBefore, `${context}: local history sentinel after old review drain`);
  } finally {
    bridge.invoke = originalInvoke;
    api.cancelTurn = originalCancelTurn;
    versionImpl = savedVersionImpl;
    prepareImpl = savedPrepareImpl;
    reviewImpl = savedReviewImpl;
    try {
      if (!oldReviewSettled) {
        oldReviewSettled = true;
        oldReview.resolve('SYNTHETIC_CLEANUP_OLD_ANSWER');
      }
    } catch (_) { /* synthetic cleanup */ }
    try {
      if (!prepareGateSettled) {
        prepareGateSettled = true;
        prepareGate.reject('byok_stale');
      }
    } catch (_) { /* synthetic cleanup */ }
    try {
      if (oldCancel && oldCancelResolve && !oldCancelSettled) {
        oldCancelSettled = true;
        oldCancelResolve(false);
      }
    } catch (_) { /* synthetic cleanup */ }
    await flush(8);
  }
}

test('synthetic no earlier prior with old cancel false before prepare STALE keeps current not sent, draft, status change witness and no retry', async () => {
  await syntheticStalePrepareCase(false, 'before-prepare-reject');
});

test('synthetic no earlier prior with prepare STALE before old cancel false keeps prior until receipt, then clears, draft and no retry', async () => {
  await syntheticStalePrepareCase(false, 'after-prepare-reject');
});

test('synthetic earlier prior with old cancel false before prepare STALE preserves earlier reminder, current not sent, draft and no retry', async () => {
  await syntheticStalePrepareCase(true, 'before-prepare-reject');
});

test('synthetic earlier prior with prepare STALE before old cancel false keeps prior before receipt, earlier reminder, draft and no retry', async () => {
  await syntheticStalePrepareCase(true, 'after-prepare-reject');
});
