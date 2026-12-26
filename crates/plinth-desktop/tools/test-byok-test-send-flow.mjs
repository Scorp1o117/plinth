// Offline synthetic verification of the existing BYOK single-turn chain as a user-initiated minimal test send:
// save a profile in Settings, open Chat, select that saved target (offline preview), keep local/preview drafts,
// and prove nothing is prepared or sent until the user explicitly reviews and confirms.
// No real service, credential store, settings file, network or chat.js/send changes.
// Run: node --test tools/test-byok-test-send-flow.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const ui = new URL('../ui/', import.meta.url);
const source = (path) => readFileSync(new URL(path, ui), 'utf8');
const en = JSON.parse(source('i18n/en.json'));
const zh = JSON.parse(source('i18n/zh-CN.json'));
const js = (name) => new URL('js/' + name, ui).href;

globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: true });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setTimeout = () => 1;
globalThis.clearTimeout = () => {};
globalThis.setInterval = () => 1;
globalThis.clearInterval = () => {};
globalThis.MutationObserver = class { observe() {} disconnect() {} };
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.HTMLDialogElement = class {};
globalThis.CSS = { escape: (s) => String(s) };
globalThis.location = { hash: '#/settings' };

function fakeEl(extra = {}) {
  const node = {
    classList: { add() {}, remove() {}, contains: () => false, toggle() {} },
    style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0, open: false, hidden: false,
    append(child) { node.children.push(child); }, remove() {},
    animate: () => ({ finished: Promise.resolve(), cancel() {} }),
    addEventListener() {}, setAttribute() {}, getAttribute: () => null, removeAttribute() {},
    querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
    focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {},
    replaceChildren() {}, replaceWith() {}, textContent: '', innerHTML: '',
    ...extra,
  };
  return node;
}

function control(tag) {
  const listeners = new Map();
  const el = fakeEl({
    tagName: tag.toUpperCase(), value: '', id: tag === 'text' ? 'byok-text' : 'byok-review',
    addEventListener(type, fn) { listeners.set(type, [...(listeners.get(type) || []), fn]); },
    dispatchEvent(event) { for (const fn of listeners.get(event.type) || []) fn(event); return true; },
    focus() {}, offsetParent: null,
  });
  return el;
}

const toasts = [];
const toastHost = fakeEl({ id: 'toasts', append: (el) => { toasts.push(el); } });
const chatView = fakeEl({ id: 'chat-view' });
let previewBox = null;
let previewButton = null;
let localInput = null;
Object.defineProperty(chatView, 'innerHTML', {
  get() { return this._html || ''; },
  set(value) {
    this._html = value;
    if (value.includes('id="byok-text"')) {
      previewBox = control('text');
      previewButton = control('button');
      previewButton.click = () => previewButton.dispatchEvent(new Event('click'));
    } else {
      previewBox = null;
      previewButton = null;
    }
    if (value.includes('id="chat-in"')) localInput = fakeEl({ id: 'chat-in', value: '' });
  },
  _html: '',
});
chatView.replaceChildren = () => { chatView._html = ''; previewBox = null; previewButton = null; };
chatView.contains = (node) => node === previewBox || node === previewButton || node === chatView;

const dlg = {
  open: false, dataset: {}, textContent: '',
  querySelectorAll(sel) {
    const all = [byokNodes['#byok-base'], byokNodes['#byok-model'], byokNodes['#byok-key'], byokNodes['#byok-remove'], byokNodes['#byok-save']];
    if (sel === 'input') return [byokNodes['#byok-base'], byokNodes['#byok-model'], byokNodes['#byok-key']];
    return all;
  },
};
const byokNodes = Object.fromEntries(['base', 'model', 'key', 'remove', 'save', 'status'].map((id) =>
  ['#byok-' + id, fakeEl({
    id: 'byok-' + id, disabled: false, hidden: false,
    focus() { byokNodes.focused = id; },
  })]));
for (const node of Object.values(byokNodes)) node.value = '';
byokNodes['#byok-remove'].hidden = true;

globalThis.document = {
  documentElement: { lang: 'en', dataset: {}, style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (sel) => {
    if (sel === '[data-view=chat]') return chatView;
    if (sel === '#toasts') return toastHost;
    if (sel === '#byok-text') return previewBox;
    if (sel === '#byok-review') return previewButton;
    if (sel === '#dlg-byok') return dlg;
    if (sel === '#chat-space') return null;
    if (sel === '#chat-list') return null;
    if (sel === '#chat-settings') return null;
    if (sel === '#chat-in') return localInput;
    if (sel === '[data-view=settings]') return null;
    if (sel === '#main') return { scrollTop: 0 };
    return byokNodes[sel] || null;
  },
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
  getElementById: (id) => id === 'byok-text' ? previewBox : id === 'byok-review' ? previewButton : null,
};

let binding = null; // synthetic credential store: { profile, key }
let keySeq = 0;
let checkGate = null;
const calls = [];
const sanitized = (req) => {
  if (!req || typeof req !== 'object') return req;
  const copy = structuredClone(req);
  if ('apiKey' in copy) copy.apiKey = '<redacted>';
  return copy;
};
let reviewMode = 'cancel';
let turnVersionSeq = 0;
let lastTurnVersion = null;
const usedTurnVersions = new Set();
const turnVersions = [];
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
        if (checkGate) return await checkGate(req.keyRef, binding.profile);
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
        return 'ticket-synthetic-1';
      }
      if (cmd === 'byok_review_turn') {
        if (reviewMode === 'cancel') throw 'byok_cancelled';
        return 'pong from synthetic reply';
      }
      if (cmd === 'byok_cancel_turn') return false;
      if (cmd === 'chat_send') throw new Error('a local or confirmed-send command must not run in this preview test');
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

function resetBridge() {
  binding = null;
  checkGate = null;
  reviewMode = 'cancel';
  turnVersionSeq = 0;
  lastTurnVersion = null;
  turnVersions.length = 0;
  usedTurnVersions.clear();
  calls.length = 0;
  notices.length = 0;
  toasts.length = 0;
  byokChanges.dispatchEvent(new Event('change'));
  chat.actions['chat-local']();
  chat.onInput({ target: { id: 'chat-in', value: '' } });
  location.hash = '#/settings';
}

async function saveProfile({ baseUrl, model, key }) {
  await byok['byok-open']();
  byokNodes['#byok-base'].value = baseUrl;
  byokNodes['#byok-model'].value = model;
  byokNodes['#byok-key'].value = key;
  await byok['byok-save']();
  assert.equal(dlg.open, false);
  assert.equal(binding?.profile.baseUrl, baseUrl);
  assert.equal(binding?.profile.model, model.trim());
}

test('save -> open Chat -> select the saved target -> offline preview keeps drafts and sends nothing before confirmation', async () => {
  resetBridge();
  const key = 'synthetic-byok-flow-secret-only';
  const baseUrl = 'https://service.invalid/team/v1';
  const model = 'vendor/test-model';
  await saveProfile({ baseUrl, model, key });
  assert.deepEqual(commandNames(), ['byok_get', 'byok_save']);
  const stored = await api.byok();
  assert.deepEqual(stored, { baseUrl, model, keyRef: 'ref-1' });
  assert.equal(JSON.stringify([stored, notices, byokNodes, dlg.dataset, calls]).includes(key), false, 'the saved key never reaches UI state or stored calls');
  assert.equal(JSON.stringify([notices, byokNodes, dlg.dataset]).includes('ref-1'), false, 'the key reference is not shown as a connection result');

  // The Open Chat entry in Settings uses the existing goto action; it only changes the route.
  assert.match(source('js/screens/settings.js'), /data-action="goto" data-to="chat"/);
  util.go('chat');
  assert.equal(location.hash, '#/chat');
  assert.equal(routes.parse(location.hash).view, 'chat');

  // A local draft survives entering and leaving the offline BYOK preview.
  chat.onInput({ target: { id: 'chat-in', value: 'local draft stays local' } });
  assert.equal(chat.draftText(), 'local draft stays local');
  chat.render();
  assert.ok(chatView.innerHTML.includes('local draft stays local'));

  calls.length = 0;
  await chat.actions['chat-byok']();
  assert.deepEqual(commandNames(), ['byok_get', 'byok_check_target'], 'selecting the saved target is only an offline profile check');
  assert.ok(chatView.innerHTML.includes(model));
  assert.ok(chatView.innerHTML.includes(`${baseUrl}/chat/completions`));
  assert.ok(chatView.innerHTML.includes(I.t('chat.target_verified')));
  assert.equal(chatView.innerHTML.includes(key), false);
  assert.equal(chatView.innerHTML.includes('ref-1'), false);
  assert.equal(chatView.innerHTML.includes('local draft stays local'), false);
  assert.ok(previewBox && previewButton, 'the verified preview exposes the single forced-text review button');
  assert.deepEqual(sendCommands(), [], 'no prepare, review, cancel or send before confirmation');

  // Typing the minimal test text stays local and still sends nothing.
  previewBox.value = 'ping';
  previewBox.dispatchEvent(new Event('input'));
  assert.equal(previewBox.value, 'ping');
  assert.deepEqual(sendCommands(), []);

  // Leaving Chat and returning for the same saved target keeps the unsent preview draft.
  chat.destroy();
  assert.equal(chat.draftText(), 'local draft stays local');
  const beforeReturn = calls.length;
  await chat.actions['chat-byok']();
  assert.deepEqual(commandNames().slice(beforeReturn), ['byok_get', 'byok_check_target']);
  assert.equal(previewBox.value, 'ping', 'same-target navigation restores the unsent preview draft');
  assert.deepEqual(sendCommands(), []);

  // Returning to local chat keeps the local draft; the preview draft is not sent anywhere.
  chat.actions['chat-local']();
  assert.equal(chat.draftText(), 'local draft stays local');
  assert.ok(chatView.innerHTML.includes('local draft stays local'));
  assert.equal(chatView.innerHTML.includes('ping'), false);
  assert.deepEqual(sendCommands(), []);

  // Even clicking Review reaches only prepare/review; cancelling the native confirmation sends nothing and keeps text.
  await chat.actions['chat-byok']();
  previewBox.value = 'ping';
  previewBox.dispatchEvent(new Event('input'));
  previewButton.click();
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(commandNames().filter((c) => ['byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn', 'chat_send'].includes(c)),
    ['byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn']);
  assert.deepEqual(turnVersions, ['opaque-version-1'], 'first explicit review reads one opaque version');
  assert.ok(chatView.innerHTML.includes(I.t('chat.turn_cancelled')));
  assert.equal(previewBox.value, 'ping');
  assert.equal(commandNames().includes('chat_send'), false);

  // A synthetic confirmed reply only appears after that explicit click; the chain is still one prepared/reviewed turn.
  reviewMode = 'answer';
  previewButton.click();
  await new Promise((resolve) => setImmediate(resolve));
  assert.ok(chatView.innerHTML.includes('pong from synthetic reply'));
  assert.deepEqual(commandNames().filter((c) => ['byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn'].includes(c)),
    ['byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn',
      'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn']);
  assert.deepEqual(turnVersions, ['opaque-version-1', 'opaque-version-2'], 'second explicit review reads a fresh independent opaque version');
  assert.equal(commandNames().includes('chat_send'), false);
});

