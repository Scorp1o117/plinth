// Targeted UI-copy simulation for the post-handoff uncertain BYOK state (test-only synthetic bridge).
//
// Verifies the updated chat.turn_discarded copy in both languages: the service may have received,
// a manual resend may duplicate, check service records first, and no false not-sent/failure/local
// wording. It also checks that only byok_after_handoff uses this warning, that drafts/local chat
// stay intact, and that no automatic resend or direct chat_send occurs. No real WebView/Tauri IPC,
// settings, credentials, network, models or engines.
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
      return handler(cmd, req);
    },
  },
  event: { listen: async (name, fn) => { listeners[name] = (payload) => fn({ payload }); } },
};

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-byok-handoff-warning-'));
process.on('exit', () => { try { rmSync(dir, { recursive: true, force: true }); } catch {} });
for (const file of ['motion.js', 'util.js', 'routes.js', 'i18n.js', 'api.js', 'store.js', 'downloadreg.js', 'libroot.js', 'chat-context.js', 'attachments.js', 'service-discovery.mjs']) {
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
  handler = nextHandler || (async (cmd) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
    throw new Error(`unexpected bridge call ${cmd}`);
  });
  i18n.setLanguage(lang);
  const active = installView();
  await actions['chat-local']();
  await actions['chat-byok']();
  return active;
}

async function submitDraft(active, text, wait = true) {
  active.box.value = text;
  active.box.dispatchEvent(new Event('input'));
  const before = calls.length;
  active.button.click();
  if (wait) await flush();
  return calls.slice(before);
}

test('post-handoff warning names receipt, manual-resend duplication, and service records only for turn_stopped and turn_discarded', () => {
  const shared = [
    ['en', [
      /service may (already )?have received the message/i,
      /check the service's records first/i,
      /manual resend may duplicate the message/i,
      /do not resend/i,
    ], /\bnot sent\b|definitely failed|send failed|local chat/i],
    ['zh-CN', [
      /服务可能(已|已经)?收到消息/,
      /请先查服务记录/,
      /手动重发可能重复发送/,
      /请勿重复发送/,
    ], /未发送|发送失败|确定失败|本地对话/],
  ];
  const catalogs = { en, 'zh-CN': zh };
  for (const [lang, required, forbidden] of shared) {
    const catalog = catalogs[lang];
    for (const key of ['chat.turn_stopped', 'chat.turn_discarded']) {
      const copy = catalog[key];
      for (const re of required) assert.match(copy, re, `${lang}/${key}: missing required post-handoff warning phrase ${re}`);
      assert.doesNotMatch(copy, forbidden, `${lang}/${key}: must not claim not-sent/definite failure/local chat`);
      assert.doesNotMatch(copy, /本地对话|local chat/i);
    }
    assert.match(catalog['chat.turn_stopped'], lang === 'en' ? /^Stopped waiting\./ : /^已停止等待/);
    assert.match(catalog['chat.turn_stopped'], lang === 'en' ? /service may already have received the message/i : /服务可能已收到消息/);
    assert.match(catalog['chat.turn_discarded'], lang === 'en' ? /^No usable reply after handoff\./ : /^交接后未获得可用回复/);
    assert.match(catalog['chat.turn_discarded'], lang === 'en' ? /outcome is uncertain/i : /结果不确定/);
    assert.match(catalog['chat.turn_discarded'], lang === 'en' ? /service may have received the message/i : /服务可能已收到消息/);
    assert.match(catalog['chat.turn_discarded'], lang === 'en' ? /confirm again/i : /重新确认/);
    for (const key of Object.keys(catalog)) {
      if (key === 'chat.turn_stopped' || key === 'chat.turn_discarded' || !key.startsWith('chat.turn_')) continue;
      assert.doesNotMatch(catalog[key], lang === 'en' ? /records first|manual resend may duplicate/i : /服务记录|手动重发可能重复/,
        `${lang}/${key}: new duplicate warning must stay on post-handoff turn_stopped/turn_discarded only`);
    }
  }
});

