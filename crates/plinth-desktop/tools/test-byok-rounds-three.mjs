// New targeted three-round synthetic tests against the actual Chat UI and a
// fake in-memory Tauri bridge. No environment variables, credentials, settings,
// session logs, real data, real IPC, network, or file writes are used.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const js = path.join(ui, 'js');

globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: false });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setTimeout = () => 1;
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

const store = await import(pathToFileURL(path.join(js, 'store.js')).href);
const chat = await import(pathToFileURL(path.join(js, 'screens/chat.js')).href);
const i18n = await import(pathToFileURL(path.join(js, 'i18n.js')).href);
const { S } = store;
const { actions } = chat;
const en = JSON.parse(readFileSync(path.join(ui, 'i18n', 'en.json'), 'utf8'));
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n', 'zh-CN.json'), 'utf8'));
i18n.setCatalogs({ 'zh-CN': zh, en });
i18n.setLanguage('en');
await store.wire();

const flush = async (n = 10) => { for (let i = 0; i < n; i++) await new Promise((r) => setImmediate(r)); };
const profile = { keyRef: 'ref-round-three', baseUrl: 'https://example.invalid/v1', model: 'M3' };

function decodeEntities(s) {
  return s.replace(/&(#x[0-9a-f]+|#\d+|amp|lt|gt|quot|apos);/gi, (m, e) => {
    if (e === 'amp') return '&';
    if (e === 'lt') return '<';
    if (e === 'gt') return '>';
    if (e === 'quot') return '"';
    if (e === 'apos') return "'";
    if (e[0] === '#') return String.fromCodePoint(Number(e[1].toLowerCase() === 'x' ? `0x${e.slice(2)}` : e.slice(1)));
    return m;
  });
}

// HTML parser visible text: input newlines normalize CRLF/CR to LF, entities
// decode, and one LF immediately after a <pre> start tag is ignored.
function visiblePreText(raw) {
  const text = decodeEntities(raw).replace(/\r\n?/g, '\n');
  return text.startsWith('\n') ? text.slice(1) : text;
}

const PREVIEW_RE = /<pre\b[^>]*\bid="byok-round-preview-text"[^>]*>([\s\S]*?)<\/pre>/;

function installView() {
  const view = fakeEl();
  let html = '';
  let box = null;
  let button = null;
  let checkbox = null;
  let previewButton = null;
  let previewNode = null;
  let previewText = null;
  Object.defineProperty(view, 'innerHTML', {
    get: () => html,
    set: (value) => {
      html = String(value);
      box = html.includes('id="byok-text"') ? new EventTarget() : null;
      if (html.includes('id="byok-review"')) {
        const self = new EventTarget();
        self.click = () => self.dispatchEvent(new Event('click'));
        button = self;
      } else button = null;
      if (html.includes('id="byok-use-previous"')) {
        const self = new EventTarget();
        self.checked = /\bid="byok-use-previous"[^>]*\bchecked\b/.test(html);
        checkbox = self;
      } else checkbox = null;
      if (html.includes('id="byok-round-preview"')) {
        const self = new EventTarget();
        self.click = () => self.dispatchEvent(new Event('click'));
        previewButton = self;
      } else previewButton = null;
      const match = html.match(PREVIEW_RE);
      previewText = match ? visiblePreText(match[1]) : null;
      previewNode = match
        ? { remove() { html = html.replace(PREVIEW_RE, ''); previewNode = null; previewText = null; } }
        : null;
    },
  });
  document.querySelector = (sel) => ({
    '[data-view=chat]': view,
    '#byok-text': box,
    '#byok-review': button,
    '#byok-use-previous': checkbox,
    '#byok-round-preview': previewButton,
    '#byok-round-preview-text': previewNode,
  })[sel] || null;
  return {
    view,
    get html() { return html; },
    get box() { return box; },
    get button() { return button; },
    get checkbox() { return checkbox; },
    get previewButton() { return previewButton; },
    get previewText() { return previewText; },
  };
}

const prepareLog = [];
const versionLog = [];
let currentReply = 'reply';

