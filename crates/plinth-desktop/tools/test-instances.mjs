// 运行管理 (0.1.9): the instances screen over the records `instances_list` reports. One row per definition — alias, the
// engine build and version it runs, its model, its state, its port and, for a stopped one, the last line its engine said
// on the way out — with start / stop / restart / logs enabled only where they apply. Every refusal of
// docs/instances-v1.md §4.6 is worded in both languages with the next step, never as a raw { code, params }.
// Run: node --test tools/test-instances.mjs
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, writeFileSync, cpSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const js = path.join(ui, 'js');

// The DOM the screen draws into: a fake element that keeps the markup, and the modules the page reads (no jsdom).
const timers = [];
globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: true });
globalThis.addEventListener = () => {};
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
  style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0,
  append() {}, remove() {}, animate: () => ({ finished: Promise.resolve() }),
  addEventListener() {}, setAttribute() {}, getAttribute: () => null, removeAttribute() {},
  querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
  focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {},
});
const viewEl = { innerHTML: '', textContent: '', querySelector: () => null, querySelectorAll: () => [], contains: () => false, closest: () => null, focus() {} };
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } }, hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (s) => (s.startsWith('[data-view=') ? viewEl : fakeEl()),
  querySelectorAll: () => [], createElement: () => fakeEl(), body: fakeEl(), getElementById: () => null,
};
globalThis.location = { hash: '#/instances' };
globalThis.window.__TAURI__ = {
  core: { invoke: async (cmd) => (cmd === 'settings_get' ? { presets: {}, current_model: null } : {}) },
  event: { listen: async () => {} },
};

// the real modules, from a temp copy (relative imports stay intact), with both catalogs loaded
const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-instances-'));
cpSync(js, dir, { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const file = (n) => pathToFileURL(path.join(dir, n));
const i18n = await import(file('i18n.js'));
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));
const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
i18n.setCatalogs({ 'zh-CN': zh, en });
i18n.setLanguage('zh-CN');
const { t, msgText } = i18n;
const { esc, gatewayBase } = await import(file('util.js'));
const store = await import(file('store.js'));
const { S } = store;
const screen = await import(file(path.join('screens', 'instances.js')));

/** One instance record as `instances_list` reports it (§4.6), with an engine build the record selected. */
function definition(alias, engine, version, model, build = true) {
  return {
    schema: 1,
    alias,
    model_alias: 'main',
    created_at: '2026-12-11T00:00:00Z',
    updated_at: '2026-12-11T00:00:00Z',
    engine: {
      id: engine,
      version: build ? version : null,
      backend: build ? 'cuda13' : null,
      commit: null,
      build_dir: build ? `engines/${engine}/${version}-cuda13` : null,
    },
    model: { sha256: null, library_id: `owner/repo/main/${model}`, name: model, size_bytes: 18_000_000_000, shards: 1 },
  };
}

const CODER = {
  alias: 'coder',
  model_alias: 'main',
  state: 'running',
  published: true,
  port: 17880,
  pid: 4321,
  started_at: '2026-12-11T00:00:00Z',
  engine: 'polystrata',
  model: 'Qwen4-35B-A3B-Q4_K_XL.gguf',
  run_dir: 'runs/coder/2026-12-11T00-00-00',
  queue: { in_flight: 1, queued: 0, waiters: 0, refused_total: 0, cancelled_total: 0 },
  last_exit: null,
  note: null,
  error: null,
  definition: definition('coder', 'polystrata', '0.7.1', 'Qwen4-35B-A3B-Q4_K_XL.gguf'),
};
const WRITER = {
  ...CODER,
  alias: 'writer',
  state: 'stopped',
  published: false,
  port: null,
  pid: null,
  engine: 'llama_cpp',
  model: 'Qwen3-0.6B-Q8_0.gguf',
  run_dir: 'runs/writer/2026-12-11T00-00-00',
  // the engine's own line on the way out: what a stopped instance shows instead of a port
  last_exit: { line: 'llama_init_from_gpu: failed to allocate 12.4 GB of device memory', code: 1 },
  definition: definition('writer', 'llama_cpp', 'b12971', 'Qwen3-0.6B-Q8_0.gguf'),
};
const DRAFT = {
  ...WRITER,
  alias: 'draft',
  model_alias: null,
  last_exit: null,
  note: 'no build is installed for this instance yet',
  definition: definition('draft', 'llama_cpp', '', 'Qwen3-0.6B-Q8_0.gguf', false),
};
/** A `<alias>.json` the store cannot use: listed in place, with the parse's own sentence (§1.5). */
const BROKEN = { alias: 'broken', state: 'unknown', published: false, port: null, run_dir: null, last_exit: null, note: null, error: 'unknown field `launch_profile`, expected one of `preset`, `devices`', definition: null };

