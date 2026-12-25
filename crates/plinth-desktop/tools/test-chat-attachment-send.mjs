// Chat send boundaries for attachments and refusal recovery.
//
// Pins the owner-decided behaviour:
//  * while a file is still being read, no send (button, Enter, direct send or example shortcut) goes out;
//  * a read that finishes later never writes an older attachment list back over a send;
//  * removing a reading or failed entry drops it, unlocks send, and late settle cannot revive it;
//  * a failed read among several keeps its row and blocks send until the person removes it;
//  * history retry never clears or overwrites the current draft/attachments;
//  * a refused ordinary send restores the sent text once, only when input and attachments were untouched;
//    example shortcut and history retry refusals never overwrite the current draft.
//
// The real store.js, api.js, i18n.js, compose.js and screens/chat.js run in a temp copy.
// Run: node --test tools/test-chat-attachment-send.mjs
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, writeFileSync, cpSync } from 'node:fs';
import os from 'node:os';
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
globalThis.setTimeout = (fn) => { fn(0); return 1; };
globalThis.clearTimeout = () => {};
globalThis.MutationObserver = class { observe() {} disconnect() {} };
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.HTMLDialogElement = class {};

function fakeNode(extra = {}) {
  return {
    classList: { add() {}, remove() {}, contains: () => false },
    style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0,
    innerHTML: '', textContent: '', value: '', files: [], hidden: false,
    scrollTop: 0, scrollHeight: 0, clientHeight: 0, disabled: false,
    append() {}, remove() {}, focus() {}, setSelectionRange() {},
    animate: () => ({ finished: Promise.resolve() }),
    addEventListener() {}, removeEventListener() {}, setAttribute() {}, removeAttribute() {}, getAttribute: () => null,
    querySelector: () => null, querySelectorAll: () => [], closest: () => null,
    contains(n) { return n === this; },
    ...extra,
  };
}

globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } },
  hidden: false, addEventListener() {},
  querySelector: () => null, querySelectorAll: () => [],
  createElement: () => fakeNode(), body: fakeNode(), activeElement: null,
};

// Minimal real-enough node mapping for the chat screen parts these tests touch.
const nodes = {};
let view;
function resetDom() {
  for (const key of Object.keys(nodes)) delete nodes[key];
  const make = (key, extra) => { nodes[key] = fakeNode(extra); return nodes[key]; };
  const sendBtn = make('#chat-send', { dataset: { action: 'chat-send' } });
  const box = make('#chat-in', { id: 'chat-in', focusCount: 0, focus() { this.focusCount += 1; } });
  const area = make('#chat-attach-area');
  const list = make('#chat-list');
  const space = make('#chat-space');
  const file = make('#chat-file', { id: 'chat-file' });
  const toasts = make('#toasts');
  const sugg = [0, 1, 2].map(() => fakeNode({ dataset: { action: 'chat-suggest' }, disabled: false }));
  view = make('[data-view=chat]', { innerHTML: '', hidden: false });
  view.querySelector = (sel) => nodes[sel] || null;
  view.querySelectorAll = (sel) => (sel === '[data-action="chat-suggest"]' ? sugg : []);
  view.contains = (n) => Object.values(nodes).includes(n) || n === view;
  document.querySelector = (sel) => {
    if (sel === '[data-view=chat]') return view;
    if (nodes[sel]) return nodes[sel];
    return view.querySelector(sel);
  };
  document.querySelectorAll = (sel) => (sel === '[data-action="chat-suggest"]' ? sugg : []);
  document.createElement = () => fakeNode();
  document.body = fakeNode();
  document.activeElement = null;
  return { sendBtn, box, area, list, space, file, toasts, sugg };
}

