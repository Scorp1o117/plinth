// Targeted Node tests for BYOK turn failure display phases (test-only synthetic bridge).
//
// Covers prepare-stage definite not-sent, pre-confirmation dedicated rejections, unknown
// post-prepare outcome, and no automatic retry. No real WebView/Tauri IPC/network/credentials.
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

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-byok-failure-states-'));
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
const profile = { keyRef: 'ref-turn-failure-state', baseUrl: 'https://example.invalid/v1', model: 'M' };
const draft = '  synthetic summary draft  ';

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

async function runTurn({ lang, prepare, review }) {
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
  i18n.setLanguage(lang);
  const active = installView();
  let versionSeq = 0;
  let lastVersion = null;
  const usedVersions = new Set();
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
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
      return prepare(req);
    }
    if (cmd === 'byok_review_turn') return review(req);
    if (cmd === 'byok_cancel_turn') return false;
    throw new Error(`unexpected bridge call ${cmd}`);
  };
  await actions['chat-local']();
  await actions['chat-byok']();
  const before = calls.length;
  active.box.value = draft;
  active.box.dispatchEvent(new Event('input'));
  active.button.click();
  await flush();
  const attempt = calls.slice(before);
  const countAfter = calls.length;
  await flush();
  assert.equal(calls.length, countAfter, `${lang}: no automatic retry`);
  return { active, attempt, lang, catalogs: lang === 'en' ? en : zh };
}

test('prepare-stage failure is displayed as definitely not sent in both languages and never retries', async () => {
  for (const lang of ['en', 'zh-CN']) {
    for (const raw of ['byok_store', 'byok_invalid', 'byok_request_failed']) {
      const run = await runTurn({
        lang,
        prepare: () => { throw raw; },
        review: () => { throw new Error('review must not run after prepare failure'); },
      });
      assert.deepEqual(run.attempt.map(([cmd]) => cmd), ['byok_get_turn_version', 'byok_prepare_turn']);
      assert.equal(run.active.html.includes(run.catalogs['chat.turn_not_sent']), true, `${lang}/${raw}: not-sent copy shown`);
      assert.equal(run.active.html.includes(run.catalogs['chat.turn_failed']), false, `${lang}/${raw}: not unknown copy`);
      assert.match(run.catalogs['chat.turn_not_sent'], lang === 'en' ? /^This attempt was not sent\./ : /^本次尝试未发送。/);
      assert.equal(run.active.box.value, draft);
      assert.equal(chat.draftText(), 'local draft stays');
    }
  }
});

test('pre-confirmation rejection keeps the original dedicated prompts and sends nothing automatically', async () => {
  const cases = [
    ['byok_cancelled', 'chat.turn_cancelled'],
    ['byok_caller_unverified', 'chat.turn_unverified'],
    ['byok_stale', 'chat.turn_stale'],
    ['byok_after_handoff', 'chat.turn_discarded'],
  ];
  for (const lang of ['en', 'zh-CN']) {
    for (const [raw, key] of cases) {
      const run = await runTurn({
        lang,
        prepare: () => 'ticket-dedicated',
        review: () => { throw raw; },
      });
      assert.deepEqual(run.attempt, [
        ['byok_get_turn_version', undefined],
        ['byok_prepare_turn', { keyRef: profile.keyRef, text: draft, expectedVersion: 'opaque-version-1' }],
        ['byok_review_turn', { id: 'ticket-dedicated' }],
      ], `${lang}/${raw}: one explicit attempt`);
      assert.equal(run.active.html.includes(run.catalogs[key]), true, `${lang}/${raw}: original dedicated prompt kept`);
      assert.equal(run.active.html.includes(run.catalogs['chat.turn_not_sent']), false, `${lang}/${raw}: not not-sent prompt`);
      assert.equal(run.active.html.includes(run.catalogs['chat.turn_failed']), false, `${lang}/${raw}: not generic failure prompt`);
      assert.equal(run.active.box.value, draft);
      assert.equal(chat.draftText(), 'local draft stays');
    }
  }
});

