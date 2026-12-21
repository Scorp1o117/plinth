// The Engines-page custom engine description preview: explicit entry, read-only preview via the
// stubbed Tauri bridge, format choice, declaration/unknown/slots/fixed-count display, bilingual
// text, cancel, stale-result clearing on input/format changes, size limit and sanitized errors.
// Run: node --test tools/test-custom-engine-preview.mjs
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, writeFileSync, cpSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const js = path.join(ui, 'js');

const timers = [];
globalThis.window = globalThis;
globalThis.addEventListener = () => {};
globalThis.matchMedia = () => ({ matches: true });
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setInterval = () => 1;
globalThis.clearInterval = () => {};
globalThis.setTimeout = (fn, ms) => { const id = timers.length + 1; timers.push({ id, fn, ms }); return id; };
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
  getBoundingClientRect: () => ({ height: 0 }),
});
const viewEl = { innerHTML: '', textContent: '', querySelector: () => null, querySelectorAll: () => [], contains: () => false, animate: () => ({ finished: Promise.resolve(), cancel() {} }) };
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
for (const id of ['custom-engine-description', 'custom-engine-format', 'custom-engine-result', 'custom-engine-go', 'custom-engine-file']) {
  const n = focusNode(id);
  n.ownerDocument = null;
  nodes.set(id, n);
}
const docListeners = {};
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } }, hidden: false, activeElement: { id: '' },
  addEventListener: (type, fn) => { (docListeners[type] ||= []).push(fn); },
  querySelector: (s) => {
    if (s === '#dlg-custom-engine') return dlg;
    if (s.startsWith('[data-view=')) return viewEl;
    if (s.startsWith('#')) {
      const id = s.slice(1);
      if (!nodes.has(id)) {
        const n = focusNode(id);
        n.ownerDocument = globalThis.document;
        nodes.set(id, n);
      }
      return nodes.get(id);
    }
    return fakeEl();
  },
  querySelectorAll: () => [], createElement: () => fakeEl(), body: fakeEl(), getElementById: () => null,
};
globalThis.location = { hash: '#/engines' };
for (const n of nodes.values()) n.ownerDocument = globalThis.document;

const calls = [];
let answers = {};
const deferred = () => {
  let resolve, reject;
  const promise = new Promise((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
};
globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, arg) => {
      calls.push({ cmd, req: arg?.req });
      const a = answers[cmd];
      if (a instanceof Error) throw a;
      if (typeof a === 'function') return a(arg?.req);
      if (a === undefined) throw new Error(`no answer for ${cmd}`);
      return a;
    },
  },
  event: { listen: async () => () => {} },
};

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-custom-preview-'));
cpSync(js, dir, { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const file = (n) => new URL(`file:///${path.join(dir, n).replace(/\\/g, '/')}`);
const i18n = await import(file('i18n.js'));
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));
const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
i18n.setCatalogs({ 'zh-CN': zh, en });
const store = await import(file('store.js'));
const hub = await import(file('hub.js'));
const custom = await import(file('custom-engine-preview.js'));
const engines = await import(file(path.join('screens', 'engines.js')));
const { S } = store;
const { H } = hub;

function setup(lang = 'en') {
  i18n.setLanguage(lang);
  i18n.applyStatic(document);
  calls.length = 0;
  answers = {};
  S.official = null;
  S.instance = { state: 'stopped' };
  S.current = null;
  S.engines = [{
    id: 'llama_cpp', name: 'llama.cpp', note: { code: 'engine_note_llama' }, installed: true, size_mb: 0,
    support: { level: 'works', reasons: [] }, install_parts: [], found: [],
  }];
  S.engineScan = { folders: [], env: [] };
  S.foundUse = null;
  S.engineTask = null;
  H.ready = true; H.loading = false; H.benchAsked = true; H.error = null;
  viewEl.innerHTML = '';
  dlg.innerHTML = '';
  dlg.open = false;
  nodes.get('custom-engine-result').innerHTML = '';
  nodes.get('custom-engine-go').attrs = {};
  nodes.get('custom-engine-description').focused = false;
  nodes.get('custom-engine-description').value = '';
  const fileInput = nodes.get('custom-engine-file');
  fileInput.files = [];
  fileInput.value = '';
  fileInput.clicks = 0;
  fileInput.attrs = {};
  document.activeElement = { id: '' };
}

