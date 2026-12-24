// Targeted UI-copy simulation for uncertain BYOK turn states (test-only synthetic bridge).
//
// Verifies the updated bilingual warnings for chat.turn_stopped, chat.turn_discarded, and
// chat.turn_failed: check service-side available records first, manual resend may duplicate,
// do not resend before checking, and never false not-sent/definite-failure/local-chat wording.
// turn_failed stays generic (cannot confirm whether sent, does not assert handoff); ticket-less,
// pre-handoff cancelled/stale/unverified, definite not-sent, and local chat do not get these
// warnings. It also checks drafts/local chat stay intact and no automatic resend or chat_send
// occurs. No real WebView/Tauri IPC, settings, credentials, network, models or engines.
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

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-byok-handoff-warning-'));
process.on('exit', () => { try { rmSync(dir, { recursive: true, force: true }); } catch {} });
for (const file of ['motion.js', 'util.js', 'routes.js', 'i18n.js', 'api.js', 'store.js', 'downloadreg.js', 'libroot.js', 'chat-context.js', 'attachments.js', 'service-discovery.mjs', 'compose.js']) {
  writeFileSync(path.join(dir, file), readFileSync(path.join(js, file)));
}
cpSync(path.join(js, 'screens'), path.join(dir, 'screens'), { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const store = await import(pathToFileURL(path.join(dir, 'store.js')).href);
const chat = await import(pathToFileURL(path.join(dir, 'screens/chat.js')).href);
const i18n = await import(pathToFileURL(path.join(dir, 'i18n.js')).href);
const { S } = store;
const { actions } = chat;
const en = JSON.parse(readFileSync(path.join(ui, 'i18n', 'en.json'), 'utf8'));
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n', 'zh-CN.json'), 'utf8'));
i18n.setCatalogs({ 'zh-CN': zh, en });
await store.wire();
rmSync(dir, { recursive: true, force: true });

const flush = async (n = 6) => { for (let i = 0; i < n; i++) await new Promise((r) => setImmediate(r)); };
const profile = { keyRef: 'ref-handoff-warning', baseUrl: 'https://example.invalid/v1', model: 'M' };
const draft = '  synthetic post-handoff summary draft  ';
const warningKeys = ['chat.turn_stopped', 'chat.turn_discarded', 'chat.turn_failed'];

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
    messages: [{ role: 'user', content: 'local history', done: true }],
    busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null,
  };
  S.instance = { state: 'stopped' };
  S.settings = { chat: {} };
  chat.onInput({ target: { id: 'chat-in', value: 'local draft stays' } });
}

async function openPreview(lang, nextHandler) {
  let versionSeq = 0;
  let lastVersion = null;
  const usedVersions = new Set();
  const handlerImpl = nextHandler || (async (cmd) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
    throw new Error(`unexpected bridge call ${cmd}`);
  });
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

function turnCalls() {
  return calls.filter(([cmd]) => ['byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn', 'byok_cancel_turn', 'chat_send'].includes(cmd));
}

