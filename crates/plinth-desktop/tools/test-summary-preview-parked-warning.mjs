// Targeted synthetic-bridge characterization for PR #599 previewSummary dropping parked caution drafts.
// Real frontend modules + in-memory Tauri bridge only; no real WebView/Tauri IPC/network/TLS/credentials.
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

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-summary-parked-warning-'));
process.on('exit', () => { try { rmSync(dir, { recursive: true, force: true }); } catch {} });
for (const file of ['motion.js', 'util.js', 'routes.js', 'i18n.js', 'api.js', 'store.js', 'downloadreg.js', 'libroot.js', 'chat-context.js', 'attachments.js', 'compose.js', 'service-discovery.mjs']) {
  writeFileSync(path.join(dir, file), readFileSync(path.join(js, file)));
}
cpSync(path.join(js, 'screens'), path.join(dir, 'screens'), { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const store = await import(pathToFileURL(path.join(dir, 'store.js')).href);
const chat = await import(pathToFileURL(path.join(dir, 'screens/chat.js')).href);
const api = await import(pathToFileURL(path.join(dir, 'api.js')).href);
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
const profileA = { keyRef: 'ref-parked-warn-a', baseUrl: 'https://a.invalid/v1', model: 'Model-A' };
const profileB = { keyRef: 'ref-parked-warn-b', baseUrl: 'https://b.invalid/v1', model: 'Model-B' };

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

function resetChat({ summary, draft = 'LOCAL-DRAFT' }) {
  i18n.setLanguage('en');
  chat.destroy();
  chat.clearChat();
  calls.length = 0;
  S.instance = { state: 'stopped' };
  S.settings = { chat: {} };
  S.chat = {
    messages: [{ role: 'system', content: summary, done: true }],
    busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null,
  };
  chat.onInput({ target: { id: 'chat-in', value: draft } });
  const active = installView();
  actions['chat-local']();
  chat.render();
  return active;
}

function previewOnly(profile) {
  return async (cmd) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
    throw new Error(`unexpected bridge call ${cmd}`);
  };
}

// Creates a parked draft whose destroy() status is cautionStatus(turn_stopped): cancel returns true.
async function parkPossiblySent(active, text, profile) {
  let releaseReview;
  let versionSeq = 0;
  let lastVersion = null;
  let versionReads = 0;
  let prepareVersion = null;
  const usedVersions = new Set();
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
    if (cmd === 'byok_get_turn_version') {
      assert.equal(req, undefined, 'version read carries no request fields');
      versionSeq += 1;
      lastVersion = `opaque-version-${versionSeq}`;
      versionReads += 1;
      return lastVersion;
    }
    if (cmd === 'byok_prepare_turn') {
      assert.deepEqual(Object.keys(req).sort(), ['expectedVersion', 'keyRef', 'text'], 'prepare request carries exact keyRef, text, expectedVersion fields');
      assert.equal(req.expectedVersion, lastVersion, 'prepare must use the immediately preceding per-transaction version');
      assert.equal(usedVersions.has(req.expectedVersion), false, 'opaque version is single-use per transaction');
      usedVersions.add(req.expectedVersion);
      prepareVersion = req.expectedVersion;
      return 'ticket-old-caution';
    }
    if (cmd === 'byok_review_turn') return new Promise((resolve) => { releaseReview = resolve; });
    if (cmd === 'byok_cancel_turn') return true;
    throw new Error(`unexpected bridge call ${cmd}`);
  };
  await actions['chat-byok']();
  active.box.value = text;
  active.box.dispatchEvent(new Event('input'));
  await flush();
  active.button.click();
  await flush();
  assert.ok(releaseReview, 'old review reached synthetic bridge wait');
  assert.equal(versionReads, 1, 'old review reads exactly one opaque version before prepare');
  assert.equal(prepareVersion, 'opaque-version-1', 'old prepare uses the immediately preceding opaque version');
  active.button.click();
  await flush();
  assert.equal(active.html.includes(en['chat.turn_stopped']), true);
  assert.equal(active.box.value, text);
  chat.destroy();
  chat.render();
  assert.equal(active.box, null);
  releaseReview('OLD-PARKED-LATE-REPLY');
  await flush();
}