async function openVerifiedFixture() {
  currentReply = 'reply';
  let versionSeq = 0;
  let lastVersion = null;
  const usedVersions = new Set();
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
    if (cmd === 'byok_get_turn_version') {
      assert.equal(req, undefined, 'version read carries no request fields');
      versionSeq += 1;
      lastVersion = `opaque-version-${versionSeq}`;
      versionLog.push(lastVersion);
      return lastVersion;
    }
    if (cmd === 'byok_prepare_turn') {
      assert.deepEqual(Object.keys(req).sort(), ['expectedVersion', 'keyRef', 'text'], 'prepare request carries exact keyRef, text, expectedVersion fields');
      assert.equal(req.expectedVersion, lastVersion, 'prepare must use the immediately preceding per-transaction version');
      assert.equal(usedVersions.has(req.expectedVersion), false, 'opaque version is single-use per transaction');
      usedVersions.add(req.expectedVersion);
      prepareLog.push(req.text);
      return `ticket-${prepareLog.length}`;
    }
    if (cmd === 'byok_review_turn') return currentReply;
    if (cmd === 'byok_cancel_turn') return false;
    if (cmd === 'settings_get') return {};
    if (cmd === 'chat_send') return 'chat-synthetic-id';
    throw new Error(`unexpected bridge call ${cmd}`);
  };
  chat.destroy();
  chat.clearChat();
  calls.length = 0;
  prepareLog.length = 0;
  versionLog.length = 0;
  S.chat = {
    messages: [
      { role: 'user', content: 'LOCAL-USER-MARK', done: true, attachments: [{ name: 'private.txt', kind: 'text', text: 'LOCAL-ATTACHMENT-MARK' }] },
      { role: 'assistant', content: 'LOCAL-ANSWER-MARK', done: true },
      { role: 'system', content: 'LOCAL-SYSTEM-MARK', done: true },
    ],
    busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null,
  };
  S.instance = { state: 'stopped' };
  S.settings = { chat: {} };
  chat.onInput({ target: { id: 'chat-in', value: 'LOCAL-DRAFT-MARK' } });
  const view = installView();
  await actions['chat-byok']();
  await flush();
  return {
    view,
    setReply(r) { currentReply = r; },
    prepareLog,
    versions: versionLog,
  };
}

function typeInBox(view, value) {
  assert.ok(view.box, 'BYOK textarea should be rendered');
  view.box.value = value;
  view.box.dispatchEvent(new Event('input'));
}

function togglePrevious(view, checked) {
  assert.ok(view.checkbox, 'previous-round checkbox should be rendered after a completed round on the same target');
  view.checkbox.checked = checked;
  view.checkbox.dispatchEvent(new Event('change'));
}

function assertSameBytes(visible, sent, label) {
  const a = Buffer.from(visible, 'utf8');
  const b = Buffer.from(sent, 'utf8');
  assert.equal(a.length, b.length, `${label}: UTF-8 byte lengths differ (${a.length} vs ${b.length})`);
  assert.ok(a.equals(b), `${label}: UTF-8 bytes differ`);
  assert.equal(visible, sent, `${label}: text differs`);
}

function joined(previousRound, previousAsk, previousAnswer, draft) {
  return `Previous round (selected Q&A)\nUser:\n${previousAsk}\nAssistant:\n${previousAnswer}\nCurrent message (round ${previousRound + 1}):\n${draft}`;
}

