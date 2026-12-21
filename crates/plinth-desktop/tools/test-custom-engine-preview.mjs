// The Engines-page custom engine description preview: explicit entry, read-only preview via the
// stubbed Tauri bridge, format choice, declaration/unknown/slots/fixed-count display, bilingual
// text, cancel, stale-result clearing on input/format changes, size limit and sanitized errors.
// Also covers keeping successfully previewed descriptions in page-session memory only, safe list
// summaries, revalidation on reopen, remove/clear, the memory bound and reload clearing.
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
for (const id of ['custom-engine-description', 'custom-engine-format', 'custom-engine-result', 'custom-engine-go', 'custom-engine-file', 'custom-engine-stage', 'custom-engine-stage-go', 'custom-engine-stage-notice']) {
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
  engines.actions['custom-engine-cancel']();
  engines.actions['custom-engine-stage-clear']();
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
  nodes.get('custom-engine-stage').innerHTML = '';
  nodes.get('custom-engine-stage-go').attrs = {};
  nodes.get('custom-engine-stage-notice').innerHTML = '';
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
const summary = (overrides = {}) => ({
  format: 'gguf', declared: true, support: 'unknown', unknown: true,
  trust: 'external', loadable: false, slots: ['model', 'port'], fixed_args: 2,
  authorized: false, executed: false, ...overrides,
});
const stageHtml = () => nodes.get('custom-engine-stage').innerHTML;
const stageNotice = () => nodes.get('custom-engine-stage-notice').innerHTML;
const stageIds = () => [...stageHtml().matchAll(/data-action="custom-engine-stage-open" data-stage-id="(\d+)"/g)].map((m) => Number(m[1]));
const openStage = (id) => engines.actions['custom-engine-stage-open']({ dataset: { stageId: String(id) } });
const removeStage = (id) => engines.actions['custom-engine-stage-remove']({ dataset: { stageId: String(id) } });
const clearStage = () => engines.actions['custom-engine-stage-clear']();
const stageAction = () => engines.actions['custom-engine-stage']();
async function previewAndStage(description, format = 'gguf', answer = summary({ format })) {
  open();
  answers.engine_preview_description = answer;
  type(description);
  if (format !== 'gguf') choose(format);
  await engines.actions['custom-engine-preview']();
  stageAction();
  return stageIds().at(-1);
}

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

test('staging requires an explicit successful preview and shows only safe session-only facts', async () => {
  setup('en');
  engines.render();
  assert.ok(viewEl.innerHTML.includes(i18n.t('engines.custom_stage_title')));
  assert.ok(viewEl.innerHTML.includes(i18n.t('engines.custom_stage_note')));
  assert.ok(viewEl.innerHTML.includes(i18n.t('engines.custom_stage_empty')));
  assert.ok(viewEl.innerHTML.includes(i18n.t('engines.custom_stage_clear')));
  assert.ok(viewEl.innerHTML.includes('id="custom-engine-stage"'));
  for (const action of ['custom-engine-stage', 'custom-engine-stage-open', 'custom-engine-stage-remove', 'custom-engine-stage-clear']) {
    assert.equal(typeof engines.actions[action], 'function', action);
  }
  open();
  assert.ok(dlg.innerHTML.includes(i18n.t('engines.custom_preview_stage_note')));
  assert.ok(dlg.innerHTML.includes('data-action="custom-engine-stage"'));
  assert.equal(nodes.get('custom-engine-stage-go').getAttribute('aria-disabled'), 'true');
  type(SAMPLE);
  stageAction();
  assert.deepEqual(stageIds(), []);
  assert.equal(stageHtml(), '');
  assert.equal(calls.length, 0);
  answers.engine_preview_description = new Error('PRIVATE-DIAGNOSTIC');
  await engines.actions['custom-engine-preview']();
  assert.equal(nodes.get('custom-engine-stage-go').getAttribute('aria-disabled'), 'true');
  stageAction();
  assert.deepEqual(stageIds(), []);
  const secret = 'PRIVATE-SECRET-IN-STAGE';
  answers.engine_preview_description = summary({ args: [secret], engine_id: secret, executable: secret });
  await engines.actions['custom-engine-preview']();
  assert.equal(nodes.get('custom-engine-stage-go').getAttribute('aria-disabled'), null);
  const callsBeforeStage = calls.length;
  stageAction();
  assert.equal(calls.length, callsBeforeStage, 'staging itself sends nothing');
  const ids = stageIds();
  assert.equal(ids.length, 1);
  const panel = stageHtml();
  assert.ok(panel.includes(i18n.t('engines.custom_stage_entry', { n: ids[0] })));
  assert.ok(panel.includes(i18n.t('engines.custom_preview_format_gguf')));
  assert.ok(panel.includes(i18n.t('engines.custom_preview_declared_yes')));
  assert.ok(panel.includes(i18n.t('engines.custom_preview_support_unknown')));
  assert.ok(panel.includes('<code>model</code>') && panel.includes('<code>port</code>'));
  assert.ok(panel.includes('>2<'));
  assert.ok(panel.includes(i18n.t('engines.custom_stage_open')));
  assert.ok(panel.includes(i18n.t('engines.custom_stage_remove')));
  assert.ok(panel.includes(i18n.t('engines.custom_stage_note')));
  assert.ok(panel.includes(i18n.t('engines.custom_stage_clear')));
  assert.ok(panel.includes(i18n.t('engines.custom_stage_count', { n: 1, max: custom.MAX_STAGED_ENTRIES })));
  for (const raw of [SAMPLE, secret, 'fixture-preview', 'bin/fixture', '--model', '{model}', '--port']) {
    assert.ok(!panel.includes(raw), `staged list must not contain raw input fragment: ${raw}`);
  }
  assert.equal(stageNotice(), i18n.t('engines.custom_stage_saved'));
  engines.render();
  assert.ok(viewEl.innerHTML.includes(i18n.t('engines.custom_stage_entry', { n: ids[0] })));
  assert.ok(!viewEl.innerHTML.includes(SAMPLE) && !viewEl.innerHTML.includes(secret));
  assert.equal(nodes.get('custom-engine-stage-go').getAttribute('aria-disabled'), 'true');
  stageAction();
  assert.deepEqual(stageIds(), ids, 'an already staged exact description is not duplicated or overwritten');
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_declared_yes')), 'the current preview remains visible after staging');
});

test('editing, changing format or cancelling clears stage eligibility but keeps already staged previews', async () => {
  setup('en');
  const id = await previewAndStage(SAMPLE);
  assert.deepEqual(stageIds(), [id]);
  assert.equal(nodes.get('custom-engine-stage-go').getAttribute('aria-disabled'), 'true');
  type(SAMPLE.replace('bin/fixture', 'bin/edited'));
  assert.equal(nodes.get('custom-engine-stage-go').getAttribute('aria-disabled'), 'true');
  assert.equal(stageNotice(), '');
  assert.equal(resultHtml(), '');
  stageAction();
  assert.deepEqual(stageIds(), [id], 'editing alone cannot stage the previous preview');
  assert.ok(stageHtml().includes(i18n.t('engines.custom_preview_format_gguf')));
  answers.engine_preview_description = summary({ declared: false });
  await engines.actions['custom-engine-preview']();
  assert.equal(nodes.get('custom-engine-stage-go').getAttribute('aria-disabled'), null);
  choose('strata_pack');
  assert.equal(nodes.get('custom-engine-stage-go').getAttribute('aria-disabled'), 'true');
  assert.equal(resultHtml(), '');
  engines.actions['custom-engine-cancel']();
  assert.equal(dlg.open, false);
  assert.deepEqual(stageIds(), [id], 'cancel keeps the staged session list');
  open();
  assert.ok(!dlg.innerHTML.includes(SAMPLE));
  assert.equal(nodes.get('custom-engine-stage-go').getAttribute('aria-disabled'), 'true');
  assert.equal(stageNotice(), '');
  engines.actions['custom-engine-cancel']();
  assert.deepEqual(stageIds(), [id]);
});

test('two descriptions with the same engine_id are staged separately and never overwrite each other', async () => {
  setup('en');
  const DESC_B = SAMPLE.replace('bin/fixture', 'bin/fixture-two').replace('--port', '--listen');
  assert.equal(JSON.parse(SAMPLE).engine_id, JSON.parse(DESC_B).engine_id);
  answers.engine_preview_description = ({ description }) => (
    description === DESC_B
      ? summary({ declared: false, slots: ['model'], fixed_args: 1 })
      : summary({ declared: true, slots: ['model', 'port'], fixed_args: 2 })
  );
  open();
  type(SAMPLE);
  await engines.actions['custom-engine-preview']();
  stageAction();
  const [idA] = stageIds();
  type(DESC_B);
  await engines.actions['custom-engine-preview']();
  stageAction();
  const ids = stageIds();
  assert.equal(ids.length, 2);
  assert.equal(ids[0], idA);
  const idB = ids.find((id) => id !== idA);
  assert.ok(idA !== idB);
  const panel = stageHtml();
  assert.ok(panel.includes(i18n.t('engines.custom_stage_entry', { n: idA })));
  assert.ok(panel.includes(i18n.t('engines.custom_stage_entry', { n: idB })));
  assert.ok(panel.includes(i18n.t('engines.custom_preview_declared_yes')));
  assert.ok(panel.includes(i18n.t('engines.custom_preview_declared_no')));
  assert.ok(!panel.includes(SAMPLE) && !panel.includes(DESC_B) && !panel.includes('fixture-preview'));
  assert.deepEqual(reqs().map((c) => c.req), [
    { description: SAMPLE, format: 'gguf' },
    { description: DESC_B, format: 'gguf' },
  ]);
  const before = reqs().length;
  await openStage(idA);
  assert.equal(reqs().length, before + 1);
  assert.deepEqual(reqs().at(-1).req, { description: SAMPLE, format: 'gguf' });
  assert.equal(nodes.get('custom-engine-description').value, SAMPLE);
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_declared_yes')));
  assert.equal(nodes.get('custom-engine-stage-go').getAttribute('aria-disabled'), 'true');
  engines.actions['custom-engine-cancel']();
  await openStage(idB);
  assert.deepEqual(reqs().at(-1).req, { description: DESC_B, format: 'gguf' });
  assert.equal(nodes.get('custom-engine-description').value, DESC_B);
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_declared_no')));
  removeStage(idA);
  assert.deepEqual(stageIds(), [idB]);
  assert.ok(!stageHtml().includes(i18n.t('engines.custom_stage_entry', { n: idA })));
  assert.ok(stageHtml().includes(i18n.t('engines.custom_stage_entry', { n: idB })));
  assert.ok(!stageHtml().includes(DESC_B) && !stageHtml().includes(SAMPLE));
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_declared_no')));
});

test('same-name entries with different formats keep stable ordinal and format labels without leaking content', async () => {
  setup('en');
  const answer = ({ format }) => summary({ format, declared: format === 'gguf', slots: ['model'], fixed_args: 1 });
  answers.engine_preview_description = answer;
  open();
  type(SAMPLE);
  await engines.actions['custom-engine-preview']();
  stageAction();
  const [idA] = stageIds();
  choose('basalt_pack');
  await engines.actions['custom-engine-preview']();
  stageAction();
  const ids = stageIds();
  assert.equal(ids.length, 2);
  const idB = ids.find((id) => id !== idA);
  assert.ok(idA !== idB);
  const panel = stageHtml();
  assert.ok(panel.includes(i18n.t('engines.custom_stage_entry', { n: idA })));
  assert.ok(panel.includes(i18n.t('engines.custom_stage_entry', { n: idB })));
  assert.ok(panel.includes(i18n.t('engines.custom_preview_format_gguf')));
  assert.ok(panel.includes(i18n.t('engines.custom_preview_format_basalt_pack')));
  const rowFor = (id) => panel.split('<div class="row"').find((part) => part.includes(`data-stage-id="${id}"`)) || '';
  assert.ok(rowFor(idA).includes(i18n.t('engines.custom_stage_entry', { n: idA })));
  assert.ok(rowFor(idA).includes(i18n.t('engines.custom_preview_format_gguf')));
  assert.ok(rowFor(idB).includes(i18n.t('engines.custom_stage_entry', { n: idB })));
  assert.ok(rowFor(idB).includes(i18n.t('engines.custom_preview_format_basalt_pack')));
  for (const raw of [SAMPLE, 'fixture-preview', 'bin/fixture', '--model', '{model}', '--port']) {
    assert.ok(!panel.includes(raw), `same-name list must not include raw content: ${raw}`);
  }
  engines.actions['custom-engine-cancel']();
  const before = reqs().length;
  await openStage(idA);
  assert.deepEqual(reqs().at(-1).req, { description: SAMPLE, format: 'gguf' });
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_format_gguf')));
  engines.actions['custom-engine-cancel']();
  await openStage(idB);
  assert.deepEqual(reqs().at(-1).req, { description: SAMPLE, format: 'basalt_pack' });
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_format_basalt_pack')));
  assert.equal(reqs().length, before + 2);
  removeStage(idA);
  assert.deepEqual(stageIds(), [idB]);
  assert.ok(stageHtml().includes(i18n.t('engines.custom_stage_entry', { n: idB })));
  assert.ok(stageHtml().includes(i18n.t('engines.custom_preview_format_basalt_pack')));
  assert.ok(!stageHtml().includes(i18n.t('engines.custom_preview_format_gguf')));
  assert.ok(!stageHtml().includes(SAMPLE));
});

test('reopening a staged entry revalidates it and never reuses the old result while checking or after failure', async () => {
  setup('en');
  const id = await previewAndStage(SAMPLE, 'gguf', summary({ declared: true, slots: ['model', 'port'], fixed_args: 2 }));
  engines.actions['custom-engine-cancel']();
  const fresh = summary({ declared: false, support: 'reported', unknown: false, slots: ['model'], fixed_args: 1 });
  const pending = deferred();
  const callsBefore = reqs().length;
  answers.engine_preview_description = () => pending.promise;
  const running = openStage(id);
  await tick();
  assert.equal(reqs().length, callsBefore + 1);
  assert.deepEqual(reqs().at(-1).req, { description: SAMPLE, format: 'gguf' });
  assert.equal(nodes.get('custom-engine-description').value, SAMPLE);
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_checking')));
  assert.ok(!resultHtml().includes(i18n.t('engines.custom_preview_declared_yes')));
  assert.ok(!resultHtml().includes(i18n.t('engines.custom_preview_declared_no')));
  assert.equal(nodes.get('custom-engine-stage-go').getAttribute('aria-disabled'), 'true');
  pending.resolve(fresh);
  await running;
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_declared_no')));
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_support_other')));
  assert.ok(resultHtml().includes('<code>model</code>') && !resultHtml().includes('<code>port</code>'));
  assert.ok(resultHtml().includes('>1<'));
  assert.ok(!resultHtml().includes(i18n.t('engines.custom_preview_declared_yes')));
  assert.equal(reqs().length, callsBefore + 1);
  assert.ok(stageHtml().includes(i18n.t('engines.custom_preview_declared_no')));
  assert.ok(stageHtml().includes(i18n.t('engines.custom_preview_support_other')));
  assert.ok(stageHtml().includes('<code>model</code>') && !stageHtml().includes('<code>port</code>'));
  engines.actions['custom-engine-cancel']();
  answers.engine_preview_description = new Error('PRIVATE-DIAGNOSTIC');
  await openStage(id);
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_invalid')));
  assert.ok(!resultHtml().includes(i18n.t('engines.custom_preview_declared_no')));
  assert.ok(!resultHtml().includes(i18n.t('engines.custom_preview_declared_yes')));
  assert.equal(nodes.get('custom-engine-stage-go').getAttribute('aria-disabled'), 'true');
  assert.deepEqual(stageIds(), [id], 'a failed revalidation still leaves the staged entry for explicit remove or retry');
  assert.ok(!resultHtml().includes('PRIVATE-DIAGNOSTIC'));
  engines.actions['custom-engine-cancel']();
  answers.engine_preview_description = summary({ declared: true, slots: ['model'], fixed_args: 3 });
  await openStage(id);
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_declared_yes')));
  assert.ok(resultHtml().includes('>3<'));
  assert.equal(nodes.get('custom-engine-description').value, SAMPLE);
});

test('cancelling or editing a pending staged revalidation ignores its late response', async () => {
  setup('en');
  const id = await previewAndStage(SAMPLE);
  engines.actions['custom-engine-cancel']();
  const late = deferred();
  answers.engine_preview_description = () => late.promise;
  const running = openStage(id);
  await tick();
  engines.actions['custom-engine-cancel']();
  assert.equal(dlg.open, false);
  assert.equal(resultHtml(), '');
  late.resolve(summary({ declared: false }));
  await running;
  await tick();
  assert.equal(resultHtml(), '');
  open();
  assert.equal(resultHtml(), '');
  assert.equal(nodes.get('custom-engine-stage-go').getAttribute('aria-disabled'), 'true');
  engines.actions['custom-engine-cancel']();
  const second = deferred();
  answers.engine_preview_description = () => second.promise;
  const rerun = openStage(id);
  await tick();
  const edited = SAMPLE.replace('bin/fixture', 'bin/edited-during-revalidation');
  type(edited);
  assert.equal(resultHtml(), '');
  assert.equal(nodes.get('custom-engine-stage-go').getAttribute('aria-disabled'), 'true');
  second.resolve(summary({ declared: false }));
  await rerun;
  assert.equal(resultHtml(), '');
  assert.equal(nodes.get('custom-engine-description').value, edited);
  assert.deepEqual(stageIds(), [id]);
});

test('switching staged entries while a revalidation is pending ignores the earlier response', async () => {
  setup('en');
  const DESC_B = SAMPLE.replace('bin/fixture', 'bin/other');
  answers.engine_preview_description = summary({ declared: true });
  open();
  type(SAMPLE);
  await engines.actions['custom-engine-preview']();
  stageAction();
  const [idA] = stageIds();
  type(DESC_B);
  await engines.actions['custom-engine-preview']();
  stageAction();
  const idB = stageIds().find((id) => id !== idA);
  engines.actions['custom-engine-cancel']();
  const pendingA = deferred();
  const pendingB = deferred();
  answers.engine_preview_description = ({ description }) => (description === DESC_B ? pendingB.promise : pendingA.promise);
  const runA = openStage(idA);
  await tick();
  assert.equal(nodes.get('custom-engine-description').value, SAMPLE);
  const runB = openStage(idB);
  await tick();
  assert.equal(nodes.get('custom-engine-description').value, DESC_B);
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_checking')));
  pendingA.resolve(summary({ declared: true, slots: ['model', 'port'], fixed_args: 2 }));
  await runA;
  await tick();
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_checking')));
  assert.ok(!resultHtml().includes(i18n.t('engines.custom_preview_declared_yes')));
  assert.equal(nodes.get('custom-engine-description').value, DESC_B);
  pendingB.resolve(summary({ declared: false, slots: ['model'], fixed_args: 1 }));
  await runB;
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_declared_no')));
  assert.ok(!resultHtml().includes(i18n.t('engines.custom_preview_declared_yes')));
  assert.equal(nodes.get('custom-engine-description').value, DESC_B);
  assert.deepEqual(stageIds(), [idA, idB]);
});

test('removing or clearing staged entries drops them and invalidates their pending revalidation', async () => {
  setup('en');
  const DESC_B = SAMPLE.replace('bin/fixture', 'bin/second');
  answers.engine_preview_description = summary();
  open();
  type(SAMPLE);
  await engines.actions['custom-engine-preview']();
  stageAction();
  const [idA] = stageIds();
  type(DESC_B);
  await engines.actions['custom-engine-preview']();
  stageAction();
  const idB = stageIds().find((id) => id !== idA);
  engines.actions['custom-engine-cancel']();
  const pending = deferred();
  answers.engine_preview_description = () => pending.promise;
  const running = openStage(idA);
  await tick();
  assert.equal(nodes.get('custom-engine-description').value, SAMPLE);
  removeStage(idA);
  assert.deepEqual(stageIds(), [idB]);
  assert.equal(resultHtml(), '');
  assert.equal(nodes.get('custom-engine-stage-go').getAttribute('aria-disabled'), 'true');
  pending.resolve(summary({ declared: false }));
  await running;
  await tick();
  assert.equal(resultHtml(), '', 'a late revalidation for a removed entry cannot repaint the dialog');
  engines.actions['custom-engine-cancel']();
  answers.engine_preview_description = summary();
  await openStage(idB);
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_declared_yes')));
  removeStage(idB);
  assert.deepEqual(stageIds(), []);
  assert.equal(resultHtml(), '', 'removing the currently viewed staged entry clears its result');
  clearStage();
  assert.deepEqual(stageIds(), []);
  assert.ok(stageHtml().includes(i18n.t('engines.custom_stage_empty')));
  assert.ok(stageHtml().includes(i18n.t('engines.custom_stage_count', { n: 0, max: custom.MAX_STAGED_ENTRIES })));
  assert.ok(stageHtml().includes('data-action="custom-engine-stage-clear" aria-disabled="true"'));
  engines.actions['custom-engine-cancel']();
  assert.deepEqual(stageIds(), []);
  answers.engine_preview_description = summary();
  open();
  type(SAMPLE);
  await engines.actions['custom-engine-preview']();
  stageAction();
  const idC = stageIds().at(-1);
  type(DESC_B);
  await engines.actions['custom-engine-preview']();
  stageAction();
  const idD = stageIds().at(-1);
  assert.ok(idC !== idD);
  engines.actions['custom-engine-cancel']();
  const pendingClear = deferred();
  answers.engine_preview_description = () => pendingClear.promise;
  const runningClear = openStage(idC);
  await tick();
  assert.equal(nodes.get('custom-engine-description').value, SAMPLE);
  clearStage();
  assert.deepEqual(stageIds(), []);
  assert.ok(stageHtml().includes(i18n.t('engines.custom_stage_empty')));
  assert.equal(resultHtml(), '');
  assert.equal(nodes.get('custom-engine-stage-go').getAttribute('aria-disabled'), 'true');
  pendingClear.resolve(summary({ declared: false }));
  await runningClear;
  await tick();
  assert.equal(resultHtml(), '', 'a late revalidation after clear cannot restore the result or list');
  assert.deepEqual(stageIds(), []);
  assert.ok(!stageHtml().includes(i18n.t('engines.custom_stage_entry', { n: idC })));
  assert.ok(!stageHtml().includes(i18n.t('engines.custom_stage_entry', { n: idD })));
  engines.actions['custom-engine-cancel']();
});

test('staged descriptions are bounded by UTF-8 bytes, including multibyte text', async () => {
  setup('en');
  const encoder = new TextEncoder();
  const bytesOf = (s) => encoder.encode(s).length;
  const make = (i) => {
    const prefix = `{"schema":1,"contract":"plinth.engine/v1","engine_id":"同名-${i}","executable":"bin/private-${i}","args":["--model","{model}"],"pad":"`;
    const suffix = '"}';
    const remaining = custom.MAX_DESCRIPTION_BYTES - bytesOf(prefix + suffix);
    assert.ok(remaining > 0);
    const full = Math.floor(remaining / 3);
    const rest = remaining - full * 3;
    return prefix + '中'.repeat(full) + 'a'.repeat(rest) + suffix;
  };
  const descriptions = Array.from({ length: 8 }, (_, i) => make(i));
  for (const d of descriptions) {
    assert.equal(bytesOf(d), custom.MAX_DESCRIPTION_BYTES);
    assert.ok(d.length < custom.MAX_DESCRIPTION_BYTES, 'UTF-16 length is below the byte boundary');
  }
  assert.equal(custom.MAX_STAGED_BYTES, 8 * custom.MAX_DESCRIPTION_BYTES);
  answers.engine_preview_description = summary();
  for (let i = 0; i < 8; i++) {
    open();
    type(descriptions[i]);
    await engines.actions['custom-engine-preview']();
    stageAction();
    assert.equal(bytesOf(reqs().at(-1).req.description), custom.MAX_DESCRIPTION_BYTES);
    assert.equal(stageIds().length, i + 1);
  }
  const ids = stageIds();
  assert.equal(stageHtml().includes(i18n.t('engines.custom_stage_count', { n: 8, max: 8 })), true);
  for (const d of descriptions) assert.ok(!stageHtml().includes(d));
  const ninth = make(8);
  open();
  type(ninth);
  await engines.actions['custom-engine-preview']();
  assert.equal(nodes.get('custom-engine-stage-go').getAttribute('aria-disabled'), null);
  stageAction();
  assert.equal(stageNotice(), i18n.t('engines.custom_stage_full', { max: 8 }));
  assert.deepEqual(stageIds(), ids);
  const over = make(9) + 'x';
  assert.ok(bytesOf(over) > custom.MAX_DESCRIPTION_BYTES);
  engines.actions['custom-engine-cancel']();
  open();
  type(over);
  await engines.actions['custom-engine-preview']();
  assert.equal(reqs().filter((c) => c.req.description === over).length, 0);
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_too_large')));
  assert.equal(nodes.get('custom-engine-stage-go').getAttribute('aria-disabled'), 'true');
  stageAction();
  assert.deepEqual(stageIds(), ids);
});

test('the session stage is bounded to 8 entries without eviction and accepts entries after remove or clear', async () => {
  setup('en');
  assert.equal(custom.MAX_STAGED_ENTRIES, 8);
  assert.equal(custom.MAX_STAGED_BYTES, custom.MAX_STAGED_ENTRIES * custom.MAX_DESCRIPTION_BYTES);
  const desc = (n) => JSON.stringify({
    schema: 1, contract: 'plinth.engine/v1', engine_id: 'same-engine-name',
    executable: `bin/private-${n}`, args: ['--model', '{model}', '--port', '{port}'],
    formats: ['gguf'], marker: `SECRET-${n}`,
  });
  const descriptions = [];
  for (let i = 0; i < 8; i++) {
    const d = desc(i);
    descriptions.push(d);
    answers.engine_preview_description = summary({ declared: i % 2 === 0 });
    open();
    type(d);
    await engines.actions['custom-engine-preview']();
    stageAction();
    assert.equal(stageIds().length, i + 1);
    assert.equal(nodes.get('custom-engine-stage-go').getAttribute('aria-disabled'), 'true');
  }
  const idsBefore = stageIds();
  assert.equal(idsBefore.length, 8);
  assert.ok(stageHtml().includes(i18n.t('engines.custom_stage_count', { n: 8, max: 8 })));
  for (let i = 0; i < 8; i++) {
    assert.ok(!stageHtml().includes(descriptions[i]));
    assert.ok(!stageHtml().includes(`SECRET-${i}`));
  }
  const ninth = desc(9);
  answers.engine_preview_description = summary({ declared: false });
  open();
  type(ninth);
  await engines.actions['custom-engine-preview']();
  assert.equal(nodes.get('custom-engine-stage-go').getAttribute('aria-disabled'), null);
  stageAction();
  assert.equal(stageNotice(), i18n.t('engines.custom_stage_full', { max: 8 }));
  assert.deepEqual(stageIds(), idsBefore, 'a full stage keeps the existing entries exactly');
  assert.ok(stageHtml().includes(i18n.t('engines.custom_stage_count', { n: 8, max: 8 })));
  const removed = idsBefore[1];
  removeStage(removed);
  assert.deepEqual(stageIds(), idsBefore.filter((id) => id !== removed));
  assert.equal(nodes.get('custom-engine-stage-go').getAttribute('aria-disabled'), null);
  stageAction();
  const after = stageIds();
  assert.equal(after.length, 8);
  assert.ok(!after.includes(removed));
  assert.deepEqual(after.slice(0, 7), idsBefore.filter((id) => id !== removed));
  assert.ok(!stageHtml().includes(ninth) && !stageHtml().includes('SECRET-9'));
  assert.equal(stageNotice(), i18n.t('engines.custom_stage_saved'));
  assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_declared_no')));
  clearStage();
  assert.deepEqual(stageIds(), []);
  assert.equal(resultHtml(), '');
  assert.equal(stageNotice(), '');
  assert.equal(nodes.get('custom-engine-stage-go').getAttribute('aria-disabled'), 'true');
  assert.ok(stageHtml().includes(i18n.t('engines.custom_stage_count', { n: 0, max: 8 })));
  assert.ok(stageHtml().includes(i18n.t('engines.custom_stage_empty')));
  answers.engine_preview_description = summary({ declared: false });
  await engines.actions['custom-engine-preview']();
  assert.equal(nodes.get('custom-engine-stage-go').getAttribute('aria-disabled'), null);
  stageAction();
  assert.equal(stageIds().length, 1, 'after clear, an explicit fresh preview can be staged again');
});

test('staged previews live only in module memory: no storage, logging or network, and a fresh module starts empty', async () => {
  setup('en');
  const src = readFileSync(path.join(js, 'custom-engine-preview.js'), 'utf8');
  assert.ok(!/\blocalStorage\b|\bsessionStorage\b|\bindexedDB\b|document\.cookie/.test(src));
  assert.ok(!/\bfetch\s*\(|\bWebSocket\b|\bXMLHttpRequest\b|sendBeacon/.test(src));
  assert.ok(!/\bconsole\./.test(src));
  assert.ok(src.includes('let staged = [];'));
  const id = await previewAndStage(SAMPLE);
  assert.deepEqual(stageIds(), [id]);
  const fresh = await import(`${file('custom-engine-preview.js').href}?reload=1`);
  const freshHtml = fresh.stageContent();
  assert.ok(freshHtml.includes(i18n.t('engines.custom_stage_empty')), 'a fresh module has no staged entries');
  assert.ok(freshHtml.includes(i18n.t('engines.custom_stage_count', { n: 0, max: fresh.MAX_STAGED_ENTRIES })));
  assert.ok(!freshHtml.includes(i18n.t('engines.custom_stage_open')));
  assert.ok(!freshHtml.includes(SAMPLE));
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
    assert.ok(viewEl.innerHTML.includes(i18n.t('engines.custom_stage_title')), lang);
    assert.ok(viewEl.innerHTML.includes(i18n.t('engines.custom_stage_note')), lang);
    assert.ok(viewEl.innerHTML.includes(i18n.t('engines.custom_stage_empty')), lang);
    open();
    assert.ok(dlg.innerHTML.includes(i18n.t('engines.custom_preview_title')), lang);
    assert.ok(dlg.innerHTML.includes(i18n.t('engines.custom_preview_description_label')), lang);
    assert.ok(dlg.innerHTML.includes(i18n.t('engines.custom_preview_choose_file')), lang);
    assert.ok(dlg.innerHTML.includes(i18n.t('engines.custom_preview_file_hint')), lang);
    assert.ok(dlg.innerHTML.includes(i18n.t('engines.custom_preview_stage')), lang);
    assert.ok(dlg.innerHTML.includes(i18n.t('engines.custom_preview_stage_note')), lang);
    assert.ok(dlg.innerHTML.includes(i18n.t('common.cancel')), lang);
    answers.engine_preview_description = { format: 'gguf', declared: true, support: 'unknown', unknown: true, slots: ['model', 'port'], fixed_args: 2 };
    type(SAMPLE);
    await engines.actions['custom-engine-preview']();
    assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_declared_yes')), lang);
    assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_support_unknown')), lang);
    assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_fixed_args')), lang);
    stageAction();
    assert.ok(stageHtml().includes(i18n.t('engines.custom_stage_entry', { n: stageIds()[0] })), lang);
    assert.ok(stageHtml().includes(i18n.t('engines.custom_stage_open')), lang);
    assert.ok(stageHtml().includes(i18n.t('engines.custom_stage_remove')), lang);
    assert.ok(stageHtml().includes(i18n.t('engines.custom_stage_clear')), lang);
    assert.ok(stageHtml().includes(i18n.t('engines.custom_stage_note')), lang);
    assert.equal(stageNotice(), i18n.t('engines.custom_stage_saved'), lang);
    const big = fakeFile('x'.repeat(custom.MAX_DESCRIPTION_BYTES + 1));
    pickFile(big);
    assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_reading_file')), lang);
    await settle();
    assert.ok(resultHtml().includes(i18n.t('engines.custom_preview_file_too_large')), lang);
  }
});

test('the preview and stage key sets exist in both catalogs, and the route is wired through the isolated modules only', () => {
  const keys = Object.keys(en).filter((k) => k.startsWith('engines.custom_preview_')).sort();
  assert.equal(keys.length, 37);
  assert.deepEqual(keys, Object.keys(zh).filter((k) => k.startsWith('engines.custom_preview_')).sort());
  const stageKeys = Object.keys(en).filter((k) => k.startsWith('engines.custom_stage_')).sort();
  assert.equal(stageKeys.length, 10);
  assert.deepEqual(stageKeys, Object.keys(zh).filter((k) => k.startsWith('engines.custom_stage_')).sort());
  for (const k of [...keys, ...stageKeys]) assert.ok(zh[k], k);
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
  const enginesUi = read('ui/js/screens/engines.js');
  assert.ok(enginesUi.includes('id="custom-engine-stage"'));
  assert.ok(enginesUi.includes('customPreview.stageContent()'));
  const previewUi = read('ui/js/custom-engine-preview.js');
  assert.ok(previewUi.includes('type="file"'));
  assert.ok(previewUi.includes('accept=".json,application/json"'));
  assert.ok(previewUi.includes('file.slice(0, MAX_DESCRIPTION_BYTES + 1)'));
  assert.ok(previewUi.includes("new TextDecoder('utf-8', { fatal: true })"));
  assert.ok(previewUi.includes('MAX_STAGED_ENTRIES = 8'));
  assert.deepEqual([...new Set([...previewUi.matchAll(/\bapi\.([A-Za-z_][A-Za-z0-9_]*)\(/g)].map((m) => m[1]))], ['enginePreviewDescription']);
  assert.ok(!/engine_start|engine_install|authorize|authorization|launch|start_instance|engineUseFound/.test(previewUi), 'staging adds no authorization or startup path');
  assert.ok(!/pick_folder|pick_ple_file|pickOfficialPackage|showOpenFilePicker/.test(previewUi), 'no native file picker or IPC file permission was added');
  assert.ok(!/localStorage|sessionStorage|indexedDB|document\.cookie|fetch\s*\(|WebSocket|XMLHttpRequest|sendBeacon|console\./.test(previewUi), 'staging adds no storage, logging or network surface');
  const chat = read('ui/js/screens/chat.js');
  assert.ok(!chat.includes('custom-engine-preview') && !chat.includes('engine_preview_description'), 'the 530 chat screen stays separate');
});
