// Targeted synthetic UI tests for the independent reminder shown when a second BYOK
// confirmation is cancelled on the same external draft that already had an uncertain
// (MAYBE_SENT) outcome. First cancellations and explicit not-sent paths must keep their
// existing copy. Uses real frontend modules in a disposable Node copy + synthetic
// in-memory Tauri bridge only; no WebView, real IPC, network, credentials, settings,
// models or engines.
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

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-byok-reconfirm-reminder-'));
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
const oldCancelledStatic = (lang) => lang === 'en' ? 'Cancelled before handoff. Nothing was sent.' : '已在交接前取消，未发送。';
const flush = async (n = 6) => { for (let i = 0; i < n; i++) await new Promise((r) => setImmediate(r)); };
const profileA = { keyRef: 'ref-reconfirm-reminder-a', baseUrl: 'https://a.invalid/v1', model: 'Model-A' };
const profileB = { keyRef: 'ref-reconfirm-reminder-b', baseUrl: 'https://b.invalid/v1', model: 'Model-B' };
const localHistory = { role: 'user', content: 'synthetic local history must not gain an external turn', done: true };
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
  let versionSeq = 0;
  let lastVersion = null;
  const usedVersions = new Set();
  const handlerImpl = nextHandler;
  handler = async (cmd, req) => {
    if (cmd === 'byok_get_turn_version') {
      assert.equal(req, undefined, 'version read carries no request fields');
      versionSeq += 1;
      lastVersion = `opaque-version-${versionSeq}`;
      return lastVersion;
    }
    if (cmd === 'byok_prepare_turn') {
      assert.deepEqual(Object.keys(req).sort(), ['expectedVersion', 'keyRef', 'text'], 'prepare request carries exact keyRef, text, expectedVersion fields');
      assert.equal(req.expectedVersion, lastVersion, 'prepare must use the immediately preceding per-transaction version');
      assert.equal(usedVersions.has(req.expectedVersion), false, 'opaque version is single-use per transaction');
      usedVersions.add(req.expectedVersion);
    }
    return handlerImpl(cmd, req);
  };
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

const noSend = () => calls.some(([cmd]) => cmd === 'chat_send' || cmd === 'set_settings');
const reminderChecks = {
  en: {
    scope: /^Cancelled before handoff\. This attempt did not send the message\./,
    prior: /An earlier attempt had an uncertain outcome/,
    received: /the service may already have received it/,
    records: /Check the service's records first/,
    duplicate: /manual resend may duplicate the message/,
    warningPhrase: /check the service's records first|manual resend may duplicate/i,
  },
  'zh-CN': {
    scope: /^已在交接前取消，本次尝试未发送。/,
    prior: /此前有一次结果不明的尝试/,
    received: /服务可能已收到该消息/,
    records: /请先查服务记录/,
    duplicate: /手动重发可能重复发送/,
    warningPhrase: /请先查服务记录|手动重发可能重复/,
  },
};

function assertReminderCopy(catalog, lang) {
  const reminder = catalog[REMINDER_KEY];
  const checks = reminderChecks[lang];
  assert.equal(typeof reminder, 'string', `${lang}: dedicated reminder key exists`);
  for (const [name, re] of Object.entries(checks)) {
    if (name !== 'warningPhrase') assert.match(reminder, re, `${lang}: reminder ${name}`);
  }
  assert.equal(catalog['chat.turn_cancelled'], lang === 'en' ? 'Cancelled before handoff. Nothing was sent.' : '已在交接前取消，未发送。',
    `${lang}: original first-cancel copy is unchanged`);
  assert.doesNotMatch(reminder, /\bnot sent\b.*earlier/i, `${lang}: no misleading global claim`);
}

