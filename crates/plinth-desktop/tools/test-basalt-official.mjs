// The explicit official-folder check of a Basalt release folder (issue #281 follow-up 2), as the Engines page drives it:
// the entry is offered for a folder nothing vouches for, opening it fetches nothing, the offer states the source, the
// checksum, the traffic and the next step, a cancel runs nothing, the confirmation belongs to the offer that was shown,
// and a run reports its result, its refusal or its cancel. The real modules run against a stubbed bridge.
// Run: node --test tools/test-basalt-official.mjs
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, writeFileSync, cpSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const js = path.join(ui, 'js');

/* ---------- the browser surface the modules touch ---------- */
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
  append() {}, remove() {}, animate: () => ({ finished: Promise.resolve() }),
  addEventListener() {}, setAttribute() {}, getAttribute: () => null, removeAttribute() {},
  querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
  focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {},
});
const viewEl = { innerHTML: '', textContent: '', querySelector: () => null, querySelectorAll: () => [], contains: () => false, animate: () => ({ finished: Promise.resolve() }) };

/** The dialog under test: it keeps what is drawn in it, and closing it tells the document's `close` listeners. */
const dlg = {
  id: 'dlg-official', open: false, innerHTML: '', dataset: {}, isConnected: true,
  get textContent() { return this.innerHTML.replace(/<[^>]*>/g, ' ').trim(); },
  querySelector: () => null, querySelectorAll: () => [],
  addEventListener() {}, getAnimations: () => [],
  showModal() { this.open = true; },
  close() { this.open = false; for (const fn of docListeners.close || []) fn({ target: this }); },
  focus() {},
};
const docListeners = {};
const byId = new Map();
/** What the page put the keyboard on (the ids the modules asked to focus). */
const focused = [];
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } }, hidden: false, activeElement: { id: '' },
  addEventListener: (type, fn) => { (docListeners[type] ||= []).push(fn); },
  querySelector: (s) => {
    if (s === '#dlg-official') return dlg;
    if (s.startsWith('[data-view=')) return viewEl;
    if (s.startsWith('#')) { if (!byId.has(s)) byId.set(s, { ...fakeEl(), id: s.slice(1), value: '', focus() { focused.push(s.slice(1)); } }); return byId.get(s); }
    return fakeEl();
  },
  querySelectorAll: () => [], createElement: () => fakeEl(), body: fakeEl(), getElementById: () => null,
};
globalThis.location = { hash: '#/engines' };

/* ---------- the bridge: every command is recorded, and answered by the test ---------- */
const calls = [];
const listeners = {};
let answers = {};
const answered = (cmd, arg) => {
  const a = answers[cmd];
  if (typeof a === 'function') return a(arg);
  if (a === undefined) throw new Error(`no answer for ${cmd}`);
  return a;
};
globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, arg) => {
      calls.push({ cmd, req: arg?.req });
      const a = answers[cmd];
      if (a instanceof Error) throw a;
      return answered(cmd, arg?.req);
    },
  },
  event: { listen: async (ev, fn) => { listeners[ev] = fn; } },
};
const emit = (ev, payload) => listeners[ev]?.({ payload });

/* ---------- the real modules, from a temp copy (relative imports stay intact), with both catalogs ---------- */
const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-basalt-official-'));
cpSync(js, dir, { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const file = (n) => new URL(`file:///${path.join(dir, n).replace(/\\/g, '/')}`);
const i18n = await import(file('i18n.js'));
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));
const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
i18n.setCatalogs({ 'zh-CN': zh, en });
i18n.setLanguage('en');
const { t } = i18n;
const store = await import(file('store.js'));
const hub = await import(file('hub.js'));
const official = await import(file('official.js'));
const engines = await import(file(path.join('screens', 'engines.js')));
const { S } = store;
const { H } = hub;

const ROOT = 'D:\\Plinth\\basalt-v0.7.4-windows-x64';
const SHA = 'ab'.repeat(32);

const OFFER = (over = {}) => ({
  engine: 'basalt',
  folder: ROOT,
  exe: `${ROOT}\\bin\\basalt.exe`,
  release: 'v0.7.4',
  source: 'github_official',
  metadata_via: 'https://api.github.com',
  package: { name: 'basalt-v0.7.4-windows-x64.zip', size: 987_654_321, sha256: SHA, path: 'D:\\Plinth\\downloads\\basalt-v0.7.4-windows-x64.zip', given: false, ready: false },
  download_bytes: 987_654_321,
  sentence: { code: 'basalt_official_offer', params: { release: 'v0.7.4', source: 'the checksum api.github.com publishes', size: 987_654_321 } },
  confirm: { folder: ROOT, release: 'v0.7.4', package: 'D:\\Plinth\\downloads\\basalt-v0.7.4-windows-x64.zip', sha256: SHA, download_bytes: 987_654_321 },
  ...over,
});