// Confirms the parked caution draft restores with its warning, then leaves it parked again for summary selection.
async function verifyParkedCautionThenRepark(active, text, profile) {
  handler = previewOnly(profile);
  const before = calls.length;
  await actions['chat-byok']();
  assert.equal(active.box.value, text);
  assert.equal(active.html.includes(en['chat.turn_stopped']), true, 'parked caution warning restores through preview');
  assert.deepEqual(calls.slice(before).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
  chat.destroy();
  chat.render();
  assert.equal(active.box, null);
}

test('identical caution-parked text keeps its possibly-sent warning on one-step summary preview and failure', async () => {
  const summary = 'SAME-CAUTION-SUMMARY';
  const active = resetChat({ summary, draft: 'LOCAL-KEEP' });
  await parkPossiblySent(active, summary, profileA);
  await verifyParkedCautionThenRepark(active, summary, profileA);

  const before = calls.length;
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  await flush();
  assert.equal(active.html.includes('id="chat-summary-replace"'), false, 'identical text keeps one-step preview');
  assert.equal(active.box.value, summary);
  assert.equal(active.html.includes(en['chat.turn_stopped']), true, 'same-text replacement keeps the warning');
  assert.equal(active.html.includes(en['chat.turn_failed']), false);
  assert.deepEqual(calls.slice(before).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
  assert.equal(calls.slice(before).some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
  assert.equal(chat.draftText(), 'LOCAL-KEEP');

  // Navigation/preview later keeps the warning too.
  chat.destroy();
  chat.render();
  await actions['chat-byok']();
  assert.equal(active.box.value, summary);
  assert.equal(active.html.includes(en['chat.turn_stopped']), true, 'warning still follows the same-text draft');

  // Same raw text with a failed summary verification retains the parked draft/warning for retry.
  const activeFail = resetChat({ summary, draft: 'LOCAL-FAIL-KEEP' });
  await parkPossiblySent(activeFail, summary, profileA);
  await verifyParkedCautionThenRepark(activeFail, summary, profileA);
  handler = async (cmd) => {
    if (cmd === 'byok_get') return profileA;
    if (cmd === 'byok_check_target') throw new Error('offline summary target failure');
    throw new Error(`unexpected bridge call ${cmd}`);
  };
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  await flush();
  assert.equal(activeFail.html.includes(en['chat.target_failed']), true);
  assert.equal(activeFail.box, null);
  assert.equal(chat.draftText(), 'LOCAL-FAIL-KEEP');
  handler = previewOnly(profileA);
  actions['chat-local']();
  chat.render();
  await actions['chat-byok']();
  assert.equal(activeFail.box.value, summary, 'failed preview kept the original same-text draft');
  assert.equal(activeFail.html.includes(en['chat.turn_stopped']), true, 'failed preview kept the original warning');
  assert.equal(chat.draftText(), 'LOCAL-FAIL-KEEP');
});

test('different caution prompt has no unsent claim, shows warning, keeps draft on cancel/failure, commits only after success', async () => {
  const summary = 'NEW-CONFIRM-SUMMARY';
  const external = 'OLD-CAUTION-EXTERNAL';
  const active = resetChat({ summary, draft: 'LOCAL-KEEP' });
  await parkPossiblySent(active, external, profileA);
  await verifyParkedCautionThenRepark(active, external, profileA);

  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  assert.match(active.html, /id="chat-summary-replace"/);
  assert.equal(active.html.includes(en['chat.summary_replace_prompt']), true);
  assert.doesNotMatch(en['chat.summary_replace_prompt'], /unsent/i);
  assert.equal(zh['chat.summary_replace_prompt'].includes('尚未发送'), false);
  assert.match(zh['chat.summary_replace_prompt'], /之前的外发预览草稿/);
  assert.equal(active.html.includes(en['chat.turn_stopped']), true, 'prompt shows the existing caution warning');
  assert.equal(active.html.includes(external), false);
  i18n.setLanguage('zh-CN');
  chat.render();
  assert.equal(active.html.includes(zh['chat.summary_replace_prompt']), true);
  assert.equal(active.html.includes(zh['chat.turn_stopped']), true, 'zh prompt shows the existing caution warning');
  i18n.setLanguage('en');
  chat.render();
  const beforePrompt = calls.length;

  // Cancel keeps the caution-parked draft and warning without any bridge call.
  actions['chat-summary-replace-cancel']();
  assert.equal(calls.length, beforePrompt);
  await actions['chat-byok']();
  assert.equal(active.box.value, external);
  assert.equal(active.html.includes(en['chat.turn_stopped']), true);
  chat.destroy();
  chat.render();

  // Confirm, then target.preview fails: original draft/warning remains available.
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  assert.match(active.html, /id="chat-summary-replace"/);
  const beforeConfirm = calls.length;
  handler = async (cmd) => {
    if (cmd === 'byok_get') return profileA;
    if (cmd === 'byok_check_target') throw new Error('offline target failure');
    throw new Error(`unexpected bridge call ${cmd}`);
  };
  await actions['chat-summary-replace-confirm']();
  await flush();
  assert.equal(active.box, null);
  assert.equal(active.html.includes(en['chat.target_failed']), true);
  assert.equal(active.html.includes(external), false);
  assert.deepEqual(calls.slice(beforeConfirm).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
  assert.equal(calls.slice(beforeConfirm).some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
  assert.equal(chat.draftText(), 'LOCAL-KEEP');

  // Retrying the failed target keeps the protected draft/warning until same-target verification succeeds.
  handler = previewOnly(profileA);
  await actions['chat-byok']();
  assert.equal(active.box.value, external, 'failed preview kept the original draft');
  assert.equal(active.html.includes(en['chat.turn_stopped']), true, 'failed preview kept the original warning');
  assert.equal(chat.draftText(), 'LOCAL-KEEP');
  assert.equal(calls.slice(beforeConfirm).every(([cmd]) => cmd === 'byok_get' || cmd === 'byok_check_target'), true);

  // Re-park and confirm successfully: only now is the old draft replaced, and the old warning is not attached.
  chat.destroy();
  chat.render();
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  assert.match(active.html, /id="chat-summary-replace"/);
  const beforeSuccess = calls.length;
  await actions['chat-summary-replace-confirm']();
  await flush();
  assert.equal(active.box.value, summary);
  assert.equal(active.box.value.includes(external), false);
  assert.equal(active.html.includes(en['chat.turn_stopped']), false, 'different summary does not inherit old warning');
  assert.deepEqual(calls.slice(beforeSuccess).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
  assert.equal(calls.slice(beforeSuccess).some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
  assert.equal(chat.draftText(), 'LOCAL-KEEP');
  assert.equal(JSON.stringify(calls.slice(beforePrompt)).includes(external), false, 'no call after selection carries the old draft');
});

test('returning while a confirmed summary preview check is pending preserves parked caution draft/warning and late check does not overwrite new edit', async () => {
  const summary = 'PENDING-CONFIRM-SUMMARY';
  const external = 'OLD-PENDING-CAUTION';
  const active = resetChat({ summary, draft: 'LOCAL-BEFORE' });
  await parkPossiblySent(active, external, profileA);
  await verifyParkedCautionThenRepark(active, external, profileA);

  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  assert.match(active.html, /id="chat-summary-replace"/);
  let resolveCheck;
  handler = async (cmd) => {
    if (cmd === 'byok_get') return profileA;
    if (cmd === 'byok_check_target') return new Promise((resolve) => { resolveCheck = () => resolve(profileA); });
    throw new Error(`unexpected bridge call ${cmd}`);
  };
  const beforeConfirm = calls.length;
  const pending = actions['chat-summary-replace-confirm']();
  await flush();
  assert.ok(resolveCheck, 'confirm started target check');
  assert.equal(active.html.includes(en['chat.target_checking']), true);

  // User presses Return to local while the check is pending and edits the new local draft.
  actions['chat-local']();
  chat.render();
  chat.onInput({ target: { id: 'chat-in', value: 'NEW-LOCAL-DRAFT-DURING-CHECK' } });
  assert.equal(chat.draftText(), 'NEW-LOCAL-DRAFT-DURING-CHECK');
  assert.equal(active.box, null);
  const localHtml = active.html;
  resolveCheck();
  await pending;
  await flush();
  assert.equal(active.html, localHtml, 'late check does not rebuild or overwrite local view');
  assert.equal(chat.draftText(), 'NEW-LOCAL-DRAFT-DURING-CHECK');
  assert.equal(calls.slice(beforeConfirm).some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);

  handler = previewOnly(profileA);
  await actions['chat-byok']();
  assert.equal(active.box.value, external, 'cancel kept the original draft');
  assert.equal(active.html.includes(en['chat.turn_stopped']), true, 'cancel kept the original warning');
  assert.equal(chat.draftText(), 'NEW-LOCAL-DRAFT-DURING-CHECK');
  assert.equal(JSON.stringify(calls.slice(beforeConfirm)).includes(external), false, 'no call after confirm carries the old draft');
});

test('target change drops a caution-parked old draft and never carries its warning to the new target', async () => {
  const oldSummary = 'TARGET-A-SUMMARY';
  const external = 'OLD-TARGET-CAUTION';
  const active = resetChat({ summary: oldSummary, draft: 'LOCAL-KEEP' });
  let saved = profileA;
  await parkPossiblySent(active, external, profileA);
  await verifyParkedCautionThenRepark(active, external, profileA);
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  assert.match(active.html, /id="chat-summary-replace"/);
  assert.equal(active.html.includes(en['chat.turn_stopped']), true, 'prompt shows existing warning before target change');
  const beforeChange = calls.length;

  handler = async (cmd) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return saved;
    throw new Error(`unexpected bridge call ${cmd}`);
  };
  saved = profileB;
  api.byokChanges.dispatchEvent(new Event('change'));
  assert.equal(active.html.includes('id="chat-summary-replace"'), false);
  assert.equal(active.html.includes(external), false);
  assert.equal(active.html.includes(en['chat.turn_stopped']), false);
  assert.equal(calls.length, beforeChange);

  await actions['chat-byok']();
  assert.equal(active.box.value, '');
  assert.match(active.html, /b\.invalid\/v1/);
  assert.doesNotMatch(active.html, /a\.invalid|Model-A|OLD-TARGET-CAUTION/);
  actions['chat-local']();
  chat.render();
  const beforeSummary = calls.length;
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  assert.equal(active.box.value, oldSummary);
  assert.equal(active.html.includes(en['chat.turn_stopped']), false);
  assert.deepEqual(calls.slice(beforeSummary).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
  assert.equal(calls.slice(beforeSummary).some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
});

test('verified exact target mismatch during confirmation isolates old caution draft and does not commit summary on the new target', async () => {
  const summary = 'TARGET-MISMATCH-SUMMARY';
  const external = 'OLD-A-CAUTION';
  const active = resetChat({ summary, draft: 'LOCAL-KEEP-MISMATCH' });
  await parkPossiblySent(active, external, profileA);
  await verifyParkedCautionThenRepark(active, external, profileA);
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  assert.match(active.html, /id="chat-summary-replace"/);
  assert.equal(active.html.includes(en['chat.turn_stopped']), true);

  handler = async (cmd) => {
    if (cmd === 'byok_get') return profileB;
    if (cmd === 'byok_check_target') return profileB;
    throw new Error(`unexpected bridge call ${cmd}`);
  };
  const beforeConfirm = calls.length;
  await actions['chat-summary-replace-confirm']();
  await flush();
  assert.equal(active.box.value, '', 'verified new target is isolated from the old target summary/draft');
  assert.match(active.html, /b\.invalid\/v1/);
  assert.doesNotMatch(active.html, /a\.invalid|Model-A|OLD-A-CAUTION/);
  assert.equal(active.html.includes(en['chat.turn_stopped']), false, 'old target warning is not carried to new target');
  assert.deepEqual(calls.slice(beforeConfirm).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
  assert.equal(calls.slice(beforeConfirm).some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
  assert.equal(chat.draftText(), 'LOCAL-KEEP-MISMATCH');

  // Old draft/warning cannot be restored through return navigation and preview.
  actions['chat-local']();
  chat.render();
  await actions['chat-byok']();
  assert.equal(active.box.value, '');
  assert.match(active.html, /b\.invalid\/v1/);
  assert.doesNotMatch(active.html, /a\.invalid|OLD-A-CAUTION/);

  // Explicit summary selection under the new target works without old content.
  actions['chat-local']();
  chat.render();
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  assert.equal(active.box.value, summary);
  assert.equal(active.html.includes(en['chat.turn_stopped']), false);
  assert.equal(chat.draftText(), 'LOCAL-KEEP-MISMATCH');
});

test('late old summary verification does not overwrite a newly edited external preview draft after cancel', async () => {
  const summary = 'LATE-CANCEL-SUMMARY';
  const external = 'OLD-LATE-CANCEL-CAUTION';
  const active = resetChat({ summary, draft: 'LOCAL-KEEP-LATE' });
  await parkPossiblySent(active, external, profileA);
  await verifyParkedCautionThenRepark(active, external, profileA);
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  assert.match(active.html, /id="chat-summary-replace"/);
  let resolveOldCheck;
  handler = async (cmd) => {
    if (cmd === 'byok_get') return profileA;
    if (cmd === 'byok_check_target') return new Promise((resolve) => { resolveOldCheck = () => resolve(profileA); });
    throw new Error(`unexpected bridge call ${cmd}`);
  };
  const beforeConfirm = calls.length;
  const pendingOldCheck = actions['chat-summary-replace-confirm']();
  await flush();
  assert.ok(resolveOldCheck);

  // Cancel, keep the original parked draft/warning, then open preview with a fresh edit while the old check is still pending.
  actions['chat-local']();
  chat.render();
  handler = previewOnly(profileA);
  await actions['chat-byok']();
  assert.equal(active.box.value, external);
  assert.equal(active.html.includes(en['chat.turn_stopped']), true);
  active.box.value = 'NEW-EXTERNAL-EDIT-DURING-OLD-CHECK';
  active.box.dispatchEvent(new Event('input'));
  assert.equal(active.box.value, 'NEW-EXTERNAL-EDIT-DURING-OLD-CHECK');
  resolveOldCheck();
  await pendingOldCheck;
  await flush();
  assert.equal(active.box.value, 'NEW-EXTERNAL-EDIT-DURING-OLD-CHECK', 'old check must not overwrite newer external edit');
  assert.equal(active.html.includes(en['chat.turn_stopped']), true, 'warning remains attached to edited draft');
  assert.equal(active.html.includes(external), false);
  assert.equal(chat.draftText(), 'LOCAL-KEEP-LATE');
  assert.equal(calls.slice(beforeConfirm).every(([cmd]) => cmd === 'byok_get' || cmd === 'byok_check_target'), true);
  assert.equal(JSON.stringify(calls.slice(beforeConfirm)).includes(external), false);
});

function emptyDeferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

async function parkEmptyRisk(active, text, profile, cancelMode) {
  let releaseReview = null;
  let versionSeq = 0;
  let lastVersion = null;
  let cancelCalls = 0;
  const cancel = emptyDeferred();
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
    if (cmd === 'byok_get_turn_version') {
      assert.equal(req, undefined, 'version read carries no request fields');
      versionSeq += 1;
      lastVersion = 'opaque-version-' + versionSeq;
      return lastVersion;
    }
    if (cmd === 'byok_prepare_turn') {
      assert.deepEqual(Object.keys(req).sort(), ['expectedVersion', 'keyRef', 'text']);
      assert.equal(req.expectedVersion, lastVersion);
      assert.equal(req.keyRef, profile.keyRef);
      assert.equal(req.text, text);
      return 'ticket-empty-risk';
    }
    if (cmd === 'byok_review_turn') {
      assert.deepEqual(Object.keys(req), ['id']);
      assert.equal(req.id, 'ticket-empty-risk');
      return new Promise((resolve) => { releaseReview = resolve; });
    }
    if (cmd === 'byok_cancel_turn') {
      assert.deepEqual(Object.keys(req), ['id']);
      assert.equal(req.id, 'ticket-empty-risk');
      cancelCalls += 1;
      return cancel.promise;
    }
    throw new Error('unexpected bridge call ' + cmd);
  };
  await actions['chat-byok']();
  await flush();
  active.box.value = text;
  active.box.dispatchEvent(new Event('input'));
  await flush();
  active.button.click();
  await flush();
  assert.ok(releaseReview, 'busy review reached bridge with a pending ticket');
  assert.equal(cancelCalls, 0);
  chat.destroy();
  chat.render();
  assert.equal(active.box, null, 'destroy leaves the local chat view');
  assert.equal(cancelCalls, 1, 'destroy sends the existing ticket cancel');
  if (cancelMode === 'true') cancel.resolve(true);
  if (cancelMode === 'reject') cancel.reject(new Error('synthetic cancel rejection'));
  if (cancelMode === 'false') cancel.resolve(false);
  await flush();
  return { active, cancel, releaseReview, cancelCalls: () => cancelCalls };
}

for (const mode of ['true', 'pending', 'reject']) {
  test(`C1 empty parked risk shows bilingual warning prompt on local summary entry (${mode})`, async () => {
    const summary = 'EXISTING-SUMMARY-TEXT';
    const active = resetChat({ summary, draft: 'LOCAL-KEEP' });
    await parkEmptyRisk(active, 'OLD-BUSY-TEXT', profileA, mode);
    const callsBefore = calls.length;
    await actions['chat-summary-byok']({ dataset: { i: '0' } });
    await flush();
    assert.equal(calls.length, callsBefore, 'prompt entry adds zero bridge calls');
    assert.match(active.html, /id="chat-summary-replace"/);
    assert.equal(active.html.includes(en['chat.summary_replace_empty_risk_prompt']), true);
    assert.equal(active.html.includes(en['chat.summary_replace_prompt']), false);
    assert.equal(active.html.includes(en['chat.summary_replace_empty_risk_cancel']), true);
    assert.equal(active.html.includes(en['chat.summary_replace_empty_risk_confirm']), true);
    assert.equal(active.html.includes(en['chat.summary_replace_cancel']), false);
    assert.equal(active.html.includes(en['chat.summary_replace_confirm']), false);
    assert.match(en['chat.summary_replace_empty_risk_prompt'], /message box is empty/i);
    assert.match(en['chat.summary_replace_empty_risk_prompt'], /keep the earlier risk warning/i);
    assert.match(en['chat.summary_replace_empty_risk_prompt'], /if verification succeeds/i);
    assert.match(en['chat.summary_replace_empty_risk_prompt'], /replaces and clears that warning/i);
    assert.match(en['chat.summary_replace_empty_risk_prompt'], /does not withdraw any earlier request/i);
    assert.match(en['chat.summary_replace_empty_risk_prompt'], /local chat draft stays here/i);
    assert.equal(en['chat.summary_replace_empty_risk_cancel'], 'Keep earlier warning');
    assert.equal(en['chat.summary_replace_empty_risk_confirm'], 'Replace warning with summary');
    assert.equal(en['chat.summary_replace_empty_risk_prompt'].includes('replace the previous external preview draft'), false);
    assert.equal(active.html.includes(en['chat.turn_stopped']), true, 'en prompt shows the old stopped warning');
    const guide = readFileSync(new URL('../../../docs/byok-chat-guide.md', import.meta.url), 'utf8');
    assert.match(guide, /Keep earlier warning/);
    assert.match(guide, /Replace warning with summary/);
    assert.match(guide, /without withdrawing any earlier request/);
    assert.match(guide, /保留此前风险提示/);
    assert.match(guide, /用摘要替换并清除提示/);
    assert.match(guide, /这不会撤销之前的请求/);
    i18n.setLanguage('zh-CN');
    chat.render();
    assert.equal(active.html.includes(zh['chat.summary_replace_empty_risk_prompt']), true);
    assert.equal(active.html.includes(zh['chat.summary_replace_prompt']), false);
    assert.equal(active.html.includes(zh['chat.summary_replace_empty_risk_cancel']), true);
    assert.equal(active.html.includes(zh['chat.summary_replace_empty_risk_confirm']), true);
    assert.equal(active.html.includes(zh['chat.summary_replace_cancel']), false);
    assert.equal(active.html.includes(zh['chat.summary_replace_confirm']), false);
    assert.match(zh['chat.summary_replace_empty_risk_prompt'], /外发输入框为空/);
    assert.match(zh['chat.summary_replace_empty_risk_prompt'], /保留此前风险提示/);
    assert.match(zh['chat.summary_replace_empty_risk_prompt'], /核对成功后/);
    assert.match(zh['chat.summary_replace_empty_risk_prompt'], /用所选摘要替换并清除旧提示/);
    assert.match(zh['chat.summary_replace_empty_risk_prompt'], /不会撤销之前的请求/);
    assert.match(zh['chat.summary_replace_empty_risk_prompt'], /本地聊天草稿仍保留在本机/);
    assert.equal(zh['chat.summary_replace_empty_risk_cancel'], '保留此前风险提示');
    assert.equal(zh['chat.summary_replace_empty_risk_confirm'], '用摘要替换并清除提示');
    assert.equal(zh['chat.summary_replace_empty_risk_prompt'].includes('之前的外发预览草稿'), false);
    assert.equal(active.html.includes(zh['chat.turn_stopped']), true, 'zh prompt shows the old stopped warning');
    i18n.setLanguage('en');
    chat.render();
    const beforeCancel = calls.length;
    actions['chat-summary-replace-cancel']();
    assert.equal(calls.length, beforeCancel, 'cancel adds zero bridge calls');
    assert.equal(active.html.includes('id="chat-summary-replace"'), false);
    await actions['chat-summary-byok']({ dataset: { i: '0' } });
    assert.equal(calls.length, beforeCancel, 'risk remains parked after cancel and prompts again without calls');
    assert.match(active.html, /id="chat-summary-replace"/);
    assert.equal(active.html.includes(en['chat.turn_stopped']), true, 'warning remains parked after cancel');
    actions['chat-summary-replace-cancel']();
    const beforeRestore = calls.length;
    handler = previewOnly(profileA);
    await actions['chat-byok']();
    await flush();
    assert.equal(active.box.value, '', 'empty risk draft still restores to empty text');
    assert.equal(active.html.includes(en['chat.turn_stopped']), true, 'empty risk draft restores with warning');
    assert.deepEqual(calls.slice(beforeRestore).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
    assert.equal(calls.slice(beforeRestore).some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
  });
}

test('C2 false cancel with no prior risk leaves no prompt on summary entry', async () => {
  const summary = 'NO-RISK-SUMMARY';
  const active = resetChat({ summary, draft: 'LOCAL-KEEP-FALSE' });
  await parkEmptyRisk(active, 'OLD-BUSY-FALSE', profileA, 'false');
  const before = calls.length;
  handler = previewOnly(profileA);
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  await flush();
  assert.equal(active.html.includes('id="chat-summary-replace"'), false,
    'empty draft with explicit false cancel and no prior risk does not prompt');
  assert.equal(active.box.value, summary);
  assert.equal(active.html.includes(en['chat.turn_stopped']), false);
  assert.equal(active.html.includes(en['chat.turn_cancelled']), false);
  assert.deepEqual(calls.slice(before).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
  assert.equal(calls.slice(before).some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
  assert.equal(chat.draftText(), 'LOCAL-KEEP-FALSE');
});

test('C3 confirmed replacement uses only get/check_target and late cancel/reply do not pollute new summary', async () => {
  const summary = 'NEW-SUMMARY-SUCCESS';
  const active = resetChat({ summary, draft: 'LOCAL-KEEP-SUCCESS' });
  const parked = await parkEmptyRisk(active, 'OLD-BUSY-SUCCESS', profileA, 'pending');
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  assert.match(active.html, /id="chat-summary-replace"/);
  assert.equal(active.html.includes(en['chat.turn_stopped']), true);
  const beforeConfirm = calls.length;
  handler = previewOnly(profileA);
  await actions['chat-summary-replace-confirm']();
  await flush();
  assert.equal(active.box.value, summary);
  assert.equal(active.html.includes(en['chat.turn_stopped']), false, 'new summary does not inherit old warning');
  assert.deepEqual(calls.slice(beforeConfirm).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
  assert.equal(calls.slice(beforeConfirm).some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
  assert.equal(chat.draftText(), 'LOCAL-KEEP-SUCCESS');
  const callsAfterConfirm = calls.length;
  parked.cancel.resolve(false);
  parked.releaseReview('LATE-OLD-REPLY-MUST-NOT-SURFACE');
  await flush();
  assert.equal(active.box.value, summary, 'late cancel and old reply leave the new summary draft untouched');
  assert.equal(active.html.includes('LATE-OLD-REPLY-MUST-NOT-SURFACE'), false);
  assert.equal(active.html.includes(en['chat.turn_stopped']), false);
  assert.equal(active.html.includes(en['chat.turn_cancelled']), false);
  assert.equal(calls.length, callsAfterConfirm, 'late callbacks add zero bridge calls');
});

test('C4 failed confirmation keeps empty parked warning for retry and never sends', async () => {
  const summary = 'FAILED-SUMMARY';
  const active = resetChat({ summary, draft: 'LOCAL-KEEP-FAIL' });
  await parkEmptyRisk(active, 'OLD-BUSY-FAIL', profileA, 'true');
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  assert.match(active.html, /id="chat-summary-replace"/);
  const beforeConfirm = calls.length;
  handler = async (cmd) => {
    if (cmd === 'byok_get') return profileA;
    if (cmd === 'byok_check_target') throw new Error('synthetic offline target failure');
    throw new Error('unexpected bridge call ' + cmd);
  };
  await actions['chat-summary-replace-confirm']();
  await flush();
  assert.equal(active.box, null);
  assert.equal(active.html.includes(en['chat.target_failed']), true);
  assert.deepEqual(calls.slice(beforeConfirm).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
  assert.equal(calls.slice(beforeConfirm).some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
  handler = previewOnly(profileA);
  actions['chat-local']();
  chat.render();
  const beforeRestore = calls.length;
  await actions['chat-byok']();
  await flush();
  assert.equal(active.box.value, '');
  assert.equal(active.html.includes(en['chat.turn_stopped']), true, 'failed check kept the empty caution draft for retry');
  assert.deepEqual(calls.slice(beforeRestore).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
  assert.equal(calls.slice(beforeRestore).some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
  assert.equal(chat.draftText(), 'LOCAL-KEEP-FAIL');
});

test('C5 target change drops empty risk and does not leak warning to new target summary', async () => {
  const summary = 'CROSS-TARGET-SUMMARY';
  const active = resetChat({ summary, draft: 'LOCAL-KEEP-CROSS' });
  await parkEmptyRisk(active, 'OLD-BUSY-CROSS', profileA, 'true');
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  assert.match(active.html, /id="chat-summary-replace"/);
  assert.equal(active.html.includes(en['chat.turn_stopped']), true);
  const beforeChange = calls.length;
  api.byokChanges.dispatchEvent(new Event('change'));
  assert.equal(active.html.includes('id="chat-summary-replace"'), false);
  assert.equal(active.html.includes(en['chat.turn_stopped']), false);
  assert.equal(calls.length, beforeChange);
  handler = previewOnly(profileB);
  const beforeSummary = calls.length;
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  await flush();
  assert.equal(active.box.value, summary);
  assert.match(active.html, /b\.invalid\/v1/);
  assert.doesNotMatch(active.html, /a\.invalid|Model-A/);
  assert.equal(active.html.includes(en['chat.turn_stopped']), false);
  assert.deepEqual(calls.slice(beforeSummary).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
  assert.equal(calls.slice(beforeSummary).some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
});

test('C6a late false cancel clears empty parked risk while prompt is open and confirm continues summary verification', async () => {
  const summary = 'C6-CONTINUE-SUMMARY';
  const active = resetChat({ summary, draft: 'LOCAL-KEEP-C6A' });
  const parked = await parkEmptyRisk(active, 'C6-OLD-BUSY', profileA, 'pending');
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  assert.match(active.html, /id="chat-summary-replace"/);
  assert.equal(active.html.includes(en['chat.turn_stopped']), true);
  const callsBeforeReceipt = calls.length;
  parked.cancel.resolve(false);
  await flush();
  assert.equal(calls.length, callsBeforeReceipt, 'late cancel receipt adds zero bridge calls');
  assert.match(active.html, /id="chat-summary-replace"/);
  assert.equal(active.html.includes(en['chat.summary_replace_empty_risk_resolved_prompt']), true);
  assert.equal(active.html.includes(en['chat.summary_replace_empty_risk_resolved_cancel']), true);
  assert.equal(active.html.includes(en['chat.summary_replace_empty_risk_resolved_confirm']), true);
  assert.equal(active.html.includes(en['chat.summary_replace_prompt']), false);
  assert.equal(active.html.includes(en['chat.turn_stopped']), false, 'stale risk warning is removed after the late false receipt');
  assert.equal(active.box, null, 'the late receipt does not start an automatic preview');
  assert.equal(chat.draftText(), 'LOCAL-KEEP-C6A');
  assert.match(en['chat.summary_replace_empty_risk_resolved_prompt'], /earlier risk warning has cleared/i);
  assert.match(en['chat.summary_replace_empty_risk_resolved_prompt'], /still verify this summary preview/i);
  assert.match(en['chat.summary_replace_empty_risk_resolved_prompt'], /nothing is previewed or sent automatically/i);
  assert.match(en['chat.summary_replace_empty_risk_resolved_prompt'], /local chat draft stays here/i);
  i18n.setLanguage('zh-CN');
  chat.render();
  assert.equal(active.html.includes(zh['chat.summary_replace_empty_risk_resolved_prompt']), true);
  assert.equal(active.html.includes(zh['chat.summary_replace_empty_risk_resolved_cancel']), true);
  assert.equal(active.html.includes(zh['chat.summary_replace_empty_risk_resolved_confirm']), true);
  assert.equal(active.html.includes(zh['chat.turn_stopped']), false);
  assert.match(zh['chat.summary_replace_empty_risk_resolved_prompt'], /风险提示已解除/);
  assert.match(zh['chat.summary_replace_empty_risk_resolved_prompt'], /继续核对这份摘要预览/);
  assert.match(zh['chat.summary_replace_empty_risk_resolved_prompt'], /不会自动预览或发送/);
  assert.match(zh['chat.summary_replace_empty_risk_resolved_prompt'], /本地聊天草稿仍保留在本机/);
  i18n.setLanguage('en');
  chat.render();
  const guide = readFileSync(new URL('../../../docs/byok-chat-guide.md', import.meta.url), 'utf8');
  assert.match(guide, /pending summary-preview prompt/);
  assert.match(guide, /Continue to verify summary/);
  assert.match(guide, /待确认的摘要预览提示/);
  assert.match(guide, /继续核对摘要/);
  const before = calls.length;
  handler = previewOnly(profileA);
  await actions['chat-summary-replace-confirm']();
  await flush();
  assert.equal(active.box.value, summary);
  assert.equal(active.box.value.includes('C6-OLD-BUSY'), false);
  assert.equal(active.html.includes(en['chat.turn_stopped']), false);
  assert.equal(active.html.includes(en['chat.turn_cancelled']), false);
  assert.deepEqual(calls.slice(before).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
  assert.equal(calls.slice(before).some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
  assert.equal(chat.draftText(), 'LOCAL-KEEP-C6A');
  parked.releaseReview('C6-LATE-REPLY-MUST-NOT-SURFACE');
  await flush();
  assert.equal(active.box.value, summary);
  assert.equal(active.html.includes('C6-LATE-REPLY-MUST-NOT-SURFACE'), false);
});

test('C6b cancel closes the prompt and a late false receipt plus confirm starts no summary preview', async () => {
  const summary = 'C6-CANCEL-SUMMARY';
  const active = resetChat({ summary, draft: 'LOCAL-KEEP-C6B' });
  const parked = await parkEmptyRisk(active, 'C6-CANCEL-BUSY', profileA, 'pending');
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  assert.match(active.html, /id="chat-summary-replace"/);
  actions['chat-summary-replace-cancel']();
  assert.equal(active.html.includes('id="chat-summary-replace"'), false);
  parked.cancel.resolve(false);
  await flush();
  const before = calls.length;
  handler = previewOnly(profileA);
  await actions['chat-summary-replace-confirm']();
  await flush();
  assert.equal(calls.length, before, 'confirm after cancel adds zero bridge calls');
  assert.equal(active.box, null, 'no summary preview starts on the local view');
  assert.equal(active.html.includes('id="chat-summary-replace"'), false);
  assert.equal(chat.draftText(), 'LOCAL-KEEP-C6B');
  parked.releaseReview('C6-CANCEL-LATE-REPLY');
  await flush();
  assert.equal(active.box, null);
  assert.equal(active.html.includes('C6-CANCEL-LATE-REPLY'), false);
});

test('C6c edited summary message while prompt is open stops confirm and preserves the edit', async () => {
  const summary = 'C6-EDIT-SUMMARY';
  const active = resetChat({ summary, draft: 'LOCAL-KEEP-C6C' });
  const parked = await parkEmptyRisk(active, 'C6-EDIT-BUSY', profileA, 'pending');
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  assert.match(active.html, /id="chat-summary-replace"/);
  S.chat.messages[0].content = 'C6-EDITED-SUMMARY';
  parked.cancel.resolve(false);
  await flush();
  const before = calls.length;
  handler = previewOnly(profileA);
  await actions['chat-summary-replace-confirm']();
  await flush();
  assert.equal(calls.length, before, 'edited message stops before any bridge check');
  assert.equal(S.chat.messages[0].content, 'C6-EDITED-SUMMARY');
  assert.equal(active.box, null);
  assert.equal(active.html.includes('C6-EDITED-SUMMARY'), true);
  assert.equal(active.html.includes('id="chat-summary-replace"'), false);
  assert.equal(chat.draftText(), 'LOCAL-KEEP-C6C');
  parked.releaseReview('C6-EDIT-LATE-REPLY');
  await flush();
  assert.equal(S.chat.messages[0].content, 'C6-EDITED-SUMMARY');
});

test('C6d changed saved target is checked but never receives the summary after the old risk clears', async () => {
  const summary = 'C6-TARGET-SUMMARY';
  const active = resetChat({ summary, draft: 'LOCAL-KEEP-C6D' });
  const parked = await parkEmptyRisk(active, 'C6-TARGET-BUSY', profileA, 'pending');
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  assert.match(active.html, /id="chat-summary-replace"/);
  parked.cancel.resolve(false);
  await flush();
  const before = calls.length;
  handler = previewOnly(profileB);
  await actions['chat-summary-replace-confirm']();
  await flush();
  assert.deepEqual(calls.slice(before).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
  assert.equal(calls.slice(before).some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
  assert.equal(active.box.value, '', 'changed target keeps an empty box instead of committing summary');
  assert.match(active.html, /b\.invalid\/v1/);
  assert.equal(active.html.includes(summary), false);
  assert.equal(active.html.includes(en['chat.turn_stopped']), false);
  assert.equal(chat.draftText(), 'LOCAL-KEEP-C6D');
});

test('C6e target change drops the prompt and a late false receipt does not overwrite new target state', async () => {
  const summary = 'C6-SWITCH-SUMMARY';
  const active = resetChat({ summary, draft: 'LOCAL-KEEP-C6E' });
  const parked = await parkEmptyRisk(active, 'C6-SWITCH-BUSY', profileA, 'pending');
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  assert.match(active.html, /id="chat-summary-replace"/);
  api.byokChanges.dispatchEvent(new Event('change'));
  assert.equal(active.html.includes('id="chat-summary-replace"'), false);
  assert.equal(active.html.includes(en['chat.turn_stopped']), false);
  parked.cancel.resolve(false);
  await flush();
  const before = calls.length;
  handler = previewOnly(profileB);
  await actions['chat-summary-replace-confirm']();
  await flush();
  assert.equal(calls.length, before, 'no stale confirmation runs after target switch');
  assert.equal(active.html.includes('id="chat-summary-replace"'), false);
  assert.equal(active.html.includes(en['chat.turn_stopped']), false);
  assert.equal(chat.draftText(), 'LOCAL-KEEP-C6E');
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  await flush();
  assert.equal(active.box.value, summary);
  assert.match(active.html, /b\.invalid\/v1/);
  assert.deepEqual(calls.slice(before).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
  assert.equal(calls.slice(before).some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
});

async function parkEmptyRiskWithPrior(active, text, profile) {
  let releaseReview = null;
  let versionSeq = 0;
  let lastVersion = null;
  let cancelCalls = 0;
  let ticketSeq = 0;
  const cancel = emptyDeferred();
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profile;
    if (cmd === 'byok_get_turn_version') {
      assert.equal(req, undefined, 'version read carries no request fields');
      versionSeq += 1;
      lastVersion = 'opaque-version-' + versionSeq;
      return lastVersion;
    }
    if (cmd === 'byok_prepare_turn') {
      assert.deepEqual(Object.keys(req).sort(), ['expectedVersion', 'keyRef', 'text']);
      assert.equal(req.expectedVersion, lastVersion);
      assert.equal(req.keyRef, profile.keyRef);
      ticketSeq += 1;
      return 'ticket-prior-' + ticketSeq;
    }
    if (cmd === 'byok_review_turn') {
      assert.deepEqual(Object.keys(req), ['id']);
      if (req.id === 'ticket-prior-1') throw 'byok_after_handoff';
      if (req.id === 'ticket-prior-2') return new Promise((resolve) => { releaseReview = resolve; });
      throw new Error('unexpected review ticket');
    }
    if (cmd === 'byok_cancel_turn') {
      assert.deepEqual(Object.keys(req), ['id']);
      assert.equal(req.id, 'ticket-prior-2');
      cancelCalls += 1;
      return cancel.promise;
    }
    throw new Error('unexpected bridge call ' + cmd);
  };
  await actions['chat-byok']();
  await flush();
  active.box.value = text;
  active.box.dispatchEvent(new Event('input'));
  await flush();
  active.button.click();
  await flush();
  assert.equal(ticketSeq, 1);
  assert.equal(active.html.includes(en['chat.turn_discarded']), true, 'independent prior warning shown');
  active.button.click();
  await flush();
  assert.equal(ticketSeq, 2);
  assert.ok(releaseReview, 'busy second review reached bridge with a pending ticket');
  assert.equal(cancelCalls, 0);
  chat.destroy();
  chat.render();
  assert.equal(active.box, null);
  assert.equal(cancelCalls, 1);
  return { active, cancel, releaseReview, cancelCalls: () => cancelCalls };
}

for (const mode of ['true', 'reject']) {
  test(`C6f prompt open with late ${mode} receipt keeps live risk prompt and zero call delta`, async () => {
    const summary = 'C6-F-' + mode.toUpperCase() + '-SUMMARY';
    const active = resetChat({ summary, draft: 'LOCAL-KEEP-C6F' });
    const parked = await parkEmptyRisk(active, 'C6-F-BUSY', profileA, 'pending');
    await actions['chat-summary-byok']({ dataset: { i: '0' } });
    assert.match(active.html, /id="chat-summary-replace"/);
    assert.equal(active.html.includes(en['chat.turn_stopped']), true);
    const before = calls.length;
    if (mode === 'true') parked.cancel.resolve(true);
    else parked.cancel.reject(new Error('synthetic cancel rejection'));
    await flush();
    assert.equal(calls.length, before, 'late true or rejected receipt adds zero bridge calls');
    assert.equal(active.box, null, 'no automatic summary preview starts');
    assert.match(active.html, /id="chat-summary-replace"/);
    assert.equal(active.html.includes(en['chat.turn_stopped']), true, 'live risk warning remains');
    assert.equal(active.html.includes(en['chat.summary_replace_empty_risk_resolved_prompt']), false, 'not falsely marked resolved');
    const beforeConfirm = calls.length;
    handler = previewOnly(profileA);
    await actions['chat-summary-replace-confirm']();
    await flush();
    assert.equal(active.box.value, summary);
    assert.equal(active.html.includes(en['chat.turn_stopped']), false);
    assert.deepEqual(calls.slice(beforeConfirm).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
    assert.equal(calls.slice(beforeConfirm).some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
    assert.equal(chat.draftText(), 'LOCAL-KEEP-C6F');
  });
}

for (const mode of ['false', 'true']) {
  test(`C6g target change before late ${mode} receipt keeps the new state intact`, async () => {
    const summary = 'C6-G-' + mode.toUpperCase() + '-SUMMARY';
    const active = resetChat({ summary, draft: 'LOCAL-KEEP-C6G' });
    const parked = await parkEmptyRisk(active, 'C6-G-BUSY', profileA, 'pending');
    await actions['chat-summary-byok']({ dataset: { i: '0' } });
    assert.match(active.html, /id="chat-summary-replace"/);
    api.byokChanges.dispatchEvent(new Event('change'));
    assert.equal(active.html.includes('id="chat-summary-replace"'), false);
    assert.equal(active.html.includes(en['chat.turn_stopped']), false);
    const before = calls.length;
    if (mode === 'false') parked.cancel.resolve(false);
    else parked.cancel.resolve(true);
    await flush();
    assert.equal(calls.length, before, 'late receipt after target change adds zero bridge calls');
    assert.equal(active.html.includes('id="chat-summary-replace"'), false, 'old prompt does not resurrect');
    assert.equal(active.html.includes(en['chat.turn_stopped']), false);
    assert.equal(chat.draftText(), 'LOCAL-KEEP-C6G');
    await actions['chat-summary-replace-confirm']();
    await flush();
    assert.equal(calls.length, before, 'confirm without a prompt adds zero bridge calls');
    handler = previewOnly(profileB);
    await actions['chat-summary-byok']({ dataset: { i: '0' } });
    await flush();
    assert.equal(active.box.value, summary);
    assert.match(active.html, /b\.invalid\/v1/);
    assert.equal(active.html.includes(en['chat.turn_stopped']), false);
    assert.deepEqual(calls.slice(before).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
  });
}

test('C6h independent prior risk stays visible when the late false clears only the transient warning', async () => {
  const summary = 'C6-H-PRIOR-RISK-SUMMARY';
  const active = resetChat({ summary, draft: 'LOCAL-KEEP-C6H' });
  const parked = await parkEmptyRiskWithPrior(active, 'C6-H-BUSY', profileA);
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  assert.match(active.html, /id="chat-summary-replace"/);
  const before = calls.length;
  parked.cancel.resolve(false);
  await flush();
  assert.equal(calls.length, before, 'late false adds zero bridge calls');
  assert.equal(active.box, null, 'no automatic preview starts');
  assert.match(active.html, /id="chat-summary-replace"/);
  assert.equal(active.html.includes(en['chat.summary_replace_empty_risk_resolved_prompt']), false, 'still risky, not marked resolved');
  assert.equal(active.html.includes(en['chat.turn_stopped']), false, 'transient warning cleared');
  assert.equal(active.html.includes(en['chat.byok_cancelled_after_uncertain']), true, 'independent prior risk remains visible');
  assert.equal(chat.draftText(), 'LOCAL-KEEP-C6H');
  actions['chat-summary-replace-cancel']();
  assert.equal(calls.length, before, 'cancel adds zero bridge calls');
  handler = previewOnly(profileA);
  const beforeRestore = calls.length;
  await actions['chat-byok']();
  await flush();
  assert.equal(active.box.value, '');
  assert.equal(active.html.includes(en['chat.byok_cancelled_after_uncertain']), true, 'cancel kept the independent prior risk');
  assert.equal(active.html.includes(en['chat.turn_stopped']), false);
  assert.deepEqual(calls.slice(beforeRestore).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
  assert.equal(calls.slice(beforeRestore).some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
});

test('C6i resolved pending summary prompt can be canceled without automatic preview', async () => {
  const summary = 'C6-I-RESOLVED-CANCEL-SUMMARY';
  const active = resetChat({ summary, draft: 'LOCAL-KEEP-C6I' });
  const parked = await parkEmptyRisk(active, 'C6-I-BUSY', profileA, 'pending');
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  assert.match(active.html, /id="chat-summary-replace"/);
  const beforeReceipt = calls.length;
  parked.cancel.resolve(false);
  await flush();
  assert.equal(calls.length, beforeReceipt);
  assert.equal(active.html.includes(en['chat.summary_replace_empty_risk_resolved_prompt']), true);
  assert.equal(active.html.includes(en['chat.turn_stopped']), false);
  assert.equal(active.box, null);
  const beforeCancel = calls.length;
  actions['chat-summary-replace-cancel']();
  assert.equal(calls.length, beforeCancel, 'cancel adds zero bridge calls');
  assert.equal(active.html.includes('id="chat-summary-replace"'), false);
  assert.equal(active.box, null, 'cancel does not start automatic preview');
  assert.equal(chat.draftText(), 'LOCAL-KEEP-C6I');
  parked.releaseReview('C6-I-LATE-REPLY-MUST-NOT-SURFACE');
  await flush();
  assert.equal(calls.length, beforeCancel);
  assert.equal(active.box, null);
  assert.equal(active.html.includes('C6-I-LATE-REPLY-MUST-NOT-SURFACE'), false);
});

async function restoreEmptyRisk(active, profile) {
  handler = previewOnly(profile);
  await actions['chat-byok']();
  await flush();
  assert.equal(active.box.value, '', 'empty risk restores without old body text');
  assert.equal(active.html.includes(en['chat.turn_stopped']), true, 'empty risk warning is present');
}

function assertStoppedOnlyLiveWarning(active, context) {
  assert.equal(active.html.includes(en['chat.turn_stopped']), true, `${context}: turn_stopped risk stays live`);
  assert.equal(active.html.includes(en['chat.turn_cancelled']), false, `${context}: no turn_cancelled false positive`);
  assert.equal(active.html.includes(en['chat.byok_prior_uncertain']), false, `${context}: no prior_uncertain false positive`);
  assert.equal(active.html.includes(en['chat.byok_cancelled_after_uncertain']), false, `${context}: no cancelled_after_uncertain false positive`);
}

function assertNoFalseDeliveryWarnings(active, context) {
  assert.equal(active.html.includes(en['chat.turn_stopped']), false, `${context}: no turn_stopped false positive`);
  assert.equal(active.html.includes(en['chat.turn_cancelled']), false, `${context}: no turn_cancelled false positive`);
  assert.equal(active.html.includes(en['chat.byok_prior_uncertain']), false, `${context}: no prior_uncertain false positive`);
  assert.equal(active.html.includes(en['chat.byok_cancelled_after_uncertain']), false, `${context}: no cancelled_after_uncertain false positive`);
}

for (const mode of ['true', 'pending', 'reject']) {
  test(`D1 empty delivery risk survives same-target recheck and late ${mode} receipt stays live`, async () => {
    const summary = 'D1-' + mode.toUpperCase() + '-SUMMARY';
    const active = resetChat({ summary, draft: 'LOCAL-KEEP-D1' });
    const parked = await parkEmptyRisk(active, 'D1-OLD-BUSY-TEXT', profileA, 'pending');
    await restoreEmptyRisk(active, profileA);
    const beforeRecheck = calls.length;
    handler = previewOnly(profileA);
    await actions['chat-byok']();
    await flush();
    assert.equal(active.box.value, '', 'same-target recheck never restores the old busy body');
    assertStoppedOnlyLiveWarning(active, 'D1 after recheck');
    const recheckCalls = calls.slice(beforeRecheck).map(([cmd]) => cmd);
    assert.equal(recheckCalls.includes('byok_check_target'), true);
    assert.equal(recheckCalls.every((cmd) => cmd === 'byok_get' || cmd === 'byok_check_target'), true);
    assert.equal(calls.slice(beforeRecheck).some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
    assert.equal(chat.draftText(), 'LOCAL-KEEP-D1');
    const beforeReceipt = calls.length;
    if (mode === 'true') parked.cancel.resolve(true);
    if (mode === 'reject') parked.cancel.reject(new Error('synthetic cancel rejection'));
    await flush();
    assert.equal(calls.length, beforeReceipt, 'late receipt adds zero bridge calls');
    assert.equal(active.box.value, '', 'late receipt does not start an automatic summary preview or restore old body text');
    assert.equal(active.html.includes('D1-OLD-BUSY-TEXT'), false);
    assertStoppedOnlyLiveWarning(active, 'D1 after receipt');
    assert.equal(chat.draftText(), 'LOCAL-KEEP-D1');
    parked.releaseReview('D1-LATE-REPLY-MUST-NOT-SURFACE');
    await flush();
    assert.equal(active.html.includes('D1-LATE-REPLY-MUST-NOT-SURFACE'), false);
  });
}

test('D2 explicit false after recheck clears this attempt warning live and restores no body', async () => {
  const summary = 'D2-FALSE-SUMMARY';
  const active = resetChat({ summary, draft: 'LOCAL-KEEP-D2' });
  const parked = await parkEmptyRisk(active, 'D2-OLD-BUSY-TEXT', profileA, 'pending');
  await restoreEmptyRisk(active, profileA);
  handler = previewOnly(profileA);
  await actions['chat-byok']();
  await flush();
  assert.equal(active.box.value, '');
  assertStoppedOnlyLiveWarning(active, 'D2 after recheck');
  const before = calls.length;
  parked.cancel.resolve(false);
  await flush();
  assert.equal(calls.length, before, 'late false adds zero bridge calls');
  assert.equal(active.box.value, '', 'late false does not open an automatic summary preview');
  assert.equal(active.html.includes('D2-OLD-BUSY-TEXT'), false, 'old busy body is never restored');
  assertNoFalseDeliveryWarnings(active, 'D2 after explicit false');
  assert.equal(chat.draftText(), 'LOCAL-KEEP-D2');
  parked.releaseReview('D2-LATE-REPLY');
  await flush();
  assert.equal(active.html.includes('D2-LATE-REPLY'), false);
});

test('D3 explicit false after recheck clears only transient warning and keeps independent prior risk live', async () => {
  const summary = 'D3-PRIOR-RISK-SUMMARY';
  const active = resetChat({ summary, draft: 'LOCAL-KEEP-D3' });
  const parked = await parkEmptyRiskWithPrior(active, 'D3-OLD-BUSY-TEXT', profileA);
  await restoreEmptyRisk(active, profileA);
  handler = previewOnly(profileA);
  await actions['chat-byok']();
  await flush();
  assert.equal(active.box.value, '');
  assert.equal(active.html.includes(en['chat.turn_stopped']), true);
  const before = calls.length;
  parked.cancel.resolve(false);
  await flush();
  assert.equal(calls.length, before, 'late false adds zero bridge calls');
  assert.equal(active.box.value, '', 'late false does not open an automatic summary preview');
  assert.equal(active.html.includes('D3-OLD-BUSY-TEXT'), false, 'old busy body is never restored');
  assert.equal(active.html.includes(en['chat.turn_stopped']), false, 'transient warning cleared live');
  assert.equal(active.html.includes(en['chat.turn_cancelled']), false);
  assert.equal(active.html.includes(en['chat.byok_prior_uncertain']), false);
  assert.equal(active.html.includes(en['chat.byok_cancelled_after_uncertain']), true, 'independent prior risk retained live');
  assert.equal(chat.draftText(), 'LOCAL-KEEP-D3');
  parked.releaseReview('D3-LATE-REPLY');
  await flush();
  assert.equal(active.html.includes('D3-LATE-REPLY'), false);
});

for (const mode of ['false', 'true']) {
  test(`D4 same-target recheck completes before target switch and late ${mode} receipt does not leak warnings`, async () => {
    const summary = 'D4-' + mode.toUpperCase() + '-TARGET-SWITCH-SUMMARY';
    const active = resetChat({ summary, draft: 'LOCAL-KEEP-D4' });
    const parked = await parkEmptyRisk(active, 'D4-OLD-BUSY-TEXT', profileA, 'pending');
    await restoreEmptyRisk(active, profileA);
    const beforeRecheck = calls.length;
    handler = previewOnly(profileA);
    await actions['chat-byok']();
    await flush();
    assert.equal(active.box.value, '', 'same-target recheck completes on the old target');
    assertStoppedOnlyLiveWarning(active, 'D4 after same-target recheck');
    const recheckCalls = calls.slice(beforeRecheck).map(([cmd]) => cmd);
    assert.equal(recheckCalls.includes('byok_check_target'), true);
    assert.equal(recheckCalls.every((cmd) => cmd === 'byok_get' || cmd === 'byok_check_target'), true);
    api.byokChanges.dispatchEvent(new Event('change'));
    assertNoFalseDeliveryWarnings(active, 'D4 after target change');
    const beforeSwitch = calls.length;
    handler = previewOnly(profileB);
    await actions['chat-byok']();
    await flush();
    const switchCalls = calls.slice(beforeSwitch).map(([cmd]) => cmd);
    assert.equal(switchCalls.includes('byok_check_target'), true);
    assert.equal(switchCalls.every((cmd) => cmd === 'byok_get' || cmd === 'byok_check_target'), true);
    assert.equal(calls.slice(beforeSwitch).some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
    assert.equal(active.box.value, '', 'new target has an empty box');
    assert.match(active.html, /b\.invalid\/v1/);
    assert.doesNotMatch(active.html, /a\.invalid|Model-A|D4-OLD-BUSY-TEXT/);
    assertNoFalseDeliveryWarnings(active, 'D4 on new target');
    const beforeReceipt = calls.length;
    if (mode === 'false') parked.cancel.resolve(false);
    else parked.cancel.resolve(true);
    await flush();
    assert.equal(calls.length, beforeReceipt, 'late receipt after switch adds zero calls');
    assert.equal(active.box.value, '');
    assert.match(active.html, /b\.invalid\/v1/);
    assertNoFalseDeliveryWarnings(active, 'D4 after late receipt');
    assert.equal(chat.draftText(), 'LOCAL-KEEP-D4');
    parked.releaseReview('D4-LATE-REPLY');
    await flush();
    assert.equal(active.html.includes('D4-LATE-REPLY'), false);
  });
}
