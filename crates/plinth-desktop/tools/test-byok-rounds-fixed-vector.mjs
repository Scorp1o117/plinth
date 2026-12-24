// Targeted real-frontend / synthetic-bridge test for the built-in two-round BYOK
// preview and stage text using one fixed, independently pre-written JSON vector
// shared with the host confirmation fixture. No WebView, real IPC, network,
// credentials, settings, models or user data.
import assert from 'node:assert/strict';
import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const js = path.join(ui, 'js');
const vector = JSON.parse(readFileSync(path.join(here, 'byok-rounds-fixed-vector.json'), 'utf8'));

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

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-byok-rounds-vector-'));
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
i18n.setLanguage('en');
await store.wire();
rmSync(dir, { recursive: true, force: true });

const flush = async (n = 6) => { for (let i = 0; i < n; i++) await new Promise((r) => setImmediate(r)); };
const profile = { keyRef: 'ref-fixed-vector', baseUrl: 'https://example.invalid/v1', model: 'M-FIXED' };
const localDraft = 'LOCAL-DRAFT-MUST-STAY-OUTSIDE';

function decodeHtml(s) {
  return s.replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&quot;/g, '"').replace(/&#39;/g, "'").replace(/&amp;/g, '&');
}

function installView() {
  const view = fakeEl();
  let html = '';
  let box = null;
  let button = null;
  let checkbox = null;
  let previewButton = null;
  let previewNode = null;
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
        self.checked = html.includes('id="byok-use-previous" checked');
        checkbox = self;
      } else checkbox = null;
      if (html.includes('id="byok-round-preview"')) {
        const self = new EventTarget();
        self.click = () => self.dispatchEvent(new Event('click'));
        previewButton = self;
      } else previewButton = null;
      previewNode = html.includes('id="byok-round-preview-text"')
        ? { remove() { html = html.replace(/<pre[^>]*id="byok-round-preview-text"[\s\S]*?<\/pre>/, ''); } }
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
    get html() { return html; },
    get box() { return box; },
    get button() { return button; },
    get checkbox() { return checkbox; },
    get previewButton() { return previewButton; },
  };
}

function previewText(active) {
  const match = active.html.match(/id="byok-round-preview-text"[^>]*>([\s\S]*?)<\/pre>/);
  return match ? decodeHtml(match[1]) : null;
}

const EXPECTED_RAW_UTF8_BYTES = 456;
const EXPECTED_RAW_LF_OFFSETS = [29, 35, 105, 136, 147, 220, 244, 271, 311, 372, 434];
function assertRawPreviewUtf8(label, text) {
  const bytes = Buffer.from(text, 'utf8');
  assert.equal(bytes.length, EXPECTED_RAW_UTF8_BYTES, `${label}: raw preview UTF-8 byte length must be 456`);
  assert.equal(text.includes('\r'), false, `${label}: raw preview text must contain no CR`);
  assert.equal(bytes.filter((b) => b === 0x0d).length, 0, `${label}: raw preview UTF-8 CR byte count must be 0`);
  const lfOffsets = [];
  for (let i = 0; i < bytes.length; i += 1) {
    if (bytes[i] === 0x0a) lfOffsets.push(i);
  }
  assert.deepEqual(lfOffsets, EXPECTED_RAW_LF_OFFSETS,
    `${label}: raw preview must have 11 LF at exact zero-based UTF-8 byte offsets`);
}

