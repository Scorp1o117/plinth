// Minimal adaptation of the three verified round-trip cases for the conditional-write
// interface candidate api.js 9cdadcfe and screens/chat.js 00f57f1a. Read-only synthetic
// bridge; no temp files, fs writes, network or timers. Version values are per-review
// opaque strings and never enter preview/messages/local send. Static only; not executed.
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
const LOCAL_DRAFT = 'LOCAL_DRAFT_ONLY_SENTINEL';
const LOCAL_HISTORY_SENTINEL = 'LOCAL_HISTORY_ONLY_SENTINEL';
const LOCAL_ANSWER_SENTINEL = 'LOCAL_ANSWER_ONLY_SENTINEL';
const E1 = 'EXTERNAL_DRAFT_ONE';
const A1 = 'SYNTHETIC_ANSWER_ONE';
const E2 = 'EXTERNAL_DRAFT_TWO';
const A2 = 'SYNTHETIC_ANSWER_TWO';
const E3 = 'EXTERNAL_DRAFT_DISCARDED';
const A3 = 'SYNTHETIC_ANSWER_THREE';
const A4 = 'SYNTHETIC_ANSWER_FOUR';
const NEW_CURRENT = 'NEW_CURRENT_ONLY';
const R4_CURRENT = 'ROUND_FOUR_CURRENT';

const calls = [];
const answers = [];
let ticketSeq = 0;
let versionSeq = 0;
const issuedVersions = [];
const preparedVersions = [];
let currentView = null;
let localList = null;

function clone(value) {
  return value === undefined ? undefined : structuredClone(value);
}

globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args && args.req !== undefined ? clone(args.req) : undefined;
      calls.push([cmd, req]);
      if (cmd === 'chat_capabilities') return { model: 'Model-Synthetic-Roundtrip', vision: false };
      if (cmd === 'byok_get' || cmd === 'byok_check_target') return clone(PROFILE);
      if (cmd === 'byok_get_turn_version') {
        assert.deepEqual(args, {}, 'byok_get_turn_version must carry no request fields');
        versionSeq += 1;
        const version = `opaque-version-${versionSeq}`;
        issuedVersions.push(version);
        return version;
      }
      if (cmd === 'byok_prepare_turn') {
        assert.equal(typeof req?.expectedVersion, 'string');
        assert.equal(req.expectedVersion, issuedVersions.at(-1), 'prepare must use the just-read per-transaction version');
        assert.equal(preparedVersions.includes(req.expectedVersion), false, 'opaque version is single-use per transaction');
        preparedVersions.push(req.expectedVersion);
        ticketSeq += 1;
        return `ticket-synthetic-${ticketSeq}`;
      }
      if (cmd === 'byok_review_turn') {
        const answer = answers.shift();
        if (typeof answer !== 'string') throw new Error('unexpected synthetic review');
        return answer;
      }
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
const i18n = await import(pathToFileURL(path.join(js, 'i18n.js')).href);
const { S } = store;
const { actions } = chat;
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
  answers.length = 0;
  ticketSeq = 0;
  versionSeq = 0;
  issuedVersions.length = 0;
  preparedVersions.length = 0;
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
  return currentView;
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

function assertReviewRound(slice, expectedText, expectedVersion, ticketId) {
  assert.deepEqual(slice.map((c) => c[0]), ['byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn']);
  const versions = slice.filter((c) => c[0] === 'byok_get_turn_version');
  const prepares = slice.filter((c) => c[0] === 'byok_prepare_turn');
  const reviews = slice.filter((c) => c[0] === 'byok_review_turn');
  assert.equal(versions.length, 1, 'exactly one version read per explicit review');
  assert.equal(prepares.length, 1, 'exactly one conditional prepare per explicit review');
  assert.equal(reviews.length, 1, 'exactly one native review per explicit review');
  assert.equal(versions[0][1], undefined, 'version read has no request payload');
  assert.deepEqual(prepares[0][1], {
    keyRef: PROFILE.keyRef, text: expectedText, expectedVersion,
  });
  assert.deepEqual(reviews[0][1], { id: ticketId });
}

