// Issue #279: Basalt's conversation cache precision. The Parameters screen takes the choices from the catalog (the one
// judge the plans and the launch use), says what the backend has to say beside the control in the interface language,
// keeps a value it cannot draw when saving, and previews the model entry Plinth writes instead of a command line Basalt
// does not take.
//
// The real modules run in Node (a temp copy, window.__TAURI__ stubbed, the way test-params-019.mjs loads them); the
// management routes are answered by the stub. Run: node --test tools/test-params-kv-basalt.mjs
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
const dialog = fakeEl({ innerHTML: 'Confirm' });
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (s) => (s.startsWith('[data-view=') ? viewEl : s === '#toasts' ? toasts : s === '#params-prof-name' ? profName : s === '#dlg-confirm' ? dialog : s.startsWith('#dc-') ? fakeEl() : null),
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
  getElementById: () => null,
};
globalThis.location = { hash: '#/models/downloaded' };

const REPO = 'SC117/Qwen4-35B-A3B-Basalt';
const REV = 'main';
// The screen loads a model's file once and keeps it, so every test opens a model id of its own.
let serial = 0;
let FILE = '';
let ID = '';
const nextModel = () => { FILE = `Qwen4-35B-A3B-abliterated-${++serial}.basalt`; ID = `${REPO}/${REV}/${FILE}`; return ID; };

// What `/params/catalog` answers for Basalt, in the shape the backend gives (crates/plinth-engines/src/params.rs): the
// choices and the notes come from the shared judge, and each note is an i18n key with the English sentence beside it.
const spec = (key, group, label, why, extra = {}) => ({ key, group, kind: 'text', advanced: false, label, description: why, unit: 'none', default: null, options: [], requires_restart: true, engines: ['basalt'], formats: ['basalt'], supported: true, why_not: null, notes: [], ...extra });
const NOTE = (key) => ({ key, text: EN[key] });
const CATALOG = [
  spec('context', 'basics', 'params.context', 'params.context_why', { kind: 'number' }),
  spec('preset', 'basics', 'params.preset', 'params.preset_why', { kind: 'enum' }),
  spec('alias', 'basics', 'params.alias', 'params.alias_why'),
  spec('tuning.devices', 'speed', 'params.devices', 'params.devices_why', { kind: 'cards' }),
  spec('tuning.cache_type', 'speed', 'params.cache_type', 'params.cache_type_why', {
    kind: 'enum', options: ['nvfp4'],
    notes: [NOTE('params.kv_note.basalt_control'), NOTE('params.kv_note.requested_not_reported')],
  }),
  // a control Basalt has no option for: still drawn disabled, with its reason, and never a note it did not get
  spec('tuning.flash_attn', 'speed', 'params.flash_attn', 'params.flash_attn_why', { kind: 'bool', supported: false, why_not: 'engine_has_no_option' }),
  spec('extra_args', 'advanced', 'params.extra_args', 'params.extra_args_why', { kind: 'raw', supported: false, why_not: 'engine_has_no_option' }),
];

const KV_CATALOG = CATALOG.map((x) => ({
  ...x,
  engines: ['kvmem'],
  ...(x.key === 'tuning.cache_type' ? { options: ['f16', 'q8_0'], notes: [] } : {}),
}));
const onDisk = new Map();
const writes = [];
const saveCalls = [];
const calls = [];
let version = 0;
const launchFile = (id, extra = {}) => ({ schemaVersion: 1, model: id, engine: 'basalt', preset: 'balanced', ...extra });
const fingerprint = () => ({ identity: 'fixture', mtime_ms: 1000 + ++version, size: 100 + version, sha256: `sha-${version}` });

globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args?.req;
      calls.push([cmd, req]);
      switch (cmd) {
        case 'settings_get': return { presets: {}, current_model: null, library_files: {} };
        case 'hub_search': return [];
        case 'library': return [];
        case 'settings_set': return req?.patch || {};
        case 'hub_probe': return { layers: 40, ctx_train: 1048576, kv_heads: 2, head_dim: 256 };
        case 'hub_call': {
          const { method, path: p } = req;
          if (p === '/models') return { status: 200, body: { data: [] } };
          if (p === '/params/catalog') {
            const engine = new URLSearchParams(req.query || '').get('engine') || 'basalt';
            return { status: 200, body: { schemaVersion: 1, engine, native: false, owned_flags: [], params: engine === 'kvmem' ? KV_CATALOG : CATALOG } };
          }
          if (p === '/models/fit') return { status: 200, body: { fits: true, estimated: false } };
          if (p === '/models/settings' && method === 'GET') return { status: 200, body: { model: ID, settings: { profiles: [] } } };
          if (p === '/models/params' && method === 'GET') {
            const file = onDisk.get(ID) || null;
            return { status: 200, body: { model: ID, path: 'C:\\params\\x.launch.json', exists: !!file, file, fingerprint: file ? fingerprint() : null } };
          }
          if (p === '/models/params' && method === 'POST') {
            saveCalls.push(req.body);
            onDisk.set(req.body.model, req.body.file);
            writes.push(req.body);
            return { status: 200, body: { model: req.body.model, path: 'C:\\params\\x.launch.json', exists: true, file: req.body.file, fingerprint: fingerprint() } };
          }
          return { status: 200, body: {} };
        }
        default: return {};
      }
    },
  },
  event: { listen: async () => {} },
};

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-params-kv-'));
cpSync(js, dir, { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const file = (n) => new URL(`file:///${path.join(dir, n).replace(/\\/g, '/')}`);
const I = await import(file('i18n.js'));
I.setCatalogs({ en: EN, 'zh-CN': ZH });
I.setLanguage('en');
const store = await import(file('store.js'));
const params = await import(file(path.join('screens', 'params.js')));
const { S } = store;

const row = () => ({
  id: `${REPO}@${REV}`, repo: REPO, name: 'Qwen4-35B-A3B', revision: REV, path: 'X:\\models\\Qwen4', size_gb: 34, source: 'download',
  files: [{ id: ID, name: FILE, size_gb: 34, kind: 'model', hash_state: 'ok' }],
});
const btn = () => ({ classList: { add() {}, remove() {} }, dataset: {}, addEventListener() {} });

async function open(disk = null) {
  nextModel();
  if (disk) onDisk.set(ID, disk);
  saveCalls.length = 0;
  writes.length = 0;
  calls.length = 0;
  viewEl.innerHTML = '';
  S.library = [row()];
  S.cards = new Map([[REPO, { engines: ['basalt'] }]]);
  S.current = { repo: REPO, file: FILE, engine: 'basalt', revision: REV };
  S.instance = { state: 'stopped' };
  location.hash = `#/models/params/${encodeURIComponent(ID)}`;
  await params.render();
}
const html = () => viewEl.innerHTML;
const has = (needle, label) => assert.ok(html().includes(needle), `${label}: expected ${JSON.stringify(needle)} in the page`);
const lacks = (needle, label) => assert.ok(!html().includes(needle), `${label}: ${JSON.stringify(needle)} must not be on the page`);
// The choices of the conversation cache precision select, as drawn.
const kvChoices = () => (html().match(/id="p-kv"[^>]*>(.*?)<\/select>/s) || [])[1] || '';

test('the choices come from the catalog, not from a list written in the page', async () => {
  await open(launchFile(ID, { context: 8192 }));
  const choices = kvChoices();
  assert.match(choices, /<option value="nvfp4"/, 'the catalog\'s nvfp4 is offered');
  assert.ok(!choices.includes('value="q8_0"'), 'a precision the catalog does not list for Basalt is not invented here');
  assert.ok(!choices.includes('value="f16"'), 'fp16 is the default, which the empty choice already is');
  // the control is enabled: the catalog says this engine has the option
  assert.ok(!/id="p-kv"[^>]*disabled/.test(html()), 'the control is drawn enabled');
});

test('the notes the backend sends are drawn in the interface language', async () => {
  await open(launchFile(ID, { context: 8192 }));
  has('data-note="params.kv_note.basalt_control"', 'the control note is drawn');
  has('data-note="params.kv_note.requested_not_reported"', 'and the requested-value note');
  // the sentence itself is in the page, HTML-escaped as the screen writes it
  has('conversation cache precision as the', 'the English sentence of the control note');
  has('does not report the precision it uses', 'the English sentence of the requested-value note');
  lacks('params.kv_note.build_has_kv', 'a note the backend did not send is not invented');
  // both catalogs carry every key the backend can send, so the other language says the same thing
  for (const key of Object.keys(EN).filter((k) => k.startsWith('params.kv_note.'))) {
    assert.ok(key in ZH, `${key} has a Chinese sentence too`);
  }
});

test('KV evidence copy separates the checked v0.7.1 guide/build from upstream v0.10.0 and other builds in both languages', () => {
  const keys = [
    'params.kv_note.unmeasured', 'params.kv_note.unmeasured_v010', 'params.kv_note.unmeasured_other',
    'params.kv_note.no_batch_kernels', 'params.kv_note.no_batch_kernels_v010', 'params.kv_note.no_batch_kernels_other',
    'params.kv_note.one_card', 'params.kv_note.one_card_v010', 'params.kv_note.one_card_other',
    'params.kv_note.more_than_one_card', 'params.kv_note.more_than_one_card_v010', 'params.kv_note.more_than_one_card_other',
    'params.kv_note.cards_unknown', 'params.kv_note.cards_unknown_v010', 'params.kv_note.cards_unknown_other',
    'params.kv_note.kv_resident_conflict', 'params.kv_note.kv_resident_conflict_v010', 'params.kv_note.kv_resident_conflict_other',
  ];
  const v071 = keys.filter((k) => !k.endsWith('_v010') && !k.endsWith('_other'));
  const v010 = keys.filter((k) => k.endsWith('_v010'));
  const other = keys.filter((k) => k.endsWith('_other'));
  const forbidden = [
    /verified nvfp4/i, /has verified/i, /verification covers/i, /验证过 nvfp4/, /只在 Basalt v0\.7\.1 上验证过/, /验证的 Basalt/,
    /stays idle/i, /every other card/i, /保持空闲/, /其余显卡保持/,
    /not changing/i, /changing behavior/i, /不改变/, /既有行为/, /这里不改变/,
  ];
  for (const [lang, cat] of [['en', EN], ['zh-CN', ZH]]) {
    const en = lang === 'en';
    for (const key of keys) {
      assert.equal(typeof cat[key], 'string', `${lang} has ${key}`);
      assert.ok(cat[key].length > 0, `${key} is not empty`);
      for (const bad of forbidden) assert.doesNotMatch(cat[key], bad, `${lang} ${key} must not say ${bad}`);
    }
    for (const key of v071) {
      assert.match(cat[key], en ? /Plinth checked the Basalt v0\.7\.1 guide\/build/ : /Plinth 核对过 Basalt v0\.7\.1 的指南\/构建/, `${lang} ${key}`);
      assert.doesNotMatch(cat[key], /v0\.10\.0|Upstream|上游/, `${lang} ${key}`);
    }
    for (const key of v010) {
      assert.match(cat[key], en ? /Upstream Basalt v0\.10\.0/ : /上游 Basalt v0\.10\.0/, `${lang} ${key}`);
      assert.match(cat[key], en ? /Plinth has not tested this imported build/ : /Plinth 未实测这次导入的构建/, `${lang} ${key}`);
    }
    for (const key of other) {
      assert.match(cat[key], en ? /Plinth checked only the Basalt v0\.7\.1 guide\/build/ : /Plinth 只核对过 Basalt v0\.7\.1 的指南\/构建/, `${lang} ${key}`);
      assert.doesNotMatch(cat[key], /v0\.10\.0|Upstream|上游|peer\/split/, `${lang} ${key}`);
      if (!key.endsWith('kv_resident_conflict_other')) assert.match(cat[key], /at load|在加载时/, `${lang} ${key} explains the request and load boundary`);
    }
    assert.match(cat['params.kv_note.unmeasured'], en ? /Plinth has not measured nvfp4/ : /Plinth 自身也未实测 nvfp4/);
    assert.match(cat['params.kv_note.unmeasured_other'], en ? /has not measured nvfp4, and has no KV evidence for this build/ : /既未实测 nvfp4，也没有这个构建的 KV 证据/);
    assert.match(cat['params.kv_note.no_batch_kernels_other'], en ? /has no evidence for this build/ : /对这个构建没有证据/);
    assert.match(cat['params.kv_note.no_batch_kernels_v010'], en ? /batch attention kernel formats/ : /批量注意力核格式/);
    for (const key of ['params.kv_note.one_card_v010', 'params.kv_note.more_than_one_card_v010', 'params.kv_note.cards_unknown_v010']) {
      assert.match(cat[key], /peer\/split/, `${lang} ${key} keeps the v0.10 upstream scope`);
    }
    for (const key of ['params.kv_note.one_card', 'params.kv_note.one_card_v010', 'params.kv_note.one_card_other']) {
      assert.match(cat[key], en ? /does not check other GPUs/ : /不检查其余显卡/, `${lang} ${key}`);
    }
    for (const key of ['params.kv_note.one_card_other', 'params.kv_note.more_than_one_card_other', 'params.kv_note.cards_unknown_other']) {
      assert.match(cat[key], en ? /makes no nvfp4 card-count claim/ : /不对这个构建的 nvfp4 显卡数量作任何说法/, `${lang} ${key}`);
      assert.doesNotMatch(cat[key], /Plinth has verified|Plinth 只在|只在 Basalt/, `${lang} ${key}`);
    }
    assert.match(cat['params.kv_note.kv_resident_conflict_v010'], en ? /Plinth writes fp16 for this launch because it carries kv-resident/ : /本次启动带有 kv-resident，Plinth 为本次启动改写 fp16/);
    assert.match(cat['params.kv_note.kv_resident_conflict_other'], en ? /writes fp16 for this launch/ : /本次启动改写为 fp16/);
  }
});

test('a value the catalog does not offer survives a save untouched', async () => {
  // a file written by hand asks for int8: the screen has no choice for it, and saving something else must not drop it
  await open(launchFile(ID, { context: 8192, tuning: { cache_type: 'q8_0' } }));
  await params.actions['params-save'](btn());
  assert.equal(saveCalls.length, 1);
  assert.equal(saveCalls[0].file.tuning.cache_type, 'q8_0', 'the file\'s own precision is written back');
});

test('a value the catalog does not offer is shown as itself, not as the default', async () => {
  await open(launchFile(ID, { context: 8192, tuning: { cache_type: 'q8_0' } }));
  const choices = kvChoices();
  // the file's own value is drawn and selected, so the screen never says "default" while the start uses int8
  assert.match(choices, /<option value="q8_0" selected>/, 'the file\'s own value is drawn and selected');
  assert.ok(!/<option value="" selected>/.test(choices), 'Plinth\'s default is not shown as the current value');
  has('q8_0', 'the word itself is on the page');
  // and the preview says what the start will write
  assert.match(params.argv(), /models\[0\]\.kv = "int8"/);
});

test('changing the alias keeps the file\'s own precision', async () => {
  await open(launchFile(ID, { context: 8192, alias: 'old', tuning: { cache_type: 'q4_0' } }));
  const box = { dataset: { p: 'alias' }, value: 'new', classList: { add() {}, remove() {}, contains: () => false } };
  viewEl.contains = (x) => x === box;
  params.onInput({ target: box });
  await params.actions['params-save'](btn());
  assert.equal(saveCalls[0].file.alias, 'new');
  assert.equal(saveCalls[0].file.tuning.cache_type, 'q4_0', 'an alias change never drops the precision');
});

test('the default can be chosen again in one move, and the save drops the precision', async () => {
  await open(launchFile(ID, { context: 8192, tuning: { cache_type: 'q8_0' } }));
  const box = { dataset: { p: 'kv' }, value: '', classList: { add() {}, remove() {}, contains: () => false } };
  viewEl.contains = (x) => x === box;
  params.onInput({ target: box });
  await params.actions['params-save'](btn());
  assert.equal(saveCalls[0].file.tuning?.cache_type, undefined, 'the default is written as no precision at all');
  // and what was saved is what a restart reads: the page draws the default, and the preview writes fp16
  assert.match(kvChoices(), /<option value="" selected>/);
  assert.match(params.argv(), /models\[0\]\.kv = "fp16"/);
});

test('choosing nvfp4 saves it, and the preview shows the model entry Plinth writes', async () => {
  await open(launchFile(ID, { context: 8192 }));
  const box = { dataset: { p: 'kv' }, value: 'nvfp4', classList: { add() {}, remove() {}, contains: () => false } };
  viewEl.contains = (x) => x === box;
  params.onInput({ target: box });
  await params.actions['params-save'](btn());
  assert.equal(saveCalls[0].file.tuning.cache_type, 'nvfp4');
  // Basalt is started with a generated config, not an argument line: the preview says what the entry will hold
  assert.match(params.argv(), /serve --config basalt_config\.json/);
  assert.match(params.argv(), /models\[0\]\.kv = "nvfp4"/);
  assert.match(params.argv(), /requested value/);
});

test('a launch that asks for nothing previews the default word', async () => {
  await open(launchFile(ID, { context: 8192 }));
  assert.match(params.argv(), /models\[0\]\.kv = "fp16"/);
  lacks('--kv', 'no --kv flag is invented for an engine that takes none');
});


async function openKvmem() {
  nextModel();
  FILE = FILE.replace(/\.basalt$/i, '.gguf');
  ID = `${REPO}/${REV}/${FILE}`;
  viewEl.innerHTML = '';
  calls.length = 0;
  S.library = [row()];
  S.cards = new Map([[REPO, { engines: ['kvmem'] }]]);
  S.current = { repo: REPO, file: FILE, engine: 'kvmem', revision: REV };
  S.instance = { state: 'stopped' };
  S.hw = { os: 'Windows', gpus: [] };
  onDisk.set(ID, { schemaVersion: 1, model: ID, engine: 'kvmem', preset: 'balanced', context: 4096 });
  location.hash = `#/models/params/${encodeURIComponent(ID)}`;
  await params.render();
}

test('the KVMem preview is a labeled, non-copyable template', async () => {
  await openKvmem();
  const preview = params.argv();
  assert.match(preview, /<cuda\|hip>/, `the preview has unresolved placeholders: ${preview}`);
  assert.ok(preview.includes('runtime\\python\\python.exe tools\\polystrata\\server.py'), `expected reviewed launcher paths: ${preview}`);
  has(EN['params.kvmem_command_template'], 'the template warning is drawn');
  has(EN['params.kvmem_note'], 'the state-isolation note is drawn');
  lacks('data-action="params-copy"', 'no copy button is drawn for the KVMem template');
  let copied = 0;
  Object.defineProperty(globalThis, 'navigator', { value: { clipboard: { writeText: async () => { copied++; } } }, configurable: true });
  await params.actions['params-copy'](btn());
  assert.equal(copied, 0, 'the copy action is guarded even if invoked directly');
});
