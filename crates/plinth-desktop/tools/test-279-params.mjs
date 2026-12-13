// Issue #279 review: the parameters page's command preview is the command a start builds (the YaRN extension included),
// an explicit length that is not one of the slider's steps survives an edit that does not touch it, and the person's own
// rope arguments decide the scaling without a second copy of Plinth's.
//
// The real modules run in Node (a temp copy, window.__TAURI__ stubbed, the way test-params-019.mjs loads them); the
// management routes the page uses (/models/params, /params/catalog, /models/fit) are answered by the stub.
// Run: node --test tools/test-279-params.mjs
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
const profName = { value: '' };
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener() {},
  // `#p-extra_args` stays absent, so the extra-arguments parser is not consulted by a save this test drives.
  querySelector: (s) => (s.startsWith('[data-view=') ? viewEl : s === '#toasts' ? toasts : s === '#params-prof-name' ? profName : null),
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
  getElementById: () => null,
};
globalThis.location = { hash: '#/models/downloaded' };

const REPO = 'SC117/repo';
const REV = 'main';
// One file per scenario: the screen loads a model's file once and keeps it, so every test opens a model it alone uses.
let FILE = 'Qwen4-35B-A3B-abliterated-NVFP4.gguf';
let ID = `${REPO}/${REV}/${FILE}`;

// What the probe answers for the model being opened; each test sets it before opening the page.
let probe = { layers: 41, ctx_train: 262144, ctx_source: 'gguf_header', kv_heads: 8, head_dim: 128 };
const onDisk = new Map();
const saveCalls = [];
const writes = [];
let version = 0;

const launchFile = (extra = {}) => ({ schemaVersion: 1, model: ID, engine: 'llama_cpp', preset: 'balanced', ...extra });
const fingerprint = () => ({ identity: 'fixture', mtime_ms: 1000 + ++version, size: 100 + version, sha256: `sha-${version}` });

const spec = (key, group, label, why, extra = {}) => ({ key, group, kind: 'text', advanced: false, label, description: why, unit: 'none', default: null, options: [], requires_restart: true, engines: ['llama_cpp'], formats: ['gguf'], supported: true, why_not: null, ...extra });
const CATALOG = [
  spec('context', 'basics', 'params.context', 'params.context_why', { kind: 'number' }),
  spec('preset', 'basics', 'params.preset', 'params.preset_why', { kind: 'enum' }),
  spec('alias', 'basics', 'params.alias', 'params.alias_why'),
  spec('tuning.threads', 'speed', 'params.threads', 'params.threads_why', { kind: 'number' }),
  spec('tuning.yarn_target', 'speed', 'params.yarn_target', 'params.yarn_target_why', { kind: 'number', unit: 'tokens' }),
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
        case 'hub_probe': return probe;
        case 'hub_call': {
          const { method, path: p } = req;
          if (p === '/models') return { status: 200, body: { data: [] } };
          if (p === '/params/catalog') {
            const engine = decodeURIComponent((req.query.match(/engine=([^&]*)/) || [])[1] || 'llama_cpp');
            return { status: 200, body: { schemaVersion: 1, engine, native: false, owned_flags: ['-m', '--model', '--host', '--port', '-a', '--alias', '--embedding', '--embeddings', '-ot', '--override-tensor', '-mm', '--mmproj', '--mmproj-auto', '--no-mmproj', '--no-mmproj-auto', '-md', '--model-draft', '--spec-draft-model', '--webui', '--ui', '--no-webui', '--no-ui'], params: CATALOG.filter((x) => (x.engines || []).includes(engine)) } };
          }
          if (p === '/models/fit') return { status: 200, body: { fits: true, estimated: true, need_vram_bytes: 8e9, need_ram_bytes: 2e9, offload: 'All on the GPU' } };
          if (p === '/models/settings' && method === 'GET') return { status: 200, body: { model: ID, settings: { profiles: [] } } };
          if (p === '/models/params' && method === 'GET') {
            const id = decodeURIComponent((req.query.match(/model=(.*)$/) || [])[1] || '');
            const file = onDisk.get(id) || null;
            return { status: 200, body: { model: id, path: `C:\\params\\${id}.launch.json`, exists: !!file, file, fingerprint: file ? fingerprint() : null } };
          }
          if (p === '/models/params' && method === 'POST') {
            saveCalls.push(req.body);
            onDisk.set(req.body.model, req.body.file);
            writes.push(req.body);
            return { status: 200, body: { model: req.body.model, path: `C:\\params\\${req.body.model}.launch.json`, exists: true, file: req.body.file, fingerprint: fingerprint() } };
          }
          return { status: 200, body: {} };
        }
        default: return {};
      }
    },
  },
  event: { listen: async () => {} },
};

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-279-'));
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
  id: `${REPO}@${REV}`, repo: REPO, name: 'repo', revision: REV, path: 'X:\\models\\repo', size_gb: 20, source: 'download',
  files: [{ id: ID, name: FILE, size_gb: 20, kind: 'model', hash_state: 'ok' }],
};
const btn = () => ({ classList: { add() {}, remove() {} }, dataset: {}, addEventListener() {} });