const open = () => engines.actions['custom-engine-open']();
const type = (value) => {
  nodes.get('custom-engine-description').value = value;
  engines.onInput({ target: { id: 'custom-engine-description', value } });
};
const choose = (value) => engines.onChange({ target: { id: 'custom-engine-format', value } });
const resultHtml = () => nodes.get('custom-engine-result').innerHTML;
const reqs = () => calls.filter((c) => c.cmd === 'engine_preview_description');
const tick = () => Promise.resolve();
const settle = async () => { for (let i = 0; i < 6; i++) await Promise.resolve(); };

function fakeFile(value, { name = 'C:\\PRIVATE\\secret.json', size, auto = true } = {}) {
  const data = typeof value === 'string' ? new TextEncoder().encode(value) : value;
  const slices = [];
  const pending = deferred();
  const file = {
    name,
    size: size ?? data.length,
    slice(start, end) {
      const stop = Math.min(end ?? data.length, data.length);
      const part = data.slice(start, stop);
      slices.push({ start, end, bytes: part });
      return { arrayBuffer: () => (auto ? Promise.resolve(part.buffer) : pending.promise) };
    },
    arrayBuffer() { throw new Error('full-file read is not allowed'); },
  };
  return {
    file,
    slices,
    resolve() { pending.resolve(slices[slices.length - 1].bytes.buffer); },
    reject(err) { pending.reject(err); },
  };
}

const pickFile = (entry) => {
  const input = nodes.get('custom-engine-file');
  input.files = [entry.file];
  input.value = 'C:\\fakepath\\secret.json';
  engines.onChange({ target: input });
};

const SAMPLE = '{"schema":1,"contract":"plinth.engine/v1","engine_id":"fixture-preview","executable":"bin/fixture","args":["--model","{model}","--port","{port}"],"formats":["gguf"]}';

test('the Engines page offers the explicit entry, and opening it does no backend work', () => {
  setup('en');
  engines.render();
  assert.ok(viewEl.innerHTML.includes('data-action="custom-engine-open"'), 'custom preview entry is on the Engines page');
  assert.ok(viewEl.innerHTML.includes(i18n.t('engines.custom_preview_entry')));
  assert.equal(typeof engines.actions['custom-engine-open'], 'function');
  assert.equal(typeof engines.actions['custom-engine-preview'], 'function');
  assert.equal(typeof engines.actions['custom-engine-cancel'], 'function');
  assert.equal(typeof engines.actions['custom-engine-pick'], 'function');
  assert.equal(typeof engines.onChange, 'function');
  open();
  assert.equal(calls.length, 0, 'opening the dialog calls nothing');
  assert.equal(dlg.open, true);
  assert.ok(dlg.innerHTML.includes('id="custom-engine-description"'));
  assert.ok(dlg.innerHTML.includes('id="custom-engine-format"'));
  assert.ok(dlg.innerHTML.includes(i18n.t('engines.custom_preview_title')));
  assert.ok(dlg.innerHTML.includes(i18n.t('engines.custom_preview_intro')));
  assert.ok(dlg.innerHTML.includes(i18n.t('common.cancel')));
  assert.ok(dlg.innerHTML.includes('data-action="custom-engine-cancel"'));
  assert.ok(dlg.innerHTML.includes('data-action="custom-engine-preview"'));
  assert.ok(dlg.innerHTML.includes('id="custom-engine-file"'));
  assert.ok(dlg.innerHTML.includes('type="file"'));
  assert.ok(dlg.innerHTML.includes('hidden accept=".json,application/json"'));
  assert.ok(dlg.innerHTML.includes('data-action="custom-engine-pick"'));
  assert.ok(dlg.innerHTML.includes(i18n.t('engines.custom_preview_choose_file')));
  assert.ok(dlg.innerHTML.includes(i18n.t('engines.custom_preview_file_hint')));
  for (const format of ['gguf', 'strata_pack', 'basalt_pack', 'sherpa_onnx']) {
    assert.ok(dlg.innerHTML.includes(`value="${format}"`), `format option ${format}`);
  }
  assert.equal(nodes.get('custom-engine-description').focused, true);
});