test('uncertain post-ticket warnings cover service records and duplicate resend only for turn_stopped, turn_discarded, and turn_failed', () => {
  const cases = [
    {
      lang: 'en',
      catalog: en,
      shared: [
        /check the service's (available )?records first/i,
        /manual resend may duplicate the message/i,
        /do not resend/i,
      ],
      stopped: [/^Stopped waiting\./, /service may already have received the message/i],
      discarded: [/^No usable reply after handoff\./, /outcome is uncertain/i, /service may have received the message/i, /confirm again/i],
      failed: [/^No usable reply\./, /outcome is uncertain/i, /cannot confirm whether the message was sent/i,
        /check the service's available records first/i, /confirm again/i, /No automatic retry\./],
      failedForbidden: /after handoff/i,
      forbidden: /\bnot sent\b|definitely failed|send failed|local chat/i,
      otherExclusion: /service's (available )?records first|manual resend may duplicate/i,
    },
    {
      lang: 'zh-CN',
      catalog: zh,
      shared: [
        /服务端?可用记录|服务记录/,
        /手动重发可能重复发送/,
        /请勿重复发送/,
      ],
      stopped: [/^已停止等待/, /服务可能已收到消息/],
      discarded: [/^交接后未获得可用回复/, /结果不确定/, /服务可能已收到消息/, /重新确认/],
      failed: [/^未收到可用回复/, /结果不明/, /无法确认消息是否已发送/, /请先查服务端可用记录/,
        /手动重发可能重复发送/, /重新确认/, /不会自动重发/],
      failedForbidden: /交接后/,
      forbidden: /未发送|发送失败|确定失败|本地对话/,
      otherExclusion: /服务.*记录|手动重发可能重复/,
    },
  ];
  for (const item of cases) {
    const { lang, catalog, shared, forbidden } = item;
    for (const key of warningKeys) {
      const copy = catalog[key];
      for (const re of shared) assert.match(copy, re, `${lang}/${key}: missing shared duplicate/service-record phrase ${re}`);
      assert.doesNotMatch(copy, forbidden, `${lang}/${key}: must not claim not-sent/definite failure/local chat`);
    }
    for (const re of item.stopped) assert.match(catalog['chat.turn_stopped'], re, `${lang}/stopped`);
    for (const re of item.discarded) assert.match(catalog['chat.turn_discarded'], re, `${lang}/discarded`);
    for (const re of item.failed) assert.match(catalog['chat.turn_failed'], re, `${lang}/failed`);
    assert.doesNotMatch(catalog['chat.turn_failed'], item.failedForbidden, `${lang}/failed: cannot assert handoff`);
    for (const key of Object.keys(catalog)) {
      if (warningKeys.includes(key) || !key.startsWith('chat.turn_')) continue;
      assert.doesNotMatch(catalog[key], item.otherExclusion,
        `${lang}/${key}: new duplicate/service-record warning must stay on uncertain ticket states only`);
    }
  }
});

test('byok_after_handoff shows turn_discarded warning, keeps an editable draft, and never auto-resends', async () => {
  for (const lang of ['en', 'zh-CN']) {
    resetChat();
    const active = await openPreview(lang, async (cmd) => {
      if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
      if (cmd === 'byok_prepare_turn') return 'ticket-handoff';
      if (cmd === 'byok_review_turn') throw 'byok_after_handoff';
      if (cmd === 'byok_cancel_turn') throw new Error('cancel should not run after post-handoff failure');
      throw new Error(`unexpected bridge call ${cmd}`);
    });
    const attempt = await submitDraft(active, draft);
    const catalog = lang === 'en' ? en : zh;
    const warning = catalog['chat.turn_discarded'];
    assert.deepEqual(attempt, [
      ['byok_get_turn_version', undefined],
      ['byok_prepare_turn', { keyRef: profile.keyRef, text: draft, expectedVersion: 'opaque-version-1' }],
      ['byok_review_turn', { id: 'ticket-handoff' }],
    ], `${lang}: one explicit attempt only`);
    assert.equal(active.html.includes(warning), true, `${lang}: post-handoff warning rendered`);
    assert.match(active.html, lang === 'en' ? /check the service's records first/i : /请先查服务记录/, `${lang}: rendered records-first guidance`);
    assert.equal(active.html.includes(catalog['chat.turn_failed']), false, `${lang}: not generic unknown warning`);
    assert.equal(active.html.includes(catalog['chat.turn_not_sent']), false, `${lang}: not false not-sent warning`);
    assert.equal(active.html.includes(catalog['chat.turn_stopped']), false, `${lang}: not stop-waiting warning`);
    assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${lang}: not mislabeled cancelled`);
    assert.equal(active.html.includes(catalog['chat.turn_reply']), false, `${lang}: no false success`);
    assert.equal(active.box.value, draft, `${lang}: draft kept`);
    assert.doesNotMatch(active.html, /id="byok-text"[^>]*readonly/, `${lang}: draft remains editable`);
    assert.equal(chat.draftText(), 'local draft stays', `${lang}: local chat draft untouched`);
    assert.equal(calls.some(([cmd]) => cmd === 'chat_send'), false, `${lang}: no local chat_send`);
    const after = calls.length;
    await flush();
    assert.equal(calls.length, after, `${lang}: no automatic retry`);
    const turnsBeforeNav = turnCalls().length;
    chat.destroy();
    await actions['chat-byok']();
    assert.equal(active.box.value, draft);
    assert.equal(active.html.includes(warning), true, `${lang}: caution warning survives navigation`);
    assert.equal(turnCalls().length, turnsBeforeNav, `${lang}: navigation does not auto-resend/review`);
  }
});

test('ticket-less failures, pre-handoff rejections, and local chat do not show duplicate-resend warnings', async () => {
  const warningFor = (lang) => lang === 'en'
    ? /check the service's (available )?records first|manual resend may duplicate/i
    : /请先查服务(端可用)?记录|手动重发可能重复/;
  for (const lang of ['en', 'zh-CN']) {
    const catalog = lang === 'en' ? en : zh;
    const warningPhrase = warningFor(lang);
    const assertNoWarning = (active, label) => {
      for (const key of warningKeys) assert.equal(active.html.includes(catalog[key]), false, `${lang}/${label}: no ${key}`);
      assert.doesNotMatch(active.html, warningPhrase, `${lang}/${label}: no duplicate/service-record warning`);
    };

    // Prepare-stage failures before a ticket: definitely not sent.
    for (const raw of ['byok_store', 'byok_invalid', 'byok_request_failed']) {
      resetChat();
      const active = await openPreview(lang, async (cmd) => {
        if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
        if (cmd === 'byok_prepare_turn') throw raw;
        throw new Error(`unexpected bridge call ${cmd}`);
      });
      const attempt = await submitDraft(active, draft);
      assert.deepEqual(attempt.map(([cmd]) => cmd), ['byok_get_turn_version', 'byok_prepare_turn'], `${lang}/${raw}: version read then only prepare called`);
      assert.equal(active.html.includes(catalog['chat.turn_not_sent']), true, `${lang}/${raw}: not-sent copy shown`);
      assertNoWarning(active, raw);
      assert.equal(active.box.value, draft);
      assert.equal(chat.draftText(), 'local draft stays');
      const count = calls.length;
      await flush();
      assert.equal(calls.length, count, `${lang}/${raw}: no automatic retry`);
    }

    // Dedicated pre-handoff rejections: cancelled/stale/unverified keep their own prompt.
    for (const [raw, key] of [['byok_cancelled', 'chat.turn_cancelled'], ['byok_stale', 'chat.turn_stale'], ['byok_caller_unverified', 'chat.turn_unverified']]) {
      resetChat();
      const active = await openPreview(lang, async (cmd) => {
        if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
        if (cmd === 'byok_prepare_turn') return 'ticket-pre-handoff';
        if (cmd === 'byok_review_turn') throw raw;
        throw new Error(`unexpected bridge call ${cmd}`);
      });
      const attempt = await submitDraft(active, draft);
      assert.deepEqual(attempt, [
        ['byok_get_turn_version', undefined],
        ['byok_prepare_turn', { keyRef: profile.keyRef, text: draft, expectedVersion: 'opaque-version-1' }],
        ['byok_review_turn', { id: 'ticket-pre-handoff' }],
      ], `${lang}/${raw}: explicit attempt`);
      assert.equal(active.html.includes(catalog[key]), true, `${lang}/${raw}: dedicated pre-handoff prompt shown`);
      assertNoWarning(active, raw);
      assert.equal(active.box.value, draft);
      assert.equal(chat.draftText(), 'local draft stays');
      const count = calls.length;
      await flush();
      assert.equal(calls.length, count, `${lang}/${raw}: no automatic retry`);
    }

    // Local chat view never shows these BYOK warnings.
    resetChat();
    const active = await openPreview(lang);
    await actions['chat-local']();
    assertNoWarning(active, 'local chat');
    assert.equal(chat.draftText(), 'local draft stays', `${lang}: local chat draft unchanged`);
  }
});

test('ticket-unknown review failures show turn_failed duplicate warning without asserting handoff', async () => {
  const failedCopyChecks = {
    en: [/check the service's available records first/i, /manual resend may duplicate the message/i, /confirm again/i, /No automatic retry\./],
    'zh-CN': [/请先查服务端可用记录/, /手动重发可能重复发送/, /重新确认/, /不会自动重发/],
  };
  for (const lang of ['en', 'zh-CN']) {
    const catalog = lang === 'en' ? en : zh;
    const warningPhrase = lang === 'en'
      ? /check the service's available records first|manual resend may duplicate/i
      : /请先查服务端可用记录|手动重发可能重复/;
    for (const raw of ['byok_request_failed', 'byok_store', 'byok_invalid', 'unknown failure']) {
      resetChat();
      const active = await openPreview(lang, async (cmd) => {
        if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
        if (cmd === 'byok_prepare_turn') return 'ticket-unknown';
        if (cmd === 'byok_review_turn') throw raw;
        throw new Error(`unexpected bridge call ${cmd}`);
      });
      const attempt = await submitDraft(active, draft);
      assert.deepEqual(attempt, [
        ['byok_get_turn_version', undefined],
        ['byok_prepare_turn', { keyRef: profile.keyRef, text: draft, expectedVersion: 'opaque-version-1' }],
        ['byok_review_turn', { id: 'ticket-unknown' }],
      ], `${lang}/${raw}: explicit attempt only`);
      assert.equal(active.html.includes(catalog['chat.turn_failed']), true, `${lang}/${raw}: turn_failed shown`);
      for (const re of failedCopyChecks[lang]) assert.match(active.html, re, `${lang}/${raw}: turn_failed carries duplicate/service-record guidance`);
      assert.doesNotMatch(catalog['chat.turn_failed'], lang === 'en' ? /after handoff/i : /交接后/, `${lang}/${raw}: cannot assert handoff`);
      assert.equal(active.html.includes(catalog['chat.turn_discarded']), false, `${lang}/${raw}: not post-handoff discarded copy`);
      assert.equal(active.html.includes(catalog['chat.turn_stopped']), false, `${lang}/${raw}: not stop-waiting copy`);
      assert.equal(active.html.includes(catalog['chat.turn_not_sent']), false, `${lang}/${raw}: not false not-sent copy`);
      assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${lang}/${raw}: not cancelled copy`);
      assert.equal(active.html.includes(catalog['chat.turn_stale']), false, `${lang}/${raw}: not stale copy`);
      assert.equal(active.html.includes(catalog['chat.turn_unverified']), false, `${lang}/${raw}: not unverified copy`);
      assert.match(active.html, warningPhrase, `${lang}/${raw}: rendered duplicate/service-record guidance`);
      assert.equal(active.box.value, draft, `${lang}/${raw}: draft kept`);
      assert.doesNotMatch(active.html, /id="byok-text"[^>]*readonly/, `${lang}/${raw}: editable draft`);
      assert.equal(chat.draftText(), 'local draft stays', `${lang}/${raw}: local draft untouched`);
      assert.equal(calls.some(([cmd]) => cmd === 'chat_send'), false, `${lang}/${raw}: no chat_send`);
      const after = calls.length;
      await flush();
      assert.equal(calls.length, after, `${lang}/${raw}: no automatic retry`);
      const turnsBeforeNav = turnCalls().length;
      chat.destroy();
      await actions['chat-byok']();
      assert.equal(active.box.value, draft);
      assert.equal(active.html.includes(catalog['chat.turn_failed']), true, `${lang}/${raw}: warning survives navigation`);
      assert.equal(turnCalls().length, turnsBeforeNav, `${lang}/${raw}: navigation does not auto-retry`);
    }
  }
});

