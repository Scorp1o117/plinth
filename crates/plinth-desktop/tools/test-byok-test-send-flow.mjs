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