test('preview sends exactly the pasted description and chosen format and shows safe declaration facts', async () => {
  setup('en');
  open();
  const secret = 'PRIVATE-SECRET-IN-RESULT';
  answers.engine_preview_description = {
    format: 'basalt_pack', declared: true, support: 'unknown', unknown: true,
    trust: 'external', loadable: false, slots: ['model', 'port', 'loopback'], fixed_args: 3,
    authorized: false, executed: false, args: [secret], engine_id: secret, executable: secret,
  };
  type(SAMPLE);
  choose('basalt_pack');
  await engines.actions['custom-engine-preview']();
  assert.deepEqual(reqs(), [{
    cmd: 'engine_preview_description',
    req: { description: SAMPLE, format: 'basalt_pack' },
  }]);
  const html = resultHtml();
  assert.ok(html.includes(i18n.t('engines.custom_preview_result')));
  assert.ok(html.includes(i18n.t('engines.custom_preview_format_basalt_pack')));
  assert.ok(html.includes(i18n.t('engines.custom_preview_declared_yes')));
  assert.ok(html.includes(i18n.t('engines.custom_preview_support_unknown')));
  for (const slot of ['model', 'port', 'loopback']) assert.ok(html.includes(`<code>${slot}</code>`));
  assert.ok(html.includes('>3<'));
  assert.ok(html.includes(i18n.t('engines.custom_preview_readonly_note')));
  assert.ok(!html.includes(secret), 'extra backend fields are not displayed');
  assert.ok(!html.includes('--model') && !html.includes('bin/fixture'));
  assert.equal(dlg.open, true);
});

test('an unlisted format is still a successful unknown preview with its own declaration', async () => {
  setup('en');
  open();
  answers.engine_preview_description = {
    format: 'sherpa_onnx', declared: false, support: 'unknown', unknown: true,
    slots: ['model', 'port'], fixed_args: 2,
  };
  type(SAMPLE);
  choose('sherpa_onnx');
  await engines.actions['custom-engine-preview']();
  assert.deepEqual(reqs()[0].req, { description: SAMPLE, format: 'sherpa_onnx' });
  const html = resultHtml();
  assert.ok(html.includes(i18n.t('engines.custom_preview_format_sherpa_onnx')));
  assert.ok(html.includes(i18n.t('engines.custom_preview_declared_no')));
  assert.ok(html.includes(i18n.t('engines.custom_preview_support_unknown')));
  assert.ok(html.includes('<code>model</code>') && html.includes('<code>port</code>'));
  assert.ok(html.includes('>2<'));
});

test('input and format changes clear the old result, and a late response cannot repaint it', async () => {
  setup('en');
  open();
  const pending = deferred();
  answers.engine_preview_description = () => pending.promise;
  type(SAMPLE);
  const running = engines.actions['custom-engine-preview']();
  await tick();
  assert.equal(reqs().length, 1);
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_checking')));
  assert.equal(nodes.get('custom-engine-go').getAttribute('aria-disabled'), 'true');

  type(SAMPLE.replace('fixture-preview', 'changed-preview'));
  assert.equal(resultHtml(), '', 'editing the description clears the in-flight result');
  assert.equal(nodes.get('custom-engine-go').getAttribute('aria-disabled'), null);
  pending.resolve({ format: 'gguf', declared: true, support: 'unknown', unknown: true, slots: ['model', 'port'], fixed_args: 2 });
  await running;
  assert.equal(resultHtml(), '', 'a stale response is ignored after input changed');
  await tick();
  assert.equal(resultHtml(), '');
  assert.equal(reqs().length, 1);

  answers.engine_preview_description = () => ({ format: 'gguf', declared: false, support: 'unknown', unknown: true, slots: ['model', 'port'], fixed_args: 2 });
  await engines.actions['custom-engine-preview']();
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_declared_no')));
  assert.equal(reqs().length, 2);
  assert.ok(reqs()[1].req.description.includes('changed-preview'));

  choose('strata_pack');
  assert.equal(resultHtml(), '', 'changing the format clears the old result');
  assert.equal(reqs().length, 2, 'changing the format alone does not call the backend');
  await engines.actions['custom-engine-preview']();
  assert.equal(reqs()[2].req.format, 'strata_pack');
});

