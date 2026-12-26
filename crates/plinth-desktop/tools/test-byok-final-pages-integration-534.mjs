// New targeted synthetic cross-page integration for the 530+554 baseline plus 534
// BYOK setup/help merge: actual UI modules (settings, byok, help, chat) in one
// synthetic document with an in-memory fake bridge. No network, host, real
// settings, credentials, environment variables, logs or user data are read.
// Run: node --test tools/test-byok-final-pages-integration-534.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const ui = new URL('../ui/', import.meta.url);
const source = (path) => readFileSync(new URL(path, ui), 'utf8');
const en = JSON.parse(source('i18n/en.json'));
const zh = JSON.parse(source('i18n/zh-CN.json'));
const js = (name) => new URL('js/' + name, ui).href;

globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: false });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setTimeout = (fn) => { fn(0); return 1; };
globalThis.clearTimeout = () => {};
globalThis.setInterval = () => 1;
globalThis.clearInterval = () => {};
globalThis.MutationObserver = class { observe() {} disconnect() {} };
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.HTMLDialogElement = class {};
globalThis.CSS = { escape: (s) => String(s) };
globalThis.location = { hash: '#/settings' };

function fakeEl(extra = {}) {
  const listeners = new Map();
  const node = {
    classList: { add() {}, remove() {}, contains: () => false, toggle() {} },
    style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0, open: false, hidden: false,
    offsetParent: null, isConnected: true,
    append(child) { node.children.push(child); }, remove() {},
    animate: () => ({ finished: Promise.resolve(), cancel() {} }),
    addEventListener(type, fn) { listeners.set(type, [...(listeners.get(type) || []), fn]); },
    dispatchEvent(event) { for (const fn of listeners.get(event.type) || []) fn(event); return true; },
    setAttribute() {}, getAttribute: () => null, removeAttribute() {},
    querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
    focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {}, showModal() {}, close() {},
    replaceChildren() {}, replaceWith() {}, textContent: '', innerHTML: '',
    ...extra,
  };
  return node;
}

const toasts = [];
const toastHost = fakeEl({ id: 'toasts', append: (el) => { toasts.push(el); } });
const settingsView = fakeEl({ id: 'settings-view' });
const helpView = fakeEl({ id: 'help-view' });
const helpInput = fakeEl({ id: 'help-q', value: '', selectionStart: 0, selectionEnd: 0, setSelectionRange() {} });
const project = fakeEl({ id: 'settings-project', open: false });
const projectBody = fakeEl({ id: 'project-body' });
const main = { scrollTop: 0 };