let dom;
const calls = [];
const listeners = {};
let chatBehavior = () => 'chat-1';
globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      calls.push([cmd, args?.req]);
      if (cmd === 'chat_send') return chatBehavior(args.req.messages);
      if (cmd === 'chat_cancel') return undefined;
      if (cmd === 'settings_get') return {};
      return {};
    },
  },
  event: { listen: async (name, fn) => { listeners[name] = (payload) => fn({ payload }); } },
};
const emit = (p) => listeners['chat://delta'](p);

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-chat-attach-send-'));
for (const f of ['motion.js', 'util.js', 'routes.js', 'i18n.js', 'api.js', 'store.js', 'downloadreg.js', 'libroot.js', 'chat-context.js', 'attachments.js', 'compose.js', 'service-discovery.mjs']) {
  writeFileSync(path.join(dir, f), readFileSync(path.join(js, f), 'utf8'));
}
cpSync(path.join(js, 'screens'), path.join(dir, 'screens'), { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const store = await import(pathToFileURL(path.join(dir, 'store.js')).href);
const chat = await import(pathToFileURL(path.join(dir, 'screens/chat.js')).href);
const i18n = await import(pathToFileURL(path.join(dir, 'i18n.js')).href);
const compose = await import(pathToFileURL(path.join(dir, 'compose.js')).href);
const { S } = store;
const { actions } = chat;
const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));
i18n.setCatalogs({ 'zh-CN': zh, en });
i18n.setLanguage('en');
await store.wire();

const tick = async (n = 8) => { for (let i = 0; i < n; i += 1) await new Promise((r) => setImmediate(r)); };
const chatRequests = () => calls.filter(([cmd]) => cmd === 'chat_send').map(([, req]) => req.messages);
const sentUser = (messages) => messages.filter((m) => m.role === 'user').at(-1);

function textFile(name, value = `text of ${name}`) {
  let resolve;
  let reject;
  const pending = new Promise((res, rej) => { resolve = res; reject = rej; });
  const file = {
    name, type: 'text/plain', size: 32,
    slice: () => ({ text: () => pending }),
  };
  return { file, resolve: (v = value) => resolve(v), reject: (e = new Error('read failed')) => reject(e) };
}

function reset() {
  chat.clearChat();
  dom = resetDom();
  S.chat = { messages: [], busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null };
  S.instance = { state: 'running', name: 'm', alias: 'm', file: 'f.gguf', pid: 1, started_ms: 1, ctx: 4096 };
  calls.length = 0;
  chatBehavior = () => 'chat-1';
}

async function attach(files) {
  dom.file.files = files;
  chat.onChange({ target: dom.file });
  await tick(2);
}

function typeDraft(value) {
  dom.box.value = value;
  chat.onInput({ target: dom.box });
}

function entryIds(html) {
  return [...String(html).matchAll(/data-action="chat-attach-entry-remove" data-id="(\d+)"/g)].map((m) => m[1]);
}

function syncSpaceFromView() {
  const m = /<div id="chat-space">([\s\S]*?)<\/div>/.exec(String(view.innerHTML));
  if (m) dom.space.innerHTML = m[1];
}

test('send is refused while a file is reading; the read finishes into the composer and waits for a manual send', async () => {
  reset();
  typeDraft('DRAFT WITH FILE');
  const first = textFile('first.txt');
  await attach([first.file]);

  // pending read is visible and blocks both the button and the example shortcuts
  assert.match(dom.area.innerHTML, /role="status"/);
  assert.match(dom.area.innerHTML, /first\.txt/);
  assert.ok(dom.area.innerHTML.includes(i18n.t('chat.attach_reading')));
  assert.equal(dom.sendBtn.disabled, true);
  assert.ok(dom.sugg.every((b) => b.disabled === true));

  // direct send and the Send action both refuse before clearing the draft or consuming attachments
  assert.equal(await chat.send('direct while reading'), false);
  await actions['chat-send'](dom.sendBtn);
  assert.equal(chatRequests().length, 0);
  assert.equal(chat.draftText(), 'DRAFT WITH FILE');
  assert.equal(dom.box.value, 'DRAFT WITH FILE');
  assert.deepEqual(S.chat.attachments, []);

  // finishing the read does not send by itself; the user presses Send
  first.resolve('first text');
  await tick();
  assert.equal(chatRequests().length, 0);
  assert.equal(chat.draftText(), 'DRAFT WITH FILE');
  assert.deepEqual(S.chat.attachments.map((a) => a.name), ['first.txt']);
  assert.equal(dom.sendBtn.disabled, false);
  assert.ok(dom.sugg.every((b) => b.disabled === false));

  await actions['chat-send'](dom.sendBtn);
  assert.equal(chatRequests().length, 1);
  const user = sentUser(chatRequests()[0]);
  assert.equal(user.content, 'DRAFT WITH FILE');
  assert.deepEqual(user.attachments.map((a) => a.name), ['first.txt']);
});

