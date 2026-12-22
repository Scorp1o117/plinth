// Isolated UI test for the collapsible binding/unbinding note in the Engines custom
// engine description preview. Uses only temporary copies and DOM stubs; no backend,
// configuration, IPC, storage or network is touched.
// Run: node --test tools/test-custom-engine-preview-binding-note.mjs
import assert from 'node:assert/strict';
import { after, test } from 'node:test';
import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const js = path.join(ui, 'js');

globalThis.window = globalThis;
globalThis.addEventListener = () => {};
globalThis.matchMedia = () => ({ matches: true });
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setInterval = () => 1;
globalThis.clearInterval = () => {};
globalThis.setTimeout = () => 1;
globalThis.clearTimeout = () => {};
globalThis.MutationObserver = class { observe() {} disconnect() {} };
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.HTMLDialogElement = class {};

const fakeEl = () => ({
  classList: { add() {}, remove() {}, contains: () => false, toggle() {} },
  style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0, id: '',
  append() {}, remove() {}, animate: () => ({ finished: Promise.resolve(), cancel() {} }),
  addEventListener() {}, setAttribute() {}, getAttribute: () => null, removeAttribute() {},
  querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
  focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {},
});

const dlg = {
  id: 'dlg-custom-engine', open: false, innerHTML: '', dataset: {}, isConnected: true,
  get textContent() { return this.innerHTML.replace(/<[^>]*>/g, ' ').trim(); },
  querySelector: () => null, querySelectorAll: () => [],
  addEventListener() {}, getAnimations: () => [],
  showModal() { this.open = true; },
  close() { this.open = false; for (const fn of docListeners.close || []) fn({ target: this }); },
  focus() {},
};

const focusNode = (id) => ({
  id, innerHTML: '', value: '', attrs: {}, focused: false, style: { setProperty() {} },
  setAttribute(k, v) { this.attrs[k] = String(v); },
  getAttribute(k) { return this.attrs[k] ?? null; },
  removeAttribute(k) { delete this.attrs[k]; },
  focus() { this.focused = true; this.ownerDocument.activeElement = this; },
  click() { this.clicks = (this.clicks || 0) + 1; },
  classList: { add() {}, remove() {}, contains: () => false },
  querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
  append() {}, remove() {}, addEventListener() {}, animate: () => ({ finished: Promise.resolve(), cancel() {} }),
});

const nodes = new Map();
for (const id of ['custom-engine-description', 'custom-engine-format', 'custom-engine-result', 'custom-engine-go', 'custom-engine-file', 'custom-engine-stage', 'custom-engine-stage-go', 'custom-engine-stage-notice']) {
  nodes.set(id, focusNode(id));
}
const docListeners = {};
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } }, hidden: false, activeElement: { id: '' },
  addEventListener: (type, fn) => { (docListeners[type] ||= []).push(fn); },
  querySelector: (s) => {
    if (s === '#dlg-custom-engine') return dlg;
    if (s.startsWith('#')) {
      const id = s.slice(1);
      if (!nodes.has(id)) nodes.set(id, focusNode(id));
      return nodes.get(id);
    }
    return fakeEl();
  },
  querySelectorAll: () => [], createElement: () => fakeEl(), body: fakeEl(), getElementById: () => null,
};
for (const n of nodes.values()) n.ownerDocument = globalThis.document;
globalThis.location = { hash: '#/engines' };

const calls = [];
globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, arg) => {
      calls.push({ cmd, req: arg?.req });
      throw new Error('the binding note must not invoke the backend');
    },
  },
  event: { listen: async () => () => {} },
};

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-custom-binding-note-'));
cpSync(js, dir, { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
after(() => rmSync(dir, { recursive: true, force: true }));
const file = (n) => new URL(`file:///${path.join(dir, n).replace(/\\/g, '/')}`);
const i18n = await import(file('i18n.js'));
const custom = await import(file('custom-engine-preview.js'));
const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));
i18n.setCatalogs({ 'zh-CN': zh, en });

