// Targeted Node regressions for the guarded local-summary -> external-preview replacement prompt.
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

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-summary-prompt-'));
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
const profileA = { keyRef: 'ref-summary-prompt-a', baseUrl: 'https://a.invalid/v1', model: 'Model-A' };
const profileB = { keyRef: 'ref-summary-prompt-b', baseUrl: 'https://b.invalid/v1', model: 'Model-B' };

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

function resetChat({ messages = [], draft = 'LOCAL-DRAFT' } = {}) {
  chat.destroy();
  chat.clearChat();
  calls.length = 0;
  S.instance = { state: 'stopped' };
  S.settings = { chat: {} };
  S.chat = {
    messages,
    busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null,
  };
  chat.onInput({ target: { id: 'chat-in', value: draft } });
  const active = installView();
  actions['chat-local']();
  chat.render();
  return active;
}

function summaryMessages(content) {
  return [{ role: 'system', content, done: true }];
}

async function parkExternal(active, saved, text) {
  handler = async (cmd) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return saved();
    throw new Error(`unexpected bridge call ${cmd}`);
  };
  await actions['chat-byok']();
  assert.equal(active.box.value, '');
  active.box.value = text;
  active.box.dispatchEvent(new Event('input'));
  chat.destroy();
  chat.render();
  assert.equal(active.box, null);
}