function setup() {
  calls.length = 0;
  answers = {};
  S.official = null;
  S.instance = { state: 'stopped' };
  S.current = null;
  S.engines = [{
    id: 'basalt', name: 'Basalt', note: { code: 'engine_note_basalt' }, installed: false, size_mb: 0,
    support: { level: 'works', reasons: [] }, install_parts: [],
    found: [
      { engine: 'basalt', name: 'Basalt', version: '', backend: '', root: ROOT, exe: `${ROOT}\\bin\\basalt.exe`, origin: 'a folder you added', size_bytes: 0, linked: false, recognition: null, missing: [], usable: false, reason: 'Plinth cannot tell which official Basalt release this is' },
      { engine: 'strata', name: 'Strata', version: '', backend: '', root: 'D:\\Plinth\\strata-folder', exe: null, origin: 'a folder you added', size_bytes: 0, linked: false, recognition: null, missing: [], usable: false, reason: 'not a build' },
      { engine: 'basalt', name: 'Basalt', version: 'v0.7.1', backend: 'CUDA 13', root: 'D:\\Plinth\\basalt-v0.7.1', exe: 'D:\\Plinth\\basalt-v0.7.1\\bin\\basalt.exe', origin: 'a folder you added', size_bytes: 1, linked: false, recognition: 'a pinned release', missing: [], usable: true },
    ],
  }];
  S.engineScan = { folders: ['D:\\Plinth'], env: [] };
  S.foundUse = null;
  S.engineTask = null;
  H.ready = true; H.loading = false; H.benchAsked = true; H.error = null;
  viewEl.innerHTML = '';
  dlg.innerHTML = '';
  dlg.open = false;
  dlg.dataset = {};
  focused.length = 0;
}

/** The dialog as the page shows it, and the commands the bridge was asked for. */
const drawn = () => dlg.innerHTML;
const of = (cmd) => calls.filter((c) => c.cmd === cmd);

test('the entry is offered for a Basalt folder nothing vouches for, and for nothing else', () => {
  setup();
  engines.render();
  const html = viewEl.innerHTML;
  const entries = [...html.matchAll(/data-action="official-open" data-root="([^"]+)"/g)].map((m) => m[1]);
  assert.deepEqual(entries, [ROOT], 'only the folder the scan could not vouch for offers the check');
  assert.ok(!html.includes('D:\\Plinth\\strata-folder"'), 'another engine\'s rejected folder has no entry');
  assert.ok(!html.includes(`data-action="official-open" data-root="D:\\Plinth\\basalt-v0.7.1"`), 'a usable build has no entry');
  assert.ok(html.includes(t('official.entry')), 'the entry is worded from the catalog');
});

test('opening the dialog fetches nothing and asks for the release and the optional package', () => {
  setup();
  official.openOfficial(ROOT);
  assert.equal(calls.length, 0, 'nothing is asked of the backend to open it');
  const html = drawn();
  assert.ok(html.includes('id="official-release"'), 'the release field is there');
  assert.ok(html.includes('id="official-package"'), 'the optional local package field is there');
  assert.ok(html.includes(t('official.compare_note')), 'it says what is compared');
  assert.ok(html.includes(ROOT), 'it names the folder');
  assert.equal(S.official.state, 'form');
});

test('a preview without a release says so and calls nothing', async () => {
  setup();
  official.openOfficial(ROOT);
  await official.actions['official-preview']();
  assert.equal(calls.length, 0);
  assert.ok(drawn().includes(t('official.release_needed')));
  assert.equal(S.official.state, 'form');
});

