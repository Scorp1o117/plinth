// Issue #377: the Strata GGUF route's two options the parameters page now draws, in Plinth's own words and in the
// engine's real semantics:
//
//   * `--mmap-experts` becomes an explicit on/off. Plinth has always passed it (the flag maps the expert weights from
//     the model files through the OS file cache); the launch file's `tuning.mmap_experts` now says on, off or nothing
//     (nothing is Plinth's default, which is on). Off leaves the flag out, and the engine then loads every expert into
//     RAM (Strata's own control words: `serve/server_parts/engines.py::experts_loading_words`).
//   * the external picture reader (`strata-vision.exe`, the run config's "vision" section) gets a CPU/GPU choice and a
//     per-image token budget (`vision.gpu`, `vision.max_tokens`; `serve/server.py::Vision.reader_args`). Nothing set is
//     exactly the start Plinth has always made: CPU, 300 image tokens per picture, every physical core as its threads.
//
// The real modules run in Node (a temp copy, `window.__TAURI__` stubbed, the way test-params-019.mjs loads them); the
// management routes are answered by the stub. Run: node --test tools/test-strata-reader-options-377.mjs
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
    querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => true,
    focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {},
    showModal() { node.open = true; }, close() { node.open = false; },
    get textContent() { return String(node.innerHTML || '').replace(/<[^>]*>/g, ' ').trim(); },
    set textContent(v) { node.innerHTML = v; },
    ...extra,
  };
  return node;
}

const viewEl = fakeEl({ id: 'view', innerHTML: '' });
const toasts = fakeEl({ id: 'toasts' });
const profName = { value: '' };
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (s) => (s.startsWith('[data-view=') ? viewEl : s === '#toasts' ? toasts : s === '#params-prof-name' ? profName : null),
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
  getElementById: () => null,
};
globalThis.location = { hash: '#/models/downloaded' };

const REPO = 'SC117/Qwen4-35B-A3B-GGUF';
const REV = 'main';
// One file per scenario: the screen loads a model's file once and keeps it, so every test opens a model it alone uses.
const FILES = ['UD-Q4_K_XL-a.gguf', 'UD-Q4_K_XL-b.gguf', 'UD-Q4_K_XL-c.gguf', 'UD-Q4_K_XL-d.gguf', 'UD-Q4_K_XL-e.gguf', 'UD-Q4_K_XL-f.gguf'];
const ID = (f) => `${REPO}/${REV}/${f}`;
const launchPath = (f) => `C:\\Users\\pc\\AppData\\Roaming\\Plinth\\params\\SC117\\Qwen4-35B-A3B-GGUF\\main\\${f}.launch.json`;

const onDisk = new Map();
const writes = [];
const saveCalls = [];
let version = 0;
const fingerprint = () => ({ identity: 'fixture', mtime_ms: 1000 + ++version, size: 100 + version, sha256: `sha-${version}` });
const launchFile = (id, extra = {}) => ({ schemaVersion: 1, model: id, engine: 'strata', preset: 'balanced', ...extra });

// The catalog shape the backend answers (crates/plinth-engines/src/params.rs): labels and reasons are i18n keys. The
// three new controls are supported for the GGUF route of Strata and nowhere else (the native `.strata` route has no
// external reader, so its catalog marks them `engine_has_no_option`).
const spec = (key, group, label, why, extra = {}) => ({ key, group, kind: 'text', advanced: false, label, description: why, unit: 'none', default: null, options: [], requires_restart: true, engines: ['strata'], formats: ['gguf'], supported: true, why_not: null, ...extra });
const CATALOG = (native) => [
  spec('context', 'basics', 'params.context', 'params.context_why', { kind: 'number', unit: 'tokens', engines: ['llama_cpp', 'strata', 'polystrata', 'basalt'] }),
  spec('preset', 'basics', 'params.preset', 'params.preset_why', { kind: 'enum', options: ['balanced', 'long_context', 'low_vram'] }),
  spec('tuning.vram_reserve_mib', 'memory', 'params.vram_reserve', 'params.vram_reserve_why', { kind: 'number', unit: 'MiB' }),
  spec('tuning.mmap_experts', 'advanced', 'params.mmap_experts', 'params.mmap_experts_why', { kind: 'bool', supported: !native, why_not: native ? 'engine_has_no_option' : null }),
  spec('tuning.vision_gpu', 'advanced', 'params.vision_device', 'params.vision_device_why', { kind: 'bool', supported: !native, why_not: native ? 'engine_has_no_option' : null }),
  spec('tuning.vision_max_tokens', 'advanced', 'params.vision_tokens', 'params.vision_tokens_why', { kind: 'number', unit: 'tokens', supported: !native, why_not: native ? 'engine_has_no_option' : null }),
  spec('extra_args', 'advanced', 'params.extra_args', 'params.extra_args_why', { kind: 'raw', engines: ['llama_cpp', 'strata', 'polystrata', 'basalt'] }),
];