test('a late read that started before a send attempt never writes the old attachment list back', async () => {
  reset();
  const staged = textFile('staged.txt');
  await attach([staged.file]);
  staged.resolve('staged text');
  await tick();
  assert.deepEqual(S.chat.attachments.map((a) => a.name), ['staged.txt']);

  typeDraft('FIRST SEND');
  const late = textFile('late.txt');
  await attach([late.file]);
  // both a direct send and the Send action are refused while the late file is still being read
  assert.equal(await chat.send('forced while reading'), false);
  await actions['chat-send'](dom.sendBtn);
  assert.equal(chatRequests().length, 0);
  assert.deepEqual(S.chat.attachments.map((a) => a.name), ['staged.txt']);

  // the late read finishes after the send attempt and joins the composer once; it does not duplicate the staged file
  late.resolve('late text');
  await tick();
  assert.deepEqual(S.chat.attachments.map((a) => a.name), ['staged.txt', 'late.txt']);
  assert.equal(chatRequests().length, 0);

  await actions['chat-send'](dom.sendBtn);
  assert.equal(chatRequests().length, 1);
  const user = sentUser(chatRequests()[0]);
  assert.equal(user.content, 'FIRST SEND');
  assert.deepEqual(user.attachments.map((a) => a.name), ['staged.txt', 'late.txt']);
});

test('a read finishing after a send has started adds only the new file and never writes the sent list back', async () => {
  reset();
  const sentFile = textFile('sent.txt');
  await attach([sentFile.file]);
  sentFile.resolve('sent text');
  await tick();

  let resolveId;
  chatBehavior = () => new Promise((r) => { resolveId = r; });
  typeDraft('FIRST MESSAGE');
  const sending = actions['chat-send'](dom.sendBtn);
  await tick(2);
  assert.equal(S.chat.busy, true);
  assert.deepEqual(S.chat.attachments, [], 'send cleared the staged attachment');

  // the person attaches another file while the first request is still out; it finishes before the id returns
  const late = textFile('late.txt');
  await attach([late.file]);
  late.resolve('late text');
  await tick();
  assert.deepEqual(S.chat.attachments.map((a) => a.name), ['late.txt'], 'the sent file is not written back');

  resolveId('chat-first');
  await sending;
  assert.equal(chatRequests().length, 1);
  assert.deepEqual(sentUser(chatRequests()[0]).attachments.map((a) => a.name), ['sent.txt']);
  assert.deepEqual(S.chat.attachments.map((a) => a.name), ['late.txt']);
  emit({ id: 'chat-first', delta: 'done', done: true });

  // the next manual send carries only the late file
  chatBehavior = () => 'chat-second';
  typeDraft('SECOND MESSAGE');
  await actions['chat-send'](dom.sendBtn);
  assert.equal(chatRequests().length, 2);
  const second = sentUser(chatRequests()[1]);
  assert.equal(second.content, 'SECOND MESSAGE');
  assert.deepEqual(second.attachments.map((a) => a.name), ['late.txt']);
});

test('removing an item while reading never revives it and unlocks send when no other read remains', async () => {
  reset();
  const kept = textFile('kept.txt');
  await attach([kept.file]);
  kept.resolve('kept text');
  await tick();

  // remove a completed attachment while another file is still reading: the removed one must not come back
  const reading = textFile('reading.txt');
  await attach([reading.file]);
  await actions['chat-unattach']({ dataset: { i: '0' } });
  assert.deepEqual(S.chat.attachments, []);
  reading.resolve('reading text');
  await tick();
  assert.deepEqual(S.chat.attachments.map((a) => a.name), ['reading.txt']);

  // two pending reads: removing one still leaves send blocked; removing both unlocks immediately
  const a = textFile('a.txt');
  const b = textFile('b.txt');
  await attach([a.file, b.file]);
  const ids = entryIds(dom.area.innerHTML);
  assert.equal(ids.length, 2);
  await actions['chat-attach-entry-remove']({ dataset: { id: ids[0] } });
  assert.equal(await chat.send('still blocked by b'), false);
  assert.equal(chatRequests().length, 0);
  await actions['chat-attach-entry-remove']({ dataset: { id: ids[1] } });

  typeDraft('AFTER REMOVAL');
  await actions['chat-send'](dom.sendBtn);
  assert.equal(chatRequests().length, 1);
  const user = sentUser(chatRequests()[0]);
  assert.equal(user.content, 'AFTER REMOVAL');
  assert.deepEqual(user.attachments.map((x) => x.name), ['reading.txt']);

  // late settle of the removed reads does not revive them or touch the sent/cleared list
  a.resolve('late a');
  b.resolve('late b');
  await tick();
  assert.deepEqual(S.chat.attachments, []);
  assert.equal(chatRequests().length, 1);
});

