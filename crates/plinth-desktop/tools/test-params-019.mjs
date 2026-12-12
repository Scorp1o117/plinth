// Issue #219: the per-model launch editor reads and writes `<data dir>/params/<model id>.launch.json`, refuses a save
// when the file changed outside Plinth, and never lets a raw flag and a structured control claim the same option.
//
// The real modules run in Node (a temp copy, window.__TAURI__ stubbed, the way test-model-files.mjs loads them); the
// management routes the page uses (/models/params, /params/catalog, /models/fit) are answered by the stub.
// Run: node --test tools/test-params-019.mjs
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

const viewEl = fakeEl({ id: 'view', innerHTML: '' });
const toasts = fakeEl({ id: 'toasts' });
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener() {},
  // The page's own element for `[data-view=params]`, the toast host, and nothing else: `$('#p-extra_args')` must be
  // absent so the extra-arguments parser is not consulted on a save this test drives.
  querySelector: (s) => (s.startsWith('[data-view=') ? viewEl : s === '#toasts' ? toasts : null),
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
  getElementById: () => null,
};
globalThis.location = { hash: '#/models/downloaded' };

const REPO = 'Qwen/Qwen3-8B-GGUF';
const REV = 'main';
// One file per scenario: the screen loads a model's file once and keeps it, so every test opens a model it alone uses.
const FILES = ['Qwen3-8B-Q2_K.gguf', 'Qwen3-8B-Q3_K_S.gguf', 'Qwen3-8B-Q4_K_M.gguf', 'Qwen3-8B-Q5_K_M.gguf', 'Qwen3-8B-Q6_K.gguf', 'Qwen3-8B-Q8_0.gguf', 'Qwen3-8B-IQ4_XS.gguf', 'Qwen3-8B-Q4_0.gguf'];
const ID = (f) => `${REPO}/${REV}/${f}`;
const launchPath = (f) => `C:\\Users\\pc\\AppData\\Roaming\\Plinth\\params\\Qwen\\Qwen3-8B-GGUF\\main\\${f}.launch.json`;

// What the page reads from disk (GET), and every write it really made (POST). A conflict stub answers 409 and leaves
// `onDisk`/`writes` untouched, so "nothing was written" is checkable.
const onDisk = new Map();
const writes = [];
const saveCalls = [];
let conflictWith = null;
let version = 0;

const launchFile = (id, extra = {}) => ({ schemaVersion: 1, model: id, engine: 'llama_cpp', preset: 'balanced', ...extra });
const fingerprint = () => ({ mtime_ms: 1000 + ++version, size: 100 + version, sha256: `sha-${version}` });