test('three rounds: round 2 references round 1; round 3 selecting round 2 never recursively carries round 1', async () => {
  const f = await openVerifiedFixture();
  f.setReply('Answer one');
  typeInBox(f.view, 'Question one');
  f.view.button.click();
  await flush();
  assert.equal(f.prepareLog.length, 1);
  assert.equal(f.prepareLog[0], 'Question one');
  assert.deepEqual(f.versions, ['opaque-version-1'], 'round 1 review reads one opaque version');

  f.setReply('Answer two');
  typeInBox(f.view, 'Question two');
  assert.ok(f.view.html.includes('id="byok-use-previous"'));
  togglePrevious(f.view, true);
  const expected2 = joined(1, 'Question one', 'Answer one', 'Question two');
  assert.equal(f.view.previewText, expected2);
  const visible2 = f.view.previewText;
  assert.equal(f.prepareLog.length, 1, 'previewing/selecting must not prepare a request');
  f.view.button.click();
  await flush();
  assert.equal(f.prepareLog.length, 2);
  assert.equal(f.prepareLog[1], expected2);
  assert.deepEqual(f.versions, ['opaque-version-1', 'opaque-version-2'], 'round 2 review reads a fresh opaque version');
  assertSameBytes(visible2, f.prepareLog[1], 'round 2 host text');

  f.setReply('Answer three');
  typeInBox(f.view, 'Question three');
  togglePrevious(f.view, true);
  const expected3 = joined(2, 'Question two', 'Answer two', 'Question three');
  assert.equal(f.view.previewText, expected3);
  const visible3 = f.view.previewText;
  assert.equal(f.view.previewText.includes('Previous round (selected Q&A)'), true);
  assert.equal(f.view.previewText.match(/Previous round \(selected Q&A\)/g).length, 1);
  assert.equal(f.view.previewText.includes('Question one'), false);
  assert.equal(f.view.previewText.includes('Answer one'), false);
  assert.equal(f.view.previewText.includes('LOCAL-'), false);
  assertSameBytes(visible3, expected3, 'round 3 visible preview');
  const beforeSend = f.prepareLog.length;
  f.view.button.click();
  await flush();
  assert.equal(f.prepareLog.length, beforeSend + 1);
  assert.equal(f.prepareLog[2], expected3);
  assert.deepEqual(f.versions, ['opaque-version-1', 'opaque-version-2', 'opaque-version-3'], 'round 3 review reads a fresh opaque version');
  assertSameBytes(visible3, f.prepareLog[2], 'round 3 exact text');
});

test('deselecting the previous round sends only the current body', async () => {
  const f = await openVerifiedFixture();
  f.setReply('First answer');
  typeInBox(f.view, 'First question');
  f.view.button.click();
  await flush();
  assert.equal(f.prepareLog[0], 'First question');

  f.setReply('Second answer');
  typeInBox(f.view, 'Second question only');
  togglePrevious(f.view, true);
  assert.ok(f.view.previewText && f.view.previewText.includes('First answer'));
  togglePrevious(f.view, false);
  assert.equal(f.view.previewText, null);
  assert.equal(f.view.html.includes('id="byok-round-preview-text"'), false);
  assert.equal(f.view.checkbox.checked, false);
  const before = f.prepareLog.length;
  f.view.button.click();
  await flush();
  assert.equal(f.prepareLog.length, before + 1);
  assert.equal(f.prepareLog.at(-1), 'Second question only');
  assert.equal(f.prepareLog.at(-1).includes('First question'), false);
  assert.equal(f.prepareLog.at(-1).includes('First answer'), false);
  assert.equal(f.prepareLog.at(-1).includes('Previous round'), false);
});

test('LF and Unicode: complete visible preview is byte-identical to the text handed to the host, including a leading LF', async () => {
  const firstAsk = '\n第一行 & <tag> "quote" \'apostrophe\' 🚀 e\u0301\n第二行\n';
  const firstAnswer = '回答一\n第二行 😀 & <ok> "x"\n';
  const secondAsk = '第二问\n  保留空格\t和 🚀\n';
  const secondAnswer = '回答二\n';
  const f = await openVerifiedFixture();
  f.setReply(firstAnswer);
  typeInBox(f.view, firstAsk);
  f.view.previewButton.click();
  assert.ok(f.view.previewText !== null, 'default no-history preview should be visible');
  const visibleFirst = f.view.previewText;
  assert.ok(visibleFirst.length > 0);
  assertSameBytes(visibleFirst, firstAsk, 'first-round preview');
  f.view.button.click();
  await flush();
  assert.equal(f.prepareLog.length, 1);
  assertSameBytes(visibleFirst, f.prepareLog[0], 'first-round host text');
  assert.equal(f.prepareLog[0], firstAsk);
  assert.equal(f.prepareLog[0].includes('LOCAL-'), false);

  f.setReply(secondAnswer);
  typeInBox(f.view, secondAsk);
  togglePrevious(f.view, true);
  const expected = joined(1, firstAsk, firstAnswer, secondAsk);
  assert.ok(f.view.previewText !== null);
  const visibleSecond = f.view.previewText;
  assertSameBytes(visibleSecond, expected, 'second-round preview');
  f.view.button.click();
  await flush();
  assert.equal(f.prepareLog.length, 2);
  assertSameBytes(visibleSecond, f.prepareLog[1], 'second-round host text');
  assert.equal(f.prepareLog[1], expected);
  const bytes = Buffer.from(f.prepareLog[1], 'utf8');
  assert.ok(bytes.length > firstAsk.length + secondAsk.length, 'multi-byte Unicode must not be collapsed');
  assert.ok(bytes.toString('utf8').endsWith(`Current message (round 2):\n${secondAsk}`));
});