async function open({ disk = null, engine = 'llama_cpp', file = null, current = null } = {}) {
  if (file) { FILE = file; ID = `${REPO}/${REV}/${FILE}`; }
  if (disk) onDisk.set(ID, disk);
  saveCalls.length = 0;
  writes.length = 0;
  calls.length = 0;
  viewEl.innerHTML = '';
  S.library = [{ ...ROW, files: [{ id: ID, name: FILE, size_gb: 20, kind: 'model', hash_state: 'ok' }] }];
  S.cards = new Map([[REPO, { engines: [engine] }]]);
  S.current = current || { repo: REPO, file: FILE, engine, revision: REV };
  S.instance = { state: 'stopped' };
  location.hash = `#/models/params/${encodeURIComponent(ID)}`;
  await params.render();
}
const html = () => viewEl.innerHTML;
const has = (needle, label) => assert.ok(html().includes(needle), `${label}: expected ${JSON.stringify(needle)} in the page`);
const lacks = (needle, label) => assert.ok(!html().includes(needle), `${label}: ${JSON.stringify(needle)} must not be on the page`);
const field = (props) => { const box = { dataset: {}, classList: { add() {}, remove() {}, contains: () => false }, ...props }; viewEl.contains = (x) => x === box; return box; };
/** The command the page draws, with its HTML entities read back as text. */
const command = () => (html().match(/<pre class="code"[^>]*>([\s\S]*?)<\/pre>/) || [])[1] || '';

test('the preview writes the extension the engine writes, and nothing else', async () => {
  // 262,144 stated, 524,288 asked: llama.cpp gets `-c 524288` and the three rope flags of `rope_args`.
  probe = { layers: 41, ctx_train: 262144, ctx_source: 'gguf_header', kv_heads: 8, head_dim: 128 };
  await open({ file: 'preview-a.gguf', disk: launchFile({ context: 262144, tuning: { yarn_target: 524288 } }) });
  const cmd = command();
  assert.match(cmd, /-c 524288/, cmd);
  assert.match(cmd, /--rope-scaling yarn --yarn-orig-ctx 262144 --rope-freq-scale 0\.5/, cmd);
  has('Extends the 262144 tokens this model states to 524288 (factor 2.00)', 'the note states the same extension');

  // no target: the model's own length, and no rope flag at all
  await open({ file: 'preview-b.gguf', disk: launchFile({ context: 262144 }) });
  const plain = command();
  assert.match(plain, /-c 262144/, plain);
  assert.ok(!/--rope|--yarn/.test(plain), `nothing is scaled on its own: ${plain}`);

  // inside what the model states (a native 1M pack asked for 1M) is not an extension either
  probe = { layers: 41, ctx_train: 1048576, ctx_source: 'native_pack_header', kv_heads: 8, head_dim: 128 };
  await open({ file: 'preview-c.gguf', disk: launchFile({ context: 1048576 }) });
  const native = command();
  assert.match(native, /-c 1048576/, native);
  assert.ok(!/--rope|--yarn/.test(native), `a native range is never given a scaling: ${native}`);
});