// Unified real-chat synthetic view: parses the actual chat.js markup and
// exposes the real controls for DOM-like events, including round preview.
const chatView = fakeEl({ id: 'chat-view' });
let previewBox = null;
let previewButton = null;
let reviewButton = null;
let roundPreviewButton = null;
let checkbox = null;
let previewNode = null;
let previewText = null;
let localInput = null;
const PREVIEW_RE = /<pre\b[^>]*\bid="byok-round-preview-text"[^>]*>([\s\S]*?)<\/pre>/;
function decodeHtml(s) {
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
function visiblePreText(raw) {
  const text = decodeHtml(raw.replace(/\r\n?/g, '\n'));
  return text.startsWith('\n') ? text.slice(1) : text;
}
function control(id) {
  const self = fakeEl({ id, value: '', checked: false, offsetParent: null });
  self.click = () => self.dispatchEvent(new Event('click'));
  return self;
}
Object.defineProperty(chatView, 'innerHTML', {
  get() { return this._html || ''; },
  set(value) {
    this._html = String(value);
    previewBox = this._html.includes('id="byok-text"') ? control('byok-text') : null;
    reviewButton = this._html.includes('id="byok-review"') ? control('byok-review') : null;
    roundPreviewButton = this._html.includes('id="byok-round-preview"') ? control('byok-round-preview') : null;
    if (this._html.includes('id="byok-use-previous"')) {
      checkbox = control('byok-use-previous');
      const open = this._html.indexOf('id="byok-use-previous"');
      const close = this._html.indexOf('>', open);
      checkbox.checked = /\bchecked\b/.test(this._html.slice(open, close));
    } else checkbox = null;
    const match = this._html.match(PREVIEW_RE);
    previewText = match ? visiblePreText(match[1]) : null;
    previewNode = match ? {
      remove() {
        chatView._html = chatView._html.replace(PREVIEW_RE, '');
        previewNode = null;
        previewText = null;
      },
    } : null;
    if (this._html.includes('id="chat-in"')) {
      localInput = control('chat-in');
      localInput.value = '';
    } else localInput = null;
  },
  _html: '',
});
chatView.replaceChildren = () => { chatView._html = ''; previewBox = null; reviewButton = null; roundPreviewButton = null; checkbox = null; previewNode = null; previewText = null; };
chatView.contains = (node) => node === previewBox || node === reviewButton || node === roundPreviewButton || node === checkbox || node === chatView;

const dlg = { open: false, dataset: {}, textContent: '', querySelectorAll() { return [...Object.values(byokNodes).slice(0, 5)]; } };
const byokNodes = Object.fromEntries(['base', 'model', 'key', 'remove', 'save', 'status'].map((id) =>
  ['#byok-' + id, fakeEl({ id: 'byok-' + id, value: '', disabled: false, hidden: false, focus() { byokNodes.focused = id; } })]));
for (const node of Object.values(byokNodes)) node.value = '';
byokNodes['#byok-remove'].hidden = true;

globalThis.document = {
  documentElement: { lang: 'en', dataset: {}, style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (sel) => {
    if (sel === '[data-view=settings]') return settingsView;
    if (sel === '[data-view=help]') return helpView;
    if (sel === '[data-view=chat]') return chatView;
    if (sel === '#toasts') return toastHost;
    if (sel === '#help-q') return helpInput;
    if (sel === '#project-body') return projectBody;
    if (sel === '#settings-project') return project;
    if (sel === '#main') return main;
    if (sel === '#dlg-byok') return dlg;
    if (sel === '#byok-text') return previewBox;
    if (sel === '#byok-review') return reviewButton;
    if (sel === '#byok-round-preview') return roundPreviewButton;
    if (sel === '#byok-use-previous') return checkbox;
    if (sel === '#byok-round-preview-text') return previewNode;
    if (sel === '#chat-in') return localInput;
    if (sel === '#chat-space' || sel === '#chat-list' || sel === '#chat-settings') return null;
    return byokNodes[sel] || null;
  },
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
  getElementById: (id) => {
    if (id === 'help-q') return helpInput;
    if (id === 'byok-text') return previewBox;
    if (id === 'byok-review') return reviewButton;
    if (id === 'byok-round-preview') return roundPreviewButton;
    if (id === 'byok-use-previous') return checkbox;
    if (id === 'byok-round-preview-text') return previewNode;
    return byokNodes['#' + id] || null;
  },
};

let binding = null;
let keySeq = 0;
let reviewMode = 'cancel';
let turnVersionSeq = 0;
let lastTurnVersion = null;
const usedTurnVersions = new Set();
const turnVersions = [];
const calls = [];
const sanitized = (req) => {
  if (!req || typeof req !== 'object') return req;
  const copy = structuredClone(req);
  if ('apiKey' in copy) copy.apiKey = '<redacted>';
  return copy;
};
globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args?.req;
      calls.push([cmd, sanitized(req)]);
      if (cmd === 'byok_get_turn_version') assert.deepEqual(args, {}, 'byok_get_turn_version must carry no request fields');
      if (cmd === 'byok_get') return binding ? structuredClone(binding.profile) : null;
      if (cmd === 'byok_save') {
        const current = binding?.profile.keyRef ?? null;
        if (req.previousRef !== current) throw 'byok_stale';
        const keyRef = `ref-${++keySeq}`;
        binding = { profile: { baseUrl: req.baseUrl, model: req.model.trim(), keyRef }, key: req.apiKey };
        return structuredClone(binding.profile);
      }
      if (cmd === 'byok_check_target') {
        if (!binding || binding.profile.keyRef !== req.keyRef) throw 'byok_stale';
        return structuredClone(binding.profile);
      }
      if (cmd === 'byok_delete') {
        if (!binding || binding.profile.keyRef !== req.keyRef) throw 'byok_stale';
        binding = null;
        return null;
      }
      if (cmd === 'byok_get_turn_version') {
        assert.equal(req, undefined, 'version read carries no request fields');
        turnVersionSeq += 1;
        lastTurnVersion = `opaque-version-${turnVersionSeq}`;
        turnVersions.push(lastTurnVersion);
        return lastTurnVersion;
      }
      if (cmd === 'byok_prepare_turn') {
        assert.deepEqual(Object.keys(req).sort(), ['expectedVersion', 'keyRef', 'text'], 'prepare request carries exact keyRef, text, expectedVersion fields');
        assert.equal(req.expectedVersion, lastTurnVersion, 'prepare must use the immediately preceding per-transaction version');
        assert.equal(usedTurnVersions.has(req.expectedVersion), false, 'opaque version is single-use per transaction');
        usedTurnVersions.add(req.expectedVersion);
        return `ticket-synthetic-${calls.filter(([c]) => c === 'byok_prepare_turn').length}`;
      }
      if (cmd === 'byok_review_turn') {
        if (reviewMode === 'cancel') throw 'byok_cancelled';
        if (reviewMode === 'answer') return 'First confirmed synthetic reply';
        return 'Second confirmed synthetic reply';
      }
      if (cmd === 'byok_cancel_turn') return false;
      if (cmd === 'chat_send') throw new Error('chat_send must not run in BYOK preview integration');
      if (cmd === 'settings_set') throw new Error('settings_set must not run in this synthetic integration');
      if (cmd === 'cli_info' || cmd === 'audio_hosts_status') return null;
      if (cmd === 'settings_get') return { settings: {} };
      return {};
    },
  },
  event: { listen: async () => () => {} },
};

