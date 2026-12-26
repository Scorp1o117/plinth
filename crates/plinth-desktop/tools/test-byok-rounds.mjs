// New targeted Node synthetic tests for explicit two-round BYOK Chat context
// selection and per-round preview. Real frontend modules + in-memory synthetic
// Tauri bridge only; no real WebView/Tauri IPC/network/credentials/user data.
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

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-byok-rounds-'));
process.on('exit', () => { try { rmSync(dir, { recursive: true, force: true }); } catch {} });
for (const file of ['motion.js', 'util.js', 'routes.js', 'i18n.js', 'api.js', 'store.js', 'downloadreg.js', 'libroot.js', 'chat-context.js', 'attachments.js', 'service-discovery.mjs', 'compose.js']) {
  writeFileSync(path.join(dir, file), readFileSync(path.join(js, file)));
}
cpSync(path.join(js, 'screens'), path.join(dir, 'screens'), { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const store = await import(pathToFileURL(path.join(dir, 'store.js')).href);
const chat = await import(pathToFileURL(path.join(dir, 'screens/chat.js')).href);
const { byokChanges } = await import(pathToFileURL(path.join(dir, 'api.js')).href);
const roundsModule = await import(pathToFileURL(path.join(dir, 'screens/byok-rounds.mjs')).href);
const i18n = await import(pathToFileURL(path.join(dir, 'i18n.js')).href);
const { S } = store;
const { actions } = chat;
const en = JSON.parse(readFileSync(path.join(ui, 'i18n', 'en.json'), 'utf8'));
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n', 'zh-CN.json'), 'utf8'));
i18n.setCatalogs({ 'zh-CN': zh, en });
i18n.setLanguage('en');
await store.wire();

const flush = async (n = 6) => { for (let i = 0; i < n; i++) await new Promise((r) => setImmediate(r)); };
const profile = { keyRef: 'ref-round-round', baseUrl: 'https://example.invalid/v1', model: 'M' };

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
    view,
    get html() { return html; },
    get box() { return box; },
    get button() { return button; },
    get checkbox() { return checkbox; },
    get previewButton() { return previewButton; },
  };
}

async function resetToVerified() {
  handler = async () => undefined;
  chat.destroy();
  chat.clearChat();
  calls.length = 0;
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
  let verify = async () => profile;
  let versionSeq = 0;
  let lastVersion = null;
  const usedVersions = new Set();
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return verify(req);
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
      return req.text;
    }
    if (cmd === 'byok_review_turn') return 'reply';
    if (cmd === 'byok_cancel_turn') return false;
    throw new Error(`unexpected bridge call ${cmd}`);
  };
  return { view, setVerify(fn) { verify = fn; } };
}

test('pure local state: explicit selection, per-round preview, stale edit/target invalid, no local history in text', () => {
  const r = roundsModule.createByokRoundState();
  r.setTarget('target-a');
  r.editDraft('First question');
  const first = r.previewRound();
  assert.equal(first.text, 'First question');
  const saved = r.completeRound(first, 'First answer');
  assert.equal(saved.ask, 'First question');
  assert.equal(saved.answer, 'First answer');
  assert.equal(r.state.draft, '');
  assert.equal(r.state.includePrevious, false);
  assert.equal(r.state.previousRound.ask, 'First question');

  r.editDraft('Second question');
  assert.equal(r.state.includePrevious, false);
  const withoutHistory = r.previewRound();
  assert.equal(withoutHistory.includesPrevious, false);
  assert.equal(withoutHistory.text.includes('First question'), false);
  assert.equal(withoutHistory.text, 'Second question');

  assert.equal(r.setIncludePrevious(true, 'wrong-id'), false);
  assert.equal(r.setIncludePrevious(true, 'round-1'), true);
  const included = r.previewRound();
  assert.equal(included.includesPrevious, true);
  assert.equal(included.selectedRoundId, 'round-1');
  assert.ok(included.text.includes('Previous round (selected Q&A)'));
  assert.ok(included.text.includes('First question'));
  assert.ok(included.text.includes('First answer'));
  assert.ok(included.text.includes('Second question'));

  // Edit invalidates preview; advancing without fresh preview is rejected.
  r.editDraft('Second question edited');
  assert.equal(r.isCurrentPreview(included), false);
  assert.throws(() => r.completeRound(included, 'late'), /stale_preview/);
  const edited = r.previewRound();
  assert.ok(edited.text.includes('Second question edited'));
  assert.ok(edited.text.includes('First answer'));

  // Target change clears explicit selection.
  r.setTarget('target-b');
  assert.equal(r.state.targetKey, 'target-b');
  assert.equal(r.state.includePrevious, false);
  assert.equal(r.state.selectedRoundId, null);
  assert.equal(r.state.previousRound, null);
  assert.equal(r.state.rounds.length, 0);

  // Same question never implicitly includes previous round; request text never contains local history.
  r.editDraft('Second question edited');
  assert.equal(r.previewRound().includesPrevious, false);
  assert.equal(JSON.stringify(r.previewRound()).includes('LOCAL-HISTORY'), false);
});