test('one failed read among several keeps its row and blocks send until it is removed', async () => {
  reset();
  const good1 = textFile('good1.txt');
  const bad = textFile('bad.txt');
  const good2 = textFile('good2.txt');
  await attach([good1.file, bad.file, good2.file]);
  good1.resolve('one');
  bad.reject(new Error('cannot read'));
  await tick(6);
  good2.resolve('two');
  await tick();

  assert.deepEqual(S.chat.attachments.map((a) => a.name), ['good1.txt', 'good2.txt'], 'successful reads stay');
  assert.equal(S.chat.attachError?.key, 'chat.attach_read_failed');
  assert.equal(S.chat.attachError?.params?.name, 'bad.txt');
  assert.match(dom.area.innerHTML, /bad\.txt/);
  const failedIds = entryIds(dom.area.innerHTML);
  assert.equal(failedIds.length, 1, 'the failed row stays visible');

  typeDraft('BLOCKED BY FAILED');
  await actions['chat-send'](dom.sendBtn);
  assert.equal(chatRequests().length, 0, 'a failed row blocks sending');
  assert.equal(chat.draftText(), 'BLOCKED BY FAILED');

  await actions['chat-attach-entry-remove']({ dataset: { id: failedIds[0] } });
  assert.equal(S.chat.attachError, null);
  assert.deepEqual(S.chat.attachments.map((a) => a.name), ['good1.txt', 'good2.txt']);

  await actions['chat-send'](dom.sendBtn);
  assert.equal(chatRequests().length, 1);
  const user = sentUser(chatRequests()[0]);
  assert.equal(user.content, 'BLOCKED BY FAILED');
  assert.deepEqual(user.attachments.map((a) => a.name), ['good1.txt', 'good2.txt']);
});

test('the example shortcut sends nothing while reading and its refusal never overwrites the current draft', async () => {
  reset();
  typeDraft('KEEP DRAFT');
  const pending = textFile('pending.txt');
  await attach([pending.file]);

  await actions['chat-suggest']({ dataset: { text: 'EXAMPLE TEXT' } });
  assert.equal(chatRequests().length, 0);
  assert.equal(S.chat.messages.length, 0);
  assert.equal(chat.draftText(), 'KEEP DRAFT');
  assert.equal(dom.box.value, 'KEEP DRAFT');
  assert.match(dom.area.innerHTML, /role="status"/, 'the read is still pending');

  pending.resolve('pending text');
  await tick();
  assert.equal(chatRequests().length, 0, 'completion never sends automatically');
  assert.deepEqual(S.chat.attachments.map((a) => a.name), ['pending.txt']);

  // an example send that is refused marks its own message but does not restore the example over the draft
  reset();
  typeDraft('LOCAL DRAFT');
  chatBehavior = () => { throw JSON.stringify({ code: 'chat_vision_required', params: {} }); };
  await actions['chat-suggest']({ dataset: { text: 'EXAMPLE REFUSED' } });
  assert.equal(chatRequests().length, 1);
  assert.equal(sentUser(chatRequests()[0]).content, 'EXAMPLE REFUSED');
  assert.equal(S.chat.messages[0].refused, true);
  assert.equal(chat.draftText(), 'LOCAL DRAFT');
});