function setup(state = {}) {
  S.gateway = { listening: true, address: '127.0.0.1:17870', base_url: 'http://127.0.0.1:17870/v1' };
  S.settings = { gateway_port: 17870 };
  S.instances = {
    rows: [CODER, WRITER],
    routing: false,
    routingSource: 'desktop',
    refused: null,
    migration: null,
    loaded: true,
    reading: false,
    busy: null,
    error: null,
    opError: null,
    logs: null,
    ...state,
  };
  viewEl.innerHTML = '';
}

const html = () => { screen.render(); return viewEl.innerHTML; };
/** The tag of one row action, so its aria-disabled can be read: `<button ... data-action="ins-stop" data-alias="coder" ...>`. */
const button = (out, action, alias) => {
  const m = out.match(new RegExp(`<button[^>]*data-action="${action}"[^>]*data-alias="${alias}"[^>]*>`));
  return m ? m[0] : '';
};
const disabled = (out, action, alias) => /aria-disabled="true"/.test(button(out, action, alias));

test('one row per definition: the alias, the engine build and version, the model and the state', () => {
  setup();
  const out = html();
  assert.equal((out.match(/class="row ins-row"/g) || []).length, 2, 'one row per definition');
  assert.match(out, /<span class="ins-alias">coder<\/span>/, 'the alias leads the row');
  assert.match(out, /PolyStrata 0\.7\.1 · cuda13 · Qwen4-35B-A3B-Q4_K_XL\.gguf/, 'engine, its version, the backend and the model name');
  assert.ok(out.includes(t('instances.state_running')), 'a running one says so, in the current language');
  assert.ok(out.includes(t('instances.state_stopped')), 'and a stopped one says stopped');
  assert.ok(out.includes(t('instances.port', { port: 17880 })), 'a running one shows the port it serves on');
});

