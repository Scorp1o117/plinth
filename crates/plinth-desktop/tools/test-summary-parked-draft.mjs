// Targeted Node reproduction for the local-summary -> external-preview source boundary.
// Real frontend modules + synthetic in-memory Tauri bridge only; no real WebView/Tauri IPC/network/TLS.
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

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-summary-parked-'));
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
assert.equal(typeof listeners['chat://delta'], 'function');
rmSync(dir, { recursive: true, force: true });

const emit = (payload) => listeners['chat://delta'](payload);
const flush = async (n = 6) => { for (let i = 0; i < n; i++) await new Promise((r) => setImmediate(r)); };
const profile = { keyRef: 'ref-summary-park', baseUrl: 'https://example.invalid/v1', model: 'M' };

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

test('route-parked external draft is replaced by explicit summary preview while edited local draft stays intact', async () => {
  chat.destroy();
  chat.clearChat();
  calls.length = 0;
  const oldMessages = [
    { role: 'user', content: 'OLD-ORIGINAL-USER', done: true },
    { role: 'assistant', content: 'OLD-ORIGINAL-ANSWER', done: true },
    { role: 'user', content: 'recent question', done: true },
    { role: 'assistant', content: 'recent answer', done: true, stats: { total_tokens: 120 } },
  ];
  S.instance = {
    state: 'running', name: 'M', alias: 'm', file: 'm.gguf', pid: 1, started_ms: 1, ctx: 2048,
  };
  S.settings = { chat: {} };
  S.chat = {
    messages: oldMessages.map((m) => ({ ...m })),
    busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null,
  };
  const active = installView();
  chat.onInput({ target: { id: 'chat-in', value: 'ORIGINAL-LOCAL-DRAFT' } });
  actions['chat-local']();
  chat.render();
  assert.equal(chat.draftText(), 'ORIGINAL-LOCAL-DRAFT');
  assert.match(active.html, /data-action="chat-compact"/);

  let summaryRequest = null;
  let resolveSummaryId = null;
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
    if (cmd === 'chat_send') {
      summaryRequest = req;
      return new Promise((resolve) => { resolveSummaryId = resolve; });
    }
    if (cmd === 'chat_cancel') return undefined;
    if (cmd === 'chat_capabilities') return { model: 'M', vision: false };
    throw new Error(`unexpected bridge call ${cmd}`);
  };
  try {
    // Enter the external preview and type a non-empty external draft.
    await actions['chat-byok']();
    assert.equal(active.box.value, '');
    active.box.value = 'EXTERNAL-UNSENT-DRAFT-MARKER';
    active.box.dispatchEvent(new Event('input'));
    assert.equal(chat.draftText(), 'ORIGINAL-LOCAL-DRAFT');
    assert.equal(calls.some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);

    // Router leaves Chat: destroy() parks the unsent external draft, then Chat reopens in local view.
    chat.destroy();
    chat.render();
    assert.match(active.html, /data-action="chat-compact"/);
    assert.equal(active.box, null);
    // Before any summary is selected, routing back to preview restores the parked external draft.
    await actions['chat-byok']();
    assert.equal(active.box.value, 'EXTERNAL-UNSENT-DRAFT-MARKER');
    chat.destroy();
    chat.render();
    assert.match(active.html, /data-action="chat-compact"/);

    // Start local summary extraction, then edit the original local draft while it is still pending.
    const pendingSummary = actions['chat-compact']();
    await flush();
    assert.ok(summaryRequest, 'summary request reached the synthetic bridge');
    assert.equal(summaryRequest.summary_tokens, 256);
    assert.equal(JSON.stringify(summaryRequest).includes('ORIGINAL-LOCAL-DRAFT'), false);
    assert.equal(S.chat.busy, true);
    assert.ok(S.chat.summary, 'local summary is pending');
    chat.onInput({ target: { id: 'chat-in', value: 'EDITED-LOCAL-DRAFT-DURING-SUMMARY' } });
    assert.equal(chat.draftText(), 'EDITED-LOCAL-DRAFT-DURING-SUMMARY');
    assert.equal(JSON.stringify(summaryRequest).includes('EDITED-LOCAL-DRAFT-DURING-SUMMARY'), false);

    // Finish local summary extraction; only local history becomes the Summary system message.
    resolveSummaryId('summary-parked-1');
    await flush();
    emit({ id: 'summary-parked-1', delta: 'SELECTED-LOCAL-SUMMARY', done: false });
    emit({ id: 'summary-parked-1', delta: '', done: true });
    await pendingSummary;
    await flush();
    assert.equal(S.chat.busy, false);
    assert.deepEqual(S.chat.messages.map((m) => [m.role, m.content]), [
      ['system', 'SELECTED-LOCAL-SUMMARY'],
      ['user', 'recent question'],
      ['assistant', 'recent answer'],
    ]);
    assert.match(active.html, /data-action="chat-summary-byok" data-i="0"/);
    assert.equal(active.html.includes(en['chat.summary_to_byok']), true);
    assert.equal(chat.draftText(), 'EDITED-LOCAL-DRAFT-DURING-SUMMARY');
    assert.equal(JSON.stringify(S.chat.messages).includes('EXTERNAL-UNSENT-DRAFT-MARKER'), false);

    // Explicit summary-preview click first asks before replacing the parked non-empty external draft.
    const beforePick = calls.length;
    await actions['chat-summary-byok']({ dataset: { i: '0' } });
    await flush();
    assert.equal(active.box, null);
    assert.match(active.html, /id="chat-summary-replace"/);
    assert.equal(active.html.includes(en['chat.summary_replace_prompt']), true);
    assert.equal(active.html.includes(en['chat.summary_replace_cancel']), true);
    assert.equal(active.html.includes(en['chat.summary_replace_confirm']), true);
    assert.equal(active.html.includes('EXTERNAL-UNSENT-DRAFT-MARKER'), false, 'prompt must not display parked draft text');
    assert.equal(calls.length, beforePick, 'prompt must not call target/prepare/review');
    assert.equal(chat.draftText(), 'EDITED-LOCAL-DRAFT-DURING-SUMMARY');

    // Cancel keeps the parked external draft and returns to local without previewing the summary.
    actions['chat-summary-replace-cancel']();
    assert.equal(active.html.includes('id="chat-summary-replace"'), false);
    assert.equal(calls.length, beforePick);
    assert.equal(active.box, null);
    await actions['chat-byok']();
    assert.equal(active.box.value, 'EXTERNAL-UNSENT-DRAFT-MARKER', 'cancel kept parked external draft');
    chat.destroy();
    chat.render();

    // Explicit confirm replaces the parked external draft with the selected summary.
    await actions['chat-summary-byok']({ dataset: { i: '0' } });
    assert.match(active.html, /id="chat-summary-replace"/);
    const beforeConfirm = calls.length;
    await actions['chat-summary-replace-confirm']();
    await flush();
    assert.equal(active.box.value, 'SELECTED-LOCAL-SUMMARY');
    assert.equal(active.box.value.includes('EXTERNAL-UNSENT-DRAFT-MARKER'), false);
    assert.equal(active.html.includes(en['chat.target_verified']), true);
    assert.deepEqual(calls.slice(beforeConfirm).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
    assert.equal(calls.slice(beforeConfirm).some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
    assert.equal(chat.draftText(), 'EDITED-LOCAL-DRAFT-DURING-SUMMARY');

    // The old external draft is not retained: route parking/re-entry now carries only the selected summary.
    chat.destroy();
    chat.render();
    await actions['chat-byok']();
    assert.equal(active.box.value, 'SELECTED-LOCAL-SUMMARY');
    assert.equal(active.box.value.includes('EXTERNAL-UNSENT-DRAFT-MARKER'), false);
    assert.equal(chat.draftText(), 'EDITED-LOCAL-DRAFT-DURING-SUMMARY');

    // Even after explicitly returning to local chat and opening preview again, old text does not come back.
    actions['chat-local']();
    chat.render();
    await actions['chat-byok']();
    assert.equal(active.box.value, '');
    assert.equal(chat.draftText(), 'EDITED-LOCAL-DRAFT-DURING-SUMMARY');
    assert.equal(JSON.stringify(calls).includes('EXTERNAL-UNSENT-DRAFT-MARKER'), false);
    assert.equal(JSON.stringify(S.chat.messages).includes('EDITED-LOCAL-DRAFT-DURING-SUMMARY'), false);
    assert.equal(calls.some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
  } finally {
    chat.destroy();
    chat.clearChat();
  }
});