test('the offer states the source, the checksum, the traffic and the next step, and fetches nothing', async () => {
  setup();
  answers.engine_official_offer = OFFER();
  official.openOfficial(ROOT);
  official.onInput({ target: { id: 'official-release', value: ' v0.7.4 ' } });
  await official.actions['official-preview']();
  assert.deepEqual(of('engine_official_offer').map((c) => c.req), [{ engine: 'basalt', root: ROOT, release: 'v0.7.4', package: null }], 'exactly one read-only question, with the release the person typed');
  assert.equal(of('engine_official_verify').length, 0, 'nothing is run before the confirmation');
  const html = drawn();
  assert.equal(S.official.state, 'offer');
  assert.ok(html.includes(t('official.source.github_official')), 'where the checksum comes from');
  assert.ok(html.includes(SHA), 'the checksum the package must have');
  assert.ok(html.includes('basalt-v0.7.4-windows-x64.zip'), 'the package');
  assert.ok(html.includes(t('official.traffic_some', { size: 987_654_321 })), 'the traffic it would cause');
  assert.ok(html.includes(t('official.next_step')), 'the next step');
  assert.ok(html.includes(t('official.row_answered')), 'which address answered');
});

test('a package already on disk costs no traffic and says so', async () => {
  setup();
  answers.engine_official_offer = OFFER({ download_bytes: 0, package: { ...OFFER().package, ready: true } });
  official.openOfficial(ROOT);
  S.official.release = 'v0.7.4';
  await official.actions['official-preview']();
  const html = drawn();
  assert.ok(html.includes(t('official.traffic_none')));
  assert.ok(html.includes(t('official.next_step_ready')));
});

test('a refusal of the offer (no source, a wrong package) is shown and nothing is run', async () => {
  setup();
  answers.engine_official_offer = new Error(JSON.stringify({ code: 'basalt_official_no_source', params: { release: 'v0.7.4', sources: 'api.github.com' } }));
  official.openOfficial(ROOT);
  S.official.release = 'v0.7.4';
  await official.actions['official-preview']();
  assert.equal(S.official.state, 'form');
  assert.ok(drawn().includes(t('msg.basalt_official_no_source.what')), 'the backend\'s own words');
  assert.equal(of('engine_official_verify').length, 0);
});

test('cancelling an offer runs nothing', async () => {
  setup();
  answers.engine_official_offer = OFFER();
  official.openOfficial(ROOT);
  S.official.release = 'v0.7.4';
  await official.actions['official-preview']();
  assert.equal(S.official.state, 'offer');
  official.actions['official-close']();
  assert.equal(of('engine_official_verify').length, 0, 'a cancel never starts the check');
  assert.equal(S.official, null, 'and the dialog is gone');
});

test('the confirmation sent is the one the offer answered, and the run reports its result', async () => {
  setup();
  const offer = OFFER();
  answers.engine_official_offer = offer;
  answers.engine_official_verify = { task_id: 'official-7' };
  official.openOfficial(ROOT);
  S.official.release = 'v0.7.4';
  await official.actions['official-preview']();
  await official.actions['official-verify']();
  assert.deepEqual(of('engine_official_verify').map((c) => c.req), [{ engine: 'basalt', root: ROOT, release: 'v0.7.4', package: null, confirmed: offer.confirm }], 'the run carries the confirmation of exactly this offer');
  assert.equal(S.official.state, 'running');
  assert.equal(dlg.dataset.busy, 'true', 'a run in flight keeps its dialog');
  emit('official://state', { task_id: 'official-7', state: 'running', stage: 'fetch', pct: 0.5 });
  official.draw();
  assert.ok(drawn().includes(t('official.stage.fetch')));
  emit('official://state', { task_id: 'official-7', state: 'running', stage: 'import' });
  official.draw();
  assert.ok(drawn().includes(t('official.import_started')), 'the import cannot be stopped any more, and says so');
  emit('official://state', {
    task_id: 'official-7', state: 'done',
    result: {
      verified: { code: 'basalt_official_verified', params: { release: 'v0.7.4', folder: ROOT, files: 6 } },
      release: 'v0.7.4', folder: ROOT, files: 6,
      imported: { engine: 'basalt', version: 'v0.7.4', backend: 'cuda13', root: 'D:\\Plinth\\engines\\basalt\\v0.7.4-cuda13', mode: 'Hardlinked' },
      missing: ['the CUDA 13 runtime libraries'], notes: [],
    },
  });
  official.draw();
  const html = drawn();
  assert.equal(S.official.state, 'done');
  assert.ok(html.includes(t('msg.basalt_official_verified', { release: 'v0.7.4', folder: ROOT, files: 6 })), 'the verified sentence');
  assert.ok(html.includes(t('official.done_next')), 'the next step');
  assert.ok(html.includes('the CUDA 13 runtime libraries'), 'what the build still lacks');
  assert.ok(html.includes(t('official.missing_parts_basalt', { list: 'the CUDA 13 runtime libraries' })), 'the Basalt import gets the Basalt-only missing-parts note');
  assert.ok(!html.includes('needs no Python') && html.includes('serving Python is separate'), 'serving Python stays a separate requirement');
});