const TITLE = 'engines.custom_binding_note_title';
const BODY = 'engines.custom_binding_note_body';
const open = (lang) => {
  i18n.setLanguage(lang);
  custom.actions['custom-engine-cancel']();
  custom.actions['custom-engine-open']();
  return dlg.innerHTML;
};

test('custom engine preview renders one collapsed bilingual binding/unbinding note', () => {
  for (const [lang, cat] of [['en', en], ['zh-CN', zh]]) {
    assert.equal(typeof cat[TITLE], 'string', `${lang} title`);
    assert.equal(typeof cat[BODY], 'string', `${lang} body`);
    assert.ok(cat[TITLE].trim() && cat[BODY].trim(), `${lang} non-empty`);
    calls.length = 0;
    const html = open(lang);
    const blocks = html.match(/<details(?:\s[^>]*)?>[\s\S]*?<\/details>/g) || [];
    assert.equal(blocks.length, 1, `${lang} one details block inside the preview dialog`);
    const block = blocks[0];
    assert.ok(!/<details[^>]*\bopen\b/.test(block), `${lang} note starts collapsed`);
    assert.ok(block.includes(`<summary class="t-meta">${cat[TITLE]}</summary>`), `${lang} title`);
    assert.ok(block.includes(`<p class="t-meta">${cat[BODY]}</p>`), `${lang} body`);
    assert.ok(!/<button\b|data-action=|role="button"/i.test(block), `${lang} note adds no controls`);
    assert.equal(calls.length, 0, `${lang} opening the note makes no backend call`);
  }
  assert.notEqual(en[TITLE], zh[TITLE]);
  assert.notEqual(en[BODY], zh[BODY]);
  assert.deepEqual(Object.keys(en).filter((k) => k.startsWith('engines.custom_binding_note_')).sort(), [BODY, TITLE]);
  assert.deepEqual(Object.keys(zh).filter((k) => k.startsWith('engines.custom_binding_note_')).sort(), [BODY, TITLE]);
});

test('binding note states the required boundaries without inferring binding, source or verification', () => {
  for (const phrase of [
    'cannot prove the source of an existing binding',
    'whether this package is bound or verified',
    'Unbinding clears only the local reference for this package in the current profile',
    'keeps the public package, original files, and other bindings',
    'Starting needs separate authorization',
    'unbinding is not uninstalling',
  ]) assert.ok(en[BODY].includes(phrase), `English note missing: ${phrase}`);
  assert.equal(zh[BODY],
    '本次预览无法确认已有绑定的来源，也无法判断该包是否已绑定、是否通过验证。'
    + '解除绑定只会清除当前配置中该包的本地引用，保留公开包、原文件和其他绑定。'
    + '启动需要单独授权。解除绑定不会卸载引擎。');
  for (const phrase of [
    '无法确认已有绑定的来源',
    '是否已绑定、是否通过验证',
    '解除绑定只会清除当前配置中该包的本地引用',
    '保留公开包、原文件和其他绑定',
    '启动需要单独授权',
    '解除绑定不会卸载引擎',
  ]) assert.ok(zh[BODY].includes(phrase), `Chinese note missing: ${phrase}`);

  const preview = readFileSync(path.join(js, 'custom-engine-preview.js'), 'utf8');
  assert.equal((preview.match(/<details>/g) || []).length, 1);
  assert.deepEqual([...new Set([...preview.matchAll(/\bapi\.([A-Za-z_][A-Za-z0-9_]*)\(/g)].map((m) => m[1]))],
    ['enginePreviewDescription']);
  assert.ok(!/localStorage|sessionStorage|indexedDB|document\.cookie|fetch\s*\(|WebSocket|XMLHttpRequest|sendBeacon/.test(preview));
  assert.ok(!/engine_start|engine_install|authorize|authorization|launch|start_instance|engineUseFound/.test(preview));
});