async function resetFixture() {
  const replies = [];
  const versions = [];
  let versionSeq = 0;
  let lastVersion = null;
  const usedVersions = new Set();
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
    if (cmd === 'byok_get_turn_version') {
      assert.equal(req, undefined, 'version read carries no request fields');
      versionSeq += 1;
      lastVersion = `opaque-version-${versionSeq}`;
      versions.push(lastVersion);
      return lastVersion;
    }
    if (cmd === 'byok_prepare_turn') {
      assert.deepEqual(Object.keys(req).sort(), ['expectedVersion', 'keyRef', 'text'], 'prepare request carries exact keyRef, text, expectedVersion fields');
      assert.equal(req.expectedVersion, lastVersion, 'prepare must use the immediately preceding per-transaction version');
      assert.equal(usedVersions.has(req.expectedVersion), false, 'opaque version is single-use per transaction');
      usedVersions.add(req.expectedVersion);
      return `ticket-${calls.filter(([c]) => c === 'byok_prepare_turn').length}`;
    }
    if (cmd === 'byok_review_turn') return replies.shift() ?? 'unexpected-reply';
    if (cmd === 'byok_cancel_turn') return false;
    if (cmd === 'settings_get') return {};
    throw new Error(`unexpected bridge call ${cmd}`);
  };
  chat.destroy();
  chat.clearChat();
  calls.length = 0;
  S.chat = {
    messages: [
      { role: 'user', content: 'LOCAL-HISTORY-MUST-STAY-OUTSIDE', done: true },
      { role: 'assistant', content: 'LOCAL-ANSWER-MUST-STAY-OUTSIDE', done: true },
      { role: 'system', content: 'LOCAL-SYSTEM-MUST-STAY-OUTSIDE', done: true },
    ],
    busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null,
  };
  S.instance = { state: 'stopped' };
  S.settings = { chat: {} };
  chat.onInput({ target: { id: 'chat-in', value: localDraft } });
  const active = installView();
  i18n.setLanguage('en');
  await actions['chat-local']();
  await actions['chat-byok']();
  await flush();
  return { active, replies, versions };
}

function typeAndSubmit(active, text) {
  active.box.value = text;
  active.box.dispatchEvent(new Event('input'));
  active.button.click();
}

