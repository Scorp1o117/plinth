// Targeted synthetic UI tests for cross-round isolation of the scoped BYOK cancellation
// reminder (chat.byok_cancelled_after_uncertain). A prior uncertain outcome -> edited draft
// -> reconfirmation pending, then switching to target or session B must not let A's late
// cancellation/review result touch B's copy or draft, or send anything. Returning to A
// must not resurrect the old draft/reminder or attach it to a rebuilt draft; same-target
// discard/rebuild must not inherit the reminder. Uses real frontend modules in a
// disposable Node copy + synthetic in-memory Tauri bridge only; no WebView, real IPC,
// network, credentials, settings, models or engines.
import assert from 'node:assert/strict';
import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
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
let handler = async () => { throw new Error('unexpected bridge call'); };
globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args?.req;
      calls.push([cmd, req === undefined ? undefined : structuredClone(req)]);
      if (cmd === 'byok_get_turn_version') assert.deepEqual(args, {}, 'byok_get_turn_version must carry no request fields');
      return handler(cmd, req);
    },
  },
  event: { listen: async (name, fn) => { listeners[name] = (payload) => fn({ payload }); } },
};

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-byok-reminder-cross-round-'));
process.on('exit', () => { try { rmSync(dir, { recursive: true, force: true }); } catch {} });
for (const file of ['motion.js', 'util.js', 'routes.js', 'i18n.js', 'api.js', 'store.js', 'downloadreg.js', 'libroot.js', 'chat-context.js', 'compose.js', 'attachments.js', 'service-discovery.mjs']) {
  writeFileSync(path.join(dir, file), readFileSync(path.join(js, file)));
}
cpSync(path.join(js, 'screens'), path.join(dir, 'screens'), { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const store = await import(pathToFileURL(path.join(dir, 'store.js')).href);
const chat = await import(pathToFileURL(path.join(dir, 'screens/chat.js')).href);
const i18n = await import(pathToFileURL(path.join(dir, 'i18n.js')).href);
const { byokChanges } = await import(pathToFileURL(path.join(dir, 'api.js')).href);
const { S } = store;
const { actions } = chat;
const en = JSON.parse(readFileSync(path.join(ui, 'i18n', 'en.json'), 'utf8'));
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n', 'zh-CN.json'), 'utf8'));
i18n.setCatalogs({ 'zh-CN': zh, en });
await store.wire();
rmSync(dir, { recursive: true, force: true });

const REMINDER_KEY = 'chat.byok_cancelled_after_uncertain';
const flush = async (n = 6) => { for (let i = 0; i < n; i++) await new Promise((r) => setImmediate(r)); };
const profileA = { keyRef: 'ref-cross-round-a', baseUrl: 'https://a.invalid/v1', model: 'Model-A' };
const profileB = { keyRef: 'ref-cross-round-b', baseUrl: 'https://b.invalid/v1', model: 'Model-B' };
const localHistory = { role: 'user', content: 'local history must stay local', done: true };
const localDraft = 'local draft must stay untouched';

function installView() {
  const view = fakeEl();
  let html = '';
  let box = null;
  let button = null;
  Object.defineProperty(view, 'innerHTML', {
    get: () => html,
    set: (value) => {
      html = String(value);
      box = html.includes('id="byok-text"') ? new EventTarget() : null;
      if (html.includes('id="byok-review"')) {
        const self = new EventTarget();
        self.click = () => self.dispatchEvent(new Event('click'));
        button = self;
      } else {
        button = null;
      }
    },
  });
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
  };
}

function resetChat() {
  handler = async () => undefined;
  chat.destroy();
  chat.clearChat();
  calls.length = 0;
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
  return active;
}

async function submitDraft(active, text) {
  active.box.value = text;
  active.box.dispatchEvent(new Event('input'));
  const before = calls.length;
  active.button.click();
  await flush();
  return calls.slice(before);
}

const noSendOrSettings = () => calls.some(([cmd]) => cmd === 'chat_send' || cmd === 'set_settings');
const noWarningPhrase = (catalog, lang, html) => {
  assert.equal(html.includes(catalog[REMINDER_KEY]), false, `${lang}: no scoped reminder`);
  const warning = lang === 'en'
    ? /check the service's (available )?records first|manual resend may duplicate/i
    : /请先查服务(端可用)?记录|手动重发可能重复/;
  assert.doesNotMatch(html, warning, `${lang}: no records/duplicate warning phrase`);
};

// Creates the controlled bridge shared by the cross-round scenarios. Text selects the
// deterministic ticket; only the first attempt (ticket-A1) fails with post-handoff
// uncertainty, and the second A attempt can be held in review or in cancel.
function makeHandler() {
  const state = { current: profileA, versions: [], releases: {}, cancels: [], reviews: [] };
  let versionSeq = 0;
  let lastVersion = null;
  const usedVersions = new Set();
  state.handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return state.current;
    if (cmd === 'byok_get_turn_version') {
      assert.equal(req, undefined, 'version read carries no request fields');
      versionSeq += 1;
      lastVersion = `opaque-version-${versionSeq}`;
      state.versions.push(lastVersion);
      return lastVersion;
    }
    if (cmd === 'byok_prepare_turn') {
      assert.deepEqual(Object.keys(req).sort(), ['expectedVersion', 'keyRef', 'text'], 'prepare request carries exact keyRef, text, expectedVersion fields');
      assert.equal(req.expectedVersion, lastVersion, 'prepare must use the immediately preceding per-transaction version');
      assert.equal(usedVersions.has(req.expectedVersion), false, 'opaque version is single-use per transaction');
      usedVersions.add(req.expectedVersion);
      const ids = {
        'A original draft': 'ticket-A1',
        'A edited draft': 'ticket-A2',
        'B draft': 'ticket-B1',
        'B session draft': 'ticket-BS1',
        'A rebuilt draft': 'ticket-A3',
        'B rebuilt draft': 'ticket-B3',
      };
      if (!ids[req.text]) throw new Error(`unexpected draft text ${req.text}`);
      return ids[req.text];
    }
    if (cmd === 'byok_review_turn') {
      state.reviews.push(req.id);
      if (req.id === 'ticket-A1') throw 'byok_after_handoff';
      if (req.id === 'ticket-A2') return new Promise((resolve, reject) => { state.releases.aReview = { resolve, reject }; });
      if (req.id === 'ticket-B1') return new Promise((resolve, reject) => { state.releases.bReview = { resolve, reject }; });
      if (req.id === 'ticket-BS1') return new Promise((resolve, reject) => { state.releases.bsReview = { resolve, reject }; });
      throw 'byok_cancelled';
    }
    if (cmd === 'byok_cancel_turn') {
      state.cancels.push(req.id);
      if (req.id === 'ticket-A2') return new Promise((resolve) => { state.releases.aCancel = resolve; });
      return false;
    }
    throw new Error(`unexpected bridge call ${cmd}`);
  };
  return state;
}

