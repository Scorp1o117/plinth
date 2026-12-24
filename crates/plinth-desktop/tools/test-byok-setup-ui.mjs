// BYOK setup UI: first configuration, failure recovery, no key exposure and zero sending before confirmation.
// Real byok.js/settings.js/chat-target.mjs run in Node with a synthetic document and offline fake bridge.
// Run: node --test tools/test-byok-setup-ui.mjs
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
    style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0, open: false, isConnected: true,
    offsetParent: null,
    append(child) { node.children.push(child); }, remove() {},
    animate: () => ({ finished: Promise.resolve(), cancel() {} }),
    addEventListener() {}, setAttribute() {}, getAttribute: () => null, removeAttribute() {},
    querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
    focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {}, showModal() {}, close() {},
    replaceChildren() {}, replaceWith() {}, textContent: '', innerHTML: '',
    ...extra,
  };
  return node;
}

const notices = [];
const toastHost = fakeEl({ append: (el) => { notices.push(el); } });
const project = fakeEl({ id: 'settings-project', open: false });
const projectBody = fakeEl({ id: 'project-body' });
const main = { scrollTop: 0 };
const settingsView = fakeEl({ id: 'settings-view' });
settingsView.offsetParent = null;
globalThis.document = {
  documentElement: { lang: 'en', dataset: {}, style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (s) => {
    if (s === '[data-view=settings]') return settingsView;
    if (s === '#toasts') return toastHost;
    if (s === '#main') return main;
    if (s === '#project-body') return projectBody;
    if (s === '#settings-project') return project;
    return null;
  },
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
  getElementById: () => null,
};

let calls = [];
globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args?.req || {};
      calls.push([cmd, structuredClone(req)]);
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
const settings = await import(js('screens/settings.js'));
const { byokActions } = await import(js('screens/byok.js'));
const { chatTarget } = await import(js('screens/chat-target.mjs'));
const routes = await import(js('routes.js'));

const fakeKey = 'synthetic-byok-setup-secret-534';
const saved = { baseUrl: 'https://service.invalid/team/v1', model: 'vendor/model-a', keyRef: 'opaque-reference-synthetic' };
const toastText = (el) => String(el.innerHTML || '').replace(/<[^>]*>/g, ' ').replace(/\s+/g, ' ').trim();
const noticeTexts = () => notices.map(toastText);
const byokCalls = () => calls.filter(([cmd]) => cmd.startsWith('byok_') || cmd === 'settings_set' || cmd === 'settings_get');

function setupByok(profile, { approve = false, save } = {}) {
  const nodes = Object.fromEntries(['base', 'model', 'key', 'remove', 'save', 'status'].map((id) =>
    ['#byok-' + id, { value: '', disabled: false, hidden: false, textContent: '', focus() { nodes.focused = id; } }]));
  const fields = [nodes['#byok-base'], nodes['#byok-model'], nodes['#byok-key']];
  const buttons = [nodes['#byok-remove'], nodes['#byok-save']];
  const dlg = { dataset: {}, open: false, querySelectorAll: (s) => s === 'input' ? fields : [...fields, ...buttons] };
  const $ = (id) => id === '#dlg-byok' ? dlg : nodes[id];
  const noticesLocal = [];
  const apiCalls = [];
  const api = {
    byok: async () => { apiCalls.push('get'); return profile; },
    saveByok: async (req) => { apiCalls.push('save'); if (save) return save(req); },
    deleteByok: async (ref) => { apiCalls.push('delete'); assert.equal(ref, saved.keyRef); },
    checkByokTarget: async () => { apiCalls.push('check'); throw new Error('must not connect during setup'); },
    prepareTurn: async () => { apiCalls.push('prepare'); throw new Error('must not prepare before confirmation'); },
    reviewTurn: async () => { apiCalls.push('review'); throw new Error('must not send before confirmation'); },
    cancelTurn: async () => { apiCalls.push('cancel'); return true; },
  };
  const actions = byokActions({
    $, api, t: I.t, openDlg: (d) => { d.open = true; },
    closeDlg: (d) => { d.open = false; d.onclose?.(); },
    confirmDialog: async () => approve,
    toast: (m) => { noticesLocal.push(m); },
  });
  return { $, api, apiCalls, notices: noticesLocal, actions, dlg, nodes };
}

test('the bilingual BYOK setup copy names the real Chat confirmation path and never claims auto connection', () => {
  for (const [lang, cat] of [['en', en], ['zh-CN', zh]]) {
    for (const key of ['byok.next_step', 'byok.open_chat', 'byok.intro']) {
      assert.equal(typeof cat[key], 'string', `${lang} ${key}`);
      assert.ok(cat[key].trim().length > 0, `${lang} ${key}`);
    }
  }
  assert.match(en['byok.next_step'], /open Chat/i);
  assert.match(en['byok.next_step'], /Preview BYOK target/);
  assert.match(en['byok.next_step'], /nothing is sent/i);
  assert.match(en['byok.next_step'], /confirm/i);
  assert.match(en['byok.next_step'], /never contacts/i);
  assert.equal(en['byok.open_chat'], 'Open Chat');
  assert.match(zh['byok.next_step'], /打开聊天/);
  assert.match(zh['byok.next_step'], /预览自带 API 目标/);
  assert.match(zh['byok.next_step'], /不会发送任何内容/);
  assert.match(zh['byok.next_step'], /确认/);
  assert.match(zh['byok.next_step'], /不会连接服务/);
  assert.equal(zh['byok.open_chat'], '打开聊天');
  assert.doesNotMatch(en['byok.next_step'], /[\u3400-\u9fff]/);
  assert.match(source('index.html'), /id="byok-next" data-i18n="byok.next_step"/);
  assert.match(source('index.html'), /aria-describedby="byok-info byok-next"/);
  assert.match(source('index.html'), /id="byok-key" type="password" autocomplete="new-password"/);
  assert.doesNotMatch(source('js/screens/byok.js'), /fetch\(|XMLHttpRequest|WebSocket|checkByokTarget|prepareTurn|reviewTurn/);
});

test('Settings shows the BYOK next step and a real Chat entry in both languages without calling BYOK or sending', () => {
  for (const lang of ['en', 'zh-CN']) {
    I.setLanguage(lang);
    calls = [];
    notices.length = 0;
    settings.render();
    const html = settingsView.innerHTML;
    assert.ok(html.includes(I.t('byok.next_step')), `${lang}: hint`);
    assert.ok(html.includes(I.t('byok.open_chat')), `${lang}: button label`);
    assert.match(html, /data-action="goto" data-to="chat"/);
    assert.match(html, /data-action="byok-open"/);
    assert.equal(settingsView.offsetParent, null);
    assert.deepEqual(byokCalls(), [], `${lang}: rendering Settings never connects or reads a credential`);
    location.hash = '#/settings';
    util.go('chat');
    assert.equal(location.hash, '#/chat');
    assert.equal(routes.parse(location.hash).view, 'chat');
    assert.deepEqual(byokCalls(), [], `${lang}: the entry only navigates, it never connects`);
  }
  I.setLanguage('en');
});

for (const lang of ['en', 'zh-CN']) {
  test(`first BYOK configuration and failure recovery in ${lang}: no key exposure and zero sending`, async () => {
    I.setLanguage(lang);
    // First configuration: empty profile -> explicit save -> local reference only; no connection or send.
    const first = setupByok(null);
    await first.actions['byok-open']();
    assert.equal(first.dlg.open, true);
    assert.equal(first.nodes['#byok-status'].textContent, I.t('byok.empty'));
    assert.equal(first.nodes['#byok-remove'].hidden, true);
    assert.equal(first.nodes['#byok-save'].textContent, I.t('byok.save'));
    await first.actions['byok-save']();
    assert.equal(first.nodes['#byok-status'].textContent, I.t('byok.required'));
    assert.deepEqual(first.apiCalls, ['get'], 'a missing key never saves');
    first.nodes['#byok-base'].value = saved.baseUrl;
    first.nodes['#byok-model'].value = '  vendor/model-a  ';
    first.nodes['#byok-key'].value = fakeKey;
    let savedRequest = null;
    first.api.saveByok = async (req) => {
      first.apiCalls.push('save');
      savedRequest = req;
    };
    const saving = first.actions['byok-save']();
    assert.equal(first.nodes['#byok-key'].value, '', 'the key is cleared as soon as save starts');
    await saving;
    assert.deepEqual(savedRequest, { baseUrl: saved.baseUrl, model: saved.model, apiKey: fakeKey, previousRef: null });
    assert.equal(first.dlg.open, false);
    assert.equal(first.nodes['#byok-base'].value, '');
    assert.equal(first.nodes['#byok-model'].value, '');
    assert.equal(first.nodes['#byok-key'].value, '');
    assert.equal(first.nodes['#byok-status'].textContent, '');
    assert.deepEqual(first.notices, [I.t('common.saved')]);
    assert.deepEqual(first.apiCalls, ['get', 'save']);
    assert.deepEqual(first.apiCalls.filter((x) => ['check', 'prepare', 'review', 'cancel'].includes(x)), [],
      'saving the setup never probes or sends');
    const firstLeak = JSON.stringify([first.nodes, first.notices, first.dlg.dataset, first.apiCalls]);
    assert.equal(firstLeak.includes(fakeKey), false, 'the key is never left in the UI or notices');

    // Failure recovery: oversize rejection keeps URL/model, clears the key, permits a retry with the same reference.
    const failed = setupByok(saved, { save: async () => { throw { raw: 'byok_too_large' }; } });
    await failed.actions['byok-open']();
    assert.equal(failed.nodes['#byok-base'].value, saved.baseUrl);
    assert.equal(failed.nodes['#byok-model'].value, saved.model);
    assert.equal(failed.nodes['#byok-key'].value, '');
    failed.nodes['#byok-model'].value = 'vendor/model-b';
    failed.nodes['#byok-key'].value = fakeKey;
    await failed.actions['byok-save']();
    assert.equal(failed.nodes['#byok-status'].textContent, I.t('byok.too_large'));
    assert.equal(failed.nodes['#byok-key'].value, '');
    assert.equal(failed.nodes['#byok-base'].value, saved.baseUrl);
    assert.equal(failed.nodes['#byok-model'].value, 'vendor/model-b');
    assert.equal(failed.nodes['#byok-save'].disabled, false);
    assert.equal(failed.nodes['#byok-remove'].hidden, false);
    assert.deepEqual(failed.notices, []);
    let retryRequest = null;
    failed.api.saveByok = async (req) => { failed.apiCalls.push('save'); retryRequest = req; };
    failed.nodes['#byok-key'].value = fakeKey;
    await failed.actions['byok-save']();
    assert.deepEqual(retryRequest, {
      baseUrl: saved.baseUrl, model: 'vendor/model-b', apiKey: fakeKey, previousRef: saved.keyRef,
    });
    assert.equal(failed.dlg.open, false);
    assert.deepEqual(failed.notices, [I.t('common.saved')]);
    assert.deepEqual(failed.apiCalls.filter((x) => ['check', 'prepare', 'review', 'cancel'].includes(x)), []);
    const failedLeak = JSON.stringify([failed.nodes, failed.notices, failed.dlg.dataset, failed.apiCalls]);
    assert.equal(failedLeak.includes(fakeKey), false, 'the key never appears in the failed or retried UI');

    // URL repair failure keeps the editable values and points focus back to the address.
    const repair = setupByok({ ...saved, baseUrl: 'https://service.invalid/a/../v1' });
    await repair.actions['byok-open']();
    repair.api.saveByok = async () => { repair.apiCalls.push('save'); throw { raw: 'byok_dot_segment' }; };
    repair.nodes['#byok-key'].value = fakeKey;
    await repair.actions['byok-save']();
    assert.equal(repair.nodes['#byok-status'].textContent, I.t('byok.dot_segment'));
    assert.equal(repair.nodes['#byok-key'].value, '');
    assert.equal(repair.nodes['#byok-base'].disabled, false);
    assert.equal(repair.nodes['#byok-remove'].hidden, false);
    assert.equal(repair.nodes.focused, 'base');
    assert.deepEqual(repair.notices, []);
    assert.equal(JSON.stringify([repair.nodes, repair.notices]).includes(fakeKey), false);
  });
}

test('previewing the saved BYOK target checks locally and still sends nothing before confirmation', async () => {
  const events = [];
  const target = chatTarget({
    byok: async () => { events.push('byok'); return saved; },
    checkByokTarget: async (ref) => {
      events.push('check');
      assert.equal(ref, saved.keyRef);
      return saved;
    },
    prepareTurn: async () => { events.push('prepare'); throw new Error('unconfirmed'); },
    reviewTurn: async () => { events.push('review'); throw new Error('unconfirmed'); },
  });
  await target.preview();
  assert.deepEqual(target.state, {
    kind: 'verified', keyRef: saved.keyRef, model: saved.model, baseUrl: saved.baseUrl, displayUrl: saved.baseUrl,
  });
  assert.deepEqual(events, ['byok', 'check']);
  assert.equal(events.includes('prepare') || events.includes('review'), false, 'no send before confirmation');
  assert.equal(JSON.stringify(target.state).includes(fakeKey), false);
});