test('explicit chat-local round-trip keeps local send local, clears stale external preview state, and sends only current explicit BYOK input', async () => {
  const view = await setup();
  answers.push(A1, A2, A3, A4);

  await actions['chat-byok']();
  await flush(80);
  assert.deepEqual(calls.map((c) => c[0]), ['byok_get', 'byok_check_target']);
  assert.equal(view.byokText.value, '', 'local draft must not populate the external textarea');
  assert.equal(view.html.includes(LOCAL_DRAFT), false, 'local draft must not render in BYOK preview');
  assert.equal(previewButtonDisabled(view), true, 'empty external draft must render a disabled visible preview button');
  assert.equal(view.byokPreview.disabled, true);

  typeInBox(view, E1);
  const first = await clickReview(view);
  assertReviewRound(first, E1, 'opaque-version-1', 'ticket-synthetic-1');
  assert.ok(view.html.includes(A1));
  assert.equal(view.byokText.value, '');
  assert.equal(chat.draftText(), LOCAL_DRAFT, 'local draft untouched by external review');

  typeInBox(view, E2);
  togglePrevious(view, true);
  const secondPreview = visiblePreview(view);
  assert.equal(secondPreview, composed(E1, A1, E2));
  const second = await clickReview(view);
  assertReviewRound(second, secondPreview, 'opaque-version-2', 'ticket-synthetic-2');
  assert.equal(secondPreview.includes('opaque-version'), false, 'version must not enter preview/message text');
  assert.ok(view.html.includes(A2));
  assert.equal(view.byokText.value, '');
  assert.equal(view.byokPrevious.checked, false);

  typeInBox(view, E3);
  togglePrevious(view, true);
  assert.ok(visiblePreview(view) && visiblePreview(view).includes(E3));
  const beforeLocal = calls.length;
  await actions['chat-local']();
  await flush(32);
  assert.equal(calls.slice(beforeLocal).length, 0, 'returning local makes no bridge call');
  assert.equal(view.localInput.value, LOCAL_DRAFT, 'local textarea restores local draft only');
  assert.equal(view.html.includes(E3), false, 'discarded external draft must not render in local chat');
  assert.equal(view.html.includes(A2), false, 'external answer must not render in local chat');

  const beforeSend = calls.length;
  await actions['chat-send']({ dataset: {} });
  await flush(96);
  const localSendCalls = calls.slice(beforeSend);
  assert.deepEqual(localSendCalls.map((c) => c[0]), ['chat_send']);
  const localMessages = localSendCalls[0][1].messages;
  assert.ok(localMessages.some((m) => m.role === 'user' && m.content === LOCAL_DRAFT));
  assert.ok(localMessages.some((m) => m.content === LOCAL_HISTORY_SENTINEL));
  assert.ok(localMessages.some((m) => m.content === LOCAL_ANSWER_SENTINEL));
  const localWire = JSON.stringify(localMessages);
  for (const sentinel of [E1, A1, E2, A2, E3, composed(E1, A1, E2)]) {
    assert.equal(localWire.includes(sentinel), false, 'local chat_send must exclude external draft or selected round text');
  }
  assert.equal(localWire.includes('opaque-version'), false, 'local chat_send must exclude version values');
  S.chat.busy = false;
  S.chat.id = null;

  const beforeReenter = calls.length;
  await actions['chat-byok']();
  await flush(96);
  assert.deepEqual(calls.slice(beforeReenter).map((c) => c[0]), ['byok_get', 'byok_check_target']);
  assert.equal(view.byokText.value, '', 're-entering same target after explicit local return starts with empty visible textarea');
  assert.equal(view.html.includes(LOCAL_DRAFT), false, 'local draft or local history must not enter BYOK after round-trip');
  assert.equal(view.html.includes(LOCAL_HISTORY_SENTINEL), false);
  assert.equal(previewButtonDisabled(view), true, 'empty visible textarea must expose a disabled preview button, not stale canPreview');
  assert.equal(view.byokPreview.disabled, true);
  assert.equal(visiblePreview(view), null, 'old external preview must not be visible after explicit return');
  assert.equal(view.html.includes(E3), false, 'discarded old external draft must not render on same-target re-entry');
  assert.equal(view.html.includes(A2), false, 'old external answer must not render on same-target re-entry');
  assert.ok(view.byokPrevious, 'completed rounds remain available for explicit selection');
  assert.equal(view.byokPrevious.checked, false, 'previous round selection is not inherited across explicit local return');
  assert.equal(calls.slice(beforeReenter).some((c) => ['byok_prepare_turn', 'byok_review_turn', 'chat_send', 'byok_get_turn_version'].includes(c[0])), false);

  const beforeEmpty = calls.length;
  view.byokReview.click();
  await flush(64);
  assert.equal(calls.length, beforeEmpty, 'explicit Review with empty visible textarea sends no command and does not reuse old draft');

  typeInBox(view, NEW_CURRENT);
  assert.equal(view.byokPreview.disabled, false, 'new explicit input enables preview');
  view.byokPreview.click();
  await flush(32);
  assert.equal(visiblePreview(view), NEW_CURRENT, 'visible preview contains only the new explicit input');
  const third = await clickReview(view);
  assertReviewRound(third, NEW_CURRENT, 'opaque-version-3', 'ticket-synthetic-3');
  assert.ok(view.html.includes(A3));
  assert.equal(chat.draftText(), '', 'local draft stays cleared after its explicit local send and is not repopulated by external review');

  typeInBox(view, R4_CURRENT);
  togglePrevious(view, true);
  const fourthPreview = visiblePreview(view);
  assert.equal(fourthPreview, composed(NEW_CURRENT, A3, R4_CURRENT, 4));
  assert.equal(fourthPreview.includes(E3), false);
  assert.equal(fourthPreview.includes(A2), false);
  assert.equal(fourthPreview.includes(LOCAL_DRAFT), false);
  const fourth = await clickReview(view);
  assertReviewRound(fourth, fourthPreview, 'opaque-version-4', 'ticket-synthetic-4');
  assert.ok(view.html.includes(A4));
  assert.equal(view.html.includes('opaque-version'), false, 'opaque version values must never be rendered');
});