test('a stopped instance shows its model alias and stopped/not-loaded hint with a manual Start entry in both languages', () => {
  const stopped = {
    ...WRITER,
    alias: 'alpha',
    model_alias: 'alpha-chat',
    definition: { ...WRITER.definition, alias: 'alpha', model_alias: 'alpha-chat' },
  };
  const running = {
    ...CODER,
    alias: 'beta',
    model_alias: 'beta-chat',
    definition: { ...CODER.definition, alias: 'beta', model_alias: 'beta-chat' },
  };
  const failed = {
    ...WRITER,
    alias: 'failed',
    model_alias: 'failed-chat',
    state: 'failed',
    last_exit: { line: 'engine exited with code 1', code: 1 },
    definition: { ...WRITER.definition, alias: 'failed', model_alias: 'failed-chat' },
  };
  const noModelName = {
    ...WRITER,
    alias: 'fallback',
    model_alias: 'fallback-chat',
    definition: {
      ...WRITER.definition,
      alias: 'fallback',
      model_alias: 'fallback-chat',
      model: { ...WRITER.definition.model, name: '' },
    },
  };
  const weird = 'alias-<tag>&"x';
  const escaped = {
    ...WRITER,
    alias: 'escaped',
    model_alias: weird,
    definition: { ...WRITER.definition, alias: 'escaped', model_alias: weird },
  };
  try {
    for (const lang of ['en', 'zh-CN']) {
      i18n.setLanguage(lang);
      setup({ rows: [stopped, running, failed, DRAFT, noModelName, escaped] });
      const out = html();
      const rows = out.split('class="row ins-row"').slice(1);
      assert.equal(rows.length, 6, `${lang}: one row per definition`);
      // Stopped definition: alias, public model alias, stopped state, not-loaded hint and enabled Start.
      assert.ok(rows[0].includes('alpha'), `${lang}: the alias is shown`);
      assert.ok(rows[0].includes(esc(t('instances.model_alias', { model_alias: 'alpha-chat' }))), `${lang}: the model alias is shown`);
      assert.ok(rows[0].includes(esc(t('instances.state_stopped'))), `${lang}: the stopped state is shown`);
      assert.ok(rows[0].includes(esc(t('instances.stopped_hint'))), `${lang}: the stopped/not-loaded hint is shown`);
      assert.ok(!disabled(out, 'ins-start', 'alpha'), `${lang}: manual Start is offered for the stopped definition`);
      assert.ok(disabled(out, 'ins-stop', 'alpha'), `${lang}: Stop stays disabled while stopped`);
      assert.match(rows[0], /data-action="ins-start" data-alias="alpha"/, `${lang}: Start binds this alias`);
      assert.deepEqual(rows[0].match(/data-action="[^"]+"/g), [
        'data-action="ins-start"', 'data-action="ins-stop"', 'data-action="ins-restart"', 'data-action="ins-logs"',
      ], `${lang}: no new row action is added`);
      // Running row shows its model alias but never the stopped/not-loaded hint.
      assert.ok(rows[1].includes(esc(t('instances.model_alias', { model_alias: 'beta-chat' }))), `${lang}: a running model alias is shown`);
      assert.ok(!rows[1].includes(esc(t('instances.stopped_hint'))), `${lang}: the stopped hint is not shown while running`);
      // Failed row keeps its own failure state/reason and never gets the stopped hint (canStart includes failed).
      assert.ok(rows[2].includes(esc(t('instances.state_failed'))), `${lang}: the failed state is shown`);
      assert.ok(rows[2].includes(esc(t('instances.last_exit', { line: failed.last_exit.line }))), `${lang}: the failure reason is kept`);
      assert.ok(!rows[2].includes(esc(t('instances.stopped_hint'))), `${lang}: failed does not get the stopped hint`);
      // A draft with no model_alias and no build shows neither a model-alias line nor the Start hint.
      assert.ok(!rows[3].includes('Model alias:') && !rows[3].includes('模型别名：'), `${lang}: no model alias line without a model_alias`);
      assert.ok(!rows[3].includes(esc(t('instances.stopped_hint'))), `${lang}: no Start hint when the build is missing`);
      assert.ok(disabled(out, 'ins-start', 'draft'), `${lang}: Start is disabled without a build`);
      // Without a model name, the existing model line already falls back to row.model_alias: do not repeat it.
      assert.ok(rows[4].includes('fallback-chat'), `${lang}: the fallback model line names the alias`);
      assert.ok(!rows[4].includes(esc(t('instances.model_alias', { model_alias: 'fallback-chat' }))), `${lang}: no repeated model alias line when model name is missing`);
      assert.equal((rows[4].match(/fallback-chat/g) || []).length, 1, `${lang}: the fallback alias appears once`);
      // The real row.model_alias is escaped, never injected as markup.
      assert.ok(rows[5].includes(esc(t('instances.model_alias', { model_alias: weird }))), `${lang}: the model alias is escaped`);
      assert.ok(!rows[5].includes(weird), `${lang}: the raw model alias is not injected`);
      const hint = t('instances.stopped_hint');
      assert.ok(!hint.includes('/') && !hint.includes('\\'), `${lang}: the new hint shows no path`);
      assert.ok(!/restart|重启/i.test(hint), `${lang}: the hint promises no restart behavior`);
    }
  } finally {
    i18n.setLanguage('zh-CN');
  }
});