test('dedicated reminder copy is independent and original first-cancel/not-sent copy is unchanged', () => {
  for (const [lang, catalog] of [['en', en], ['zh-CN', zh]]) {
    assertReminderCopy(catalog, lang);
    assert.equal(catalog['chat.turn_not_sent'].startsWith(lang === 'en' ? 'This attempt was not sent.' : '本次尝试未发送。'), true, `${lang}: explicit not-sent copy unchanged prefix`);
    assert.equal(REMINDER_KEY.startsWith('chat.turn_'), false, 'reminder is an independent key, not a shared turn status');
  }
});

test('first uncertain attempt -> edit -> cancelled second confirmation shows the dedicated reminder, hides old warning and keeps drafts/local history', async () => {
  for (const lang of ['en', 'zh-CN']) {
    const catalog = lang === 'en' ? en : zh;
    const copy = catalog[REMINDER_KEY];
    for (const firstKind of ['discarded', 'failed', 'stopped']) {
      resetChat();
      let prepareSeq = 0;
      let releaseFirst;
      let cancelCount = 0;
      const active = await openPreview(lang, async (cmd, req) => {
        if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
        if (cmd === 'byok_prepare_turn') { prepareSeq++; return `ticket-${prepareSeq}`; }
        if (cmd === 'byok_review_turn') {
          if (req.id === 'ticket-1') {
            if (firstKind === 'discarded') throw 'byok_after_handoff';
            if (firstKind === 'failed') throw 'byok_request_failed';
            return new Promise((resolve) => { releaseFirst = resolve; });
          }
          if (req.id === 'ticket-2') throw 'byok_cancelled';
          throw new Error(`unexpected review ticket ${req.id}`);
        }
        if (cmd === 'byok_cancel_turn') { cancelCount++; return true; }
        throw new Error(`unexpected bridge call ${cmd}`);
      });
      const draft = '  synthetic BYOK draft  ';
      const edited = draft + ' edited before retry';
      const first = await submitDraft(active, draft);
      if (firstKind === 'stopped') {
        assert.equal(active.button !== null, true, `${lang}/${firstKind}: first attempt waits at confirmation`);
        active.button.click();
        await flush();
        assert.equal(cancelCount, 1, `${lang}/${firstKind}: explicit stop cancels once`);
      }
      const firstKey = firstKind === 'discarded' ? 'chat.turn_discarded' : firstKind === 'failed' ? 'chat.turn_failed' : 'chat.turn_stopped';
      assert.deepEqual(first.slice(0, 3), [
        ['byok_get_turn_version', undefined],
        ['byok_prepare_turn', { keyRef: profileA.keyRef, text: draft, expectedVersion: 'opaque-version-1' }],
        ['byok_review_turn', { id: 'ticket-1' }],
      ], `${lang}/${firstKind}: first explicit attempt`);
      assert.equal(active.html.includes(catalog[firstKey]), true, `${lang}/${firstKind}: first uncertain warning shown`);
      assert.equal(active.html.includes(copy), false, `${lang}/${firstKind}: new reminder not shown yet`);
      assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${lang}/${firstKind}: not ordinary cancelled yet`);
      assert.equal(active.box.value, draft, `${lang}/${firstKind}: draft kept after initial uncertain outcome`);
      assert.equal(chat.draftText(), localDraft, `${lang}/${firstKind}: local draft untouched`);
      assert.deepEqual(S.chat.messages, [localHistory], `${lang}/${firstKind}: external turn never enters local history`);

      active.box.value = edited;
      active.box.dispatchEvent(new Event('input'));
      const second = await submitDraft(active, edited);
      assert.deepEqual(second, [
        ['byok_get_turn_version', undefined],
        ['byok_prepare_turn', { keyRef: profileA.keyRef, text: edited, expectedVersion: 'opaque-version-2' }],
        ['byok_review_turn', { id: 'ticket-2' }],
      ], `${lang}/${firstKind}: second explicit attempt reads a fresh opaque version then uses fresh ticket and edited text`);
      assert.equal(active.html.includes(copy), true, `${lang}/${firstKind}: dedicated reminder shown after cancelled second confirmation`);
      assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${lang}/${firstKind}: misleading global cancelled copy not shown`);
      assert.equal(active.html.includes(catalog[firstKey]), false, `${lang}/${firstKind}: old uncertain warning replaced`);
      assert.equal(active.html.includes(catalog['chat.turn_not_sent']), false, `${lang}/${firstKind}: not the explicit not-sent copy`);
      assert.equal(active.box.value, edited, `${lang}/${firstKind}: edited draft kept`);
      assert.equal(chat.draftText(), localDraft, `${lang}/${firstKind}: local draft untouched after second attempt`);
      assert.deepEqual(S.chat.messages, [localHistory], `${lang}/${firstKind}: local history untouched after second attempt`);
      assert.equal(noSend(), false, `${lang}/${firstKind}: no chat_send or settings call`);
      const after = calls.length;
      await flush();
      assert.equal(calls.length, after, `${lang}/${firstKind}: no automatic retry`);
      if (releaseFirst) { releaseFirst('LATE-FIRST-REPLY'); await flush(); }
      assert.equal(active.html.includes('LATE-FIRST-REPLY'), false, `${lang}/${firstKind}: late first reply ignored`);
      assert.equal(active.html.includes(copy), true, `${lang}/${firstKind}: reminder stays after late old reply`);
    }
  }
});