async function enterPendingSecond(lang, active, state, mode) {
  const first = await submitDraft(active, 'A original draft');
  assert.deepEqual(first, [
    ['byok_get_turn_version', undefined],
    ['byok_prepare_turn', { keyRef: profileA.keyRef, text: 'A original draft', expectedVersion: 'opaque-version-1' }],
    ['byok_review_turn', { id: 'ticket-A1' }],
  ], `${lang}/${mode}: first A attempt reads one opaque version then prepares and reviews`);
  assert.deepEqual(state.versions, ['opaque-version-1'], `${lang}/${mode}: first attempt used one opaque version`);
  assert.equal(active.html.includes(lang === 'en' ? en['chat.turn_discarded'] : zh['chat.turn_discarded']), true,
    `${lang}/${mode}: first A attempt has the ordinary uncertain warning`);
  active.box.value = 'A edited draft';
  active.box.dispatchEvent(new Event('input'));
  const second = await submitDraft(active, 'A edited draft');
  assert.deepEqual(second, [
    ['byok_get_turn_version', undefined],
    ['byok_prepare_turn', { keyRef: profileA.keyRef, text: 'A edited draft', expectedVersion: 'opaque-version-2' }],
    ['byok_review_turn', { id: 'ticket-A2' }],
  ], `${lang}/${mode}: second A confirmation reads a fresh opaque version then uses a fresh ticket and edited text`);
  assert.deepEqual(state.versions, ['opaque-version-1', 'opaque-version-2'], `${lang}/${mode}: second attempt read a fresh opaque version`);
  assert.equal(typeof state.releases.aReview?.resolve, 'function', `${lang}/${mode}: A second review is pending`);
  assert.equal(active.html.includes(lang === 'en' ? en['chat.turn_wait'] : zh['chat.turn_wait']), true,
    `${lang}/${mode}: second confirmation waits on the host`);
  if (mode === 'stop-pending') {
    active.button.click();
    await flush();
    assert.equal(typeof state.releases.aCancel, 'function', `${lang}/${mode}: stop awaits the cancel result`);
    assert.deepEqual(state.cancels, ['ticket-A2'], `${lang}/${mode}: stop cancels the fresh A ticket once`);
    // While cancel is pending, the draft ownership stays A's pending edited draft.
    assert.equal(active.box.value, 'A edited draft');
  }
}