test('another engine result uses the shared missing-parts summary, never the Basalt-only explanation', async () => {
  setup();
  answers.engine_official_offer = OFFER();
  answers.engine_official_verify = { task_id: 'official-other' };
  official.openOfficial(ROOT);
  S.official.release = 'v0.7.4';
  await official.actions['official-preview']();
  await official.actions['official-verify']();
  emit('official://state', {
    task_id: 'official-other', state: 'done',
    result: {
      verified: { code: 'basalt_official_verified', params: { release: 'v0.7.4', folder: ROOT, files: 6 } },
      release: 'v0.7.4', folder: ROOT, files: 6,
      imported: { engine: 'strata', version: 'v0.7.4', backend: 'cuda13', root: 'D:\\Plinth\\engines\\strata\\v0.7.4-cuda13', mode: 'Hardlinked' },
      missing: ['the CUDA 13 runtime libraries'], notes: [],
    },
  });
  official.draw();
  const html = drawn();
  assert.ok(html.includes(t('official.missing_parts', { list: 'the CUDA 13 runtime libraries' })), 'the shared list wording is shown for a non-Basalt engine');
  assert.ok(!html.includes(t('official.missing_parts_basalt', { list: 'the CUDA 13 runtime libraries' })), 'the Basalt-specific explanation is not shown to another engine');
});

test('a refusal of the run is shown with its own words, and nothing is imported', async () => {
  setup();
  answers.engine_official_offer = OFFER();
  answers.engine_official_verify = { task_id: 'official-8' };
  official.openOfficial(ROOT);
  S.official.release = 'v0.7.4';
  await official.actions['official-preview']();
  await official.actions['official-verify']();
  emit('official://state', { task_id: 'official-8', state: 'failed', error: { code: 'basalt_official_folder_differs', params: { path: ROOT, detail: 'bin/cudart64_13.dll is in the folder but not in the official package' }, next: [] } });
  official.draw();
  const html = drawn();
  assert.equal(S.official.state, 'failed');
  assert.ok(html.includes(t('msg.basalt_official_folder_differs.what')), 'the difference is named');
  assert.ok(html.includes('cudart64_13.dll'), 'and the file that differs');
  assert.ok(html.includes(t('official.failed_next')), 'the next step');
});

test('a stop asks the backend to stop the run, and a cancelled run says nothing was imported', async () => {
  setup();
  answers.engine_official_offer = OFFER();
  answers.engine_official_verify = { task_id: 'official-9' };
  answers.engine_official_cancel = { cancelled: true };
  official.openOfficial(ROOT);
  S.official.release = 'v0.7.4';
  await official.actions['official-preview']();
  await official.actions['official-verify']();
  await official.actions['official-stop']();
  assert.deepEqual(of('engine_official_cancel').map((c) => c.req), [{ task_id: 'official-9' }]);
  emit('official://state', { task_id: 'official-9', state: 'cancelled', error: { code: 'step_cancelled', params: {} } });
  official.draw();
  assert.equal(S.official.state, 'cancelled');
  assert.ok(drawn().includes(t('official.cancelled')));
  assert.equal(of('engine_official_verify').length, 1, 'the run was started once, and stopped');
});

test('a retry is a new run: the id of the one before is retired, its late events never reach the next, and Stop cancels the current run', async () => {
  setup();
  answers.engine_official_offer = OFFER();
  answers.engine_official_verify = { task_id: 'official-7' };
  answers.engine_official_cancel = { cancelled: true };
  official.openOfficial(ROOT);
  S.official.release = 'v0.7.4';
  await official.actions['official-preview']();
  await official.actions['official-verify']();
  assert.equal(S.official.task_id, 'official-7');
  emit('official://state', { task_id: 'official-7', state: 'failed', error: { code: 'basalt_official_confirm_changed', params: { detail: 'what was confirmed is no longer what this check would do' }, next: [] } });
  official.draw();
  assert.equal(S.official.state, 'failed');

  // try again: a new run, with its own id
  answers.engine_official_verify = { task_id: 'official-8' };
  await official.actions['official-change']();
  assert.equal(S.official.task_id, null, 'the next run does not start with the id of the one before it');
  await official.actions['official-preview']();
  await official.actions['official-verify']();
  assert.equal(S.official.task_id, 'official-8', 'the dialog follows the run it started');

  // a late event of the retired run is not this run's: it neither shows a stage nor ends the dialog
  emit('official://state', { task_id: 'official-7', state: 'running', stage: 'import', pct: 0.5 });
  assert.equal(S.official.state, 'running');
  assert.equal(S.official.importing, false, 'the late stage of the retired run does not touch this one');
  emit('official://state', { task_id: 'official-7', state: 'done', result: { release: 'v0.7.4', files: 5 } });
  assert.equal(S.official.state, 'running', 'a late result of the retired run cannot end this run');
  assert.equal(S.official.result, null);

  // Stop cancels the run this dialog shows - and only that one
  await official.actions['official-stop']();
  assert.deepEqual(of('engine_official_cancel').map((c) => c.req), [{ task_id: 'official-8' }], 'the current run, never the retired one');
  emit('official://state', { task_id: 'official-8', state: 'cancelled', error: { code: 'step_cancelled', params: {} } });
  official.draw();
  assert.equal(S.official.state, 'cancelled');
});