test('first pre-handoff cancellation and explicit not-sent paths never show the dedicated reminder', async () => {
  const warningFor = (lang) => lang === 'en'
    ? /check the service's (available )?records first|manual resend may duplicate/i
    : /请先查服务(端可用)?记录|手动重发可能重复/;
  for (const lang of ['en', 'zh-CN']) {
    const catalog = lang === 'en' ? en : zh;
    const copy = catalog[REMINDER_KEY];
    const oldCancelled = catalog['chat.turn_cancelled'];
    const warningPhrase = warningFor(lang);

    // Direct first review cancellation: original static cancelled copy only.
    resetChat();
    const direct = await openPreview(lang, async (cmd) => {
      if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
      if (cmd === 'byok_prepare_turn') return 'ticket-first-cancel';
      if (cmd === 'byok_review_turn') throw 'byok_cancelled';
      throw new Error(`unexpected bridge call ${cmd}`);
    });
    const firstCancel = await submitDraft(direct, 'first cancel draft');
    assert.deepEqual(firstCancel, [
      ['byok_get_turn_version', undefined],
      ['byok_prepare_turn', { keyRef: profileA.keyRef, text: 'first cancel draft', expectedVersion: 'opaque-version-1' }],
      ['byok_review_turn', { id: 'ticket-first-cancel' }],
    ], `${lang}: first cancel one explicit attempt`);
    assert.equal(direct.html.includes(oldCancelled), true, `${lang}: old first-cancel copy shown`);
    assert.equal(direct.html.includes(copy), false, `${lang}: no prior-uncertain reminder on first cancel`);
    assert.doesNotMatch(direct.html, warningPhrase, `${lang}: first cancel has no records/duplicate warning`);
    assert.equal(direct.box.value, 'first cancel draft', `${lang}: first cancel keeps draft`);
    assert.equal(chat.draftText(), localDraft, `${lang}: first cancel keeps local draft`);
    assert.deepEqual(S.chat.messages, [localHistory], `${lang}: first cancel keeps local history`);
    // Ordinary pre-handoff cancel remains an unsent draft across navigation, without warning.
    chat.destroy();
    await actions['chat-byok']();
    assert.equal(direct.box.value, 'first cancel draft', `${lang}: ordinary unsent draft survives navigation`);
    assert.equal(direct.html.includes(oldCancelled), false, `${lang}: ordinary cancel status clears across navigation`);
    assert.equal(direct.html.includes(copy), false, `${lang}: reminder absent after ordinary cancel navigation`);
    assert.doesNotMatch(direct.html, warningPhrase, `${lang}: no warning after ordinary cancel navigation`);

    // Stop-button first cancellation resolving before handoff: also original static copy only.
    resetChat();
    let releaseFirstStop;
    const stoppedFirst = await openPreview(lang, async (cmd, req) => {
      if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
      if (cmd === 'byok_prepare_turn') return 'ticket-first-stop';
      if (cmd === 'byok_review_turn') return new Promise((resolve) => { releaseFirstStop = resolve; });
      if (cmd === 'byok_cancel_turn') return false;
      throw new Error(`unexpected bridge call ${cmd}`);
    });
    const pendingFirst = await submitDraft(stoppedFirst, 'first stop draft');
    assert.equal(pendingFirst.some(([cmd]) => cmd === 'byok_review_turn'), true, `${lang}: first stop waiting at confirmation`);
    stoppedFirst.button.click();
    await flush();
    assert.equal(stoppedFirst.html.includes(oldCancelled), true, `${lang}: old first-stop cancelled copy shown`);
    assert.equal(stoppedFirst.html.includes(copy), false, `${lang}: no reminder on first stop cancellation`);
    assert.doesNotMatch(stoppedFirst.html, warningPhrase, `${lang}: first stop cancellation has no records/duplicate warning`);
    releaseFirstStop('LATE-FIRST-STOP');
    await flush();
    assert.equal(stoppedFirst.html.includes('LATE-FIRST-STOP'), false, `${lang}: late first stop reply ignored`);

    // Explicit prepare failure keeps the dedicated not-sent copy, never cancelled or reminder.
    resetChat();
    const notSent = await openPreview(lang, async (cmd) => {
      if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
      if (cmd === 'byok_prepare_turn') throw 'byok_request_failed';
      throw new Error(`unexpected bridge call ${cmd}`);
    });
    const failed = await submitDraft(notSent, 'prepare failure draft');
    assert.deepEqual(failed.map(([cmd]) => cmd), ['byok_get_turn_version', 'byok_prepare_turn'], `${lang}: version read then prepare failure sends nothing`);
    assert.equal(notSent.html.includes(catalog['chat.turn_not_sent']), true, `${lang}: explicit not-sent copy shown`);
    assert.equal(notSent.html.includes(oldCancelled), false, `${lang}: prepare failure is not cancelled copy`);
    assert.equal(notSent.html.includes(copy), false, `${lang}: prepare failure has no prior-uncertain reminder`);
    assert.doesNotMatch(notSent.html, warningPhrase, `${lang}: prepare failure has no records/duplicate warning`);
    assert.equal(notSent.box.value, 'prepare failure draft', `${lang}: prepare failure keeps draft`);
    assert.equal(chat.draftText(), localDraft, `${lang}: prepare failure keeps local draft`);

    // Local chat never shows the reminder or cancelled copy.
    resetChat();
    const localView = await openPreview(lang);
    await actions['chat-local']();
    assert.equal(localView.html.includes(copy), false, `${lang}: local chat has no reminder`);
    assert.equal(localView.html.includes(oldCancelled), false, `${lang}: local chat has no cancelled copy`);
    assert.doesNotMatch(localView.html, warningPhrase, `${lang}: local chat has no records/duplicate warning`);
    assert.equal(chat.draftText(), localDraft, `${lang}: local draft remains unchanged`);
  }
});