test('no saved target, a replaced target and a late old check never point the preview at the wrong target', async () => {
  resetBridge();
  chat.onInput({ target: { id: 'chat-in', value: 'keep this local draft' } });

  // No target: preview says missing, exposes no send control and keeps the local draft.
  await chat.actions['chat-byok']();
  assert.deepEqual(commandNames(), ['byok_get']);
  assert.ok(chatView.innerHTML.includes(I.t('chat.target_missing')));
  assert.equal(previewBox, null);
  assert.equal(previewButton, null);
  assert.deepEqual(sendCommands(), []);
  chat.actions['chat-local']();
  assert.equal(chat.draftText(), 'keep this local draft');
  assert.ok(chatView.innerHTML.includes('keep this local draft'));

  // Save profile A and prepare an intentionally delayed offline check for it.
  await saveProfile({ baseUrl: 'https://a.invalid/v1', model: 'model/A', key: 'synthetic-A-key' });
  const a = structuredClone(binding.profile);
  let releaseA;
  checkGate = (ref, profile) => {
    if (ref === a.keyRef) return new Promise((resolve) => { releaseA = () => resolve(profile); });
    return Promise.resolve(profile);
  };
  calls.length = 0;
  const oldPreview = chat.actions['chat-byok']();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(typeof releaseA, 'function');
  assert.ok(chatView.innerHTML.includes(I.t('chat.target_checking')));

  // Save replacement profile B while A's check is still in flight; byokChanges retires the old preview.
  await saveProfile({ baseUrl: 'https://b.invalid/v1', model: 'model/B', key: 'synthetic-B-key' });
  const b = structuredClone(binding.profile);
  assert.notEqual(b.keyRef, a.keyRef);
  await chat.actions['chat-byok']();
  assert.ok(chatView.innerHTML.includes('model/B'));
  assert.ok(chatView.innerHTML.includes('https://b.invalid/v1/chat/completions'));
  assert.equal(chatView.innerHTML.includes('model/A'), false);
  assert.equal(chatView.innerHTML.includes('https://a.invalid/v1'), false);

  // The late result for A must not replace B's verified preview.
  releaseA();
  await oldPreview;
  assert.ok(chatView.innerHTML.includes('model/B'));
  assert.equal(chatView.innerHTML.includes('model/A'), false);
  assert.ok(previewBox && previewBox.value === '', 'a different target never receives the old preview text');
  assert.deepEqual(sendCommands(), []);

  // B's own unsent draft is retained across navigation, then a delete makes the target missing and drops that draft.
  previewBox.value = 'draft for B';
  previewBox.dispatchEvent(new Event('input'));
  chat.destroy();
  await chat.actions['chat-byok']();
  assert.ok(chatView.innerHTML.includes('model/B'));
  assert.equal(previewBox.value, 'draft for B');
  assert.deepEqual(sendCommands(), []);
  checkGate = null;
  await api.deleteByok(b.keyRef);
  assert.equal(binding, null);
  await chat.actions['chat-byok']();
  assert.ok(chatView.innerHTML.includes(I.t('chat.target_missing')));
  assert.equal(previewBox, null);
  assert.equal(chat.draftText(), 'keep this local draft');
  assert.deepEqual(sendCommands(), []);

  // Nothing in the source changed the host permission/send wiring; this test only exercised existing commands.
  assert.match(source('js/screens/chat-target.mjs'), /checkByokTarget/);
  assert.doesNotMatch(source('js/screens/byok.js'), /prepareTurn|reviewTurn|chat_send|fetch\(/);
});

test('reconfigured external target invalidates old preview, covers stale check and stale save, keeps local and same-target drafts, and requires explicit Review to new target', async () => {
  binding = null;
  keySeq = 0;
  checkGate = null;
  reviewMode = 'answer';
  turnVersionSeq = 0;
  lastTurnVersion = null;
  turnVersions.length = 0;
  usedTurnVersions.clear();
  calls.length = 0;
  notices.length = 0;
  toasts.length = 0;
  for (const node of [byokNodes['#byok-base'], byokNodes['#byok-model'], byokNodes['#byok-key']]) node.value = '';
  byokNodes['#byok-status'].textContent = '';
  byokNodes['#byok-remove'].hidden = true;
  byokNodes['#byok-save'].disabled = false;
  dlg.open = false;
  dlg.onclose = null;
  chat.clearChat();
  S.instance = { state: 'stopped' };
  S.settings = { chat: {} };
  S.chat = {
    messages: [
      { role: 'user', content: 'LOCAL-HISTORY-MARK', done: true },
      { role: 'assistant', content: 'LOCAL-ANSWER-MARK', done: true },
    ],
    busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null,
  };
  chat.onInput({ target: { id: 'chat-in', value: 'LOCAL-DRAFT-MARK' } });

  const restoreQuery = document.querySelector;
  const makeControl = (id, tagName) => {
    const listeners = new Map();
    return fakeEl({
      id, tagName: tagName.toUpperCase(), value: '', disabled: false,
      addEventListener(type, fn) { listeners.set(type, [...(listeners.get(type) || []), fn]); },
      dispatchEvent(event) { for (const fn of listeners.get(event.type) || []) fn(event); return true; },
      click() { if (this.disabled) return false; return this.dispatchEvent(new Event('click')); },
      focus() {},
    });
  };
  let html = '';
  let box = null;
  let reviewButton = null;
  let roundPreviewButton = null;
  let roundPreviewNode = null;
  const view = fakeEl({ id: 'reconfig-chat-view' });
  Object.defineProperty(view, 'innerHTML', {
    get() { return html; },
    set(value) {
      html = String(value);
      box = html.includes('id="byok-text"') ? makeControl('byok-text', 'textarea') : null;
      reviewButton = html.includes('id="byok-review"') ? makeControl('byok-review', 'button') : null;
      roundPreviewButton = html.includes('id="byok-round-preview"') ? makeControl('byok-round-preview', 'button') : null;
      roundPreviewNode = html.includes('id="byok-round-preview-text"')
        ? { remove() { html = html.replace(/<pre[^>]*id="byok-round-preview-text"[\s\S]*?<\/pre>/, ''); roundPreviewNode = null; } }
        : null;
    },
  });
  view.replaceChildren = () => { html = ''; box = null; reviewButton = null; roundPreviewButton = null; roundPreviewNode = null; };
  view.contains = (node) => node === box || node === reviewButton || node === roundPreviewButton || node === view;
  document.querySelector = (sel) => {
    if (sel === '[data-view=chat]') return view;
    if (sel === '#byok-text') return box;
    if (sel === '#byok-review') return reviewButton;
    if (sel === '#byok-round-preview') return roundPreviewButton;
    if (sel === '#byok-round-preview-text') return roundPreviewNode;
    if (sel === '#byok-round-guidance' || sel === '#byok-use-previous') return null;
    return restoreQuery(sel);
  };
  const typeBox = (value) => {
    assert.ok(box, 'BYOK textarea should be rendered');
    box.value = value;
    box.dispatchEvent(new Event('input'));
  };
  const previewText = () => {
    const m = html.match(/<pre[^>]*id="byok-round-preview-text"[^>]*>([\s\S]*?)<\/pre>/);
    return m ? m[1] : null;
  };
  const flush = async (n = 6) => { for (let i = 0; i < n; i++) await new Promise((resolve) => setImmediate(resolve)); };
  const callNames = () => calls.map(([cmd]) => cmd);
  const sends = () => callNames().filter((cmd) => ['byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn', 'byok_cancel_turn', 'chat_send'].includes(cmd));
  const assertNoAutoSend = (label) => {
    assert.deepEqual(sends(), [], `${label}: no version/prepare/review/cancel/chat_send before explicit Review`);
    assert.equal(chat.draftText(), 'LOCAL-DRAFT-MARK', `${label}: local Chat draft preserved`);
    assert.deepEqual(S.chat.messages.map((m) => m.content), ['LOCAL-HISTORY-MARK', 'LOCAL-ANSWER-MARK'], `${label}: local history untouched`);
  };
  try {
    const savedToastCount = () => notices.filter((message) => message === I.t('common.saved')).length;
    // Offline save of profile A through the real setup dialog: no prepare/review/send.
    const savedToastsBeforeA = savedToastCount();
    await saveProfile({ baseUrl: 'https://old.invalid/v1', model: 'Old-Model', key: 'synthetic-reconfig-key-old' });
    assert.equal(savedToastCount(), savedToastsBeforeA + 1, 'save A adds exactly one success toast');
    assert.deepEqual(callNames(), ['byok_get', 'byok_save']);
    assert.equal(calls.some(([cmd]) => cmd.startsWith('chat_')), false);
    assert.deepEqual(sends(), []);
    const oldProfile = structuredClone(binding.profile);
    assert.deepEqual(oldProfile, { baseUrl: 'https://old.invalid/v1', model: 'Old-Model', keyRef: 'ref-1' });
    assert.equal(JSON.stringify([notices, byokNodes, dlg.dataset, calls]).includes('synthetic-reconfig-key-old'), false);

    // Select profile A in Chat: offline check only, verified preview and explicit old round preview.
    calls.length = 0;
    await chat.actions['chat-byok']();
    await flush();
    assert.deepEqual(callNames(), ['byok_get', 'byok_check_target']);
    assert.ok(html.includes('Old-Model') && html.includes('https://old.invalid/v1/chat/completions'));
    assert.ok(html.includes(I.t('chat.target_verified')));
    assert.ok(box && reviewButton && roundPreviewButton);
    assert.equal(box.value, '');
    assertNoAutoSend('enter old target A');
    typeBox('OLD-A-EXTERNAL-DRAFT');
    roundPreviewButton.click();
    assert.ok(html.includes('id="byok-round-preview-text"'));
    assert.ok(previewText().includes('OLD-A-EXTERNAL-DRAFT'));
    assert.deepEqual(callNames(), ['byok_get', 'byok_check_target'], 'typing and round preview create no calls');
    assertNoAutoSend('old target A preview');

    // External store rotates A; manual Check again throws byok_stale for the old reference.
    binding.profile = { baseUrl: 'https://rotated.invalid/v1', model: 'Rotated-Model', keyRef: 'ref-rotated-before-open' };
    const beforeStaleCheck = calls.length;
    await chat.actions['chat-byok']();
    await flush();
    assert.deepEqual(calls.slice(beforeStaleCheck).map(([cmd]) => cmd), ['byok_check_target']);
    assert.deepEqual(calls[beforeStaleCheck][1], { keyRef: oldProfile.keyRef });
    assert.ok(html.includes(I.t('chat.target_failed')));
    assert.equal(html.includes('Old-Model') || html.includes('https://old.invalid/v1') || html.includes('OLD-A-EXTERNAL-DRAFT'), false);
    assert.equal(html.includes('id="byok-round-preview-text"'), false, 'old round preview invalidated');
    assert.equal(html.includes('id="byok-text"'), false);
    assert.equal(box, null);
    assert.equal(roundPreviewButton, null);
    assert.equal(roundPreviewNode, null);
    assertNoAutoSend('stale old-target check');

    // Leave Chat for configuration: old external draft must not survive; local draft stays.
    chat.destroy();
    assert.equal(chat.draftText(), 'LOCAL-DRAFT-MARK');
    assert.equal(html.includes('OLD-A-EXTERNAL-DRAFT'), false);

    // Reopen setup: fresh read shows rotated profile; concurrent change makes save fail byok_stale.
    const beforeOpen = calls.length;
    await byok['byok-open']();
    await flush();
    assert.equal(dlg.open, true);
    assert.deepEqual(calls.slice(beforeOpen).map(([cmd]) => cmd), ['byok_get']);
    assert.equal(byokNodes['#byok-base'].value, 'https://rotated.invalid/v1');
    assert.equal(byokNodes['#byok-model'].value, 'Rotated-Model');
    assert.equal(byokNodes['#byok-key'].value, '');
    byokNodes['#byok-base'].value = 'https://new.invalid/v1';
    byokNodes['#byok-model'].value = 'New-Model';
    byokNodes['#byok-key'].value = 'synthetic-reconfig-key-new';
    binding.profile = { baseUrl: 'https://concurrent.invalid/v1', model: 'Concurrent-Model', keyRef: 'ref-concurrent-before-save' };
    const beforeStaleSave = calls.length;
    const savedToastsBeforeStaleSave = savedToastCount();
    await byok['byok-save']();
    assert.deepEqual(calls.slice(beforeStaleSave).map(([cmd]) => cmd), ['byok_save']);
    assert.equal(dlg.open, true, 'stale save keeps dialog open for explicit close/reopen recovery');
    assert.equal(byokNodes['#byok-status'].textContent, I.t('byok.stale'));
    assert.equal(byokNodes['#byok-save'].disabled, true);
    assert.equal(byokNodes['#byok-key'].value, '');
    assert.equal(byokNodes['#byok-base'].value, '');
    assert.equal(byokNodes['#byok-model'].value, '');
    assert.equal(binding.profile.keyRef, 'ref-concurrent-before-save', 'stale save did not change stored profile');
    assert.equal(savedToastCount(), savedToastsBeforeStaleSave, 'stale save adds no success toast');
    assert.equal(JSON.stringify([notices, byokNodes, dlg.dataset, calls]).includes('synthetic-reconfig-key-new'), false);
    assertNoAutoSend('stale save');

    // Close/reopen reads latest profile, then updated profile B saves offline with no send.
    dlg.open = false;
    dlg.onclose?.();
    const beforeFinalOpen = calls.length;
    await byok['byok-open']();
    await flush();
    assert.deepEqual(calls.slice(beforeFinalOpen).map(([cmd]) => cmd), ['byok_get']);
    assert.equal(byokNodes['#byok-base'].value, 'https://concurrent.invalid/v1');
    assert.equal(byokNodes['#byok-model'].value, 'Concurrent-Model');
    byokNodes['#byok-base'].value = 'https://new.invalid/v1';
    byokNodes['#byok-model'].value = 'New-Model';
    byokNodes['#byok-key'].value = 'synthetic-reconfig-key-new';
    const beforeFinalSave = calls.length;
    const savedToastsBeforeFinalSave = savedToastCount();
    await byok['byok-save']();
    assert.deepEqual(calls.slice(beforeFinalSave).map(([cmd]) => cmd), ['byok_save']);
    assert.equal(dlg.open, false);
    assert.deepEqual(binding.profile, { baseUrl: 'https://new.invalid/v1', model: 'New-Model', keyRef: 'ref-2' });
    assert.equal(savedToastCount(), savedToastsBeforeFinalSave + 1, 'save B adds exactly one success toast');
    assert.equal(JSON.stringify([notices, byokNodes, dlg.dataset, calls]).includes('synthetic-reconfig-key-new'), false);
    assertNoAutoSend('offline save updated profile B');

    // Manual Check again selects B only; old A/rotated/concurrent preview and old draft do not leak.
    const beforeB = calls.length;
    await chat.actions['chat-byok']();
    await flush();
    assert.deepEqual(calls.slice(beforeB).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
    assert.ok(html.includes('New-Model') && html.includes('https://new.invalid/v1/chat/completions'));
    assert.ok(html.includes(I.t('chat.target_verified')));
    assert.equal(html.includes('Old-Model') || html.includes('Rotated-Model') || html.includes('Concurrent-Model'), false);
    assert.equal(html.includes('https://old.invalid') || html.includes('https://rotated.invalid') || html.includes('https://concurrent.invalid'), false);
    assert.equal(html.includes('OLD-A-EXTERNAL-DRAFT'), false);
    assert.equal(html.includes('id="byok-round-preview-text"'), false);
    assert.ok(box && reviewButton && roundPreviewButton);
    assert.equal(box.value, '', 'new target B starts with empty external draft');
    assertNoAutoSend('manual recheck on new target B');

    // B's own unsent draft survives same-target navigation; old preview is not auto-restored.
    typeBox('B-UNSENT-DRAFT');
    roundPreviewButton.click();
    assert.ok(previewText().includes('B-UNSENT-DRAFT'));
    assert.deepEqual(callNames().slice(beforeB), ['byok_get', 'byok_check_target'], 'typing and explicit preview on B make no send calls');
    chat.destroy();
    const beforeBReturn = calls.length;
    await chat.actions['chat-byok']();
    await flush();
    assert.deepEqual(calls.slice(beforeBReturn).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
    assert.ok(html.includes('New-Model'));
    assert.ok(box && box.value === 'B-UNSENT-DRAFT', 'same verified target B restores its own unsent draft only');
    assert.equal(html.includes('id="byok-round-preview-text"'), false, 'return retires old preview; fresh explicit preview needed');
    assert.equal(html.includes('OLD-A-EXTERNAL-DRAFT'), false);
    assertNoAutoSend('same-target B return');

    // Fresh explicit preview and one explicit Review to B: single version/prepare/review, no local send or history leak.
    roundPreviewButton.click();
    assert.ok(previewText().includes('B-UNSENT-DRAFT'));
    const beforeReview = calls.length;
    reviewButton.click();
    await flush();
    assert.deepEqual(calls.slice(beforeReview).map(([cmd]) => cmd), [
      'byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn',
    ]);
    assert.deepEqual(calls[beforeReview + 1][1], {
      keyRef: 'ref-2', text: 'B-UNSENT-DRAFT', expectedVersion: 'opaque-version-1',
    });
    assert.equal(calls.slice(beforeReview).filter(([cmd]) => cmd === 'byok_get_turn_version').length, 1);
    assert.equal(calls.slice(beforeReview).filter(([cmd]) => cmd === 'byok_prepare_turn').length, 1);
    assert.equal(calls.slice(beforeReview).filter(([cmd]) => cmd === 'byok_review_turn').length, 1);
    assert.equal(callNames().includes('chat_send'), false);
    assert.ok(html.includes('pong from synthetic reply'));
    assert.equal(html.includes('OLD-A-EXTERNAL-DRAFT'), false);
    assert.equal(html.includes('LOCAL-HISTORY-MARK'), false);
    assert.equal(JSON.stringify(calls).includes('LOCAL-HISTORY-MARK'), false);
    assert.equal(JSON.stringify(calls).includes('LOCAL-DRAFT-MARK'), false);
    assert.equal(JSON.stringify(calls).includes('OLD-A-EXTERNAL-DRAFT'), false);
    assert.equal(chat.draftText(), 'LOCAL-DRAFT-MARK');
    assert.deepEqual(S.chat.messages.map((m) => m.content), ['LOCAL-HISTORY-MARK', 'LOCAL-ANSWER-MARK']);
  } finally {
    chat.destroy();
    chat.actions['chat-local']();
    document.querySelector = restoreQuery;
    chat.onInput({ target: { id: 'chat-in', value: '' } });
  }
});

// SYNTHETIC frontend-only extension: pending old cancel, real Chat destroy, same-URL/same-model
// Settings resave with fresh keyRef, re-entry new draft and independent uncertain warning, then
// late old cancel false receipt. Fake DOM/bridge only; no real IPC/native/network/credential claim.
test('pending old cancel false late after same-URL model resave keeps new draft and independent warning isolated', async () => {
  resetBridge();
  chat.clearChat();
  keySeq = 0;
  checkGate = null;
  reviewMode = 'cancel';
  turnVersionSeq = 0;
  lastTurnVersion = null;
  turnVersions.length = 0;
  usedTurnVersions.clear();
  S.instance = { state: 'stopped' };
  S.settings = { chat: {} };
  S.chat = {
    messages: [
      { role: 'user', content: 'LOCAL-HISTORY-MARK', done: true },
      { role: 'assistant', content: 'LOCAL-ANSWER-MARK', done: true },
    ],
    busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null,
  };
  chat.onInput({ target: { id: 'chat-in', value: 'LOCAL-DRAFT-MARK' } });
  location.hash = '#/settings';

  const baseUrl = 'https://same-target.invalid/team/v1';
  const model = 'same-model';
  const oldDraft = 'OLD-PENDING-DRAFT';
  const newDraft = 'NEW-SAME-TARGET-DRAFT';
  const finalDraft = 'NEW-SAME-TARGET-FINAL-DRAFT';
  const oldAnswer = 'OLD-A-ANSWER-MUST-NOT-SURFACE';
  const waitFor = async (predicate, label) => {
    for (let i = 0; i < 2048; i += 1) {
      if (predicate()) return;
      await Promise.resolve();
    }
    throw new Error('synthetic async condition not reached: ' + label);
  };
  const flush = async (n = 64) => { for (let i = 0; i < n; i += 1) await Promise.resolve(); };
  const deferred2 = () => {
    let resolve;
    let reject;
    const promise = new Promise((res, rej) => { resolve = res; reject = rej; });
    return { promise, resolve, reject };
  };
  const bridge = window.__TAURI__.core;
  const originalInvoke = bridge.invoke;
  const oldReview = deferred2();
  const oldCancel = deferred2();
  const cancelReached = deferred2();
  let oldProfile = null;
  let newProfile = null;
  let ticketSeq2 = 0;

  bridge.invoke = async (cmd, args) => {
    const req = args?.req;
    if (cmd === 'byok_prepare_turn') {
      calls.push([cmd, sanitized(req)]);
      assert.deepEqual(Object.keys(req || {}).sort(), ['expectedVersion', 'keyRef', 'text']);
      assert.equal(typeof req.expectedVersion, 'string');
      assert.equal(req.expectedVersion, lastTurnVersion);
      assert.equal(usedTurnVersions.has(req.expectedVersion), false);
      usedTurnVersions.add(req.expectedVersion);
      ticketSeq2 += 1;
      if (ticketSeq2 === 1) {
        assert.equal(req.keyRef, oldProfile.keyRef);
        assert.equal(req.text, oldDraft);
        return 'ticket-A';
      }
      if (ticketSeq2 === 2) {
        assert.equal(req.keyRef, newProfile.keyRef);
        assert.notEqual(newProfile.keyRef, oldProfile.keyRef);
        assert.equal(req.text, newDraft);
        return 'ticket-B';
      }
      throw new Error('unexpected extra prepare ' + ticketSeq2);
    }
    if (cmd === 'byok_review_turn') {
      calls.push([cmd, sanitized(req)]);
      assert.deepEqual(Object.keys(req || {}), ['id']);
      if (req.id === 'ticket-A') return oldReview.promise;
      if (req.id === 'ticket-B') throw 'byok_after_handoff';
      throw new Error('unexpected review ticket ' + req.id);
    }
    if (cmd === 'byok_cancel_turn') {
      calls.push([cmd, sanitized(req)]);
      assert.deepEqual(req, { id: 'ticket-A' });
      cancelReached.resolve();
      return oldCancel.promise;
    }
    return originalInvoke(cmd, args);
  };

  let observedOldCancel = null;
  let oldCancelResolved = false;
  try {
    await saveProfile({ baseUrl, model, key: 'synthetic-same-target-old' });
    oldProfile = structuredClone(binding.profile);
    assert.equal(oldProfile.baseUrl, baseUrl);
    assert.equal(oldProfile.model, model);
    assert.equal(oldProfile.keyRef, 'ref-1');

    // Real Chat entry, explicit new review, then real page destroy while cancel A is pending.
    await chat.actions['chat-byok']();
    assert.ok(previewBox && previewButton);
    assert.equal(previewBox.value, '');
    previewBox.value = oldDraft;
    previewBox.dispatchEvent(new Event('input'));
    previewButton.click();
    await waitFor(() => chatView.innerHTML.includes(I.t('chat.turn_wait')) &&
      calls.some(([cmd, req]) => cmd === 'byok_review_turn' && req?.id === 'ticket-A'), 'old A review pending');
    assert.equal(previewBox.value, oldDraft);
    chat.destroy();
    await cancelReached.promise;
    assert.equal(calls.at(-1)[0], 'byok_cancel_turn');
    assert.deepEqual(calls.at(-1)[1], { id: 'ticket-A' });
    assert.equal(previewBox, null);
    assert.equal(oldCancelResolved, false);

    // Settings resave of the exact same URL/model while Chat is destroyed creates a fresh keyRef.
    await saveProfile({ baseUrl, model, key: 'synthetic-same-target-new' });
    newProfile = structuredClone(binding.profile);
    assert.equal(newProfile.baseUrl, oldProfile.baseUrl);
    assert.equal(newProfile.model, oldProfile.model);
    assert.equal(newProfile.keyRef, 'ref-2');
    assert.notEqual(newProfile.keyRef, oldProfile.keyRef);
    assert.equal(oldCancelResolved, false);

    // Re-enter Chat on new keyRef: no old draft or old warning may return.
    const beforeReturn = calls.length;
    await chat.actions['chat-byok']();
    assert.deepEqual(calls.slice(beforeReturn).map(([cmd]) => cmd), ['byok_get', 'byok_check_target']);
    assert.ok(previewBox && previewButton);
    assert.equal(previewBox.value, '');
    assert.equal(chatView.innerHTML.includes(oldDraft), false);
    for (const key of ['chat.turn_stopped', 'chat.turn_discarded', 'chat.byok_prior_uncertain', 'chat.byok_cancelled_after_uncertain']) {
      assert.equal(chatView.innerHTML.includes(I.t(key)), false, 'old warning absent before new action: ' + key);
    }

    // Explicit operation establishes new draft and an independent uncertain warning.
    previewBox.value = newDraft;
    previewBox.dispatchEvent(new Event('input'));
    const beforeNewReview = calls.length;
    previewButton.click();
    await waitFor(() => chatView.innerHTML.includes(I.t('chat.turn_discarded')), 'new independent warning');
    assert.deepEqual(calls.slice(beforeNewReview).map(([cmd]) => cmd), ['byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn']);
    assert.deepEqual(turnVersions, ['opaque-version-1', 'opaque-version-2']);
    assert.deepEqual(calls.slice(beforeNewReview)[1][1], {
      keyRef: newProfile.keyRef, text: newDraft, expectedVersion: 'opaque-version-2',
    });
    assert.deepEqual(calls.slice(beforeNewReview)[2][1], { id: 'ticket-B' });
    assert.equal(previewBox.value, newDraft);
    assert.equal(chatView.innerHTML.includes(I.t('chat.turn_discarded')), true);
    assert.equal(chatView.innerHTML.includes(I.t('chat.turn_stopped')), false);
    assert.equal(chatView.innerHTML.includes(I.t('chat.byok_prior_uncertain')), false);

    // New draft edit survives; late old A cancel false cannot overwrite draft, clear new warning or add calls.
    previewBox.value = finalDraft;
    previewBox.dispatchEvent(new Event('input'));
    const currentBox = document.querySelector('#byok-text');
    assert.ok(currentBox);
    assert.equal(currentBox.value, finalDraft);
    const htmlBeforeOldFalse = chatView.innerHTML;
    const callsBeforeOldFalse = calls.length;
    observedOldCancel = oldCancel.promise.then(() => 'resolve', () => 'reject');
    oldCancelResolved = true;
    oldCancel.resolve(false);
    assert.equal(await observedOldCancel, 'resolve');
    await flush(64);
    assert.equal(calls.length, callsBeforeOldFalse, 'old false receipt triggers no extra calls');
    assert.equal(document.querySelector('#byok-text'), currentBox, 'old false receipt does not replace draft box');
    assert.equal(currentBox.value, finalDraft, 'old false receipt cannot overwrite new draft');
    assert.equal(chatView.innerHTML, htmlBeforeOldFalse, 'old false receipt leaves new warning DOM unchanged');
    assert.equal(chatView.innerHTML.includes(I.t('chat.turn_discarded')), true, 'independent new warning remains');
    for (const key of ['chat.turn_stopped', 'chat.byok_prior_uncertain', 'chat.byok_cancelled_after_uncertain', 'chat.turn_cancelled']) {
      assert.equal(chatView.innerHTML.includes(I.t(key)), false, 'old false receipt adds no old state: ' + key);
    }
    assert.equal(chatView.innerHTML.includes(oldDraft), false);

    // Late old review answer also cannot surface or alter the new state.
    oldReview.resolve(oldAnswer);
    await oldReview.promise;
    await flush(64);
    assert.equal(calls.length, callsBeforeOldFalse, 'late old review triggers no extra calls');
    assert.equal(document.querySelector('#byok-text'), currentBox);
    assert.equal(currentBox.value, finalDraft);
    assert.equal(chatView.innerHTML, htmlBeforeOldFalse);
    assert.equal(chatView.innerHTML.includes(oldAnswer), false);
    assert.equal(chatView.innerHTML.includes(I.t('chat.turn_discarded')), true);
    assert.equal(chat.draftText(), 'LOCAL-DRAFT-MARK');
    assert.deepEqual(S.chat.messages.map((m) => m.content), ['LOCAL-HISTORY-MARK', 'LOCAL-ANSWER-MARK']);
    assert.equal(commandNames().includes('chat_send'), false);
    assert.equal(commandNames().includes('settings_set'), false);
    assert.equal(calls.filter(([cmd]) => cmd === 'byok_prepare_turn').length, 2);
    assert.equal(calls.filter(([cmd]) => cmd === 'byok_review_turn').length, 2);
    assert.equal(calls.filter(([cmd]) => cmd === 'byok_cancel_turn').length, 1);
  } finally {
    if (!oldCancelResolved) oldCancel.resolve(false);
    oldReview.resolve(oldAnswer);
    bridge.invoke = originalInvoke;
  }
});

// --- Single saved profile A to B reopen and verified target invalidation (pure synthetic) ---
test('saved profile A edited to B in either same-model-new-address or same-address-new-model reopens showing B and does not reuse A verified state', async () => {
  const cases = [
    { key: 'same-model-new-address', a: { baseUrl: 'https://a-address.invalid/v1', model: 'shared-model' }, b: { baseUrl: 'https://b-address.invalid/v1', model: 'shared-model' } },
    { key: 'same-address-new-model', a: { baseUrl: 'https://shared-address.invalid/v1', model: 'model-A' }, b: { baseUrl: 'https://shared-address.invalid/v1', model: 'model-B' } },
  ];
  for (const { key, a, b } of cases) {
    if (dlg.open) { dlg.open = false; dlg.onclose?.(); }
    resetBridge();
    keySeq = 0;
    await saveProfile({ baseUrl: a.baseUrl, model: a.model, key: `synthetic-${key}-a` });
    const profileA = structuredClone(binding.profile);
    assert.equal(profileA.keyRef, 'ref-1');
    assert.equal(calls.filter(([cmd]) => cmd === 'byok_check_target').length, 0, `${key}: saving A before initial preview adds no automatic check`);
    calls.length = 0;
    await chat.actions['chat-byok']();
    assert.deepEqual(commandNames(), ['byok_get', 'byok_check_target']);
    assert.ok(chatView.innerHTML.includes(I.t('chat.target_verified')));
    assert.ok(chatView.innerHTML.includes(a.model));
    assert.ok(chatView.innerHTML.includes(`${a.baseUrl}/chat/completions`));
    assert.ok(previewBox && previewButton);
    assert.deepEqual(sendCommands(), []);

    calls.length = 0;
    await byok['byok-open']();
    assert.equal(dlg.open, true);
    assert.equal(byokNodes['#byok-base'].value, a.baseUrl);
    assert.equal(byokNodes['#byok-model'].value, a.model);
    assert.equal(byokNodes['#byok-key'].value, '');
    assert.equal(byokNodes['#byok-status'].textContent, I.t('byok.configured'));
    assert.equal(byokNodes['#byok-remove'].hidden, false);
    assert.equal(byokNodes['#byok-save'].textContent, I.t('byok.replace'));
    byokNodes['#byok-base'].value = b.baseUrl;
    byokNodes['#byok-model'].value = b.model;
    byokNodes['#byok-key'].value = `synthetic-${key}-b`;
    await byok['byok-save']();
    const saveCall = calls.find(([cmd]) => cmd === 'byok_save');
    assert.ok(saveCall);
    assert.equal(saveCall[1].previousRef, profileA.keyRef);
    assert.equal(saveCall[1].baseUrl, b.baseUrl);
    assert.equal(saveCall[1].model, b.model);
    assert.equal(saveCall[1].apiKey, '<redacted>');
    assert.equal(dlg.open, false);
    assert.deepEqual(binding.profile, { baseUrl: b.baseUrl, model: b.model, keyRef: 'ref-2' });
    assert.notEqual(binding.profile.keyRef, profileA.keyRef);
    assert.equal(JSON.stringify([byokNodes, notices]).includes(`synthetic-${key}-b`), false);
    assert.ok(chatView.innerHTML.includes(I.t('chat.target_failed')));
    assert.equal(chatView.innerHTML.includes(I.t('chat.target_verified')), false);
    assert.equal(previewBox, null);
    assert.deepEqual(sendCommands(), []);
    assert.equal(calls.filter(([cmd]) => cmd === 'byok_check_target').length, 0, `${key}: saving changed address/model adds no automatic check before count reset`);

    calls.length = 0;
    await byok['byok-open']();
    assert.deepEqual(commandNames(), ['byok_get']);
    assert.equal(dlg.open, true);
    assert.equal(byokNodes['#byok-base'].value, b.baseUrl);
    assert.equal(byokNodes['#byok-model'].value, b.model);
    assert.equal(byokNodes['#byok-key'].value, '');
    assert.equal(byokNodes['#byok-status'].textContent, I.t('byok.configured'));
    assert.equal(byokNodes['#byok-remove'].hidden, false);
    assert.equal(byokNodes['#byok-save'].textContent, I.t('byok.replace'));
    assert.equal(calls.filter(([cmd]) => cmd === 'byok_check_target').length, 0, `${key}: reopening saved target adds no automatic check before count reset`);
    assert.deepEqual(sendCommands(), [], `${key}: reopening saved target sends no service request`);
    dlg.open = false;
    dlg.onclose?.();

    calls.length = 0;
    await chat.actions['chat-byok']();
    assert.deepEqual(commandNames(), ['byok_get', 'byok_check_target']);
    assert.ok(chatView.innerHTML.includes(I.t('chat.target_verified')));
    assert.ok(chatView.innerHTML.includes(b.model));
    assert.ok(chatView.innerHTML.includes(`${b.baseUrl}/chat/completions`));
    assert.ok(previewBox && previewButton);
    assert.deepEqual(sendCommands(), []);
    if (a.model === b.model) assert.equal(chatView.innerHTML.includes(a.baseUrl), false);
    if (a.baseUrl === b.baseUrl) assert.equal(chatView.innerHTML.includes(a.model), false);
    assert.deepEqual(calls.filter(([cmd]) => cmd === 'byok_check_target').map(([, req]) => req.keyRef), ['ref-2']);
  }
});

// --- Same-profile key-only replacement old-check invalidation matrix (pure synthetic) ---
function keyResaveTick() {
  return new Promise((resolve) => setImmediate(resolve));
}

async function keyBoundedWait(promise, label, limit = 64) {
  let state = 0;
  let value;
  promise.then((v) => { state = 1; value = v; }, (e) => { state = 2; value = e; });
  for (let n = 0; n < limit && state === 0; n += 1) await keyResaveTick();
  if (state === 0) throw new Error(`bounded wait failed: ${label}`);
  if (state === 2) throw value;
  return value;
}

test('saved profile same address and model with only a replaced placeholder key invalidates old verified or pending check before manual recheck across success and unconfirmed saves', async () => {
  const oldKeySentinel = 'SYNTHETIC-OLD-KEY-SENTINEL-NOT-OUTPUT';
  const newKeySentinel = 'SYNTHETIC-NEW-KEY-SENTINEL-NOT-OUTPUT';
  const visibleStateHasSentinel = (s) => JSON.stringify([byokNodes, notices, chatView.innerHTML, dlg.textContent]).includes(s);
  const cases = [
    ['verified', 'success'],
    ['verified', 'unconfirmed'],
    ['pending', 'success'],
    ['pending', 'unconfirmed'],
  ];
  for (const [oldCheck, saveOutcome] of cases) {
    if (dlg.open) { dlg.open = false; dlg.onclose?.(); }
    resetBridge();
    keySeq = 0;
    checkGate = null;
    await keyBoundedWait(saveProfile({ baseUrl: 'https://same-target.invalid/v1', model: 'same-model', key: oldKeySentinel }), 'setup-profile');
    calls.length = 0;
    notices.length = 0;

    let releaseOldCheck = null;
    let oldPreview = null;
    if (oldCheck === 'pending') {
      checkGate = (ref, profile) => {
      checkGate = null;
      return new Promise((resolve) => { releaseOldCheck = () => resolve(profile); });
    };
      oldPreview = chat.actions['chat-byok']();
      await keyResaveTick();
      assert.ok(chatView.innerHTML.includes(I.t('chat.target_checking')), `${oldCheck}/${saveOutcome}: old preview is waiting`);
      assert.equal(typeof releaseOldCheck, 'function');
    } else {
      await keyBoundedWait(chat.actions['chat-byok'](), 'initial-preview');
      assert.ok(chatView.innerHTML.includes(I.t('chat.target_verified')), `${oldCheck}/${saveOutcome}: old preview verified`);
    }

    await keyBoundedWait(byok['byok-open'](), 'open-profile');
    assert.equal(dlg.open, true);
    assert.equal(byokNodes['#byok-base'].value, 'https://same-target.invalid/v1');
    assert.equal(byokNodes['#byok-model'].value, 'same-model');
    byokNodes['#byok-key'].value = newKeySentinel;
    calls.length = 0;

    const originalInvoke = window.__TAURI__.core.invoke;
    const saveGate = Promise.withResolvers();
    const saveStarted = Promise.withResolvers();
    window.__TAURI__.core.invoke = async (cmd, args) => {
      if (cmd === 'byok_save') {
        if (args?.req?.apiKey === newKeySentinel) replacementKeyExactCount += 1;
        else replacementKeyOtherCount += 1;
        if (saveOutcome === 'unconfirmed') calls.push([cmd, sanitized(args?.req)]);
        saveStarted.resolve();
        await saveGate.promise;
        if (saveOutcome === 'unconfirmed') throw 'byok_failed';
        return await originalInvoke(cmd, args);
      }
      return originalInvoke(cmd, args);
    };

    let saving = null;
    let replacementKeyExactCount = 0;
    let replacementKeyOtherCount = 0;
    try {
      saving = byok['byok-save']();
      await keyBoundedWait(saveStarted.promise, 'save-started');
      assert.equal(chatView.innerHTML.includes(I.t('chat.target_verified')), false, `${oldCheck}/${saveOutcome}: save submission invalidates old verified state`);
      assert.ok(chatView.innerHTML.includes(I.t('chat.target_failed')), `${oldCheck}/${saveOutcome}: old target shows failed while save is pending`);
      assert.equal(previewBox, null);
      assert.deepEqual(sendCommands(), []);
      assert.equal(calls.filter(([cmd]) => cmd === 'byok_check_target').length, 0, `${oldCheck}/${saveOutcome}: save submission adds no check`);
      assert.equal(calls.filter(([cmd]) => ['byok_get_turn_version', 'byok_prepare_turn', 'byok_review_turn', 'byok_cancel_turn', 'chat_send'].includes(cmd)).length, 0, `${oldCheck}/${saveOutcome}: save submission sends no service request`);
      assert.equal(visibleStateHasSentinel(newKeySentinel), false, `${oldCheck}/${saveOutcome}: synthetic new-key sentinel absent from visible state while save pending`);
      assert.equal(replacementKeyExactCount, 1, `${oldCheck}/${saveOutcome}: save invocation receives the synthetic replacement key value`);
      assert.equal(replacementKeyOtherCount, 0, `${oldCheck}/${saveOutcome}: save invocation receives no other replacement key value`);
      assert.equal(JSON.stringify(calls).includes(newKeySentinel), false, `${oldCheck}/${saveOutcome}: recorded calls never contain the synthetic replacement key value while save pending`);

      saveGate.resolve();
      await keyBoundedWait(saving, 'saving');
      await keyResaveTick();
      if (saveOutcome === 'success') {
        assert.equal(dlg.open, false, `${oldCheck}/success: confirmed save closes dialog`);
        assert.ok(notices.includes(I.t('common.saved')), `${oldCheck}/success: success toast visible`);
      } else {
        assert.equal(dlg.open, true, `${oldCheck}/unconfirmed: dialog stays open`);
        assert.equal(byokNodes['#byok-status'].textContent, I.t('byok.failed'), `${oldCheck}/unconfirmed: visible unconfirmed error`);
        assert.equal(byokNodes['#byok-save'].disabled, true, `${oldCheck}/unconfirmed: save requires fresh read`);
        assert.equal(byokNodes['#byok-base'].disabled, true, `${oldCheck}/unconfirmed: inputs disabled pending fresh read`);
        assert.equal(byokNodes['#byok-base'].value, '', `${oldCheck}/unconfirmed: fields cleared, not same-display success`);
        assert.equal(byokNodes['#byok-model'].value, '');
        assert.equal(notices.includes(I.t('common.saved')), false, `${oldCheck}/unconfirmed: no success toast`);
      }
      assert.equal(visibleStateHasSentinel(oldKeySentinel) || visibleStateHasSentinel(newKeySentinel), false, `${oldCheck}/${saveOutcome}: synthetic sentinels absent from visible state after save result`);
      const savedCalls = calls.filter(([cmd]) => cmd === 'byok_save');
      assert.equal(savedCalls.length, 1, `${oldCheck}/${saveOutcome}: exactly one synthetic save call is recorded for the outcome`);
      assert.equal(savedCalls.every(([, req]) => req?.apiKey === '<redacted>'), true, `${oldCheck}/${saveOutcome}: recorded save call redacts the synthetic key value after the result`);
      assert.equal(JSON.stringify(savedCalls).includes(newKeySentinel), false, `${oldCheck}/${saveOutcome}: recorded save call contains no synthetic replacement key value after the result`);
      assert.equal(byokNodes['#byok-key'].value === '', true, `${oldCheck}/${saveOutcome}: synthetic key input is cleared at save result`);
      if (saveOutcome === 'success') {
        assert.equal(binding.key === newKeySentinel, true, `${oldCheck}/success: confirmed save stores the synthetic replacement key value`);
      } else {
        assert.equal(binding.key === oldKeySentinel, true, `${oldCheck}/unconfirmed: rejected save keeps the synthetic old key value`);
        assert.equal(binding.key === newKeySentinel, false, `${oldCheck}/unconfirmed: rejected save stores no synthetic replacement key value`);
      }

      if (oldCheck === 'pending') {
        releaseOldCheck();
        await keyBoundedWait(oldPreview, 'old-preview');
        await keyResaveTick();
      }
      if (saveOutcome === 'success') {
        assert.equal(calls.filter(([cmd]) => cmd === 'byok_check_target').length, 0, `${oldCheck}/success: reopen setup adds no automatic check`);
        await keyBoundedWait(byok['byok-open'](), 'reopen-profile');
        assert.equal(dlg.open, true);
        assert.equal(byokNodes['#byok-base'].value, 'https://same-target.invalid/v1');
        assert.equal(byokNodes['#byok-model'].value, 'same-model');
        assert.equal(byokNodes['#byok-status'].textContent, I.t('byok.configured'));
        assert.equal(byokNodes['#byok-remove'].hidden, false);
        assert.equal(byokNodes['#byok-save'].textContent, I.t('byok.replace'));
        assert.equal(visibleStateHasSentinel(oldKeySentinel) || visibleStateHasSentinel(newKeySentinel), false, `${oldCheck}/success: synthetic sentinels absent from visible state after reopen`);
        assert.equal(calls.filter(([cmd]) => cmd === 'byok_check_target').length, 0, `${oldCheck}/success: reopen adds no target check`);
        dlg.open = false;
        dlg.onclose?.();
      }
      assert.equal(chatView.innerHTML.includes(I.t('chat.target_verified')), false, `${oldCheck}/${saveOutcome}: old target remains invalid after result and old callback`);
      assert.ok(chatView.innerHTML.includes(I.t('chat.target_failed')), `${oldCheck}/${saveOutcome}: target remains failed before manual check`);
      assert.equal(previewBox, null);
      assert.equal(calls.filter(([cmd]) => cmd === 'byok_check_target').length, 0, `${oldCheck}/${saveOutcome}: no automatic stub check before manual recheck`);
      assert.deepEqual(sendCommands(), [], `${oldCheck}/${saveOutcome}: no service request before manual recheck`);

      if (saveOutcome === 'success') {
        calls.length = 0;
        await keyBoundedWait(chat.actions['chat-byok'](), 'manual-check');
        await keyResaveTick();
        assert.deepEqual(commandNames(), ['byok_get', 'byok_check_target']);
        assert.equal(calls.filter(([cmd]) => cmd === 'byok_check_target').length, 1, `${oldCheck}/success: manual check adds exactly one offline check`);
        assert.deepEqual(sendCommands(), [], `${oldCheck}/success: offline check sends no service request`);
        assert.ok(chatView.innerHTML.includes(I.t('chat.target_verified')));
        assert.ok(previewBox && previewButton);
      } else {
        assert.equal(calls.filter(([cmd]) => cmd === 'byok_check_target').length, 0);
        assert.deepEqual(sendCommands(), []);
      }
    } finally {
      window.__TAURI__.core.invoke = originalInvoke;
      if (releaseOldCheck && oldCheck === 'pending') {
        try { releaseOldCheck(); } catch {}
      }
      try { saveGate.resolve(); } catch {}
      try { if (saving) await keyBoundedWait(saving, 'cleanup-saving'); } catch {}
      try { if (oldPreview) await keyBoundedWait(oldPreview, 'cleanup-old-preview'); } catch {}
      checkGate = null;
      if (dlg.open) { dlg.open = false; dlg.onclose?.(); }
    }
    assert.equal(JSON.stringify(calls).includes(newKeySentinel) || visibleStateHasSentinel(newKeySentinel), false, `${oldCheck}/${saveOutcome}: cleanup leaves no synthetic replacement key in recorded calls or visible state`);
    assert.equal(byokNodes['#byok-key'].value === '', true, `${oldCheck}/${saveOutcome}: cleanup clears the synthetic key input`);
  }
});

// --- Distinguishable old/new target unconfirmed readback and delayed reopen read (pure synthetic) ---
test('saved profile distinguishable target old pending check stays invalid while save is pending and pre-write or post-write unconfirmed close/reopen presents only the actual stored O or N after one delayed read', async () => {
  const modes = ['pre-write-reject', 'post-write-unconfirmed', 'post-write-unconfirmed-late-old-check'];
  for (const mode of modes) {
    if (dlg.open) { dlg.open = false; dlg.onclose?.(); }
    resetBridge();
    keySeq = 0;
    checkGate = null;
    const oldTarget = { baseUrl: 'https://old-visible-target.invalid/v1', model: 'old-visible-model' };
    const newTarget = { baseUrl: 'https://new-visible-target.invalid/v1', model: 'new-visible-model' };
    const oldKeySentinel = 'SYNTHETIC-OLD-KEY-O-NOT-OUTPUT';
    const newKeySentinel = 'SYNTHETIC-NEW-KEY-N-NOT-OUTPUT';
    const visibleStateHasSentinel = (s) => JSON.stringify([byokNodes, notices, chatView.innerHTML, dlg.textContent]).includes(s);
    const expectedStored = mode === 'pre-write-reject' ? oldTarget : newTarget;
    const expectedWrites = (mode === 'post-write-unconfirmed' || mode === 'post-write-unconfirmed-late-old-check') ? 1 : 0;

    await keyBoundedWait(saveProfile({ baseUrl: oldTarget.baseUrl, model: oldTarget.model, key: oldKeySentinel }), 'setup-profile');
    calls.length = 0;
    notices.length = 0;
    let releaseOldCheck = null;
    checkGate = (ref, profile) => {
      checkGate = null;
      return new Promise((resolve) => { releaseOldCheck = () => resolve(profile); });
    };
    const oldPreview = chat.actions['chat-byok']();
    await keyResaveTick();
    assert.ok(chatView.innerHTML.includes(I.t('chat.target_checking')), `${mode}: old target check is pending`);
    assert.equal(typeof releaseOldCheck, 'function');

    await keyBoundedWait(byok['byok-open'](), 'open-profile');
    assert.equal(dlg.open, true);
    assert.equal(byokNodes['#byok-base'].value, oldTarget.baseUrl);
    assert.equal(byokNodes['#byok-model'].value, oldTarget.model);
    byokNodes['#byok-base'].value = newTarget.baseUrl;
    byokNodes['#byok-model'].value = newTarget.model;
    byokNodes['#byok-key'].value = newKeySentinel;
    calls.length = 0;

    const originalInvoke = window.__TAURI__.core.invoke;
    const saveGate = Promise.withResolvers();
    const saveStarted = Promise.withResolvers();
    let readGate = null;
    let readStarted = null;
    let activeReadGate = null;
    let saveAttempts = 0;
    let actualWrites = 0;
    let readCalls = 0;
    let saving = null;
    let reopening = null;
    window.__TAURI__.core.invoke = async (cmd, args) => {
      if (cmd === 'byok_save') {
        saveAttempts += 1;
        saveStarted.resolve();
        await saveGate.promise;
        if (mode === 'post-write-unconfirmed' || mode === 'post-write-unconfirmed-late-old-check') {
          await originalInvoke(cmd, args);
          actualWrites += 1;
        }
        throw 'byok_failed';
      }
      if (cmd === 'byok_get' && readGate) {
        const gate = readGate;
        readGate = null;
        activeReadGate = gate;
        readCalls += 1;
        readStarted.resolve();
        await gate.promise;
        return await originalInvoke(cmd, args);
      }
      return originalInvoke(cmd, args);
    };

    try {
      saving = byok['byok-save']();
      await keyBoundedWait(saveStarted.promise, 'save-started');
      assert.equal(saveAttempts, 1, `${mode}: one save attempt while pending`);
      assert.equal(actualWrites, 0, `${mode}: no memory write while save pending`);
      assert.equal(chatView.innerHTML.includes(I.t('chat.target_verified')), false, `${mode}: save submission invalidates old verified state`);
      assert.ok(chatView.innerHTML.includes(I.t('chat.target_failed')), `${mode}: old target failed while save pending`);
      assert.equal(previewBox, null);
      assert.deepEqual(sendCommands(), []);
      assert.equal(calls.filter(([cmd]) => cmd === 'byok_check_target').length, 0);

      if (mode !== 'post-write-unconfirmed-late-old-check') {
        releaseOldCheck();
        await keyBoundedWait(oldPreview, 'old-preview');
        await keyResaveTick();
        assert.equal(chatView.innerHTML.includes(I.t('chat.target_verified')), false, `${mode}: old pending callback cannot restore verified`);
        assert.ok(chatView.innerHTML.includes(I.t('chat.target_failed')));
        assert.equal(previewBox, null);
        assert.equal(saveAttempts, 1, `${mode}: old callback adds no save attempt`);
        assert.equal(actualWrites, 0, `${mode}: old callback does not write memory`);
        assert.equal(calls.filter(([cmd]) => cmd === 'byok_check_target').length, 0, `${mode}: old callback adds no check`);
        assert.deepEqual(sendCommands(), [], `${mode}: old callback sends no service request`);
      } else {
        assert.equal(typeof releaseOldCheck, 'function', `${mode}: old pending check remains pending while save is underway`);
        assert.equal(saveAttempts, 1, `${mode}: no extra save while old check stays pending`);
        assert.equal(actualWrites, 0, `${mode}: no write while old check stays pending`);
        assert.equal(calls.filter(([cmd]) => cmd === 'byok_check_target').length, 0, `${mode}: no extra check while old check stays pending`);
        assert.deepEqual(sendCommands(), [], `${mode}: no service request while old check stays pending`);
      }

      saveGate.resolve();
      await keyBoundedWait(saving, 'saving');
      await keyResaveTick();
      assert.equal(saveAttempts, 1, `${mode}: unconfirmed save attempt counted once`);
      assert.equal(actualWrites, expectedWrites, `${mode}: memory writes distinguish pre-write 0 and post-write 1`);
      assert.equal(binding.profile.baseUrl, expectedStored.baseUrl, `${mode}: stored target address is actual O or N`);
      assert.equal(binding.profile.model, expectedStored.model, `${mode}: stored target model is actual O or N`);
      assert.equal(dlg.open, true, `${mode}: unconfirmed save does not masquerade as success`);
      assert.equal(byokNodes['#byok-status'].textContent, I.t('byok.failed'));
      assert.equal(byokNodes['#byok-save'].disabled, true);
      assert.equal(byokNodes['#byok-base'].disabled, true);
      assert.equal(byokNodes['#byok-base'].value, '');
      assert.equal(byokNodes['#byok-model'].value, '');
      assert.equal(notices.includes(I.t('common.saved')), false);
      assert.equal(visibleStateHasSentinel(oldKeySentinel) || visibleStateHasSentinel(newKeySentinel), false, `${mode}: synthetic sentinels absent from visible state after unconfirmed`);
      assert.equal(calls.filter(([cmd]) => cmd === 'byok_check_target').length, 0, `${mode}: unconfirmed save adds no automatic check`);
      assert.deepEqual(sendCommands(), [], `${mode}: unconfirmed save sends no service request`);

      dlg.open = false;
      dlg.onclose?.();
      calls.length = 0;
      readGate = Promise.withResolvers();
      activeReadGate = readGate;
      readStarted = Promise.withResolvers();
      readCalls = 0;
      reopening = byok['byok-open']();
      await keyBoundedWait(readStarted.promise, 'read-started');
      assert.equal(readCalls, 1, `${mode}: close/reopen adds exactly one pending offline read`);
      assert.equal(dlg.open, true, `${mode}: dialog opens waiting for read per real open behavior`);
      assert.equal(byokNodes['#byok-status'].textContent, I.t('byok.loading'));
      assert.equal(byokNodes['#byok-base'].value, '', `${mode}: pending reopen does not show stale stored O/N before read returns`);
      assert.equal(byokNodes['#byok-model'].value, '');
      assert.equal(byokNodes['#byok-base'].disabled, true);
      assert.equal(byokNodes['#byok-save'].disabled, true);
      assert.equal(visibleStateHasSentinel(oldKeySentinel) || visibleStateHasSentinel(newKeySentinel), false, `${mode}: sentinels absent while reopen read pending`);
      assert.equal(saveAttempts, 1, `${mode}: reopen pending adds no save attempt`);
      assert.equal(actualWrites, expectedWrites, `${mode}: reopen pending adds no memory write`);
      assert.equal(calls.filter(([cmd]) => cmd === 'byok_check_target').length, 0, `${mode}: reopen pending adds no target check`);
      assert.deepEqual(sendCommands(), [], `${mode}: reopen pending sends no service request`);
      assert.equal(chatView.innerHTML.includes(I.t('chat.target_verified')), false);
      assert.ok(chatView.innerHTML.includes(I.t('chat.target_failed')));

      activeReadGate.resolve();
      await keyBoundedWait(reopening, 'reopening');
      await keyResaveTick();
      assert.equal(byokNodes['#byok-base'].value, expectedStored.baseUrl, `${mode}: released read presents actual stored O or N address`);
      assert.equal(byokNodes['#byok-model'].value, expectedStored.model, `${mode}: released read presents actual stored O or N model`);
      assert.equal(byokNodes['#byok-status'].textContent, I.t('byok.configured'));
      assert.equal(byokNodes['#byok-remove'].hidden, false);
      assert.equal(byokNodes['#byok-save'].textContent, I.t('byok.replace'));
      assert.equal(readCalls, 1, `${mode}: reopen performs one read total`);
      assert.equal(calls.filter(([cmd]) => cmd === 'byok_get').length, 1);
      assert.equal(calls.filter(([cmd]) => cmd === 'byok_save').length, 0, `${mode}: reopen does not resubmit save`);
      assert.equal(saveAttempts, 1, `${mode}: no automatic resubmit after reopen`);
      assert.equal(actualWrites, expectedWrites, `${mode}: no automatic memory write after reopen`);
      assert.equal(calls.filter(([cmd]) => cmd === 'byok_check_target').length, 0, `${mode}: no automatic target check after reopen`);
      assert.deepEqual(sendCommands(), [], `${mode}: no automatic service request after reopen`);
      assert.equal(visibleStateHasSentinel(oldKeySentinel) || visibleStateHasSentinel(newKeySentinel), false, `${mode}: synthetic sentinels absent after read result`);
      assert.equal(chatView.innerHTML.includes(I.t('chat.target_verified')), false);
      assert.ok(chatView.innerHTML.includes(I.t('chat.target_failed')));
      assert.equal(previewBox, null);

      if (mode === 'post-write-unconfirmed-late-old-check') {
        const checksBeforeLate = calls.filter(([cmd]) => cmd === 'byok_check_target').length;
        const savesBeforeLate = calls.filter(([cmd]) => cmd === 'byok_save').length;
        const getsBeforeLate = calls.filter(([cmd]) => cmd === 'byok_get').length;
        const readCallsBeforeLate = readCalls;
        const writesBeforeLate = actualWrites;
        releaseOldCheck();
        await keyBoundedWait(oldPreview, 'late-old-preview');
        await keyResaveTick();
        assert.equal(dlg.open, true, `${mode}: late old callback leaves dialog open`);
        assert.equal(byokNodes['#byok-base'].value, newTarget.baseUrl, `${mode}: late old callback still shows stored N address`);
        assert.equal(byokNodes['#byok-model'].value, newTarget.model, `${mode}: late old callback still shows stored N model`);
        assert.equal(byokNodes['#byok-status'].textContent, I.t('byok.configured'));
        assert.equal(byokNodes['#byok-remove'].hidden, false);
        assert.equal(byokNodes['#byok-save'].textContent, I.t('byok.replace'));
        assert.equal(visibleStateHasSentinel(oldKeySentinel) || visibleStateHasSentinel(newKeySentinel), false, `${mode}: sentinels absent after late old callback`);
        assert.equal(chatView.innerHTML.includes(I.t('chat.target_verified')), false, `${mode}: late old callback revives no old verification`);
        assert.ok(chatView.innerHTML.includes(I.t('chat.target_failed')), `${mode}: late old callback keeps target failed`);
        assert.equal(previewBox, null);
        assert.equal(calls.filter(([cmd]) => cmd === 'byok_check_target').length, checksBeforeLate, `${mode}: late old callback adds no target check`);
        assert.equal(calls.filter(([cmd]) => cmd === 'byok_save').length, savesBeforeLate, `${mode}: late old callback adds no save`);
        assert.equal(calls.filter(([cmd]) => cmd === 'byok_get').length, getsBeforeLate, `${mode}: late old callback adds no read`);
        assert.deepEqual(sendCommands(), [], `${mode}: late old callback adds no service request`);
        assert.equal(readCalls, readCallsBeforeLate, `${mode}: late old callback adds no reopen read`);
        assert.equal(actualWrites, writesBeforeLate, `${mode}: late old callback adds no memory write`);
        assert.equal(saveAttempts, 1, `${mode}: late old callback keeps one save attempt`);
        assert.equal(readCalls, 1, `${mode}: cumulative reopen read stays one`);
        assert.equal(actualWrites, 1, `${mode}: cumulative actual writes stays one`);
        assert.equal(calls.filter(([cmd]) => cmd === 'byok_save').length, 0, `${mode}: reopen has no save call after late callback`);
        assert.equal(calls.filter(([cmd]) => cmd === 'byok_check_target').length, 0, `${mode}: reopen has no check call after late callback`);
        assert.equal(calls.filter(([cmd]) => cmd === 'byok_get').length, 1, `${mode}: reopen has exactly one read call after late callback`);
      }
    } finally {
      window.__TAURI__.core.invoke = originalInvoke;
      try { saveGate.resolve(); } catch {}
      try { if (readGate) readGate.resolve(); } catch {}
      try { if (activeReadGate) activeReadGate.resolve(); } catch {}
      try { if (saving) await keyBoundedWait(saving, 'cleanup-saving'); } catch {}
      try { if (reopening) await keyBoundedWait(reopening, 'cleanup-reopening'); } catch {}
      try { if (releaseOldCheck) releaseOldCheck(); } catch {}
      try { await keyBoundedWait(oldPreview, 'cleanup-old-preview'); } catch {}
      checkGate = null;
      if (dlg.open) { dlg.open = false; dlg.onclose?.(); }
    }
  }
});
// Pure-synthetic appended regression fragment (do not apply to candidate in this task).
// Uses the existing common fake bridge and R3 bounded-wait helpers; no wrapper override,
// no real service and no external send. The two key constants are local synthetic placeholders.

test('old target A check returning after new target B is verified keeps B verified and adds no extra requests', async () => {
  const keyA = 'local-synthetic-key-A-placeholder';
  const keyB = 'local-synthetic-key-B-placeholder';
  const visibleStateHasLocalKey = (s) => JSON.stringify([byokNodes, notices, chatView.innerHTML, dlg.textContent]).includes(s);
  const oldBase = 'https://a-target.invalid/v1';
  const oldModel = 'model-A-old';
  const newBase = 'https://b-target.invalid/v1';
  const newModel = 'model-B-new';

  for (const oldOutcome of ['resolve', 'reject']) {
    resetBridge();
    keySeq = 0;
    checkGate = null;
    let resolveOldCheck = null;
    let rejectOldCheck = null;
    let oldGateAudit = null;
    let oldPreview = null;
    try {
      await keyBoundedWait(saveProfile({ baseUrl: oldBase, model: oldModel, key: keyA }), 'setup-A');
      const profileA = structuredClone(binding.profile);
      calls.length = 0;

      checkGate = (ref, profile) => {
        checkGate = null;
        const gate = new Promise((resolve, reject) => {
          resolveOldCheck = () => resolve(profile);
          rejectOldCheck = (error) => reject(error);
        });
        oldGateAudit = gate.then(
          () => ({ kind: 'resolved', exactRejection: false }),
          (error) => ({ kind: 'rejected', exactRejection: error === 'byok_old_check_failed' }),
        );
        return gate;
      };
      oldPreview = chat.actions['chat-byok']();
      await keyResaveTick();
      assert.equal(typeof resolveOldCheck, 'function');
      assert.equal(typeof rejectOldCheck, 'function');
      assert.equal(checkGate, null, 'old A check consumes the single-use gate');
      assert.ok(chatView.innerHTML.includes(I.t('chat.target_checking')), 'old A check is pending');

      await keyBoundedWait(saveProfile({ baseUrl: newBase, model: newModel, key: keyB }), 'save-B');
      assert.equal(binding.profile.baseUrl, newBase);
      assert.equal(binding.profile.model, newModel);
      assert.notEqual(binding.profile.keyRef, profileA.keyRef);

      calls.length = 0;
      await keyBoundedWait(chat.actions['chat-byok'](), 'new-B-check');
      await keyResaveTick();
      assert.deepEqual(commandNames(), ['byok_get', 'byok_check_target'], 'explicit new check uses ordinary fake bridge once');
      assert.ok(chatView.innerHTML.includes(I.t('chat.target_verified')), 'B is verified before old A returns');
      assert.ok(chatView.innerHTML.includes(newModel));
      assert.ok(chatView.innerHTML.includes(`${newBase}/chat/completions`));
      assert.equal(chatView.innerHTML.includes(oldModel), false);
      assert.equal(chatView.innerHTML.includes(oldBase), false);
      assert.ok(previewBox && previewButton, 'B preview controls exist');
      previewBox.value = 'B-local-preview-draft';
      previewBox.dispatchEvent(new Event('input'));
      assert.equal(visibleStateHasLocalKey(keyA) || visibleStateHasLocalKey(keyB), false);
      assert.deepEqual(sendCommands(), [], 'no service request before old A returns');

      calls.length = 0;
      if (oldOutcome === 'resolve') {
        resolveOldCheck();
        const innerResult = await keyBoundedWait(oldGateAudit, 'old-A-inner-resolve');
        assert.equal(innerResult.kind, 'resolved', 'inner old A check resolves when the synthetic bridge resolves');
        await keyBoundedWait(oldPreview, 'old-A-resolve');
      } else {
        rejectOldCheck('byok_old_check_failed');
        const innerResult = await keyBoundedWait(oldGateAudit, 'old-A-inner-reject');
        assert.equal(innerResult.kind, 'rejected', 'inner old A check rejects instead of resolving or remaining pending');
        assert.equal(innerResult.exactRejection, true, 'inner old A check rejects with the specified synthetic bridge error');
        let outerSettlement = 'pending';
        try {
          await keyBoundedWait(oldPreview, 'old-A-outer-settlement');
          outerSettlement = 'resolved';
        } catch (error) {
          outerSettlement = error instanceof Error && error.message.startsWith('bounded wait failed:')
            ? 'bounded-timeout'
            : 'unexpected-rejection';
        }
        assert.equal(outerSettlement, 'resolved', 'outer old A preview returns normally for handled inner rejection; timeout or unexpected rejection fails');
      }
      await keyResaveTick();

      assert.ok(chatView.innerHTML.includes(I.t('chat.target_verified')), 'B remains verified after old A settles');
      assert.ok(chatView.innerHTML.includes(newModel));
      assert.ok(chatView.innerHTML.includes(`${newBase}/chat/completions`));
      assert.equal(chatView.innerHTML.includes(oldModel), false);
      assert.equal(chatView.innerHTML.includes(oldBase), false);
      assert.ok(previewBox && previewButton && previewBox.value === 'B-local-preview-draft', 'B preview stays and is not replaced by old A result');
      assert.equal(calls.length, 0, 'old A settlement adds no bridge calls');
      assert.deepEqual(sendCommands(), [], 'old A settlement adds no service request');
      assert.equal(visibleStateHasLocalKey(keyA) || visibleStateHasLocalKey(keyB), false);
    } finally {
      if (rejectOldCheck) {
        try { rejectOldCheck('cleanup_old_check'); } catch {}
      }
      if (oldPreview) {
        try { await keyBoundedWait(oldPreview.catch(() => {}), 'cleanup-old-A'); } catch {}
      }
      checkGate = null;
      if (dlg.open) { dlg.open = false; dlg.onclose?.(); }
    }
  }
});