// What `/params/catalog` says llama.cpp really has, in the shape the backend answers (crates/plinth-engines/src/params.rs):
// `label`/`description` are i18n keys, so both languages draw the same controls in the same groups.
const spec = (key, group, label, why, extra = {}) => ({ key, group, kind: 'text', advanced: false, label, description: why, unit: 'none', default: null, options: [], requires_restart: true, engines: ['llama_cpp'], formats: ['gguf'], supported: true, why_not: null, ...extra });
const CATALOG = [
  spec('context', 'basics', 'params.context', 'params.context_why', { kind: 'number' }),
  spec('preset', 'basics', 'params.preset', 'params.preset_why', { kind: 'enum' }),
  spec('gpu_layers', 'memory', 'params.gpu_layers', 'params.gpu_layers_why', { kind: 'number' }),
  spec('alias', 'basics', 'params.alias', 'params.alias_why'),
  spec('tuning.devices', 'speed', 'params.devices', 'params.devices_why', { kind: 'cards' }),
  spec('tuning.cache_type', 'speed', 'params.cache_type', 'params.cache_type_why', { kind: 'enum', options: ['f16', 'q8_0', 'q4_0'] }),
  spec('tuning.flash_attn', 'speed', 'params.flash_attn', 'params.flash_attn_why', { kind: 'bool' }),
  spec('tuning.batch', 'speed', 'params.batch', 'params.batch_why', { kind: 'enum', options: ['128', '256', '512', '1024', '2048'], unit: 'tokens' }),
  spec('tuning.threads', 'speed', 'params.threads', 'params.threads_why', { kind: 'number' }),
  // An option llama.cpp has no counterpart for: the page draws it disabled and says why, and never invents a flag.
  spec('tuning.projector_on_cpu', 'advanced', 'params.projector_on_cpu', 'params.projector_on_cpu_why', { kind: 'bool', supported: false, why_not: 'engine_no_option' }),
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
        case 'settings_set': return req?.patch || {};
        case 'hub_probe': return { layers: 32, ctx_train: 32768, kv_heads: 8, head_dim: 64 };
        case 'hub_call': {
          const { method, path: p } = req;
          if (p === '/models') return { status: 200, body: { data: [] } };
          if (p === '/params/catalog') return { status: 200, body: { schemaVersion: 1, engine: 'llama_cpp', native: false, params: CATALOG } };
          if (p === '/models/fit') return { status: 200, body: { fits: true, estimated: true, need_vram_bytes: 8e9, need_ram_bytes: 2e9, offload: 'All on the GPU' } };
          if (p === '/models/params' && method === 'GET') {
            const id = decodeURIComponent((req.query.match(/model=(.*)$/) || [])[1] || '');
            const file = onDisk.get(id) || null;
            return { status: 200, body: { model: id, path: launchPath(id.split('/').pop()), exists: !!file, file, fingerprint: file ? fingerprint() : null } };
          }
          if (p === '/models/params' && method === 'POST') {
            saveCalls.push(req.body);
            if (conflictWith) {
              const disk = conflictWith;
              return { status: 409, body: { error: { code: 'params_file_conflict', params: { path: launchPath(req.body.model.split('/').pop()), disk }, message: 'the file changed outside Plinth' } } };
            }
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

// The real modules from a temp copy, so their relative imports resolve.
const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-params-'));
cpSync(js, dir, { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const file = (n) => new URL(`file:///${path.join(dir, n).replace(/\\/g, '/')}`);
const I = await import(file('i18n.js'));
I.setCatalogs({ en: EN, 'zh-CN': ZH });
I.setLanguage('en');
const store = await import(file('store.js'));
const params = await import(file(path.join('screens', 'params.js')));
const { S } = store;

const ROW = {
  id: `${REPO}@${REV}`, repo: REPO, name: 'Qwen3-8B', revision: REV, path: 'X:\\models\\Qwen3-8B', size_gb: 20, source: 'download',
  files: FILES.map((name) => ({ id: ID(name), name, size_gb: 5, kind: 'model', hash_state: 'ok' })),
};
const btn = () => ({ classList: { add() {}, remove() {} }, dataset: {}, addEventListener() {} });

/** Open the editor for one file of the seeded library, the way `#/models/params/<id>` does. */
async function open(f, { disk = null, hash = null, running = false, state = null } = {}) {
  const id = ID(f);
  if (disk) onDisk.set(id, disk);
  conflictWith = null;
  saveCalls.length = 0;
  writes.length = 0;
  calls.length = 0;
  viewEl.innerHTML = '';
  S.library = [ROW];
  S.cards = new Map([[REPO, { engines: ['llama_cpp'] }]]);
  S.current = { repo: REPO, file: f, engine: 'llama_cpp', revision: REV };
  const st = state || (running ? 'running' : 'stopped');
  S.instance = st === 'stopped'
    ? { state: 'stopped' }
    : { state: st, repo: REPO, file: f, engine: 'llama_cpp', port: 18081 };
  location.hash = hash || `#/models/params/${encodeURIComponent(id)}`;
  await params.render();
  return id;
}
const html = () => viewEl.innerHTML;
const has = (needle, label) => assert.ok(html().includes(needle), `${label}: expected ${JSON.stringify(needle)} in the page`);
const lacks = (needle, label) => assert.ok(!html().includes(needle), `${label}: ${JSON.stringify(needle)} must not be on the page`);
/** The sentence the bottom bar carries, exactly as drawn. */
const barText = () => (html().match(/id="params-bar-state">([^<]*)</) || [])[1] || '';
const EN_BAR = (key, port) => EN[key].replace('{port}', String(port));
const primary = () => (html().match(/class="btn btn-primary"[^>]*data-action="(\w*(?:-\w+)*)"/) || [])[1] || '';
const hasAction = (a) => html().includes(`data-action="${a}"`);
/** A field the page will take for its own: `onInput` only accepts a target the view contains. */
const field = (props) => { const box = { dataset: {}, classList: { add() {}, remove() {}, contains: () => false }, ...props }; viewEl.contains = (x) => x === box; return box; };

test('the deep link names one model, and the page draws that model\'s file and command', async () => {
  const f = FILES[0];
  assert.equal(params.pathOf(ID(f)), `models/params/${encodeURIComponent(ID(f))}`, 'the editor writes its own address, with the id URL-encoded');
  await open(f, { disk: launchFile(ID(f), { context: 8192, gpu_layers: 28, tuning: { cache_type: 'q8_0', flash_attn: true, batch: 256, devices: [0] }, extra_args: ['--temp', '0.7'] }) });
  const gets = calls.filter(([cmd, req]) => cmd === 'hub_call' && req.path === '/models/params' && req.method === 'GET');
  assert.equal(gets.length, 1, 'exactly one read of the launch file');
  assert.equal(decodeURIComponent(gets[0][1].query.match(/model=(.*)$/)[1]), ID(f), 'the read names the model in the link');
  has(launchPath(f), 'the file card names the path on disk');
  has('id="params-path"', 'the path has its own line on the page');
  has('-c 8192', 'the command preview uses the context in the file');
  has('--temp 0.7', 'the extra arguments are shown as the person wrote them');
  assert.match(html(), /class="badge sage" id="params-dirty">/, 'a file that matches the page is not "unsaved"');
  has(EN['params.file_current'], 'the save bar says the file matches this page');
  lacks('id="params-conflict"', 'a file nobody else touched is not a conflict');
  lacks('id="params-raw-conflict"', 'and there is no raw flag duplicating a control');
  has(EN['params.context'], 'the catalog\'s own label for the context control');
});

test('a save sends the fingerprint it read, and leaves unset fields out of the file', async () => {
  const f = FILES[1];
  await open(f, { disk: launchFile(ID(f), { context: 8192 }) });
  await params.actions['params-save'](btn());
  const sent = saveCalls[0];
  assert.equal(sent.model, ID(f), 'the save names the model');
  assert.ok(sent.expected?.sha256, 'the save sends the fingerprint the read answered with');
  const out = sent.file;
  assert.equal(out.schemaVersion, 1, 'the file carries its schema version');
  assert.equal(out.model, ID(f), 'the file names the model it belongs to');
  assert.equal(out.engine, 'llama_cpp');
  assert.equal(out.context, 8192, 'a set value is written');
  assert.ok(!('tuning' in out), 'a tuning field nobody set is omitted, never written as 0');
  assert.ok(!('gpu_layers' in out), 'the default layer count is omitted');
  assert.equal(out.alias, null, 'an empty alias is null, not ""');
  assert.ok(!('batch' in out), 'nothing invented the batch size');
  assert.equal(writes.length, 1, 'the matching fingerprint was accepted');
  lacks('id="params-conflict"', 'a matching fingerprint is not a conflict');
});

test('a file changed outside Plinth is a conflict: nothing is written, and the page offers the three choices', async () => {
  const f = FILES[2];
  await open(f, { disk: launchFile(ID(f), { context: 8192 }) });
  // Someone edits the file outside Plinth after the page read it: it now sets another context and another temperature.
  const disk = { path: launchPath(f), file: launchFile(ID(f), { context: 4096, extra_args: ['--temp', '0.9'] }), fingerprint: fingerprint() };
  onDisk.set(ID(f), disk.file);
  conflictWith = disk;
  await params.actions['params-save'](btn());
  assert.equal(saveCalls.length, 1, 'the page tried exactly once');
  assert.equal(writes.length, 0, 'the refused save wrote nothing');
  has('id="params-conflict"', 'the conflict is on the page');
  has('data-action="params-use-disk"', 'it offers the disk version');
  has('data-action="params-force-save"', 'it offers to keep my version');
  has('data-action="params-conflict-cancel"', 'it offers cancel');
  assert.match(html(), /id="params-save"[\s\S]{0,150}?aria-disabled="true"/, 'saving is blocked while the conflict is open');
  // "Use the disk version" reads the file again, and the page then shows what is on disk.
  conflictWith = null;
  await params.actions['params-use-disk']();
  lacks('id="params-conflict"', 'the conflict is cleared once the disk version is taken');
  has('value="4096"', 'the context on the page is the disk one');
});

test('a raw flag that duplicates a control blocks saving until one side is chosen', async () => {
  const f = FILES[3];
  await open(f, { disk: launchFile(ID(f), { context: 8192, extra_args: ['-c', '4096'] }) });
  has('id="params-raw-conflict"', 'the duplicate is reported, not silently kept');
  has('data-action="params-raw-drop" data-k="ctx"', 'the person can remove their raw flag');
  has('data-action="params-raw-use" data-k="ctx"', 'or keep the raw flag and drop the control');
  assert.match(html(), /id="params-save"[\s\S]{0,150}?aria-disabled="true"/, 'saving is blocked while a raw flag and a control claim the same option');
  // Remove the raw flag: the control keeps the option, and the file no longer carries a second copy.
  params.actions['params-raw-drop']({ dataset: { k: 'ctx' }, classList: { add() {}, remove() {} } });
  lacks('id="params-raw-conflict"', 'the conflict is gone after the raw flag is removed');
  await params.actions['params-save'](btn());
  assert.deepEqual(saveCalls[0].file.extra_args, [], 'the raw flag and its value were removed together');
  assert.equal(saveCalls[0].file.context, 8192, 'the control still sets the context');
});

test('choosing the raw flag clears the control, and the file then carries only the raw flag', async () => {
  const f = FILES[4];
  await open(f, { disk: launchFile(ID(f), { context: 8192, extra_args: ['-c', '4096'] }) });
  params.actions['params-raw-use']({ dataset: { k: 'ctx' }, classList: { add() {}, remove() {} } });
  lacks('id="params-raw-conflict"', 'one winner ends the conflict');
  await params.actions['params-save'](btn());
  const out = saveCalls[0].file;
  assert.equal(out.context, null, 'the control is back to Plinth\'s default, so the file omits it');
  assert.deepEqual(out.extra_args, ['-c', '4096'], 'the person\'s own flag is kept verbatim');
});

test('the first screen holds the presets and the context length, and the file, reset and command are one labelled fold', async () => {
  const f = FILES[5];
  await open(f, { disk: launchFile(ID(f), { context: 8192 }) });
  // The controls card is the first card of the page, and its basics group is not folded: the two choices a person comes for.
  has('id="params-controls-card"', 'the controls card is the page\'s own card');
  has('data-group="basics"', 'the basics group is drawn open');
  has('id="ctx-num"', 'the context length is a control on that page');
  has('id="p-preset"', 'and so is the preset picker');
  has('long_context', 'with the common presets in it');
  // Everything that answers for the file is behind ONE summary that names it, never a card above the controls.
  const fold = html().split('id="params-file-fold"')[1] || '';
  has('id="params-file-fold"', 'the file, reset and command live in one fold');
  has('id="params-file-summary"', 'and that fold has a summary to open it from');
  has(EN['params.advanced_file'], 'the summary names what it holds');
  has(EN['params.advanced_file_note'], 'and says where the file is, how to reset it and what the command is');
  assert.ok(fold.includes('id="params-path"'), 'the JSON path sits inside the fold, not above the controls');
  assert.ok(fold.includes('data-action="params-reset"'), 'so does reset-to-defaults');
  assert.ok(fold.includes('id="h-cmd"'), 'so does the command preview');
  const beforeFold = html().split('id="params-file-fold"')[0];
  assert.ok(!beforeFold.includes('id="params-path"'), 'the path is not drawn before the fold');
  assert.ok(!beforeFold.includes('data-action="params-copy"'), 'and neither is the command copy');
});

test('when the model is running the bar never offers a second start, and saving is named for the next start', async () => {
  const f = FILES[5];
  // Clean: nothing unsaved, so the bar says so and carries no black action at all.
  await open(f, { disk: launchFile(ID(f), { context: 8192 }), hash: '#/prepare/config', state: 'running' });
  has('id="params-running"', 'the running note is on the page');
  has(EN_BAR('params.running_note_port', 18081), 'the note names the port the model serves on');
  has(EN_BAR('params.running_bar_clean', 18081), 'the bar says what state the running model is in');
  has('id="params-apply-note"', 'the "when changes apply" card has its own line');
  has(EN_BAR('params.running_apply', 18081), 'and says a restart is what applies the change');
  has('data-to="instances"', 'the restart is the person\'s own move on Instances, named there');
  assert.ok(hasAction('params-save'), 'the save is still there');
  has(EN['params.save_for_next_start'], 'and it is named for the next start, not for starting');
  assert.ok(!primary(), 'no black primary action while the model is running and clean');
  lacks('data-action="params-save-start"', 'there is no Save and start to restart or duplicate the start');
  assert.ok(!/btn-primary"[^>]*data-action="params-save"/.test(html()), 'the save is not the black action either');
  // Dirty: the next-start save becomes the one to press, still never a start.
  await open(f, { disk: launchFile(ID(f), { context: 8192 }), state: 'running' });
  params.onInput({ target: field({ id: 'p-preset', value: 'long_context' }) });
  has(EN['params.running_bar_dirty'], 'a running model with unsaved changes says where they go');
  has('id="params-save"', 'the next-start save is enabled');
  assert.match(html(), /id="params-save"[^>]*>/, 'the save button is drawn');
  assert.ok(!/aria-disabled="true"[^>]*id="params-save"/.test(html()) && !/id="params-save"[^>]*aria-disabled="true"/.test(html()), 'and it is not blocked');
  lacks('data-action="params-save-start"', 'still no Save and start');
  // Starting counts as occupied too: a start in progress must not be duplicated from here.
  await open(f, { disk: launchFile(ID(f), { context: 8192 }), state: 'starting' });
  lacks('data-action="params-save-start"', 'a model that is starting is not started a second time');
  // And the start action itself refuses, from any caller: no engine is asked to start.
  const starts = calls.filter(([cmd]) => cmd === 'instance_start').length;
  await params.actions['params-save-start'](btn());
  assert.equal(calls.filter(([cmd]) => cmd === 'instance_start').length, starts, 'Save and start asked for no start while the model is running');
  has(EN['params.start_over_running'].replace('{port}', '18081'), 'and it says why, naming the port');
  assert.equal(saveCalls.length, 0, 'and it did not save either: the guard runs first');
});

test('a running model that is not dirty still offers no start, and a stopped one keeps Save and start', async () => {
  const f = FILES[5];
  await open(f, { disk: launchFile(ID(f), { context: 8192 }), state: 'stopped' });
  has('data-action="params-save-start"', 'a stopped model gets the one-press Save and start');
  assert.equal(primary(), 'params-save-start', 'and it is the black action');
  has(EN['params.restart_note'], 'the apply card explains the file/next-start rule');
  lacks('id="params-running"', 'no running note when nothing runs');
  // Dirtying the preset counts: the preset is in the file, so it must reach the Save button.
  params.onInput({ target: field({ id: 'p-preset', value: 'low_vram' }) });
  has(EN['params.changes_not_saved'], 'a changed preset is an unsaved change');
  assert.ok(!/id="params-save"[^>]*aria-disabled="true"/.test(html()), 'and the Save button can be pressed');
  await params.actions['params-save'](btn());
  assert.equal(saveCalls[0].file.preset, 'low_vram', 'the preset reaches the file');
});

test('a conflicting file keeps a jump action and never shows a green Saved state', async () => {
  const f = FILES[2];
  await open(f, { disk: launchFile(ID(f), { context: 8192 }) });
  const disk = { path: launchPath(f), file: launchFile(ID(f), { context: 4096 }), fingerprint: fingerprint() };
  onDisk.set(ID(f), disk.file);
  conflictWith = disk;
  await params.actions['params-save'](btn());
  assert.equal(writes.length, 0, 'the refused save wrote nothing');
  // The state badge is the conflict, not "Saved": nothing may read as usable while saving is blocked.
  assert.match(html(), /class="badge rose" id="params-dirty">/, 'the state badge is the conflict');
  has(EN['params.badge_conflict'], 'and it says conflict');
  assert.ok(!/id="params-dirty">Saved</.test(html()), 'no green Saved badge while conflicted');
  assert.ok(!/class="badge sage" id="params-dirty"/.test(html()), 'and no sage badge at all');
  assert.equal((html().match(/<span class="badge rose">/g) || []).length, 2, 'the state badge and the file badge both say conflict');
  assert.ok(!/badge sage\">Saved/.test(html()), 'no plain "Saved" badge anywhere on a conflicted page');
  // The way out is a persistent action at the top and in the bar, and the bar words the block with the reason.
  has('id="params-resolve"', 'a jump action sits in the page head');
  assert.equal((html().match(/data-action="params-jump-conflict"/g) || []).length, 2, 'both the head and the bar carry it');
  has(EN['params.jump_to_conflict'], 'and it is labelled as the resolution');
  assert.equal(barText(), EN['params.conflict_bar'], 'the bar states the reason saving is blocked');
  assert.match(html(), /id="params-save"[^>]*aria-disabled="true"/, 'save stays blocked');
  has('id="params-conflict"', 'the notice is on the page');
  assert.match(html(), /id="params-conflict" role="alert" tabindex="-1"/, 'and it can take focus for the jump');
  params.actions['params-jump-conflict']();
  lacks('aria-invalid', 'nothing throws when the jump has no real notice to focus in this harness');
});

test('a raw flag that duplicates a control also keeps the jump action and its own bar sentence', async () => {
  const f = FILES[6];
  await open(f, { disk: launchFile(ID(f), { context: 8192, extra_args: ['-c', '4096'] }) });
  assert.match(html(), /class="badge sand" id="params-dirty">/, 'the state badge is the raw conflict, never "Saved"');
  has(EN['params.badge_raw_conflict'], 'and it says what is duplicated');
  assert.equal(barText(), EN['params.raw_bar'], 'the bar states the reason saving is blocked');
  assert.equal((html().match(/data-action="params-jump-conflict"/g) || []).length, 2, 'the jump action is in the head and the bar');
  assert.match(html(), /id="params-save"[^>]*aria-disabled="true"/, 'save stays blocked');
});

test('a running model says the change takes effect after a restart, and claims no hot apply', async () => {
  const f = FILES[5];
  await open(f, { disk: launchFile(ID(f), { context: 8192 }), running: true, hash: '#/prepare/config' });
  has('id="params-running"', 'the running note is on the page');
  has(EN_BAR('params.running_note_port', 18081), 'and it says the change applies at the next start');
  has(EN['params.intro'], 'the page intro says nothing here changes a running engine');
  assert.ok(!/params-apply-now|apply now/.test(html()), 'no control offers to apply a change to the running engine');
});

test('the catalog decides which controls exist, and an option the engine lacks is disabled with its reason', async () => {
  const f = FILES[7];
  await open(f, { disk: launchFile(ID(f), { context: 8192 }) });
  const reads = calls.filter(([cmd, req]) => cmd === 'hub_call' && req.path === '/params/catalog');
  assert.equal(reads.length, 1, 'the catalog is read once for this engine');
  assert.match(decodeURIComponent(reads[0][1].query), /engine=llama_cpp/, 'it is read for the engine the file names');
  has('data-group="basics"', 'the basics group is drawn');
  has('data-group="speed"', 'the speed group is drawn');
  has('id="p-batch"', 'the batch control is drawn as its own typed control');
  has('id="params-advanced"', 'advanced options are one fold down');
  assert.match(html(), /id="p-projector_on_cpu"[^>]*disabled/, 'a field llama.cpp has no option for is disabled, not invented');
  has(EN['params.why_no_option'], 'and the page says why it is disabled');
  has('id="why-tuning.projector_on_cpu"', 'the reason sits with the control it disables');
  // And the same page in Chinese: the catalog's labels are i18n keys, so both languages draw the same controls.
  I.setLanguage('zh-CN');
  await open(f, { disk: launchFile(ID(f), { context: 8192 }) });
  has(ZH['params.why_no_option'], 'the reason is the Chinese sentence when the language is Chinese');
  has(ZH['params.file_card'], 'and so is the file card');
  has(ZH['params.context'], 'and the context label');
  I.setLanguage('en');
});
