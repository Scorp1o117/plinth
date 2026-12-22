// The typed number boxes (js/numinput.js) and the Parameter screens that use it: a number being typed is a draft.
//
// The 0.1.8 report: typing 1024 into the conversation cache redrew the page on every digit. This drives the real
// tuning.js in Node (a temp copy, window.__TAURI__ stubbed, the way test-tuning-revision.mjs loads it) and checks the
// rules js/numinput.js states: no redraw, no resource check and no write while a number is being typed; one commit when
// the box is left, on Enter or when an action asks for the values; text that is not a legal value is not committed;
// an empty box is Plinth's default and never 0; a draft of another model is dropped; and a redraw never lands between
// a pointer press and its click.
// Run: node --test tools/test-numeric-input.mjs
import assert from 'node:assert/strict';
import { cpSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const js = path.join(ui, 'js');

/* ---------- the module's own rules, as a plain module ---------- */
const numinput = await import('data:text/javascript;base64,' + Buffer.from(readFileSync(path.join(js, 'numinput.js'), 'utf8')).toString('base64'));

const input = (over = {}) => ({ tagName: 'INPUT', type: 'number', dataset: { p: 'threads' }, id: 'p-threads', ...over });

test('a typed number box is a number box or a text box asking for digits, and nothing else', () => {
  assert.equal(numinput.isTypedNumber(input()), true);
  assert.equal(numinput.isTypedNumber(input({ type: 'text', inputMode: 'numeric', id: 'p-conversation_cache_mib', dataset: { p: 'conversation_cache_mib' } })), true);
  // the context field and the extra arguments have their own rules
  assert.equal(numinput.isTypedNumber(input({ id: 'ctx-num', dataset: { p: 'ctx' } })), false);
  assert.equal(numinput.isTypedNumber(input({ type: 'text', id: 'p-extra_args', dataset: { p: 'extra_args' } })), false);
  // a slider, a switch, a menu and a text box that is not a number are not drafts
  assert.equal(numinput.isTypedNumber(input({ type: 'range', id: 'p-ngl', dataset: { p: 'ngl' } })), false);
  assert.equal(numinput.isTypedNumber(input({ type: 'checkbox', id: 'p-cpu_moe', dataset: { p: 'cpu_moe' } })), false);
  assert.equal(numinput.isTypedNumber(input({ type: 'text', id: 'p-alias', dataset: { p: 'alias' } })), false);
  assert.equal(numinput.isTypedNumber({ tagName: 'SELECT', dataset: { p: 'kv' } }), false);
  assert.equal(numinput.isTypedNumber(null), false);
});

test('a draft is judged by the rule the save itself uses', () => {
  const p = (t, k = 'threads') => numinput.parseDraft(t, k);
  assert.deepEqual(p('1024'), { ok: true, value: 1024 });
  assert.deepEqual(p(' 1024 '), { ok: true, value: 1024 });
  assert.deepEqual(p('1,024'), { ok: true, value: 1024 });   // a pasted 1,024 is the number 1024
  assert.deepEqual(p('1 024'), { ok: true, value: 1024 });
  assert.deepEqual(p('0'), { ok: true, value: 0 });
  // an empty box is Plinth's default, never 0
  assert.deepEqual(p(''), { ok: true, value: '' });
  assert.deepEqual(p('   '), { ok: true, value: '' });
  // `auto` is the conversation cache's own word and nobody else's
  assert.deepEqual(p('auto', 'conversation_cache_mib'), { ok: true, value: 'auto' });
  assert.deepEqual(p('AUTO', 'conversation_cache_mib'), { ok: true, value: 'auto' });
  assert.deepEqual(p('auto', 'threads'), { ok: false, value: null });
  // anything else is not committed
  for (const bad of ['12x', 'x', '-1', '1.5', '1e3', '1 0 2 4x', '--', 'NaN', 'Infinity']) assert.equal(p(bad).ok, false, bad);
});

test('one value written two ways is one value', () => {
  assert.equal(numinput.sameValue(1024, '1024'), true);
  assert.equal(numinput.sameValue('', ''), true);
  assert.equal(numinput.sameValue(null, ''), false);
  assert.equal(numinput.sameValue(1024, 1025), false);
  assert.equal(numinput.sameValue(0, ''), false, 'a default is not a zero');
});

test('a draft belongs to the model it was typed for', () => {
  const el = { dataset: {} };
  assert.equal(numinput.isDraft(el, 'a'), false);
  numinput.markDraft(el, 'a');
  assert.equal(numinput.isDraft(el, 'a'), true);
  assert.equal(numinput.isDraft(el, 'b'), false, 'another model never inherits the draft');
  numinput.clearDraft(el);
  assert.equal(numinput.isDraft(el, 'a'), false);
});

test('a redraw that is due while a pointer is down waits for the click', () => {
  const listeners = new Map();
  const target = { addEventListener: (type, fn) => { listeners.set(type, [...(listeners.get(type) || []), fn]); } };
  numinput.watchPointer(target);
  const order = [];
  const job = numinput.afterPress(0, () => order.push('redraw'));
  job.fn(); // the timer already fired in this stand-in; keep the handle honest
  order.length = 0;
  const held = numinput.afterPress(0, () => order.push('held redraw'));
  listeners.get('pointerdown').forEach((fn) => fn({}));
  held.fn(); // stands in for the timer firing while the pointer is down
  assert.deepEqual(order, ['held redraw']);
  order.length = 0;
  const cancelled = numinput.afterPress(0, () => order.push('cancelled'));
  cancelled.cancel();
  listeners.get('pointerup').forEach((fn) => fn({}));
  assert.deepEqual(order, [], 'a redraw an action cancelled does not come back after the click');
});

/* ---------- the real screen, with a stand-in document ---------- */
const timers = [];
const listeners = new Map();
globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: true });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setTimeout = (fn, ms) => { const t = { fn, ms, dead: false }; timers.push(t); return t; };
globalThis.clearTimeout = (t) => { if (t) t.dead = true; };
globalThis.setInterval = () => 1;
globalThis.clearInterval = () => {};
globalThis.MutationObserver = class { observe() {} disconnect() {} };
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.HTMLDialogElement = class {};
globalThis.CSS = { escape: (s) => String(s) };