const calls = [];
globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args?.req;
      calls.push([cmd, req]);
      switch (cmd) {
        case 'settings_get': return { presets: {}, current_model: null, library_files: {} };
        case 'hub_search': return [];
        case 'library': return [];
        case 'download_cancel': return null;
        case 'settings_set': return req?.patch || {};
        case 'hub_probe': return { layers: 32, ctx_train: 32768, kv_heads: 8, head_dim: 64 };
        case 'hub_call': {
          const { method, path: p } = req;
          if (p === '/models') return { status: 200, body: { data: [] } };
          if (p === '/params/catalog') {
            const native = /native=true/.test(req.query || '');
            return { status: 200, body: { schemaVersion: 1, engine: 'strata', native, owned_flags: ['--pack', '--max-context', '--kv', '--vram-reserve-mib', '--vision'], params: CATALOG(native) } };
          }
          if (p === '/models/fit') return { status: 200, body: { fits: true, estimated: true, need_vram_bytes: 9e9, need_ram_bytes: 2e9, offload: 'All on the GPU' } };
          if (p === '/models/settings' && method === 'GET') {
            const id = decodeURIComponent((req.query.match(/model=(.*)$/) || [])[1] || '');
            return { status: 200, body: { model: id, settings: { profiles: [] } } };
          }
          if (p === '/models/params' && method === 'GET') {
            const id = decodeURIComponent((req.query.match(/model=(.*)$/) || [])[1] || '');
            const file = onDisk.get(id) || null;
            return { status: 200, body: { model: id, path: launchPath(id.split('/').pop()), exists: !!file, file, fingerprint: file ? fingerprint() : null } };
          }
          if (p === '/models/params' && method === 'POST') {
            saveCalls.push(req.body);
            onDisk.set(req.body.model, req.body.file);
            writes.push(req.body);
            return { status: 200, body: { model: req.body.model, path: launchPath(req.body.model.split('/').pop()), exists: true, file: req.body.file, fingerprint: fingerprint() } };
          }
          return { status: 200, body: {} };
        }
        default: return {};
      }
    },
  },
  event: { listen: async () => {} },
};

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-strata-options-'));
cpSync(js, dir, { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const file = (n) => new URL(`file:///${path.join(dir, n).replace(/\\/g, '/')}`);
const I = await import(file('i18n.js'));
I.setCatalogs({ en: EN, 'zh-CN': ZH });
I.setLanguage('en');
const store = await import(file('store.js'));
const params = await import(file(path.join('screens', 'params.js')));
const { S } = store;

const allFiles = [...FILES, 'Qwen4-35B-A3B-Vision.strata'];
const ROW = {
  id: `${REPO}@${REV}`, repo: REPO, name: 'Qwen4-35B-A3B', revision: REV, path: 'X:\\models\\Qwen4', size_gb: 20, source: 'download',
  files: allFiles.map((name) => ({ id: ID(name), name, size_gb: 20, kind: 'model', hash_state: 'ok' })),
};
const btn = () => ({ classList: { add() {}, remove() {} }, dataset: {}, addEventListener() {} });
const html = () => viewEl.innerHTML;
const escHtml = (s) => String(s).replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);
const has = (needle, label) => assert.ok(html().includes(needle), `${label}: expected ${JSON.stringify(needle)} in the page`);
const lacks = (needle, label) => assert.ok(!html().includes(needle), `${label}: ${JSON.stringify(needle)} must not be on the page`);

// The number boxes a person types into are drafts: the page marks the text, the commit is what keeps it. The view is
// stubbed to hold the one box under test, so `commitNumbers` finds it and nothing else.
let draftBox = null;
viewEl.querySelectorAll = (sel) => (sel === 'input[data-draft]' ? (draftBox ? [draftBox] : []) : []);
const field = (props) => ({ tagName: 'INPUT', dataset: {}, classList: { add() {}, remove() {}, contains: () => false }, ...props });
const typeNumber = (key, value) => {
  const box = field({ id: `p-${key}`, type: 'number', inputMode: 'numeric', value: String(value), dataset: { p: key } });
  draftBox = box;
  params.onInput({ target: box });
  params.onChange({ target: box });
  draftBox = null;
};
const choose = (key, value) => { params.onInput({ target: field({ id: `p-${key}`, value, dataset: { p: key } }) }); };

async function open(f, { disk = null, engine = 'strata', current = null } = {}) {
  if (disk) onDisk.set(ID(f), disk);
  saveCalls.length = 0;
  writes.length = 0;
  calls.length = 0;
  viewEl.innerHTML = '';
  S.library = [ROW];
  S.cards = new Map([[REPO, { engines: [engine] }]]);
  S.current = current || { repo: REPO, file: f, engine, revision: REV };
  S.instance = { state: 'stopped' };
  location.hash = `#/models/params/${encodeURIComponent(ID(f))}`;
  await params.render();
  return ID(f);
}

test('the GGUF route draws the reader options and starts with exactly the old values', async () => {
  const f = FILES[0];
  await open(f, { disk: launchFile(ID(f), { context: 4096 }) });
  // the three controls are on the page, in the catalog's advanced group, with Plinth's own words
  has(`id="p-mmap_experts"`, 'the expert mapping switch');
  has(`id="p-vision_gpu"`, 'the picture reader device');
  has(`id="p-vision_max_tokens"`, 'the per-image token budget');
  has(EN['params.mmap_experts'], 'the expert mapping switch is labelled');
  has(EN['params.vision_device'], 'the device control is labelled');
  has(EN['params.vision_tokens'], 'the token budget is labelled');
  // Nothing set: the command line and the run config section are the ones every earlier start had.
  assert.ok(params.argv().includes('--mmap-experts'), 'unset keeps the verified --mmap-experts');
  has('gpu false, max_tokens 300', 'the default section is the CPU reader with 300 image tokens');
  has(escHtml(EN['params.vision_config_why']), 'the page says what those numbers are and are not');
});

test('an explicit off is a different start, not a different preview: the flag leaves the command, the file keeps false', async () => {
  const f = FILES[1];
  await open(f, { disk: launchFile(ID(f), { context: 4096 }) });
  choose('mmap_experts', 'off');
  choose('vision_gpu', 'gpu');
  typeNumber('vision_max_tokens', 512);
  await params.render();
  assert.ok(!params.argv().includes('--mmap-experts'), 'off is the flag absent: the engine loads every expert into RAM');
  has('gpu true, max_tokens 512', 'the preview follows the controls');
  await params.actions['params-save'](btn());
  const tuning = saveCalls[0].file.tuning;
  assert.deepEqual(tuning, { mmap_experts: false, vision_gpu: true, vision_max_tokens: 512 }, 'the launch file keeps exactly the three choices');
  // re-read from disk: the page draws what was saved (the file is the truth for the next start)
  await params.actions['params-reload']();
  assert.match(html(), /id="p-mmap_experts"[\s\S]{0,400}?value="off" selected/, 'the switch shows the saved off');
  assert.match(html(), /id="p-vision_gpu"[\s\S]{0,400}?value="gpu" selected/, 'the device shows the saved GPU choice');
  has('value="512"', 'the token budget shows the saved number');
  has('gpu true, max_tokens 512', 'the preview still matches the file');
});

test('restoring the default writes the fields out again, and 0 is passed as the engine\'s own no-limit word', async () => {
  const f = FILES[2];
  await open(f, { disk: launchFile(ID(f), { context: 4096, tuning: { mmap_experts: false, vision_gpu: true, vision_max_tokens: 512 } }) });
  assert.ok(params.argv().includes('--max-context 4096'), 'the command is drawn for this model');
  assert.ok(!params.argv().includes('--mmap-experts'), 'the saved off is in the command');
  assert.match(html(), /id="p-mmap_experts"[\s\S]{0,400}?value="off" selected/, 'the saved off is on the page');
  // an empty control is Plinth's default: the field leaves the file, and the start is the old one again
  choose('mmap_experts', '');
  choose('vision_gpu', '');
  typeNumber('vision_max_tokens', '');
  await params.render();
  assert.ok(params.argv().includes('--mmap-experts'), 'the default maps the experts again');
  has('gpu false, max_tokens 300', 'the default reader section is back');
  await params.actions['params-save'](btn());
  assert.ok(!saveCalls[0].file.tuning, 'no default is written as a value');
  // 0 is the engine's own "no limit", not Plinth's 300 and not an invented ceiling
  typeNumber('vision_max_tokens', 0);
  await params.render();
  has('gpu false, max_tokens 0', '0 is shown as itself');
  await params.actions['params-save'](btn());
  assert.equal(saveCalls[1].file.tuning.vision_max_tokens, 0, '0 reaches the run config as the engine means it');
});

test('a saved off and the person\'s own switch are both kept, and the page says which one runs', async () => {
  const f = FILES[3];
  await open(f, { disk: launchFile(ID(f), { context: 4096, tuning: { mmap_experts: false }, extra_args: ['--mmap-experts'] }) });
  // Their own switch is the effective one, and the page says so instead of asking which side to throw away: the two
  // saved values are one answer with the extra arguments in front, not a conflict to settle. The backend writes
  // Plinth's switch only while the person wants it and named none of their own, so the start carries one switch.
  has('id="params-raw-precedence"', 'the page says their switch is the one that runs');
  has(escHtml(EN['params.raw_precedence_title']), 'the precedence note is titled');
  has(escHtml(EN['params.raw_precedence_body']), 'and says what runs and how to turn it off');
  lacks('id="params-raw-conflict"', 'it is not a conflict to settle');
  has('data-action="params-raw-drop" data-k="mmap_experts"', 'their flag can be removed, which lets the switch decide');
  lacks('data-action="params-raw-use" data-k="mmap_experts"', 'the control is never cleared: both saved values stay as they are');
  lacks('id="params-resolve"', 'nothing to resolve, so no way back to a refused save');
  assert.equal((params.argv().match(/--mmap-experts/g) || []).length, 1, 'the preview carries one switch: theirs');
  // Saving is allowed, and it writes back exactly the two values the file had.
  await params.actions['params-save'](btn());
  assert.equal(saveCalls.length, 1, 'the page saves instead of refusing');
  assert.equal(saveCalls[0].file.tuning.mmap_experts, false, 'the switch keeps its saved off');
  assert.deepEqual(saveCalls[0].file.extra_args, ['--mmap-experts'], 'their own flag is kept, as theirs');
  // Reopened from disk: the same two values are drawn, and the command still carries one switch.
  await params.actions['params-reload']();
  assert.match(html(), /id="p-mmap_experts"[\s\S]{0,400}?value="off" selected/, 'the saved off is drawn again');
  has('id="params-raw-precedence"', 'and the precedence is said again');
  assert.equal((params.argv().match(/--mmap-experts/g) || []).length, 1, 'one switch after reopening too');
});

test('removing their flag restores the switch, and an off start states the RAM it needs', async () => {
  const f = FILES[4];
  await open(f, { disk: launchFile(ID(f), { context: 4096, tuning: { mmap_experts: false }, extra_args: ['--mmap-experts'] }) });
  params.actions['params-raw-drop']({ dataset: { k: 'mmap_experts' }, classList: { add() {}, remove() {} } });
  lacks('id="params-raw-precedence"', 'no flag, no precedence left to state');
  assert.ok(!params.argv().includes('--mmap-experts'), 'the saved off is what runs now: the flag leaves the command');
  // The control still says off, and the page states the memory that costs (issue #377: off is every expert in RAM).
  assert.match(html(), /id="p-mmap_experts"[\s\S]{0,400}?value="off" selected/, 'the switch keeps the saved off');
  has(escHtml(EN['params.mmap_experts_why']), 'the page states what off costs');
  assert.ok(EN['params.mmap_experts_why'].includes('RAM'), 'the reason names RAM');
  await params.actions['params-save'](btn());
  assert.equal(saveCalls[0].file.tuning.mmap_experts, false, 'off is still the saved answer');
  assert.deepEqual(saveCalls[0].file.extra_args, [], 'their flag was the thing removed');
});

test('the precedence is worded in the interface language, both of them', async () => {
  const f = FILES[5];
  await open(f, { disk: launchFile(ID(f), { context: 4096, tuning: { mmap_experts: true }, extra_args: ['--mmap-experts'] }) });
  // The other combination: the switch says on and their own switch says the same thing. One answer, still stated.
  has('id="params-raw-precedence"', 'the note is drawn when both say on as well');
  assert.equal((params.argv().match(/--mmap-experts/g) || []).length, 1, 'still one switch on the command line');
  I.setLanguage('zh-CN');
  await params.render();
  has(escHtml(ZH['params.raw_precedence_title']), 'the note is in Chinese');
  has(escHtml(ZH['params.raw_precedence_body']), 'and its sentence too');
  has('id="params-raw-precedence"', 'the note is on the Chinese page as well');
  I.setLanguage('en');
  await params.render();
  has(escHtml(EN['params.raw_precedence_title']), 'and back in English');
});

test('a native pack has no external reader: its catalog disables the three controls and nothing is invented', async () => {
  const f = 'Qwen4-35B-A3B-Vision.strata';
  await open(f, { disk: launchFile(ID(f), { engine: 'strata', context: 4096 }) });
  assert.match(html(), /id="p-mmap_experts"[^>]*disabled/, 'the native route has no --mmap-experts');
  assert.match(html(), /id="p-vision_gpu"[^>]*disabled/, 'and no external reader to put on a card');
  assert.match(html(), /id="p-vision_max_tokens"[^>]*disabled/, 'and no reader image limit');
  has(EN['params.why_no_option'], 'the page says the engine has no such option');
  lacks('params-vision-config', 'no vision section is predicted for a route that has none');
  assert.ok(!params.argv().includes('--mmap-experts'), 'and the command preview names none of them');
  // the request itself scoped the catalog: the native flag was sent, and no control is offered as supported
  const cat = calls.filter(([cmd, req]) => cmd === 'hub_call' && req.path === '/params/catalog');
  assert.ok(cat.length === 1 && /native=true/.test(cat[0][1].query), 'the page asked the native catalog');
});