test('target switch while A reconfirmation is pending: late A cancel/review results leave B unchanged, and returning A does not inherit the reminder', async () => {
  for (const lang of ['en', 'zh-CN']) {
    const catalog = lang === 'en' ? en : zh;
    assert.equal(typeof catalog[REMINDER_KEY], 'string', `${lang}: dedicated reminder key exists`);
    for (const mode of ['review-pending', 'stop-pending']) {
      resetChat();
      const state = makeHandler();
      const active = await openPreview(lang, state.handler);
      await enterPendingSecond(lang, active, state, mode);

      // Switch the saved target to B while A's second confirmation/cancel is still pending.
      state.current = profileB;
      byokChanges.dispatchEvent(new Event('change'));
      await flush();
      assert.equal(state.cancels.filter((id) => id === 'ticket-A2').length, 1, `${lang}/${mode}: target change retires A's ticket once`);
      assert.equal(typeof state.releases.aCancel, 'function', `${lang}/${mode}: A cancel result is still pending`);
      await actions['chat-byok']();
      await flush();
      assert.match(active.html, /b\.invalid\/v1/, `${lang}/${mode}: target B verified`);
      assert.equal(active.box.value, '', `${lang}/${mode}: B starts with no A draft`);
      assert.equal(active.html.includes('A edited draft'), false, `${lang}/${mode}: A draft is not rendered on B`);
      noWarningPhrase(catalog, lang, active.html);
      assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${lang}/${mode}: B has no cancelled status`);
      assert.equal(active.html.includes(catalog['chat.turn_discarded']), false, `${lang}/${mode}: B has no uncertain status`);
      assert.equal(active.html.includes(catalog['chat.turn_stopped']), false, `${lang}/${mode}: B has no stop status`);
      assert.equal(active.html.includes(catalog['chat.turn_wait']), false, `${lang}/${mode}: B is not waiting on A review`);

      // B has its own fresh pending confirmation; A's late results arrive while B waits.
      active.box.value = 'B draft';
      active.box.dispatchEvent(new Event('input'));
      const beforeB = calls.length;
      active.button.click();
      await flush(); await flush();
      assert.deepEqual(calls.slice(beforeB), [
        ['byok_get_turn_version', undefined],
        ['byok_prepare_turn', { keyRef: profileB.keyRef, text: 'B draft', expectedVersion: 'opaque-version-3' }],
        ['byok_review_turn', { id: 'ticket-B1' }],
      ], `${lang}/${mode}: B confirmation reads a fresh opaque version and uses B's own fresh ticket`);
      assert.deepEqual(state.versions, ['opaque-version-1', 'opaque-version-2', 'opaque-version-3'], `${lang}/${mode}: B confirmation read a fresh opaque version`);
      assert.equal(typeof state.releases.bReview?.resolve, 'function', `${lang}/${mode}: B review is pending`);
      assert.equal(active.html.includes(catalog['chat.turn_wait']), true, `${lang}/${mode}: B waits on its own confirmation`);
      const beforeLateA = calls.length;

      // A's late result can be either cancellation or an old review reply; neither may touch B.
      if (mode === 'review-pending') state.releases.aReview.reject('byok_cancelled');
      else state.releases.aReview.resolve('A LATE REVIEW REPLY');
      if (state.releases.aCancel) state.releases.aCancel(false);
      await flush(); await flush();
      assert.equal(calls.length, beforeLateA, `${lang}/${mode}: late A results trigger no extra bridge call`);
      assert.match(active.html, /b\.invalid\/v1/, `${lang}/${mode}: B target still shown after late A results`);
      assert.equal(active.html.includes(catalog['chat.turn_wait']), true, `${lang}/${mode}: B waiting copy survives late A results`);
      assert.equal(active.box.value, 'B draft', `${lang}/${mode}: B draft survives late A results`);
      assert.equal(active.html.includes('A edited draft'), false, `${lang}/${mode}: A text does not leak into B after late results`);
      assert.equal(active.html.includes('A LATE REVIEW REPLY'), false, `${lang}/${mode}: late A review reply not rendered in B`);
      noWarningPhrase(catalog, lang, active.html);
      assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${lang}/${mode}: B copy not replaced by A cancelled`);
      assert.equal(active.html.includes(catalog['chat.turn_discarded']), false, `${lang}/${mode}: B copy not replaced by A discarded`);

      // B's own first cancellation keeps the ordinary static copy, never A's scoped reminder.
      state.releases.bReview.reject('byok_cancelled');
      await flush();
      assert.equal(active.html.includes(catalog['chat.turn_cancelled']), true, `${lang}/${mode}: B first cancel gets ordinary copy`);
      assert.equal(active.html.includes(catalog[REMINDER_KEY]), false, `${lang}/${mode}: B did not inherit A reminder`);
      assert.equal(active.box.value, 'B draft', `${lang}/${mode}: B draft kept after its cancellation`);
      assert.equal(active.html.includes('A edited draft'), false, `${lang}/${mode}: B still has no A draft`);

      // Return to A: A's pending draft was not parked across a target switch, so A starts clean.
      state.current = profileA;
      byokChanges.dispatchEvent(new Event('change'));
      await flush();
      await actions['chat-byok']();
      await flush();
      assert.match(active.html, /a\.invalid\/v1/, `${lang}/${mode}: returned A target verified`);
      assert.equal(active.box.value, '', `${lang}/${mode}: returned A has no resurrected A draft`);
      assert.equal(active.html.includes('A edited draft'), false, `${lang}/${mode}: returned A shows no old edited text`);
      noWarningPhrase(catalog, lang, active.html);
      assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${lang}/${mode}: returned A has no stale cancelled status`);

      // Rebuilding a clean draft on returned A: its first cancellation is ordinary, not the old reminder.
      active.box.value = 'A rebuilt draft';
      active.box.dispatchEvent(new Event('input'));
      const beforeRebuilt = calls.length;
      active.button.click();
      await flush();
      assert.deepEqual(calls.slice(beforeRebuilt), [
        ['byok_get_turn_version', undefined],
        ['byok_prepare_turn', { keyRef: profileA.keyRef, text: 'A rebuilt draft', expectedVersion: 'opaque-version-4' }],
        ['byok_review_turn', { id: 'ticket-A3' }],
      ], `${lang}/${mode}: rebuilt A reads a fresh opaque version and uses a fresh ticket`);
      assert.deepEqual(state.versions, ['opaque-version-1', 'opaque-version-2', 'opaque-version-3', 'opaque-version-4'], `${lang}/${mode}: rebuilt A read a fresh opaque version`);
      assert.equal(active.html.includes(catalog['chat.turn_cancelled']), true, `${lang}/${mode}: rebuilt A first cancel uses ordinary copy`);
      assert.equal(active.html.includes(catalog[REMINDER_KEY]), false, `${lang}/${mode}: rebuilt A does not inherit the old reminder`);
      assert.equal(active.box.value, 'A rebuilt draft', `${lang}/${mode}: rebuilt A draft kept`);
      assert.equal(chat.draftText(), localDraft, `${lang}/${mode}: local draft untouched`);
      assert.equal(noSendOrSettings(), false, `${lang}/${mode}: no chat_send or settings write`);
    }
  }
});