test('empty or raw-identical parked external draft keeps one-step summary preview', async () => {
  for (const scenario of ['none', 'same-raw']) {
    chat.destroy();
    const summary = '  ONE-STEP-RAW-SUMMARY  ';
    const active = resetChat({ messages: summaryMessages(summary), draft: 'LOCAL-KEEP' });
    let saved = profileA;
    handler = async (cmd, req) => {
      if (cmd === 'byok_get') return saved;
      if (cmd === 'byok_check_target') return saved;
      throw new Error(`unexpected bridge call ${cmd}`);
    };
    if (scenario === 'same-raw') await parkExternal(active, () => saved, summary);
    const before = calls.length;
    await actions['chat-summary-byok']({ dataset: { i: '0' } });
    await flush();
    assert.equal(active.html.includes('id="chat-summary-replace"'), false, `${scenario}: no prompt`);
    assert.equal(active.box.value, summary, `${scenario}: preview directly holds the raw summary`);
    assert.deepEqual(calls.slice(before).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
    assert.equal(calls.some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
    assert.equal(chat.draftText(), 'LOCAL-KEEP');
  }
});

test('any non-empty raw difference including whitespace-only prompts and preserves the exact choice', async () => {
  // A whitespace-only parked draft is non-empty and different from the summary.
  {
    const summary = 'WHITESPACE-SUMMARY';
    const external = '   ';
    const active = resetChat({ messages: summaryMessages(summary), draft: 'LOCAL-KEEP' });
    await parkExternal(active, () => profileA, external);
    await actions['chat-summary-byok']({ dataset: { i: '0' } });
    assert.match(active.html, /id="chat-summary-replace"/);
    actions['chat-summary-replace-cancel']();
    assert.equal(active.html.includes('id="chat-summary-replace"'), false);
    await actions['chat-byok']();
    assert.equal(active.box.value, external, 'cancel preserves the raw whitespace-only parked draft');
    chat.destroy();
    chat.render();
    await actions['chat-summary-byok']({ dataset: { i: '0' } });
    assert.match(active.html, /id="chat-summary-replace"/);
    const before = calls.length;
    await actions['chat-summary-replace-confirm']();
    await flush();
    assert.equal(active.box.value, summary);
    assert.deepEqual(calls.slice(before).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
    assert.equal(calls.some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
    assert.equal(chat.draftText(), 'LOCAL-KEEP');
    chat.destroy();
  }
  // One trailing whitespace difference is still a difference; confirmation keeps the raw summary.
  {
    const summary = '  STRICT-RAW-SUMMARY  ';
    const external = '   STRICT-RAW-SUMMARY  ';
    const active = resetChat({ messages: summaryMessages(summary), draft: 'LOCAL-KEEP-2' });
    await parkExternal(active, () => profileA, external);
    await actions['chat-summary-byok']({ dataset: { i: '0' } });
    assert.match(active.html, /id="chat-summary-replace"/);
    assert.equal(active.html.includes(external), false);
    actions['chat-summary-replace-cancel']();
    await actions['chat-byok']();
    assert.equal(active.box.value, external);
    chat.destroy();
    chat.render();
    await actions['chat-summary-byok']({ dataset: { i: '0' } });
    const before = calls.length;
    await actions['chat-summary-replace-confirm']();
    await flush();
    assert.equal(active.box.value, summary, 'preview holds the raw summary with exact spaces');
    assert.deepEqual(calls.slice(before).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
    assert.equal(calls.some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
    assert.equal(chat.draftText(), 'LOCAL-KEEP-2');
  }
});

test('bilingual prompt keeps a different parked draft on cancel and replaces only after confirm', async () => {
  for (const lang of ['en', 'zh-CN']) {
    i18n.setLanguage(lang);
    const catalog = lang === 'en' ? en : zh;
    const summary = 'REPLACE-SUMMARY';
    const external = 'EXTERNAL-PARKED-SECRET-MARKER';
    const active = resetChat({ messages: summaryMessages(summary), draft: 'LOCAL-KEEP' });
    const profile = profileA;
    await parkExternal(active, () => profile, external);
    const beforePrompt = calls.length;
    await actions['chat-summary-byok']({ dataset: { i: '0' } });
    assert.equal(active.box, null);
    assert.match(active.html, /id="chat-summary-replace"/);
    assert.equal(active.html.includes(catalog['chat.summary_replace_prompt']), true);
    assert.equal(active.html.includes(catalog['chat.summary_replace_cancel']), true);
    assert.equal(active.html.includes(catalog['chat.summary_replace_confirm']), true);
    assert.equal(active.html.includes(external), false, `${lang}: prompt must not display parked draft`);
    assert.equal(calls.length, beforePrompt, `${lang}: prompt itself makes no bridge call`);
    assert.equal(active.html.includes('byok_prepare_turn'), false);
    assert.equal(chat.draftText(), 'LOCAL-KEEP');

    // Cancel keeps the parked draft; routing back and re-entering preview still shows the old external draft.
    actions['chat-summary-replace-cancel']();
    assert.equal(active.html.includes('id="chat-summary-replace"'), false);
    assert.equal(calls.length, beforePrompt);
    await actions['chat-byok']();
    assert.equal(active.box.value, external, `${lang}: cancel keeps the parked external draft`);
    chat.destroy();
    chat.render();

    // Prompt again and explicitly choose replace.
    await actions['chat-summary-byok']({ dataset: { i: '0' } });
    assert.match(active.html, /id="chat-summary-replace"/);
    const beforeConfirm = calls.length;
    await actions['chat-summary-replace-confirm']();
    await flush();
    assert.equal(active.box.value, summary);
    assert.equal(active.box.value.includes(external), false);
    assert.equal(active.html.includes(catalog['chat.target_verified']), true);
    assert.deepEqual(calls.slice(beforeConfirm).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
    assert.equal(calls.slice(beforeConfirm).some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
    assert.equal(JSON.stringify(calls).includes(external), false);
    assert.equal(chat.draftText(), 'LOCAL-KEEP');
  }
  i18n.setLanguage('en');
});

test('return navigation clears an unanswered prompt but preserves the parked external draft and local draft', async () => {
  const summary = 'RETURN-SUMMARY';
  const external = 'NAV-PARKED-EXTERNAL-MARKER';
  const active = resetChat({ messages: summaryMessages(summary), draft: 'LOCAL-KEEP' });
  await parkExternal(active, () => profileA, external);
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  assert.match(active.html, /id="chat-summary-replace"/);
  assert.equal(active.html.includes(external), false);

  chat.destroy();
  chat.render();
  assert.equal(active.html.includes('id="chat-summary-replace"'), false, 'prompt is in-memory UI only across navigation');
  assert.equal(active.box, null);
  assert.equal(chat.draftText(), 'LOCAL-KEEP');
  chat.onInput({ target: { id: 'chat-in', value: 'LOCAL-EDITED-AFTER-RETURN' } });
  assert.equal(chat.draftText(), 'LOCAL-EDITED-AFTER-RETURN');
  const before = calls.length;
  await actions['chat-byok']();
  assert.equal(active.box.value, external, 'parked external draft survives return navigation');
  assert.equal(chat.draftText(), 'LOCAL-EDITED-AFTER-RETURN');
  assert.deepEqual(calls.slice(before).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
  assert.equal(calls.some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
  assert.equal(JSON.stringify(calls).includes(external), false);
});

test('editing the local draft after the prompt keeps the new text through cancel and confirm', async () => {
  const summary = 'EDIT-AFTER-PROMPT-SUMMARY';
  const external = 'EXTERNAL-BEFORE-EDIT';
  const active = resetChat({ messages: summaryMessages(summary), draft: 'LOCAL-BEFORE-PROMPT' });
  await parkExternal(active, () => profileA, external);
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  assert.match(active.html, /id="chat-summary-replace"/);
  chat.onInput({ target: { id: 'chat-in', value: 'LOCAL-EDITED-AFTER-PROMPT' } });
  assert.equal(chat.draftText(), 'LOCAL-EDITED-AFTER-PROMPT');
  assert.match(active.html, /id="chat-summary-replace"/, 'prompt remains while the local draft is edited');
  const beforeCancel = calls.length;
  actions['chat-summary-replace-cancel']();
  assert.equal(calls.length, beforeCancel);
  assert.equal(chat.draftText(), 'LOCAL-EDITED-AFTER-PROMPT');
  await actions['chat-byok']();
  assert.equal(active.box.value, external, 'cancel preserves parked external draft');
  assert.equal(chat.draftText(), 'LOCAL-EDITED-AFTER-PROMPT');
  chat.destroy();
  chat.render();
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  assert.match(active.html, /id="chat-summary-replace"/);
  chat.onInput({ target: { id: 'chat-in', value: 'LOCAL-EDITED-BEFORE-CONFIRM' } });
  assert.equal(chat.draftText(), 'LOCAL-EDITED-BEFORE-CONFIRM');
  const beforeConfirm = calls.length;
  await actions['chat-summary-replace-confirm']();
  await flush();
  assert.equal(active.box.value, summary);
  assert.equal(active.box.value.includes(external), false);
  assert.equal(chat.draftText(), 'LOCAL-EDITED-BEFORE-CONFIRM', 'confirm keeps the newer local draft');
  assert.deepEqual(calls.slice(beforeConfirm).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
  assert.equal(calls.some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
});

test('switching Chat session while a replacement prompt is pending clears old prompt and parked draft', async () => {
  const oldSummary = 'OLD-SESSION-SUMMARY';
  const oldExternal = 'OLD-SESSION-PARKED-MARKER';
  const newSummary = 'NEW-SESSION-SUMMARY';
  const active = resetChat({ messages: summaryMessages(oldSummary), draft: 'OLD-SESSION-DRAFT' });
  await parkExternal(active, () => profileA, oldExternal);
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  assert.match(active.html, /id="chat-summary-replace"/);
  assert.equal(active.html.includes(oldExternal), false);

  chat.clearChat();
  S.chat = {
    messages: summaryMessages(newSummary),
    busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null,
  };
  chat.onInput({ target: { id: 'chat-in', value: 'NEW-SESSION-DRAFT' } });
  chat.render();
  assert.equal(active.html.includes('id="chat-summary-replace"'), false);
  assert.equal(chat.draftText(), 'NEW-SESSION-DRAFT');
  await actions['chat-byok']();
  assert.equal(active.box.value, '', 'old parked external draft is not carried to the new session preview');
  assert.equal(active.box.value.includes(oldExternal), false);
  assert.equal(JSON.stringify(calls).includes(oldExternal), false);
  actions['chat-local']();
  chat.render();
  const beforeSummary = calls.length;
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  assert.equal(active.html.includes('id="chat-summary-replace"'), false, 'new session summary stays one-step');
  assert.equal(active.box.value, newSummary);
  assert.equal(active.box.value.includes(oldExternal), false);
  assert.equal(active.box.value.includes(oldSummary), false);
  assert.deepEqual(calls.slice(beforeSummary).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
  assert.equal(calls.some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
  assert.equal(chat.draftText(), 'NEW-SESSION-DRAFT');
});

test('old target switch clears the pending prompt and never carries old draft or summary into the new target', async () => {
  const summary = 'NEW-TARGET-SUMMARY';
  const external = 'OLD-TARGET-PARKED-MARKER';
  const active = resetChat({ messages: summaryMessages(summary), draft: 'LOCAL-KEEP' });
  let saved = profileA;
  await parkExternal(active, () => saved, external);
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  assert.match(active.html, /id="chat-summary-replace"/);
  const beforeChange = calls.length;

  // Old profile changes while the replacement prompt is pending: old parked draft and prompt are dropped.
  saved = profileB;
  api.byokChanges.dispatchEvent(new Event('change'));
  assert.equal(active.html.includes('id="chat-summary-replace"'), false);
  assert.equal(active.html.includes(external), false);
  assert.equal(calls.length, beforeChange);
  chat.onInput({ target: { id: 'chat-in', value: 'LOCAL-EDITED-AFTER-TARGET-SWITCH' } });
  assert.equal(chat.draftText(), 'LOCAL-EDITED-AFTER-TARGET-SWITCH');
  await actions['chat-byok']();
  assert.equal(active.box.value, '', 'old target draft is not restored on the new target');
  assert.match(active.html, /b\.invalid\/v1/);
  assert.doesNotMatch(active.html, /a\.invalid|Model-A|OLD-TARGET-PARKED-MARKER/);

  // Return local and select the summary: one step on the new target, never the old draft.
  actions['chat-local']();
  chat.render();
  const beforeSummary = calls.length;
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  assert.equal(active.box.value, summary);
  assert.equal(active.box.value.includes(external), false);
  assert.deepEqual(calls.slice(beforeSummary).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
  assert.equal(JSON.stringify(calls).includes(external), false);
  assert.equal(calls.some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
  assert.equal(chat.draftText(), 'LOCAL-EDITED-AFTER-TARGET-SWITCH');

  // Old target changes while confirm is waiting for its check: invalidated preview must not inject the old summary.
  chat.destroy();
  chat.clearChat();
  const active2 = resetChat({ messages: summaryMessages(summary), draft: 'LOCAL-KEEP-2' });
  saved = profileA;
  await actions['chat-byok']();
  active2.box.value = external;
  active2.box.dispatchEvent(new Event('input'));
  chat.destroy();
  chat.render();
  let resolveStaleCheck;
  handler = async (cmd) => {
    if (cmd === 'byok_get') return saved;
    if (cmd === 'byok_check_target') {
      return new Promise((resolve) => { resolveStaleCheck = () => resolve(profileA); });
    }
    throw new Error(`unexpected bridge call ${cmd}`);
  };
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  assert.match(active2.html, /id="chat-summary-replace"/);
  const confirmPending = actions['chat-summary-replace-confirm']();
  await flush();
  assert.ok(resolveStaleCheck, 'confirm started target verification');
  saved = profileB;
  api.byokChanges.dispatchEvent(new Event('change'));
  resolveStaleCheck();
  await confirmPending;
  await flush();
  assert.equal(active2.html.includes(summary), false, 'invalidated preview must not inject the selected summary');
  assert.equal(active2.html.includes(external), false);
  assert.equal(active2.box, null);
  assert.equal(calls.some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
  assert.equal(chat.draftText(), 'LOCAL-KEEP-2');
  handler = async (cmd, req) => {
    if (cmd === 'byok_get') return saved;
    if (cmd === 'byok_check_target') return saved;
    throw new Error(`unexpected bridge call ${cmd}`);
  };
  actions['chat-local']();
  chat.render();
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  assert.match(active2.html, /b\.invalid\/v1/);
  assert.equal(active2.box.value, summary);
  assert.equal(active2.box.value.includes(external), false);
});

test('late target verification after returning and editing the new draft cannot overwrite it', async () => {
  const summary = 'STALE-CONFIRM-SUMMARY';
  const external = 'STALE-PARKED-EXTERNAL';
  const active = resetChat({ messages: summaryMessages(summary), draft: 'LOCAL-BEFORE' });
  await parkExternal(active, () => profileA, external);
  await actions['chat-summary-byok']({ dataset: { i: '0' } });
  assert.match(active.html, /id="chat-summary-replace"/);
  let resolveStaleCheck;
  handler = async (cmd) => {
    if (cmd === 'byok_get') return profileA;
    if (cmd === 'byok_check_target') return new Promise((resolve) => { resolveStaleCheck = () => resolve(profileA); });
    throw new Error(`unexpected bridge call ${cmd}`);
  };
  const pendingConfirm = actions['chat-summary-replace-confirm']();
  await flush();
  assert.ok(resolveStaleCheck, 'confirm started target verification');
  actions['chat-local']();
  chat.render();
  chat.onInput({ target: { id: 'chat-in', value: 'NEW-DRAFT-AFTER-LATE-CHECK' } });
  assert.equal(chat.draftText(), 'NEW-DRAFT-AFTER-LATE-CHECK');
  assert.equal(active.html.includes('id="chat-summary-replace"'), false);
  const localHtml = active.html;
  resolveStaleCheck();
  await pendingConfirm;
  await flush();
  assert.equal(chat.draftText(), 'NEW-DRAFT-AFTER-LATE-CHECK');
  assert.equal(active.html, localHtml, 'late verification does not rebuild or inject into the local view');
  assert.equal(active.html.includes(en['chat.target_verified']), false);
  assert.equal(active.box, null);
  assert.equal(calls.some(([cmd]) => cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn'), false);
  assert.equal(JSON.stringify(calls).includes(external), false);
  assert.deepEqual(S.chat.messages.map((m) => [m.role, m.content]), [['system', summary]]);
});