test('fixed vector: selected previous round renders the complete expected preview and stages exactly that text, excluding unselected-history sentinels', async () => {
  const { active, replies, versions } = await resetFixture();
  assert.ok(active.box, 'verified BYOK preview rendered');
  assert.equal(active.box.value, '', 'preview starts with no draft');

  // Round 1 carries explicit unselected-history sentinels. It must never be selected
  // by round 3 (which only offers the latest completed round as previous) and must
  // never leak into preview or stage input.
  replies.push(vector.unselectedOlderRoundAnswer);
  typeAndSubmit(active, vector.unselectedOlderRoundAsk);
  await flush();
  assert.match(active.html, new RegExp(vector.unselectedOlderRoundAnswer.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')), 'round 1 answer displayed after explicit completion');

  // Round 2 becomes the latest completed round; its fixed ask/answer form the
  // selectable previous Q&A for round 3.
  replies.push(vector.previousAnswer);
  typeAndSubmit(active, vector.previousAsk);
  await flush();
  let prepared = calls.filter(([cmd]) => cmd === 'byok_prepare_turn');
  assert.equal(prepared.length, 2);
  assert.deepEqual(versions, ['opaque-version-1', 'opaque-version-2'], 'rounds 1 and 2 read independent opaque versions');
  assert.equal(prepared[0][1].expectedVersion, 'opaque-version-1');
  assert.equal(prepared[1][1].expectedVersion, 'opaque-version-2');
  assert.equal(prepared[1][1].text, vector.previousAsk, 'round 2 default no-history stage is only its ask');
  assert.equal(prepared[1][1].text.includes(vector.unselectedOlderRoundAsk), false, 'round 2 stage excludes older sentinel');
  assert.ok(active.checkbox, 'previous-round checkbox is offered on round 3');

  // Round 3 draft is the fixed LF/Unicode/quotes/backslash text. First confirm the
  // default no-history preview contains only the current draft (and no history).
  active.box.value = vector.currentText;
  active.box.dispatchEvent(new Event('input'));
  assert.equal(active.checkbox.checked, false, 'previous round unchecked by default');
  active.previewButton.click();
  const defaultPreview = previewText(active);
  assert.equal(defaultPreview, vector.currentText, 'default preview is exactly the current draft');
  assert.equal(defaultPreview.includes(vector.previousAsk), false, 'default preview excludes previous ask');
  assert.equal(defaultPreview.includes(vector.previousAnswer), false, 'default preview excludes previous answer');
  for (const sentinel of [vector.unselectedOlderRoundAsk, vector.unselectedOlderRoundAnswer, vector.unselectedHistorySentinel]) {
    assert.equal(defaultPreview.includes(sentinel), false, `default preview excludes unselected sentinel ${sentinel}`);
  }

  // Explicitly select the previous completed round: the real UI must render the
  // complete pre-written expected preview, with LF preserved in preview text.
  active.checkbox.checked = true;
  active.checkbox.dispatchEvent(new Event('change'));
  assert.equal(active.checkbox.checked, true, 'previous round checked');
  const selectedPreview = previewText(active);
  assertRawPreviewUtf8('selected preview', selectedPreview);
  assert.equal(selectedPreview, vector.expectedPreview, 'selected preview equals independently pre-written vector exactly');
  assert.equal(selectedPreview.includes('\r'), false, 'preview text keeps LF and has no CR');
  for (const sentinel of [vector.unselectedOlderRoundAsk, vector.unselectedOlderRoundAnswer, vector.unselectedHistorySentinel, 'LOCAL-HISTORY-MUST-STAY-OUTSIDE', localDraft]) {
    assert.equal(selectedPreview.includes(sentinel), false, `selected preview excludes ${sentinel}`);
  }
  assert.equal(selectedPreview.includes('Previous round (selected Q&A)'), true);
  assert.equal(selectedPreview.includes(vector.previousAsk), true);
  assert.equal(selectedPreview.includes(vector.previousAnswer), true);
  assert.equal(selectedPreview.includes(vector.currentText), true);

  // Stage/review must pass exactly that shown preview text (not the draft alone,
  // not reconstructed text) to the synthetic host bridge. No chat_send/local
  // history is sent.
  const beforeStage = calls.length;
  active.button.click();
  await flush();
  const stage = calls.slice(beforeStage).filter(([cmd]) => cmd === 'byok_prepare_turn');
  assert.equal(stage.length, 1, 'one explicit stage/review call after preview');
  assertRawPreviewUtf8('prepared text', stage[0][1].text);
  assert.deepEqual(versions, ['opaque-version-1', 'opaque-version-2', 'opaque-version-3'], 'round 3 reads a fresh independent opaque version');
  assert.deepEqual(stage[0][1], { keyRef: profile.keyRef, text: vector.expectedPreview, expectedVersion: 'opaque-version-3' },
    'byok_prepare_turn receives exactly the full fixed preview text and expectedVersion');
  assert.equal(stage[0][1].text.includes(vector.unselectedOlderRoundAsk), false, 'stage excludes older round ask sentinel');
  assert.equal(stage[0][1].text.includes(vector.unselectedOlderRoundAnswer), false, 'stage excludes older round answer sentinel');
  assert.equal(stage[0][1].text.includes(vector.unselectedHistorySentinel), false, 'stage excludes history sentinel');
  assert.equal(stage[0][1].text.includes('LOCAL-HISTORY-MUST-STAY-OUTSIDE'), false, 'stage excludes local history');
  assert.equal(calls.some(([cmd]) => cmd === 'chat_send' || cmd === 'set_settings'), false, 'no local chat_send or settings write');
  assert.equal(chat.draftText(), localDraft, 'local draft untouched');

  // The stage request body is JSON-encoded for transport, while the preview text
  // itself keeps raw LF, quotes and backslashes. Show the explicit difference.
  const jsonBody = JSON.stringify({ model: profile.model, stream: false, messages: [{ role: 'user', content: vector.expectedPreview }] });
  assert.equal(JSON.parse(jsonBody).messages[0].content, vector.expectedPreview, 'JSON wire encoding round-trips the raw preview text');
  assert.equal(jsonBody.includes('\n'), false, 'transport JSON escapes raw LF as \\n');
  assert.equal(jsonBody.includes('\\n'), true, 'transport JSON contains escaped newline sequences');
  assert.equal(jsonBody.includes('\\"'), true, 'transport JSON contains escaped quote sequences');
  assert.ok(jsonBody.includes('\\\\'), 'transport JSON contains escaped backslash sequences');
});