test('Stop while the id of the run is still on its way cancels exactly that run, never a guess', async () => {
  setup();
  answers.engine_official_offer = OFFER();
  let answer;
  answers.engine_official_verify = () => new Promise((r) => { answer = r; });
  answers.engine_official_cancel = { cancelled: true };
  official.openOfficial(ROOT);
  S.official.release = 'v0.7.4';
  await official.actions['official-preview']();
  const run = official.actions['official-verify']();
  await official.actions['official-stop']();
  assert.equal(of('engine_official_cancel').length, 0, 'nothing is cancelled before the backend names the run');
  answer({ task_id: 'official-11' });
  await run;
  assert.deepEqual(of('engine_official_cancel').map((c) => c.req), [{ task_id: 'official-11' }], 'the stop goes to the run that was started, as soon as its id is known');
});

test('a run in flight keeps its dialog, and the keyboard stays on the button that can stop it', async () => {
  setup();
  answers.engine_official_offer = OFFER();
  answers.engine_official_verify = { task_id: 'official-12' };
  official.openOfficial(ROOT);
  S.official.release = 'v0.7.4';
  await official.actions['official-preview']();
  await official.actions['official-verify']();
  assert.equal(dlg.dataset.busy, 'true');
  official.actions['official-close']();
  assert.equal(dlg.open, true, 'the dialog cannot be closed while its run is in flight');
  assert.equal(S.official.state, 'running');
  focused.length = 0;
  emit('official://state', { task_id: 'official-12', state: 'running', stage: 'fetch', pct: 0.25 });
  official.draw();
  assert.ok(drawn().includes('id="official-stop"'), 'the one control that can stop the run is still there');
  assert.ok(focused.includes('official-stop'), 'a progress redraw keeps the focus on it');
});

test('inputs that are not the ones the offer was made for are never confirmed', async () => {
  setup();
  answers.engine_official_offer = OFFER();
  answers.engine_official_verify = { task_id: 'official-10' };
  official.openOfficial(ROOT);
  S.official.release = 'v0.7.4';
  await official.actions['official-preview']();
  S.official.release = 'v0.7.3'; // the person went back and typed another release
  await official.actions['official-verify']();
  assert.equal(of('engine_official_verify').length, 0, 'the old confirmation is not used for another release');
  assert.equal(S.official.state, 'form', 'the offer has to be shown again');
});

test('Enter in the release field asks for the offer, like the button', async () => {
  setup();
  answers.engine_official_offer = OFFER();
  official.openOfficial(ROOT);
  S.official.release = 'v0.7.4';
  official.onKey({ key: 'Enter', target: { id: 'official-release' }, preventDefault() {} });
  await new Promise((r) => setImmediate(r));
  assert.equal(of('engine_official_offer').length, 1);
});

test('the dialog is not dismissed while a run is in flight', () => {
  const main = readFileSync(path.join(js, 'main.js'), 'utf8');
  assert.match(main, /dataset\?\.busy !== 'true'/, 'the backdrop and an ordinary Escape leave a busy dialog alone');
  assert.match(main, /else if \(busyDialog\(e\.target\)\) e\.preventDefault\(\);/, 'the native cancel is cancelled for a busy dialog, or the browser closes it whatever the page says');
  assert.match(main, /if \(busyDialog\(open\[open\.length - 1\]\)\) \{ e\.preventDefault\(\); return; \}/, 'Escape closes nothing while a busy dialog is on top');
  const src = readFileSync(path.join(js, 'official.js'), 'utf8');
  assert.match(src, /dlg\.dataset\.busy = o\.state === 'running' \? 'true' : 'false'/, 'the dialog says when it is busy');
  assert.match(src, /if \(S\.official\?\.state === 'running'\) return;/, 'and its own close action refuses while the run is in flight');
  assert.match(src, /if \(id && retired\.has\(id\)\) return;/, 'a late event of a retired run is never taken for the current one');
});