const I = await import(js('i18n.js'));
I.setCatalogs({ en, 'zh-CN': zh });
I.setLanguage('en');
const util = await import(js('util.js'));
const routes = await import(js('routes.js'));
const store = await import(js('store.js'));
const { api, byokChanges } = await import(js('api.js'));
const settings = await import(js('screens/settings.js'));
const help = await import(js('screens/help.js'));
const glossary = await import(js('glossary.js'));
const { byokActions } = await import(js('screens/byok.js'));
const chat = await import(js('screens/chat.js'));
const { S } = store;

const notices = [];
const byok = byokActions({
  $: (id) => id === '#dlg-byok' ? dlg : byokNodes[id],
  api, t: I.t, openDlg: (d) => { d.open = true; },
  closeDlg: (d) => { d.open = false; d.onclose?.(); },
  confirmDialog: async () => false,
  toast: (m) => { notices.push(m); },
});
const commandNames = () => calls.map(([cmd]) => cmd);
const sendCommands = () => commandNames().filter((cmd) => ['byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn', 'byok_cancel_turn', 'chat_send'].includes(cmd));
const closeToasts = () => { toasts.length = 0; notices.length = 0; };
const typeBox = (value) => {
  assert.ok(previewBox, 'BYOK textarea should be rendered');
  previewBox.value = value;
  previewBox.dispatchEvent(new Event('input'));
};
const clickReview = async () => {
  assert.ok(reviewButton, 'review button should be rendered');
  reviewButton.click();
  await new Promise((resolve) => setImmediate(resolve));
  await new Promise((resolve) => setImmediate(resolve));
};
const togglePrevious = (checked) => {
  assert.ok(checkbox, 'previous-round checkbox should be rendered after a completed first round');
  checkbox.checked = checked;
  checkbox.dispatchEvent(new Event('change'));
};