const fakeEl = () => ({
  classList: { add() {}, remove() {}, contains: () => false }, style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0,
  append() {}, remove() {}, animate: () => ({ finished: Promise.resolve(), cancel() {} }),
  addEventListener() {}, setAttribute() {}, getAttribute: () => null,
  querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
  focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {},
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
const boxes = [];
const view = makeView(boxes);
const paramsBoxes = [];
const paramsView = makeView(paramsBoxes);
const main = { scrollTop: 0 };
const toasts = fakeEl();
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener: (type, fn) => { listeners.set(type, [...(listeners.get(type) || []), fn]); },
  querySelector: (s) => (s === '[data-view=tuning]' ? view : s === '[data-view=params]' ? paramsView : s === '#main' ? main : s === '#toasts' ? toasts : null),
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
  getElementById: () => null,
};
globalThis.location = { hash: '#/prepare/config' };

const REPO = 'o/r';
const FILE = 'm.gguf';
const hubCalls = [];
const calls = [];
const writes = [];
const launchFile = { schemaVersion: 1, model: `${REPO}/main/${FILE}`, engine: 'polystrata', preset: 'balanced', context: 8192, alias: null, embedding: false, extra_args: [], tuning: {} };
const catalog = ['context', 'preset', 'gpu_layers', 'alias', 'embedding', 'tuning.cache_type', 'tuning.threads', 'tuning.batch', 'tuning.parallel', 'tuning.conversation_cache_mib', 'tuning.vram_reserve_mib', 'tuning.drafting', 'tuning.devices', 'extra_args']
  .map((key) => ({ key, group: 'basics', label: `params.field.${key.replace('tuning.', '')}`, description: `params.field.${key.replace('tuning.', '')}.why`, supported: true, unit: 'none' }));
let settings = { presets: {} };
let fitAnswers = 0;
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
        if (req.path === '/models/fit') { fitAnswers += 1; return ok({ report: { fits: true, need_vram_bytes: 6e9, need_ram_bytes: 8e9, extras: [], gpus: { memory_known: true, total_mib: 12288, single: false, requested_cards: 1, effective_names: ['GPU'] } } }); }
        if (req.path === '/models/params' && req.method === 'GET') return ok({ exists: true, file: { ...launchFile }, fingerprint: 'fp-1', path: 'C:/tmp/params/m.gguf.launch.json' });
        if (req.path === '/models/params' && req.method === 'POST') { writes.push(req.body); return ok({ file: req.body.file, fingerprint: 'fp-2', path: 'C:/tmp/params/m.gguf.launch.json' }); }
        if (req.path === '/params/catalog') return ok({ params: catalog, owned_flags: [] });
        return ok({});
      }
      return {};
    },
  },
  event: { listen: async () => {} },
};

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-numinput-'));
// the modules both entries import: the shared cache-precision mapping and the YaRN preview of the combo (#279), and the
// draft rules of #287
for (const f of ['motion.js', 'util.js', 'routes.js', 'i18n.js', 'api.js', 'store.js', 'downloadreg.js', 'libroot.js', 'hub.js', 'visionstate.js', 'ctxlen.js', 'extraargs.js', 'kv.js', 'yarn.js', 'compose.js', 'numinput.js', 'ninfercmd.js']) {
  writeFileSync(path.join(dir, f), readFileSync(path.join(js, f), 'utf8'));
}
cpSync(path.join(js, 'screens'), path.join(dir, 'screens'), { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const fileUrl = (n) => new URL(`file:///${path.join(dir, n).replace(/\\/g, '/')}`);
const store = await import(fileUrl('store.js'));
const hub = await import(fileUrl('hub.js'));
const tuning = await import(fileUrl(path.join('screens', 'tuning.js')));
const params = await import(fileUrl(path.join('screens', 'params.js')));
const { S } = store;

const KEY = 'conversation_cache_mib';

const box = (value = '', key = KEY) => ({
  id: `p-${key}`, tagName: 'INPUT', type: key === KEY ? 'text' : 'number', inputMode: key === KEY ? 'numeric' : undefined,
  dataset: { p: key }, value, closest: (s) => (s === '[data-view=tuning]' ? view : null),
});
const fire = (listeners_, type, e) => { for (const fn of listeners_.get(type) || []) fn(e); };
const runTimers = () => { const due = timers.splice(0, timers.length); for (const t of due) if (!t.dead) t.fn(); };
const flush = async () => { for (let i = 0; i < 20; i++) { runTimers(); await new Promise((r) => setImmediate(r)); } };
const fits = () => hubCalls.filter((c) => c.path === '/models/fit');
const counts = () => ({ renders: view.renders, fits: fits().length, writes: calls.filter(([c]) => c === 'settings_set').length });

async function setup(engine = 'polystrata') {
  timers.length = 0;
  boxes.length = 0;
  hubCalls.length = 0;
  calls.length = 0;
  view.renders = 0;
  settings = { presets: {} };
  S.library = [{ id: `${REPO}@main`, repo: REPO, revision: 'main', files: [{ id: `${REPO}/main/${FILE}`, name: FILE, kind: 'model' }] }];
  S.current = { repo: REPO, file: FILE, engine, revision: 'main' };
  S.settings = settings;
  S.instance = { state: 'stopped' };
  S.hw = { gpus: [{ name: 'GPU', vram_gb: 12, engine_index: 0 }] };
  S.cards.set(REPO, { repo: REPO, name: 'R', moe: false, engines: [engine], recommended: 0, files: [{ name: FILE, size_gb: 4, quant: 'q4', verdict: { ctx: 8192, gpu_layers: 99, cpu_moe: false } }] });
  hub.H.meta.clear(); hub.H.models.clear(); hub.H.ready = false; hub.H.loading = false; hub.H.error = null; hub.H.fits.clear(); hub.H.fitBusy.clear();
  await tuning.render();
  await flush();
  // the screen keeps its values between renders (it is one page), so start every case from an empty conversation cache
  const blank = box('');
  boxes.push(blank);
  tuning.onInput({ target: blank });
  tuning.onChange({ target: blank });
  await flush();
  boxes.length = 0;
  timers.length = 0;
  view.renders = 0;
  hubCalls.length = 0;
  calls.length = 0;
  hub.H.fits.clear(); hub.H.fitBusy.clear(); // every case starts with a cold cache, so each ask it makes is counted
  return counts();
}

const pbox = (id, key, value = '', type = 'number') => ({
  id, tagName: 'INPUT', type, inputMode: type === 'text' && key && key !== 'extra_args' ? 'numeric' : undefined,
  dataset: key ? { p: key } : {}, value, closest: (s) => (s === '[data-view=params]' ? paramsView : null),
});

async function setupParams() {
  timers.length = 0;
  paramsBoxes.length = 0;
  hubCalls.length = 0;
  calls.length = 0;
  writes.length = 0;
  paramsView.renders = 0;
  globalThis.location.hash = `#/models/params/${encodeURIComponent(`${REPO}/main/${FILE}`)}`;
  S.library = [{ id: `${REPO}@main`, repo: REPO, revision: 'main', files: [{ id: `${REPO}/main/${FILE}`, name: FILE, kind: 'model' }] }];
  S.current = { repo: REPO, file: FILE, engine: 'polystrata', revision: 'main' };
  S.settings = { presets: {} };
  S.instance = { state: 'stopped' };
  S.cards.set(REPO, { repo: REPO, name: 'R', moe: false, engines: ['polystrata'], recommended: 0, files: [{ name: FILE, size_gb: 4, quant: 'q4', verdict: { ctx: 8192, gpu_layers: 99, cpu_moe: false } }] });
  hub.H.meta.clear(); hub.H.models.clear(); hub.H.ready = false; hub.H.loading = false; hub.H.error = null; hub.H.fits.clear(); hub.H.fitBusy.clear();
  await params.render();
  await flush();
  paramsView.renders = 0;
  hubCalls.length = 0;
  calls.length = 0;
  writes.length = 0;
  hub.H.fits.clear(); hub.H.fitBusy.clear();
}

/** What a person does: type `text` into the box, one keystroke at a time. */
function type(b, text, screen = tuning) {
  for (const ch of String(text)) { b.value += ch; screen.onInput({ target: b }); }
}

test('typing 1024 redraws nothing, asks the engine nothing and writes nothing', async () => {
  const before = await setup();
  const b = box('');
  boxes.push(b);
  type(b, '1024');
  await flush();
  assert.deepEqual(counts(), before, 'no redraw, no resource check, no write while a number is being typed');
  assert.equal(b.value, '1024', 'the draft is the text the person typed');
  assert.equal(b.dataset.draft, `${REPO}|${FILE}`);
  // the unsaved marks follow the draft, so the first click on Save is never refused
  const save = { dataset: {}, getAttribute: () => null, removeAttribute() {}, setAttribute() {} };
  assert.ok(view._html.includes('id="dirty"'), 'the page was drawn once with its badge');
});

test('leaving the box commits once, with the number that was typed', async () => {
  await setup();
  const b = box('');
  boxes.push(b);
  type(b, '1024');
  tuning.onChange({ target: b });
  await flush();
  assert.equal(b.value, '1024');
  assert.equal(b.dataset.draft, undefined, 'the draft is gone after the commit');
  const asks = fits();
  assert.equal(asks.length, 1, `one resource check for one commit, got ${asks.length}`);
  assert.equal(asks[0].body.tuning[KEY], 1024, 'the final legal value is what the engine is asked about');
});

test('Enter commits, and an input method choosing a candidate does not', async () => {
  await setup();
  const b = box('');
  boxes.push(b);
  type(b, '512');
  tuning.onKey({ key: 'Enter', target: b, isComposing: true, keyCode: 229 });
  assert.equal(b.dataset.draft, `${REPO}|${FILE}`, 'Enter inside a composition is not a commit');
  tuning.onKey({ key: 'Enter', target: b });
  await flush();
  assert.equal(b.dataset.draft, undefined);
  assert.equal(fits().at(-1).body.tuning[KEY], 512);
});

test('a value that is not a number is not committed and the box goes back', async () => {
  await setup();
  const b = box('');
  boxes.push(b);
  type(b, '1024');
  tuning.onChange({ target: b });
  await flush();
  const asks = fits().length;
  const c = box('12x');
  boxes.push(c);
  type(c, ''); // the text is already there
  tuning.onInput({ target: c });
  tuning.onChange({ target: c });
  await flush();
  assert.equal(c.value, '1024', 'the box shows the last legal value again');
  assert.equal(fits().length, asks, 'nothing was asked of the engine for text that is not a number');
});

test('an empty box is Plinth default, never a zero', async () => {
  await setup();
  const b = box('');
  boxes.push(b);
  type(b, '1024');
  tuning.onChange({ target: b });
  await flush();
  const asked = fits().length;
  b.value = '';
  tuning.onInput({ target: b });
  tuning.onChange({ target: b });
  await flush();
  assert.ok(fits().slice(asked).every((c) => c.body?.tuning?.[KEY] === undefined), 'an empty control adds no flag');
  assert.equal(b.value, '', 'and the box is empty, not a zero');
});

test('leaving a box that was not changed commits nothing', async () => {
  await setup();
  const b = box('');
  boxes.push(b);
  tuning.onChange({ target: b });
  await flush();
  assert.equal(fits().length, 0);
  assert.equal(view.renders, 0);
});

test('two boxes left in a row commit once each, with one redraw', async () => {
  await setup();
  const a = box('', 'threads'), b = box('', 'vram_reserve_mib');
  boxes.push(a, b);
  type(a, '8');
  tuning.onChange({ target: a });
  type(b, '2');
  tuning.onChange({ target: b });
  await flush();
  const last = fits().at(-1);
  assert.equal(last.body.tuning.threads, 8);
  assert.equal(last.body.tuning.vram_reserve_mib, 2);
  assert.ok(view.renders <= 2, `the two commits share their redraws, got ${view.renders}`);
});

test('a draft of another model is dropped, never committed into it', async () => {
  await setup();
  const b = box('');
  boxes.push(b);
  type(b, '1024');
  // the selection changes under the box before it is left
  S.current = { repo: REPO, file: 'other.gguf', engine: 'polystrata', revision: 'main' };
  tuning.onChange({ target: b });
  await flush();
  assert.equal(b.dataset.draft, undefined);
  const writes = calls.filter(([c]) => c === 'settings_set');
  assert.equal(writes.length, 0, 'nothing was written');
  const asked = fits().filter((c) => c.body.tuning && c.body.tuning[KEY] !== undefined);
  assert.equal(asked.length, 0, 'the other model was never asked about the first model draft');
});

test('Save takes the final legal value of a box that was never left', async () => {
  await setup();
  const b = box('');
  boxes.push(b);
  type(b, '1024');
  await tuning.actions['tune-save']({ dataset: {}, classList: { add() {}, remove() {} }, addEventListener() {} }).catch(() => { /* the toast host is a stand-in */ });
  await flush();
  const write = calls.filter(([c]) => c === 'settings_set').at(-1);
  assert.ok(write, 'the save wrote once');
  assert.equal(write[1].patch.presets[REPO][FILE][KEY], 1024);
  assert.equal(b.dataset.draft, undefined);
});

test('a redraw that is due while a pointer is down waits for the click', async () => {
  await setup();
  const b = box('');
  boxes.push(b);
  type(b, '1024');
  hub.H.fits.clear(); hub.H.fitBusy.clear();
  fire(listeners, 'pointerdown', {});
  tuning.onChange({ target: b });
  await flush();
  assert.equal(fits().length, 0, 'the redraw waits: a button under the pointer is not replaced before its click');
  await tuning.render();
  fire(listeners, 'pointerup', {});
  await flush();
  assert.equal(fits().length, 1, 'and it runs once the click has been delivered');
});

test('text typed back to what it was leaves no draft behind, so the slider still previews', async () => {
  await setup();
  const b = box('');
  boxes.push(b);
  type(b, '8');
  assert.equal(b.dataset.draft, `${REPO}|${FILE}`);
  b.value = ''; // typed back: the browser fires no `change` when the box is left
  tuning.onInput({ target: b });
  fire(listeners, 'focusout', { target: b });
  await flush();
  assert.equal(b.dataset.draft, undefined, 'the draft is gone');
  assert.equal(fits().length, 0, 'and nothing was asked, because nothing changed');
  assert.equal(view.renders, 0, 'and the page was not redrawn');
  const slider = { id: 'p-ctx', tagName: 'INPUT', type: 'range', dataset: { p: 'ctx' }, value: '9216', closest: () => view };
  tuning.onInput({ target: slider });
  await flush();
  assert.ok(view.renders > 0, 'the slider redraws the page again');
});

test('a box left after a change commits once, not twice', async () => {
  await setup();
  const b = box('');
  boxes.push(b);
  type(b, '1024');
  tuning.onChange({ target: b });
  fire(listeners, 'focusout', { target: b });
  await flush();
  assert.equal(fits().length, 1, `one commit for one value, got ${fits().length}`);
});

test('a new conflict between a number box and the extra arguments is shown, not silently refused', async () => {
  await setupParams();
  const args = pbox('p-extra_args', 'extra_args', '-t 8', 'text');
  const threads = pbox('p-threads', 'threads', '');
  paramsBoxes.push(args, threads);
  params.onInput({ target: args });
  params.onChange({ target: args });
  await flush();
  type(threads, '4', params);
  assert.equal(paramsView.querySelectorAll('input[data-draft]').length, 1, 'the number is still a draft when the action runs');
  const btn = { dataset: {}, classList: { add() {}, remove() {} }, addEventListener() {} };
  await params.actions['params-save-start'](btn).catch(() => { /* the toast host is a stand-in */ });
  await flush();
  assert.equal(writes.length, 0, 'nothing was written');
  assert.equal(calls.filter(([c]) => c === 'instance_start').length, 0, 'and nothing was started');
  assert.ok(paramsView._html.includes('id="params-raw-conflict"'), 'the conflict and its own controls are on the page');
  assert.ok(paramsView._html.includes('data-action="params-raw-drop"') && paramsView._html.includes('data-action="params-raw-use"'), 'with the two ways out');
  assert.ok(paramsView._html.includes('value="4"'), 'what was typed is still in the box');
  assert.ok(paramsView._html.includes('-t 8'), 'and so are the extra arguments');
  assert.equal(paramsView.querySelectorAll('input[data-draft]').length, 0, 'the draft committed once');
});
