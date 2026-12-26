// A refused turn must not poison the conversation (issue #282).
//
// Before the fix, a picture the backend refused stayed in the history with its attachments, and every later request
// was built from that history — so one refused picture made every following plain text turn fail too, and the words
// the person typed were gone with it.
//
// What is pinned here:
//  * a refused message stays on screen (the conversation is not rewritten behind the person's back) and is marked;
//  * it is never sent again with the history, so the next plain text turn goes out cleanly;
//  * its words come back to the composer as a draft, so nothing typed is lost;
//  * the same rule holds when the command itself refuses (no id, no event).
//
// The real store.js, api.js and screens/chat.js run in Node (the temp-copy loading tools/test-chat-race.mjs uses).
// Run: node --test tools/test-chat-refusal-282.mjs
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, writeFileSync, cpSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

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
const fakeEl = () => ({
  classList: { add() {}, remove() {}, contains: () => false }, style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0,
  append() {}, remove() {}, animate: () => ({ finished: Promise.resolve() }), addEventListener() {}, setAttribute() {}, getAttribute: () => null,
  querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
});
// the chat screen itself: render() writes into it, so the refusal path can redraw the way the page does
const chatEl = { ...fakeEl(), innerHTML: '', hidden: false };
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } }, hidden: false, addEventListener() {},
  querySelector: (sel) => (sel === '[data-view=chat]' ? chatEl : null),
  querySelectorAll: () => [], createElement: () => fakeEl(), body: fakeEl(),
};

const calls = [];
const listeners = {};
let chatBehavior = null; // (messages) => id | throws; set per test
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

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-chat-refusal-'));
for (const f of ['motion.js', 'util.js', 'routes.js', 'i18n.js', 'api.js', 'store.js', 'downloadreg.js', 'libroot.js', 'chat-context.js', 'attachments.js', 'compose.js', 'service-discovery.mjs']) {
  writeFileSync(path.join(dir, f), readFileSync(path.join(js, f), 'utf8'));
}
cpSync(path.join(js, 'screens'), path.join(dir, 'screens'), { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const store = await import(new URL(`file:///${path.join(dir, 'store.js').replace(/\\/g, '/')}`));
const chat = await import(new URL(`file:///${path.join(dir, 'screens/chat.js').replace(/\\/g, '/')}`));
const { S } = store;
await store.wire();

const picture = { kind: 'image', name: 'shot.png', size: 3, mime: 'image/png', url: 'data:image/png;base64,AAAA' };
const sentMessages = () => calls.filter(([cmd]) => cmd === 'chat_send').map(([, req]) => req.messages);

function reset() {
  S.chat = { messages: [], busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null };
  S.instance = { state: 'running', name: 'm' };
  calls.length = 0;
  chatBehavior = () => 'chat-1';
}

test('a refused picture is never sent again, and the next plain text turn goes out', async () => {
  reset();
  S.chat.attachments = [picture];
  const pending = chat.send('what is in this picture?');
  assert.equal(await pending, true);
  // the backend refused the turn: the picture cannot be read by this model
  emit({ id: 'chat-1', delta: '', done: true, error: { code: 'chat_vision_required', params: { model: 'm' } } });
  chat.update('chat');

  // the conversation keeps the message (it is not rewritten behind the person's back) and says it was not sent
  const user = S.chat.messages.find((m) => m.role === 'user');
  assert.equal(user.refused, true, 'the refused message is marked');
  assert.equal(user.attachments.length, 1, 'the picture is still on the message, not thrown away');
  assert.equal(chat.draftText(), 'what is in this picture?', 'the words come back to the composer');

  // the next turn is plain text, and the refused picture is not in the request any more
  const before = sentMessages().length;
  chatBehavior = () => 'chat-2';
  S.chat.busy = false;
  assert.equal(await chat.send('never mind, say hello'), true);
  const sent = sentMessages()[before];
  assert.ok(sent, 'the plain text turn was sent');
  assert.equal(sent.some((m) => (m.attachments || []).length), false, `no attachment rides along: ${JSON.stringify(sent)}`);
  assert.ok(sent.some((m) => m.content === 'never mind, say hello'), 'the new words are there');
  assert.equal(sent.some((m) => m.content === 'what is in this picture?'), false, 'the refused message is not resent');
});

test('a command that refuses the turn follows the same rule', async () => {
  reset();
  S.chat.attachments = [picture];
  chatBehavior = () => { throw JSON.stringify({ code: 'chat_vision_required', params: { model: 'm' } }); };
  const r = await chat.send('look at this');
  assert.equal(r, false);
  const user = S.chat.messages.find((m) => m.role === 'user');
  assert.equal(user.refused, true, 'the refused message is marked');
  assert.equal(chat.draftText(), 'look at this', 'the words come back to the composer');
  // and the next turn does not carry the picture
  chatBehavior = () => 'chat-3';
  S.chat.busy = false;
  await chat.send('plain text');
  const sent = sentMessages().at(-1);
  assert.equal(sent.some((m) => (m.attachments || []).length), false, 'the refused picture is not resent');
});

test('an ordinary failure is not a refusal: the message stays a normal turn', async () => {
  reset();
  chatBehavior = () => { throw JSON.stringify({ code: 'chat_gateway_down', params: {} }); };
  await chat.send('hello');
  const user = S.chat.messages.find((m) => m.role === 'user');
  assert.equal(user.refused, undefined, 'a gateway failure is not an attachment refusal');
  // and the refusal wording exists in both languages, because the page says it on the message
  const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
  const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));
  assert.ok(en['chat.turn_refused'] && zh['chat.turn_refused']);
});