test('history retry leaves the current draft, staged file and pending read alone, and its refusal does not restore old text', async () => {
  reset();
  const oldFile = { kind: 'text', name: 'old.txt', size: 3, mime: 'text/plain', text: 'old' };
  const localFile = { kind: 'text', name: 'local.txt', size: 5, mime: 'text/plain', text: 'local' };
  typeDraft('CURRENT DRAFT');
  S.chat.attachments = [localFile];
  const pending = textFile('pending.txt');
  await attach([pending.file]);

  S.chat.messages = [
    { role: 'user', content: 'FAILED TURN', done: true, attachments: [oldFile] },
    { role: 'assistant', content: '', done: true, failed: true },
  ];
  S.chat.error = { code: 'chat_gateway_down', params: {}, next: [{ key: 'act.retry', action: 'retry' }] };
  S.chat.modelKey = JSON.stringify([S.instance.alias, S.instance.file, S.instance.pid, S.instance.started_ms]);
  chatBehavior = () => { throw JSON.stringify({ code: 'chat_vision_required', params: {} }); };

  await actions['chat-retry']();
  assert.equal(chatRequests().length, 1, 'retry is not blocked by the pending read');
  const sent = sentUser(chatRequests()[0]);
  assert.equal(sent.content, 'FAILED TURN');
  assert.deepEqual(sent.attachments.map((a) => a.name), ['old.txt']);
  assert.equal(S.chat.messages[0].refused, true);
  assert.equal(chat.draftText(), 'CURRENT DRAFT');
  assert.deepEqual(S.chat.attachments, [localFile], 'current staged file stays');
  assert.match(dom.area.innerHTML, /pending\.txt/, 'pending read entry stays');

  pending.resolve('pending text');
  await tick();
  assert.deepEqual(S.chat.attachments.map((a) => a.name), ['local.txt', 'pending.txt']);
  assert.equal(chat.draftText(), 'CURRENT DRAFT');
  assert.equal(chatRequests().length, 1, 'pending completion never sends or joins the retry');
  assert.deepEqual(S.chat.messages[0].attachments.map((a) => a.name), ['old.txt'], 'retried message keeps its own history');
});

test('an ordinary refused send restores its text once and not after an edit or attachment change', async () => {
  reset();
  const pic = { kind: 'text', name: 'gone.txt', size: 4, mime: 'text/plain', text: 'gone' };
  typeDraft('SEND THIS');
  S.chat.attachments = [pic];
  chatBehavior = () => 'ref-1';
  await actions['chat-send'](dom.sendBtn);
  assert.equal(chatRequests().length, 1);
  assert.equal(chat.draftText(), '');
  assert.deepEqual(S.chat.attachments, []);

  emit({ id: 'ref-1', delta: '', done: true, error: { code: 'chat_vision_required', params: {} } });
  chat.update('chat');
  const refused = S.chat.messages[0];
  assert.equal(refused.refused, true);
  assert.equal(chat.draftText(), 'SEND THIS');
  assert.deepEqual(S.chat.attachments, [], 'cleared attachments are not resurrected');

  // duplicate/late refusal cannot restore again after a new edit
  typeDraft('EDITED AFTER RESTORE');
  assert.equal(chat.adoptRefusal(S.chat), false);
  chat.update('chat');
  assert.equal(chat.draftText(), 'EDITED AFTER RESTORE');

  // a new edit before refusal wins, even if it is undone back to empty
  reset();
  typeDraft('OLD TEXT');
  chatBehavior = () => 'ref-2';
  await actions['chat-send'](dom.sendBtn);
  typeDraft('TYPED');
  typeDraft('');
  emit({ id: 'ref-2', delta: '', done: true, error: { code: 'chat_vision_required', params: {} } });
  chat.update('chat');
  assert.equal(S.chat.messages[0].refused, true);
  assert.equal(chat.draftText(), '', 'edit-then-empty is not restored');

  reset();
  typeDraft('OLD TEXT 3');
  chatBehavior = () => 'ref-3';
  await actions['chat-send'](dom.sendBtn);
  typeDraft('NEW EDIT');
  emit({ id: 'ref-3', delta: '', done: true, error: { code: 'chat_vision_required', params: {} } });
  chat.update('chat');
  assert.equal(chat.draftText(), 'NEW EDIT');

  // any attachment change after the send cleared the list also blocks restoration and keeps current state
  reset();
  typeDraft('OLD WITH ATTACHMENT');
  chatBehavior = () => 'ref-4';
  await actions['chat-send'](dom.sendBtn);
  const added = textFile('added.txt');
  await attach([added.file]);
  added.resolve('added text');
  await tick();
  emit({ id: 'ref-4', delta: '', done: true, error: { code: 'chat_vision_required', params: {} } });
  chat.update('chat');
  assert.equal(S.chat.messages[0].refused, true);
  assert.equal(chat.draftText(), '', 'attachment change invalidates restoration');
  assert.deepEqual(S.chat.attachments.map((a) => a.name), ['added.txt']);
});