test('unknown post-prepare failure is shown as uncertain rather than not sent, preserves warning, and never retries', async () => {
  for (const lang of ['en', 'zh-CN']) {
    for (const raw of ['byok_request_failed', 'byok_store', 'byok_invalid', 'unknown failure']) {
      const run = await runTurn({
        lang,
        prepare: () => 'ticket-unknown',
        review: () => { throw raw; },
      });
      assert.deepEqual(run.attempt, [
        ['byok_get_turn_version', undefined],
        ['byok_prepare_turn', { keyRef: profile.keyRef, text: draft, expectedVersion: 'opaque-version-1' }],
        ['byok_review_turn', { id: 'ticket-unknown' }],
      ], `${lang}/${raw}: one explicit attempt`);
      const expected = run.catalogs['chat.turn_failed'];
      assert.equal(run.active.html.includes(expected), true, `${lang}/${raw}: unknown copy shown`);
      assert.match(expected, lang === 'en' ? /outcome is uncertain/i : /结果不明/);
      assert.match(expected, lang === 'en' ? /cannot confirm whether the message was sent/i : /无法确认消息是否已发送/);
      assert.equal(run.active.html.includes(run.catalogs['chat.turn_not_sent']), false, `${lang}/${raw}: must not claim definite not sent`);
      assert.equal(run.active.box.value, draft);
      assert.equal(chat.draftText(), 'local draft stays');
      // The original MAYBE_SENT behavior remains: warning survives navigation for unknown outcome.
      chat.destroy();
      await actions['chat-byok']();
      assert.equal(run.active.box.value, draft);
      assert.equal(run.active.html.includes(expected), true, `${lang}/${raw}: unknown warning survives navigation`);
    }
  }
});

test('dedicated prepare-stage errors keep their original prompts ahead of not-sent', async () => {
  for (const lang of ['en', 'zh-CN']) {
    for (const [raw, key, forbiddenKeys] of [
      ['byok_caller_unverified', 'chat.turn_unverified', ['chat.turn_not_sent', 'chat.turn_failed']],
      ['byok_stale', 'chat.turn_not_sent', ['chat.turn_failed', 'chat.turn_stale']],
    ]) {
      const run = await runTurn({
        lang,
        prepare: () => { throw raw; },
        review: () => { throw new Error('review must not run after prepare failure'); },
      });
      assert.deepEqual(run.attempt.map(([cmd]) => cmd), ['byok_get_turn_version', 'byok_prepare_turn']);
      assert.equal(run.active.html.includes(run.catalogs[key]), true, `${lang}/${raw}: expected prepare-stage status shown`);
      for (const forbiddenKey of forbiddenKeys) {
        assert.equal(run.active.html.includes(run.catalogs[forbiddenKey]), false, `${lang}/${raw}: must not show ${forbiddenKey}`);
      }
      assert.equal(run.active.box.value, draft);
      assert.equal(chat.draftText(), 'local draft stays');
    }
  }
});

test('cancellation after a ticket keeps its dedicated status when a late review rejection arrives', async () => {
  for (const lang of ['en', 'zh-CN']) {
    for (const cancelResult of [false, true]) {
      const catalog = lang === 'en' ? en : zh;
      const expectedKey = cancelResult ? 'chat.turn_stopped' : 'chat.turn_cancelled';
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
      i18n.setLanguage(lang);
      const active = installView();
      let rejectReview;
      let cancelCalled = null;
      let versionSeq = 0;
      let lastVersion = null;
      const usedVersions = new Set();
      handler = async (cmd, req) => {
        if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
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
          return 'ticket-cancel-late';
        }
        if (cmd === 'byok_review_turn') return new Promise((_, reject) => { rejectReview = reject; });
        if (cmd === 'byok_cancel_turn') { cancelCalled = req.id; return cancelResult; }
        throw new Error(`unexpected bridge call ${cmd}`);
      };
      await actions['chat-local']();
      await actions['chat-byok']();
      const before = calls.length;
      active.box.value = draft;
      active.box.dispatchEvent(new Event('input'));
      active.button.click();
      await flush();
      assert.deepEqual(calls.slice(before), [
        ['byok_get_turn_version', undefined],
        ['byok_prepare_turn', { keyRef: profile.keyRef, text: draft, expectedVersion: 'opaque-version-1' }],
        ['byok_review_turn', { id: 'ticket-cancel-late' }],
      ], `${lang}/${cancelResult}: one explicit attempt`);
      active.button.click();
      await flush();
      assert.equal(cancelCalled, 'ticket-cancel-late');
      assert.equal(active.html.includes(catalog[expectedKey]), true, `${lang}/${cancelResult}: cancel status shown`);
      rejectReview('byok_request_failed');
      await flush();
      assert.equal(active.html.includes(catalog[expectedKey]), true, `${lang}/${cancelResult}: late rejection keeps dedicated status`);
      assert.equal(active.html.includes(catalog['chat.turn_not_sent']), false, `${lang}/${cancelResult}: no false not-sent`);
      assert.equal(active.html.includes(catalog['chat.turn_failed']), false, `${lang}/${cancelResult}: no false unknown`);
      assert.equal(active.box.value, draft);
      assert.equal(chat.draftText(), 'local draft stays');
      const count = calls.length;
      await flush();
      assert.equal(calls.length, count, `${lang}/${cancelResult}: no automatic retry`);
    }
  }
});
