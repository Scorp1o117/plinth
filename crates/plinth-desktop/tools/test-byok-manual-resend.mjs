// Targeted Node test for manual resend after an uncertain BYOK turn outcome.
// Uses real frontend modules + the synthetic in-memory Tauri bridge only; no WebView/IPC/TLS/network.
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

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-byok-manual-resend-'));
process.on('exit', () => { try { rmSync(dir, { recursive: true, force: true }); } catch {} });
for (const file of ['motion.js', 'util.js', 'routes.js', 'i18n.js', 'api.js', 'store.js', 'downloadreg.js', 'libroot.js', 'chat-context.js', 'attachments.js', 'compose.js', 'service-discovery.mjs']) {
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
i18n.setLanguage('en');
await store.wire();
rmSync(dir, { recursive: true, force: true });

const flush = async (n = 6) => { for (let i = 0; i < n; i++) await new Promise((r) => setImmediate(r)); };
const profile = { keyRef: 'ref-manual-resend', baseUrl: 'https://example.invalid/v1', model: 'M' };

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

test('manual resend after an uncertain stop edits, re-previews, confirms with a fresh ticket, and ignores the late old reply', async () => {
  for (const lateMode of ['resolve', 'reject']) {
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
    const active = installView();
    const originalText = '  original turn text  ';
    const editedText = '  edited retry text  ';
    let releaseOldReview;
    let releaseNewReview;
    const prepared = [];
    const reviews = [];
    const cancels = [];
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
        prepared.push(req);
        return prepared.length === 1 ? 'ticket-old' : 'ticket-new';
      }
      if (cmd === 'byok_review_turn') {
        reviews.push(req.id);
        if (req.id === 'ticket-old') return new Promise((resolve, reject) => { releaseOldReview = { resolve, reject }; });
        return new Promise((resolve) => { releaseNewReview = resolve; });
      }
      if (cmd === 'byok_cancel_turn') {
        cancels.push(req.id);
        return true; // handed off is unknown / possibly received
      }
      throw new Error(`unexpected bridge call ${cmd}`);
    };
    try {
      await actions['chat-local']();
      await actions['chat-byok']();
      active.box.value = originalText;
      active.box.dispatchEvent(new Event('input'));
      active.button.click();
      await flush();
      assert.deepEqual(prepared, [{ keyRef: profile.keyRef, text: originalText, expectedVersion: 'opaque-version-1' }]);
      assert.deepEqual(reviews, ['ticket-old']);
      assert.deepEqual(cancels, []);
      assert.equal(active.html.includes(en['chat.turn_wait']), true);

      // Stop while the old review is pending; cancel says handed/unknown -> uncertain stopped status.
      active.button.click();
      await flush();
      assert.deepEqual(cancels, ['ticket-old']);
      assert.equal(active.html.includes(en['chat.turn_stopped']), true);
      assert.equal(active.box.value, originalText);

      // Edit while the old review is still pending; status remains uncertain, draft edits are kept.
      active.box.value = editedText;
      active.box.dispatchEvent(new Event('input'));
      assert.equal(active.box.value, editedText);
      assert.equal(active.html.includes(en['chat.turn_stopped']), true);
      assert.equal(prepared.length, 1, 'editing alone never resends');
      assert.equal(reviews.length, 1, 'editing alone never repeats the old review');

      // Leave Chat and explicitly re-preview the same profile: edited warning text is restored, nothing is sent.
      chat.destroy();
      await actions['chat-byok']();
      assert.equal(active.box.value, editedText);
      assert.equal(active.html.includes(en['chat.turn_stopped']), true, 'uncertain warning survives re-preview');
      assert.equal(prepared.length, 1);
      assert.equal(reviews.length, 1);
      const beforeNewTurn = calls.length;

      // Explicit review now needs a fresh prepare/ticket with the edited text.
      active.button.click();
      await flush();
      assert.deepEqual(prepared, [
        { keyRef: profile.keyRef, text: originalText, expectedVersion: 'opaque-version-1' },
        { keyRef: profile.keyRef, text: editedText, expectedVersion: 'opaque-version-2' },
      ]);
      assert.deepEqual(reviews, ['ticket-old', 'ticket-new']);
      assert.notEqual(reviews[1], reviews[0], 'old ticket is never reused');
      assert.deepEqual(cancels, ['ticket-old']);
      assert.deepEqual(calls.slice(beforeNewTurn), [
        ['byok_get_turn_version', undefined],
        ['byok_prepare_turn', { keyRef: profile.keyRef, text: editedText, expectedVersion: 'opaque-version-2' }],
        ['byok_review_turn', { id: 'ticket-new' }],
      ]);

      // The old pending response arrives late while the new round waits for confirmation.
      if (lateMode === 'resolve') releaseOldReview.resolve('OLD-LATE-REPLY');
      else releaseOldReview.reject('byok_request_failed');
      await flush();
      assert.equal(active.html.includes('OLD-LATE-REPLY'), false, `${lateMode}: late old reply must not display`);
      assert.equal(active.box.value, editedText, `${lateMode}: new pending draft untouched`);
      assert.deepEqual(reviews, ['ticket-old', 'ticket-new'], `${lateMode}: old review not retried`);
      assert.equal(chat.draftText(), 'local draft stays');

      // The new round completes normally; no old reply, no automatic retry.
      releaseNewReview('NEW-ROUND-REPLY');
      await flush();
      assert.equal(active.html.includes('NEW-ROUND-REPLY'), true);
      assert.equal(active.html.includes('OLD-LATE-REPLY'), false);
      assert.equal(active.box.value, '');
      assert.deepEqual(prepared, [
        { keyRef: profile.keyRef, text: originalText, expectedVersion: 'opaque-version-1' },
        { keyRef: profile.keyRef, text: editedText, expectedVersion: 'opaque-version-2' },
      ]);
      assert.deepEqual(reviews, ['ticket-old', 'ticket-new']);
      assert.deepEqual(cancels, ['ticket-old']);
      assert.equal(calls.some(([cmd]) => cmd === 'chat_send'), false);
      assert.equal(chat.draftText(), 'local draft stays');
      const after = calls.length;
      await flush();
      assert.equal(calls.length, after, `${lateMode}: no automatic retry after new reply`);
    } finally {
      chat.destroy();
    }
  }
});