test('cancelling closes the dialog, clears state and ignores a pending response', async () => {
  setup('en');
  open();
  const pending = deferred();
  answers.engine_preview_description = () => pending.promise;
  type(SAMPLE);
  const running = engines.actions['custom-engine-preview']();
  await tick();
  engines.actions['custom-engine-cancel']();
  assert.equal(dlg.open, false);
  assert.equal(resultHtml(), '');
  pending.resolve({ format: 'gguf', declared: true, support: 'unknown', unknown: true, slots: ['model', 'port'], fixed_args: 2 });
  await running;
  await tick();
  assert.equal(resultHtml(), '');
  open();
  assert.ok(dlg.innerHTML.includes('<textarea'));
  assert.ok(!dlg.innerHTML.includes(SAMPLE), 'a fresh open starts with an empty description');
});

test('empty, oversized and multibyte-limited inputs are rejected locally with sanitized messages', async () => {
  setup('en');
  open();
  await engines.actions['custom-engine-preview']();
  assert.equal(reqs().length, 0);
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_missing')));

  const tooMany = '中'.repeat(5462); // 3 bytes each = 16,386 UTF-8 bytes
  assert.ok(new TextEncoder().encode(tooMany).length > custom.MAX_DESCRIPTION_BYTES);
  type(tooMany);
  await engines.actions['custom-engine-preview']();
  assert.equal(reqs().length, 0);
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_too_large')));

  const exact = SAMPLE + ' '.repeat(custom.MAX_DESCRIPTION_BYTES - new TextEncoder().encode(SAMPLE).length);
  assert.equal(new TextEncoder().encode(exact).length, custom.MAX_DESCRIPTION_BYTES);
  answers.engine_preview_description = () => ({ format: 'gguf', declared: true, support: 'unknown', unknown: true, slots: ['model', 'port'], fixed_args: 2 });
  type(exact);
  await engines.actions['custom-engine-preview']();
  assert.equal(reqs().length, 1);
  assert.equal(reqs()[0].req.description.length, exact.length);
});

test('backend errors map to static messages and never display raw diagnostics or input', async () => {
  setup('en');
  open();
  type(SAMPLE);
  answers.engine_preview_description = new Error('PRIVATE-DIAGNOSTIC bin/secret --api-key');
  await engines.actions['custom-engine-preview']();
  let html = resultHtml();
  assert.ok(html.includes(i18n.t('engines.custom_preview_invalid')));
  assert.ok(!html.includes('PRIVATE-DIAGNOSTIC') && !html.includes('bin/secret') && !html.includes('--api-key'));
  assert.equal(nodes.get('custom-engine-result').getAttribute('role'), 'alert');

  for (const [token, key] of [
    ['custom_engine_description_too_large', 'engines.custom_preview_too_large'],
    ['custom_engine_description_invalid_format', 'engines.custom_preview_invalid_format'],
  ]) {
    answers.engine_preview_description = new Error(token);
    await engines.actions['custom-engine-preview']();
    assert.ok(resultHtml().includes(i18n.t(key)), token);
    assert.ok(!resultHtml().includes(token), 'raw error token is not displayed');
  }
  answers.engine_preview_description = () => null;
  await engines.actions['custom-engine-preview']();
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_invalid')));
});

test('choosing a local PEC file reads only the bounded slice and fills the paste field without echoing its name or path', async () => {
  setup('en');
  open();
  assert.ok(dlg.innerHTML.includes('id="custom-engine-file"'));
  assert.ok(dlg.innerHTML.includes('type="file"'));
  assert.ok(dlg.innerHTML.includes('hidden accept=".json,application/json"'));
  assert.ok(dlg.innerHTML.includes('data-action="custom-engine-pick"'));
  assert.ok(dlg.innerHTML.includes(i18n.t('engines.custom_preview_choose_file')));
  assert.ok(dlg.innerHTML.includes(i18n.t('engines.custom_preview_file_hint')));
  engines.actions['custom-engine-pick']();
  assert.equal(nodes.get('custom-engine-file').clicks, 1, 'the picker button explicitly clicks the hidden browser file input');
  assert.equal(calls.length, 0, 'opening the browser picker calls no IPC');
  const picked = fakeFile(SAMPLE, { name: 'C:\\PRIVATE\\secret-pec.json' });
  pickFile(picked);
  assert.equal(nodes.get('custom-engine-file').value, '', 'the input value resets so the same file can be chosen again');
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_reading_file')));
  assert.equal(nodes.get('custom-engine-description').value, '');
  assert.equal(nodes.get('custom-engine-go').getAttribute('aria-disabled'), 'true');
  await settle();
  assert.deepEqual(picked.slices.map((s) => [s.start, s.end]), [[0, custom.MAX_DESCRIPTION_BYTES + 1]]);
  assert.equal(nodes.get('custom-engine-description').value, SAMPLE);
  assert.equal(resultHtml(), '');
  assert.equal(nodes.get('custom-engine-description').focused, true);
  assert.ok(!dlg.innerHTML.includes('PRIVATE') && !resultHtml().includes('PRIVATE'), 'the chosen file name and path are not rendered');
  assert.equal(calls.length, 0, 'loading the file does not call the backend by itself');
  answers.engine_preview_description = { format: 'gguf', declared: true, support: 'unknown', unknown: true, slots: ['model', 'port'], fixed_args: 2 };
  await engines.actions['custom-engine-preview']();
  assert.deepEqual(reqs(), [{ cmd: 'engine_preview_description', req: { description: SAMPLE, format: 'gguf' } }]);
  assert.ok(!resultHtml().includes('PRIVATE'));
});