async function openVerifiedFixture(replyText = 'reply') {
  const view = installView();
  let currentProfile = profile;
  let currentReply = replyText;
  let versionSeq = 0;
  let lastVersion = null;
  const usedVersions = new Set();
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return currentProfile;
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
      return req.text;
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
  await actions['chat-byok']();
  await flush();
  return {
    view,
    setProfile(p) { currentProfile = p; },
    setReply(r) { currentReply = r; },
  };
}

function typeInBox(view, value) {
  view.box.value = value;
  view.box.dispatchEvent(new Event('input'));
}

function togglePrevious(view, checked) {
  assert.ok(view.checkbox, 'previous-round checkbox should be rendered after a completed round on same target');
  view.checkbox.checked = checked;
  view.checkbox.dispatchEvent(new Event('change'));
}

test('two rounds: default no history; explicit previous round is included in preview and sent text; edits need fresh preview', async () => {
  const f = await openVerifiedFixture('First answer');
  assert.ok(f.view.box, 'BYOK textarea rendered');
  typeInBox(f.view, 'First question');
  f.view.button.click();
  await flush();
  let prepareCalls = calls.filter(([cmd]) => cmd === 'byok_prepare_turn');
  assert.equal(prepareCalls.length, 1);
  assert.equal(prepareCalls[0][1].text, 'First question');
  assert.equal(prepareCalls[0][1].expectedVersion, 'opaque-version-1');
  assert.equal(prepareCalls[0][1].text.includes('LOCAL-'), false);
  assert.equal(f.view.html.includes('First answer'), true);

  // Second round: previous round is available, but default must not include it.
  f.setReply('Second answer');
  typeInBox(f.view, 'Second question');
  assert.ok(f.view.html.includes('id="byok-use-previous"'));
  f.view.button.click();
  await flush();
  prepareCalls = calls.filter(([cmd]) => cmd === 'byok_prepare_turn');
  assert.equal(prepareCalls.length, 2);
  assert.equal(prepareCalls[1][1].text, 'Second question');
  assert.equal(prepareCalls[1][1].expectedVersion, 'opaque-version-2');
  assert.equal(prepareCalls[1][1].text.includes('First question'), false);
  assert.equal(prepareCalls[1][1].text.includes('First answer'), false);
  assert.equal(f.view.html.includes('Second answer'), true);

  // Select previous round explicitly -> preview is rendered, no request sent yet.
  typeInBox(f.view, 'Third question');
  togglePrevious(f.view, true);
  const beforeSelect = calls.length;
  assert.equal(calls.slice(beforeSelect).some(([cmd]) => cmd === 'byok_prepare_turn'), false);
  assert.ok(f.view.html.includes('id="byok-round-preview-text"'));
  const shownPreview = f.view.html.match(/id="byok-round-preview-text"[^>]*>([\s\S]*?)<\/pre>/)[1]
    .replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&amp;/g, '&').replace(/&#39;/g, "'").replace(/&quot;/g, '"');
  assert.ok(shownPreview.includes('Previous round (selected Q&A)'));
  assert.ok(shownPreview.includes('Second question'));
  assert.ok(shownPreview.includes('Second answer'));
  assert.ok(shownPreview.includes('Third question'));
  assert.equal(shownPreview.includes('LOCAL-'), false);

  // Edit invalidates the shown preview; review without another explicit
  // preview click must send nothing (editing requires fresh confirmation).
  typeInBox(f.view, 'Third question edited');
  assert.equal(f.view.html.includes('id="byok-round-preview-text"'), false);
  const beforeStaleReview = calls.length;
  f.view.button.click();
  await flush();
  assert.equal(calls.slice(beforeStaleReview).some(([cmd]) => cmd === 'byok_prepare_turn'), false);

  // Fresh preview then review sends exactly the shown text once.
  f.view.previewButton.click();
  assert.ok(f.view.html.includes('id="byok-round-preview-text"'));
  assert.ok(f.view.html.includes('Third question edited'));
  const refreshedPreview = f.view.html.match(/id="byok-round-preview-text"[^>]*>([\s\S]*?)<\/pre>/)[1]
    .replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&amp;/g, '&').replace(/&#39;/g, "'").replace(/&quot;/g, '"');
  assert.ok(refreshedPreview.includes('Third question edited'));
  assert.ok(refreshedPreview.includes('Second answer'));
  f.view.button.click();
  await flush();
  prepareCalls = calls.filter(([cmd]) => cmd === 'byok_prepare_turn');
  assert.equal(prepareCalls.length, 3);
  assert.equal(prepareCalls[2][1].text, refreshedPreview);
  assert.equal(prepareCalls[2][1].expectedVersion, 'opaque-version-3');
  assert.equal(calls.filter(([cmd]) => cmd === 'byok_get_turn_version').length, 3, 'three explicit reviews read exactly three opaque versions in total');
  assert.equal(prepareCalls[2][1].text.includes('First question'), false);
});