test('session switch while A reconfirmation is pending: late A cancel/review results leave the new session and its draft untouched', async () => {
  for (const lang of ['en', 'zh-CN']) {
    const catalog = lang === 'en' ? en : zh;
    assert.equal(typeof catalog[REMINDER_KEY], 'string', `${lang}: dedicated reminder key exists`);
    for (const mode of ['review-pending', 'stop-pending']) {
      resetChat();
      const state = makeHandler();
      const active = await openPreview(lang, state.handler);
      await enterPendingSecond(lang, active, state, mode);

      // Switch to a new Chat session through the real exported clearChat reset, then give B its own local history/draft.
      chat.clearChat();
      chat.render();
      await flush();
      assert.equal(active.box, null, `${lang}/${mode}: clearing the session leaves the BYOK preview`);
      assert.equal(state.cancels.filter((id) => id === 'ticket-A2').length, 1, `${lang}/${mode}: session reset retires A's ticket once`);
      assert.equal(typeof state.releases.aCancel, 'function', `${lang}/${mode}: A cancel result is still pending`);
      const bHistory = { role: 'user', content: 'B session history', done: true };
      S.chat = {
        messages: [bHistory],
        busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null,
      };
      chat.onInput({ target: { id: 'chat-in', value: 'B local draft' } });
      chat.render();
      assert.equal(chat.draftText(), 'B local draft', `${lang}/${mode}: B local draft set`);

      // Preview the same target A in session B: A's pending draft is gone; B starts empty and unmarked.
      await actions['chat-byok']();
      await flush();
      assert.match(active.html, /a\.invalid\/v1/, `${lang}/${mode}: session B target A verified`);
      assert.equal(active.box.value, '', `${lang}/${mode}: session B starts with no old A draft`);
      assert.equal(active.html.includes('A edited draft'), false, `${lang}/${mode}: session B does not show old A draft`);
      noWarningPhrase(catalog, lang, active.html);
      assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${lang}/${mode}: session B has no stale cancelled status`);

      // B session starts its own pending confirmation; A's late results arrive while B waits.
      active.box.value = 'B session draft';
      active.box.dispatchEvent(new Event('input'));
      const beforeB = calls.length;
      active.button.click();
      await flush(); await flush();
      assert.deepEqual(calls.slice(beforeB), [
        ['byok_get_turn_version', undefined],
        ['byok_prepare_turn', { keyRef: profileA.keyRef, text: 'B session draft', expectedVersion: 'opaque-version-3' }],
        ['byok_review_turn', { id: 'ticket-BS1' }],
      ], `${lang}/${mode}: B session reads a fresh opaque version and uses its own fresh ticket`);
      assert.deepEqual(state.versions, ['opaque-version-1', 'opaque-version-2', 'opaque-version-3'], `${lang}/${mode}: B session read a fresh opaque version`);
      assert.equal(typeof state.releases.bsReview?.resolve, 'function', `${lang}/${mode}: B session review is pending`);
      assert.equal(active.html.includes(catalog['chat.turn_wait']), true, `${lang}/${mode}: B session waits on its own confirmation`);
      const beforeLateA = calls.length;

      if (mode === 'review-pending') state.releases.aReview.reject('byok_cancelled');
      else state.releases.aReview.resolve('A LATE SESSION REVIEW REPLY');
      if (state.releases.aCancel) state.releases.aCancel(false);
      await flush(); await flush();
      assert.equal(calls.length, beforeLateA, `${lang}/${mode}: late A results trigger no bridge call after session switch`);
      assert.match(active.html, /a\.invalid\/v1/, `${lang}/${mode}: session B target still shown after late A results`);
      assert.equal(active.html.includes(catalog['chat.turn_wait']), true, `${lang}/${mode}: B session waiting copy survives late A results`);
      assert.equal(active.box.value, 'B session draft', `${lang}/${mode}: B session draft survives late A results`);
      assert.equal(active.html.includes('A edited draft'), false, `${lang}/${mode}: old A draft does not leak into B session`);
      assert.equal(active.html.includes('A LATE SESSION REVIEW REPLY'), false, `${lang}/${mode}: late A review reply not rendered in B session`);
      noWarningPhrase(catalog, lang, active.html);
      assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${lang}/${mode}: late A cancelled copy not shown in B session`);
      assert.equal(chat.draftText(), 'B local draft', `${lang}/${mode}: B local draft untouched by late A results`);
      assert.deepEqual(S.chat.messages, [bHistory], `${lang}/${mode}: B session history untouched by late A results`);

      // B session's own first cancellation gets ordinary copy; its draft ownership survives navigation without a warning.
      state.releases.bsReview.reject('byok_cancelled');
      await flush();
      assert.equal(active.html.includes(catalog['chat.turn_cancelled']), true, `${lang}/${mode}: B session first cancel gets ordinary copy`);
      assert.equal(active.html.includes(catalog[REMINDER_KEY]), false, `${lang}/${mode}: B session did not inherit A reminder`);
      assert.equal(active.box.value, 'B session draft', `${lang}/${mode}: B session draft kept`);
      chat.destroy(); // leaving Chat parks B's idle edited draft without a possible-delivery warning
      await actions['chat-byok']();
      assert.equal(active.box.value, 'B session draft', `${lang}/${mode}: navigation restores B session draft`);
      assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${lang}/${mode}: ordinary cancelled status clears on navigation`);
      noWarningPhrase(catalog, lang, active.html);
      assert.equal(chat.draftText(), 'B local draft', `${lang}/${mode}: B local draft still kept`);

      // Discard the old draft with clearChat and rebuild on the same target: no A reminder and no old draft resurrection.
      chat.clearChat();
      chat.onInput({ target: { id: 'chat-in', value: 'C local draft' } });
      await actions['chat-byok']();
      assert.equal(active.box.value, '', `${lang}/${mode}: discarded old draft is not resurrected`);
      active.box.value = 'A rebuilt draft';
      active.box.dispatchEvent(new Event('input'));
      active.button.click();
      await flush(); await flush();
      assert.deepEqual(state.versions, ['opaque-version-1', 'opaque-version-2', 'opaque-version-3', 'opaque-version-4'], `${lang}/${mode}: rebuilt same-target review reads a fresh opaque version`);
      assert.equal(active.html.includes(catalog['chat.turn_cancelled']), true, `${lang}/${mode}: rebuilt same-target first cancel uses ordinary copy`);
      assert.equal(active.html.includes(catalog[REMINDER_KEY]), false, `${lang}/${mode}: rebuilt same-target draft does not inherit reminder`);
      assert.equal(active.box.value, 'A rebuilt draft', `${lang}/${mode}: rebuilt draft kept`);
      assert.equal(chat.draftText(), 'C local draft', `${lang}/${mode}: C local draft untouched`);
      assert.equal(noSendOrSettings(), false, `${lang}/${mode}: no chat_send or settings write`);
    }
  }
});