test('chosen files are capped at 16KiB+1 bytes, strict UTF-8, with no full-file read', async () => {
  setup('en');
  open();
  const tooLarge = fakeFile('a'.repeat(custom.MAX_DESCRIPTION_BYTES + 1), { name: 'C:\\PRIVATE\\large.json' });
  pickFile(tooLarge);
  await settle();
  assert.deepEqual(tooLarge.slices.map((s) => [s.start, s.end]), [[0, custom.MAX_DESCRIPTION_BYTES + 1]]);
  assert.equal(tooLarge.slices[0].bytes.length, custom.MAX_DESCRIPTION_BYTES + 1);
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_file_too_large')));
  assert.ok(!resultHtml().includes('PRIVATE') && !resultHtml().includes('large.json'));
  assert.equal(nodes.get('custom-engine-description').value, '');
  assert.equal(nodes.get('custom-engine-result').getAttribute('role'), 'alert');
  assert.equal(calls.length, 0);

  const exact = SAMPLE + ' '.repeat(custom.MAX_DESCRIPTION_BYTES - new TextEncoder().encode(SAMPLE).length);
  assert.equal(new TextEncoder().encode(exact).length, custom.MAX_DESCRIPTION_BYTES);
  const exactFile = fakeFile(exact);
  pickFile(exactFile);
  await settle();
  assert.deepEqual(exactFile.slices.map((s) => [s.start, s.end]), [[0, custom.MAX_DESCRIPTION_BYTES + 1]]);
  assert.equal(nodes.get('custom-engine-description').value, exact);
  assert.equal(resultHtml(), '');

  const invalidUtf8 = fakeFile(new Uint8Array([0x7b, 0xff, 0xfe, 0x7d]), { name: 'C:\\PRIVATE\\bad-utf8.json' });
  pickFile(invalidUtf8);
  await settle();
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_file_invalid_utf8')));
  assert.ok(!resultHtml().includes('PRIVATE') && !resultHtml().includes('bad-utf8'));
  assert.equal(nodes.get('custom-engine-description').value, '');
  assert.equal(calls.length, 0);

  const unicode = SAMPLE.replace('bin/fixture', 'bin/引擎-é');
  const unicodeFile = fakeFile(unicode);
  pickFile(unicodeFile);
  await settle();
  assert.equal(nodes.get('custom-engine-description').value, unicode);
  assert.equal(resultHtml(), '');

  const throwing = fakeFile('ignored');
  throwing.file.slice = () => { throw new Error('PRIVATE slice error'); };
  pickFile(throwing);
  await settle();
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_file_read_failed')));
  assert.ok(!resultHtml().includes('PRIVATE') && !resultHtml().includes('slice error'));
  const noSlice = { file: { name: 'C:\\PRIVATE\\missing-slice.json' } };
  pickFile(noSlice);
  await settle();
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_file_read_failed')));
  assert.ok(!resultHtml().includes('PRIVATE'));
});