test('saved devices stay with each alias, including stopped instances and missing definitions', () => {
  const withDevices = (row, devices) => ({ ...row, definition: { ...row.definition, launch: { devices } } });
  try {
    for (const [lang, label, auto] of [['en', 'Configured devices: ', 'Automatic'], ['zh-CN', '设备设置：', '自动']]) {
      i18n.setLanguage(lang);
      setup({ rows: [withDevices(CODER, '2, 0'), withDevices(WRITER, 'cpu'),
        withDevices({ ...CODER, alias: 'reader' }, 'auto'), BROKEN] });
      const rows = html().split('class="row ins-row"').slice(1);
      assert.equal(rows.length, 4);
      for (const [index, expected] of ['GPU 2, 0', 'CPU', auto].entries()) {
        assert.ok(rows[index].includes(label + expected + '</span>'), lang + ' row ' + index);
      }
      assert.ok(!rows[3].includes(label));
      setup({ rows: [CODER, withDevices(WRITER, '0')] });
      const refreshed = html().split('class="row ins-row"').slice(1);
      assert.ok(!refreshed[0].includes(label), 'no device guess without launch data');
      assert.ok(refreshed[1].includes(label + 'GPU 0</span>'));
    }
  } finally {
    i18n.setLanguage('zh-CN');
  }
});

test('a running instance shows what it serves; a stopped one shows its last exit', () => {
  setup();
  const out = html();
  assert.ok(out.includes(t('instances.serves', { url: 'http://127.0.0.1:17880/v1' })), 'the /v1 address of the running alias');
  assert.ok(!out.includes(t('instances.serves', { url: '' })), 'a stopped one serves nothing');
  assert.ok(out.includes(t('instances.last_exit', { line: WRITER.last_exit.line })), 'the engine\'s own last line, verbatim');
  // the port of the stopped record is not drawn as if it were live
  assert.ok(!out.includes(t('instances.port', { port: 0 })), 'no port badge without a published port');
});

test('start and stop are enabled only where they apply; restart and logs stay available', () => {
  setup();
  const out = html();
  // running: stop yes, start no
  assert.ok(!disabled(out, 'ins-stop', 'coder'), 'stop is offered on a running instance');
  assert.ok(disabled(out, 'ins-start', 'coder'), 'start is disabled while it runs');
  // stopped: start yes, stop no
  assert.ok(!disabled(out, 'ins-start', 'writer'), 'start is offered on a stopped instance');
  assert.ok(disabled(out, 'ins-stop', 'writer'), 'stop is disabled on a stopped instance');
  // restart works either way and logs are always readable
  assert.ok(!disabled(out, 'ins-restart', 'coder') && !disabled(out, 'ins-restart', 'writer'), 'restart applies to both');
  assert.ok(!disabled(out, 'ins-logs', 'writer'), 'the log of a stopped instance is still readable');

  // starting/stopping settle on their own: no second start and no restart meanwhile, and a start can still be stopped
  for (const state of ['starting', 'stopping']) {
    setup({ rows: [{ ...CODER, state, published: false }] });
    const mid = html();
    assert.ok(disabled(mid, 'ins-start', 'coder') && disabled(mid, 'ins-restart', 'coder'), `${state} disables start and restart`);
    assert.equal(disabled(mid, 'ins-stop', 'coder'), state === 'stopping', `${state}: stop ${state === 'stopping' ? 'is already happening' : 'is still offered'}`);
  }

  // one operation at a time on this page: every button waits while one is in flight
  setup({ busy: { alias: 'coder', op: 'stop' } });
  const busy = html();
  assert.ok(disabled(busy, 'ins-stop', 'writer') && disabled(busy, 'ins-start', 'writer'), 'nothing else is offered mid-operation');
});

test('a record with no build selected says so, and offers the engine page instead of start', () => {
  setup({ rows: [DRAFT] });
  const out = html();
  assert.ok(out.includes(t('instances.err_no_build')), 'the no-build sentence');
  assert.ok(out.includes(t('instances.next_no_build')), 'and the next step');
  assert.match(out, /data-action="choose-engine"/, 'the button reaches the engines page');
  assert.ok(disabled(out, 'ins-start', 'draft'), 'there is nothing to start');
});

test('a file that cannot be used is listed in place, with its own sentence', () => {
  setup({ rows: [BROKEN] });
  const out = html();
  assert.ok(out.includes(msgText({ code: 'instance_unreadable', params: { detail: BROKEN.error } })), 'the parse\'s sentence, not a raw error');
  assert.ok(disabled(out, 'ins-logs', 'broken'), 'there is no record to name a run folder by');
});