test('the preview names the alias, one request, the batch and the closed engine UI', async () => {
  // Llama.cpp's launch line starts with the identity and loopback, then `-c`, `-np`, `-b`, `-ub`; the engine UI is
  // always closed. The batch defaults are the preset's (Low video memory uses 128, the others 256), and a set batch only
  // lowers the micro-batch.
  await open({ file: 'preview-id.gguf', disk: launchFile({ context: 8192, tuning: { batch: 1024, parallel: 2 } }) });
  let cmd = command();
  assert.match(cmd, /llama-server\.exe -m &quot;preview-id\.gguf&quot; --host 127\.0\.0\.1 --port 18081 --alias preview-id/, cmd);
  assert.match(cmd, / -c 8192 -np 2 -b 1024 -ub 256 /, cmd);
  assert.match(cmd, / --no-webui$/, cmd);
  await open({ file: 'preview-low.gguf', disk: launchFile({ preset: 'low_vram', context: 2048 }) });
  cmd = command();
  assert.match(cmd, / -c 2048 -np 1 -b 256 -ub 128 /, cmd);
});

test("the person's own rope arguments decide the scaling: no second copy, no blocked save", async () => {
  probe = { layers: 41, ctx_train: 262144, ctx_source: 'gguf_header', kv_heads: 8, head_dim: 128 };
  await open({ file: 'raw-a.gguf', disk: launchFile({ context: 262144, tuning: { yarn_target: 524288 }, extra_args: ['--rope-scaling', 'linear', '--rope-freq-scale', '0.5'] }) });
  const cmd = command();
  assert.match(cmd, /-c 524288/, `the context is still the target: ${cmd}`);
  assert.ok(!cmd.includes('--yarn-orig-ctx'), `Plinth writes none of its own: ${cmd}`);
  assert.equal((cmd.match(/--rope-scaling/g) || []).length, 1, `the scaling is named once, by the person: ${cmd}`);
  assert.equal((cmd.match(/--rope-freq-scale/g) || []).length, 1, `and so is the factor: ${cmd}`);
  has(EN['params.yarn_raw'], 'the note says whose arguments decide, and that none is added');
  lacks('id="params-raw-conflict"', 'the two are not a conflict to resolve');
  const bar = (html().match(/id="params-bar-state">([^<]*)</) || [])[1] || '';
  assert.notEqual(bar, EN['params.raw_bar'], 'the bar does not say a save is refused');
  await params.actions['params-save'](btn());
  assert.equal(saveCalls.length, 1, 'the file could be saved while the two are both set');
  assert.equal(saveCalls[0].file.tuning.yarn_target, 524288, 'and keeps the target it had');
  assert.deepEqual(saveCalls[0].file.extra_args, ['--rope-scaling', 'linear', '--rope-freq-scale', '0.5'], 'and the arguments as they were');
});

test('an unrelated raw flag that duplicates a control still blocks the save', async () => {
  probe = { layers: 41, ctx_train: 262144, ctx_source: 'gguf_header', kv_heads: 8, head_dim: 128 };
  await open({ file: 'raw-b.gguf', disk: launchFile({ context: 262144, tuning: { yarn_target: 524288, threads: 4 }, extra_args: ['--threads', '8'] }) });
  has('id="params-raw-conflict"', 'the duplicated option is still reported');
  has('data-action="params-raw-use" data-k="threads"', 'and can still be resolved either way');
  assert.match(html(), /id="params-save"[\s\S]{0,150}?aria-disabled="true"/, 'saving stays blocked');
  await params.actions['params-save'](btn());
  assert.equal(saveCalls.length, 0, 'nothing was written while the conflict is open');
});

test('an explicit length that is not a slider step survives an edit that does not touch it', async () => {
  probe = { layers: 41, ctx_train: 1048576, ctx_source: 'native_pack_header', kv_heads: 8, head_dim: 128 };
  // another tool wrote 100000: opening the page and saving something else must not turn it into 100352
  await open({ file: 'exact-a.gguf', disk: launchFile({ context: 100000 }) });
  has('value="100000"', 'the field shows the number the file states');
  await params.actions['params-save'](btn());
  assert.equal(saveCalls[0].file.context, 100000, 'the length nobody touched is written back as it was');
  // and it survives a second open and save (a reread of what was just written)
  await open();
  await params.actions['params-save'](btn());
  assert.equal(saveCalls[0].file.context, 100000, 'and stays after the reread');

  // typing an exact number keeps it exactly; the slider's steps are the slider's own
  params.onInput({ target: field({ id: 'ctx-num', value: '100000', dataset: { p: 'ctx' } }) });
  await params.actions['params-save'](btn());
  assert.equal(saveCalls.at(-1).file.context, 100000, 'a typed exact length is saved as typed');
  // dragging the slider is a move on the grid, and is still clamped to the grid
  params.onInput({ target: field({ id: 'p-ctx', type: 'range', value: '5000', dataset: { p: 'ctx' } }) });
  await params.actions['params-save'](btn());
  assert.equal(saveCalls.at(-1).file.context, 5120, 'the slider still lands on one of its steps');
});