test('cancelling the picker keeps the old preview, while read failure clears it with a static message', async () => {
  setup('en');
  open();
  answers.engine_preview_description = { format: 'gguf', declared: true, support: 'unknown', unknown: true, slots: ['model', 'port'], fixed_args: 2 };
  type(SAMPLE);
  await engines.actions['custom-engine-preview']();
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_declared_yes')));
  const input = nodes.get('custom-engine-file');
  input.files = [];
  input.value = 'C:\\fakepath\\old.json';
  engines.onChange({ target: input });
  await settle();
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_declared_yes')), 'cancelling the picker does not clear the current preview');
  assert.equal(nodes.get('custom-engine-description').value, SAMPLE);
  assert.equal(input.value, '');
  assert.equal(reqs().length, 1);

  const failed = fakeFile('ignored', { auto: false, name: 'C:\\PRIVATE\\unreadable.json' });
  pickFile(failed);
  assert.equal(resultHtml().includes(i18n.t('engines.custom_preview_declared_yes')), false, 'a new selection clears the old result immediately');
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_reading_file')));
  failed.reject(new Error('PRIVATE read error at C:\\PRIVATE\\unreadable.json'));
  await settle();
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_file_read_failed')));
  assert.ok(!resultHtml().includes('PRIVATE') && !resultHtml().includes('unreadable'));
  assert.equal(nodes.get('custom-engine-description').value, '');
  assert.equal(nodes.get('custom-engine-go').getAttribute('aria-disabled'), null);
  assert.equal(reqs().length, 1);
});

test('reselecting, editing, cancelling or reopening ignores late file read callbacks', async () => {
  setup('en');
  open();
  answers.engine_preview_description = { format: 'gguf', declared: true, support: 'unknown', unknown: true, slots: ['model', 'port'], fixed_args: 2 };
  type(SAMPLE);
  await engines.actions['custom-engine-preview']();
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_declared_yes')));
  const before = reqs().length;
  const first = fakeFile('{"first":true}', { auto: false });
  pickFile(first);
  assert.equal(resultHtml().includes(i18n.t('engines.custom_preview_declared_yes')), false, 'selecting a new file clears the old preview result');
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_reading_file')));
  assert.equal(nodes.get('custom-engine-description').value, '');
  await engines.actions['custom-engine-preview']();
  assert.equal(reqs().length, before, 'preview is not sent while the chosen file is still being read');

  const second = fakeFile('{"second":true}', { auto: false });
  pickFile(second);
  first.resolve();
  await settle();
  assert.equal(nodes.get('custom-engine-description').value, '', 'a late first read cannot fill the field after reselecting');
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_reading_file')));
  second.resolve();
  await settle();
  assert.equal(nodes.get('custom-engine-description').value, '{"second":true}');
  assert.equal(resultHtml(), '');
  assert.equal(nodes.get('custom-engine-go').getAttribute('aria-disabled'), null);

  const third = fakeFile('{"third":true}', { auto: false });
  pickFile(third);
  nodes.get('custom-engine-description').value = 'manual';
  type('manual');
  assert.equal(resultHtml(), '');
  third.resolve();
  await settle();
  assert.equal(nodes.get('custom-engine-description').value, 'manual');
  assert.equal(resultHtml(), '');
  answers.engine_preview_description = { format: 'gguf', declared: false, support: 'unknown', unknown: true, slots: ['model', 'port'], fixed_args: 2 };
  await engines.actions['custom-engine-preview']();
  assert.equal(reqs().at(-1).req.description, 'manual', 'a late file read cannot replace the edited text');

  const fourth = fakeFile('{"fourth":true}', { auto: false });
  pickFile(fourth);
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_reading_file')));
  engines.actions['custom-engine-cancel']();
  assert.equal(dlg.open, false);
  fourth.resolve();
  await settle();
  assert.equal(resultHtml(), '');
  open();
  assert.equal(nodes.get('custom-engine-description').value, '');
  assert.equal(resultHtml(), '');
  await engines.actions['custom-engine-preview']();
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_missing')));

  const fifth = fakeFile('{"fifth":true}', { auto: false });
  pickFile(fifth);
  engines.actions['custom-engine-cancel']();
  open();
  const afterReopen = reqs().length;
  fifth.resolve();
  await settle();
  assert.equal(nodes.get('custom-engine-description').value, '');
  assert.equal(resultHtml(), '');
  assert.equal(reqs().length, afterReopen, 'a late read after reopen cannot issue or restore anything');
});