test('byok_after_handoff shows the new warning, keeps an editable draft, and never auto-resends', async () => {
  for (const lang of ['en', 'zh-CN']) {
    resetChat();
    const active = await openPreview(lang, async (cmd, req) => {
      if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
      if (cmd === 'byok_prepare_turn') return 'ticket-handoff';
      if (cmd === 'byok_review_turn') throw 'byok_after_handoff';
      if (cmd === 'byok_cancel_turn') { throw new Error('cancel should not run after post-handoff failure'); }
      throw new Error(`unexpected bridge call ${cmd}`);
    });
    const attempt = await submitDraft(active, draft);
    const catalog = lang === 'en' ? en : zh;
    const warning = catalog['chat.turn_discarded'];
    assert.deepEqual(attempt, [
      ['byok_prepare_turn', { keyRef: profile.keyRef, text: draft }],
      ['byok_review_turn', { id: 'ticket-handoff' }],
    ], `${lang}: one explicit attempt only`);
    assert.equal(active.html.includes(warning), true, `${lang}: post-handoff warning rendered`);
    assert.match(active.html, lang === 'en' ? /check the service's records first/i : /请先查服务记录/, `${lang}: rendered text includes records-first guidance`);
    assert.equal(active.html.includes(catalog['chat.turn_failed']), false, `${lang}: not generic pre-send warning`);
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
    const turnCalls = () => calls.filter(([cmd]) => ['byok_prepare_turn', 'byok_review_turn', 'byok_cancel_turn', 'chat_send'].includes(cmd));
    const turnsBeforeNav = turnCalls().length;
    // Existing MAYBE_SENT behavior: the post-handoff warning survives explicit navigation.
    chat.destroy();
    await actions['chat-byok']();
    assert.equal(active.box.value, draft);
    assert.equal(active.html.includes(warning), true, `${lang}: caution warning survives navigation`);
    assert.equal(turnCalls().length, turnsBeforeNav, `${lang}: navigation does not auto-resend/review`);
  }
});

test('non-post-handoff errors and local chat do not display the new duplicate-resend warning', async () => {
  for (const lang of ['en', 'zh-CN']) {
    const catalog = lang === 'en' ? en : zh;
    const postHandoffCopies = [catalog['chat.turn_stopped'], catalog['chat.turn_discarded']];
    const warningPhrase = lang === 'en' ? /check the service's records first/i : /请先查服务记录/;

    // Prepare-stage failure: definitely not sent, no ticket, no post-handoff warning.
    resetChat();
    let active = await openPreview(lang, async (cmd) => {
      if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
      if (cmd === 'byok_prepare_turn') throw 'byok_store';
      throw new Error(`unexpected bridge call ${cmd}`);
    });
    await submitDraft(active, draft);
    assert.equal(active.html.includes(catalog['chat.turn_not_sent']), true, `${lang}: prepare failure shows not-sent`);
    for (const copy of postHandoffCopies) assert.equal(active.html.includes(copy), false, `${lang}: no post-handoff warning on prepare failure`);
    assert.doesNotMatch(active.html, warningPhrase);
    assert.equal(active.box.value, draft);
    assert.equal(chat.draftText(), 'local draft stays');

    // Unknown review-stage failure (non-dedicated): generic uncertain warning, not post-handoff copy.
    resetChat();
    active = await openPreview(lang, async (cmd) => {
      if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
      if (cmd === 'byok_prepare_turn') return 'ticket-unknown';
      if (cmd === 'byok_review_turn') throw 'byok_request_failed';
      throw new Error(`unexpected bridge call ${cmd}`);
    });
    await submitDraft(active, draft);
    assert.equal(active.html.includes(catalog['chat.turn_failed']), true, `${lang}: unknown failure shows generic uncertain copy`);
    for (const copy of postHandoffCopies) assert.equal(active.html.includes(copy), false, `${lang}: post-handoff copy not reused on non-dedicated unknown failure`);
    assert.doesNotMatch(active.html, warningPhrase);
    assert.equal(active.box.value, draft);
    assert.equal(chat.draftText(), 'local draft stays');

    // Pre-handoff cancellation: dedicated cancelled copy, no post-handoff warning.
    resetChat();
    active = await openPreview(lang, async (cmd) => {
      if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
      if (cmd === 'byok_prepare_turn') return 'ticket-cancelled';
      if (cmd === 'byok_review_turn') throw 'byok_cancelled';
      throw new Error(`unexpected bridge call ${cmd}`);
    });
    await submitDraft(active, draft);
    assert.equal(active.html.includes(catalog['chat.turn_cancelled']), true, `${lang}: cancelled copy shown`);
    for (const copy of postHandoffCopies) assert.equal(active.html.includes(copy), false, `${lang}: no post-handoff warning on cancel`);
    assert.doesNotMatch(active.html, warningPhrase);

    // Local chat view does not show the post-handoff warning.
    resetChat();
    active = await openPreview(lang);
    await actions['chat-local']();
    for (const copy of postHandoffCopies) assert.equal(active.html.includes(copy), false, `${lang}: local chat view has no post-handoff warning`);
    assert.doesNotMatch(active.html, warningPhrase);
    assert.equal(chat.draftText(), 'local draft stays', `${lang}: local chat draft unchanged`);
  }
});

test('manual retry after post-handoff warning needs an explicit click and fresh ticket, never chat_send', async () => {
  for (const lang of ['en', 'zh-CN']) {
    resetChat();
    const catalog = lang === 'en' ? en : zh;
    let prepareSeq = 0;
    let reviewSeq = 0;
    const active = await openPreview(lang, async (cmd, req) => {
      if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
      if (cmd === 'byok_prepare_turn') { prepareSeq++; return `ticket-${prepareSeq}`; }
      if (cmd === 'byok_review_turn') {
        reviewSeq++;
        if (reviewSeq === 1) throw 'byok_after_handoff';
        throw 'byok_cancelled';
      }
      if (cmd === 'byok_cancel_turn') return false;
      throw new Error(`unexpected bridge call ${cmd}`);
    });
    const firstAttempt = await submitDraft(active, draft);
    assert.deepEqual(firstAttempt, [
      ['byok_prepare_turn', { keyRef: profile.keyRef, text: draft }],
      ['byok_review_turn', { id: 'ticket-1' }],
    ], `${lang}: first explicit attempt`);
    assert.equal(active.html.includes(catalog['chat.turn_discarded']), true, `${lang}: warning first`);
    assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${lang}: not cancelled yet`);
    const edited = draft + ' edited';
    active.box.value = edited;
    active.box.dispatchEvent(new Event('input'));
    const before = calls.length;
    active.button.click();
    await flush();
    assert.deepEqual(calls.slice(before), [
      ['byok_prepare_turn', { keyRef: profile.keyRef, text: edited }],
      ['byok_review_turn', { id: 'ticket-2' }],
    ], `${lang}: manual retry uses a fresh explicit prepare/review ticket`);
    assert.equal(calls.slice(before).some(([cmd]) => cmd === 'chat_send'), false, `${lang}: manual retry never calls chat_send`);
    assert.equal(active.html.includes(catalog['chat.turn_cancelled']), true, `${lang}: fresh explicit attempt reaches cancelled state`);
    assert.equal(active.html.includes(catalog['chat.turn_discarded']), false, `${lang}: old warning replaced by new explicit attempt result`);
    assert.equal(active.box.value, edited);
    assert.equal(chat.draftText(), 'local draft stays');
    const after = calls.length;
    await flush();
    assert.equal(calls.length, after, `${lang}: no automatic retry after manual attempt`);
  }
});

test('post-handoff stop and unknown cancel show the duplicate warning on turn_stopped; pre-handoff cancel stays turn_cancelled', async () => {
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
        ['byok_prepare_turn', { keyRef: profile.keyRef, text: draft }],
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