test('every refusal of §4.6 is one message with the next step, in both languages, and never a raw object', () => {
  const cases = [
    ['instance_alias_conflict', { alias: 'coder', other: 'writer' }, 'instances.next_alias_conflict'],
    ['instance_running', { alias: 'coder', state: 'running' }, 'instances.next_running'],
    ['instance_unknown', { alias: 'coder' }, 'instances.next_unknown'],
    ['instance_unreadable', { detail: 'unknown field `x`' }, 'instances.next_unreadable'],
    ['instance_model_mismatch', { path: 'C:/models/a.gguf', expected: 'aa', found: 'bb' }, 'instances.next_model_mismatch'],
    // a start that ended without publishing: the runner's own refusal, and the log it left
    ['instance_failed', { alias: 'coder', detail: 'exit code 1' }, 'instances.next_failed'],
    // an engine with no saved-instance launch bridge: start the model from Studio instead
    ['instance_engine_unavailable', { engine: 'Strata' }, 'instances.next_engine_unavailable'],
  ];
  for (const [code, params, next] of cases) {
    for (const lang of ['zh-CN', 'en']) {
      i18n.setLanguage(lang);
      setup({ opError: { code, params } });
      const out = html();
      assert.ok(out.includes(msgText({ code, params })), `${lang} ${code}: the sentence the backend's code stands for`);
      assert.ok(out.includes(t(next)), `${lang} ${code}: the next step`);
      assert.doesNotMatch(out, /"code"\s*:/, `${lang} ${code}: no JSON object on the page`);
      assert.doesNotMatch(out, /\{"code"/, `${lang} ${code}: no raw coded error`);
      assert.match(out, /class="err-block ins-err"[^>]*data-code="/, `${lang} ${code}: drawn as the shell's error block`);
    }
  }
  i18n.setLanguage('zh-CN');
  // A code this page does not know and no catalog words reads as the page's own sentence, never as an identifier.
  setup({ opError: { code: 'instance_something_new', params: {} } });
  const unknown = html();
  assert.ok(unknown.includes(t('instances.unavailable')), 'an unknown code falls back to plain words');
  assert.ok(!unknown.includes('>instance_something_new<'), 'and its identifier is never shown as the message');
});

test('a port-ownership failure names its own instance, says what to do, and retries only that alias', () => {
  const failed = {
    ...CODER,
    state: 'failed',
    published: false,
    port: null,
    pid: null,
    last_exit: { line: 'port 51234 is owned by pid 9876, which is not part of this launch', code: null },
  };
  const healthy = { ...CODER, alias: 'default', port: 17881 };
  const params = { alias: 'coder', port: 51234, pid: 9876 };
  try {
    for (const lang of ['en', 'zh-CN']) {
      i18n.setLanguage(lang);
      setup({ rows: [failed, healthy], opError: { code: 'instance_port_unowned', params } });
      const out = html();
      const said = msgText({ code: 'instance_port_unowned', params });
      assert.ok(said.includes('coder'), `${lang}: the refusal names the instance it belongs to`);
      assert.ok(out.includes(esc(said)), `${lang}: the port-ownership sentence is on the page`);
      assert.ok(out.includes(t('instances.next_port_unowned', params)), `${lang}: the next step is specific to a port conflict`);
      assert.ok(!out.includes(t('instances.next_generic')), `${lang}: not the generic next step`);
      const retry = button(out, 'ins-start', 'coder');
      assert.ok(retry && !/aria-disabled="true"/.test(retry), `${lang}: retrying the failed instance stays offered`);
      assert.doesNotMatch(button(out, 'ins-reload', 'coder'), /./, `${lang}: the retry is not an unrelated list reload`);
      assert.ok(out.includes('data-alias="default"'), `${lang}: the healthy instance stays visible`);
      assert.ok(!disabled(out, 'ins-stop', 'default'), `${lang}: the healthy instance stays operable`);
      assert.ok(!disabled(out, 'ins-restart', 'default'), `${lang}: the healthy instance can still be restarted`);
    }
  } finally {
    i18n.setLanguage('zh-CN');
  }
});

test('an unreadable list is a state with a next step, not a thrown error or an English message', async () => {
  i18n.setLanguage('en');
  setup({ rows: [], loaded: false, error: { code: null } });
  const out = html();
  assert.ok(out.includes(t('instances.unavailable')), 'the page words a failure with no code');
  assert.ok(out.includes(t('instances.next_unavailable')), 'and points at the command line that still lists them');
  assert.match(out, /data-action="ins-reload"/, 'reading the list again is offered');
  assert.ok(!out.includes(t('instances.empty_title')), 'a list that could not be read is not an empty library');
  assert.equal(S.instances.error.code, null, 'the failure stays on the state, so the page can word it');
  i18n.setLanguage('zh-CN');
});

test('no instances yet: one sentence about the single-model flow and the CLI, and no create form', () => {
  setup({ rows: [] });
  const out = html();
  assert.ok(out.includes(t('instances.empty_title')), 'the empty state has a title');
  assert.ok(out.includes(t('instances.empty_note')), 'and says the Studio flow still works and instances come from the CLI');
  assert.doesNotMatch(out, /data-action="ins-create"|data-action="ins-remove"/, 'create and remove are the next slice, not a fake form');
  assert.match(out, /data-copy="plinth instance list"/, 'the command line that writes them is one copy away');
});

test('routing off: the unified address is not drawn as a route to the aliases, and the page says where they are reached', () => {
  setup();
  const out = html();
  assert.ok(out.includes('http://127.0.0.1:17870/v1'), 'the address the gateway serves');
  assert.match(out, /data-routing="off"/, 'the card says which of the two routing states this is');
  assert.match(out, /data-routing-source="desktop"/, 'and whose switch decided it');
  // one plain sentence and a hint, neither of them a button or a link
  assert.ok(out.includes(esc(t('instances.routing_off')), out), 'desktop chat keeps the workspace model; the instances are reached on their own ports');
  assert.ok(out.includes(esc(t('instances.routing_off_hint', { alias: '<alias>' }))), 'and /i/<alias>/v1 on the gateway arrives with the next slice');
  const banner = out.match(/<div class="ins-routing"[^>]*>([\s\S]*?)<\/div>/)?.[1] || '';
  assert.ok(banner.includes(esc(t('instances.routing_off'))), 'the sentence is in the one banner');
  assert.ok(banner.includes(esc(t('instances.routing_off_hint', { alias: '<alias>' }))), 'with its hint');
  assert.doesNotMatch(banner, /<button|<a |data-action/, 'link-free: nothing to click asks the person to act');
  // the address says what it does not route, and no alias chip sits beside it
  assert.ok(out.includes(esc(t('instances.api_note_off')), out), 'the unified address serves the workspace model');
  assert.doesNotMatch(out, /ins-alias-chip mono/, 'the aliases are not drawn as answering on that address');
  assert.ok(!out.includes(t('instances.api_note')), 'not the routing-on "one gateway answers for every instance"');
  assert.ok(!out.includes(t('instances.routing_on')));
  // a row keeps its own port: that is the address for now
  assert.ok(out.includes(t('instances.serves', { url: 'http://127.0.0.1:17880/v1' })), 'the row names the port it serves');
  // plain, not a refusal: no error block and no dialog
  assert.doesNotMatch(out, /class="err-block ins-err"/);
  assert.doesNotMatch(out, /<dialog/);
});

test('routing on: the current presentation, every alias on the unified address', () => {
  setup({ routing: true, routingSource: 'cli' });
  const out = html();
  assert.ok(out.includes('http://127.0.0.1:17870/v1'), 'the address the gateway serves');
  // an alias keeps its own case: it is the model name a request has to send, not a tag
  assert.match(out, /<span class="ins-alias-chip mono" data-alias="coder">coder<\/span>/, 'the aliases that answer on it');
  assert.match(out, /data-routing="on" data-routing-source="cli"/, 'the card says routing is on, and that the CLI switch turned it on');
  assert.ok(out.includes(t('instances.routing_on')), 'and says each alias answers on /v1 under its own name');
  assert.ok(out.includes(t('instances.api_note')), 'with the one-gateway sentence');
  assert.ok(!out.includes(t('instances.routing_off')) && !out.includes(esc(t('instances.api_note_off'))), 'the off sentences are gone');
});

test('gatewayBase is the one rule: an address only while the gateway listens', () => {
  const live = { listening: true, base_url: 'http://127.0.0.1:17972/v1' };
  assert.equal(gatewayBase(live), live.base_url, 'a listening gateway publishes its own address');
  assert.equal(gatewayBase({ ...live, listening: false }), '', 'a closed gateway has none, even with a leftover base_url');
  assert.equal(gatewayBase({ listening: true, base_url: '' }), '', 'no empty address is an address');
  assert.equal(gatewayBase(null), '', 'no answer yet is not an address');
});

test('a gateway that is not listening is said in words and never copied as an API address', () => {
  // While the gateway is still starting, or after a failed bind (the port may belong to another program), the page
  // must not draw or copy an address. Only a listening gateway's own `base_url` is an address.
  const notListening = [
    { listening: false, address: '', base_url: '', error: null },
    { listening: false, address: '127.0.0.1:17971', base_url: 'http://127.0.0.1:17971/v1', error: { code: 'gateway_port_taken', params: { port: 17971 } } },
  ];
  for (const gateway of notListening) {
    setup();
    S.gateway = gateway;
    const out = html();
    assert.ok(out.includes(esc(t('instances.api_no_gateway'))), 'the card says the gateway is not listening yet');
    assert.ok(!out.includes(':17971'), "no foreign port is drawn as this app's API");
    assert.ok(!out.includes('http:///v1'), 'an empty address is not turned into http:///v1');
    assert.ok(!/data-action="copy"[^>]*data-copy="http:\/\//.test(out), 'no copy button carries an API address');
    if (gateway.error) assert.ok(out.includes(esc(msgText(gateway.error))), 'a failed bind is worded, with its port');
  }
});

test('the backend answer carries the switch as {enabled, source}, and the state reads it that way', async () => {
  const real = globalThis.window.__TAURI__.core.invoke;
  const answerWith = (routing) => async (cmd) => (cmd === 'instances_list'
    ? { instances: [CODER], library: 'C:/lib', routing, refused: null, migration: null }
    : real(cmd));
  try {
    globalThis.window.__TAURI__.core.invoke = answerWith({ enabled: false, source: 'desktop' });
    await store.loadInstances();
    assert.equal(S.instances.routing, false, 'the host\'s default is off');
    assert.equal(S.instances.routingSource, 'desktop', 'and it is the desktop switch that decided it');
    assert.ok(html().includes(esc(t('instances.routing_off')), html()), 'so the page words the off state');
    globalThis.window.__TAURI__.core.invoke = answerWith({ enabled: true, source: 'cli' });
    await store.loadInstances();
    assert.equal(S.instances.routing, true, 'an opt-in run is on');
    assert.equal(S.instances.routingSource, 'cli', 'and named as the CLI spelling it was');
    assert.ok(html().includes(t('instances.routing_on')), 'so the page words the on state');
  } finally {
    globalThis.window.__TAURI__.core.invoke = real;
  }
});

test('the log panel shows the tail, the run folder, and nothing when the run wrote none', () => {
  setup({ logs: { alias: 'writer', loading: false, tail: '[stderr.log]\nllama_init_from_gpu: failed to allocate 12.4 GB', run_dir: 'C:/lib/runs/writer/1', lines: 80, error: null } });
  const out = html();
  assert.ok(out.includes(t('instances.logs_title', { alias: 'writer' })), 'the panel names the alias');
  assert.match(out, /<pre class="code ins-log" tabindex="0">/, 'the tail is drawn as code, one line each');
  assert.ok(out.includes('llama_init_from_gpu: failed to allocate 12.4 GB'), 'with the engine\'s own words');
  assert.ok(out.includes('C:/lib/runs/writer/1'), 'and the run folder path');
  assert.match(out, /data-action="ins-reveal" data-path="C:\/lib\/runs\/writer\/1"/, 'the folder opens from here');
  assert.match(out, /data-action="ins-logs-close"/, 'and the panel closes');

  setup({ logs: { alias: 'writer', loading: false, tail: '', run_dir: null, lines: 80, error: null } });
  const empty = html();
  assert.ok(empty.includes(t('instances.logs_empty')), 'a run with no log says so');
  assert.ok(empty.includes(t('instances.no_run_dir')), 'and has no folder to open yet');
});

test('the migration note explains where a `default` instance came from', () => {
  setup({ migration: { created: true, alias: 'default', backup_dir: 'C:/lib/instances/backup-20261211', notes: [], reason: null, error: null } });
  const out = html();
  assert.ok(out.includes('C:/lib/instances/backup-20261211'), 'the folder the 0.1.x files were copied to');
});

test('running instances show their own launch pid, invalid or non-running pids hide, and refresh follows new rows', async () => {
  const real = globalThis.window.__TAURI__.core.invoke;
  const answerWith = (instances) => async (cmd) => (cmd === 'instances_list'
    ? { schema: 1, instances, library: 'C:/lib', routing: false, refused: null, migration: null }
    : real(cmd));
  const runningRow = (alias, pid) => ({ ...CODER, alias, pid, definition: { ...CODER.definition, alias } });
  const otherState = (alias, state, pid) => ({ ...runningRow(alias, pid), state });
  const stoppedRow = (alias, pid) => ({ ...WRITER, alias, pid, definition: { ...WRITER.definition, alias } });
  try {
    for (const lang of ['en', 'zh-CN']) {
      i18n.setLanguage(lang);
      const alpha = runningRow('alpha', 1111);
      const beta = runningRow('beta', 2222);
      globalThis.window.__TAURI__.core.invoke = answerWith([alpha, beta]);
      await store.loadInstances();
      let out = html();
      let rows = out.split('class="row ins-row"').slice(1);
      assert.equal(rows.length, 2, `${lang}: two running rows`);
      assert.ok(rows[0].includes(esc(t('instances.process_id', { pid: 1111 }))), `${lang}: alpha shows its own pid`);
      assert.ok(rows[1].includes(esc(t('instances.process_id', { pid: 2222 }))), `${lang}: beta shows its own pid`);
      assert.ok(!rows[0].includes('2222') && !rows[1].includes('1111'), `${lang}: pids are not mixed between rows`);
      // Refresh from instances_list: stopped keeps a stale pid but hides it; restarted gets the new pid;
      // non-running states and invalid PIDs never show the label.
      const refreshed = [
        stoppedRow('alpha', 1111),
        runningRow('beta', 5555),
        otherState('starting', 'starting', 6666),
        otherState('stopping', 'stopping', 7777),
        otherState('failed', 'failed', 8888),
        runningRow('zero', 0),
        runningRow('negative', -12),
        runningRow('fraction', 12.5),
        runningRow('text', '4444'),
        runningRow('missing', null),
        runningRow('huge', Number.MAX_SAFE_INTEGER + 2),
      ];
      globalThis.window.__TAURI__.core.invoke = answerWith(refreshed);
      await store.loadInstances();
      out = html();
      rows = out.split('class="row ins-row"').slice(1);
      assert.equal(rows.length, refreshed.length, `${lang}: refreshed row count`);
      assert.ok(!rows[0].includes('ins-pid') && !rows[0].includes('1111'), `${lang}: stopped hides stale pid`);
      assert.ok(rows[1].includes(esc(t('instances.process_id', { pid: 5555 }))), `${lang}: refresh shows the new pid`);
      assert.ok(!rows[1].includes('2222'), `${lang}: the old pid is gone after refresh`);
      for (const row of rows.slice(2)) {
        assert.ok(!row.includes('ins-pid'), `${lang}: non-running or invalid pid has no label`);
        assert.ok(!row.includes('Launched process PID:') && !row.includes('启动的进程 PID：'), `${lang}: no pid label text leaks`);
      }
      // A later refresh where everything stopped removes all PID labels.
      globalThis.window.__TAURI__.core.invoke = answerWith([stoppedRow('alpha', 1111), stoppedRow('beta', 5555)]);
      await store.loadInstances();
      assert.ok(!html().includes('ins-pid'), `${lang}: stopped refresh removes every pid label`);
    }
  } finally {
    i18n.setLanguage('zh-CN');
    globalThis.window.__TAURI__.core.invoke = real;
  }
});