test('target change clears the explicit previous-round choice and local chat stays independent', async () => {
  const f = await openVerifiedFixture('Answer A');
  typeInBox(f.view, 'Question A');
  const beforeFirstReview = calls.length;
  f.view.button.click();
  await flush();
  assert.deepEqual(calls.slice(beforeFirstReview).map(([cmd]) => cmd), ['byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn'], 'first explicit review reads one version then prepares and reviews once');
  typeInBox(f.view, 'Question B');
  assert.ok(f.view.html.includes('id="byok-use-previous"'));
  togglePrevious(f.view, true);
  assert.ok(f.view.html.includes('Question A'));

  // Re-enter preview on a different verified target: previous rounds belong to old target and are not offered.
  f.setProfile({ keyRef: 'ref-round-round-b', baseUrl: 'https://other.invalid/v1', model: 'M2' });
  chat.destroy();
  assert.equal(S.chat.messages[0].content, 'LOCAL-USER-MARK');
  assert.equal(S.chat.messages[1].content, 'LOCAL-ANSWER-MARK');
  assert.equal(S.chat.messages[2].content, 'LOCAL-SYSTEM-MARK');
  assert.equal(chat.draftText(), 'LOCAL-DRAFT-MARK');
  await actions['chat-byok']();
  await flush();
  assert.equal(f.view.html.includes('id="byok-use-previous"'), false);
  typeInBox(f.view, 'Question C');
  const beforeSecondReview = calls.length;
  f.view.button.click();
  await flush();
  const secondReview = calls.slice(beforeSecondReview);
  assert.deepEqual(secondReview.map(([cmd]) => cmd), ['byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn'], 'second explicit review reads one version then prepares and reviews once');
  assert.equal(secondReview[1][1].expectedVersion, 'opaque-version-2', 'fresh target review uses second opaque version');
  const prepareCalls = calls.filter(([cmd]) => cmd === 'byok_prepare_turn');
  const last = prepareCalls.at(-1);
  assert.equal(last[1].text, 'Question C');
  assert.equal(last[1].text.includes('Question A'), false);
});

test('same-target recheck clears stale selection/preview and defaults to no history', async () => {
  const f = await openVerifiedFixture('Answer one');
  typeInBox(f.view, 'Question one');
  const beforeFirstReview = calls.length;
  f.view.button.click();
  await flush();
  assert.deepEqual(calls.slice(beforeFirstReview).map(([cmd]) => cmd), ['byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn'], 'first explicit review reads one version then prepares and reviews once');
  typeInBox(f.view, 'Question two');
  togglePrevious(f.view, true);
  assert.ok(f.view.html.includes('id="byok-round-preview-text"'));

  await actions['chat-byok']();
  await flush();
  // Same profile still offers its completed round, but the old selection and preview are gone.
  assert.ok(f.view.html.includes('id="byok-use-previous"'));
  assert.equal(f.view.html.includes('id="byok-round-preview-text"'), false);
  assert.equal(f.view.html.includes('id="byok-use-previous" checked'), false);
  const before = calls.filter(([cmd]) => cmd === 'byok_prepare_turn').length;
  const beforeSecondReview = calls.length;
  f.view.button.click();
  await flush();
  const secondReview = calls.slice(beforeSecondReview);
  assert.deepEqual(secondReview.map(([cmd]) => cmd), ['byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn'], 'recheck explicit review reads one version then prepares and reviews once');
  assert.equal(secondReview[1][1].expectedVersion, 'opaque-version-2', 'recheck review uses fresh second opaque version');
  const after = calls.filter(([cmd]) => cmd === 'byok_prepare_turn');
  assert.equal(after.length, before + 1);
  assert.equal(after.at(-1)[1].text, 'Question two');
  assert.equal(after.at(-1)[1].text.includes('Question one'), false);
});