test('default has no history; editing requires fresh preview; over-limit Unicode payload is never silently truncated', async () => {
  const f = await openVerifiedFixture();
  f.setReply('First answer');
  typeInBox(f.view, 'Question first');
  f.view.button.click();
  await flush();
  assert.equal(f.prepareLog.length, 1);
  assert.equal(f.prepareLog[0], 'Question first');

  const hugeAnswer = `${'答'.repeat(22000)}\n${'🚀'.repeat(22000)}\n尾答`;
  assert.ok(hugeAnswer.length > 65535, 'fixture answer should exceed 65535 UTF-16 units');
  assert.ok(Buffer.byteLength(hugeAnswer, 'utf8') > 131072, 'fixture answer should exceed 128 KiB UTF-8');
  f.setReply(hugeAnswer);
  const secondAsk = '第二轮正文\n默认无历史';
  typeInBox(f.view, secondAsk);
  assert.equal(f.view.html.includes('id="byok-use-previous" checked'), false);
  f.view.previewButton.click();
  const visibleSecond = f.view.previewText;
  assertSameBytes(visibleSecond, secondAsk, 'default no-history preview');
  f.view.button.click();
  await flush();
  assert.equal(f.prepareLog.length, 2);
  assertSameBytes(visibleSecond, f.prepareLog[1], 'default no-history host text');
  assert.equal(f.prepareLog[1], secondAsk);
  assert.equal(f.prepareLog[1].includes('Question first'), false);
  assert.equal(f.prepareLog[1].includes('First answer'), false);

  const hugeDraft = `开头\n${'草'.repeat(22000)}\n${'🧪'.repeat(3000)}\n意外尾部标记`;
  f.setReply('Third answer');
  typeInBox(f.view, hugeDraft);
  togglePrevious(f.view, true);
  const expectedBeforeEdit = joined(2, secondAsk, hugeAnswer, hugeDraft);
  assert.ok(f.view.previewText !== null);
  const visibleBeforeEdit = f.view.previewText;
  assert.ok(visibleBeforeEdit.length > 65535, 'assembled preview should exceed 65535 UTF-16 units');
  assert.ok(Buffer.byteLength(visibleBeforeEdit, 'utf8') > 196608, 'assembled preview should exceed 192 KiB UTF-8');
  assert.equal(visibleBeforeEdit.includes('意外尾部标记'), true);
  assert.equal(visibleBeforeEdit.includes('尾答'), true);
  assert.equal(visibleBeforeEdit.includes('Question first'), false);
  assert.equal(visibleBeforeEdit.includes('First answer'), false);
  assertSameBytes(visibleBeforeEdit, expectedBeforeEdit, 'over-limit preview before edit');

  const editedDraft = `${hugeDraft}\n编辑后尾部`;
  typeInBox(f.view, editedDraft);
  assert.equal(f.view.previewText, null);
  assert.equal(f.view.html.includes('id="byok-round-preview-text"'), false);
  const beforeBlockedReview = f.prepareLog.length;
  f.view.button.click();
  await flush();
  assert.equal(f.prepareLog.length, beforeBlockedReview, 'editing must not send without a fresh preview');

  f.view.previewButton.click();
  const expectedEdited = joined(2, secondAsk, hugeAnswer, editedDraft);
  assert.ok(f.view.previewText !== null);
  const visibleAfterEdit = f.view.previewText;
  assert.equal(visibleAfterEdit.includes('编辑后尾部'), true);
  assert.equal(visibleAfterEdit.includes('意外尾部标记'), true);
  assertSameBytes(visibleAfterEdit, expectedEdited, 'over-limit preview after edit');
  f.view.button.click();
  await flush();
  assert.equal(f.prepareLog.length, beforeBlockedReview + 1);
  assert.equal(f.prepareLog.at(-1), expectedEdited);
  assertSameBytes(visibleAfterEdit, f.prepareLog.at(-1), 'over-limit host text');
  assert.ok(Buffer.from(f.prepareLog.at(-1), 'utf8').length > 196608, 'host text must remain complete');
});