test('cancelling the second confirmation with the stop button after a prior uncertain outcome shows the reminder', async () => {
  for (const lang of ['en', 'zh-CN']) {
    const catalog = lang === 'en' ? en : zh;
    resetChat();
    let releaseSecond;
    let cancels = 0;
    const active = await openPreview(lang, async (cmd, req) => {
      if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
      if (cmd === 'byok_prepare_turn') return req.text === 'first draft' ? 'ticket-1' : 'ticket-2';
      if (cmd === 'byok_review_turn') {
        if (req.id === 'ticket-1') throw 'byok_after_handoff';
        return new Promise((resolve) => { releaseSecond = resolve; });
      }
      if (cmd === 'byok_cancel_turn') { cancels++; return false; }
      throw new Error(`unexpected bridge call ${cmd}`);
    });
    await submitDraft(active, 'first draft');
    active.box.value = 'edited draft';
    active.box.dispatchEvent(new Event('input'));
    await submitDraft(active, 'edited draft');
    assert.equal(active.html.includes(catalog['chat.turn_wait']), true, `${lang}: second confirmation is waiting`);
    active.button.click();
    await flush();
    assert.equal(cancels, 1, `${lang}: stop cancels the fresh ticket once`);
    assert.equal(active.html.includes(catalog[REMINDER_KEY]), true, `${lang}: stop-cancelled second confirmation shows reminder`);
    assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${lang}: no misleading global cancelled copy`);
    assert.equal(active.html.includes(catalog['chat.turn_discarded']), false, `${lang}: old uncertain warning replaced`);
    assert.equal(active.box.value, 'edited draft', `${lang}: edited draft kept`);
    releaseSecond('LATE-SECOND-REPLY');
    await flush();
    assert.equal(active.html.includes('LATE-SECOND-REPLY'), false, `${lang}: late second review reply ignored`);
    assert.equal(active.html.includes(catalog[REMINDER_KEY]), true, `${lang}: reminder survives late reply`);
  }
});

test('a prior reminder followed by another uncertain or failed retry keeps the ordinary uncertain warning without leaking the reminder', async () => {
  for (const lang of ['en', 'zh-CN']) {
    const catalog = lang === 'en' ? en : zh;
    resetChat();
    let prepareSeq = 0;
    let reviewSeq = 0;
    const active = await openPreview(lang, async (cmd) => {
      if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
      if (cmd === 'byok_prepare_turn') { prepareSeq++; return `ticket-${prepareSeq}`; }
      if (cmd === 'byok_review_turn') {
        reviewSeq++;
        if (reviewSeq === 1) throw 'byok_after_handoff';
        if (reviewSeq === 2) throw 'byok_cancelled';
        if (reviewSeq === 3) throw 'byok_after_handoff';
        throw 'byok_cancelled';
      }
      if (cmd === 'byok_cancel_turn') return false;
      throw new Error(`unexpected bridge call ${cmd}`);
    });
    await submitDraft(active, 'draft');
    active.box.value = 'draft edited';
    active.box.dispatchEvent(new Event('input'));
    await submitDraft(active, 'draft edited');
    assert.equal(active.html.includes(catalog[REMINDER_KEY]), true, `${lang}: reminder shown before another uncertain retry`);
    // Another explicit attempt after the reminder with an uncertain outcome is an ordinary uncertain status;
    // it must not display the dedicated reminder alongside the generic uncertain copy.
    const third = await submitDraft(active, 'draft edited');
    assert.deepEqual(third, [
      ['byok_get_turn_version', undefined],
      ['byok_prepare_turn', { keyRef: profileA.keyRef, text: 'draft edited', expectedVersion: 'opaque-version-3' }],
      ['byok_review_turn', { id: 'ticket-3' }],
    ], `${lang}: explicit retry after reminder reads a fresh opaque version then uses a fresh ticket`);
    assert.equal(active.html.includes(catalog['chat.turn_discarded']), true, `${lang}: fresh uncertain outcome shown as discarded`);
    assert.equal(active.html.includes(catalog[REMINDER_KEY]), false, `${lang}: previous reminder replaced by the new explicit outcome`);
    assert.equal(active.box.value, 'draft edited', `${lang}: edited draft kept`);
    // A cancelled fresh confirmation after that uncertain outcome shows the dedicated reminder again.
    await submitDraft(active, 'draft edited');
    assert.equal(active.html.includes(catalog[REMINDER_KEY]), true, `${lang}: reminder shown again after new uncertain outcome then cancel`);
    assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${lang}: misleading static copy not shown`);
  }
});