test('a selected file is treated as one description and a whole authoring package is not unwrapped', async () => {
  setup('en');
  open();
  const whole = JSON.stringify({
    id: 'firefly-demo', version: '1.0.0', name: 'Firefly Demo', kind: 'engine', schemaVersion: 1,
    engine: { schema: 1, contract: 'plinth.engine/v1', engine_id: 'firefly-demo', executable: 'bin/firefly', args: ['--model', '{model}', '--port', '{port}'], formats: [] },
  });
  const picked = fakeFile(whole);
  pickFile(picked);
  await settle();
  assert.equal(nodes.get('custom-engine-description').value, whole);
  assert.equal(resultHtml(), '');
  answers.engine_preview_description = new Error('custom_engine_description_invalid');
  await engines.actions['custom-engine-preview']();
  assert.deepEqual(reqs().at(-1).req, { description: whole, format: 'gguf' });
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_invalid')));
  assert.ok(!resultHtml().includes('firefly') && !resultHtml().includes('engine_id'));
});

test('both languages render their own entry, dialog and result labels', async () => {
  for (const lang of ['en', 'zh-CN']) {
    setup(lang);
    engines.render();
    assert.ok(viewEl.innerHTML.includes(i18n.t('engines.custom_preview_entry')), lang);
    open();
    assert.ok(dlg.innerHTML.includes(i18n.t('engines.custom_preview_title')), lang);
    assert.ok(dlg.innerHTML.includes(i18n.t('engines.custom_preview_description_label')), lang);
    assert.ok(dlg.innerHTML.includes(i18n.t('engines.custom_preview_choose_file')), lang);
    assert.ok(dlg.innerHTML.includes(i18n.t('engines.custom_preview_file_hint')), lang);
    assert.ok(dlg.innerHTML.includes(i18n.t('common.cancel')), lang);
    answers.engine_preview_description = { format: 'gguf', declared: true, support: 'unknown', unknown: true, slots: ['model', 'port'], fixed_args: 2 };
    type(SAMPLE);
    await engines.actions['custom-engine-preview']();
    assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_declared_yes')), lang);
    assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_support_unknown')), lang);
    assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_fixed_args')), lang);
    const big = fakeFile('x'.repeat(custom.MAX_DESCRIPTION_BYTES + 1));
    pickFile(big);
    assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_reading_file')), lang);
    await settle();
    assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_file_too_large')), lang);
  }
});

test('the preview key set exists in both catalogs, and the route is wired through the isolated modules only', () => {
  const keys = Object.keys(en).filter((k) => k.startsWith('engines.custom_preview_')).sort();
  assert.equal(keys.length, 35);
  assert.deepEqual(keys, Object.keys(zh).filter((k) => k.startsWith('engines.custom_preview_')).sort());
  for (const k of keys) assert.ok(zh[k], k);
  const read = (p) => readFileSync(path.join(here, '..', p), 'utf8');
  const api = read('ui/js/api.js');
  const mockCmds = read('src/cmds.rs');
  const mockLib = read('src/lib.rs');
  const realCmds = read('src/real/cmds.rs');
  const realMod = read('src/real/mod.rs');
  const moduleSrc = read('src/custom_engine_preview.rs');
  assert.ok(api.includes("call('engine_preview_description'"));
  assert.ok(mockCmds.includes('pub fn engine_preview_description('));
  assert.ok(realCmds.includes('pub fn engine_preview_description('));
  assert.ok(mockLib.includes('cmds::engine_preview_description,'));
  assert.ok(realMod.includes('cmds::engine_preview_description,'));
  assert.match(moduleSrc, /Description::import/);
  assert.match(moduleSrc, /\.preview\(format, None\)/);
  assert.ok(!/std::fs|std::net|reqwest|tokio::/.test(moduleSrc), 'the preview bridge has no file, network or task surface');
  const previewUi = read('ui/js/custom-engine-preview.js');
  assert.ok(previewUi.includes('type="file"'));
  assert.ok(previewUi.includes('accept=".json,application/json"'));
  assert.ok(previewUi.includes('file.slice(0, MAX_DESCRIPTION_BYTES + 1)'));
  assert.ok(previewUi.includes("new TextDecoder('utf-8', { fatal: true })"));
  assert.ok(!/pick_folder|pick_ple_file|pickOfficialPackage|showOpenFilePicker/.test(previewUi), 'no native file picker or IPC file permission was added');
  const chat = read('ui/js/screens/chat.js');
  assert.ok(!chat.includes('custom-engine-preview') && !chat.includes('engine_preview_description'), 'the 530 chat screen stays separate');
});