test('the IPC routes are the ones the real backend registers, and the demo backend has none of them', () => {
  const api = readFileSync(path.join(js, 'api.js'), 'utf8');
  const mod = readFileSync(path.join(here, '..', 'src', 'real', 'mod.rs'), 'utf8');
  const src = readFileSync(path.join(here, '..', 'src', 'real', 'official.rs'), 'utf8');
  const demo = readFileSync(path.join(here, '..', 'src', 'lib.rs'), 'utf8');
  for (const cmd of ['engine_official_offer', 'engine_official_verify', 'engine_official_cancel', 'pick_official_package']) {
    assert.ok(api.includes(`call('${cmd}'`), `api.js calls ${cmd}`);
    assert.ok(mod.includes(`official::${cmd},`), `the real backend's handler list registers ${cmd}`);
    assert.ok(new RegExp(`#\\[tauri::command\\][\\s\\S]{0,80}pub (async )?fn ${cmd}\\(`).test(src), `${cmd} is a Tauri command in official.rs`);
    assert.ok(!demo.includes(cmd), `the demo backend does not answer ${cmd}: it has no folder to check and must not pretend to`);
  }
  // desktop-local only: nothing here goes through the gateway or the LAN management API
  assert.ok(!/\bhub::|\bremote::|hub_call/.test(src), 'the module adds no gateway or management route');
});

test('both languages say what may go online and what does not happen before the confirmation', () => {
  const keys = ['official.eyebrow', 'official.next_step', 'official.next_step_ready', 'msg.basalt_official_confirm_changed.why', 'msg.basalt_official_no_source.why'];
  for (const [lang, cat] of [['en', en], ['zh-CN', zh]]) {
    for (const k of keys) {
      const s = cat[k];
      assert.ok(/engine package|引擎安装包/.test(s), `${lang} ${k} names the engine package, not "anything": ${s}`);
      assert.ok(!/nothing fetched|nothing is fetched|nothing was fetched|不会下载任何文件|没有下载任何文件/.test(s), `${lang} ${k} does not claim that nothing at all is fetched: ${s}`);
      assert.ok(!/\boffline\b|离线/.test(s), `${lang} ${k} does not call the dialog offline: ${s}`);
    }
    for (const k of ['official.eyebrow', 'official.next_step', 'official.next_step_ready']) {
      assert.ok(/online|联网/.test(cat[k]), `${lang} ${k} says that the release and its checksum may be looked up online: ${cat[k]}`);
      assert.ok(/imported|导入/.test(cat[k]), `${lang} ${k} says that nothing is imported before the confirmation: ${cat[k]}`);
    }
    // a package already on this PC is used as it is: no package is downloaded for it
    assert.ok(/already on disk|磁盘上已有/.test(cat['official.next_step_ready']) && /No engine package is downloaded|不会下载引擎安装包/.test(cat['official.next_step_ready']), `${lang}: a package on disk costs no package download: ${cat['official.next_step_ready']}`);
  }
});

test('both languages carry every word of the dialog and the re-confirmation message', () => {
  const keys = Object.keys(en).filter((k) => k.startsWith('official.'));
  assert.ok(keys.length >= 30, `the dialog has its own keys (${keys.length})`);
  for (const k of keys) assert.ok(zh[k], `zh-CN has ${k}`);
  for (const k of Object.keys(zh).filter((x) => x.startsWith('official.'))) assert.ok(en[k], `en has ${k}`);
  for (const k of ['msg.basalt_official_confirm_changed.what', 'msg.basalt_official_confirm_changed.why']) {
    assert.ok(en[k] && zh[k], `${k} exists in both languages`);
    assert.ok(en[k].includes('{detail}') || k.endsWith('.what'), `${k} uses its parameter`);
  }
  // the words a person reads before anything is fetched
  for (const k of ['official.source.pinned', 'official.source.signed_manifest', 'official.source.github_official', 'official.traffic_none', 'official.next_step', 'official.compare_note']) {
    assert.ok(en[k] && zh[k], `${k} exists in both languages`);
  }
});
