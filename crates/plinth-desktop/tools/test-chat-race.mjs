// The chat send race (issue #83): the request id comes back over the same bridge the events arrive on, so an
// early error or first chunk can reach the listener before `await api.chat` resolves.
//
// Before the fix, store.js dropped every event whose id differed from S.chat.id — which was still null — so an
// early terminal error was lost while `busy` stayed true forever (send() had no try/catch/finally), and
// chat-clear never cancelled the pending reply. Now: send() buffers early events and replays them once the id
// is known, releases busy on a failed command, and clear cancels first.
//
// The real store.js, api.js and screens/chat.js run in Node (the temp-copy loading test-dialog-close.mjs uses,
// because the UI modules import each other relatively). window.__TAURI__.core.invoke is the stub; events are
// delivered by calling the listener registered through the stubbed event.listen.
// Run: node --test tools/test-chat-race.mjs
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, writeFileSync, cpSync, existsSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const js = path.join(ui, 'js');

// --- browser surface touched at import / call time ---------------------------------------------
const timers = [];
globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: true }); // reduced motion: dropIn/dropOut take the short path
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setTimeout = (fn, ms) => { const id = timers.length + 1; timers.push({ id, fn, ms }); return id; };
globalThis.clearTimeout = () => {};
globalThis.MutationObserver = class { observe() {} disconnect() {} };
// (Node's own navigator global answers i18n's language probe; no stub needed.)
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.HTMLDialogElement = class {};
const fakeEl = () => ({
  classList: { add() {}, remove() {}, contains: () => false },
  style: { setProperty() {} },
  dataset: {}, children: [], offsetWidth: 0,
  append() {}, remove() {},
  animate: () => ({ finished: Promise.resolve() }),
  addEventListener() {},
  setAttribute() {}, getAttribute: () => null,
  querySelector: () => null, querySelectorAll: () => [],
  closest: () => null, contains: () => false,
});
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } },
  hidden: false,
  addEventListener() {},
  querySelector: () => null,
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
};

// --- the Tauri bridge stub: invoke records calls, listen captures the chat handler --------------
const calls = [];
const listeners = {};
let chatBehavior = null; // (messages) => id | throws; set per test
globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      // P2: record a synchronous deep copy at the bridge entry, so a later in-place mutation of a page
      // object can never rewrite what the bridge actually received.
      calls.push([cmd, args?.req === undefined ? undefined : JSON.parse(JSON.stringify(args.req))]);
      if (cmd === 'chat_send') return chatBehavior(args.req.messages);
      if (cmd === 'chat_cancel') return undefined;
      if (cmd === 'settings_get') return {};
      return {};
    },
  },
  event: {
    // api.js's listen() forwards e.payload; the real bridge delivers { payload } too.
    listen: async (name, fn) => { listeners[name] = (payload) => fn({ payload }); },
  },
};
const emit = (p) => listeners['chat://delta'](p);

