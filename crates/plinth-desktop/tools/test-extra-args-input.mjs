// The extra engine arguments text box on both parameter screens: typing is not a redraw trigger.
//
// The real params.js and tuning.js run in Node (a temp copy, window.__TAURI__ stubbed, the way test-numeric-input.mjs
// loads them). Each key is followed by the screens' own timers, so a 120ms refresh scheduled by a keystroke would fire
// between slow keys: the page must not redraw, ask /models/fit, or write the launch file until the box is left or an
// explicit action runs. The isolated WebView2 proof recorded with entry 366 covers caret/selection, composition and a
// real window; this test pins the screen rule.
// Run: node --test tools/test-extra-args-input.mjs
import assert from 'node:assert/strict';
import { cpSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const js = path.join(here, '..', 'ui', 'js');

globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: true });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setInterval = () => 1;
globalThis.clearInterval = () => {};
globalThis.MutationObserver = class { observe() {} disconnect() {} };
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.HTMLDialogElement = class {};
globalThis.CSS = { escape: (s) => String(s) };

const timers = [];
globalThis.setTimeout = (fn, ms) => { const t = { fn, ms, dead: false }; timers.push(t); return t; };
globalThis.clearTimeout = (t) => { if (t) t.dead = true; };
const runTimers = () => { const due = timers.splice(0, timers.length); for (const t of due) if (!t.dead) t.fn(); };
const flush = async () => { for (let i = 0; i < 20; i++) { runTimers(); await new Promise((r) => setImmediate(r)); } };

const listeners = new Map();
const fakeEl = () => ({
  classList: { add() {}, remove() {}, contains: () => false }, style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0,
  append() {}, remove() {}, animate: () => ({ finished: Promise.resolve(), cancel() {} }),
  addEventListener() {}, setAttribute() {}, getAttribute: () => null, removeAttribute() {},
  querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
  focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {},
  get textContent() { return String(this.innerHTML || '').replace(/<[^>]*>/g, ' ').trim(); },
  set textContent(v) { this.innerHTML = v; },
});
const makeView = (boxes) => ({
  _html: '', renders: 0,
  get innerHTML() { return this._html; },
  set innerHTML(v) { this._html = v; this.renders += 1; },
  querySelector: () => null,
  querySelectorAll: (s) => (s === 'input[data-draft]' ? boxes.filter((b) => b.dataset.draft !== undefined) : []),
  contains: (n) => boxes.includes(n),
  closest: () => null,
});
const tuneBoxes = [], paramsBoxes = [];
const tuneView = makeView(tuneBoxes), paramsView = makeView(paramsBoxes);
const attrNode = () => ({ attrs: {}, removeAttribute(k) { delete this.attrs[k]; }, setAttribute(k, v) { this.attrs[k] = String(v); } });
const paramsSave = attrNode(), paramsRevert = attrNode();
const paramsBadge = { className: '', textContent: '' };
paramsView.querySelector = (s) => (s === '#params-save' ? paramsSave : s === '[data-action="params-revert"]' ? paramsRevert : s === '#params-dirty' ? paramsBadge : null);
const main = { scrollTop: 0 };
const advNode = { open: false };
const toasts = fakeEl();
const fakeSettings = {};
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener: (type, fn) => { listeners.set(type, [...(listeners.get(type) || []), fn]); },
  querySelector: (s) => (s === '[data-view=tuning]' ? tuneView : s === '[data-view=params]' ? paramsView : s === '#main' ? main : s === '#toasts' ? toasts : s === '#params-advanced' ? advNode : null),
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
  getElementById: () => null,
};
globalThis.location = { hash: '#/prepare/config' };
const fire = (type, e) => { for (const fn of listeners.get(type) || []) fn(e); };

const REPO = 'o/r';
let seq = 0, FILE = 'm.gguf', ID = `${REPO}/main/${FILE}`;
const launchFile = { schemaVersion: 1, model: ID, engine: 'polystrata', preset: 'balanced', context: 8192, alias: null, embedding: false, extra_args: [], tuning: {} };
const catalog = ['context', 'preset', 'gpu_layers', 'alias', 'embedding', 'tuning.cache_type', 'tuning.threads', 'tuning.batch', 'tuning.parallel', 'tuning.conversation_cache_mib', 'tuning.vram_reserve_mib', 'tuning.drafting', 'tuning.devices', 'extra_args']
  .map((key) => ({ key, group: 'basics', label: `params.field.${key.replace('tuning.', '')}`, description: `params.field.${key.replace('tuning.', '')}.why`, supported: true, unit: 'none' }));
let settings = { presets: {} };
let launch = { ...launchFile, extra_args: [] };
const hubCalls = [], calls = [], writes = [];

globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args?.req || {};
      calls.push([cmd, req]);
      if (cmd === 'settings_set') { settings = { ...settings, ...req.patch }; return settings; }
      if (cmd === 'settings_get') return settings;
      if (cmd === 'hub_probe') return { layers: 32, ctx_train: 32768, kv_heads: 8, head_dim: 64 };
      if (cmd === 'instance_start') return { state: 'starting' };
      if (cmd === 'hub_call') {
        hubCalls.push(req);
        const ok = (body) => ({ status: 200, body });
        if (req.path === '/models') return ok({ data: [] });
        if (req.path === '/models/settings') return ok({ settings: { profiles: [], default_profile: '' }, model: {} });
        if (req.path === '/models/fit') return ok({ report: { fits: true, need_vram_bytes: 6e9, need_ram_bytes: 8e9, extras: [], gpus: { memory_known: true, total_mib: 12288, single: false, requested_cards: 1, effective_names: ['GPU'] } } });
        if (req.path === '/models/params' && req.method === 'GET') return ok({ exists: true, file: { ...launch }, fingerprint: 'fp-1', path: 'C:/tmp/params/m.gguf.launch.json' });
        if (req.path === '/models/params' && req.method === 'POST') { writes.push(req.body); launch = { ...req.body.file }; return ok({ file: req.body.file, fingerprint: 'fp-2', path: 'C:/tmp/params/m.gguf.launch.json' }); }
        if (req.path === '/params/catalog') return ok({ params: catalog, owned_flags: [] });
        return ok({});
      }
      return {};
    },
  },
  event: { listen: async () => {} },
};

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-extra-input-'));
for (const f of ['motion.js', 'util.js', 'routes.js', 'i18n.js', 'api.js', 'store.js', 'downloadreg.js', 'libroot.js', 'hub.js', 'visionstate.js', 'ctxlen.js', 'extraargs.js', 'kv.js', 'yarn.js', 'compose.js', 'numinput.js', 'ninfercmd.js']) {
  writeFileSync(path.join(dir, f), readFileSync(path.join(js, f), 'utf8'));
}
cpSync(path.join(js, 'screens'), path.join(dir, 'screens'), { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const fileUrl = (n) => new URL(`file:///${path.join(dir, n).replace(/\\/g, '/')}`);
const store = await import(fileUrl('store.js'));
const hub = await import(fileUrl('hub.js'));
const compose = await import(fileUrl('compose.js'));
const tuning = await import(fileUrl(path.join('screens', 'tuning.js')));
const params = await import(fileUrl(path.join('screens', 'params.js')));
const { S } = store;
// the shell's IME-safe input fan-out (main.js)
compose.watchInput(document, (e) => { tuning.onInput?.(e); params.onInput?.(e); });

const extraBox = (id, value = '') => ({
  id, tagName: 'INPUT', type: 'text', dataset: { p: 'extra_args' }, value,
  closest: (s) => (s === '[data-view=params]' ? paramsView : s === '[data-view=tuning]' ? tuneView : null),
});
const fits = () => hubCalls.filter((c) => c.path === '/models/fit');
const btn = () => ({ dataset: {}, classList: { add() {}, remove() {} }, addEventListener() {} });

async function reset() {
  timers.length = 0;
  tuneBoxes.length = 0; paramsBoxes.length = 0;
  hubCalls.length = 0; calls.length = 0; writes.length = 0;
  tuneView.renders = 0; paramsView.renders = 0;
  paramsSave.attrs = {}; paramsRevert.attrs = {}; paramsBadge.className = ''; paramsBadge.textContent = ''; advNode.open = false;
  settings = { presets: {} };
  FILE = `m-${++seq}.gguf`; ID = `${REPO}/main/${FILE}`;
  launch = { ...launchFile, model: ID, extra_args: [] };
  S.library = [{ id: `${REPO}@main`, repo: REPO, revision: 'main', files: [{ id: ID, name: FILE, kind: 'model' }] }];
  S.current = { repo: REPO, file: FILE, engine: 'polystrata', revision: 'main' };
  S.settings = settings;
  S.instance = { state: 'stopped' };
  S.hw = { gpus: [{ name: 'GPU', vram_gb: 12, engine_index: 0 }] };
  S.cards.set(REPO, { repo: REPO, name: 'R', moe: false, engines: ['polystrata'], recommended: 0, files: [{ name: FILE, size_gb: 4, quant: 'q4', verdict: { ctx: 8192, gpu_layers: 99, cpu_moe: false } }] });
  hub.H.meta.clear(); hub.H.models.clear(); hub.H.ready = false; hub.H.loading = false; hub.H.error = null; hub.H.fits.clear(); hub.H.fitBusy.clear();
  document.activeElement = null;
}

async function setup(screen) {
  await reset();
  if (screen === 'params') {
    globalThis.location.hash = `#/models/params/${encodeURIComponent(ID)}`;
    await params.render();
  } else {
    globalThis.location.hash = '#/prepare/config';
    await tuning.render();
  }
  await flush();
  if (screen === 'params') paramsView.renders = 0; else tuneView.renders = 0;
  hubCalls.length = 0; calls.length = 0; writes.length = 0;
  hub.H.fits.clear(); hub.H.fitBusy.clear();
  timers.length = 0;
}

/** One key at a time, letting the screen's own timers run between keys (the slow-typing case). */
function typeSlowly(box, text, screen, afterKey = () => {}) {
  for (const ch of text) {
    box.value += ch;
    screen.onInput({ target: box });
    runTimers();
    afterKey(ch);
  }
}

for (const which of ['params', 'tuning']) {
  const screen = which === 'params' ? params : tuning;
  const view = which === 'params' ? paramsView : tuneView;
  const boxes = which === 'params' ? paramsBoxes : tuneBoxes;
  const render = () => (which === 'params' ? params.render() : tuning.render());

  test(`${which}: slow extra-argument typing keeps the box, schedules no redraw and asks nothing`, async () => {
    await setup(which);
    const b = extraBox('p-extra_args');
    boxes.push(b);
    const seen = [];
    typeSlowly(b, '--temp 0.7 -n 512', screen, () => seen.push(b.value));
    await flush();
    assert.deepEqual(seen, ['-', '--', '--t', '--te', '--tem', '--temp', '--temp ', '--temp 0', '--temp 0.', '--temp 0.7', '--temp 0.7 ', '--temp 0.7 -', '--temp 0.7 -n', '--temp 0.7 -n ', '--temp 0.7 -n 5', '--temp 0.7 -n 51', '--temp 0.7 -n 512']);
    assert.equal(view.renders, 0, 'no page redraw between keys');
    assert.equal(fits().length, 0, 'no /models/fit request between keys');
    assert.equal(writes.length, 0, 'no write between keys');
    assert.equal(timers.length, 0, 'no 120ms redraw left pending');
    assert.equal(b.value, '--temp 0.7 -n 512', 'every key, including spaces, stayed in the field');
  });

  test(`${which}: explicit Save takes the typed extra arguments even before a redraw`, async () => {
    await setup(which);
    const b = extraBox('p-extra_args');
    boxes.push(b);
    typeSlowly(b, '--temp 0.7 -n 512', screen);
    assert.equal(timers.length, 0);
    if (which === 'params') {
      await params.actions['params-save'](btn());
      assert.equal(writes.length, 1, 'one save writes once');
      assert.deepEqual(writes[0].file.extra_args, ['--temp', '0.7', '-n', '512']);
      assert.equal(calls.filter(([c]) => c === 'instance_start').length, 0, 'Save does not start or restart an engine');
    } else {
      await tuning.actions['tune-save'](btn()).catch(() => {});
      const write = calls.filter(([c]) => c === 'settings_set').at(-1);
      assert.ok(write, 'the tuning Save wrote');
      assert.deepEqual(write[1].patch.presets[REPO][FILE].extra_args, ['--temp', '0.7', '-n', '512']);
      assert.equal(calls.filter(([c]) => c === 'instance_start').length, 0, 'Save does not start or restart an engine');
    }
  });

  test(`${which}: an invalid commit restores the last good list, refreshes derived controls and keeps the error`, async () => {
    await setup(which);
    const b = extraBox('p-extra_args', '');
    boxes.push(b);
    typeSlowly(b, '--ctx-size 4096', screen);
    await flush();
    assert.equal(timers.length, 0);
    if (which === 'params') advNode.open = true;
    b.value += ' "';
    screen.onInput({ target: b });
    assert.equal(timers.length, 0, 'invalid text is not redrawn either');
    screen.onChange({ target: b });
    assert.equal(b.value, '--ctx-size 4096', 'the box returns to the last legal arguments');
    assert.equal(timers.length, 1, 'the commit asks for one refresh of the derived controls');
    await flush();
    assert.ok(view.renders > 0, 'the command preview / estimate / conflict notice were redrawn');
    assert.match(view._html, /id="extra-err" role="alert">/, 'the refusal sentence stays beside the restored field');
    assert.match(view._html, /unterminated|extra\.unterminated_quote/, 'with the parser own refusal');
    if (which === 'params') {
      assert.ok(view._html.includes('id="params-advanced" open'), 'the advanced fold stays open with the error and field visible');
      assert.ok(view._html.includes('id="params-raw-conflict"'), 'the raw flag conflict notice is shown');
      assert.ok(view._html.includes('data-action="params-raw-drop" data-k="ctx"'), 'with its resolution control');
      assert.ok(view._html.includes('data-action="params-raw-use" data-k="ctx"'), 'and the keep-raw control');
    } else {
      assert.match(view._html, /--ctx-size 4096/, 'the command preview uses the restored last-good arguments');
    }
    assert.equal(writes.length, 0);
  });

  test(`${which}: Enter on invalid extra arguments keeps the refusal and restores the field on redraw`, async () => {
    await setup(which);
    const b = extraBox('p-extra_args', '');
    boxes.push(b);
    typeSlowly(b, '--temp 0.7', screen);
    await flush();
    if (which === 'params') advNode.open = true;
    b.value += ' "';
    screen.onInput({ target: b });
    screen.onKey({ key: 'Enter', target: b });
    assert.equal(timers.length, 1, 'the rejected Enter asks for one refresh');
    await flush();
    assert.ok(view.renders > 0);
    assert.match(view._html, /value="--temp 0\.7"/, 'the redrawn field shows the last good arguments');
    assert.match(view._html, /id="extra-err" role="alert">/, 'the refusal sentence stays visible after the redraw');
    if (which === 'params') assert.ok(view._html.includes('id="params-advanced" open'), 'the advanced fold stays open');
    assert.equal(writes.length, 0);
  });

  test(`${which}: Enter commits the extra arguments, an IME candidate Enter does not`, async () => {
    await setup(which);
    const b = extraBox('p-extra_args');
    boxes.push(b);
    typeSlowly(b, '--temp 0.7', screen);
    screen.onKey({ key: 'Enter', target: b, isComposing: true });
    assert.equal(timers.length, 0, 'an input method candidate Enter is not a commit');
    screen.onKey({ key: 'Enter', target: b });
    assert.equal(timers.length, 1, 'Enter asks for the one commit redraw');
    await flush();
    assert.ok(view.renders > 0);
  });

  test(`${which}: synthetic IME composition input schedules no redraw and a second composition survives`, async () => {
    await setup(which);
    const b = extraBox('p-extra_args', '--arg');
    boxes.push(b);
    document.activeElement = b;
    const composeEvent = (type, data, value, isComposing) => {
      if (value != null) b.value = value;
      fire(type, { type, target: b, data: data || '', isComposing });
    };
    composeEvent('compositionstart', '', null, true);
    b.value = '--argzhong';
    composeEvent('input', 'zhong', null, true);
    runTimers();
    await flush();
    composeEvent('compositionend', '中', '--arg中', false);
    runTimers();
    await flush();
    assert.equal(view.renders, 0, 'committed composition text does not redraw the page');
    assert.equal(timers.length, 0);
    composeEvent('compositionstart', '', null, true);
    b.value = '--arg中hao';
    composeEvent('input', 'hao', null, true);
    runTimers();
    await flush();
    composeEvent('compositionend', '好', '--arg中好', false);
    runTimers();
    await flush();
    assert.equal(b.value, '--arg中好');
    assert.equal(view.renders, 0);
    assert.equal(fits().length, 0);
  });

  if (which === 'params') test('params: valid extra args enable Save and Revert immediately, clearing them disables both', async () => {
    await setup('params');
    const b = extraBox('p-extra_args');
    boxes.push(b);
    params.onInput({ target: b });
    b.value = '--temp 0.7';
    params.onInput({ target: b });
    assert.equal(paramsSave.attrs['aria-disabled'], undefined, 'the first click on Save is not refused');
    assert.equal(paramsRevert.attrs['aria-disabled'], undefined, 'the first click on Revert is not refused');
    assert.match(paramsBadge.textContent, /unsaved|not saved/i);
    assert.equal(paramsView.renders, 0);
    b.value = '';
    params.onInput({ target: b });
    assert.equal(paramsSave.attrs['aria-disabled'], 'true');
    assert.equal(paramsRevert.attrs['aria-disabled'], 'true');
  });

  test(`${which}: store updates do not replace the extra arguments field while it is focused`, async () => {
    await setup(which);
    const b = extraBox('p-extra_args', '--temp 0.7');
    boxes.push(b);
    document.activeElement = b;
    screen.onInput({ target: b });
    screen.update('instance');
    await flush();
    screen.update('hub');
    await flush();
    assert.equal(view.renders, 0, 'the focused field was not replaced by a background update');
    assert.equal(b.value, '--temp 0.7');
  });

  test(`${which}: a deferred store update replays when the focused extra arguments field is left unchanged`, async () => {
    await setup(which);
    const b = extraBox('p-extra_args', '--temp 0.7');
    boxes.push(b);
    document.activeElement = b;
    screen.update('instance');
    await flush();
    assert.equal(view.renders, 0, 'the update waits while the box has focus');
    // leaving an unchanged text box fires no change event; focusout alone must replay the deferred update
    document.activeElement = null;
    fire('focusout', { target: b });
    await flush();
    assert.ok(view.renders > 0, 'the deferred running/stopped state was drawn after focusout');
  });
}