test('Settings save -> Help/Chat navigation -> preview target -> first round -> explicit previous round -> cancel preserves draft and never unexpectedly sends', async () => {
  // 1. Actual Settings page renders concise bilingual BYOK entry points.
  for (const lang of ['en', 'zh-CN']) {
    I.setLanguage(lang);
    S.settings = { onboarding: { done: true, step: 0, choices: {} }, chat: {}, update_mode: 'auto' };
    location.hash = '#/settings';
    settings.render();
    const html = settingsView.innerHTML;
    assert.ok(html.includes(I.t('byok.next_step')), `${lang}: settings next-step hint`);
    assert.ok(html.includes(I.t('byok.open_chat')), `${lang}: open chat label`);
    assert.ok(html.includes(I.t('byok.help_steps')), `${lang}: help steps label`);
    assert.match(html, /data-action="byok-open"/);
    assert.match(html, /data-action="goto" data-to="chat"/);
    assert.match(html, /data-action="goto" data-to="help"/);
    assert.equal(html.includes(I.t('help.byok.step1')), false, `${lang}: full help steps stay on Help`);
  }
  I.setLanguage('en');

  // 2. Existing navigation moves to Help without API/BYOK/send calls.
  calls.length = 0;
  util.go('help');
  assert.equal(location.hash, '#/help');
  assert.equal(routes.parse(location.hash).view, 'help');

  // 3. Actual Help page renders the merged setup + previous-round guide and glossary in both languages.
  for (const lang of ['en', 'zh-CN']) {
    I.setLanguage(lang);
    S.settings = { onboarding: { done: true, step: 0, choices: {} }, chat: {}, update_mode: 'auto' };
    helpInput.value = '';
    help.onInput({ target: { id: 'help-q', value: '', selectionStart: 0, selectionEnd: 0 } });
    const html = helpView.innerHTML;
    const start = html.indexOf('id="help-byok"');
    assert.ok(start >= 0, `${lang}: help BYOK card exists`);
    assert.ok(start < html.indexOf('id="h-gl"'), `${lang}: BYOK card is before glossary`);
    const end = html.indexOf('</section>', start);
    const section = html.slice(html.lastIndexOf('<section', start), end + '</section>'.length);
    for (const key of ['help.byok.title', 'help.byok.intro', 'help.byok.round_title']) {
      assert.ok(section.includes(I.escHtml(I.t(key))), `${lang}: ${key}`);
    }
    for (let n = 1; n <= 6; n += 1) assert.ok(section.includes(I.escHtml(I.t(`help.byok.step${n}`))), `${lang}: step${n}`);
    for (let n = 1; n <= 3; n += 1) assert.ok(section.includes(I.escHtml(I.t(`help.byok.round${n}`))), `${lang}: round${n}`);
    assert.doesNotMatch(section, /<button|data-action=/, `${lang}: guide invents no controls`);
    assert.ok(html.includes('id="term-byok"'), `${lang}: glossary BYOK entry`);
    assert.ok(glossary.TERMS.some((term) => term.id === 'byok'));
    if (lang === 'en') {
      assert.ok(I.t('help.byok.step4').includes(I.t('chat.turn_review')));
      assert.ok(I.t('help.byok.round1').includes(en['chat.round_include_previous']));
      assert.ok(I.t('help.byok.round2').includes(en['chat.round_preview']));
    } else {
      assert.ok(I.t('help.byok.step4').includes(I.t('chat.turn_review')));
      assert.ok(I.t('help.byok.round1').includes(zh['chat.round_include_previous']));
      assert.ok(I.t('help.byok.round2').includes(zh['chat.round_preview']));
    }
  }
  I.setLanguage('en');
  helpInput.value = 'byok';
  help.onInput({ target: { id: 'help-q', value: 'byok', selectionStart: 4, selectionEnd: 4 } });
  assert.ok(helpView.innerHTML.includes('id="term-byok"'));
  assert.equal(helpView.innerHTML.includes('id="term-vram"'), false);
  assert.deepEqual(calls, [], 'rendering Settings/Help and navigation never calls settings/BYOK/send commands');
  assert.deepEqual(sendCommands(), []);

  // 4. Navigate to Chat and save a profile through the actual setup dialog in Settings.
  util.go('chat');
  assert.equal(location.hash, '#/chat');
  assert.equal(routes.parse(location.hash).view, 'chat');
  calls.length = 0;
  const fakeKey = 'synthetic-534-merge-secret-only';
  const baseUrl = 'https://service.invalid/team/v1';
  const model = 'vendor/test-model';
  await byok['byok-open']();
  byokNodes['#byok-base'].value = baseUrl;
  byokNodes['#byok-model'].value = `  ${model}  `;
  byokNodes['#byok-key'].value = fakeKey;
  await byok['byok-save']();
  assert.equal(dlg.open, false);
  assert.deepEqual(commandNames(), ['byok_get', 'byok_save']);
  assert.deepEqual(binding.profile, { baseUrl, model, keyRef: 'ref-1' });
  assert.equal(JSON.stringify([notices, byokNodes, dlg.dataset, calls]).includes(fakeKey), false, 'saved synthetic key never reaches UI state, calls, or notices');

  // 5. Existing Chat entry previews the saved target offline (from local mode), keeping local draft local.
  chat.onInput({ target: { id: 'chat-in', value: 'local draft stays local' } });
  assert.equal(chat.draftText(), 'local draft stays local');
  calls.length = 0;
  await chat.actions['chat-byok']();
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(commandNames(), ['byok_get', 'byok_check_target'], 'selecting saved target is an offline check only');
  assert.ok(chatView.innerHTML.includes(model));
  assert.ok(chatView.innerHTML.includes(`${baseUrl}/chat/completions`));
  assert.ok(chatView.innerHTML.includes(I.t('chat.target_verified')));
  assert.equal(chatView.innerHTML.includes(fakeKey), false);
  assert.equal(chatView.innerHTML.includes('ref-1'), false);
  assert.equal(chatView.innerHTML.includes('local draft stays local'), false);
  assert.ok(previewBox && reviewButton, 'verified preview renders editable box and review button');
  assert.deepEqual(sendCommands(), [], 'no send before confirmation');

  // 6. First round: explicit review -> synthetic host answer; one prepare/review, no chat_send.
  typeBox('first round draft');
  assert.deepEqual(sendCommands(), [], 'typing alone sends nothing');
  reviewMode = 'answer';
  await clickReview();
  assert.deepEqual(sendCommands(), ['byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn'], 'first round reads version then explicitly prepared and reviewed once');
  assert.deepEqual(turnVersions, ['opaque-version-1'], 'first round reads one opaque version');
  assert.ok(chatView.innerHTML.includes('First confirmed synthetic reply'));
  assert.ok(chatView.innerHTML.includes(I.t('chat.turn_reply')));
  assert.ok(checkbox, 'completed first round offers previous-round checkbox');
  assert.equal(checkbox.checked, false, 'previous round is not selected by default');
  assert.equal(document.querySelector('#byok-text')?.value, '', 'draft cleared after completed first round');
  assert.equal(chat.draftText(), 'local draft stays local', 'local Chat draft stays local');

  // Bilingual chat labels exist while the actual preview is rendered, then restore English.
  I.setLanguage('zh-CN');
  chat.render();
  assert.ok(chatView.innerHTML.includes(zh['chat.round_include_previous']));
  assert.ok(chatView.innerHTML.includes(zh['chat.round_preview']));
  assert.ok(chatView.innerHTML.includes(I.t('chat.turn_review')));
  I.setLanguage('en');
  chat.render();

  // 7. Second round: explicitly tick previous round; full flattened preview shows Q&A + current body.
  const includeBefore = calls.length;
  typeBox('second round draft');
  togglePrevious(true);
  assert.equal(checkbox.checked, true);
  assert.ok(previewNode && previewText, 'selecting previous round renders its full preview');
  assert.ok(previewText.includes('Previous round (selected Q&A)'));
  assert.ok(previewText.includes('first round draft'));
  assert.ok(previewText.includes('First confirmed synthetic reply'));
  assert.ok(previewText.includes('second round draft'));
  assert.equal(calls.length, includeBefore, 'selecting previous round does not call bridge');
  assert.deepEqual(sendCommands(), ['byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn'], 'no new send from selection');

  // 8. Explicit review of selected preview + cancel at native confirmation: no send, draft preserved.
  reviewMode = 'cancel';
  await clickReview();
  assert.deepEqual(sendCommands(), [
    'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn',
    'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn',
  ], 'second round uses one fresh version then a fresh prepare/review pair only');
  assert.deepEqual(turnVersions, ['opaque-version-1', 'opaque-version-2'], 'second round reads an independent fresh opaque version');
  assert.ok(chatView.innerHTML.includes(I.t('chat.turn_cancelled')));
  assert.ok(document.querySelector('#byok-text')?.value === 'second round draft', 'cancelled second confirmation preserves the current editable draft');
  assert.equal(checkbox.checked, true, 'selection remains checked after cancel');
  assert.equal(chat.draftText(), 'local draft stays local');
  assert.equal(commandNames().includes('chat_send'), false, 'no local/confirmed send command');
  assert.equal(commandNames().includes('settings_set'), false, 'no settings write');
  assert.equal(commandNames().includes('byok_cancel_turn'), false, 'host rejected confirmation before any cancel-turn call');
  // No automatic retry after cancellation.
  const afterCancel = calls.length;
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(calls.length, afterCancel, 'cancellation triggers no automatic retry');
  assert.equal(calls.filter(([cmd]) => cmd === 'byok_prepare_turn').length, 2, 'exactly first-round and second-round preparations');
  assert.equal(calls.filter(([cmd]) => cmd === 'byok_review_turn').length, 2, 'exactly first-round and cancelled second-round reviews');
  assert.equal(JSON.stringify([notices, byokNodes, dlg.dataset, calls, chatView.innerHTML]).includes(fakeKey), false, 'synthetic key never leaked in UI or recorded sanitized calls');
  closeToasts();
});