test('route return via destroy restores parked external draft and rounds without inheriting previous selection', async () => {
  const view = await setup();
  answers.push(A1, A2);

  await actions['chat-byok']();
  await flush(80);
  typeInBox(view, E1);
  const firstRound = await clickReview(view);
  assertReviewRound(firstRound, E1, 'opaque-version-1', 'ticket-synthetic-1');
  assert.ok(view.html.includes(A1));

  typeInBox(view, E2);
  togglePrevious(view, true);
  const selected = visiblePreview(view);
  assert.equal(selected, composed(E1, A1, E2));

  const beforeLeave = calls.length;
  chat.destroy();
  await flush(32);
  assert.equal(calls.slice(beforeLeave).length, 0, 'idle route leave parks draft without bridge calls');
  chat.render();
  await flush(32);
  assert.equal(view.localInput.value, LOCAL_DRAFT, 'route leave keeps local draft');
  assert.equal(view.html.includes(E2), false, 'parked external draft does not enter local chat');

  const beforeReturn = calls.length;
  await actions['chat-byok']();
  await flush(96);
  assert.deepEqual(calls.slice(beforeReturn).map((c) => c[0]), ['byok_get', 'byok_check_target']);
  assert.equal(view.byokText.value, E2, 'same-target route return restores parked external draft');
  assert.equal(view.byokPrevious.checked, false, 'previous selection is cleared across route return');
  assert.equal(visiblePreview(view), null, 'no automatic preview or request on route return');
  assert.ok(view.byokPrevious, 'completed round stays available after route return');
  assert.equal(calls.slice(beforeReturn).some((c) => ['byok_prepare_turn', 'byok_review_turn', 'byok_get_turn_version'].includes(c[0])), false);

  const restoredReview = await clickReview(view);
  assertReviewRound(restoredReview, E2, 'opaque-version-2', 'ticket-synthetic-2');
  assert.equal(restoredReview.find((c) => c[0] === 'byok_prepare_turn')[1].text, E2, 'restored draft sends without old selected round');
  assert.ok(view.html.includes(A2));
});

test('same-target recheck restores draft and rounds but clears stale selection and preview', async () => {
  const view = await setup();
  answers.push(A1, A2);

  await actions['chat-byok']();
  await flush(80);
  typeInBox(view, E1);
  const firstRound = await clickReview(view);
  assertReviewRound(firstRound, E1, 'opaque-version-1', 'ticket-synthetic-1');
  assert.ok(view.html.includes(A1));

  typeInBox(view, E2);
  togglePrevious(view, true);
  assert.equal(visiblePreview(view), composed(E1, A1, E2));

  const beforeRecheck = calls.length;
  await actions['chat-byok']();
  await flush(96);
  assert.deepEqual(calls.slice(beforeRecheck).map((c) => c[0]), ['byok_check_target']);
  assert.equal(view.byokText.value, E2, 'same-target recheck restores committed draft');
  assert.ok(view.byokPrevious, 'same-target recheck keeps completed rounds');
  assert.equal(view.byokPrevious.checked, false, 'same-target recheck clears previous selection');
  assert.equal(visiblePreview(view), null, 'same-target recheck clears shown preview');
  assert.equal(calls.slice(beforeRecheck).some((c) => ['byok_prepare_turn', 'byok_review_turn', 'chat_send', 'byok_get_turn_version'].includes(c[0])), false);

  const recheckReview = await clickReview(view);
  assertReviewRound(recheckReview, E2, 'opaque-version-2', 'ticket-synthetic-2');
  assert.ok(view.html.includes(A2));
});