test('the command rejection path restores once and respects edits and an open IME composition', async () => {
  reset();
  typeDraft('COMMAND SEND');
  chatBehavior = () => { throw JSON.stringify({ code: 'chat_vision_required', params: {} }); };
  await actions['chat-send'](dom.sendBtn);
  assert.equal(S.chat.messages[0].refused, true);
  assert.equal(chat.draftText(), 'COMMAND SEND');

  // command rejection after an edit: the edited draft stays
  reset();
  typeDraft('COMMAND OLD');
  let rejectChat;
  chatBehavior = () => new Promise((_, reject) => { rejectChat = reject; });
  const sending = actions['chat-send'](dom.sendBtn);
  await tick(2);
  typeDraft('COMMAND EDIT');
  rejectChat(JSON.stringify({ code: 'chat_vision_required', params: {} }));
  await sending;
  assert.equal(S.chat.messages[0].refused, true);
  assert.equal(chat.draftText(), 'COMMAND EDIT');

  // refusal arriving while the input method still holds a preedit must not write over the field
  reset();
  typeDraft('IME OLD');
  let resolveId;
  chatBehavior = () => new Promise((r) => { resolveId = r; });
  const pending = actions['chat-send'](dom.sendBtn);
  await tick(2);
  compose.imeStart(dom.box);
  dom.box.value = 'ni';
  resolveId('ref-ime');
  await pending;
  emit({ id: 'ref-ime', delta: '', done: true, error: { code: 'chat_vision_required', params: {} } });
  chat.update('chat');
  assert.equal(S.chat.messages[0].refused, true);
  assert.equal(chat.draftText(), '', 'open composition is not overwritten');
  assert.equal(dom.box.value, 'ni');
  compose.imeEnd(dom.box);
});

test('refreshAttachments keeps #chat-space staged line and Compact availability current', async () => {
  reset();
  S.chat.messages = [
    { role: 'user', content: 'first', done: true },
    { role: 'assistant', content: 'answer one', done: true },
    { role: 'user', content: 'second', done: true },
    { role: 'assistant', content: 'answer two', done: true },
  ];
  chat.render();
  syncSpaceFromView();
  const stagedLine = () => dom.space.innerHTML.includes(i18n.t('chat.compact_files'));
  const compactDisabled = () => /data-action="chat-compact"[^>]*\bdisabled\b/.test(dom.space.innerHTML);
  assert.equal(stagedLine(), false, 'no staged line before a file is added');
  assert.equal(compactDisabled(), false, 'Compact starts enabled');

  const pending = textFile('pending.txt');
  await attach([pending.file]);
  assert.equal(stagedLine(), true, 'pending read shows the staged-files line');
  assert.equal(compactDisabled(), true, 'Compact is disabled while reading');

  // removing the pending entry refreshes space without a full render: Compact is back and the line is gone
  await actions['chat-attach-entry-remove']({ dataset: { id: entryIds(dom.area.innerHTML)[0] } });
  assert.equal(stagedLine(), false, 'removed pending entry clears the space line');
  assert.equal(compactDisabled(), false, 'Compact re-enables after pending removal');
  pending.resolve('late pending text');
  await tick();

  // a finished read stages an attachment: space refresh shows the line and keeps Compact disabled
  const finished = textFile('finished.txt');
  await attach([finished.file]);
  finished.resolve('finished text');
  await tick();
  assert.equal(stagedLine(), true, 'completed attachment shows the staged-files line');
  assert.equal(compactDisabled(), true, 'Compact stays disabled while an attachment is staged');
});

