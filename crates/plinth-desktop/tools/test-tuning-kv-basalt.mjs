// Issue #279: the older Prepare-configured surface (`screens/tuning.js`) is not a leftover. `main.js` draws it for
// `#/prepare/config` when a selection has a file but no library id yet — which is exactly the state of a native Basalt
// pack chosen from a model card before it is downloaded, and of a pack whose library row is pinned at another revision.
// On that surface Basalt's conversation cache precision used to be disabled, offer no `nvfp4`, and preview a command
// line Basalt does not take.
//
// The fix: both screens read the same mapping (`js/kv.js`) and the same catalog (`GET /params/catalog`), so this
// surface offers the catalog's choices, keeps a precision the catalog does not offer as its own choice, drops it again
// when the default is chosen, and previews the model entry Plinth writes instead of an argument line.
//
// The real modules run in Node (a temp copy, `window.__TAURI__` stubbed, the way test-params-kv-basalt.mjs loads
// them); the management routes are answered by the stub. Run: node --test tools/test-tuning-kv-basalt.mjs
import assert from 'node:assert/strict';
import { cpSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const js = path.join(here, '..', 'ui', 'js');
const i18nDir = path.join(here, '..', 'ui', 'i18n');
const EN = JSON.parse(readFileSync(path.join(i18nDir, 'en.json'), 'utf8'));
const ZH = JSON.parse(readFileSync(path.join(i18nDir, 'zh-CN.json'), 'utf8'));

globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: true });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setInterval = () => 1;
globalThis.clearInterval = () => {};
globalThis.setTimeout = () => 1;
globalThis.clearTimeout = () => {};
globalThis.MutationObserver = class { observe() {} disconnect() {} };
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.HTMLDialogElement = class {};
globalThis.CSS = { escape: (s) => String(s).replace(/["\\]/g, '\\$&') };

function fakeEl(extra = {}) {
  const node = {
    classList: { add() {}, remove() {}, contains: () => false, toggle() {} },
    style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0, open: false,
    append() {}, remove() {}, animate: () => ({ finished: Promise.resolve(), cancel() {} }),
    addEventListener() {}, setAttribute() {}, getAttribute: () => null, removeAttribute() {},
    querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
    focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {},
    showModal() { node.open = true; }, close() { node.open = false; },
    get textContent() { return String(node.innerHTML || '').replace(/<[^>]*>/g, ' ').trim(); },
    set textContent(v) { node.innerHTML = v; },
    ...extra,
  };
  return node;
}

const viewEl = fakeEl({ id: 'view-tuning', innerHTML: '' });
const paramsEl = fakeEl({ id: 'view-params', innerHTML: '' });
const toasts = fakeEl({ id: 'toasts' });
const profName = { value: 'mine' };
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (s) => (s === '[data-view=tuning]' ? viewEl : s === '[data-view=params]' ? paramsEl : s === '#toasts' ? toasts : s === '#prof-name' ? profName : null),
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
  getElementById: () => null,
};
globalThis.location = { hash: '#/prepare/config' };

const REPO = 'SC117/Qwen4-35B-A3B-abliterated-Basalt';
const REV = 'main';
const FILE = 'Qwen4-35B-A3B-abliterated-NVFP4.basalt';

const NOTE = (key) => ({ key, text: EN[key] });
const spec = (key, group, label, why, extra = {}) => ({ key, group, kind: 'text', advanced: false, label, description: why, unit: 'none', default: null, options: [], requires_restart: true, engines: ['basalt'], formats: ['basalt'], supported: true, why_not: null, notes: [], ...extra });
// What `GET /params/catalog` answers, in the shape the backend gives (crates/plinth-engines/src/params.rs): the choices
// and the notes come from the shared judge, each note an i18n key with the English sentence beside it.
const catalogOf = (engine) => ({
  schemaVersion: 1, engine, native: false, owned_flags: [],
  params: [
    spec('context', 'basics', 'params.context', 'params.context_why', { kind: 'number' }),
    spec('tuning.cache_type', 'speed', 'params.cache_type', 'params.cache_type_why', {
      kind: 'enum',
      options: engine === 'basalt' ? ['nvfp4'] : engine === 'polystrata' ? ['f16', 'q8_0', 'q4_0', 'nvfp4'] : engine === 'kvmem' ? ['f16', 'q8_0'] : ['f16', 'q8_0', 'q4_0'],
      notes: engine === 'basalt' ? [NOTE('params.kv_note.basalt_control'), NOTE('params.kv_note.requested_not_reported')] : [],
    }),
  ],
});

const calls = [];
const profileWrites = [];
let settings = { presets: {} };
let catalogAnswers = true;

globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args?.req;
      calls.push([cmd, req]);
      switch (cmd) {
        case 'settings_get': return settings;
        case 'settings_set': settings = { ...settings, ...req.patch }; return settings;
        case 'hub_search': return [];
        case 'library_list': return [];
        case 'hub_probe': return { layers: 40, ctx_train: 1048576, kv_heads: 2, head_dim: 256 };
        case 'instance_start': return {};
        case 'hub_call': {
          const { method, path: p, query } = req;
          if (p === '/models') return { status: 200, body: { data: [] } };
          if (p === '/models/settings' && method === 'GET') return { status: 200, body: { settings: null } };
          if (p === '/models/profiles' && method === 'POST') { profileWrites.push(req.body); return { status: 200, body: { settings: { profiles: [req.body.profile] } } }; }
          if (p === '/models/fit') return { status: 200, body: { fits: true, estimated: false, report: null } };
          if (p === '/params/catalog') {
            if (!catalogAnswers) return { status: 404, body: { error: { code: 'not_found', message: 'no such route' } } };
            return { status: 200, body: catalogOf(new URLSearchParams(query || '').get('engine') || 'basalt') };
          }
          return { status: 200, body: {} };
        }
        default: return {};
      }
    },
  },
  event: { listen: async () => {} },
};

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-tuning-kv-'));
cpSync(js, dir, { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const file = (n) => new URL(`file:///${path.join(dir, n).replace(/\\/g, '/')}`);
const I = await import(file('i18n.js'));
I.setCatalogs({ en: EN, 'zh-CN': ZH });
I.setLanguage('en');
const routes = await import(file('routes.js'));
const store = await import(file('store.js'));
const hub = await import(file('hub.js'));
const params = await import(file(path.join('screens', 'params.js')));
const { S } = store;
// Every `open()` below loads a fresh instance of the screen, the way the app opens it: the module's own cache (the
// saved options it read, the catalog it asked for) starts empty, so a test never sees the previous test's state.
let serial = 0;
const freshTuning = () => import(new URL(`${file(path.join('screens', 'tuning.js')).href}?n=${++serial}`));

const btn = () => ({ classList: { add() {}, remove() {} }, dataset: {}, addEventListener() {} });
const kvBox = (value) => {
  const box = { id: 'p-kv', dataset: { p: 'kv' }, value, type: 'select-one', classList: { add() {}, remove() {}, contains: () => false }, closest: () => viewEl };
  viewEl.contains = (x) => x === box;
  return box;
};

const CARD = { repo: REPO, name: 'Qwen4-35B-A3B abliterated', engines: ['basalt'], recommended: 0, files: [{ name: FILE, size_gb: 34, quant: 'nvfp4', verdict: { ctx: 8192, gpu_layers: 99, cpu_moe: false } }] };

/** Opens the older surface on a native pack that has no library id yet (the state `main.js` routes here), in a fresh screen. */
async function open({ engine = 'basalt', presets = {}, library = [], file = FILE, repo = REPO } = {}) {
  settings = { presets };
  calls.length = 0;
  profileWrites.length = 0;
  viewEl.innerHTML = '';
  S.library = library;
  S.current = { repo, file, engine, revision: REV };
  S.settings = settings;
  S.instance = { state: 'stopped' };
  S.hw = { gpus: [] };
  S.cards = new Map([[repo, engine === 'basalt' ? CARD : { ...CARD, engines: [engine] }]]);
  hub.H.meta.clear(); hub.H.models.clear(); hub.H.ready = false; hub.H.loading = false; hub.H.error = null;
  const screen = await freshTuning();
  await screen.render();
  return screen;
}
const html = () => viewEl.innerHTML;
const has = (needle, label) => assert.ok(html().includes(needle), `${label}: expected ${JSON.stringify(needle)} in the page`);
const lacks = (needle, label) => assert.ok(!html().includes(needle), `${label}: ${JSON.stringify(needle)} must not be on the page`);
// The choices of the conversation cache precision select, as drawn.
const kvChoices = () => (html().match(/id="p-kv"[^>]*>(.*?)<\/select>/s) || [])[1] || '';
const savedPreset = () => settings.presets?.[REPO]?.[FILE] || {};

test('a native pack with no library id yet is the state this surface is drawn for', async () => {
  await open();
  // main.js:62 — the routing rule this fix is about, evaluated with the real `parse` and the real `currentId()`.
  const r = routes.parse('#/prepare/config');
  const panel = r.view === 'prepare' && r.tab === 'config' && S.current?.file && !params.currentId() ? 'tuning' : r.panel;
  assert.equal(params.currentId(), '', 'a pack that is not in the library has no id');
  assert.equal(panel, 'tuning', 'so the older surface is the one on screen');
});

test('the precision choices come from the catalog, not from a list written in the page', async () => {
  await open();
  const choices = kvChoices();
  assert.match(choices, /<option value="nvfp4"/, 'the catalog\'s nvfp4 is offered');
  assert.ok(!choices.includes('value="q8_0"'), 'a precision the catalog does not list for Basalt is not invented here');
  assert.ok(!choices.includes('value="f16"'), 'fp16 is the default, which the empty choice already is');
  assert.ok(!/id="p-kv"[^>]*disabled/.test(html()), 'the control is drawn enabled: the catalog says this engine has the option');
  // the endpoint the Parameters page reads is the one asked, for this engine
  const asked = calls.filter(([c, r]) => c === 'hub_call' && r.path === '/params/catalog').map(([, r]) => r.query);
  assert.ok(asked.some((q) => /engine=basalt/.test(q)), `expected a catalog request for basalt, got ${JSON.stringify(asked)}`);
});

test('the notes the backend sends are drawn in the interface language', async () => {
  await open();
  has('data-note="params.kv_note.basalt_control"', 'the control note is drawn');
  has('data-note="params.kv_note.requested_not_reported"', 'and the requested-value note');
  has('conversation cache precision as the', 'the English sentence of the control note');
  has('does not report the precision it uses', 'the English sentence of the requested-value note');
  lacks('params.kv_note.build_has_kv', 'a note the backend did not send is not invented');
  // both catalogs carry every key the backend can send, so the other language says the same thing
  for (const key of Object.keys(EN).filter((k) => k.startsWith('params.kv_note.'))) assert.ok(key in ZH, `${key} has a Chinese sentence too`);
});

test('a launch that asks for nothing previews the default word, and no argument line Basalt does not take', async () => {
  const tuning = await open();
  const argv = tuning.argv();
  assert.match(argv, /serve --config basalt_config\.json/, 'Basalt is started with a generated config');
  assert.match(argv, /models\[0\]\.kv = "fp16"/, 'the default word is the one Plinth writes');
  assert.ok(!argv.includes('--model'), 'no model argument is invented');
  assert.ok(!argv.includes('--max-context'), 'no context argument is invented');
  assert.ok(!argv.includes('--kv'), 'no --kv flag is invented for an engine that takes none');
});

test('choosing nvfp4 saves it, the preview shows the entry Plinth writes, and the start sends it', async () => {
  const tuning = await open();
  tuning.onInput({ target: kvBox('nvfp4') });
  assert.match(tuning.argv(), /models\[0\]\.kv = "nvfp4"/);
  await tuning.actions['tune-save'](btn());
  assert.equal(savedPreset().kv, 'nvfp4', 'the saved options carry the precision');
  calls.length = 0;
  await tuning.actions['tune-start'](btn());
  const starts = calls.filter(([c]) => c === 'instance_start');
  assert.equal(starts.length, 1, 'one start');
  // the backend reads `preset.kv` into Tuning::cache_type (crates/plinth-desktop/src/real/engine.rs, tuning_from)
  assert.equal(starts[0][1].preset.kv, 'nvfp4', 'the start is given the chosen precision');
  assert.equal(starts[0][1].engine, 'basalt');
});

test('an old q8_0 the catalog does not offer survives a save and a re-read, and is drawn as itself', async () => {
  const tuning = await open({ presets: { [REPO]: { [FILE]: { kv: 'q8_0' } } } });
  const choices = kvChoices();
  assert.match(choices, /<option value="q8_0" selected>/, 'the saved precision is drawn and selected');
  assert.ok(!/<option value="" selected>/.test(choices), 'Plinth\'s default is not shown as the current value');
  has('own value', 'the screen says where the value comes from (tuning.saved_own_value, HTML-escaped as the page writes it)');
  // the preview says what the start will write, in the engine's own spelling
  assert.match(tuning.argv(), /models\[0\]\.kv = "int8"/);
  // a save that changes something else keeps it
  await tuning.actions['tune-save'](btn());
  assert.equal(savedPreset().kv, 'q8_0', 'the precision is written back');
  // and the app starting again reads it back
  const again = await open({ presets: JSON.parse(JSON.stringify(settings.presets)) });
  assert.match(kvChoices(), /<option value="q8_0" selected>/, 'a restart draws it as itself');
  assert.match(again.argv(), /models\[0\]\.kv = "int8"/);
});

test('the default can be chosen again in one move, and the save then writes no precision', async () => {
  const tuning = await open({ presets: { [REPO]: { [FILE]: { kv: 'q4_0' } } } });
  assert.match(kvChoices(), /<option value="q4_0" selected>/, 'the saved precision is what the screen starts from');
  tuning.onInput({ target: kvBox('') });
  assert.match(tuning.argv(), /models\[0\]\.kv = "fp16"/, 'the default is what the start writes');
  await tuning.actions['tune-save'](btn());
  assert.equal(savedPreset().kv, '', 'the default is written as no precision at all');
  // a control the person moved is never filled back from what was saved before
  const again = await open({ presets: JSON.parse(JSON.stringify(settings.presets)) });
  assert.match(kvChoices(), /<option value="" selected>/);
  assert.match(again.argv(), /models\[0\]\.kv = "fp16"/);
});

test('switching the engine asks the catalog again and the other engines are unchanged', async () => {
  const tuning = await open();
  assert.match(kvChoices(), /<option value="nvfp4"/);
  // the Prepare page's engine box changes the selection's engine; the surface must ask for that engine's catalog
  S.current = { ...S.current, engine: 'llama_cpp' };
  calls.length = 0;
  await tuning.render();
  const asked = calls.filter(([c, r]) => c === 'hub_call' && r.path === '/params/catalog').map(([, r]) => r.query);
  assert.ok(asked.some((q) => /engine=llama_cpp/.test(q)), `expected a catalog request for llama_cpp, got ${JSON.stringify(asked)}`);
  const choices = kvChoices();
  assert.match(choices, /<option value="f16"/);
  assert.match(choices, /<option value="q8_0"/);
  assert.match(choices, /<option value="q4_0"/);
  assert.ok(!choices.includes('value="nvfp4"'), 'llama.cpp is not offered Basalt\'s word');
  assert.match(tuning.argv(), /llama-server\.exe/, 'and its preview is still its own command line');
  // PolyStrata keeps its own native nvfp4
  S.current = { ...S.current, engine: 'polystrata' };
  await tuning.render();
  assert.match(kvChoices(), /<option value="nvfp4"/);
  assert.match(tuning.argv(), /polystrata\.exe/, 'PolyStrata keeps an argument line');
});

test('an older management API without a catalog still offers the same list', async () => {
  catalogAnswers = false;
  try {
    const tuning = await open();
    assert.match(kvChoices(), /<option value="nvfp4"/, 'the shared fallback list stands');
    assert.ok(!/id="p-kv"[^>]*disabled/.test(html()), 'and the control is still enabled');
    assert.match(tuning.argv(), /models\[0\]\.kv = "fp16"/);
    tuning.onInput({ target: kvBox('nvfp4') });
    assert.match(tuning.argv(), /models\[0\]\.kv = "nvfp4"/);
  } finally { catalogAnswers = true; }
});

test('the PolyStrata preview shows no --device, and the reserve and the cache that were set', async () => {
  // PolyStrata's engine has no --device argument (its start binds HIP_VISIBLE_DEVICES/CUDA_VISIBLE_DEVICES and the engine
  // spreads over what it sees). The reserve is written as the person set it, 0 included, and the conversation cache only
  // when it was chosen; a note beside the preview says how the cards are bound.
  const tuning = await open({ engine: 'polystrata', presets: { [REPO]: { [FILE]: { kv: 'q8_0', devices: [0, 1], vram_reserve_mib: 0, conversation_cache_mib: 'auto', threads: 8 } } } });
  const argv = tuning.argv();
  assert.ok(!argv.includes('--device'), `PolyStrata has no --device argument: ${argv}`);
  assert.match(argv, /--vram-reserve-mib 0(?:\s|$)/, 'the value that was set is the one shown, 0 included');
  assert.match(argv, /--conversation-cache-mib auto(?:\s|$)/, 'the cache choice is shown');
  assert.match(argv, /--threads 8(?:\s|$)/, 'and the threads that were set');
  has('id="tune-cards-note"', 'the note says how the cards are bound');
  has('CUDA_VISIBLE_DEVICES', 'it names the variable a CUDA build binds');
  has('--layer-split auto', 'and the split the engine documents');
  // nothing is invented from a default: no reserve or cache number nobody set
  const plain = await open({ engine: 'polystrata', presets: { [REPO]: { [FILE]: {} } } });
  assert.ok(!plain.argv().includes('--vram-reserve-mib') && !plain.argv().includes('--conversation-cache-mib'), `no numbers nobody set: ${plain.argv()}`);
});

test('the PolyStrata preview writes the cache word of the engine itself, q8_0 and fp16', async () => {
  // `CacheType::poly_word`: PolyStrata keeps q8_0 (not Strata's int8) and its f16 is `fp16`. A precision nobody chose adds
  // no flag at all (Plinth's own default is the engine's).
  const f16 = await open({ engine: 'polystrata', presets: { [REPO]: { [FILE]: { kv: 'f16' } } } });
  assert.match(f16.argv(), /--kv fp16(?:\s|$)/, `f16 is PolyStrata's fp16: ${f16.argv()}`);
  const q8 = await open({ engine: 'polystrata', presets: { [REPO]: { [FILE]: { kv: 'q8_0' } } } });
  assert.match(q8.argv(), /--kv q8_0(?:\s|$)/, `q8_0 is not Strata's int8: ${q8.argv()}`);
  const plain = await open({ engine: 'polystrata', presets: { [REPO]: { [FILE]: {} } } });
  assert.ok(!plain.argv().includes('--kv'), `no --kv for the default: ${plain.argv()}`);
});

test('the other routes are untouched', async () => {
  // the per-model editor is still the Parameters page, and an address from before the merge still lands on Prepare
  assert.deepEqual([routes.parse('#/models/params/abc').view, routes.parse('#/models/params/abc').panel], ['models', 'params']);
  assert.deepEqual([routes.parse('#/tuning').view, routes.parse('#/tuning').tab, routes.parse('#/tuning').panel], ['prepare', 'config', 'params']);
  // and once the pack is in the library the selection has an id, so the Parameters page is the one drawn
  await open({ library: [{ id: `${REPO}@${REV}`, repo: REPO, files: [{ name: FILE, id: `${REPO}/${REV}/${FILE}` }] }] });
  assert.equal(params.currentId(), `${REPO}/${REV}/${FILE}`);
  const r = routes.parse('#/prepare/config');
  assert.equal(r.view === 'prepare' && r.tab === 'config' && S.current?.file && !params.currentId() ? 'tuning' : r.panel, 'params');
});


test('the KVMem tuning preview is a labeled, non-copyable template', async () => {
  const tuning = await open({ engine: 'kvmem' });
  const preview = tuning.argv();
  assert.match(preview, /<cuda\|hip>/, `the preview has unresolved placeholders: ${preview}`);
  has(EN['params.kvmem_command_template'], 'the template warning is drawn');
  lacks('data-action="tune-copy"', 'no copy button is drawn for the KVMem template');
  await tuning.actions['tune-copy'](btn());
});
