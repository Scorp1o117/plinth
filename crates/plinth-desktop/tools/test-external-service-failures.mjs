// Failure feedback for explicit external inference service registration in Settings: a failed save must not report
// success, lose the typed protocol/address, or leave the list disagreeing with the saved settings; the error stays
// understandable and the same input can be retried. Synthetic profiles and offline failures only.
// Run: node --test tools/test-external-service-failures.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const en = JSON.parse(readFileSync(new URL('../ui/i18n/en.json', import.meta.url), 'utf8'));
const zh = JSON.parse(readFileSync(new URL('../ui/i18n/zh-CN.json', import.meta.url), 'utf8'));
const js = (name) => new URL('../ui/js/' + name, import.meta.url).href;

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

const toasts = [];
const toastHost = fakeEl({ append: (el) => { toasts.push(el); } });
const project = fakeEl({ id: 'settings-project', open: false });
const projectBody = fakeEl({ id: 'project-body' });
const main = { scrollTop: 0 };
const settingsView = fakeEl({ id: 'settings-view' });
const urlInput = { id: 's-ext-url', tagName: 'INPUT', type: 'text', dataset: {}, value: '', focus() {}, closest: () => null };
const protocolSelect = { id: 's-ext-protocol', tagName: 'SELECT', dataset: {}, value: 'openai', options: [{ value: 'openai' }, { value: 'ollama' }], focus() {}, closest: () => null };
settingsView.contains = (node) => node === urlInput || node === protocolSelect || node === settingsView;
Object.defineProperty(settingsView, 'innerHTML', {
  get() { return this._html || ''; },
  set(v) {
    this._html = v;
    // innerHTML rebuilds the real inputs from the template defaults unless render restores a draft afterwards.
    urlInput.value = '';
    protocolSelect.value = 'openai';
  },
});

const ids = { 's-ext-url': urlInput, 's-ext-protocol': protocolSelect };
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
  getElementById: (id) => ids[id] || null,
};

const clone = (v) => structuredClone(v);
let disk = { external_services: [] };
let failSet = null;
let failGet = null;
const calls = [];
globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args?.req || {};
      calls.push([cmd, clone(req)]);
      if (cmd === 'settings_get') {
        if (failGet) throw failGet;
        return clone(disk);
      }
      if (cmd === 'settings_set') {
        if (failSet) throw JSON.stringify({ code: 'settings_not_saved', params: { detail: failSet } });
        disk = { ...disk, ...clone(req.patch) };
        return clone(disk);
      }
      return {};
    },
  },
  event: { listen: async () => () => {} },
};

const I = await import(js('i18n.js'));
I.setCatalogs({ en, 'zh-CN': zh });
I.setLanguage('en');
const store = await import(js('store.js'));
const settings = await import(js('screens/settings.js'));
const { S } = store;

const syntheticUrl = 'https://api.example.invalid/tenant/v1';
const savedUrl = 'https://saved.example.invalid/v1';
const errorText = (el) => String(el.innerHTML || '').replace(/<[^>]*>/g, ' ').replace(/\s+/g, ' ').trim();
const messages = () => toasts.map(errorText);
const stateList = () => S.settings?.external_services || [];

function resetDisk(services = []) {
  disk = { external_services: clone(services) };
  S.settings = clone(disk);
  calls.length = 0;
  toasts.length = 0;
  failSet = null;
  failGet = null;
  settings.render();
}

test('a failed add keeps the typed protocol and address, shows the save error, leaves list/disk equal and retries', async () => {
  resetDisk();
  protocolSelect.value = 'ollama';
  urlInput.value = syntheticUrl;
  settings.onChange({ target: protocolSelect });
  settings.onInput({ target: urlInput });
  // An unrelated redraw while typing must not drop the draft either.
  settings.render();
  assert.equal(protocolSelect.value, 'ollama');
  assert.equal(urlInput.value, syntheticUrl);

  failSet = 'Access is denied. (os error 5)';
  await settings.actions['ext-add']({ dataset: {} });
  assert.deepEqual(messages(), ['The settings could not be saved: Access is denied. (os error 5)']);
  assert.ok(!messages().some((m) => /registered/i.test(m)), 'no success is reported on failure');
  assert.deepEqual(disk.external_services, []);
  assert.deepEqual(stateList(), disk.external_services, 'the list and disk agree after a refused save');
  assert.equal(protocolSelect.value, 'ollama', 'the chosen protocol survives a failed save');
  assert.equal(urlInput.value, syntheticUrl, 'the typed address survives a failed save');
  assert.equal(settingsView.innerHTML.includes(syntheticUrl), false, 'the refused entry is not drawn as saved');

  toasts.length = 0;
  failSet = null;
  await settings.actions['ext-add']({ dataset: {} });
  assert.deepEqual(disk.external_services, [{ protocol: 'ollama', baseUrl: syntheticUrl }]);
  assert.deepEqual(stateList(), disk.external_services);
  assert.ok(messages().some((m) => /registered/i.test(m)), 'the retry reports success');
  assert.equal(calls.filter(([cmd]) => cmd === 'settings_set').length, 2);
  assert.equal(urlInput.value, '', 'a successful save clears the form');
  assert.equal(protocolSelect.value, 'openai', 'a successful save resets the form');
});

test('a failed add with a failing readback still settles, keeps the draft and does not reject', async () => {
  resetDisk();
  protocolSelect.value = 'openai';
  urlInput.value = syntheticUrl;
  failSet = 'disk full';
  failGet = 'bridge unavailable';
  await settings.actions['ext-add']({ dataset: {} });
  assert.deepEqual(messages(), ['The settings could not be saved: disk full']);
  assert.deepEqual(disk.external_services, []);
  assert.deepEqual(stateList(), []);
  assert.equal(urlInput.value, syntheticUrl);
  assert.equal(protocolSelect.value, 'openai');

  toasts.length = 0;
  failSet = null;
  failGet = null;
  await settings.actions['ext-add']({ dataset: {} });
  assert.deepEqual(disk.external_services, [{ protocol: 'openai', baseUrl: syntheticUrl }]);
  assert.deepEqual(stateList(), disk.external_services);
  assert.ok(messages().some((m) => /registered/i.test(m)));
});

test('a failed remove keeps the row visibly and on disk, reports the error and succeeds on retry', async () => {
  const saved = [{ protocol: 'openai', baseUrl: savedUrl }];
  resetDisk(saved);
  failSet = 'The mailbox is unavailable';
  await settings.actions['ext-remove']({ dataset: { protocol: 'openai', url: savedUrl } });
  assert.deepEqual(messages(), ['The settings could not be saved: The mailbox is unavailable']);
  assert.ok(!messages().some((m) => /removed/i.test(m)), 'no removal success is reported on failure');
  assert.deepEqual(disk.external_services, saved);
  assert.deepEqual(stateList(), saved);
  assert.ok(settingsView.innerHTML.includes(savedUrl), 'the row stays drawn because it is still registered');

  toasts.length = 0;
  failSet = null;
  await settings.actions['ext-remove']({ dataset: { protocol: 'openai', url: savedUrl } });
  assert.deepEqual(disk.external_services, []);
  assert.deepEqual(stateList(), []);
  assert.ok(messages().some((m) => /removed/i.test(m)));
  assert.equal(settingsView.innerHTML.includes(savedUrl), false);
  assert.equal(calls.filter(([cmd]) => cmd === 'settings_set').length, 2);
});