// --- load the real modules from a temp copy (relative imports intact) ---------------------------
const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-chat-'));
for (const f of ['motion.js', 'util.js', 'routes.js', 'i18n.js', 'api.js', 'store.js', 'downloadreg.js', 'libroot.js', 'chat-context.js', 'attachments.js', 'compose.js', 'service-discovery.mjs']) {
  writeFileSync(path.join(dir, f), readFileSync(path.join(js, f), 'utf8'));
}
cpSync(path.join(js, 'screens'), path.join(dir, 'screens'), { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const store = await import(new URL(`file:///${path.join(dir, 'store.js').replace(/\\/g, '/')}`));
const chat = await import(new URL(`file:///${path.join(dir, 'screens/chat.js').replace(/\\/g, '/')}`));
const { S } = store;
const { send, clearChat, actions } = chat;
assert.equal(existsSync(path.join(dir, 'screens/chat.js')), true);

// wire() registers chat://delta (and, incidentally, the other listeners — all stubbed).
await store.wire();

function reset() {
  S.chat = { messages: [], busy: false, id: null, stats: null, early: [] };
  S.instance = { state: 'running' };
  calls.length = 0;
  opaqueVersionSeq = 0;
  lastOpaqueVersion = null;
  usedOpaqueVersions.clear();
}
let opaqueVersionSeq = 0;
let lastOpaqueVersion = null;
const usedOpaqueVersions = new Set();
function nextOpaqueVersion(args) {
  assert.deepEqual(args, {}, 'byok_get_turn_version must carry no request fields');
  opaqueVersionSeq += 1;
  lastOpaqueVersion = `opaque-version-${opaqueVersionSeq}`;
  return lastOpaqueVersion;
}
function checkConditionalPrepare(args) {
  const req = args?.req;
  assert.deepEqual(Object.keys(req || {}).sort(), ['expectedVersion', 'keyRef', 'text'],
    'conditional prepare request has exact keyRef/text/expectedVersion fields');
  assert.equal(typeof req.expectedVersion, 'string');
  assert.equal(req.expectedVersion, lastOpaqueVersion, 'prepare must use the immediately preceding per-transaction version');
  assert.equal(usedOpaqueVersions.has(req.expectedVersion), false, 'each transaction uses an independent single-use version');
  usedOpaqueVersions.add(req.expectedVersion);
  return req;
}
function checkReviewEnvelope(args) {
  assert.deepEqual(Object.keys(args?.req || {}), ['id'], 'review request remains exactly ticket id');
}

test('an early terminal error released busy and is not lost when it beats the id', async () => {
  reset();
  let resolveChat;
  chatBehavior = () => new Promise((r) => { resolveChat = r; });
  const pending = send('hello');
  // the backend answered (with an error) before invoke resolved: the event already arrived
  emit({ id: 'chat-1', delta: '', done: true, error: { code: 'chat_no_model', what: 'No model' } });
  assert.equal(S.chat.busy, true, 'still waiting for the id');
  assert.equal(S.chat.early.length, 1, 'the early event is buffered, not dropped');
  resolveChat('chat-1');
  assert.equal(await pending, true);
  assert.equal(S.chat.busy, false, 'the replayed error released busy');
  assert.deepEqual(S.chat.error, { code: 'chat_no_model', what: 'No model' });
  assert.deepEqual(S.chat.early, []);
});

test('early chunks replay in order once the id is known', async () => {
  reset();
  let resolveChat;
  chatBehavior = () => new Promise((r) => { resolveChat = r; });
  const pending = send('stream please');
  emit({ id: 'chat-2', delta: 'Hel', done: false, tok_s: 10, tokens: 3 });
  emit({ id: 'chat-2', delta: 'lo', done: false });
  resolveChat('chat-2');
  assert.equal(await pending, true);
  const last = S.chat.messages.at(-1);
  assert.equal(last.content, 'Hello');
  assert.equal(S.chat.busy, true, 'no done event yet: still streaming');
  emit({ id: 'chat-2', delta: '', done: true, tok_s: 12, tokens: 5 });
  assert.equal(S.chat.busy, false);
  assert.equal(last.done, true);
  // the finished turn took its speed figures with it
  assert.equal(S.chat.stats.tok_s, 12);
});

test('buffered events for another id are dropped, not applied', async () => {
  reset();
  let resolveChat;
  chatBehavior = () => new Promise((r) => { resolveChat = r; });
  const pending = send('mine');
  emit({ id: 'chat-other', delta: 'STALE', done: true, error: { code: 'x' } });
  emit({ id: 'chat-3', delta: 'mine', done: false });
  resolveChat('chat-3');
  assert.equal(await pending, true);
  assert.equal(S.chat.messages.at(-1).content, 'mine');
  assert.equal(S.chat.error, null);
  assert.deepEqual(S.chat.early, []);
});

test('a failed chat command releases busy and surfaces the error instead of hanging', async () => {
  reset();
  // the real bridge rejects with the backend's coded JSON string, which api.call wraps in an ApiError with .code
  chatBehavior = () => { throw JSON.stringify({ code: 'chat_gateway_down', params: {} }); };
  // send() reports the failure itself; it must not throw (the old code had no catch at all)
  const r = await send('hello?');
  assert.equal(r, false);
  assert.equal(S.chat.busy, false, 'busy released: the page is not stuck');
  assert.equal(S.chat.error.code, 'chat_gateway_down');
  assert.deepEqual(S.chat.early, []);
  // and a following send is allowed (not blocked by a stale busy)
  chatBehavior = () => 'chat-9';
  assert.equal(await send('again'), true);
  assert.equal(S.chat.busy, true);
});

test('a failed local turn renders Retry with a handled action', async () => {
  reset();
  chatBehavior = () => 'chat-fail-1';
  const view = { ...fakeEl(), innerHTML: '', hidden: false };
  const orig = document.querySelector;
  document.querySelector = sel => sel === '[data-view=chat]' ? view : null;
  try {
    actions['chat-local']();
    assert.equal(await send('please fail'), true);
    emit({ id: 'chat-fail-1', delta: 'partial ', done: false });
    emit({ id: 'chat-fail-1', delta: '', done: true, error: { code: 'chat_gateway_down', params: {}, next: [{ key: 'act.retry', action: 'retry' }] } });
    assert.equal(S.chat.busy, false);
    chat.render();
    assert.match(view.innerHTML, /data-action="chat-retry"/);
    assert.doesNotMatch(view.innerHTML, /data-action="retry"/);
  } finally { document.querySelector = orig; }
});

test('chat-retry resends the failed turn with its own files and keeps the new draft', async () => {
  reset();
  S.instance = { state: 'running', name: 'm', alias: 'm', file: 'f.gguf', pid: 1, started_ms: 1, ctx: 4096 };
  const oldFile = { kind: 'text', name: 'old.txt', size: 3, mime: 'text/plain', text: 'old' };
  S.chat.attachments = [oldFile];
  const requests = [];
  chatBehavior = (messages) => { requests.push(messages); return `chat-r-${requests.length}`; };
  const view = { ...fakeEl(), innerHTML: '', hidden: false };
  const orig = document.querySelector;
  document.querySelector = sel => sel === '[data-view=chat]' ? view : null;
  try {
    actions['chat-local']();
    assert.equal(await send('please fail'), true);
    emit({ id: 'chat-r-1', delta: 'partial ', done: false });
    emit({ id: 'chat-r-1', delta: '', done: true, error: { code: 'chat_gateway_down', params: {}, next: [{ key: 'act.retry', action: 'retry' }] } });
    assert.equal(S.chat.messages.at(-1).failed, true);
    chat.onInput({ target: { id: 'chat-in', value: 'new draft' } });
    const newFile = { kind: 'text', name: 'new.txt', size: 3, mime: 'text/plain', text: 'new' };
    S.chat.attachments = [newFile];
    await actions['chat-retry']();
    assert.equal(requests.length, 2);
    assert.deepEqual(requests[1], [{ role: 'user', content: 'please fail', attachments: [oldFile] }]);
    assert.deepEqual(S.chat.messages.map(m => [m.role, m.content]), [['user', 'please fail'], ['assistant', '']]);
    assert.deepEqual(S.chat.attachments, [newFile]);
    assert.equal(chat.draftText(), 'new draft');
    emit({ id: 'chat-r-2', delta: 'retried ok', done: true });
    assert.equal(S.chat.messages.at(-1).content, 'retried ok');
  } finally { document.querySelector = orig; }
});

test('chat-retry only accepts the current failed turn', async () => {
  reset();
  S.instance = { state: 'running', name: 'm', alias: 'm', file: 'f.gguf', pid: 1, started_ms: 1, ctx: 4096 };
  let sends = 0;
  chatBehavior = () => { sends++; return 'chat-only'; };
  const view = { ...fakeEl(), innerHTML: '', hidden: false };
  const orig = document.querySelector;
  const key = JSON.stringify(['m', 'f.gguf', 1, 1]);
  document.querySelector = sel => sel === '[data-view=chat]' ? view : null;
  try {
    actions['chat-local']();
    S.chat = { messages: [{ role: 'user', content: 'x' }, { role: 'assistant', content: '', done: true, failed: true }], busy: false, id: 'old', stats: null, early: [], attachments: [], error: null, modelKey: key };
    await actions['chat-retry']();
    S.chat = { messages: [{ role: 'user', content: 'x' }, { role: 'assistant', content: '', done: true, failed: true }, { role: 'user', content: 'new' }], busy: false, id: 'old', stats: null, early: [], attachments: [], error: { code: 'chat_gateway_down', params: {}, next: [] }, modelKey: key };
    await actions['chat-retry']();
    S.chat = { messages: [{ role: 'user', content: 'pic', refused: true }, { role: 'assistant', content: '', done: true, failed: true }], busy: false, id: 'old', stats: null, early: [], attachments: [], error: { code: 'chat_vision_required', params: {}, next: [{ key: 'act.retry', action: 'retry' }] }, modelKey: key };
    await actions['chat-retry']();
    S.chat = { messages: [{ role: 'user', content: 'x' }, { role: 'assistant', content: 'partial', done: true, cancelled: true }], busy: false, id: 'old', stats: null, early: [], attachments: [], error: { code: 'chat_gateway_down', params: {}, next: [] }, modelKey: key };
    await actions['chat-retry']();
    assert.equal(sends, 0);
  } finally { document.querySelector = orig; }
});

test('chat-retry refuses a changed model or a cleared conversation', async () => {
  reset();
  S.instance = { state: 'running', name: 'Alpha', alias: 'alpha', file: 'a.gguf', pid: 1, started_ms: 1, ctx: 4096 };
  const requests = [];
  chatBehavior = (messages) => { requests.push(messages); return `chat-chg-${requests.length}`; };
  const view = { ...fakeEl(), innerHTML: '', hidden: false };
  const orig = document.querySelector;
  document.querySelector = sel => sel === '[data-view=chat]' ? view : null;
  try {
    actions['chat-local']();
    assert.equal(await send('fail alpha'), true);
    emit({ id: 'chat-chg-1', delta: 'partial ', done: false });
    emit({ id: 'chat-chg-1', delta: '', done: true, error: { code: 'chat_gateway_down', params: {}, next: [{ key: 'act.retry', action: 'retry' }] } });
    const failed = S.chat.messages.slice();
    S.instance = { ...S.instance, name: 'Beta', alias: 'beta', file: 'b.gguf', pid: 2, started_ms: 2 };
    await actions['chat-retry']();
    assert.equal(requests.length, 1);
    assert.deepEqual(S.chat.messages, failed);
    S.instance = { ...S.instance, name: 'Alpha', alias: 'alpha', file: 'a.gguf', pid: 3, started_ms: 3 };
    await actions['chat-retry']();
    assert.equal(requests.length, 1);
    assert.deepEqual(S.chat.messages, failed);
    S.instance = { ...S.instance, name: 'Alpha', alias: 'alpha', file: 'a.gguf', pid: 1, started_ms: 1 };
    clearChat();
    await actions['chat-retry']();
    assert.equal(requests.length, 1);
    assert.deepEqual(S.chat.messages, []);
  } finally { document.querySelector = orig; }
});

test('chat-retry ignores repeated clicks and late replies from the failed turn', async () => {
  reset();
  S.instance = { state: 'running', name: 'Alpha', alias: 'alpha', file: 'a.gguf', pid: 1, started_ms: 1, ctx: 4096 };
  const requests = [];
  let release;
  chatBehavior = (messages) => {
    requests.push(messages);
    if (requests.length === 1) return 'chat-late-1';
    return new Promise(resolve => { release = resolve; });
  };
  const view = { ...fakeEl(), innerHTML: '', hidden: false };
  const orig = document.querySelector;
  document.querySelector = sel => sel === '[data-view=chat]' ? view : null;
  try {
    actions['chat-local']();
    assert.equal(await send('fail once'), true);
    emit({ id: 'chat-late-1', delta: 'partial old', done: false });
    emit({ id: 'chat-late-1', delta: '', done: true, error: { code: 'chat_gateway_down', params: {}, next: [{ key: 'act.retry', action: 'retry' }] } });
    const first = actions['chat-retry']();
    const second = actions['chat-retry']();
    assert.equal(requests.length, 2);
    emit({ id: 'chat-late-1', delta: 'OLD-LATE ', done: true });
    release('chat-late-2');
    await Promise.all([first, second]);
    emit({ id: 'chat-late-2', delta: 'new ', done: false });
    emit({ id: 'chat-late-1', delta: 'STALE ', done: false });
    emit({ id: 'chat-late-2', delta: 'reply', done: true });
    assert.equal(requests.length, 2);
    assert.equal(S.chat.messages.at(-1).content, 'new reply');
    assert.equal(S.chat.messages.some(m => String(m.content).includes('OLD-LATE') || String(m.content).includes('STALE')), false);
  } finally { document.querySelector = orig; }
});

test('chat-retry stays local and does not bypass a BYOK preview', async () => {
  reset();
  S.instance = { state: 'running', name: 'Alpha', alias: 'alpha', file: 'a.gguf', pid: 1, started_ms: 1, ctx: 4096 };
  const requests = [];
  chatBehavior = (messages) => { requests.push(messages); return `chat-byok-preview-${requests.length}`; };
  const view = { ...fakeEl(), innerHTML: '', hidden: false };
  const orig = document.querySelector;
  const invoke = window.__TAURI__.core.invoke;
  const profile = { model: 'M', baseUrl: 'https://example.invalid/v1', keyRef: 'ref' };
  const seen = [];
  document.querySelector = sel => sel === '[data-view=chat]' ? view : null;
  window.__TAURI__.core.invoke = async (cmd, args) => {
    seen.push([cmd, args]);
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
    if (cmd === 'chat_send') return chatBehavior(args.req.messages);
    return invoke(cmd, args);
  };
  try {
    actions['chat-local']();
    assert.equal(await send('local fail'), true);
    emit({ id: 'chat-byok-preview-1', delta: '', done: true, error: { code: 'chat_gateway_down', params: {}, next: [{ key: 'act.retry', action: 'retry' }] } });
    await actions['chat-byok']();
    assert.match(view.innerHTML, /example\.invalid/);
    assert.equal(requests.length, 1);
    assert.equal(await actions['chat-retry'](), undefined);
    assert.equal(requests.length, 1);
    assert.equal(seen.some(([cmd]) => ['byok_prepare_turn', 'byok_review_turn', 'byok_cancel_turn'].includes(cmd)), false);
    actions['chat-local']();
    const retry = actions['chat-retry']();
    assert.equal(requests.length, 2);
    emit({ id: 'chat-byok-preview-2', delta: 'recovered', done: true });
    await retry;
    assert.equal(S.chat.messages.at(-1).content, 'recovered');
  } finally {
    actions['chat-local']();
    window.__TAURI__.core.invoke = invoke;
    document.querySelector = orig;
    clearChat();
  }
});

test('clear cancels the pending reply before replacing the conversation', async () => {
  reset();
  S.chat.messages = [{ role: 'user', content: 'hi', done: true }, { role: 'assistant', content: '', done: false }];
  S.chat.busy = true;
  S.chat.id = 'chat-5';
  clearChat();
  assert.deepEqual(calls, [['chat_cancel', { id: 'chat-5' }]], 'cancel goes out first, with the pending id');
  assert.deepEqual(S.chat.messages, []);
  assert.equal(S.chat.busy, false);
  assert.equal(S.chat.id, null);
  // a late event for the cleared conversation is dropped, not resurrected
  emit({ id: 'chat-5', delta: 'ghost', done: true });
  assert.deepEqual(S.chat.messages, []);
  assert.equal(S.chat.busy, false);
});

test('chat-clear action routes through clearChat (cancel then render)', async () => {
  reset();
  S.chat.busy = true;
  S.chat.id = 'chat-6';
  S.chat.messages = [{ role: 'assistant', content: 'x', done: false }];
  let rendered = false;
  // render() needs the chat view element; stub the minimum by temporarily replacing document.querySelector
  const orig = document.querySelector;
  document.querySelector = () => ({ innerHTML: '', querySelectorAll: () => [] });
  try {
    await actions['chat-clear']();
    rendered = true;
  } finally {
    document.querySelector = orig;
  }
  assert.equal(rendered, true);
  // the redraw also asks whether the running model can see (issue #239), which is not this test's subject
  assert.deepEqual(calls.filter(([c]) => c !== 'chat_capabilities'), [['chat_cancel', { id: 'chat-6' }]]);
  assert.deepEqual(S.chat.messages, []);
});

test('events for a finished conversation are ignored', async () => {
  reset();
  S.chat.busy = false;
  S.chat.id = 'chat-7';
  S.chat.messages = [{ role: 'assistant', content: 'done already', done: true }];
  emit({ id: 'chat-7', delta: ' more', done: false });
  // same id, no pending turn: the listener still applies by id (the old behaviour for the live turn);
  // the guard that matters is that a *different* id never applies
  emit({ id: 'chat-8', delta: ' intruder', done: true });
  assert.equal(S.chat.messages[0].content, 'done already more');
  assert.equal(S.chat.busy, false);
});

test('each reply owns usage including early thinking, independent of later turns', async () => {
  reset();
  chatBehavior = async () => {
    emit({ id: 'a', thinking: 'thought', elapsed_ms: 132 });
    return 'a';
  };
  await send('one');
  const first = S.chat.messages.at(-1);
  assert.equal(first.stats.ttft_ms, 132);
  emit({ id: 'a', done: true, delta: 'first', ttft_ms: 132.321, total_tokens: 81, completion_tokens: 29, prefill_tps: 42, decode_tps: 10 });
  const html = chat.replyHtml(first);
  assert.match(html, /132.321 ms/);
  assert.match(html, /81 token/);
  assert.match(html, /42.00 token\/s/);
  assert.match(html, /10.00 token\/s/);
  assert.match(html, /29 token/);
  chatBehavior = async () => 'b';
  await send('two');
  emit({ id: 'a', done: true, total_tokens: 999 });
  emit({ id: 'b', done: true, delta: 'second', tokens: 7, tok_s: 12 });
  assert.equal(chat.replyHtml(first), html);
  const second = chat.replyHtml(S.chat.messages.at(-1));
  assert.match(second, /≈ 7 token/);
  assert.doesNotMatch(second, /81 token|999 token/);
  assert.doesNotMatch(chat.replyHtml({ role: 'assistant', content: 'old', done: true }), /0 token/);
});

test('summary events are isolated, cancellation and a late result cannot change a new chat', async () => {
  reset();
  S.instance.ctx = 1536;
  const original = S.chat.messages = ['old', 'answer', 'recent', 'reply'].map((content, i) => ({
    role: i % 2 ? 'assistant' : 'user', done: true, content,
  }));
  original.at(-1).stats = { total_tokens: 1528 };
  const pendingFiles = S.chat.attachments = [{ name: 'draft.txt', text: 'x'.repeat(2000) }];
  const before = calls.length;
  await chat.summarize();
  assert.equal(S.chat.attachments, pendingFiles);
  assert.equal(S.chat.messages, original);
  assert.equal(calls.length, before);
  S.chat.attachments = [];
  chatBehavior = () => {
    emit({id: 'summary-1', delta: 'partial'});
    emit({id: 'summary-1', error: {code:'chat_failed'}, done:true});
    return 'summary-1';
  };
  await chat.summarize();
  assert.equal(S.chat.messages, original);
  assert.equal(S.chat.summaryError, 'chat.compact_fail');
  assert.equal(S.chat.messages.at(-1).stats.total_tokens, 1528);
  chatBehavior = () => 'cancelled-summary';
  const stopped = chat.summarize();
  chat.stopChat();
  await stopped;
  assert.equal(S.chat.messages, original);
  assert.equal(original.at(-1).stats.total_tokens, 1528);
  assert.equal(original.at(-1).beforeCompaction, undefined);
  let resolve;
  chatBehavior = () => new Promise(r => { resolve = r; });
  const pending = chat.summarize();
  clearChat();
  resolve('summary-2');
  emit({id: 'summary-2', delta:'stale', done:true});
  await pending;
  assert.deepEqual(S.chat.messages, []);
  assert.equal(original.at(-1).content, 'reply');
  assert.ok(calls.some(([name, req]) => name === 'chat_cancel' && req.id === 'summary-2'));
});

test('offline BYOK selection sends only the reference and never dispatches the local draft', async () => {
  reset();
  const view = fakeEl();
  const orig = document.querySelector;
  const invoke = window.__TAURI__.core.invoke;
  const profile = { model: 'offline<model>', baseUrl: 'https://example.invalid/proxy/v1', keyRef: 'opaque-only' };
  const seen = [];
  document.querySelector = sel => sel === '[data-view=chat]' ? view : null;
  window.__TAURI__.core.invoke = async (cmd, args) => {
    seen.push([cmd, args]);
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
    if (cmd === 'byok_delete') return;
    return invoke(cmd, args);
  };
  try {
    S.chat.messages = [{ role: 'user', content: 'local history' }];
    S.chat.attachments = [{ kind: 'text', name: 'private.txt', text: 'private' }];
    chat.onInput({ target: { id: 'chat-in', value: 'local draft' } });
    assert.equal(seen.length, 0);
    await actions['chat-byok']();
    assert.match(view.innerHTML, /offline&lt;model&gt;/);
    assert.match(view.innerHTML, /example\.invalid\/proxy\/v1/);
    assert.doesNotMatch(view.innerHTML, /opaque-only|chat-send|local history|local draft|private\.txt/);
    assert.equal(await send('never send'), false);
    await chat.summarize();
    await actions['chat-suggest']({ dataset: { text: 'no' } });
    assert.deepEqual(seen, [['byok_get', {}], ['byok_check_target', { req: { keyRef: 'opaque-only' } }]]);
    const { api } = await import(pathToFileURL(path.join(dir, 'api.js')));
    await api.deleteByok(profile.keyRef);
    assert.doesNotMatch(view.innerHTML, /example\.invalid/);
    assert.equal(await send('no fallback'), false);
    assert.equal(seen.length, 3);
    actions['chat-local']();
    assert.equal(chat.draftText(), 'local draft');
    assert.equal(S.chat.attachments[0].text, 'private');
    assert.equal(S.chat.messages[0].content, 'local history');
    chatBehavior = () => 'explicit-local';
    assert.equal(await send('local only'), true);
    assert.equal(seen.filter(([cmd]) => cmd === 'chat_send').length, 1);
    assert.equal(JSON.stringify(seen.at(-1)).includes('opaque-only'), false);
    await actions['chat-byok']();
    assert.equal(seen.filter(([cmd]) => cmd === 'byok_get').length, 1);
    clearChat();
  } finally {
    window.__TAURI__.core.invoke = invoke;
    document.querySelector = orig;
  }
});

test('navigation keeps an unsent BYOK draft only for the same profile in this window', async () => {
  reset();
  const view = fakeEl(), original = document.querySelector, invoke = window.__TAURI__.core.invoke;
  const profile = { keyRef: 'ref-nav', baseUrl: 'https://example.invalid/custom/v1', model: 'M' };
  const seen = [];
  let saved = profile;
  let check = () => profile;
  let box, button, html, prepare, review, handed = false;
  let release, releaseCheck;
  const settle = () => new Promise(resolve => setImmediate(resolve));
  Object.defineProperty(view, 'innerHTML', {
    get: () => html,
    set(value) {
      html = value;
      box = value.includes('id="byok-text"') ? new EventTarget() : null;
      button = value.includes('id="byok-review"') ? new EventTarget() : null;
      if (button) button.click = () => button.dispatchEvent(new Event('click'));
    },
  });
  document.querySelector = sel => ({ '[data-view=chat]': view, '#byok-text': box, '#byok-review': button })[sel] || null;
  window.__TAURI__.core.invoke = async (cmd, args) => {
    seen.push([cmd, args.req]);
    if (cmd === 'byok_get') return saved;
    if (cmd === 'byok_check_target') return check();
    if (cmd === 'byok_get_turn_version') return nextOpaqueVersion(args);
    if (cmd === 'byok_prepare_turn') { checkConditionalPrepare(args); return prepare(); }
    if (cmd === 'byok_review_turn') { checkReviewEnvelope(args); return review(); }
    if (cmd === 'byok_cancel_turn') return handed;
    throw new Error('unexpected bridge call');
  };
  const type = value => { box.value = value; box.dispatchEvent(new Event('input')); };
  try {
    S.chat.messages = [{ role: 'user', content: 'local history' }];
    chat.onInput({ target: { id: 'chat-in', value: 'local draft' } });
    await actions['chat-byok']();
    const unsent = '  parked\nunsent  ';
    type(unsent);
    chat.destroy();
    assert.equal(chat.draftText(), 'local draft');
    await actions['chat-byok']();
    assert.equal(box.value, unsent, 'leaving Chat keeps the unsent draft for the same verified profile');
    assert.equal(JSON.stringify(seen).includes('parked'), false);
    assert.equal(seen.some(([cmd]) => cmd === 'chat_send' || cmd === 'byok_prepare_turn'), false);

    // An explicit return to local chat still clears the external preview text.
    actions['chat-local']();
    await actions['chat-byok']();
    assert.equal(box.value, '');

    // A profile save/delete notification drops the parked draft even while Chat is away.
    type(unsent);
    chat.destroy();
    const { byokChanges } = await import(pathToFileURL(path.join(dir, 'api.js')));
    byokChanges.dispatchEvent(new Event('change'));
    await actions['chat-byok']();
    assert.equal(box.value, '');

    // Revocation drops it, and a different saved profile without an event drops it for good.
    type(unsent);
    chat.destroy();
    saved = null;
    await actions['chat-byok']();
    assert.equal(box, null);
    saved = profile;
    await actions['chat-byok']();
    assert.equal(box.value, '');
    type(unsent);
    chat.destroy();
    saved = { ...profile, keyRef: 'ref-nav-other' };
    check = () => saved;
    await actions['chat-byok']();
    assert.equal(box.value, '');
    actions['chat-local']();
    saved = profile;
    check = () => profile;
    await actions['chat-byok']();
    assert.equal(box.value, '');

    // A changed target on recheck while away does not come back after the original returns.
    type(unsent);
    check = () => ({ ...profile, model: 'other' });
    await actions['chat-byok']();
    assert.equal(box, null);
    check = () => profile;
    await actions['chat-byok']();
    assert.equal(box.value, '');
    chat.destroy();
    check = () => ({ ...profile, model: 'other' });
    await actions['chat-byok']();
    assert.equal(box, null);
    check = () => profile;
    await actions['chat-byok']();
    assert.equal(box.value, '');

    // Clearing the conversation discards the parked draft as before.
    type(unsent);
    clearChat();
    await actions['chat-byok']();
    assert.equal(box.value, '');

    // Replies and in-flight review text are never retained as unsent drafts.
    prepare = () => 'reply-ticket';
    review = () => '<answer>';
    type('sent text');
    button.click();
    await settle();
    assert.match(html, /&lt;answer&gt;/);
    chat.destroy();
    await actions['chat-byok']();
    assert.equal(box.value, '');
    prepare = () => 'pending-ticket';
    review = () => new Promise(resolve => { release = resolve; });
    type('in flight');
    button.click();
    await settle();
    chat.destroy();
    await actions['chat-byok']();
    assert.equal(box.value, '');
    assert.ok(seen.some(([cmd, req]) => cmd === 'byok_cancel_turn' && req.id === 'pending-ticket'));
    release('late answer');
    await settle();
    assert.doesNotMatch(html, /late answer/);

    // A late preview callback cannot restore an older parked draft over a fresh one.
    prepare = () => 'ticket';
    review = () => '<reply>';
    chat.destroy();
    await actions['chat-byok']();
    type('old parked');
    chat.destroy();
    check = () => new Promise(resolve => { releaseCheck = resolve; });
    const pending = actions['chat-byok']();
    await settle();
    actions['chat-local']();
    check = () => profile;
    await actions['chat-byok']();
    type('fresh draft');
    releaseCheck(profile);
    await pending;
    assert.equal(box.value, 'fresh draft');
  } finally {
    actions['chat-local']();
    chat.destroy();
    window.__TAURI__.core.invoke = invoke;
    document.querySelector = original;
  }
});

function byokTurnFixture() {
  reset();
  const view = fakeEl(), original = document.querySelector, invoke = window.__TAURI__.core.invoke;
  const profile = { keyRef: 'ref-sent', baseUrl: 'https://example.invalid/custom/v1', model: 'M' };
  const seen = [];
  let saved = () => profile;
  let check = () => profile;
  let prepare = () => 'ticket';
  let review = () => '<reply>';
  let cancel = () => false;
  let box, button, html;
  const settle = () => new Promise(resolve => setImmediate(resolve));
  Object.defineProperty(view, 'innerHTML', {
    get: () => html,
    set(value) {
      html = value;
      box = value.includes('id="byok-text"') ? new EventTarget() : null;
      button = value.includes('id="byok-review"') ? new EventTarget() : null;
      if (button) button.click = () => button.dispatchEvent(new Event('click'));
    },
  });
  document.querySelector = sel => ({ '[data-view=chat]': view, '#byok-text': box, '#byok-review': button })[sel] || null;
  window.__TAURI__.core.invoke = async (cmd, args) => {
    seen.push([cmd, args?.req]);
    if (cmd === 'byok_get') return saved();
    if (cmd === 'byok_check_target') return check();
    if (cmd === 'byok_get_turn_version') return nextOpaqueVersion(args);
    if (cmd === 'byok_prepare_turn') { checkConditionalPrepare(args); return prepare(); }
    if (cmd === 'byok_review_turn') { checkReviewEnvelope(args); return review(); }
    if (cmd === 'byok_cancel_turn') return cancel();
    throw new Error(`unexpected bridge call ${cmd}`);
  };
  const type = value => { box.value = value; box.dispatchEvent(new Event('input')); };
  return {
    profile, seen, settle, type,
    get box() { return box; }, get button() { return button; }, get html() { return html; },
    setSaved(fn) { saved = fn; }, setCheck(fn) { check = fn; }, setPrepare(fn) { prepare = fn; }, setReview(fn) { review = fn; }, setCancel(fn) { cancel = fn; },
    restore() { window.__TAURI__.core.invoke = invoke; document.querySelector = original; },
  };
}

test('BYOK possibly-sent text keeps its warning across navigation and is never auto-retried', async () => {
  const f = byokTurnFixture();
  try {
    S.chat.messages = [{ role: 'user', content: 'local history' }];
    S.chat.attachments = [{ name: 'private.txt', kind: 'text', text: 'private' }];
    chat.onInput({ target: { id: 'chat-in', value: 'local draft' } });
    await actions['chat-byok']();
    const onlyPreview = (before, label) => {
      assert.deepEqual(f.seen.slice(before).map(([cmd]) => cmd), ['byok_get', 'byok_check_target'], label);
      assert.equal(f.seen.slice(before).some(([cmd]) => cmd === 'chat_send' || cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false, label);
    };

    // Stop after handoff: keep the warning and text, ignore a late answer, and preserve both across repeated navigation.
    let release;
    f.setPrepare(() => 'ticket-stop');
    f.setReview(() => new Promise(resolve => { release = resolve; }));
    f.setCancel(() => true);
    f.type('  stop after handoff  ');
    f.button.click();
    await f.settle();
    assert.ok(f.seen.some(([cmd, req]) => cmd === 'byok_review_turn' && req.id === 'ticket-stop'));
    f.button.click();
    await f.settle();
    assert.ok(f.html.includes('chat.turn_stopped'));
    assert.equal(f.box.value, '  stop after handoff  ');
    release('<late answer>');
    await f.settle();
    assert.equal(f.html.includes('late answer'), false);
    assert.ok(f.html.includes('chat.turn_stopped'));
    let before = f.seen.length;
    chat.destroy();
    await actions['chat-byok']();
    assert.equal(f.box.value, '  stop after handoff  ');
    assert.ok(f.html.includes('chat.turn_stopped'), 'stop warning survives navigation');
    assert.equal(f.html.includes('late answer'), false);
    onlyPreview(before, 'navigation after stop');
    before = f.seen.length;
    chat.destroy();
    await actions['chat-byok']();
    assert.equal(f.box.value, '  stop after handoff  ');
    assert.ok(f.html.includes('chat.turn_stopped'), 'stop warning survives repeated navigation');
    onlyPreview(before, 'repeated navigation after stop');

    // Stop sent but cancel result not returned yet: navigation must keep the conservative warning,
    // and the late cancel/review callbacks must not clear or overwrite a fresh draft.
    actions['chat-local']();
    await actions['chat-byok']();
    let releaseCancel, releasePendingReview;
    f.setPrepare(() => 'ticket-cancel-pending');
    f.setReview(() => new Promise(resolve => { releasePendingReview = resolve; }));
    f.setCancel(() => new Promise(resolve => { releaseCancel = resolve; }));
    f.type('stop pending cancel');
    f.button.click();
    await f.settle();
    f.button.click();
    await f.settle();
    assert.equal(typeof releaseCancel, 'function');
    chat.destroy();
    await actions['chat-byok']();
    assert.equal(f.box.value, 'stop pending cancel');
    assert.ok(f.html.includes('chat.turn_stopped'), 'pending cancel keeps conservative warning across navigation');
    f.type('fresh during pending cancel');
    assert.equal(f.box.value, 'fresh during pending cancel');
    releaseCancel(false);
    await f.settle();
    assert.equal(f.box.value, 'fresh during pending cancel', 'late cancel callback must not clear new draft');
    assert.ok(f.html.includes('chat.turn_stopped'), 'late cancel callback must not reclassify the draft');
    assert.equal(f.html.includes('chat.turn_cancelled'), false);
    releasePendingReview('<late pending cancel reply>');
    await f.settle();
    assert.equal(f.box.value, 'fresh during pending cancel');
    assert.equal(f.html.includes('late pending cancel reply'), false);
    assert.ok(f.html.includes('chat.turn_stopped'));
    assert.equal(f.html.includes('chat.turn_cancelled'), false);

    // A reply that fails after handoff is possibly sent and keeps its own warning.
    actions['chat-local']();
    await actions['chat-byok']();
    f.setPrepare(() => 'ticket-discard');
    f.setReview(() => { throw 'byok_after_handoff'; });
    f.type('after handoff failure');
    f.button.click();
    await f.settle();
    assert.ok(f.html.includes('chat.turn_discarded'));
    assert.equal(f.box.value, 'after handoff failure');
    before = f.seen.length;
    chat.destroy();
    await actions['chat-byok']();
    assert.equal(f.box.value, 'after handoff failure');
    assert.ok(f.html.includes('chat.turn_discarded'), 'post-handoff failure warning survives navigation');
    onlyPreview(before, 'navigation after post-handoff failure');

    // An unknown cancel result is conservatively possibly sent.
    actions['chat-local']();
    await actions['chat-byok']();
    let releaseUnknown;
    f.setPrepare(() => 'ticket-unknown');
    f.setReview(() => new Promise(resolve => { releaseUnknown = resolve; }));
    f.setCancel(() => { throw new Error('cancel result unknown'); });
    f.type('cancel result unknown');
    f.button.click();
    await f.settle();
    f.button.click();
    await f.settle();
    assert.ok(f.html.includes('chat.turn_stopped'));
    before = f.seen.length;
    chat.destroy();
    await actions['chat-byok']();
    assert.equal(f.box.value, 'cancel result unknown');
    assert.ok(f.html.includes('chat.turn_stopped'), 'unknown cancel warning survives navigation');
    onlyPreview(before, 'navigation after unknown cancel');
    releaseUnknown('<late unknown reply>');
    await f.settle();
    assert.equal(f.html.includes('late unknown reply'), false);
    assert.ok(f.html.includes('chat.turn_stopped'));

    // A generic unknown failure is not turned into an unsent draft either.
    actions['chat-local']();
    await actions['chat-byok']();
    f.setPrepare(() => 'ticket-generic');
    f.setReview(() => { throw new Error('unknown failure'); });
    f.type('generic failure');
    f.button.click();
    await f.settle();
    assert.ok(f.html.includes('chat.turn_failed'));
    before = f.seen.length;
    chat.destroy();
    await actions['chat-byok']();
    assert.equal(f.box.value, 'generic failure');
    assert.ok(f.html.includes('chat.turn_failed'), 'unknown failure warning survives navigation');
    onlyPreview(before, 'navigation after generic failure');

    // Editing after a possibly-sent warning protects the edited text and keeps the warning.
    actions['chat-local']();
    await actions['chat-byok']();
    let releaseEdit;
    f.setPrepare(() => 'ticket-edit');
    f.setReview(() => new Promise(resolve => { releaseEdit = resolve; }));
    f.setCancel(() => true);
    f.type('possibly sent original');
    f.button.click();
    await f.settle();
    f.button.click();
    await f.settle();
    assert.ok(f.html.includes('chat.turn_stopped'));
    f.type('edited new draft');
    before = f.seen.length;
    chat.destroy();
    await actions['chat-byok']();
    assert.equal(f.box.value, 'edited new draft');
    assert.ok(f.html.includes('chat.turn_stopped'), 'edited caution text keeps its warning');
    onlyPreview(before, 'navigation after editing caution text');
    releaseEdit('<late edit answer>');
    await f.settle();
    assert.equal(f.html.includes('late edit answer'), false);
  } finally {
    chat.destroy();
    chat.clearChat();
    f.restore();
  }
});

test('BYOK pre-send cancel stays an unsent draft while caution text obeys clear and revocation', async () => {
  const f = byokTurnFixture();
  try {
    S.chat.messages = [{ role: 'user', content: 'local history' }];
    S.chat.attachments = [{ name: 'private.txt', kind: 'text', text: 'private' }];
    chat.onInput({ target: { id: 'chat-in', value: 'local draft' } });
    await actions['chat-byok']();
    const onlyPreview = (before, label) => {
      assert.deepEqual(f.seen.slice(before).map(([cmd]) => cmd), ['byok_get', 'byok_check_target'], label);
      assert.equal(f.seen.slice(before).some(([cmd]) => cmd === 'chat_send' || cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false, label);
    };

    // Cancel resolved before handoff: restored as an ordinary unsent draft.
    let release;
    f.setPrepare(() => 'ticket-cancel');
    f.setReview(() => new Promise(resolve => { release = resolve; }));
    f.setCancel(() => false);
    f.type('cancelled before send');
    f.button.click();
    await f.settle();
    f.button.click();
    await f.settle();
    assert.ok(f.html.includes('chat.turn_cancelled'));
    assert.equal(f.box.value, 'cancelled before send');
    release('<late cancelled reply>');
    await f.settle();
    assert.equal(f.html.includes('late cancelled reply'), false);
    let before = f.seen.length;
    chat.destroy();
    await actions['chat-byok']();
    assert.equal(f.box.value, 'cancelled before send');
    assert.equal(f.html.includes('chat.turn_cancelled'), false);
    assert.equal(f.html.includes('chat.turn_stopped'), false);
    assert.equal(f.html.includes('chat.turn_discarded'), false);
    onlyPreview(before, 'navigation after pre-send cancel');
    assert.equal(chat.draftText(), 'local draft');
    before = f.seen.length;
    chat.destroy();
    await actions['chat-byok']();
    assert.equal(f.box.value, 'cancelled before send');
    assert.equal(f.html.includes('chat.turn_stopped'), false);
    onlyPreview(before, 'repeated navigation after pre-send cancel');

    // Review rejecting before handoff is also definitely unsent.
    actions['chat-local']();
    await actions['chat-byok']();
    f.setPrepare(() => 'ticket-review-cancel');
    f.setReview(() => { throw 'byok_cancelled'; });
    f.type('review cancelled');
    f.button.click();
    await f.settle();
    assert.ok(f.html.includes('chat.turn_cancelled'));
    before = f.seen.length;
    chat.destroy();
    await actions['chat-byok']();
    assert.equal(f.box.value, 'review cancelled');
    assert.equal(f.html.includes('chat.turn_cancelled'), false);
    onlyPreview(before, 'navigation after review cancel');

    const makeStopped = async text => {
      actions['chat-local']();
      await actions['chat-byok']();
      let resolveReview;
      f.setPrepare(() => 'ticket-caution');
      f.setReview(() => new Promise(resolve => { resolveReview = resolve; }));
      f.setCancel(() => true);
      f.type(text);
      f.button.click();
      await f.settle();
      f.button.click();
      await f.settle();
      assert.ok(f.html.includes('chat.turn_stopped'));
      chat.destroy();
      return resolveReview;
    };

    // Profile save/delete notification drops parked caution text even while Chat is away.
    let resolve = await makeStopped('revoked caution');
    const { byokChanges } = await import(pathToFileURL(path.join(dir, 'api.js')));
    byokChanges.dispatchEvent(new Event('change'));
    await actions['chat-byok']();
    assert.equal(f.box.value, '');
    assert.equal(f.html.includes('chat.turn_stopped'), false);
    resolve('<late revoked>');
    await f.settle();
    assert.equal(f.html.includes('late revoked'), false);

    // Target recheck mismatch drops parked caution and does not restore it when the profile returns.
    resolve = await makeStopped('mismatch caution');
    f.setCheck(() => ({ ...f.profile, model: 'other' }));
    await actions['chat-byok']();
    assert.equal(f.box, null);
    f.setCheck(() => f.profile);
    await actions['chat-byok']();
    assert.equal(f.box.value, '');
    assert.equal(f.html.includes('chat.turn_stopped'), false);
    resolve('<late mismatch>');
    await f.settle();
    assert.equal(f.html.includes('late mismatch'), false);

    // clearChat still discards parked caution text.
    resolve = await makeStopped('cleared caution');
    clearChat();
    await actions['chat-byok']();
    assert.equal(f.box.value, '');
    assert.equal(f.html.includes('chat.turn_stopped'), false);
    resolve('<late cleared>');
    await f.settle();

    // Explicit return to local chat discards restored caution text.
    resolve = await makeStopped('explicit discard');
    await actions['chat-byok']();
    assert.equal(f.box.value, 'explicit discard');
    assert.ok(f.html.includes('chat.turn_stopped'));
    actions['chat-local']();
    await actions['chat-byok']();
    assert.equal(f.box.value, '');
    assert.equal(f.html.includes('chat.turn_stopped'), false);
    resolve('<late discarded>');
    await f.settle();
  } finally {
    chat.destroy();
    f.restore();
  }
});

test('temporary preview failure keeps the same-profile draft hidden until verification succeeds', async () => {
  const f = byokTurnFixture();
  try {
    S.chat.messages = [{ role: 'user', content: 'local history' }];
    S.chat.attachments = [{ name: 'private.txt', kind: 'text', text: 'private' }];
    chat.onInput({ target: { id: 'chat-in', value: 'local draft' } });
    await actions['chat-byok']();
    const draft = '  hidden through store outage  ';
    f.type(draft);
    chat.destroy();
    const onlyPreview = (before, label) => {
      assert.deepEqual(f.seen.slice(before).map(([cmd]) => cmd), ['byok_get', 'byok_check_target'], label);
      assert.equal(f.seen.slice(before).some(([cmd]) => cmd === 'chat_send' || cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false, label);
      assert.equal(JSON.stringify(f.seen.slice(before)).includes(draft), false, label);
    };

    // Consecutive explicit availability failures from lookup and check keep the parked draft hidden.
    f.setSaved(() => { throw 'byok_store'; });
    let before = f.seen.length;
    await actions['chat-byok']();
    assert.equal(f.box, null);
    assert.equal(f.html.includes('id="byok-text"'), false);
    assert.deepEqual(f.seen.slice(before).map(([cmd]) => cmd), ['byok_get']);
    assert.equal(JSON.stringify(f.seen).includes(draft), false);
    f.setSaved(() => f.profile);
    f.setCheck(() => { throw 'byok_store'; });
    before = f.seen.length;
    await actions['chat-byok']();
    assert.equal(f.box, null);
    assert.deepEqual(f.seen.slice(before).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
    f.setCheck(() => { throw 'byok_unavailable'; });
    before = f.seen.length;
    await actions['chat-byok']();
    assert.equal(f.box, null);
    assert.deepEqual(f.seen.slice(before).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);

    // Exact same-profile verification restores the draft; nothing is sent or put in IPC.
    f.setCheck(() => f.profile);
    before = f.seen.length;
    await actions['chat-byok']();
    assert.equal(f.box.value, draft);
    assert.equal(f.html.includes('chat.turn_stopped'), false);
    onlyPreview(before, 'restore after store outage');

    // Editing the restored draft remains protected across another navigation.
    f.type('edited after outage');
    before = f.seen.length;
    chat.destroy();
    await actions['chat-byok']();
    assert.equal(f.box.value, 'edited after outage');
    onlyPreview(before, 'edited draft after outage');

    // A verified recheck that hits a temporary outage also hides and later restores the same draft.
    actions['chat-local']();
    await actions['chat-byok']();
    f.type('recheck survives outage');
    f.setCheck(() => { throw 'byok_store'; });
    let recheckSeen = f.seen.length;
    await actions['chat-byok']();
    assert.equal(f.box, null);
    assert.equal(f.html.includes('id="byok-text"'), false);
    assert.equal(f.seen.slice(recheckSeen).some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn' || cmd === 'chat_send'), false);
    f.setCheck(() => f.profile);
    recheckSeen = f.seen.length;
    await actions['chat-byok']();
    assert.equal(f.box.value, 'recheck survives outage');
    assert.equal(f.html.includes('chat.turn_stopped'), false);
    assert.equal(JSON.stringify(f.seen.slice(recheckSeen)).includes('recheck survives outage'), false);

    // A possibly-sent warning and text are restored together only after same-profile verification.
    actions['chat-local']();
    await actions['chat-byok']();
    let release;
    f.setPrepare(() => 'ticket-outage');
    f.setReview(() => new Promise(resolve => { release = resolve; }));
    f.setCancel(() => true);
    f.type('possibly sent before outage');
    f.button.click();
    await f.settle();
    f.button.click();
    await f.settle();
    assert.ok(f.html.includes('chat.turn_stopped'));
    chat.destroy();
    f.setSaved(() => { throw 'byok_store'; });
    before = f.seen.length;
    await actions['chat-byok']();
    assert.equal(f.box, null);
    assert.deepEqual(f.seen.slice(before).map(([cmd]) => cmd), ['byok_get']);
    release('<late during outage>');
    await f.settle();
    assert.equal(f.html.includes('late during outage'), false);
    f.setSaved(() => f.profile);
    before = f.seen.length;
    await actions['chat-byok']();
    assert.equal(f.box.value, 'possibly sent before outage');
    assert.ok(f.html.includes('chat.turn_stopped'));
    assert.equal(f.html.includes('late during outage'), false);
    onlyPreview(before, 'restore caution after outage');

    // A late failure callback cannot overwrite a freshly edited draft.
    actions['chat-local']();
    await actions['chat-byok']();
    f.type('older parked failure');
    chat.destroy();
    let releaseCheck;
    f.setCheck(() => new Promise((resolve, reject) => { releaseCheck = { resolve, reject }; }));
    const pendingFail = actions['chat-byok']();
    await f.settle();
    chat.destroy();
    f.setCheck(() => f.profile);
    await actions['chat-byok']();
    assert.equal(f.box.value, 'older parked failure');
    f.type('fresh after late failure');
    releaseCheck.reject('byok_store');
    await pendingFail;
    assert.equal(f.box.value, 'fresh after late failure');
    assert.equal(f.html.includes('chat.target_failed'), false);

    // A late success callback cannot overwrite a newer draft either.
    actions['chat-local']();
    await actions['chat-byok']();
    f.type('older parked success');
    chat.destroy();
    let releaseSuccess;
    f.setCheck(() => new Promise(resolve => { releaseSuccess = resolve; }));
    const pendingSuccess = actions['chat-byok']();
    await f.settle();
    chat.destroy();
    f.setCheck(() => f.profile);
    await actions['chat-byok']();
    assert.equal(f.box.value, 'older parked success');
    f.type('fresh after late success');
    releaseSuccess(f.profile);
    await pendingSuccess;
    assert.equal(f.box.value, 'fresh after late success');
    assert.equal(f.html.includes('chat.target_failed'), false);
  } finally {
    chat.destroy();
    f.restore();
  }
});

test('confirmed missing, stale, target change, repair and explicit clears discard a hidden draft', async () => {
  const f = byokTurnFixture();
  try {
    S.chat.messages = [{ role: 'user', content: 'local history' }];
    S.chat.attachments = [{ name: 'private.txt', kind: 'text', text: 'private' }];
    chat.onInput({ target: { id: 'chat-in', value: 'local draft' } });
    await actions['chat-byok']();
    const park = async text => {
      actions['chat-local']();
      f.setSaved(() => f.profile);
      f.setCheck(() => f.profile);
      await actions['chat-byok']();
      f.type(text);
      chat.destroy();
      f.setSaved(() => { throw 'byok_store'; });
      await actions['chat-byok']();
      assert.equal(f.box, null);
      assert.equal(f.html.includes('id="byok-text"'), false);
      f.setSaved(() => f.profile);
      f.setCheck(() => f.profile);
    };
    const previewEmpty = async label => {
      await actions['chat-byok']();
      assert.equal(f.box.value, '', label);
      assert.equal(f.html.includes('chat.turn_stopped'), false, label);
      assert.equal(f.html.includes('chat.target_failed'), false, label);
    };

    await park('drop by explicit return');
    actions['chat-local']();
    f.setSaved(() => f.profile);
    f.setCheck(() => f.profile);
    await previewEmpty('explicit return');

    await park('drop by clearChat');
    clearChat();
    f.setSaved(() => f.profile);
    f.setCheck(() => f.profile);
    await previewEmpty('clearChat');
    assert.equal(chat.draftText(), '');

    await park('drop by profile change event');
    const { byokChanges } = await import(pathToFileURL(path.join(dir, 'api.js')));
    byokChanges.dispatchEvent(new Event('change'));
    f.setSaved(() => f.profile);
    f.setCheck(() => f.profile);
    await previewEmpty('byokChanges');

    await park('drop by missing profile');
    f.setSaved(() => null);
    await actions['chat-byok']();
    assert.equal(f.box, null);
    f.setSaved(() => f.profile);
    f.setCheck(() => f.profile);
    await previewEmpty('missing');

    await park('drop by stale profile');
    f.setCheck(() => { throw 'byok_stale'; });
    await actions['chat-byok']();
    assert.equal(f.box, null);
    f.setCheck(() => f.profile);
    await previewEmpty('stale');

    await park('drop by check mismatch');
    f.setCheck(() => ({ ...f.profile, model: 'other' }));
    await actions['chat-byok']();
    assert.equal(f.box, null);
    f.setCheck(() => f.profile);
    await previewEmpty('mismatch');

    await park('drop by changed saved target');
    const changed = { ...f.profile, keyRef: 'ref-new' };
    f.setSaved(() => changed);
    f.setCheck(() => changed);
    await actions['chat-byok']();
    assert.equal(f.box.value, '');
    assert.equal(f.html.includes('chat.turn_stopped'), false);
    actions['chat-local']();
    f.setSaved(() => f.profile);
    f.setCheck(() => f.profile);
    await previewEmpty('changed target');

    await park('drop by repair error');
    f.setCheck(() => { throw 'byok_dot_segment'; });
    await actions['chat-byok']();
    assert.equal(f.box, null);
    f.setCheck(() => f.profile);
    await previewEmpty('repair');

    assert.equal(JSON.stringify(f.seen).includes('drop by'), false);
    assert.equal(f.seen.some(([cmd]) => cmd === 'chat_send' || cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
  } finally {
    chat.destroy();
    f.restore();
  }
});

test('BYOK review and stop clicks isolate drafts, tickets, failed and late replies', async () => {
  reset();
  const view = fakeEl(), original = document.querySelector, invoke = window.__TAURI__.core.invoke;
  const profile = { keyRef: 'ref', baseUrl: 'https://example.invalid/custom/v1', model: 'M' };
  const seen = [];
  let check = () => profile;
  let box, button, html, prepare, review, handed = false;
  const settle = () => new Promise(resolve => setImmediate(resolve));
  Object.defineProperty(view, 'innerHTML', {
    get: () => html,
    set(value) {
      html = value;
      box = value.includes('id="byok-text"') ? new EventTarget() : null;
      button = value.includes('id="byok-review"') ? new EventTarget() : null;
      if (button) button.click = () => button.dispatchEvent(new Event('click'));
    },
  });
  document.querySelector = sel => ({ '[data-view=chat]': view, '#byok-text': box, '#byok-review': button })[sel] || null;
  window.__TAURI__.core.invoke = async (cmd, args) => {
    seen.push([cmd, args.req]);
    if (cmd === 'byok_get') return profile;
    if (cmd === 'byok_check_target') return check();
    if (cmd === 'byok_get_turn_version') return nextOpaqueVersion(args);
    if (cmd === 'byok_prepare_turn') { checkConditionalPrepare(args); return prepare(); }
    if (cmd === 'byok_review_turn') { checkReviewEnvelope(args); return review(); }
    if (cmd === 'byok_cancel_turn') return handed;
    throw new Error('unexpected bridge call');
  };
  const type = value => { box.value = value; box.dispatchEvent(new Event('input')); };
  try {
    S.chat.messages = [{ role: 'user', content: 'local history' }];
    S.chat.attachments = [{ name: 'private.txt', kind: 'text', text: 'private' }];
    chat.onInput({ target: { id: 'chat-in', value: 'local draft' } });
    await actions['chat-byok']();
    assert.match(html, /example\.invalid\/custom\/v1\/chat\/completions/);
    assert.equal(box.value, '');
    const draft = '  保留\nunsent  ';
    type(draft);
    const before = seen.length;
    await actions['chat-byok']();
    assert.equal(box.value, draft);
    assert.deepEqual(seen.slice(before), [['byok_check_target', { keyRef: 'ref' }]]);
    let release;
    prepare = () => new Promise(resolve => { release = resolve; });
    type('cancel first');
    button.click();
    await settle();
    box.dispatchEvent(new Event('input'));
    release('edited');
    await settle();
    assert.deepEqual(seen.at(-1), ['byok_cancel_turn', { id: 'edited' }]);
    type('cancel first');
    button.click();
    await settle();
    button.click();
    release('old');
    await settle();
    assert.deepEqual(seen.at(-1), ['byok_cancel_turn', { id: 'old' }]);
    assert.ok(!seen.some(([cmd]) => cmd === 'byok_review_turn'));
    prepare = () => 'ticket';
    review = () => '<reply>';
    const text = '  文本\n<only>  ';
    type(text);
    button.click();
    await settle();
    assert.deepEqual(seen.slice(-3), [
      ['byok_get_turn_version', undefined],
      ['byok_prepare_turn', { keyRef: 'ref', text, expectedVersion: 'opaque-version-3' }],
      ['byok_review_turn', { id: 'ticket' }],
    ]);
    assert.match(html, /&lt;reply&gt;/);
    assert.equal(box.value, '');
    review = () => { throw 'private diagnostic'; };
    type('new text');
    button.click();
    await settle();
    assert.doesNotMatch(html, /private diagnostic/);
    assert.equal(box.value, 'new text');
    review = () => new Promise(resolve => { release = resolve; });
    handed = true;
    button.click();
    await settle();
    button.click();
    await settle();
    assert.deepEqual(seen.at(-1), ['byok_cancel_turn', { id: 'ticket' }]);
    release('late answer');
    await settle();
    assert.doesNotMatch(html, /late answer/);
    button.click();
    await settle();
    actions['chat-local']();
    release('wrong session');
    await settle();
    assert.doesNotMatch(html, /wrong session/);
    await actions['chat-byok']();
    type('in progress');
    button.click();
    await settle();
    await actions['chat-byok']();
    assert.ok(seen.slice(-2).some(([cmd, req]) => cmd === 'byok_cancel_turn' && req.id === 'ticket'));
    release('retired answer');
    await settle();
    assert.doesNotMatch(html, /retired answer/);
    assert.equal(box.value, 'in progress');

    const rechecks = seen.length;
    for (const change of [{ keyRef: 'rotated' }, { model: 'other' }, { baseUrl: 'https://other.invalid' }]) {
      type(draft);
      check = () => ({ ...profile, ...change });
      await actions['chat-byok']();
      assert.equal(box, null);
      check = () => profile;
      await actions['chat-byok']();
      assert.equal(box.value, '');
    }
    const { byokChanges } = await import(pathToFileURL(path.join(dir, 'api.js')));
    for (const invalidate of [() => byokChanges.dispatchEvent(new Event('change')), actions['chat-local']]) {
      type(draft);
      check = () => new Promise(resolve => { release = resolve; });
      const pending = actions['chat-byok']();
      invalidate();
      check = () => profile;
      await actions['chat-byok']();
      type('fresh');
      release(profile);
      await pending;
      assert.equal(box.value, 'fresh');
    }
    assert.ok(seen.slice(rechecks).every(([cmd]) => ['byok_get', 'byok_check_target'].includes(cmd)));
    assert.ok(!JSON.stringify(seen).includes('unsent'));
    actions['chat-local']();
    profile.baseUrl = 'http://127.0.0.1:12345/v1';
    await actions['chat-byok']();
    assert.equal(button, null);
    actions['chat-local']();
    assert.equal(chat.draftText(), 'local draft');
    assert.equal(S.chat.messages[0].content, 'local history');
    assert.equal(S.chat.attachments[0].text, 'private');
    assert.doesNotMatch(JSON.stringify(seen), /local history|private|local draft|chat_send/);
  } finally {
    chat.destroy();
    window.__TAURI__.core.invoke = invoke;
    document.querySelector = original;
  }
});

test('byok_caller_unverified shows the explicit not-sent error in both languages and keeps the draft', async () => {
  reset();
  chat.destroy();
  S.instance = { state: 'stopped' };
  const view = fakeEl(), original = document.querySelector, invoke = window.__TAURI__.core.invoke;
  const profile = { keyRef: 'ref-unverified', baseUrl: 'https://example.invalid/v1', model: 'M' };
  const seen = [];
  let html, box, button, failAt = null;
  const settle = () => new Promise(resolve => setImmediate(resolve));
  Object.defineProperty(view, 'innerHTML', {
    get: () => html,
    set(value) {
      html = value;
      box = value.includes('id="byok-text"') ? new EventTarget() : null;
      button = value.includes('id="byok-review"') ? new EventTarget() : null;
      if (button) button.click = () => button.dispatchEvent(new Event('click'));
    },
  });
  document.querySelector = sel => ({ '[data-view=chat]': view, '#byok-text': box, '#byok-review': button })[sel] || null;
  window.__TAURI__.core.invoke = async (cmd, args) => {
    seen.push([cmd, args?.req]);
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
    if (cmd === 'byok_get_turn_version') return nextOpaqueVersion(args);
    if (cmd === 'byok_prepare_turn') {
      checkConditionalPrepare(args);
      if (failAt === 'prepare') throw 'byok_caller_unverified';
      return 'ticket-unverified';
    }
    if (cmd === 'byok_review_turn') {
      checkReviewEnvelope(args);
      if (failAt === 'review') throw 'byok_caller_unverified';
      return 'unreviewed-reply';
    }
    if (cmd === 'byok_cancel_turn') return false;
    throw new Error(`unexpected bridge call ${cmd}`);
  };
  const type = value => { box.value = value; box.dispatchEvent(new Event('input')); };
  const i18n = await import(pathToFileURL(path.join(dir, 'i18n.js')));
  const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));
  const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
  i18n.setCatalogs({ 'zh-CN': zh, en });
  const localDraft = 'LOCAL-DRAFT-MUST-STAY';
  const draft = '  BYOK-DRAFT-MUST-STAY\n第二行  ';
  try {
    S.chat = {
      messages: [{ role: 'user', content: 'local history', done: true }],
      busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null,
    };
    chat.onInput({ target: { id: 'chat-in', value: localDraft } });
    for (const lang of ['en', 'zh-CN']) {
      i18n.setLanguage(lang);
      await actions['chat-local']();
      await actions['chat-byok']();
      for (const stage of ['prepare', 'review']) {
        failAt = stage;
        type(draft);
        const before = seen.length;
        const versionNumber = opaqueVersionSeq + 1;
        button.click();
        await settle();
        await settle();
        const expected = (lang === 'en' ? en : zh)['chat.turn_unverified'];
        assert.equal(html.includes(expected), true, `${lang}/${stage}: explicit unverified error must be shown`);
        assert.match(html, lang === 'en' ? /Not sent/ : /未发送/);
        assert.equal(html.includes((lang === 'en' ? en : zh)['chat.turn_failed']), false, `${lang}/${stage}: must not use the generic failure text`);
        assert.equal(box.value, draft, `${lang}/${stage}: BYOK draft must remain`);
        assert.equal(chat.draftText(), localDraft, `${lang}/${stage}: local draft must remain`);
        const expectedSlice = [
          ['byok_get_turn_version', undefined],
          ['byok_prepare_turn', { keyRef: 'ref-unverified', text: draft, expectedVersion: `opaque-version-${versionNumber}` }],
          ...(stage === 'review' ? [['byok_review_turn', { id: 'ticket-unverified' }]] : []),
        ];
        assert.deepEqual(seen.slice(before), expectedSlice);
        assert.equal(seen.some(([cmd]) => cmd === 'chat_send'), false);
        assert.equal(seen.some(([cmd]) => cmd === 'byok_cancel_turn'), false);
        if (stage === 'prepare') assert.equal(seen.slice(before).some(([cmd]) => cmd === 'byok_review_turn'), false);
        else assert.deepEqual(seen.slice(-1), [['byok_review_turn', { id: 'ticket-unverified' }]]);
        assert.equal(html.includes('unreviewed-reply'), false);
      }
    }
  } finally {
    i18n.setLanguage('en');
    chat.destroy();
    window.__TAURI__.core.invoke = invoke;
    document.querySelector = original;
  }
});

test('post-confirm BYOK failure states uncertainty, keeps the editable draft, and retries only after a fresh confirmation', async () => {
  reset();
  chat.destroy();
  S.instance = { state: 'stopped' };
  const view = fakeEl(), original = document.querySelector, invoke = window.__TAURI__.core.invoke;
  const profile = { keyRef: 'ref-post-confirm', baseUrl: 'https://example.invalid/v1', model: 'M' };
  const seen = [];
  let html, box, button;
  let prepareSeq = 0, reviewSeq = 0;
  const settle = () => new Promise(resolve => setImmediate(resolve));
  Object.defineProperty(view, 'innerHTML', {
    get: () => html,
    set(value) {
      html = value;
      box = value.includes('id="byok-text"') ? new EventTarget() : null;
      button = value.includes('id="byok-review"') ? new EventTarget() : null;
      if (button) button.click = () => button.dispatchEvent(new Event('click'));
    },
  });
  document.querySelector = sel => ({ '[data-view=chat]': view, '#byok-text': box, '#byok-review': button })[sel] || null;
  window.__TAURI__.core.invoke = async (cmd, args) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
    if (cmd === 'byok_get_turn_version') { seen.push([cmd, args?.req]); return nextOpaqueVersion(args); }
    if (cmd === 'byok_prepare_turn') { checkConditionalPrepare(args); prepareSeq++; seen.push([cmd, args?.req]); return `ticket-${prepareSeq}`; }
    if (cmd === 'byok_review_turn') {
      checkReviewEnvelope(args);
      reviewSeq++; seen.push([cmd, args?.req]);
      // The host maps an unavailable or timed-out send after native confirmation to byok_after_handoff.
      if (reviewSeq === 1) throw 'byok_after_handoff';
      throw 'byok_cancelled'; // A retry opens a fresh confirmation review, cancelled here.
    }
    if (cmd === 'byok_cancel_turn') { seen.push([cmd, args?.req]); return false; }
    throw new Error(`unexpected bridge call ${cmd}`);
  };
  const type = value => { box.value = value; box.dispatchEvent(new Event('input')); };
  const i18n = await import(pathToFileURL(path.join(dir, 'i18n.js')));
  const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));
  const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
  i18n.setCatalogs({ 'zh-CN': zh, en });
  const localDraft = 'local draft stays';
  const draft = '  post-confirm draft\n第二行  ';
  try {
    for (const lang of ['en', 'zh-CN']) {
      prepareSeq = 0; reviewSeq = 0;
      opaqueVersionSeq = 0; lastOpaqueVersion = null; usedOpaqueVersions.clear();
      chat.destroy();
      i18n.setLanguage(lang);
      S.chat = {
        messages: [{ role: 'user', content: 'local history', done: true }],
        busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null,
      };
      chat.onInput({ target: { id: 'chat-in', value: localDraft } });
      await actions['chat-local']();
      await actions['chat-byok']();
      type(draft);
      const catalog = lang === 'en' ? en : zh;
      const warning = catalog['chat.turn_discarded'];
      assert.match(warning, lang === 'en' ? /outcome is uncertain/i : /结果不确定/);
      assert.match(warning, lang === 'en' ? /may have received/i : /可能已收到/);
      assert.match(warning, lang === 'en' ? /do not resend/i : /请勿重复发送/);
      assert.match(warning, lang === 'en' ? /confirm again/i : /重新确认/);
      seen.length = 0;
      button.click();
      await settle(); await settle();
      assert.deepEqual(seen, [
        ['byok_get_turn_version', undefined],
        ['byok_prepare_turn', { keyRef: 'ref-post-confirm', text: draft, expectedVersion: 'opaque-version-1' }],
        ['byok_review_turn', { id: 'ticket-1' }],
      ], `${lang}: one confirmed attempt only`);
      assert.equal(html.includes(warning), true, `${lang}: uncertain-outcome warning shown`);
      assert.equal(html.includes(catalog['chat.turn_failed']), false, `${lang}: not the generic pre-send failure text`);
      assert.equal(html.includes(catalog['chat.turn_reply']), false, `${lang}: must not report success`);
      assert.equal(box.value, draft, `${lang}: draft remains`);
      assert.doesNotMatch(html, /id="byok-text"[^>]*readonly/, `${lang}: failed textarea is editable`);
      assert.equal(chat.draftText(), localDraft, `${lang}: local draft untouched`);
      assert.equal(seen.length, 3, `${lang}: neither automatic resend nor automatic retry`);
      assert.equal(seen.some(([cmd]) => cmd === 'chat_send'), false);
      const edited = draft + ' edited after failure';
      type(edited);
      assert.equal(box.value, edited);
      const beforeRetry = seen.length;
      button.click();
      await settle(); await settle();
      const retry = seen.slice(beforeRetry);
      assert.deepEqual(retry, [
        ['byok_get_turn_version', undefined],
        ['byok_prepare_turn', { keyRef: 'ref-post-confirm', text: edited, expectedVersion: 'opaque-version-2' }],
        ['byok_review_turn', { id: 'ticket-2' }],
      ], `${lang}: retry needs an explicit click and a fresh confirmation ticket`);
      const retryReviews = retry.filter(([cmd]) => cmd === 'byok_review_turn');
      assert.equal(retryReviews.length, 1);
      assert.notEqual(retryReviews[0][1].id, 'ticket-1');
      assert.equal(html.includes(catalog['chat.byok_cancelled_after_uncertain']), true, `${lang}: cancelling the fresh confirmation sends nothing this attempt; scoped reminder shown`);
      assert.equal(html.includes(catalog['chat.turn_cancelled']), false, `${lang}: ordinary first-cancel copy must not claim nothing was sent`);
      assert.equal(html.includes(catalog['chat.turn_reply']), false);
      assert.equal(box.value, edited, `${lang}: edited draft survives cancelled retry confirmation`);
      assert.equal(seen.filter(([cmd]) => cmd === 'byok_review_turn').length, 2, `${lang}: exactly two explicit review requests`);
    }
  } finally {
    i18n.setLanguage('en');
    chat.destroy();
    window.__TAURI__.core.invoke = invoke;
    document.querySelector = original;
  }
});

test('summary BYOK preview carries only the chosen editable summary and never sends automatically', async () => {
  reset();
  chat.destroy();
  S.instance = { state: 'stopped' };
  const view = fakeEl(), original = document.querySelector, invoke = window.__TAURI__.core.invoke;
  const profile = { keyRef: 'ref-summary', baseUrl: 'https://example.invalid/v1', model: 'M' };
  const seen = [];
  let html, box, button;
  const settle = () => new Promise(resolve => setImmediate(resolve));
  Object.defineProperty(view, 'innerHTML', {
    get: () => html,
    set(value) {
      html = value;
      box = value.includes('id="byok-text"') ? new EventTarget() : null;
      button = value.includes('id="byok-review"') ? new EventTarget() : null;
      if (button) button.click = () => button.dispatchEvent(new Event('click'));
    },
  });
  document.querySelector = sel => ({ '[data-view=chat]': view, '#byok-text': box, '#byok-review': button })[sel] || null;
  window.__TAURI__.core.invoke = async (cmd, args) => {
    seen.push([cmd, args?.req]);
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
    if (cmd === 'byok_get_turn_version') return nextOpaqueVersion(args);
    if (cmd === 'byok_prepare_turn') { checkConditionalPrepare(args); return 'ticket-summary'; }
    if (cmd === 'byok_review_turn') { checkReviewEnvelope(args); return 'summary reply'; }
    if (cmd === 'byok_cancel_turn') return false;
    return invoke(cmd, args);
  };
  const summary = '  SELECTED-SUMMARY  ';
  const localDraft = 'local-draft-secret';
  const localFile = { kind: 'text', name: 'private.txt', size: 7, mime: 'text/plain', text: 'private' };
  try {
    S.chat = {
      messages: [
        { role: 'user', content: 'local-history-secret', done: true },
        { role: 'system', content: summary, done: true },
        { role: 'system', content: 'OTHER-SUMMARY', done: true },
        { role: 'assistant', content: 'local-reply-secret', done: true },
      ],
      busy: false, id: null, stats: null, early: [], attachments: [localFile], caps: null, attachError: null,
    };
    chat.onInput({ target: { id: 'chat-in', value: localDraft } });
    actions['chat-local']();
    chat.render();
    assert.match(html, /data-action="chat-summary-byok" data-i="1"/);
    assert.match(html, /data-action="chat-summary-byok" data-i="2"/);
    assert.equal(seen.length, 0);
    await actions['chat-summary-byok']({ dataset: { i: '1' } });
    assert.deepEqual(seen, [['byok_get', undefined], ['byok_check_target', { keyRef: 'ref-summary' }]]);
    assert.match(html, /example\.invalid\/v1\/chat\/completions/);
    assert.equal(box.value, summary);
    assert.equal(box.value.includes(localDraft), false);
    assert.equal(box.value.includes('local-history-secret'), false);
    assert.equal(box.value.includes('private'), false);
    assert.equal(seen.some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
    assert.equal(chat.draftText(), localDraft);
    assert.deepEqual(S.chat.attachments, [localFile]);
    box.value = summary + ' edited';
    box.dispatchEvent(new Event('input'));
    button.click();
    await settle();
    await settle();
    assert.deepEqual(seen.slice(-3), [
      ['byok_get_turn_version', undefined],
      ['byok_prepare_turn', { keyRef: 'ref-summary', text: summary + ' edited', expectedVersion: 'opaque-version-1' }],
      ['byok_review_turn', { id: 'ticket-summary' }],
    ]);
    assert.match(html, /summary reply/);
    assert.equal(chat.draftText(), localDraft);
    assert.deepEqual(S.chat.attachments, [localFile]);
    assert.equal(seen.some(([cmd]) => cmd === 'chat_send'), false);
  } finally {
    chat.destroy();
    window.__TAURI__.core.invoke = invoke;
    document.querySelector = original;
  }
});

test('summary BYOK preview cancels on return and ignores a late reply', async () => {
  reset();
  chat.destroy();
  S.instance = { state: 'stopped' };
  const view = fakeEl(), original = document.querySelector, invoke = window.__TAURI__.core.invoke;
  const profile = { keyRef: 'ref-summary', baseUrl: 'https://example.invalid/v1', model: 'M' };
  const seen = [];
  let html, box, button, releaseReview;
  const settle = () => new Promise(resolve => setImmediate(resolve));
  Object.defineProperty(view, 'innerHTML', {
    get: () => html,
    set(value) {
      html = value;
      box = value.includes('id="byok-text"') ? new EventTarget() : null;
      button = value.includes('id="byok-review"') ? new EventTarget() : null;
      if (button) button.click = () => button.dispatchEvent(new Event('click'));
    },
  });
  document.querySelector = sel => ({ '[data-view=chat]': view, '#byok-text': box, '#byok-review': button })[sel] || null;
  window.__TAURI__.core.invoke = async (cmd, args) => {
    seen.push([cmd, args?.req]);
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
    if (cmd === 'byok_get_turn_version') return nextOpaqueVersion(args);
    if (cmd === 'byok_prepare_turn') { checkConditionalPrepare(args); return 'ticket-cancel'; }
    if (cmd === 'byok_review_turn') {
      checkReviewEnvelope(args);
      return new Promise(resolve => { releaseReview = resolve; });
    }
    if (cmd === 'byok_cancel_turn') return false;
    return invoke(cmd, args);
  };
  try {
    S.chat = {
      messages: [{ role: 'system', content: 'summary cancel', done: true }],
      busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null,
    };
    chat.onInput({ target: { id: 'chat-in', value: 'local draft keep' } });
    actions['chat-local']();
    chat.render();
    await actions['chat-summary-byok']({ dataset: { i: '0' } });
    assert.equal(box.value, 'summary cancel');
    button.click();
    await settle();
    await settle();
    assert.equal(seen.filter(([cmd]) => cmd === 'byok_prepare_turn').length, 1);
    assert.equal(seen.filter(([cmd]) => cmd === 'byok_review_turn').length, 1);
    button.click();
    await settle();
    await settle();
    assert.deepEqual(seen.at(-1), ['byok_cancel_turn', { id: 'ticket-cancel' }]);
    assert.match(html, /Cancelled before handoff/);
    releaseReview('LATE-SUMMARY-REPLY');
    await settle();
    await settle();
    assert.doesNotMatch(html, /LATE-SUMMARY-REPLY/);
    assert.equal(chat.draftText(), 'local draft keep');
    actions['chat-local']();
    assert.equal(chat.draftText(), 'local draft keep');
    assert.doesNotMatch(html, /LATE-SUMMARY-REPLY/);
    await actions['chat-byok']();
    assert.equal(box.value, '');
  } finally {
    chat.destroy();
    window.__TAURI__.core.invoke = invoke;
    document.querySelector = original;
  }
});

test('a selected local summary keeps CR/LF bytes through the editable BYOK preview into confirmation', async () => {
  reset();
  chat.destroy();
  S.instance = { state: 'stopped' };
  const view = fakeEl(), original = document.querySelector, invoke = window.__TAURI__.core.invoke;
  const profile = { keyRef: 'ref-summary-bytes', baseUrl: 'https://example.invalid/v1', model: 'M' };
  const seen = [];
  let html, box, button;
  const settle = () => new Promise(resolve => setImmediate(resolve));
  class BrowserTextarea extends EventTarget {
    #value = '';
    get value() { return this.#value; }
    set value(v) { this.#value = String(v).replace(/\r\n?/g, '\n'); }
  }
  Object.defineProperty(view, 'innerHTML', {
    get: () => html,
    set(value) {
      html = value;
      box = value.includes('id="byok-text"') ? new BrowserTextarea() : null;
      button = value.includes('id="byok-review"') ? new EventTarget() : null;
      if (button) button.click = () => button.dispatchEvent(new Event('click'));
    },
  });
  document.querySelector = sel => ({ '[data-view=chat]': view, '#byok-text': box, '#byok-review': button })[sel] || null;
  window.__TAURI__.core.invoke = async (cmd, args) => {
    seen.push([cmd, args?.req]);
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
    if (cmd === 'byok_get_turn_version') return nextOpaqueVersion(args);
    if (cmd === 'byok_prepare_turn') { checkConditionalPrepare(args); return 'ticket-summary-bytes'; }
    if (cmd === 'byok_review_turn') { checkReviewEnvelope(args); return 'summary-bytes reply'; }
    if (cmd === 'byok_cancel_turn') return false;
    return invoke(cmd, args);
  };
  const summary = '  本地摘要：首行\r\n第二行\r结尾😼\t"引用"  \nEND-OF-SUMMARY-BYTES  ';
  try {
    S.chat = {
      messages: [{ role: 'system', content: summary, done: true }],
      busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null,
    };
    chat.onInput({ target: { id: 'chat-in', value: 'local draft stays' } });
    actions['chat-local']();
    chat.render();
    await actions['chat-summary-byok']({ dataset: { i: '0' } });
    // Browsers normalize textarea line endings for display; selection itself must not be lost.
    assert.equal(box.value, summary.replace(/\r\n?/g, '\n'));
    assert.notEqual(box.value, summary);
    button.click();
    await settle();
    await settle();
    const prepare = seen.find(([cmd]) => cmd === 'byok_prepare_turn');
    assert.ok(prepare, 'Review must call byok_prepare_turn');
    assert.equal(prepare[1].keyRef, profile.keyRef);
    assert.equal(prepare[1].text, summary, 'untouched local summary must reach confirmation byte-for-byte');
    assert.equal(Buffer.from(prepare[1].text, 'utf8').equals(Buffer.from(summary, 'utf8')), true);
    assert.deepEqual(seen.slice(-3), [
      ['byok_get_turn_version', undefined],
      ['byok_prepare_turn', { keyRef: profile.keyRef, text: summary, expectedVersion: 'opaque-version-1' }],
      ['byok_review_turn', { id: 'ticket-summary-bytes' }],
    ]);
    assert.equal(seen.some(([cmd]) => cmd === 'chat_send'), false);
    assert.equal(chat.draftText(), 'local draft stays');
  } finally {
    chat.destroy();
    window.__TAURI__.core.invoke = invoke;
    document.querySelector = original;
  }
});

test('local summary extraction feeds only the selected summary into BYOK preview', async () => {
  reset();
  chat.destroy();
  S.instance = {
    state: 'running', name: 'M', alias: 'm', file: 'm.gguf', pid: 1, started_ms: 1, ctx: 2048,
  };
  const view = fakeEl(), original = document.querySelector, invoke = window.__TAURI__.core.invoke;
  const profile = { keyRef: 'ref-summary-flow', baseUrl: 'https://example.invalid/v1', model: 'M' };
  const seen = [];
  let html, box, button;
  Object.defineProperty(view, 'innerHTML', {
    get: () => html,
    set(value) {
      html = value;
      box = value.includes('id="byok-text"') ? new EventTarget() : null;
      button = value.includes('id="byok-review"') ? new EventTarget() : null;
    },
  });
  document.querySelector = sel => ({ '[data-view=chat]': view, '#byok-text': box, '#byok-review': button })[sel] || null;
  window.__TAURI__.core.invoke = async (cmd, args) => {
    seen.push([cmd, args?.req]);
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
    if (cmd === 'chat_capabilities') return { model: 'M', vision: false };
    if (cmd === 'chat_send') {
      emit({ id: 'summary-flow-1', delta: 'SUMMARY-EXTRACTED', done: false });
      emit({ id: 'summary-flow-1', delta: '', done: true });
      return 'summary-flow-1';
    }
    throw new Error(`unexpected bridge call ${cmd}`);
  };
  const localFile = { kind: 'text', name: 'attachment-only-marker.txt', size: 22, mime: 'text/plain', text: 'ATTACHMENT-ONLY-MARKER' };
  try {
    actions['chat-local']();
    S.chat = {
      messages: [
        { role: 'user', content: 'ORIGINAL-ONLY-MARKER', done: true },
        { role: 'tool', content: 'TOOL-ONLY-MARKER', done: true },
        { role: 'assistant', content: 'HISTORY-ONLY-MARKER', done: true },
        { role: 'user', content: 'recent question', done: true },
        { role: 'assistant', content: 'recent answer', done: true, stats: { total_tokens: 12 } },
      ],
      busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null,
    };
    chat.onInput({ target: { id: 'chat-in', value: 'LOCAL-DRAFT-MARKER' } });
    await chat.summarize();
    const sends = seen.filter(([cmd]) => cmd === 'chat_send');
    assert.equal(sends.length, 1);
    assert.equal(sends[0][1].summary_tokens, 256);
    assert.equal(sends[0][1].messages.length, 2);
    assert.equal(sends[0][1].messages[0].role, 'system');
    const source = sends[0][1].messages[1].content;
    assert.ok(source.includes('ORIGINAL-ONLY-MARKER'));
    assert.ok(source.includes('TOOL-ONLY-MARKER'));
    assert.ok(source.includes('HISTORY-ONLY-MARKER'));
    assert.equal(source.includes('LOCAL-DRAFT-MARKER'), false);
    assert.deepEqual(S.chat.messages.map((m) => [m.role, m.content]), [
      ['system', 'SUMMARY-EXTRACTED'],
      ['user', 'recent question'],
      ['assistant', 'recent answer'],
    ]);
    assert.equal(S.chat.messages[2].beforeCompaction, true);
    S.chat.attachments = [localFile];
    S.instance = { state: 'stopped' };
    const beforePreview = seen.length;
    await actions['chat-summary-byok']({ dataset: { i: '0' } });
    assert.deepEqual(seen.slice(beforePreview).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
    assert.match(html, /example\.invalid\/v1\/chat\/completions/);
    assert.equal(box.value, 'SUMMARY-EXTRACTED');
    for (const marker of ['ORIGINAL-ONLY-MARKER', 'TOOL-ONLY-MARKER', 'HISTORY-ONLY-MARKER', 'ATTACHMENT-ONLY-MARKER', 'LOCAL-DRAFT-MARKER']) {
      assert.equal(box.value.includes(marker), false, marker);
      assert.equal(html.includes(marker), false, marker);
    }
    assert.equal(seen.some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
    assert.equal(chat.draftText(), 'LOCAL-DRAFT-MARKER');
    assert.deepEqual(S.chat.attachments, [localFile]);
  } finally {
    actions['chat-local']();
    chat.destroy();
    window.__TAURI__.core.invoke = invoke;
    document.querySelector = original;
  }
});

test('editing during a pending BYOK review cancels the old ticket and requires a fresh confirmation', async () => {
  const f = byokTurnFixture();
  let releaseReview;
  let reviews = 0;
  let prepared = 0;
  try {
    S.chat = {
      messages: [{ role: 'system', content: '  OLD-SUMMARY  ', done: true }],
      busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null,
    };
    chat.onInput({ target: { id: 'chat-in', value: 'local draft stays' } });
    actions['chat-local']();
    await actions['chat-summary-byok']({ dataset: { i: '0' } });
    f.setPrepare(() => `ticket-${++prepared}`);
    f.setReview(() => {
      reviews++;
      if (reviews === 1) return new Promise((resolve) => { releaseReview = resolve; });
      return 'fresh reply';
    });
    f.setCancel(() => false);
    f.button.click();
    await f.settle();
    await f.settle();
    assert.deepEqual(f.seen.slice(-3), [
      ['byok_get_turn_version', undefined],
      ['byok_prepare_turn', { keyRef: f.profile.keyRef, text: '  OLD-SUMMARY  ', expectedVersion: 'opaque-version-1' }],
      ['byok_review_turn', { id: 'ticket-1' }],
    ]);
    assert.equal(reviews, 1);
    f.box.value = '  EDITED-SUMMARY  ';
    f.box.dispatchEvent(new Event('input'));
    await f.settle();
    await f.settle();
    assert.deepEqual(f.seen.at(-1), ['byok_cancel_turn', { id: 'ticket-1' }]);
    releaseReview('OLD-LATE-REPLY');
    await f.settle();
    await f.settle();
    assert.equal(f.html.includes('OLD-LATE-REPLY'), false);
    f.type('  EDITED-SUMMARY  ');
    assert.equal(f.box.value, '  EDITED-SUMMARY  ');
    const beforeFresh = f.seen.length;
    f.button.click();
    await f.settle();
    await f.settle();
    assert.deepEqual(f.seen.slice(beforeFresh), [
      ['byok_get_turn_version', undefined],
      ['byok_prepare_turn', { keyRef: f.profile.keyRef, text: '  EDITED-SUMMARY  ', expectedVersion: 'opaque-version-2' }],
      ['byok_review_turn', { id: 'ticket-2' }],
    ]);
    assert.equal(f.seen.filter(([cmd]) => cmd === 'byok_prepare_turn').length, 2);
    assert.equal(f.seen.filter(([cmd]) => cmd === 'byok_review_turn').length, 2);
    assert.equal(f.seen.filter(([cmd]) => cmd === 'byok_cancel_turn').length, 1);
    assert.equal(f.html.includes('fresh reply'), true);
    assert.equal(f.html.includes('OLD-LATE-REPLY'), false);
    assert.equal(chat.draftText(), 'local draft stays');
  } finally {
    actions['chat-local']();
    chat.destroy();
    f.restore();
  }
});

test('changing BYOK provider during a pending summary confirmation cancels the old ticket and isolates the new target', async () => {
  const f = byokTurnFixture();
  const oldProfile = { keyRef: 'ref-old-provider', baseUrl: 'https://old.invalid/v1', model: 'Old-M' };
  const newProfile = { keyRef: 'ref-new-provider', baseUrl: 'https://new.invalid/v1', model: 'New-M' };
  let releaseOldReview, releaseNewReview;
  let prepares = 0, reviews = 0;
  try {
    f.setSaved(() => oldProfile);
    f.setCheck(() => oldProfile);
    f.setPrepare(() => `ticket-${++prepares}`);
    f.setReview(() => {
      reviews++;
      if (reviews === 1) return new Promise(resolve => { releaseOldReview = resolve; });
      if (reviews === 2) return new Promise(resolve => { releaseNewReview = resolve; });
      return 'unexpected';
    });
    f.setCancel(() => false);
    S.chat = {
      messages: [{ role: 'system', content: '  OLD-TARGET-SUMMARY  ', done: true }],
      busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null,
    };
    chat.onInput({ target: { id: 'chat-in', value: 'local draft stays' } });
    actions['chat-local']();
    await actions['chat-summary-byok']({ dataset: { i: '0' } });
    assert.match(f.html, /old\.invalid\/v1\/chat\/completions/);
    f.type('  OLD-TARGET-ONLY  ');
    f.button.click();
    await f.settle();
    await f.settle();
    assert.deepEqual(f.seen.slice(-3), [
      ['byok_get_turn_version', undefined],
      ['byok_prepare_turn', { keyRef: oldProfile.keyRef, text: '  OLD-TARGET-ONLY  ', expectedVersion: 'opaque-version-1' }],
      ['byok_review_turn', { id: 'ticket-1' }],
    ]);

    // Leaving Chat for Settings destroys the screen and retires the old ticket first.
    chat.destroy();
    await f.settle();
    assert.deepEqual(f.seen.at(-1), ['byok_cancel_turn', { id: 'ticket-1' }]);
    const { byokChanges } = await import(pathToFileURL(path.join(dir, 'api.js')));
    f.setSaved(() => newProfile);
    f.setCheck(() => newProfile);
    byokChanges.dispatchEvent(new Event('change'));

    // The new target shows only the selected local summary, never the old target's draft or model.
    const beforePreview = f.seen.length;
    await actions['chat-summary-byok']({ dataset: { i: '0' } });
    assert.deepEqual(f.seen.slice(beforePreview).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
    assert.match(f.html, /new\.invalid\/v1\/chat\/completions/);
    assert.doesNotMatch(f.html, /old\.invalid|Old-M|OLD-TARGET-ONLY/);
    assert.equal(f.box.value, '  OLD-TARGET-SUMMARY  ');
    assert.equal(f.html.includes('OLD-TARGET-ONLY'), false);

    f.button.click();
    await f.settle();
    await f.settle();
    assert.deepEqual(f.seen.slice(-3), [
      ['byok_get_turn_version', undefined],
      ['byok_prepare_turn', { keyRef: newProfile.keyRef, text: '  OLD-TARGET-SUMMARY  ', expectedVersion: 'opaque-version-2' }],
      ['byok_review_turn', { id: 'ticket-2' }],
    ]);
    releaseOldReview('OLD-TARGET-LATE-REPLY');
    await f.settle();
    await f.settle();
    assert.equal(f.html.includes('OLD-TARGET-LATE-REPLY'), false);
    assert.equal(f.box.value, '  OLD-TARGET-SUMMARY  ');
    releaseNewReview('NEW-TARGET-REPLY');
    await f.settle();
    await f.settle();
    assert.equal(f.html.includes('NEW-TARGET-REPLY'), true);
    assert.equal(f.html.includes('OLD-TARGET-LATE-REPLY'), false);
    assert.equal(f.seen.filter(([cmd]) => cmd === 'byok_cancel_turn').length, 1);
    assert.deepEqual(f.seen.filter(([cmd]) => cmd === 'byok_review_turn').map(([, req]) => req.id), ['ticket-1', 'ticket-2']);
    assert.deepEqual(f.seen.filter(([cmd]) => cmd === 'byok_prepare_turn').map(([, req]) => req.keyRef), [oldProfile.keyRef, newProfile.keyRef]);
    assert.equal(f.seen.some(([cmd]) => cmd === 'chat_send'), false);
    assert.equal(chat.draftText(), 'local draft stays');
  } finally {
    actions['chat-local']();
    chat.destroy();
    f.restore();
  }
});

test('changing Chat session during a pending summary confirmation keeps a late reply out of the new ticket', async () => {
  const f = byokTurnFixture();
  let releaseOldReview, releaseNewReview;
  let prepares = 0, reviews = 0;
  try {
    f.setPrepare(() => `ticket-${++prepares}`);
    f.setReview(() => {
      reviews++;
      if (reviews === 1) return new Promise(resolve => { releaseOldReview = resolve; });
      if (reviews === 2) return new Promise(resolve => { releaseNewReview = resolve; });
      return 'unexpected';
    });
    f.setCancel(() => false);
    S.chat = {
      messages: [{ role: 'system', content: '  OLD-SESSION-SUMMARY  ', done: true }],
      busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null,
    };
    chat.onInput({ target: { id: 'chat-in', value: 'local draft stays' } });
    actions['chat-local']();
    await actions['chat-summary-byok']({ dataset: { i: '0' } });
    f.type('  OLD-SESSION-ONLY  ');
    f.button.click();
    await f.settle();
    await f.settle();
    assert.deepEqual(f.seen.slice(-3), [
      ['byok_get_turn_version', undefined],
      ['byok_prepare_turn', { keyRef: f.profile.keyRef, text: '  OLD-SESSION-ONLY  ', expectedVersion: 'opaque-version-1' }],
      ['byok_review_turn', { id: 'ticket-1' }],
    ]);

    actions['chat-local']();
    await f.settle();
    assert.deepEqual(f.seen.at(-1), ['byok_cancel_turn', { id: 'ticket-1' }]);
    clearChat();
    S.chat = {
      messages: [{ role: 'system', content: '  NEW-SESSION-SUMMARY  ', done: true }],
      busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null,
    };
    chat.onInput({ target: { id: 'chat-in', value: 'new local draft' } });

    const beforePreview = f.seen.length;
    await actions['chat-summary-byok']({ dataset: { i: '0' } });
    assert.deepEqual(f.seen.slice(beforePreview).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
    assert.equal(f.box.value, '  NEW-SESSION-SUMMARY  ');
    assert.equal(f.html.includes('OLD-SESSION-ONLY'), false);
    assert.equal(f.html.includes('OLD-SESSION-SUMMARY'), false);

    f.button.click();
    await f.settle();
    await f.settle();
    assert.deepEqual(f.seen.slice(-3), [
      ['byok_get_turn_version', undefined],
      ['byok_prepare_turn', { keyRef: f.profile.keyRef, text: '  NEW-SESSION-SUMMARY  ', expectedVersion: 'opaque-version-2' }],
      ['byok_review_turn', { id: 'ticket-2' }],
    ]);
    releaseOldReview('OLD-SESSION-LATE-REPLY');
    await f.settle();
    await f.settle();
    assert.equal(f.html.includes('OLD-SESSION-LATE-REPLY'), false);
    assert.equal(f.box.value, '  NEW-SESSION-SUMMARY  ');
    releaseNewReview('NEW-SESSION-REPLY');
    await f.settle();
    await f.settle();
    assert.equal(f.html.includes('NEW-SESSION-REPLY'), true);
    assert.equal(f.html.includes('OLD-SESSION-LATE-REPLY'), false);
    assert.equal(f.seen.filter(([cmd]) => cmd === 'byok_cancel_turn').length, 1);
    assert.deepEqual(f.seen.filter(([cmd]) => cmd === 'byok_review_turn').map(([, req]) => req.id), ['ticket-1', 'ticket-2']);
    assert.equal(f.seen.some(([cmd]) => cmd === 'chat_send'), false);
    assert.equal(chat.draftText(), 'new local draft');
  } finally {
    actions['chat-local']();
    chat.destroy();
    f.restore();
  }
});

test('actively edited summary reaches confirmation as the visible textarea text with normalized CRLF and intact Unicode', async () => {
  reset();
  chat.destroy();
  S.instance = { state: 'stopped' };
  const view = fakeEl(), original = document.querySelector, invoke = window.__TAURI__.core.invoke;
  const profile = { keyRef: 'ref-edit-bytes', baseUrl: 'https://example.invalid/v1', model: 'M' };
  const seen = [];
  let html, box, button;
  const settle = () => new Promise(resolve => setImmediate(resolve));
  class BrowserTextarea extends EventTarget {
    #value = '';
    get value() { return this.#value; }
    set value(v) { this.#value = String(v).replace(/\r\n?/g, '\n'); }
  }
  Object.defineProperty(view, 'innerHTML', {
    get: () => html,
    set(value) {
      html = value;
      box = value.includes('id="byok-text"') ? new BrowserTextarea() : null;
      button = value.includes('id="byok-review"') ? new EventTarget() : null;
      if (button) button.click = () => button.dispatchEvent(new Event('click'));
    },
  });
  document.querySelector = sel => ({ '[data-view=chat]': view, '#byok-text': box, '#byok-review': button })[sel] || null;
  window.__TAURI__.core.invoke = async (cmd, args) => {
    seen.push([cmd, args?.req]);
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
    if (cmd === 'byok_get_turn_version') return nextOpaqueVersion(args);
    if (cmd === 'byok_prepare_turn') { checkConditionalPrepare(args); return 'ticket-edit-bytes'; }
    if (cmd === 'byok_review_turn') { checkReviewEnvelope(args); return 'edit-bytes reply'; }
    if (cmd === 'byok_cancel_turn') return false;
    return invoke(cmd, args);
  };
  const selected = '  \t原始摘要 e\u0301𠮷😼\r\n第二行 a\u0308\r尾空格  ';
  const visibleInitial = selected.replace(/\r\n?/g, '\n');
  const appendedRaw = '\r\n追加组合 a\u0308 非BMP𠮷😼\r\n末行  \n  ';
  const visibleEdited = visibleInitial + appendedRaw.replace(/\r\n?/g, '\n');
  try {
    S.chat = {
      messages: [{ role: 'system', content: selected, done: true }],
      busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null,
    };
    chat.onInput({ target: { id: 'chat-in', value: 'local draft stays' } });
    actions['chat-local']();
    chat.render();
    await actions['chat-summary-byok']({ dataset: { i: '0' } });
    assert.equal(box.value, visibleInitial, 'textarea display normalizes selected CRLF/CR to LF');
    assert.notEqual(box.value, selected);
    box.value = box.value + appendedRaw;
    assert.equal(box.value, visibleEdited, 'active edit exposes the normalized visible textarea text');
    assert.notEqual(box.value, visibleInitial + appendedRaw);
    box.dispatchEvent(new Event('input'));
    assert.equal(seen.some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
    button.click();
    await settle();
    await settle();
    const prepare = seen.find(([cmd]) => cmd === 'byok_prepare_turn');
    assert.ok(prepare, 'Review must call byok_prepare_turn');
    assert.equal(prepare[1].keyRef, profile.keyRef);
    assert.equal(prepare[1].text, visibleEdited, 'confirmation text is the visible textarea text');
    assert.equal(Buffer.from(prepare[1].text, 'utf8').equals(Buffer.from(visibleEdited, 'utf8')), true);
    assert.equal(prepare[1].text.includes('\r'), false, 'no CR remains in edited text');
    assert.equal(prepare[1].text.startsWith('  \t'), true, 'leading whitespace preserved');
    assert.equal(prepare[1].text.endsWith('\n  '), true, 'trailing newline and spaces preserved');
    assert.equal(prepare[1].text.includes('e\u0301'), true, 'combining acute stays decomposed');
    assert.equal(prepare[1].text.includes('a\u0308'), true, 'combining diaeresis stays decomposed');
    assert.equal(prepare[1].text.includes('\u00e9'), false);
    assert.equal(prepare[1].text.includes('\u00e4'), false);
    assert.equal(prepare[1].text.includes('𠮷'), true, 'non-BMP CJK preserved');
    assert.equal(prepare[1].text.includes('😼'), true, 'non-BMP emoji preserved');
    assert.deepEqual(seen.slice(-3), [
      ['byok_get_turn_version', undefined],
      ['byok_prepare_turn', { keyRef: profile.keyRef, text: visibleEdited, expectedVersion: 'opaque-version-1' }],
      ['byok_review_turn', { id: 'ticket-edit-bytes' }],
    ]);
    assert.match(html, /edit-bytes reply/);
    assert.equal(seen.some(([cmd]) => cmd === 'chat_send'), false);
    assert.equal(chat.draftText(), 'local draft stays');
  } finally {
    chat.destroy();
    window.__TAURI__.core.invoke = invoke;
    document.querySelector = original;
  }
});

test('a cancelled or replaced local summary cannot fill a new session, overwrite an edited draft, or enter BYOK preview', async () => {
  reset();
  chat.destroy();
  S.instance = {
    state: 'running', name: 'M', alias: 'm', file: 'm.gguf', pid: 1, started_ms: 1, ctx: 2048,
  };
  const settle = () => new Promise(resolve => setImmediate(resolve));
  const oldMessages = [
    { role: 'user', content: 'OLD-ORIGINAL-USER', done: true },
    { role: 'assistant', content: 'OLD-ORIGINAL-ANSWER', done: true },
    { role: 'user', content: 'OLD-RECENT-USER', done: true },
    { role: 'assistant', content: 'OLD-RECENT-ASSISTANT', done: true, stats: { total_tokens: 120 } },
  ];
  const newSessionMessage = { role: 'user', content: 'NEW-SESSION-USER-MARKER', done: true };
  try {
    // Active cancel while a local summary stream is pending; edit the draft and deliver a late summary.
    S.chat = {
      messages: oldMessages,
      busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null,
    };
    const oldOriginal = S.chat.messages;
    const oldOriginalJson = JSON.stringify(oldOriginal);
    chat.onInput({ target: { id: 'chat-in', value: 'DRAFT-DURING-SUMMARY' } });
    chatBehavior = () => 'summary-late-1';
    const pending = chat.summarize();
    await settle();
    chat.onInput({ target: { id: 'chat-in', value: 'EDITED-DRAFT-AFTER-CANCEL-MARKER' } });
    assert.equal(chat.draftText(), 'EDITED-DRAFT-AFTER-CANCEL-MARKER');
    chat.stopChat();
    emit({ id: 'summary-late-1', delta: 'LATE-SUMMARY-CANCEL-MARKER', done: false });
    emit({ id: 'summary-late-1', delta: '', done: true });
    await pending;
    assert.equal(S.chat.messages, oldOriginal, 'cancelled late summary must not replace old messages');
    assert.equal(JSON.stringify(S.chat.messages), oldOriginalJson);
    assert.equal(JSON.stringify(S.chat.messages).includes('LATE-SUMMARY-CANCEL-MARKER'), false);
    assert.equal(S.chat.messages.some(m => m.role === 'system'), false);
    assert.equal(S.chat.summaryError, null);
    assert.equal(chat.draftText(), 'EDITED-DRAFT-AFTER-CANCEL-MARKER');
    assert.equal(S.chat.busy, false);
    assert.ok(calls.some(([name, req]) => name === 'chat_cancel' && req?.id === 'summary-late-1'));
    const beforePreview = calls.length;
    await actions['chat-summary-byok']({ dataset: { i: '0' } });
    assert.equal(calls.slice(beforePreview).some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);

    // Switch to a new session while another summary stream is pending; late old summary events must not touch it.
    reset();
    S.instance = {
      state: 'running', name: 'M', alias: 'm', file: 'm.gguf', pid: 1, started_ms: 1, ctx: 2048,
    };
    S.chat = {
      messages: oldMessages.map(m => ({ ...m })),
      busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null,
    };
    const oldSessionMessages = S.chat.messages;
    const oldSessionJson = JSON.stringify(oldSessionMessages);
    chat.onInput({ target: { id: 'chat-in', value: 'OLD-SESSION-DRAFT' } });
    chatBehavior = () => 'summary-late-2';
    const pendingSwitch = chat.summarize();
    await settle();
    clearChat();
    S.chat.messages = [newSessionMessage];
    chat.onInput({ target: { id: 'chat-in', value: 'NEW-SESSION-DRAFT-MARKER' } });
    emit({ id: 'summary-late-2', delta: 'LATE-SUMMARY-SESSION-MARKER', done: false });
    emit({ id: 'summary-late-2', delta: '', done: true });
    await pendingSwitch;
    assert.equal(JSON.stringify(oldSessionMessages), oldSessionJson);
    assert.equal(JSON.stringify(S.chat.messages).includes('LATE-SUMMARY-SESSION-MARKER'), false);
    assert.equal(S.chat.messages.length, 1);
    assert.equal(S.chat.messages[0], newSessionMessage);
    assert.equal(S.chat.messages.some(m => m.role === 'system'), false);
    assert.equal(S.chat.summaryError ?? null, null);
    assert.equal(chat.draftText(), 'NEW-SESSION-DRAFT-MARKER');
    assert.equal(S.chat.busy, false);
    assert.ok(calls.some(([name, req]) => name === 'chat_cancel' && req?.id === 'summary-late-2'));
    const beforePreview2 = calls.length;
    await actions['chat-summary-byok']({ dataset: { i: '0' } });
    assert.equal(calls.slice(beforePreview2).some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
    assert.equal(JSON.stringify(calls).includes('NEW-SESSION-DRAFT-MARKER'), false);
  } finally {
    chatBehavior = null;
    clearChat();
    chat.destroy();
  }
});

test('cancelling a summary before chat_send returns its id preserves the edited draft and never triggers BYOK preview', async () => {
  reset();
  chat.destroy();
  S.instance = {
    state: 'running', name: 'M', alias: 'm', file: 'm.gguf', pid: 1, started_ms: 1, ctx: 2048,
  };
  const settle = () => new Promise(resolve => setImmediate(resolve));
  const original = [
    { role: 'user', content: 'PRE-ID-ORIGINAL-USER', done: true },
    { role: 'assistant', content: 'PRE-ID-ORIGINAL-ANSWER', done: true },
    { role: 'user', content: 'PRE-ID-RECENT-USER', done: true },
    { role: 'assistant', content: 'PRE-ID-RECENT-ASSISTANT', done: true, stats: { total_tokens: 120 } },
  ];
  let resolveSummaryId;
  try {
    S.chat = {
      messages: original,
      busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null,
    };
    const originalJson = JSON.stringify(original);
    chat.onInput({ target: { id: 'chat-in', value: 'DRAFT-BEFORE-ID' } });
    chatBehavior = () => new Promise(resolve => { resolveSummaryId = resolve; });
    const pendingSummary = actions['chat-compact']();
    await settle();
    assert.ok(calls.some(([name, req]) => name === 'chat_send' && req?.summary_tokens === 256), 'summary request reached bridge');
    assert.equal(S.chat.busy, true);
    assert.ok(S.chat.summary, 'summary job is pending before its id arrives');
    // Cancel through the same action the Stop button uses while the summary id has not arrived.
    actions['chat-stop']();
    assert.equal(S.chat.busy, true, 'pre-id cancel waits for the id before busy clears');
    assert.equal(calls.some(([name]) => name === 'chat_cancel'), false, 'no id yet: cancel command cannot be sent until id arrives');
    chat.onInput({ target: { id: 'chat-in', value: 'EDITED-DRAFT-WHILE-ID-PENDING-MARKER' } });
    assert.equal(chat.draftText(), 'EDITED-DRAFT-WHILE-ID-PENDING-MARKER');
    resolveSummaryId('summary-preid-1');
    await pendingSummary;
    assert.equal(S.chat.busy, false);
    assert.equal(S.chat.summary, null);
    assert.equal(JSON.stringify(S.chat.messages), originalJson);
    assert.equal(S.chat.messages.some(m => m.role === 'system'), false);
    assert.equal(S.chat.summaryError ?? null, null);
    assert.equal(chat.draftText(), 'EDITED-DRAFT-WHILE-ID-PENDING-MARKER');
    assert.deepEqual(calls.find(([name]) => name === 'chat_cancel'), ['chat_cancel', { id: 'summary-preid-1' }]);
    // Late summary stream events after the late id/cancel must be dropped, not committed or previewed.
    emit({ id: 'summary-preid-1', delta: 'LATE-PREID-SUMMARY-MARKER', done: false });
    emit({ id: 'summary-preid-1', delta: '', done: true });
    await settle();
    assert.equal(JSON.stringify(S.chat.messages).includes('LATE-PREID-SUMMARY-MARKER'), false);
    assert.equal(JSON.stringify(S.chat.messages), originalJson);
    assert.equal(chat.draftText(), 'EDITED-DRAFT-WHILE-ID-PENDING-MARKER');
    assert.equal(calls.some(([name]) => name === 'byok_prepare_turn' || name === 'byok_review_turn'), false);
    assert.equal(calls.some(([name]) => name === 'byok_get' || name === 'byok_check_target'), false);
  } finally {
    chatBehavior = null;
    clearChat();
    chat.destroy();
  }
});

// --- Synthetic refused-send recovery regression (independent append-only net increment) ---
const planR34Settle = () => new Promise(resolve => setImmediate(resolve));

async function planR34WaitFor(check, label, maxTurns = 120) {
  for (let i = 0; i < maxTurns; i++) {
    if (check()) return;
    await planR34Settle();
  }
  assert.fail(`bounded wait timed out: ${label}`);
}

let planR34FreshChatCache = null;
async function planR34FreshChat() {
  if (!planR34FreshChatCache) {
    const url = pathToFileURL(path.join(dir, 'screens/chat.js')).href + `?plan-r34-recovery=${Date.now()}`;
    planR34FreshChatCache = await import(url);
  }
  return planR34FreshChatCache;
}

function planR34DecodeHtml(value) {
  return String(value || '')
    .replace(/&lt;/g, '<').replace(/&gt;/g, '>')
    .replace(/&quot;/g, '"').replace(/&#39;/g, "'").replace(/&amp;/g, '&');
}

function planR34ParseInputNode(html) {
  const found = String(html || '').match(/<textarea\b[^>]*\bid=["']chat-in["'][^>]*>([\s\S]*?)<\/textarea>/i);
  return {
    id: 'chat-in', value: planR34DecodeHtml(found ? found[1] : ''),
    focusCalls: 0, blurCalls: 0,
    focus() { this.focusCalls += 1; },
    blur() { this.blurCalls += 1; },
  };
}

function planR34View() {
  const originalQuery = document.querySelector;
  const originalQueryAll = document.querySelectorAll;
  let viewHtml = '';
  let writes = 0;
  let currentInput = planR34ParseInputNode('');
  const list = {
    id: 'chat-list', scrollTop: 0, scrollHeight: 0, clientHeight: 0,
    querySelectorAll: () => [], lastElementChild: null,
  };
  const send = {
    id: 'chat-send', dataset: { action: 'chat-send' }, disabled: false, attrs: {},
    setAttribute(k, v) { this.attrs[k] = String(v); },
    removeAttribute(k) { delete this.attrs[k]; },
  };
  const suggestions = [0, 1, 2].map(() => ({ dataset: { action: 'chat-suggest' }, disabled: false }));
  const area = { id: 'chat-attach-area', innerHTML: '' };
  const space = {
    id: 'chat-space', innerHTML: '',
    querySelector: () => null, querySelectorAll: () => [],
  };
  const card = { classList: { add() {}, remove() {} }, querySelector: () => null };
  const view = {
    hidden: false, dataset: {}, children: [], offsetWidth: 0,
    classList: { add() {}, remove() {}, contains: () => false },
    style: { setProperty() {} },
    append() {}, remove() {},
    animate: () => ({ finished: Promise.resolve() }),
    addEventListener() {},
    setAttribute() {}, getAttribute: () => null,
    contains: () => true, closest: () => null,
  };
  Object.defineProperty(view, 'innerHTML', {
    configurable: true,
    get() { return viewHtml; },
    set(value) {
      writes += 1;
      viewHtml = String(value);
      currentInput = planR34ParseInputNode(viewHtml);
    },
  });
  const lookup = sel => sel === '[data-view=chat]' ? view
    : sel === '#chat-in' ? currentInput
    : sel === '#chat-list' ? list
    : sel === '#chat-send' ? send
    : sel === '#chat-attach-area' ? area
    : sel === '#chat-space' ? space
    : sel === '.chat-card' ? card
    : null;
  view.querySelector = sel => sel === '#chat-in' ? currentInput
    : sel === '#chat-list' ? list
    : sel === '#chat-send' ? send
    : sel === '#chat-attach-area' ? area
    : sel === '#chat-space' ? space
    : sel === '.chat-card' ? card
    : null;
  view.querySelectorAll = sel => sel === '[data-action="chat-suggest"]' ? suggestions : [];
  document.querySelector = lookup;
  document.querySelectorAll = sel => sel === '[data-action="chat-suggest"]' ? suggestions : [];
  return {
    view, list, send, suggestions, area, space, card,
    get input() { return currentInput; },
    writes: () => writes,
    restore() {
      document.querySelector = originalQuery;
      document.querySelectorAll = originalQueryAll;
    },
  };
}

function planR34SendCount() {
  return calls.filter(([name]) => name === 'chat_send').length;
}

function planR34CancelCount() {
  return calls.filter(([name]) => name === 'chat_cancel').length;
}

function planR34Refusal() {
  return {
    code: 'chat_vision_required',
    params: {},
    next: [{ key: 'act.retry', action: 'retry' }],
  };
}

function planR34RefusalJson() {
  return JSON.stringify(planR34Refusal());
}

function planR34RefusalEvent(id) {
  return { id, delta: '', done: true, error: planR34Refusal() };
}

function planR34GenericFailureEvent(id) {
  return {
    id, delta: '', done: true,
    error: { code: 'chat_gateway_down', params: {}, next: [{ key: 'act.retry', action: 'retry' }] },
  };
}

function planR34ReadyText(name, text) {
  return {
    name,
    type: 'text/plain',
    size: text.length,
    lastModified: 1,
    slice() {
      return { text() { return Promise.resolve(text); } };
    },
  };
}

async function planR34Setup() {
  const fresh = await planR34FreshChat();
  const ui = planR34View();
  chatBehavior = null;
  S.instance = {
    state: 'running', name: 'Alpha', alias: 'alpha', file: 'a.gguf', pid: 1, started_ms: 1, ctx: 4096,
  };
  S.chat = {
    messages: [], busy: false, id: null, stats: null, early: [], attachments: [],
    caps: null, attachError: null, error: null,
  };
  fresh.clearChat();
  calls.length = 0;
  fresh.actions['chat-local']();
  calls.length = 0;
  return { fresh, ui };
}

function planR34Type(fresh, ui, value, extra = {}) {
  ui.input.value = value;
  const event = { target: { id: 'chat-in', value } };
  if (extra.inputType) event.inputType = extra.inputType;
  fresh.onInput(event);
  assert.equal(fresh.draftText(), value, 'synthetic input event updates the draft');
}

async function planR34Cleanup(fresh, ui, state, originalError) {
  try { if (state?.rejectChat) state.rejectChat(planR34RefusalJson()); } catch {}
  if (state?.pending) {
    for (let i = 0; i < 40 && !state.settled; i++) await planR34Settle();
  }
  try {
    const liveId = S.chat?.id;
    if (liveId) emit({ id: liveId, delta: '', done: true });
  } catch {}
  try { chatBehavior = null; } catch {}
  try { fresh.clearChat(); } catch {}
  for (let i = 0; i < 4; i++) await planR34Settle();
  try { ui.restore(); } catch {}
  if (state?.pending && !state.settled && originalError === null) {
    throw new Error('bounded wait timed out: refused-send recovery cleanup');
  }
}

async function planR34RunCommandCase(options) {
  const { fresh, ui } = await planR34Setup();
  const originalText = options.originalText || 'R34-COMMAND-ORIGINAL-MARKER';
  const state = { settled: false, pending: null, rejectChat: null };
  let originalError = null;
  try {
    if (options.beforeSend) await options.beforeSend(fresh, ui);
    planR34Type(fresh, ui, originalText);
    chatBehavior = () => new Promise((_, reject) => { state.rejectChat = reject; });
    const pending = fresh.actions['chat-send'](ui.send);
    state.pending = pending;
    pending.then(() => { state.settled = true; }, () => { state.settled = true; });
    await planR34WaitFor(
      () => planR34SendCount() === 1 && typeof state.rejectChat === 'function' && fresh.draftText() === '' && ui.input.value === '',
      'ordinary send cleared the composer before command refusal',
    );
    if (options.whilePending) await options.whilePending(fresh, ui, state);
    state.rejectChat(planR34RefusalJson());
    await state.pending;
    for (let i = 0; i < 6; i++) await planR34Settle();
    await options.expect(fresh, ui, originalText);
    assert.equal(planR34SendCount(), options.expectedSends ?? 1, 'rejected send sends exactly once');
    assert.equal(planR34CancelCount(), 0, 'command refusal does not cancel a request');
    await planR34Settle();
    assert.equal(planR34SendCount(), options.expectedSends ?? 1, 'recovery does not send again');
  } catch (error) {
    originalError = error;
    throw error;
  } finally {
    await planR34Cleanup(fresh, ui, state, originalError);
  }
}

async function planR34RunLateEventCase(options) {
  const { fresh, ui } = await planR34Setup();
  const originalText = options.originalText || 'R34-EVENT-ORIGINAL-MARKER';
  const state = { settled: false, pending: null };
  let originalError = null;
  try {
    if (options.beforeSend) await options.beforeSend(fresh, ui);
    planR34Type(fresh, ui, originalText);
    chatBehavior = () => 'r34-event-1';
    const pending = fresh.actions['chat-send'](ui.send);
    state.pending = pending;
    pending.then(() => { state.settled = true; }, () => { state.settled = true; });
    await planR34WaitFor(
      () => planR34SendCount() === 1 && S.chat.id === 'r34-event-1' && fresh.draftText() === '' && ui.input.value === '',
      'ordinary send cleared the composer before event refusal',
    );
    await pending;
    for (let i = 0; i < 4; i++) await planR34Settle();
    if (options.afterSendBeforeEvent) await options.afterSendBeforeEvent(fresh, ui, state);
    emit(planR34RefusalEvent('r34-event-1'));
    fresh.update('chat');
    for (let i = 0; i < 8; i++) await planR34Settle();
    await options.expect(fresh, ui, originalText);
    assert.equal(planR34SendCount(), 1, 'event refusal has one original send only');
    assert.equal(planR34CancelCount(), 0, 'refused event refusal does not cancel');
    await planR34Settle();
    assert.equal(planR34SendCount(), 1, 'event refusal recovery does not send again');
  } catch (error) {
    originalError = error;
    throw error;
  } finally {
    await planR34Cleanup(fresh, ui, state, originalError);
  }
}

async function planR34AddCompleteAttachment(fresh, name, text) {
  fresh.onChange({ target: { id: 'chat-file', files: [planR34ReadyText(name, text)], value: '' } });
  await planR34WaitFor(() => S.chat.attachments.length === 1, 'synthetic attachment read completes');
  return S.chat.attachments.slice();
}

function planR34SameValue(left, right) {
  return JSON.stringify(left) === JSON.stringify(right);
}

function planR34AttachmentSnapshot(list) {
  return (list || []).map(a => ({
    kind: a?.kind, name: a?.name, size: a?.size, mime: a?.mime, text: a?.text, url: a?.url,
  }));
}

function planR34BodySnapshot() {
  return S.chat.messages.map(m => ({ role: m.role, content: m.content }));
}

function planR34MessageAttachmentsSnapshot() {
  return S.chat.messages.map(m => planR34AttachmentSnapshot(m.attachments));
}

// P2: independent synthetic expectations, fixed before any page operation and never derived from the
// live page objects (a same-source object could itself be mutated in place).
const PLAN_R34_HISTORICAL_BODY = 'R34-HISTORICAL-ORIGINAL-MARKER';
const PLAN_R34_HISTORICAL_ATTACH_TEXT = 'R34-HISTORICAL-ATTACHMENT-MARKER';
const PLAN_R34_CURRENT_ATTACH_TEXT = 'R34-CURRENT-ATTACHMENT-MARKER';
const PLAN_R34_EXAMPLE_BODY = 'R34-EXAMPLE-TEXT-MARKER';
const PLAN_R34_EXAMPLE_ATTACH_TEXT = 'R34-EXAMPLE-ATTACHMENT-MARKER';
const PLAN_R34_HISTORICAL_ATTACH = {
  kind: 'text', name: 'r34-historical-attachment.txt', size: PLAN_R34_HISTORICAL_ATTACH_TEXT.length,
  mime: 'text/plain', text: PLAN_R34_HISTORICAL_ATTACH_TEXT,
};
const PLAN_R34_CURRENT_ATTACH = {
  kind: 'text', name: 'r34-current-attachment.txt', size: PLAN_R34_CURRENT_ATTACH_TEXT.length,
  mime: 'text/plain', text: PLAN_R34_CURRENT_ATTACH_TEXT,
};
const PLAN_R34_EXAMPLE_ATTACH = {
  kind: 'text', name: 'r34-example-attachment.txt', size: PLAN_R34_EXAMPLE_ATTACH_TEXT.length,
  mime: 'text/plain', text: PLAN_R34_EXAMPLE_ATTACH_TEXT,
};

// Independent expected bridge copies: exact message count, order, role, body, attachment count and all fields.
const R34T_RETRY_WIRE_MESSAGES = [{
  role: 'user', content: PLAN_R34_HISTORICAL_BODY, attachments: [PLAN_R34_HISTORICAL_ATTACH],
}];
const R34T_EXAMPLE_WIRE_MESSAGES = [{
  role: 'user', content: PLAN_R34_EXAMPLE_BODY, attachments: [PLAN_R34_EXAMPLE_ATTACH],
}];

function planR34CanonicalValue(value) {
  if (Array.isArray(value)) return value.map(planR34CanonicalValue);
  if (value && typeof value === 'object') {
    const out = {};
    for (const key of Object.keys(value).sort()) out[key] = planR34CanonicalValue(value[key]);
    return out;
  }
  return value;
}

function planR34WireMessagesExact(actual, expected) {
  return JSON.stringify(planR34CanonicalValue(actual)) === JSON.stringify(planR34CanonicalValue(expected));
}

function planR34CleanupStateOk(fresh) {
  return planR34SameValue(fresh.draftText(), '') &&
    S.chat.messages.length === 0 &&
    (S.chat.attachments || []).length === 0 &&
    fresh.refusalRecoveryChat() === null;
}

async function planR34RunHistoricalRetry(mode, currentText, hasAttachment) {
  const { fresh, ui } = await planR34Setup();
  let state = null;
  let originalError = null;
  try {
    const historicalAttachments = await planR34AddCompleteAttachment(
      fresh, 'r34-historical-attachment.txt', 'R34-HISTORICAL-ATTACHMENT-MARKER',
    );
    assert.equal(historicalAttachments.length, 1);
    planR34Type(fresh, ui, 'R34-HISTORICAL-ORIGINAL-MARKER');
    chatBehavior = () => 'r34-historical-failed-1';
    const initial = fresh.actions['chat-send'](ui.send);
    state = { settled: false, pending: initial };
    initial.then(() => { state.settled = true; }, () => { state.settled = true; });
    await planR34WaitFor(
      () => planR34SendCount() === 1 && S.chat.id === 'r34-historical-failed-1',
      'historical failed turn accepted with id',
    );
    await initial;
    for (let i = 0; i < 4; i++) await planR34Settle();
    emit(planR34GenericFailureEvent('r34-historical-failed-1'));
    fresh.update('chat');
    for (let i = 0; i < 8; i++) await planR34Settle();
    assert.equal(S.chat.busy, false, 'historical turn is failed and idle');
    assert.equal(S.chat.error?.code, 'chat_gateway_down');
    assert.equal(S.chat.messages.at(-1).failed, true);
    assert.equal(S.chat.messages.at(-2).refused === true, false, 'historical turn remains retryable');
    assert.equal(planR34SendCount(), 1);

    if (currentText === '') {
      planR34Type(fresh, ui, 'R34-CURRENT-EDIT-BEFORE-CLEAR');
      planR34Type(fresh, ui, '', { inputType: 'deleteContentBackward' });
    } else {
      planR34Type(fresh, ui, currentText);
    }
    let savedAttachments = [];
    if (hasAttachment) savedAttachments = await planR34AddCompleteAttachment(
      fresh, 'r34-current-attachment.txt', 'R34-CURRENT-ATTACHMENT-MARKER',
    );
    const draftBeforeRetry = fresh.draftText();
    const visibleBeforeRetry = ui.input.value;
    const bodyBeforeRetry = planR34BodySnapshot();
    const messageAttachmentsBeforeRetry = planR34MessageAttachmentsSnapshot();
    const stagedBeforeRetry = planR34AttachmentSnapshot(S.chat.attachments);
    assert.ok(planR34SameValue(draftBeforeRetry, currentText), 'historical retry: draft before retry');
    assert.ok(planR34SameValue(visibleBeforeRetry, currentText), 'historical retry: visible input before retry');
    assert.ok(planR34SameValue(stagedBeforeRetry, [PLAN_R34_CURRENT_ATTACH]), 'R34-TGT-RETRY-STAGED-BEFORE');
    assert.ok(planR34SameValue(bodyBeforeRetry, [
      { role: 'user', content: PLAN_R34_HISTORICAL_BODY },
      { role: 'assistant', content: '' },
    ]), 'R34-TGT-RETRY-BODY-BEFORE');
    assert.ok(planR34SameValue(messageAttachmentsBeforeRetry, [
      [PLAN_R34_HISTORICAL_ATTACH],
      [],
    ]), 'R34-TGT-RETRY-MSGATT-BEFORE');
    if (currentText === '') {
      assert.ok(planR34SameValue(draftBeforeRetry, '') && planR34SameValue(visibleBeforeRetry, ''),
        `${mode}: explicit clear leaves empty draft before retry`);
    }

    if (mode === 'command') {
      let rejectRetry = null;
      chatBehavior = () => new Promise((_, reject) => { rejectRetry = reject; });
      const retryPending = fresh.actions['chat-retry']();
      state = { settled: false, pending: retryPending, rejectChat: null };
      retryPending.then(() => { state.settled = true; }, () => { state.settled = true; });
      await planR34WaitFor(
        () => planR34SendCount() === 2 && typeof rejectRetry === 'function',
        'historical retry command reached the bridge',
      );
      state.rejectChat = rejectRetry;
      rejectRetry(planR34RefusalJson());
      await retryPending;
    } else {
      chatBehavior = () => 'r34-historical-retry-1';
      const retryPending = fresh.actions['chat-retry']();
      state = { settled: false, pending: retryPending };
      retryPending.then(() => { state.settled = true; }, () => { state.settled = true; });
      await planR34WaitFor(
        () => planR34SendCount() === 2 && S.chat.id === 'r34-historical-retry-1',
        'historical retry accepted with id',
      );
      await retryPending;
      for (let i = 0; i < 4; i++) await planR34Settle();
      emit(planR34RefusalEvent('r34-historical-retry-1'));
      fresh.update('chat');
    }
    for (let i = 0; i < 8; i++) await planR34Settle();
    assert.ok(planR34SameValue(fresh.draftText(), draftBeforeRetry), 'R34-TGT-RETRY-DRAFT-AFTER');
    assert.ok(planR34SameValue(ui.input.value, visibleBeforeRetry), 'R34-TGT-RETRY-INPUT-AFTER');
    assert.ok(planR34SameValue(planR34AttachmentSnapshot(S.chat.attachments), stagedBeforeRetry), 'R34-TGT-RETRY-STAGED-AFTER');
    assert.ok(planR34SameValue(planR34BodySnapshot(), bodyBeforeRetry), 'R34-TGT-RETRY-BODY-AFTER');
    assert.ok(planR34SameValue(planR34MessageAttachmentsSnapshot(), messageAttachmentsBeforeRetry), 'R34-TGT-RETRY-MSGATT-AFTER');
    // P2: the retry refusal must actually mark the retried user turn as refused (a missing mark must fail here).
    assert.equal(S.chat.messages.at(-2)?.refused, true, 'R34-TGT-RETRY-REFUSED-MARK');
    // P2: each bridge copy must match the independent expected request exactly: count, order, role, body,
    // attachment count and all fields; no smuggled current draft or current attachment can pass.
    const retrySends = calls.filter(([name]) => name === 'chat_send').map(([, req]) => req);
    assert.equal(retrySends.length, 2, 'R34-TGT-RETRY-WIRE-COUNT');
    assert.ok(retrySends.length === 2 &&
      planR34WireMessagesExact(retrySends[0].messages, R34T_RETRY_WIRE_MESSAGES), 'R34-TGT-RETRY-WIRE-FIRST');
    assert.ok(retrySends.length === 2 &&
      planR34WireMessagesExact(retrySends[1].messages, R34T_RETRY_WIRE_MESSAGES), 'R34-TGT-RETRY-WIRE-SECOND');
    assert.equal(S.chat.busy, false, `${mode}: retry refusal releases busy`);
    assert.equal(planR34SendCount(), 2, `${mode}: one historical send plus one retry only`);
    assert.equal(planR34CancelCount(), 0, `${mode}: refusal retry does not cancel`);
    await planR34Settle();
    assert.equal(planR34SendCount(), 2, `${mode}: retry refusal triggers no automatic resend`);
  } catch (error) {
    originalError = error;
    throw error;
  } finally {
    await planR34Cleanup(fresh, ui, state, originalError);
    if (originalError === null) {
      assert.ok(planR34CleanupStateOk(fresh), 'historical retry: shared cleanup clears draft, messages, attachments and recovery');
    }
  }
}

async function planR34RunExampleCase(mode) {
  const { fresh, ui } = await planR34Setup();
  const state = { settled: false, pending: null, rejectChat: null };
  let originalError = null;
  let beforeRefusal = null;
  try {
    assert.equal(typeof fresh.refusalRecoveryChat, 'function', 'main #658 exports refusalRecoveryChat');
    planR34Type(fresh, ui, 'R34-CURRENT-DRAFT-MARKER');
    const exampleAttachments = await planR34AddCompleteAttachment(
      fresh, 'r34-example-attachment.txt', 'R34-EXAMPLE-ATTACHMENT-MARKER',
    );
    assert.equal(exampleAttachments.length, 1);
    if (mode === 'command') {
      chatBehavior = () => new Promise((_, reject) => { state.rejectChat = reject; });
      const pending = fresh.actions['chat-suggest']({ dataset: { text: 'R34-EXAMPLE-TEXT-MARKER' } });
      state.pending = pending;
      pending.then(() => { state.settled = true; }, () => { state.settled = true; });
      await planR34WaitFor(
        () => planR34SendCount() === 1 && typeof state.rejectChat === 'function',
        'example shortcut command reached the bridge',
      );
      beforeRefusal = {
        draft: fresh.draftText(),
        visible: ui.input.value,
        staged: planR34AttachmentSnapshot(S.chat.attachments),
        body: planR34BodySnapshot(),
        messageAttachments: planR34MessageAttachmentsSnapshot(),
      };
      assert.ok(planR34SameValue(beforeRefusal.draft, 'R34-CURRENT-DRAFT-MARKER'), 'shortcut must not clear current draft');
      assert.equal(fresh.refusalRecoveryChat(), null, 'example shortcut never records recovery');
      state.rejectChat(planR34RefusalJson());
      await pending;
    } else {
      chatBehavior = () => 'r34-example-event-1';
      const pending = fresh.actions['chat-suggest']({ dataset: { text: 'R34-EXAMPLE-TEXT-MARKER' } });
      state.pending = pending;
      pending.then(() => { state.settled = true; }, () => { state.settled = true; });
      await planR34WaitFor(
        () => planR34SendCount() === 1 && S.chat.id === 'r34-example-event-1',
        'example shortcut accepted with id',
      );
      await pending;
      for (let i = 0; i < 4; i++) await planR34Settle();
      assert.equal(fresh.refusalRecoveryChat(), null, 'example shortcut never records recovery');
      beforeRefusal = {
        draft: fresh.draftText(),
        visible: ui.input.value,
        staged: planR34AttachmentSnapshot(S.chat.attachments),
        body: planR34BodySnapshot(),
        messageAttachments: planR34MessageAttachmentsSnapshot(),
      };
      emit(planR34RefusalEvent('r34-example-event-1'));
      fresh.update('chat');
    }
    assert.ok(planR34SameValue(beforeRefusal.draft, 'R34-CURRENT-DRAFT-MARKER'), 'R34-TGT-EXAMPLE-DRAFT-BEFORE');
    assert.ok(planR34SameValue(beforeRefusal.visible, 'R34-CURRENT-DRAFT-MARKER'), 'R34-TGT-EXAMPLE-INPUT-BEFORE');
    assert.ok(planR34SameValue(beforeRefusal.staged, []), 'R34-TGT-EXAMPLE-STAGED-BEFORE');
    assert.ok(planR34SameValue(beforeRefusal.body, [
      { role: 'user', content: PLAN_R34_EXAMPLE_BODY },
      { role: 'assistant', content: '' },
    ]), 'R34-TGT-EXAMPLE-BODY-BEFORE');
    assert.ok(planR34SameValue(beforeRefusal.messageAttachments, [
      [PLAN_R34_EXAMPLE_ATTACH],
      [],
    ]), 'R34-TGT-EXAMPLE-MSGATT-BEFORE');
    const exampleSends = calls.filter(([name]) => name === 'chat_send').map(([, req]) => req);
    assert.equal(exampleSends.length, 1, 'R34-TGT-EXAMPLE-WIRE-COUNT');
    const exampleWireId = mode === 'command' ? 'R34-TGT-EXAMPLE-WIRE-EXACT-COMMAND' : 'R34-TGT-EXAMPLE-WIRE-EXACT-EVENT';
    assert.ok(exampleSends.length === 1 &&
      planR34WireMessagesExact(exampleSends[0].messages, R34T_EXAMPLE_WIRE_MESSAGES), exampleWireId);
    for (let i = 0; i < 8; i++) await planR34Settle();
    assert.ok(planR34SameValue(fresh.draftText(), beforeRefusal.draft), 'R34-TGT-EXAMPLE-DRAFT-AFTER');
    assert.ok(planR34SameValue(ui.input.value, beforeRefusal.visible), 'R34-TGT-EXAMPLE-INPUT-AFTER');
    assert.ok(planR34SameValue(planR34AttachmentSnapshot(S.chat.attachments), beforeRefusal.staged), 'R34-TGT-EXAMPLE-STAGED-AFTER');
    assert.ok(planR34SameValue(planR34BodySnapshot(), beforeRefusal.body), 'R34-TGT-EXAMPLE-BODY-AFTER');
    assert.ok(planR34SameValue(planR34MessageAttachmentsSnapshot(), beforeRefusal.messageAttachments), 'R34-TGT-EXAMPLE-MSGATT-AFTER');
    assert.equal((S.chat.attachments || []).length, 0);
    assert.equal(S.chat.busy, false);
    assert.equal(S.chat.error?.code, 'chat_vision_required');
    assert.equal(S.chat.messages.at(-2)?.refused, true, 'R34-TGT-EXAMPLE-REFUSED-MARK');
    assert.equal(fresh.refusalRecoveryChat(), null);
    assert.equal(planR34SendCount(), 1, `${mode}: example shortcut sends once`);
    assert.equal(planR34CancelCount(), 0);
  } catch (error) {
    originalError = error;
    throw error;
  } finally {
    await planR34Cleanup(fresh, ui, state, originalError);
    if (originalError === null) {
      assert.ok(planR34CleanupStateOk(fresh), 'example refusal: shared cleanup clears draft, messages, attachments and recovery');
    }
  }
}

test('planR34: ordinary command refusal restores an unchanged draft once and never sends again', async () => {
  await planR34RunCommandCase({
    originalText: 'R34-COMMAND-ORIGINAL-MARKER',
    expect: async (fresh, ui, originalText) => {
      assert.equal(fresh.draftText(), originalText, 'unchanged draft restored after command refusal');
      assert.equal(ui.input.value, originalText, 'visible input restored after command refusal');
      assert.deepEqual(S.chat.attachments, [], 'no attachments are restored');
      assert.equal(S.chat.busy, false);
      assert.equal(S.chat.error?.code, 'chat_vision_required');
      assert.equal(S.chat.messages.at(-1).failed, true);
    },
  });
});

test('planR34: ordinary event refusal restores an unchanged draft once and never sends again', async () => {
  await planR34RunLateEventCase({
    originalText: 'R34-EVENT-ORIGINAL-MARKER',
    expect: async (fresh, ui, originalText) => {
      assert.equal(fresh.draftText(), originalText, 'unchanged draft restored after event refusal');
      assert.equal(ui.input.value, originalText, 'visible input restored after event refusal');
      assert.deepEqual(S.chat.attachments, [], 'no attachments are restored');
      assert.equal(S.chat.busy, false);
      assert.equal(S.chat.error?.code, 'chat_vision_required');
      assert.equal(S.chat.messages.at(-1).failed, true);
    },
  });
});

test('planR34: ordinary command refusal with a staged attachment restores only the unchanged draft', async () => {
  await planR34RunCommandCase({
    originalText: 'R34-STAGED-DRAFT-MARKER',
    beforeSend: async (fresh) => {
      await planR34AddCompleteAttachment(fresh, 'r34-staged-orig.txt', 'R34-STAGED-ATTACH-MARKER');
      assert.equal(S.chat.attachments.length, 1);
    },
    whilePending: async () => {
      await planR34WaitFor(() => S.chat.attachments.length === 0, 'send cleared staged attachments');
    },
    expect: async (fresh, ui, originalText) => {
      assert.equal(fresh.draftText(), originalText, 'draft restored when only send itself cleared attachments');
      assert.equal(ui.input.value, originalText);
      assert.deepEqual(S.chat.attachments, [], 'staged attachments stay sent and are not put back');
      assert.equal(JSON.stringify(S.chat.messages).includes('R34-STAGED-ATTACH-MARKER'), true);
      assert.equal(S.chat.messages.at(-1).failed, true);
    },
  });
});

test('planR34: new edit after clear is kept on ordinary command refusal', async () => {
  await planR34RunCommandCase({
    originalText: 'R34-BEFORE-EDIT-MARKER',
    whilePending: async (fresh, ui) => {
      planR34Type(fresh, ui, 'R34-NEW-EDIT-MARKER');
    },
    expect: async (fresh, ui) => {
      assert.equal(fresh.draftText(), 'R34-NEW-EDIT-MARKER', 'new edit must not be replaced by original');
      assert.equal(ui.input.value, 'R34-NEW-EDIT-MARKER');
      assert.deepEqual(S.chat.attachments, []);
      assert.equal(S.chat.error?.code, 'chat_vision_required');
    },
  });
});

test('planR34: active clear after a new edit stays empty on ordinary command refusal', async () => {
  await planR34RunCommandCase({
    originalText: 'R34-ACTIVE-CLEAR-ORIGINAL-MARKER',
    whilePending: async (fresh, ui) => {
      planR34Type(fresh, ui, 'R34-TEMP-EDIT-MARKER');
      planR34Type(fresh, ui, '', { inputType: 'deleteContentBackward' });
    },
    expect: async (fresh, ui) => {
      assert.equal(fresh.draftText(), '', 'active clear must remain empty, not restore original');
      assert.equal(ui.input.value, '');
      assert.deepEqual(S.chat.attachments, []);
    },
  });
});

test('planR34: undo back to empty after a new edit stays empty on ordinary command refusal', async () => {
  await planR34RunCommandCase({
    originalText: 'R34-UNDO-EMPTY-ORIGINAL-MARKER',
    whilePending: async (fresh, ui) => {
      planR34Type(fresh, ui, 'R34-TEMP-UNDO-MARKER');
      planR34Type(fresh, ui, '', { inputType: 'historyUndo' });
    },
    expect: async (fresh, ui) => {
      assert.equal(fresh.draftText(), '', 'undo to empty must remain empty, not restore original');
      assert.equal(ui.input.value, '');
      assert.deepEqual(S.chat.attachments, []);
    },
  });
});

test('planR34: an attachment added after clear keeps its current state on ordinary command refusal', async () => {
  await planR34RunCommandCase({
    originalText: 'R34-ATTACH-ADD-ORIGINAL-MARKER',
    whilePending: async (fresh) => {
      const added = await planR34AddCompleteAttachment(fresh, 'r34-added.txt', 'R34-ADDED-MARKER');
      assert.equal(added.length, 1);
    },
    expect: async (fresh, ui) => {
      assert.equal(fresh.draftText(), '', 'attachment change must prevent draft restoration');
      assert.equal(ui.input.value, '');
      assert.equal(S.chat.attachments.length, 1, 'current attachment stays in the composer');
      assert.equal(S.chat.attachments[0].name, 'r34-added.txt');
    },
  });
});

test('planR34: attachment add then remove back to the emptied set still prevents ordinary command restore', async () => {
  await planR34RunCommandCase({
    originalText: 'R34-ATTACH-ROUNDTRIP-ORIGINAL-MARKER',
    whilePending: async (fresh) => {
      const added = await planR34AddCompleteAttachment(fresh, 'r34-roundtrip.txt', 'R34-ROUNDTRIP-MARKER');
      assert.equal(added.length, 1);
      fresh.actions['chat-unattach']({ dataset: { i: '0' } });
      await planR34WaitFor(() => S.chat.attachments.length === 0, 'attachment removed back to empty');
    },
    expect: async (fresh, ui) => {
      assert.equal(fresh.draftText(), '', 'add/remove round trip must still block restoration');
      assert.equal(ui.input.value, '');
      assert.deepEqual(S.chat.attachments, [], 'final attachment state stays unchanged at empty');
    },
  });
});

test('planR34: event refusal after a new edit keeps the new edit and never sends again', async () => {
  await planR34RunLateEventCase({
    originalText: 'R34-EVENT-BEFORE-EDIT-MARKER',
    afterSendBeforeEvent: async (fresh, ui) => {
      planR34Type(fresh, ui, 'R34-EVENT-NEW-EDIT-MARKER');
    },
    expect: async (fresh, ui) => {
      assert.equal(fresh.draftText(), 'R34-EVENT-NEW-EDIT-MARKER');
      assert.equal(ui.input.value, 'R34-EVENT-NEW-EDIT-MARKER');
      assert.deepEqual(S.chat.attachments, []);
      assert.equal(S.chat.busy, false);
      assert.equal(S.chat.error?.code, 'chat_vision_required');
    },
  });
});

test('planR34: event refusal after attachment add and remove keeps the current empty composer', async () => {
  await planR34RunLateEventCase({
    originalText: 'R34-EVENT-ATTACH-ORIGINAL-MARKER',
    afterSendBeforeEvent: async (fresh) => {
      await planR34AddCompleteAttachment(fresh, 'r34-event-roundtrip.txt', 'R34-EVENT-ROUNDTRIP-MARKER');
      fresh.actions['chat-unattach']({ dataset: { i: '0' } });
      await planR34WaitFor(() => S.chat.attachments.length === 0, 'event-path attachment removed back to empty');
    },
    expect: async (fresh, ui) => {
      assert.equal(fresh.draftText(), '', 'event refusal must not restore after attachment changes');
      assert.equal(ui.input.value, '');
      assert.deepEqual(S.chat.attachments, []);
      assert.equal(S.chat.busy, false);
    },
  });
});

test('planR34: historical retry command refusal leaves the current draft and attachments untouched and sends no extra', async () => {
  await planR34RunHistoricalRetry('command', 'R34-CURRENT-DRAFT-MARKER', true);
});

test('planR34: historical retry event refusal leaves an empty current draft and current attachments untouched', async () => {
  await planR34RunHistoricalRetry('event', '', true);
});

test('planR34: a repeated refusal event cannot overwrite a later edit or trigger another send', async () => {
  const { fresh, ui } = await planR34Setup();
  const state = { settled: false, pending: null };
  let originalError = null;
  try {
    planR34Type(fresh, ui, 'R34-DUPLICATE-ORIGINAL-MARKER');
    chatBehavior = () => 'r34-duplicate-1';
    const pending = fresh.actions['chat-send'](ui.send);
    state.pending = pending;
    pending.then(() => { state.settled = true; }, () => { state.settled = true; });
    await planR34WaitFor(
      () => planR34SendCount() === 1 && S.chat.id === 'r34-duplicate-1',
      'duplicate-event send accepted with id',
    );
    await pending;
    for (let i = 0; i < 4; i++) await planR34Settle();
    emit(planR34RefusalEvent('r34-duplicate-1'));
    fresh.update('chat');
    for (let i = 0; i < 8; i++) await planR34Settle();
    assert.equal(fresh.draftText(), 'R34-DUPLICATE-ORIGINAL-MARKER');
    assert.equal(ui.input.value, 'R34-DUPLICATE-ORIGINAL-MARKER');
    planR34Type(fresh, ui, 'R34-LATER-EDIT-MARKER');
    emit(planR34RefusalEvent('r34-duplicate-1'));
    fresh.update('chat');
    for (let i = 0; i < 8; i++) await planR34Settle();
    assert.equal(fresh.draftText(), 'R34-LATER-EDIT-MARKER', 'repeated refusal event must not overwrite later edit');
    assert.equal(ui.input.value, 'R34-LATER-EDIT-MARKER');
    assert.deepEqual(S.chat.attachments, []);
    assert.equal(planR34SendCount(), 1, 'repeated refusal event triggers no extra send');
    assert.equal(planR34CancelCount(), 0);
  } catch (error) {
    originalError = error;
    throw error;
  } finally {
    await planR34Cleanup(fresh, ui, state, originalError);
  }
});

test('planR34: example shortcut command and event refusals never overwrite the current draft', async () => {
  await planR34RunExampleCase('command');
  await planR34RunExampleCase('event');
});

test('planR34: repeated refusal event restores once and cannot refill after the restored draft is cleared', async () => {
  const { fresh, ui } = await planR34Setup();
  const state = { settled: false, pending: null };
  let originalError = null;
  try {
    assert.equal(typeof fresh.refusalRecoveryChat, 'function', 'main #658 exports refusalRecoveryChat');
    const originalText = 'R34-RESTORE-ONCE-ORIGINAL-MARKER';
    planR34Type(fresh, ui, originalText);
    chatBehavior = () => 'r34-restore-once-1';
    const pending = fresh.actions['chat-send'](ui.send);
    state.pending = pending;
    pending.then(() => { state.settled = true; }, () => { state.settled = true; });
    await planR34WaitFor(
      () => planR34SendCount() === 1 && S.chat.id === 'r34-restore-once-1',
      'restore-once send accepted with id',
    );
    await pending;
    for (let i = 0; i < 4; i++) await planR34Settle();
    emit(planR34RefusalEvent('r34-restore-once-1'));
    fresh.update('chat');
    for (let i = 0; i < 8; i++) await planR34Settle();
    assert.equal(fresh.draftText(), originalText, 'first refusal event restores the unchanged original draft once');
    assert.equal(ui.input.value, originalText);
    assert.equal(fresh.refusalRecoveryChat(), null, 'one-shot recovery record is consumed by the first refusal');
    planR34Type(fresh, ui, '');
    assert.equal(fresh.draftText(), '', 'user clears the restored draft');
    emit(planR34RefusalEvent('r34-restore-once-1'));
    fresh.update('chat');
    for (let i = 0; i < 8; i++) await planR34Settle();
    assert.equal(fresh.draftText(), '', 'repeated refusal event must not restore a second time');
    assert.equal(ui.input.value, '');
    assert.equal(fresh.refusalRecoveryChat(), null);
    assert.equal(S.chat.messages.at(-1).failed, true);
    assert.equal(S.chat.error?.code, 'chat_vision_required');
    assert.equal(planR34SendCount(), 1, 'repeated refusal event triggers no extra send');
    assert.equal(planR34CancelCount(), 0);
  } catch (error) {
    originalError = error;
    throw error;
  } finally {
    await planR34Cleanup(fresh, ui, state, originalError);
  }
});

// --- Synthetic same-page A Stop-pending gap regression (parameterized en / zh-CN) ---
async function runPlanR51Variant(lang) {
  const label = lang === 'zh-CN' ? 'ZH' : 'EN';
  let i18n = null;
  let originalLang = null;
  let primaryError = null;
  let restoreError = null;
  let primaryFailed = false;
  let restoreFailed = false;
  try {
    try {
      reset();
      i18n = await import(pathToFileURL(path.join(dir, 'i18n.js')));
      originalLang = i18n.getLang();
  const enDict = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
  const zhDict = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));
  i18n.setCatalogs({ 'zh-CN': zhDict, en: enDict });
  i18n.setLanguage(lang);
  assert.equal(i18n.getLang(), lang, `R51-TGT-${label}-LANG-SET actual active language is ${lang} after setLanguage`);
  const dict = lang === 'zh-CN' ? zhDict : enDict;
  const other = lang === 'zh-CN' ? enDict : zhDict;
  assert.equal(Object.prototype.hasOwnProperty.call(dict, 'chat.turn_wait'), true, `R51-TGT-${label}-WAIT-DICT-OWN raw ${lang} dictionary owns chat.turn_wait`);
  assert.equal(Object.prototype.hasOwnProperty.call(dict, 'chat.byok_prior_uncertain'), true, `R51-TGT-${label}-PRIOR-DICT-OWN raw ${lang} dictionary owns chat.byok_prior_uncertain`);
  const waitText = dict['chat.turn_wait'];
  const priorText = dict['chat.byok_prior_uncertain'];
  assert.equal(typeof waitText, 'string', `R51-TGT-${label}-WAIT-DICT-TYPE raw ${lang} chat.turn_wait is a string`);
  assert.ok(waitText.length > 0, `R51-TGT-${label}-WAIT-DICT-NONEMPTY raw ${lang} chat.turn_wait is non-empty`);
  assert.equal(typeof priorText, 'string', `R51-TGT-${label}-PRIOR-DICT-TYPE raw ${lang} chat.byok_prior_uncertain is a string`);
  assert.ok(priorText.length > 0, `R51-TGT-${label}-PRIOR-DICT-NONEMPTY raw ${lang} chat.byok_prior_uncertain is non-empty`);
  assert.notEqual(waitText, other['chat.turn_wait'], `R51-TGT-${label}-WAIT-DICT-DIFFERS-OTHER raw ${lang} chat.turn_wait differs from ${lang === 'zh-CN' ? 'English fallback' : 'other-language dictionary'}`);
  assert.notEqual(priorText, other['chat.byok_prior_uncertain'], `R51-TGT-${label}-PRIOR-DICT-DIFFERS-OTHER raw ${lang} chat.byok_prior_uncertain differs from ${lang === 'zh-CN' ? 'English fallback' : 'other-language dictionary'}`);
  assert.equal(i18n.t('chat.turn_wait'), waitText, `R51-TGT-${label}-WAIT-T-NOT-FALLBACK t(chat.turn_wait) returns raw ${lang} dictionary value`);
  assert.equal(i18n.t('chat.byok_prior_uncertain'), priorText, `R51-TGT-${label}-PRIOR-T-NOT-FALLBACK t(chat.byok_prior_uncertain) returns raw ${lang} dictionary value`);
  const expectedWaitStatus = waitText + ' ' + priorText;
  assert.notEqual(expectedWaitStatus, other['chat.turn_wait'] + ' ' + other['chat.byok_prior_uncertain'], `R51-TGT-${label}-STATUS-DIFFERS-OTHER raw ${lang} composition differs from other-language composition`);
  const view = fakeEl();
  view.hidden = false;
  const originalQuery = document.querySelector;
  const originalInvoke = window.__TAURI__.core.invoke;
  const settle = () => new Promise(resolve => setImmediate(resolve));
  const waitFor = async (check, labelText, maxTurns = 120) => {
    for (let i = 0; i < maxTurns; i++) {
      if (check()) return;
      await settle();
    }
    assert.fail(`bounded wait timed out: ${labelText}`);
  };
  const profile = { keyRef: 'ref-plan51', baseUrl: 'https://example.invalid/v1', model: 'M' };
  const seen = [];
  let versionSeq = 0;
  let prepareSeq = 0;
  let releaseCancel = null;
  let releaseAReview = null;
  let releaseBReview = null;
  let box = null;
  let button = null;
  let html = '';
  Object.defineProperty(view, 'innerHTML', {
    configurable: true,
    get: () => html,
    set(value) {
      html = String(value);
      box = html.includes('id="byok-text"') ? new EventTarget() : null;
      if (box) box.value = '';
      button = html.includes('id="byok-review"') ? new EventTarget() : null;
      if (button) button.click = () => button.dispatchEvent(new Event('click'));
    },
  });
  document.querySelector = sel => sel === '[data-view=chat]' ? view
    : sel === '#byok-text' ? box
    : sel === '#byok-review' ? button
    : null;
  const readOnly = () => /<textarea[^>]*\bid=["']byok-text["'][^>]*\breadonly\b/i.test(html);
  const statusText = () => {
    const match = html.match(/<p[^>]*data-byok-turn-status=["']turn["'][^>]*>([\s\S]*?)<\/p>/i);
    return match ? match[1] : '';
  };
  const type = value => {
    assert.ok(box && !readOnly(), 'R51 editable BYOK textarea before typing');
    box.value = value;
    box.dispatchEvent(new Event('input'));
  };
  window.__TAURI__.core.invoke = async (cmd, args) => {
    const req = args?.req ?? null;
    seen.push([cmd, req]);
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return JSON.parse(JSON.stringify(profile));
    if (cmd === 'chat_capabilities' || cmd === 'settings_get') return {};
    if (cmd === 'byok_review_capabilities') return { reviewTurnMeta: false };
    if (cmd === 'byok_get_turn_version') {
      assert.equal(req, null, 'R51 version read carries no request');
      versionSeq += 1;
      return `plan51-v${versionSeq}`;
    }
    if (cmd === 'byok_prepare_turn') {
      prepareSeq += 1;
      assert.ok(req && typeof req.expectedVersion === 'string' && req.expectedVersion === `plan51-v${prepareSeq}`,
        'R51 prepare uses matching opaque version');
      return `plan51-ticket-${prepareSeq}`;
    }
    if (cmd === 'byok_review_turn') {
      if (req?.id === 'plan51-ticket-1') return new Promise(resolve => { releaseAReview = resolve; });
      if (req?.id === 'plan51-ticket-2') return new Promise(resolve => { releaseBReview = resolve; });
      throw new Error('R51 unexpected review ticket');
    }
    if (cmd === 'byok_cancel_turn') {
      assert.equal(req?.id, 'plan51-ticket-1', 'R51 cancel targets A ticket');
      return new Promise(resolve => { releaseCancel = resolve; });
    }
    throw new Error('R51 unexpected bridge command');
  };
  try {
    S.chat = { messages: [], busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null, error: null };
    chat.clearChat();
    actions['chat-local']();
    await actions['chat-byok']();
    await settle();
    assert.ok(box && button && html.includes('example.invalid'), 'R51 verified BYOK preview rendered');

    type('A draft');
    button.click();
    await waitFor(() => typeof releaseAReview === 'function' &&
      seen.some(([cmd, req]) => cmd === 'byok_review_turn' && req?.id === 'plan51-ticket-1'), 'R51 A review pending at bridge');
    assert.equal(readOnly(), true, 'R51 A busy textarea readonly');
    assert.equal(seen.filter(([cmd]) => cmd === 'byok_prepare_turn').length, 1, 'R51 A prepare exactly one');

    // Stop A through the public #byok-review click; leave its cancel receipt pending.
    button.click();
    await waitFor(() => typeof releaseCancel === 'function' &&
      seen.some(([cmd]) => cmd === 'byok_cancel_turn'), 'R51 A cancel captured pending');
    assert.equal(readOnly(), false, 'R51 A stop leaves editable control while cancel pending');
    assert.equal(box.value, 'A draft', 'R51 A draft retained while stopped');
    assert.equal(seen.filter(([cmd]) => cmd === 'byok_cancel_turn').length, 1, 'R51 A cancel single pending call');
    assert.equal(seen.filter(([cmd]) => cmd === 'byok_review_turn').length, 1, 'R51 only A review so far');

    // While A cancel receipt is still pending, start B through the public entry.
    type('B draft');
    button.click();
    await waitFor(() => typeof releaseBReview === 'function' &&
      seen.some(([cmd, req]) => cmd === 'byok_review_turn' && req?.id === 'plan51-ticket-2'), 'R51 B review starts while A cancel pending');
    assert.equal(releaseCancel !== null && releaseAReview !== null && releaseBReview !== null, true,
      'R51 all deferred receipts pending before old arrivals');
    assert.equal(seen.filter(([cmd]) => cmd === 'byok_cancel_turn').length, 1, 'R51 A cancel still one call');
    assert.equal(seen.filter(([cmd]) => cmd === 'byok_review_turn').length, 2, 'R51 A and B review calls exactly two');
    assert.equal(seen.filter(([cmd]) => cmd === 'byok_prepare_turn').length, 2, 'R51 A and B prepare calls exactly two');
    const boxB = box;
    const statusB = statusText();
    const htmlB = html;
    const callsB = seen.length;
    assert.equal(readOnly(), true, 'R51 B busy textarea readonly');
    assert.equal(boxB.value, 'B draft', 'R51 B draft visible while busy');
    assert.equal(i18n.getLang(), lang, `R51-TGT-${label}-LANG-STATUS actual active language remains ${lang} at B waiting status`);
    assert.ok(statusB.length > 0 && statusB === expectedWaitStatus && !htmlB.includes('LATE-A-ANSWER'),
      `R51-TGT-${label}-WAIT-DICT-STATUS B wait status is exactly raw ${lang} chat.turn_wait plus one space plus chat.byok_prior_uncertain without late A answer`);

    // Old A cancel receipt reports false: must not touch B draft/status or add calls.
    releaseCancel(false);
    await settle(); await settle(); await settle();
    assert.equal(seen.length, callsB, 'R51 old cancel false adds no calls');
    assert.equal(box, boxB, 'R51 old cancel false does not rerender B');
    assert.equal(box.value, 'B draft', `R51-TGT-${label}-CANCEL-FALSE-KEEP-DRAFT old cancel false keeps B draft`);
    assert.equal(statusText(), statusB, 'R51 old cancel false keeps B status');
    assert.equal(statusText(), expectedWaitStatus, `R51-TGT-${label}-CANCEL-FALSE-KEEP-WAIT old cancel false keeps exact raw ${lang} chat.turn_wait plus one space plus chat.byok_prior_uncertain`);
    assert.equal(html, htmlB, 'R51 old cancel false keeps B rendered state');
    assert.equal(readOnly(), true, 'R51 old cancel false keeps B busy readonly');

    // Old A review answer arrives late: must not touch B draft/status or add calls.
    releaseAReview({ answer: 'LATE-A-ANSWER' });
    await settle(); await settle(); await settle();
    assert.equal(seen.length, callsB, 'R51 late A answer adds no calls');
    assert.equal(box, boxB, 'R51 late A answer does not rerender B');
    assert.equal(box.value, 'B draft', `R51-TGT-${label}-LATE-A-KEEP-DRAFT late A answer keeps B draft`);
    assert.equal(statusText(), statusB, 'R51 late A answer keeps B status');
    assert.equal(statusText(), expectedWaitStatus, `R51-TGT-${label}-LATE-A-KEEP-WAIT late A answer keeps exact raw ${lang} chat.turn_wait plus one space plus chat.byok_prior_uncertain`);
    assert.equal(html, htmlB, 'R51 late A answer keeps B rendered state');
    assert.equal(html.includes('LATE-A-ANSWER'), false, 'R51 late A answer not rendered');
    assert.equal(readOnly(), true, 'R51 late A answer keeps B busy readonly');

    // B still completes normally after the stale arrivals.
    releaseBReview({ answer: 'B SAFE ANSWER' });
    await waitFor(() => html.includes('B SAFE ANSWER') && !readOnly(), 'R51 B completes normally');
    assert.equal(html.includes('LATE-A-ANSWER'), false, 'R51 B result contains no late A answer');
    assert.equal(seen.length, callsB, 'R51 B completion adds no calls');
    assert.equal(seen.filter(([cmd]) => cmd === 'byok_review_turn').length, 2, 'R51 reviews remain two');
    assert.equal(seen.filter(([cmd]) => cmd === 'byok_cancel_turn').length, 1, 'R51 cancels remain one');
  } finally {
    try { if (releaseCancel) releaseCancel(false); } catch {}
    try { if (releaseAReview) releaseAReview({ answer: 'CLEANUP-A' }); } catch {}
    try { if (releaseBReview) releaseBReview({ answer: 'CLEANUP-B' }); } catch {}
    for (let i = 0; i < 6; i++) await settle();
    try { actions['chat-local'](); } catch {}
    try { chat.clearChat(); } catch {}
    try { chat.destroy(); } catch {}
    window.__TAURI__.core.invoke = originalInvoke;
    document.querySelector = originalQuery;
  }
    } catch (e) {
      primaryError = e;
      primaryFailed = true;
    }
  } finally {
    if (i18n && originalLang !== null) {
      try {
        i18n.setLanguage(originalLang);
        assert.equal(i18n.getLang(), originalLang, `R51-TGT-${label}-LANG-CLEANUP active language restored to ${originalLang}`);
      } catch (e) {
        restoreError = e;
        restoreFailed = true;
      }
    }
  }
  if (primaryFailed && restoreFailed) {
    throw new AggregateError([primaryError, restoreError], `R51-TGT-${label}-LANG-CLEANUP-DUAL both body and language restore/verify failed`);
  }
  if (primaryFailed) throw primaryError;
  if (restoreFailed) throw restoreError;
}

test('planR51: same-page B starts while A stop receipt is pending and late old cancel false and review answer keep B draft and state isolated', async () => {
  await runPlanR51Variant('en');
});

test('planR51: same-page B starts while A stop receipt is pending and late old cancel false and review answer keep B draft and state isolated - zh-CN', async () => {
  await runPlanR51Variant('zh-CN');
});