test('a prior uncertain draft that is merely edited first keeps the ordinary uncertain warning on a first cancellation', async () => {
  for (const lang of ['en', 'zh-CN']) {
    const catalog = lang === 'en' ? en : zh;
    resetChat();
    const active = await openPreview(lang, async (cmd) => {
      if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
      if (cmd === 'byok_prepare_turn') return 'ticket-first';
      if (cmd === 'byok_review_turn') throw 'byok_after_handoff';
      if (cmd === 'byok_cancel_turn') return false;
      throw new Error(`unexpected bridge call ${cmd}`);
    });
    await submitDraft(active, 'original draft');
    active.box.value = 'edited while warning still shows';
    active.box.dispatchEvent(new Event('input'));
    assert.equal(active.html.includes(catalog['chat.turn_discarded']), true, `${lang}: old warning stays while editing`);
    assert.equal(active.html.includes(catalog[REMINDER_KEY]), false, `${lang}: reminder not shown before any reconfirmation`);
    // No second review has started; the old warning is still the only visible status and still has no reminder.
    assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${lang}: no cancelled status while only edited`);
    assert.equal(active.html.includes(catalog['chat.turn_not_sent']), false, `${lang}: not not-sent while old warning shows`);
    assert.equal(active.box.value, 'edited while warning still shows', `${lang}: edit kept`);
    assert.equal(chat.draftText(), localDraft, `${lang}: local draft untouched`);
  }
});

test('reminder follows the same draft across navigation with no ticket calls, then clears for local chat and new drafts/services', async () => {
  for (const lang of ['en', 'zh-CN']) {
    const catalog = lang === 'en' ? en : zh;
    const copy = catalog[REMINDER_KEY];
    const warningPhrase = reminderChecks[lang].warningPhrase;
    let currentProfile = profileA;
    const nextHandler = async (cmd, req) => {
      if (cmd === 'byok_get' || cmd === 'byok_check_target') return currentProfile;
      if (cmd === 'byok_prepare_turn') return req.text === 'original draft' ? 'ticket-1' : 'ticket-2';
      if (cmd === 'byok_review_turn') {
        if (req.id === 'ticket-1') throw 'byok_after_handoff';
        throw 'byok_cancelled';
      }
      if (cmd === 'byok_cancel_turn') return false;
      throw new Error(`unexpected bridge call ${cmd}`);
    };
    async function establish() {
      resetChat();
      currentProfile = profileA;
      const active = await openPreview(lang, nextHandler);
      await submitDraft(active, 'original draft');
      active.box.value = 'edited reminder draft';
      active.box.dispatchEvent(new Event('input'));
      await submitDraft(active, 'edited reminder draft');
      assert.equal(active.html.includes(copy), true, `${lang}: reminder established`);
      return active;
    }

    // 1. Same profile navigation: reminder survives with the same draft, no turn calls.
    const active = await establish();
    chat.destroy();
    const beforeNav = calls.length;
    await actions['chat-byok']();
    assert.equal(active.box.value, 'edited reminder draft', `${lang}: edited draft restored on same profile`);
    assert.equal(active.html.includes(copy), true, `${lang}: reminder survives navigation with the same draft`);
    assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${lang}: no global cancelled copy after navigation`);
    assert.deepEqual(calls.slice(beforeNav).map(([cmd]) => cmd), ['byok_get', 'byok_check_target'], `${lang}: navigation only rechecks profile`);
    assert.equal(noSend(), false, `${lang}: navigation sends no turn or settings write`);

    // 2. Explicit return to local chat clears the external draft and reminder.
    await actions['chat-local']();
    assert.equal(active.html.includes(copy), false, `${lang}: local chat has no reminder after return`);
    assert.doesNotMatch(active.html, warningPhrase, `${lang}: local chat has no reminder phrases`);
    await actions['chat-byok']();
    assert.equal(active.box.value, '', `${lang}: returning to preview after local chat starts empty`);
    assert.equal(active.html.includes(copy), false, `${lang}: cleared draft has no reminder`);
    // A new draft on the same verified profile starts with no prior uncertainty; its own
    // first cancellation uses the original static copy, never the reminder from the old draft.
    active.box.value = 'brand new clean draft';
    active.box.dispatchEvent(new Event('input'));
    active.button.click();
    await flush();
    assert.equal(active.html.includes(oldCancelledStatic(lang)), true, `${lang}: new clean draft first cancel uses original copy`);
    assert.equal(active.html.includes(copy), false, `${lang}: new clean draft first cancel does not inherit old reminder`);
    assert.doesNotMatch(active.html, warningPhrase, `${lang}: new clean draft first cancel has no warning phrases`);

    // 3. Different new summary/selected draft does not inherit the old reminder.
    const activeSummary = await establish();
    chat.destroy(); // parks the reminder draft under profileA, now local
    S.chat.messages = [{ role: 'system', content: 'NEW-DIFFERENT-SUMMARY', done: true }];
    chat.onInput({ target: { id: 'chat-in', value: localDraft } });
    await actions['chat-summary-byok']({ dataset: { i: '0' } });
    assert.match(activeSummary.html, /id="chat-summary-replace"/, `${lang}: different summary asks before replacing parked draft`);
    assert.equal(activeSummary.html.includes(copy), true, `${lang}: prompt may still show parked reminder`);
    await actions['chat-summary-replace-confirm']();
    assert.equal(activeSummary.box.value, 'NEW-DIFFERENT-SUMMARY', `${lang}: new summary becomes the external draft`);
    assert.equal(activeSummary.html.includes(copy), false, `${lang}: new summary draft does not inherit the old reminder`);
    assert.doesNotMatch(activeSummary.html, warningPhrase, `${lang}: new summary draft has no reminder phrases`);
    assert.equal(noSend(), false, `${lang}: summary replacement sends no turn`);

    // 4. clearChat/new session clears the parked reminder; a new summary starts clean.
    const activeSession = await establish();
    chat.clearChat();
    S.chat = {
      messages: [{ role: 'system', content: 'NEW-SESSION-SUMMARY', done: true }],
      busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null,
    };
    S.instance = { state: 'stopped' };
    chat.onInput({ target: { id: 'chat-in', value: 'new local draft' } });
    await actions['chat-summary-byok']({ dataset: { i: '0' } });
    assert.equal(activeSession.box.value, 'NEW-SESSION-SUMMARY', `${lang}: new session summary previews directly`);
    assert.equal(activeSession.html.includes(copy), false, `${lang}: new session does not inherit the old reminder`);
    assert.equal(activeSession.html.includes('edited reminder draft'), false, `${lang}: old draft text does not leak into new session`);
    assert.equal(chat.draftText(), 'new local draft', `${lang}: new local draft kept`);
    assert.equal(noSend(), false, `${lang}: new session summary preview sends no turn`);

    // 5. Service/profile change clears the reminder and draft.
    const activeService = await establish();
    byokChanges.dispatchEvent(new Event('change'));
    currentProfile = profileB;
    await actions['chat-byok']();
    assert.equal(activeService.box.value, '', `${lang}: service change does not restore the old draft`);
    assert.equal(activeService.html.includes(copy), false, `${lang}: service change does not carry the reminder`);
    assert.doesNotMatch(activeService.html, warningPhrase, `${lang}: service change has no reminder phrases`);
    assert.equal(activeService.html.includes('edited reminder draft'), false, `${lang}: old draft text not visible on new service`);
    assert.equal(noSend(), false, `${lang}: service change sends no turn or settings write`);
    // Returning to the original profile does not resurrect the old draft or reminder.
    currentProfile = profileA;
    byokChanges.dispatchEvent(new Event('change'));
    await actions['chat-byok']();
    assert.equal(activeService.box.value, '', `${lang}: returning to the old service restores no old draft`);
    assert.equal(activeService.html.includes(copy), false, `${lang}: returning to the old service restores no reminder`);
    assert.doesNotMatch(activeService.html, warningPhrase, `${lang}: returning to the old service has no reminder phrases`);
  }
});