test('manual retry after an uncertain warning needs an explicit fresh ticket, never chat_send', async () => {
  for (const lang of ['en', 'zh-CN']) {
    const catalog = lang === 'en' ? en : zh;
    for (const [firstError, firstKey] of [['byok_after_handoff', 'chat.turn_discarded'], ['byok_request_failed', 'chat.turn_failed']]) {
      resetChat();
      let prepareSeq = 0;
      let reviewSeq = 0;
      const active = await openPreview(lang, async (cmd) => {
        if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
        if (cmd === 'byok_prepare_turn') { prepareSeq++; return `ticket-${prepareSeq}`; }
        if (cmd === 'byok_review_turn') {
          reviewSeq++;
          if (reviewSeq === 1) throw firstError;
          throw 'byok_cancelled';
        }
        if (cmd === 'byok_cancel_turn') return false;
        throw new Error(`unexpected bridge call ${cmd}`);
      });
      const firstAttempt = await submitDraft(active, draft);
      assert.deepEqual(firstAttempt, [
        ['byok_get_turn_version', undefined],
        ['byok_prepare_turn', { keyRef: profile.keyRef, text: draft, expectedVersion: 'opaque-version-1' }],
        ['byok_review_turn', { id: 'ticket-1' }],
      ], `${lang}/${firstError}: first explicit attempt`);
      assert.equal(active.html.includes(catalog[firstKey]), true, `${lang}/${firstError}: initial warning shown`);
      assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${lang}/${firstError}: not cancelled yet`);
      const edited = draft + ' edited';
      active.box.value = edited;
      active.box.dispatchEvent(new Event('input'));
      const before = calls.length;
      active.button.click();
      await flush();
      assert.deepEqual(calls.slice(before), [
        ['byok_get_turn_version', undefined],
        ['byok_prepare_turn', { keyRef: profile.keyRef, text: edited, expectedVersion: 'opaque-version-2' }],
        ['byok_review_turn', { id: 'ticket-2' }],
      ], `${lang}/${firstError}: manual retry reads a fresh opaque version then uses fresh explicit prepare/review ticket`);
      assert.equal(calls.slice(before).some(([cmd]) => cmd === 'chat_send'), false, `${lang}/${firstError}: manual retry never calls chat_send`);
      assert.equal(active.html.includes(catalog['chat.byok_cancelled_after_uncertain']), true, `${lang}/${firstError}: fresh cancelled attempt shows the scoped prior-uncertain reminder`);
      assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${lang}/${firstError}: ordinary first-cancel copy must not claim nothing was sent`);
      assert.equal(active.html.includes(catalog[firstKey]), false, `${lang}/${firstError}: old warning replaced by explicit attempt result`);
      assert.equal(active.box.value, edited);
      assert.equal(chat.draftText(), 'local draft stays');
      const after = calls.length;
      await flush();
      assert.equal(calls.length, after, `${lang}/${firstError}: no automatic retry after manual attempt`);
    }
  }
});