test('keyRef-only saved profile replacement clears old rounds after re-preview while unchanged reference keeps previous round selectable', async () => {
  // Synthetic UI regression only: byokChanges is the existing public mutation event;
  // no Rust byok_save/byok_delete command, credential store, or real target check is exercised.
  const saved = await openVerifiedFixture('Answer alpha');
  typeInBox(saved.view, 'Question alpha');
  saved.view.button.click();
  await flush();
  assert.ok(saved.view.html.includes('Answer alpha'));

  typeInBox(saved.view, 'Question beta');
  togglePrevious(saved.view, true);
  assert.ok(saved.view.html.includes('id="byok-round-preview-text"'));
  assert.ok(saved.view.html.includes('Question alpha'));
  assert.ok(saved.view.html.includes('Answer alpha'));

  // Leave Chat for Settings and save a profile whose baseUrl and model are unchanged
  // while only keyRef changes. The existing public change event models the save mutation.
  chat.destroy();
  const resaved = { keyRef: 'ref-round-round-resaved', baseUrl: profile.baseUrl, model: profile.model };
  saved.setProfile(resaved);
  byokChanges.dispatchEvent(new Event('change'));
  const beforeResaveReturn = calls.length;
  await actions['chat-byok']();
  await flush();
  const resaveRecheck = calls.slice(beforeResaveReturn);
  assert.deepEqual(resaveRecheck.map(([cmd]) => cmd), ['byok_get', 'byok_check_target'], 'returning to a resaved profile checks the target without any automatic turn call');
  assert.deepEqual(resaveRecheck[1][1], { keyRef: resaved.keyRef }, 'target check uses the new saved-profile reference');
  assert.ok(saved.view.box, 'new reference verifies to the BYOK preview instead of a failed target page');
  assert.equal(saved.view.html.includes(en['chat.target_verified']), true);
  assert.equal(saved.view.html.includes(en['chat.target_failed']), false);
  assert.equal(resaveRecheck.some(([cmd]) => cmd === 'byok_get_turn_version' || cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn' || cmd === 'chat_send'), false, 're-preview does not automatically prepare, review, or send');
  assert.equal(saved.view.box.value, '');
  assert.equal(saved.view.html.includes('id="byok-use-previous"'), false);
  assert.equal(saved.view.html.includes('id="byok-use-previous" checked'), false);
  assert.equal(saved.view.html.includes('id="byok-round-preview-text"'), false);
  for (const stale of ['Question alpha', 'Answer alpha', 'Question beta']) {
    assert.equal(saved.view.html.includes(stale), false, `keyRef-only replacement must not carry ${stale}`);
  }

  // Control: leave Chat and return without saving again. The original reference still verifies,
  // so the completed round remains available but the old tick/preview are cleared and the Q&A is not
  // injected until the user explicitly selects it again.
  const same = await openVerifiedFixture('Answer control');
  typeInBox(same.view, 'Question control');
  same.view.button.click();
  await flush();
  typeInBox(same.view, 'Question next');
  togglePrevious(same.view, true);
  assert.ok(same.view.html.includes('id="byok-round-preview-text"'));
  assert.ok(same.view.html.includes('Question control'));
  assert.ok(same.view.html.includes('Answer control'));

  chat.destroy();
  const beforeSameReturn = calls.length;
  await actions['chat-byok']();
  await flush();
  const sameRecheck = calls.slice(beforeSameReturn);
  assert.deepEqual(sameRecheck.map(([cmd]) => cmd), ['byok_get', 'byok_check_target'], 'returning to the unchanged reference checks the target without any automatic turn call');
  assert.deepEqual(sameRecheck[1][1], { keyRef: profile.keyRef }, 'unchanged reference keeps its original target check');
  assert.ok(same.view.box, 'unchanged reference verifies');
  assert.equal(same.view.html.includes(en['chat.target_verified']), true);
  assert.equal(same.view.html.includes(en['chat.target_failed']), false);
  assert.equal(sameRecheck.some(([cmd]) => cmd === 'byok_get_turn_version' || cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn' || cmd === 'chat_send'), false, 'returning to the unchanged reference does not automatically prepare, review, or send');
  assert.equal(same.view.box.value, 'Question next', 'unchanged same target restores its unsent draft');
  assert.equal(same.view.html.includes('id="byok-use-previous"'), true);
  assert.equal(same.view.html.includes('id="byok-use-previous" checked'), false);
  assert.equal(same.view.html.includes('id="byok-round-preview-text"'), false);
  assert.equal(same.view.html.includes('Question control'), false, 'previous Q&A is not injected before explicit reselection');

  const beforeReselect = calls.length;
  togglePrevious(same.view, true);
  assert.ok(same.view.html.includes('id="byok-round-preview-text"'));
  assert.ok(same.view.html.includes('Question control'));
  assert.ok(same.view.html.includes('Answer control'));
  assert.ok(same.view.html.includes('Question next'));
  assert.equal(calls.length, beforeReselect, 'explicit reselection after unchanged recheck performs no prepare, review, or send');
});