test('compaction does not start while a read is pending and stops when a read starts during it', async () => {
  reset();
  const compactable = () => [
    { role: 'user', content: 'first', done: true },
    { role: 'assistant', content: 'answer one', done: true },
    { role: 'user', content: 'second', done: true },
    { role: 'assistant', content: 'answer two', done: true },
  ];
  S.chat.messages = compactable();
  const pending = textFile('pending.txt');
  await attach([pending.file]);
  chatBehavior = () => { throw new Error('summary must not be requested while reading'); };
  const blocked = chat.summarize();
  await tick(4);
  assert.equal(chatRequests().length, 0, 'no summary request while a file is reading');
  assert.equal(S.chat.busy, false);
  assert.equal(S.chat.summary ?? null, null);
  await blocked;
  await actions['chat-attach-entry-remove']({ dataset: { id: entryIds(dom.area.innerHTML)[0] } });
  pending.resolve('late pending text');
  await tick();

  // a read started while compaction waits for its id invalidates current() and drops that compaction
  reset();
  S.chat.messages = compactable();
  let resolveSummaryId;
  chatBehavior = () => new Promise((r) => { resolveSummaryId = r; });
  chat.summarize();
  await tick(2);
  assert.equal(S.chat.busy, true, 'compaction started with no pending read');
  const late = textFile('late.txt');
  await attach([late.file]);
  resolveSummaryId('summary-id');
  await tick(6);
  assert.equal(S.chat.busy, false, 'compaction stopped when a read became pending');
  assert.equal(S.chat.summary ?? null, null);
  assert.equal(S.chat.summaryError ?? null, null);
  assert.equal(S.chat.messages.some((m) => m.role === 'system'), false, 'messages stay unchanged');
  assert.ok(calls.some(([cmd, req]) => cmd === 'chat_cancel' && req?.id === 'summary-id'), 'summary id was cancelled');
  await actions['chat-attach-entry-remove']({ dataset: { id: entryIds(dom.area.innerHTML)[0] } });
  late.resolve('late text');
  await tick();
});

test('adding a file focuses the composer once and read completion does not steal focus later', async () => {
  reset();
  const before = dom.box.focusCount;
  const pending = textFile('focus.txt');
  await attach([pending.file]);
  assert.equal(dom.box.focusCount, before + 1, 'addFiles focuses #chat-in once');
  pending.resolve('focus text');
  await tick();
  assert.equal(dom.box.focusCount, before + 1, 'read completion does not focus again');
});

test('clearChat releases the pending refusal recovery record after a successful send with an attachment', async () => {
  reset();
  const attached = textFile('record.txt');
  await attach([attached.file]);
  attached.resolve('private attachment text');
  await tick();
  typeDraft('SENT WITH ATTACHMENT');
  chatBehavior = () => 'ok-1';
  await actions['chat-send'](dom.sendBtn);
  assert.equal(chatRequests().length, 1);
  const sentChat = S.chat;
  assert.deepEqual(sentChat.attachments, []);
  assert.equal(chat.refusalRecoveryChat(), sentChat, 'the ordinary send keeps a record until cleared or answered');
  emit({ id: 'ok-1', delta: 'reply done', done: true });
  chat.update('chat');
  assert.equal(S.chat.busy, false, 'the turn finished successfully');
  assert.equal(chat.refusalRecoveryChat(), sentChat, 'a successful turn left no refusal to consume');
  chat.clearChat();
  assert.equal(chat.refusalRecoveryChat(), null, 'clearChat releases the record');
});

test('a late refusal of a cleared send never touches the new draft or clears the new recovery record', async () => {
  reset();
  let rejectOld;
  chatBehavior = () => new Promise((_, reject) => { rejectOld = reject; });
  typeDraft('OLD DRAFT');
  const oldAction = actions['chat-send'](dom.sendBtn);
  await tick(2);
  const oldChat = S.chat;
  assert.equal(chat.refusalRecoveryChat(), oldChat);
  chat.clearChat();
  assert.equal(chat.refusalRecoveryChat(), null);
  assert.notEqual(S.chat, oldChat);

  chatBehavior = () => 'new-1';
  typeDraft('NEW DRAFT');
  await actions['chat-send'](dom.sendBtn);
  const newChat = S.chat;
  assert.equal(chat.refusalRecoveryChat(), newChat);
  assert.equal(chat.draftText(), '');

  rejectOld(JSON.stringify({ code: 'chat_vision_required', params: {} }));
  await oldAction;
  assert.equal(oldChat.messages[0].refused, true, 'the old detached message is the only one marked');
  assert.equal(chat.draftText(), '', 'late old refusal does not write into the new draft');
  assert.equal(chat.refusalRecoveryChat(), newChat, 'late old refusal does not clear the new recovery');
  assert.equal(newChat.messages[0].refused, undefined);

  emit({ id: 'new-1', delta: '', done: true, error: { code: 'chat_vision_required', params: {} } });
  chat.update('chat');
  assert.equal(newChat.messages[0].refused, true);
  assert.equal(chat.draftText(), 'NEW DRAFT', 'the newer send still restores its own words in time');
  assert.equal(chat.refusalRecoveryChat(), null);
});