test('post-handoff stop and unknown cancel show turn_stopped warning; pre-handoff cancel stays turn_cancelled', async () => {
  for (const lang of ['en', 'zh-CN']) {
    const catalog = lang === 'en' ? en : zh;
    const warningPhrase = lang === 'en' ? /check the service's records first/i : /请先查服务记录/;
    const duplicatePhrase = lang === 'en' ? /manual resend may duplicate the message/i : /手动重发可能重复发送/;
    for (const [behavior, expectedKey] of [[true, 'chat.turn_stopped'], ['throw', 'chat.turn_stopped'], [false, 'chat.turn_cancelled']]) {
      resetChat();
      let settleReview;
      const active = await openPreview(lang, async (cmd) => {
        if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
        if (cmd === 'byok_prepare_turn') return `ticket-stop-${String(behavior)}`;
        if (cmd === 'byok_review_turn') return new Promise((resolve, reject) => { settleReview = { resolve, reject }; });
        if (cmd === 'byok_cancel_turn') {
          if (behavior === 'throw') throw new Error('synthetic cancel result unknown');
          return behavior;
        }
        throw new Error(`unexpected bridge call ${cmd}`);
      });
      const first = await submitDraft(active, draft);
      assert.deepEqual(first, [
        ['byok_get_turn_version', undefined],
        ['byok_prepare_turn', { keyRef: profile.keyRef, text: draft, expectedVersion: 'opaque-version-1' }],
        ['byok_review_turn', { id: `ticket-stop-${String(behavior)}` }],
      ], `${lang}/${String(behavior)}: explicit start`);
      const beforeCancel = calls.length;
      active.button.click();
      await flush();
      const cancelCalls = calls.slice(beforeCancel);
      assert.deepEqual(cancelCalls.map(([cmd]) => cmd), ['byok_cancel_turn'], `${lang}/${String(behavior)}: explicit stop calls cancel once`);
      assert.equal(active.html.includes(catalog[expectedKey]), true, `${lang}/${String(behavior)}: expected stop/cancel warning`);
      assert.equal(active.box.value, draft, `${lang}/${String(behavior)}: draft kept after stop/cancel`);
      assert.doesNotMatch(active.html, /id="byok-text"[^>]*readonly/, `${lang}/${String(behavior)}: draft remains editable`);
      assert.equal(chat.draftText(), 'local draft stays', `${lang}/${String(behavior)}: local draft untouched`);
      if (expectedKey === 'chat.turn_stopped') {
        assert.match(active.html, warningPhrase, `${lang}/${String(behavior)}: records-first warning shown`);
        assert.match(active.html, duplicatePhrase, `${lang}/${String(behavior)}: manual-resend duplicate warning shown`);
        assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${lang}/${String(behavior)}: not pre-handoff cancelled`);
        assert.equal(active.html.includes(catalog['chat.turn_discarded']), false, `${lang}/${String(behavior)}: not post-handoff reply warning`);
        assert.equal(active.html.includes(catalog['chat.turn_failed']), false, `${lang}/${String(behavior)}: not generic unknown warning`);
        assert.equal(active.html.includes(catalog['chat.turn_not_sent']), false, `${lang}/${String(behavior)}: not false not-sent warning`);
      } else {
        assert.equal(active.html.includes(catalog['chat.turn_stopped']), false, `${lang}/false: not post-handoff stop warning`);
        assert.equal(active.html.includes(catalog['chat.turn_discarded']), false, `${lang}/false: not post-handoff warning`);
        assert.equal(active.html.includes(catalog['chat.turn_failed']), false, `${lang}/false: not generic unknown warning`);
        assert.doesNotMatch(active.html, warningPhrase, `${lang}/false: no records-first warning on pre-handoff cancel`);
        assert.doesNotMatch(active.html, duplicatePhrase, `${lang}/false: no duplicate warning on pre-handoff cancel`);
      }
      const afterCancel = calls.length;
      await flush();
      assert.equal(calls.length, afterCancel, `${lang}/${String(behavior)}: no automatic retry after stop/cancel`);
      assert.equal(calls.some(([cmd]) => cmd === 'chat_send'), false, `${lang}/${String(behavior)}: no local chat_send`);
      settleReview.resolve('late synthetic answer');
      await flush();
      assert.equal(active.html.includes('late synthetic answer'), false, `${lang}/${String(behavior)}: late reply ignored`);
      assert.equal(active.html.includes(catalog[expectedKey]), true, `${lang}/${String(behavior)}: late reply keeps status`);
      assert.equal(active.box.value, draft);
      assert.equal(chat.draftText(), 'local draft stays');
    }
  }
});