test('a native engine is never given a scaling of its own', async () => {
  probe = { layers: 41, ctx_train: 1048576, ctx_source: 'native_pack_header', kv_heads: 8, head_dim: 128 };
  await open({ file: 'native-a.basalt', engine: 'basalt', disk: { ...launchFile({ context: 1048576 }), engine: 'basalt' } });
  const cmd = command();
  assert.ok(!/--rope|--yarn/.test(cmd), `no rope flag for an engine that takes none: ${cmd}`);
  lacks('id="p-yarn"', 'the control is not offered for an engine without the option');
  // a value inside what the pack states is the pack's own context, never an extension. Basalt is started with a
  // generated config file, not an argument line (the preview of the Basalt cache precision branch), so there is no
  // `--max-context` argument to write for it and nothing of Plinth's to scale: the page holds the pack's own length.
  assert.match(cmd, /serve --config basalt_config\.json/, cmd);
  assert.ok(!/--max-context/.test(cmd), `no argument line for an engine that takes none: ${cmd}`);
  has('value="1048576"', 'the pack\'s own context is what the page holds');
});

test("an explicit context in the extra arguments is the one -c the command carries", async () => {
  // `llama_cpp::extra::filter` drops Plinth's `-c` when the person's own `-c`/`--ctx-size` is in the list, so choosing
  // the raw side must leave one `-c` — the person's — in the preview, never an empty one beside it.
  probe = { layers: 41, ctx_train: 262144, ctx_source: 'gguf_header', kv_heads: 8, head_dim: 128 };
  await open({ file: 'raw-ctx.gguf', disk: launchFile({ context: 8192, extra_args: ['-c', '4096'] }) });
  has('data-action="params-raw-use" data-k="ctx"', 'a context is an inference value, so the raw side can be kept');
  params.actions['params-raw-use']({ dataset: { k: 'ctx' }, classList: { add() {}, remove() {} } });
  const words = command().split(/\s+/).filter(Boolean);
  assert.equal(words.filter((w) => w === '-c').length, 1, `one -c in the command: ${command()}`);
  const i = words.indexOf('-c');
  assert.equal(words[i + 1], '4096', `and it is the person's value, not an empty one: ${command()}`);
  // the same for the long spelling
  await open({ file: 'raw-ctx-long.gguf', disk: launchFile({ context: 8192, extra_args: ['--ctx-size=2048'] }) });
  params.actions['params-raw-use']({ dataset: { k: 'ctx' }, classList: { add() {}, remove() {} } });
  const long = command().split(/\s+/).filter(Boolean);
  assert.equal(long.filter((w) => w === '-c' || w.startsWith('--ctx-size')).length, 1, `one context answer: ${command()}`);
});

test('the Parameters command note does not call the preview the exact command', async () => {
  // The preview cannot know a start's probed device numbers, a model's own PLE tensor (`-ot`), `--mmproj`, or an
  // auto-sized context — the limits the llama.cpp re-check wrote down. The caption under the command must say that,
  // in both languages, instead of claiming the preview is the exact final command.
  await open({ file: 'note-a.gguf', disk: launchFile({ context: 4096 }) });
  assert.ok(!html().includes('This is the exact command'), 'the caption no longer claims exactness');
  assert.ok(html().includes('A start adds'), 'and it says what a start adds');
  assert.ok(!/确切/.test(ZH['params.command_note']), `the zh-CN caption does not claim exactness: ${ZH['params.command_note']}`);
  assert.match(ZH['params.command_note'], /实际启动/, `and it says what a start adds: ${ZH['params.command_note']}`);
});
