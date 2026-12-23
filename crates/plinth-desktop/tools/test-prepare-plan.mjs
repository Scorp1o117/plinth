// Issue #76: the prepare page's plan request. Three defects pinned here:
//  1. ensurePlan() used to publish its key before awaiting api.plan(), so a re-render during the
//     request hit `key === P.key` and got null with no plan, no loading and no error; and an engine
//     switch fired two plans (one from setCurrent's notify render, one from onChange's own render).
//     Now: one in-flight request per key, superseded answers are discarded by token, and render shows
//     a loading state while the plan is being made.
//  2. Choosing a variant of the offline catalog card used to write the variant id
//     ("UD-Q4_K_XL/Qwen4-...-UD-Q4_K_XL") as the selection's file. Now the real file name
//     (with .gguf and the -00001-of-00002 shard naming) is resolved before it is saved, and a
//     saved real name still finds its file on an offline card after a reload.
//  3. A plan that fails with plan_needs_files (a specialist engine with an empty library) must be
//     shown on the page, with the start buttons disabled, not hidden behind a blank preview.
// Run: node --test tools/test-prepare-plan.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// --- DOM + Tauri stubs (before any ui module loads) ---
const prepareEl = {
  innerHTML: '',
  children: [],
  append() {},
  matches: () => false,
  hidePopover() {},
  showPopover() {},
  querySelectorAll: () => [],
  querySelector: () => null,
  setAttribute() {},
  closest: () => null,
};
const calls = [];
let planDelay = 40;
let planMode = 'ok'; // 'ok' | 'needs'
const planFor = (req) => ({
  id: `plan-${planCalls.length}`,
  repo: req.repo,
  file: req.file,
  engine: req.engine,
  ok: true,
  problems: [],
  downloads: [],
  download_gb: 0,
  reuse_gb: 1,
  disk_needed_gb: 1,
  free_gb: 100,
  library_root: 'D:\\Plinth',
  engine_install: { needed: false, label: req.engine, size_mb: 0 },
});
const planCalls = [];
/** The page's bridge. Every test starts on this one (`reset` puts it back: a test may install its own for a while). */
const bridge = async (cmd, args) => {
  const req = args?.req || {};
  calls.push([cmd, req]);
  if (cmd === 'prepare_plan') {
    planCalls.push(req);
    await sleep(planDelay);
    if (planMode === 'needs') throw '{"code":"plan_needs_files","params":{"engine":"PolyStrata"}}';
    if (typeof planMode === 'function') return planMode(req);
    return planFor(req);
  }
  if (cmd === 'settings_set') return { ...req.patch };
  if (cmd === 'hub_search') return [card];
  if (cmd === 'engine_list') return S.engines;
  return {};
};
globalThis.window = {
  addEventListener() {},
  matchMedia: () => ({ matches: false }),
  __TAURI__: { event: { listen: async () => () => {} }, core: { invoke: bridge } },
};
globalThis.document = {
  addEventListener() {},
  createElement: () => ({ animate: () => ({ finished: Promise.resolve() }), remove() {}, classList: { add() {}, remove() {} } }),
  querySelector: () => prepareEl,
  querySelectorAll: () => [],
  documentElement: { dataset: {}, style: { setProperty() {} } },
};
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.location = { hash: '' };

const store = await import('../ui/js/store.js');
const prepare = await import('../ui/js/screens/prepare.js');
const models = await import('../ui/js/screens/models.js');
const i18n = await import('../ui/js/i18n.js');
const { S } = store;
i18n.setCatalogs({
  'zh-CN': JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8')),
  en: JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8')),
});
i18n.setLanguage('en');

const repo = 'test/model';
const card = {
  repo,
  name: 'Model',
  engines: ['polystrata', 'llama_cpp'],
  engine_default: 'polystrata',
  recommended: 0,
  offline: false,
  engine_order: [],
  files: [{ name: 'm.gguf', quant: 'Q4_K_M', size_gb: 1, split: 1, verdict: { level: 'slow', engine: 'llama_cpp' } }],
};
function reset(engine = 'polystrata') {
  // No test inherits the previous one's settled plan or error.
  prepare.invalidatePlan();
  // ...nor its bridge: one above replaces `invoke` for good.
  window.__TAURI__.core.invoke = bridge;
  S.cards.delete(repo);
  S.current = { repo, file: 'm.gguf', engine };
  S.settings = { library_root: 'D:\\Plinth' };
  S.library = [];
  S.engines = [];
  S.enginesRev = 0;
  S.instance = { state: 'stopped' };
  S.hw = { volumes: [] };
  S.downloads.clear(); S.history = null;
  S.run = null;
  S.planRead = null;
  S.cards.set(repo, card);
  planCalls.length = 0;
  calls.length = 0;
  planMode = 'ok';
  planDelay = 40;
  prepareEl.innerHTML = '';
}

function spaceFixture(free, estimated = false) {
  return req => {
    const minimum = estimated ? 1e9 : 4e9;
    const ok = free == null || free >= minimum;
    return {
      ...planFor(req), ok,
      problems: ok ? [] : [{ code: 'plan_disk_low', params: { drive: 'D:', free, needed: minimum } }],
      space: {
        reuse: 2e9, resumed: 1e9, remaining: 3e9,
        volumes: [{ label: 'D:', temp: 3e9, cache_copy: 0, model_copy: 0, reserve: 0, extra: 1e9, peak: 4e9, minimum, free, estimated }],
      },
    };
  };
}

test('confirmed shortage disables both choices before confirmation and a recheck unblocks them', async () => {
  reset('llama_cpp');
  planMode = spaceFixture(3e9);
  await prepare.render();
  assert.match(prepareEl.innerHTML, /Still needed[\s\S]*4\.00 GB[\s\S]*Free on D:[\s\S]*Reusable[\s\S]*3\.00 GB/);
  assert.match(prepareEl.innerHTML, /<details><summary[^>]*>Space by drive/);
  assert.match(prepareEl.innerHTML, /data-action="prep-space-recheck"/);
  assert.equal(prepareEl.innerHTML.match(/data-action="prep-run"[^>]*aria-disabled="true"/g)?.length, 2);
  await assert.rejects(prepare.start('download_only'));
  assert.equal(calls.filter(([cmd]) => cmd === 'prepare_run').length, 0);
  planMode = spaceFixture(4e9);
  await prepare.actions['prep-space-recheck']();
  assert.doesNotMatch(prepareEl.innerHTML, /data-action="prep-run"[^>]*aria-disabled/);
  assert.equal(planCalls.length, 3);
});

test('unknown space and an estimate above free remain actionable in both languages', async () => {
  try {
    for (const [free, lang, note] of [[null, 'en', /unavailable/], [2e9, 'zh-CN', /仍可继续/]]) {
      reset('llama_cpp');
      i18n.setLanguage(lang);
      planMode = spaceFixture(free, true);
      await prepare.render();
      assert.match(prepareEl.innerHTML, note);
      assert.doesNotMatch(prepareEl.innerHTML, /data-action="prep-run"[^>]*aria-disabled/);
      await prepare.start('download_only');
      assert.equal(calls.filter(([cmd]) => cmd === 'prepare_run').length, 1);
    }
  } finally { i18n.setLanguage('en'); }
});

test('a location change while refreshing cannot start the superseding plan', async () => {
  reset('llama_cpp');
  planMode = spaceFixture(5e9);
  const starting = prepare.start('download_only');
  S.settings.library_root = 'E:\\Plinth';
  await Promise.all([assert.rejects(starting), prepare.ensurePlan()]);
  assert.equal(calls.filter(([cmd]) => cmd === 'prepare_run').length, 0);
});

test('two ensurePlan calls in flight share one request and both get the plan', async () => {
  reset();
  const [a, b] = await Promise.all([prepare.ensurePlan(), prepare.ensurePlan()]);
  assert.equal(planCalls.length, 1, `expected one plan request, got ${planCalls.length}`);
  assert.ok(a && a === b, 'both callers get the same plan, not null');
  assert.equal(prepare.currentPlan(), a);
  // a later non-force call is served from the finished plan, still one request
  assert.equal(await prepare.ensurePlan(), a);
  assert.equal(planCalls.length, 1);
});

test('Prepare asks for the exact library row and re-plans when only that row changes (#364)', async () => {
  reset('llama_cpp');
  const ids = ['test/model/v2/m.gguf', 'test/model/main/m.gguf'];
  S.current = { repo, file: 'm.gguf', engine: 'llama_cpp', library_id: ids[0] };
  await prepare.ensurePlan();
  assert.equal(planCalls.length, 1);
  assert.equal(planCalls[0].library_id, ids[0], 'the selected row id reaches the backend plan');
  S.current = { ...S.current, library_id: ids[1] };
  await prepare.ensurePlan();
  assert.equal(planCalls.length, 2, 'another row with the same repo and file is another plan');
  assert.equal(planCalls[1].library_id, ids[1]);
});

test('a superseded plan answer never overwrites the newer engine plan', async () => {
  reset('polystrata');
  planDelay = 60;
  const slow = prepare.ensurePlan();
  S.current = { repo, file: 'm.gguf', engine: 'llama_cpp' };
  planDelay = 5;
  const fast = prepare.ensurePlan();
  assert.equal((await fast).engine, 'llama_cpp');
  assert.equal((await slow).engine, 'llama_cpp', 'the slow caller lands on the current plan');
  assert.equal(prepare.currentPlan().engine, 'llama_cpp', 'the stale polystrata answer is discarded');
  assert.equal(planCalls.length, 2, 'one request per engine');
  assert.equal(await prepare.ensurePlan(), prepare.currentPlan(), 'settled state is cached');
  assert.equal(planCalls.length, 2);
});

test('switching the engine on the page fires one plan and shows it', async () => {
  reset('polystrata');
  const off = store.subscribe((what) => prepare.update(what));
  try {
    await prepare.render();
    assert.match(prepareEl.innerHTML, /Ready to start/, 'the first plan is on the page');
    planCalls.length = 0;
    planDelay = 30;
    await prepare.onChange({ target: { id: 'eng', value: 'llama_cpp' } });
    await sleep(160); // let the notify-driven render settle too
    assert.equal(S.current.engine, 'llama_cpp');
    assert.equal(planCalls.filter((r) => r.engine === 'llama_cpp').length, 1, `one llama_cpp plan request, got ${planCalls.length}: ${JSON.stringify(planCalls)}`);
    assert.match(prepareEl.innerHTML, /Ready to start/, 'the preview is not blank after the switch');
    assert.doesNotMatch(prepareEl.innerHTML, /Making the plan/, 'no loading state is left behind');
  } finally {
    off();
  }
});

test('while the plan is being made the page shows a loading state and disables the buttons', async () => {
  reset('polystrata');
  planDelay = 5000;
  S.cards.set(repo, card);
  const pending = prepare.render().catch((e) => { throw e; });
  await sleep(120);
  assert.match(prepareEl.innerHTML, /Making the plan/, 'a visible loading state, not a blank preview');
  assert.match(prepareEl.innerHTML, /id="btn-run"[^>]*disabled/, 'prepare-and-start is really disabled while planning');
  assert.match(prepareEl.innerHTML, /data-mode="download_only"[^>]*disabled/, 'download-only is really disabled while planning');
  planDelay = 0;
  // a force re-plan answers at once; the slow one is superseded by token
  await prepare.ensurePlan(true);
  await sleep(20);
  await prepare.render();
  assert.doesNotMatch(prepareEl.innerHTML, /Making the plan/, 'the loading state clears');
  assert.match(prepareEl.innerHTML, /Ready to start/, 'the settled plan is on the page');
  await pending.catch(() => {});
});

test('choosing polystrata with an empty library shows plan_needs_files', async () => {
  reset('polystrata');
  planMode = 'needs';
  planDelay = 5;
  assert.equal(await prepare.ensurePlan(), null);
  await prepare.render();
  assert.match(prepareEl.innerHTML, /needs the model files to be in the library already/, 'the needs-files guidance is shown');
  assert.match(prepareEl.innerHTML, /PolyStrata/, 'with the engine it names');
  assert.match(prepareEl.innerHTML, /id="btn-run"[^>]*aria-disabled="true"/, 'the buttons stay disabled, for the stated reason');
  assert.equal(prepare.currentPlan(), null);
});

test('Prepare follows live instance changes and a stale launch action cannot restart it', async () => {
  reset();
  planDelay = 0;
  await prepare.render();
  S.instance = { ...S.current, state: 'running' };
  prepare.update('instance');
  await sleep(0);
  assert.match(prepareEl.innerHTML, /id="btn-run"[^>]*data-to="chat"[^>]*>.*Start chatting/);
  assert.doesNotMatch(prepareEl.innerHTML, /data-mode="prepare_and_start"/);
  assert.match(prepareEl.innerHTML, /data-mode="download_only"/);
  await prepare.actions['prep-run']({ dataset: { mode: 'prepare_and_start' } });
  assert.equal(location.hash, '#/chat');
  assert.equal(calls.filter(([cmd]) => cmd === 'prepare_run').length, 0);
  for (const diff of [{ repo: 'other' }, { file: 'other.gguf' }, { engine: 'llama_cpp' }, { revision: 'other' }, { state: 'stopped' }]) {
    S.instance = { ...S.current, state: 'running', ...diff };
    prepare.update('instance');
    await sleep(0);
    assert.match(prepareEl.innerHTML, /id="btn-run"[^>]*data-mode="prepare_and_start"/);
  }
});

test('Prepare matches the running build and never reports an unknown build as already switched', async () => {
  reset('ninfer');
  planDelay = 0;
  const builds = [
    { version: '120a', backend: 'cuda13', value: '120a-cuda13' },
    { version: '86', backend: 'cuda13', value: '86-cuda13' },
  ];
  S.engines = [{ id: 'ninfer', name: 'NInfer', installed: true, builds }];
  const selectedPlan = (req) => ({
    ...planFor(req),
    selected_build: { engine: 'ninfer', version: req.build ? req.build.split('-')[0] : '120a', backend: 'cuda13' },
  });
  planMode = selectedPlan;
  S.current = { repo, file: 'm.gguf', engine: 'ninfer', build: '120a-cuda13' };
  S.instance = { state: 'running', repo, file: 'm.gguf', engine: 'ninfer', build: { engine: 'ninfer', version: '120a', backend: 'cuda13' } };
  await prepare.render();
  assert.equal(store.isRunningSelection(S.current, { engine: 'ninfer', version: '120a', backend: 'cuda13' }), true, 'the matching running build is the selection');
  assert.match(prepareEl.innerHTML, /id="btn-run"[^>]*data-to="chat"/, 'the matching running build offers Chat Now');

  // Selecting another build is not the running selection; rendering never stops or switches the instance.
  calls.length = 0;
  S.current = { ...S.current, build: '86-cuda13' };
  await prepare.render();
  assert.equal(store.isRunningSelection(S.current), false, 'a different selected build is not the running selection');
  assert.equal(store.isRunningSelection(S.current, { engine: 'ninfer', version: '86', backend: 'cuda13' }), false, 'the running 120a build is not the selected 86 build');
  assert.doesNotMatch(prepareEl.innerHTML, /id="btn-run"[^>]*data-to="chat"/, 'Chat Now is not offered for another build');
  assert.match(prepareEl.innerHTML, /id="btn-run"[^>]*data-mode="prepare_and_start"/, 'another build can be prepared and started explicitly');
  assert.equal(calls.filter(([c]) => c === 'instance_stop' || c === 'instance_switch').length, 0, 'showing another build never stops or switches the running instance');

  // A resolved plan build that differs from the running build is also not a match (no explicit selection needed).
  S.current = { repo, file: 'm.gguf', engine: 'ninfer' };
  S.instance = { state: 'running', repo, file: 'm.gguf', engine: 'ninfer', build: { engine: 'ninfer', version: '120a', backend: 'cuda13' } };
  planMode = (req) => ({ ...planFor(req), selected_build: { engine: 'ninfer', version: '86', backend: 'cuda13' } });
  prepare.invalidatePlan();
  calls.length = 0;
  await prepare.render();
  assert.equal(store.isRunningSelection(S.current, { engine: 'ninfer', version: '86', backend: 'cuda13' }), false, 'a different resolved plan build is not the running selection');
  assert.doesNotMatch(prepareEl.innerHTML, /id="btn-run"[^>]*data-to="chat"/, 'Chat Now is not offered when the resolved build differs');
  assert.match(prepareEl.innerHTML, /id="btn-run"[^>]*data-mode="prepare_and_start"/);

  // Unknown running build identity must not be reported as the selected build already running.
  S.current = { repo, file: 'm.gguf', engine: 'ninfer', build: '120a-cuda13' };
  S.instance = { state: 'running', repo, file: 'm.gguf', engine: 'ninfer' };
  planMode = (req) => ({ ...planFor(req), selected_build: { engine: 'ninfer', version: '120a', backend: 'cuda13' } });
  prepare.invalidatePlan();
  calls.length = 0;
  await prepare.render();
  assert.equal(store.isRunningSelection(S.current, { engine: 'ninfer', version: '120a', backend: 'cuda13' }), false, 'an unknown running build cannot prove a match');
  assert.doesNotMatch(prepareEl.innerHTML, /id="btn-run"[^>]*data-to="chat"/, 'an unknown running build does not get the Chat Now shortcut');
  assert.match(prepareEl.innerHTML, /id="btn-run"[^>]*data-mode="prepare_and_start"/);
  assert.equal(calls.filter(([c]) => c === 'instance_stop' || c === 'instance_switch').length, 0, 'unknown identity never stops or evicts the instance');
});

test('an instance becoming ready during planning prevents a second launch', async () => {
  reset();
  const pending = prepare.start();
  S.instance = { ...S.current, state: 'running' };
  assert.equal(await pending, 'running');
  assert.equal(calls.filter(([cmd]) => cmd === 'prepare_run').length, 0);
});

test('two rapid presses submit one prepare task while the plan is in flight', async () => {
  reset();
  const button = { dataset: { mode: 'prepare_and_start' } };
  await Promise.all([prepare.actions['prep-run'](button), prepare.actions['prep-run'](button)]);
  assert.equal(planCalls.length, 1);
  assert.equal(calls.filter(([cmd]) => cmd === 'prepare_run').length, 1);
});

test('an offline card variant resolves to the real file name', async () => {
  assert.equal(typeof store.realFileName, 'function', 'store exports the resolver');
  const xl = 'UD-Q4_K_XL/Qwen4-35B-A3B-abliterated-UD-Q4_K_XL';
  const split2 = { name: xl, variant_id: xl, quant: 'UD-Q4_K_XL', split: 2 };
  assert.equal(store.realFileName(null, split2), `${xl}-00001-of-00002.gguf`);
  const single = { name: 'Qwen3.8-27B-UD-Q4_K_XL', variant_id: 'Qwen3.8-27B-UD-Q4_K_XL', quant: 'UD-Q4_K_XL', split: 1 };
  assert.equal(store.realFileName(null, single), 'Qwen3.8-27B-UD-Q4_K_XL.gguf');
  const dirSingle = { name: 'Q8_0/Model-Q8_0', variant_id: 'Q8_0/Model-Q8_0', quant: 'Q8_0', split: 1 };
  assert.equal(store.realFileName(null, dirSingle), 'Q8_0/Model-Q8_0.gguf');
  const real = { name: 'folder/Model-Q4_K_M-00001-of-00003.gguf', variant_id: 'folder/Model-Q4_K_M', quant: 'Q4_K_M', split: 3 };
  assert.equal(store.realFileName(null, real), 'folder/Model-Q4_K_M-00001-of-00003.gguf', 'a real name is kept');
  const bare = { name: 'Model.gguf', quant: 'Q4_K_M', split: 1 };
  assert.equal(store.realFileName(null, bare), 'Model.gguf');
});

test('choosing an offline variant saves the real file name, and it still finds its file after a reload', async () => {
  const ore = 'SC117/Qwen4-35B-A3B-abliterated-UD-GGUF';
  const xl = 'UD-Q4_K_XL/Qwen4-35B-A3B-abliterated-UD-Q4_K_XL';
  const offline = {
    repo: ore,
    name: 'Qwen4-35B-A3B-abliterated-UD-GGUF',
    offline: true,
    engines: ['polystrata', 'llama_cpp'],
    engine_default: 'polystrata',
    recommended: 1,
    engine_order: [],
    files: [
      { name: 'UD-Q4_K_S/Qwen4-35B-A3B-abliterated-UD-Q4_K_S', variant_id: 'UD-Q4_K_S/Qwen4-35B-A3B-abliterated-UD-Q4_K_S', quant: 'UD-Q4_K_S', split: 2, verdict: { level: 'slow', engine: 'llama_cpp' } },
      { name: xl, variant_id: xl, quant: 'UD-Q4_K_XL', split: 2, verdict: { level: 'slow', engine: 'polystrata' } },
      { name: 'Qwen4-35B-A3B-abliterated-UD-Q4_K_M', variant_id: 'Qwen4-35B-A3B-abliterated-UD-Q4_K_M', quant: 'UD-Q4_K_M', split: 1, verdict: { level: 'slow', engine: 'llama_cpp' } },
    ],
  };
  S.cards.set(ore, offline);
  S.current = null;
  window.__TAURI__.core.invoke = async (cmd, args) => {
    const req = args?.req || {};
    calls.push([cmd, req]);
    if (cmd === 'hub_search') return [offline]; // still offline: the live ask keeps the catalog card
    if (cmd === 'settings_set') return { ...req.patch };
    return {};
  };
  assert.equal(await models.pick(ore, xl, null), true);
  const real = `${xl}-00001-of-00002.gguf`;
  assert.deepEqual(S.current, { repo: ore, file: real, engine: 'polystrata' }, 'the saved selection names a real file');
  const saved = calls.filter(([c]) => c === 'settings_set').at(-1)?.[1]?.patch?.current_model;
  assert.equal(saved?.file, real, 'desktop-ui.json gets the real file name, not the variant id');
  // after a reload the selection is read back against the same offline card
  assert.equal(store.fileOf(offline, real)?.quant, 'UD-Q4_K_XL', 'the real name finds its file on the offline card');
  assert.equal(store.fileOf(offline, xl)?.quant, 'UD-Q4_K_XL', 'an old variant-id selection still finds it');
  S.cards.set(ore, offline);
  const back = store.selectedCard(S.current);
  assert.equal(store.fileOf(back, S.current.file)?.quant, 'UD-Q4_K_XL', 'the reloaded selection shows its file');
  assert.equal(back.files[back.recommended]?.name, real, 'and the card names that file by its real name');
});

test('settings shows the proxy format example and refuses a value without a scheme', async () => {
  const src = readFileSync(path.join(ui, 'js/screens/settings.js'), 'utf8');
  assert.match(src, /settings\.proxy_format_hint/, 'the hint is under the proxy field');
  assert.match(src, /http:\/\/127\.0\.0\.1:7890/, 'with the example address');
  assert.match(src, /k === 'proxy'/, 'the proxy value is validated before it is saved');
});

test('choosing another commit never changes the running file identity', () => {
  const saved = { instance: S.instance, current: S.current, library: S.library };
  try {
    const sel = { repo, engine: 'llama_cpp', file: 'm.gguf' };
    const a = { ...sel, revision: 'a'.repeat(40) };
    const b = { ...sel, revision: 'b'.repeat(40) };
    S.library = [b, a].map(x => ({ ...x, files: [{ name: x.file }] }));
    S.current = b;
    S.instance = { ...a, state: 'running' };
    assert.equal(store.serverLibraryRow().revision, a.revision);
    assert.equal(store.isRunningSelection(b), false);
    assert.equal(store.isRunningSelection(a), true);
    S.instance = { ...sel, state: 'running' };
    assert.equal(store.serverLibraryRow(), null);
    assert.equal(store.isRunningSelection(b), false);
    S.library = [{ ...sel, files: [{ name: sel.file }] }];
    assert.equal(store.serverLibraryRow(), S.library[0]);
    assert.equal(store.isRunningSelection(sel), true);
  } finally { Object.assign(S, saved); }
});

test('project links expire when the feedback repository changes or is cleared', async () => {
  const { projectCacheMatches } = await import('../ui/js/screens/settings.js');
  const host = { dataset: { locale: 'en', repo: 'org/old' } };
  assert.equal(projectCacheMatches(host, { feedback_repo: 'org/old' }, 'en'), true);
  assert.equal(projectCacheMatches(host, { feedback_repo: 'org/new' }, 'en'), false);
  assert.equal(projectCacheMatches(host, {}, 'en'), false);
  assert.equal(projectCacheMatches(host, { feedback_repo: 'org/old' }, 'zh-CN'), false);
});

test('a missing cache entry stays visible alongside a cross-drive warning in both languages', async () => {
  const { spacePanel } = await import('../ui/js/prepare-space.js');
  const plan = spaceFixture(5e9)({ repo, file: 'x.gguf' });
  Object.assign(plan.space, { cache_uncertain: true, cross_volume: true });
  try {
    for (const [lang, missing, cross] of [['en', /missing or unreadable/, /hard links/], ['zh-CN', /缓存文件缺失/, /跨卷/]]) {
      i18n.setLanguage(lang);
      const html = spacePanel(plan);
      assert.match(html, missing);
      assert.match(html, cross);
    }
  } finally { i18n.setLanguage('en'); }
});

test('the same live shard selection reason renders in Downloads and Prepare', async () => {
  const downloads = await import('../ui/js/screens/downloads.js');
  const previous = S.run;
  const previousLookup = document.getElementById;
  try {
    document.getElementById = () => null;
    const dl = { state: 'running', phase: 'downloading', file: 'm.gguf', bytes_done: 12, bytes_total: 100,
      smart_source: { code: 'smart_source_faster', params: {} } };
    S.run = { task_id: 'test', plan: { repo }, steps: { download: dl } };
    downloads.render();
    assert.match(prepareEl.innerHTML, /finished the sample faster/);
    assert.match(prepare.downloadBlock(S.run), /finished the sample faster/);
  } finally {
    S.run = previous;
    document.getElementById = previousLookup;
  }
});

test('several downloads that match the selection are shown as several, not as one run', async () => {
  reset('llama_cpp');
  // An earlier test leaves its own bridge stub behind; this one asks for a plan again.
  const previousInvoke = window.__TAURI__.core.invoke;
  window.__TAURI__.core.invoke = async (cmd, args) => {
    const req = args?.req || {};
    calls.push([cmd, req]);
    if (cmd === 'prepare_plan') { planCalls.push(req); return planFor(req); }
    if (cmd === 'settings_set') return { ...req.patch };
    return {};
  };
  const run = (task_id) => ({ task_id, plan: { repo, file: 'm.gguf', engine: 'llama_cpp' }, mode: 'download_only',
    steps: { check: { state: 'done' }, download: { state: 'running' } }, error: null, finished: false, cancelled: false });
  try {
    S.downloads.set('task-7', run('task-7'));
    S.downloads.set('task-8', run('task-8'));
    S.ambiguousTasks = ['task-7', 'task-8'];
    await prepare.render();
    assert.match(prepareEl.innerHTML, /Several downloads match this selection\. Check their progress in Downloads\./);
    assert.match(prepareEl.innerHTML, /data-action="goto" data-to="downloads"/);
    assert.doesNotMatch(prepareEl.innerHTML, /data-action="prep-run"/, 'no start button is offered over an ambiguous selection');
    // One of the two ends: the card goes away and the ordinary page is drawn again.
    S.downloads.delete('task-8');
    await prepare.render();
    assert.doesNotMatch(prepareEl.innerHTML, /Several downloads match this selection/);
    assert.match(prepareEl.innerHTML, /data-action="prep-run"/, 'the ordinary page offers its choices again');
    // A task that ended since the page listed them is not one of the several either.
    S.ambiguousTasks = ['task-7', 'task-9'];
    await prepare.render();
    assert.doesNotMatch(prepareEl.innerHTML, /Several downloads match this selection/);
  } finally {
    S.ambiguousTasks = [];
    window.__TAURI__.core.invoke = previousInvoke;
  }
});

test('a library folder whose free space cannot be read shows Unknown, not zero', () => {
  const plan = { ...planFor({ repo: 'test/model', file: 'm.gguf', engine: 'polystrata' }), free_gb: null };
  const html = prepare.planHtml(plan);
  assert.match(html, /Free on D:<\/span><b>Unknown<\/b>/, 'the free space is named unknown');
  assert.doesNotMatch(html, /Free on D:<\/span><b>0/, 'an unreadable folder is not shown as zero');
});

// Issue #289 beside #268's space block, on the page. The location list (`volumes[].library` and `library_free_gb`)
// and the plan (`space.volumes[0].free`) are two readings of one folder. The numbers are the WSL run for the
// issue: HOME on /dev/shm, 52.7 GB free there and 990.8 GB on the root disk the old list borrowed for it.
const unixVolume = { mount: '/', free_gb: 990.814953472, library_free_gb: 52.737667072, media: 'unknown', library: '/home/someone/Plinth' };
/** A plan that sits whole on one volume, for the folder the request names. */
const folderPlan = (label, free) => (req) => ({
  ...planFor(req), library_root: req.library_root, ok: true, problems: [],
  space: { reuse: 0, resumed: 0, remaining: 3e9, volumes: [{ label, temp: 3e9, cache_copy: 0, model_copy: 0, reserve: 0, peak: 3.5e9, minimum: 3.5e9, free, estimated: false }] },
});

test('the location list and the plan read one folder, and the page plans for that folder', async () => {
  reset('llama_cpp');
  S.hw = { volumes: [unixVolume] };
  S.settings = { library_root: '/home/someone/Plinth' };
  planMode = folderPlan('/dev/shm', 52.737667072e9);
  await prepare.render();
  const html = prepareEl.innerHTML;
  assert.deepEqual(planCalls.map((r) => r.library_root), ['/home/someone/Plinth'], 'the plan is asked for the proposed folder, never /Plinth');
  assert.match(html, /<option value="\/home\/someone\/Plinth" selected>\/home\/someone\/Plinth · 52\.7 GB free \(/, 'the list names the folder and its own figure');
  assert.doesNotMatch(html, /value="\/Plinth"|current location/, 'the default folder is one row, not a second one beside the proposal');
  assert.match(html, /Free on \/dev\/shm<\/span><b>52\.7 GB<\/b>/, 'the plan reads that same folder');
  assert.doesNotMatch(html, /990\.8|Free on D:/, "the root disk's figure is shown nowhere, and the old drive-letter stat with it");
});

test('a folder whose free space cannot be read is Unknown in the list and in the plan, and the choices stay usable', async () => {
  reset('llama_cpp');
  S.hw = { volumes: [{ ...unixVolume, library_free_gb: null }] };
  S.settings = { library_root: '/home/someone/Plinth' };
  planMode = folderPlan('/dev/shm', null);
  await prepare.render();
  const html = prepareEl.innerHTML;
  assert.match(html, /<option value="\/home\/someone\/Plinth" selected>\/home\/someone\/Plinth · free space can't be read \(/, 'the list says so');
  assert.match(html, /Free on \/dev\/shm<\/span><b>Unknown<\/b>/, 'and so does the plan');
  assert.doesNotMatch(html, /990\.8/, "no other volume's figure is borrowed for either");
  assert.doesNotMatch(html, /data-action="prep-run"[^>]*aria-disabled/, 'an unreadable folder is advisory, not a refusal');
});

test('a Windows default is one row for one folder, and a folder chosen earlier stays current beside the proposals', async () => {
  const drives = [
    { mount: 'C:\\', free_gb: 120, library_free_gb: 120, media: 'nvme', library: 'C:\\Plinth' },
    { mount: 'D:\\', free_gb: 250, library_free_gb: 250, media: 'nvme', library: 'D:\\Plinth' },
  ];
  reset('llama_cpp');
  S.hw = { volumes: drives };
  S.settings = { library_root: 'D:\\Plinth' };
  planMode = folderPlan('D:', 250e9);
  await prepare.render();
  let html = prepareEl.innerHTML;
  assert.match(html, /<option value="D:\\Plinth" selected>D:\\Plinth · 250 GB free \(NVMe SSD\)<\/option>/, 'the default disk is its own proposal');
  assert.match(html, /<option value="C:\\Plinth">C:\\Plinth · 120 GB free \(NVMe SSD\)<\/option>/, 'and the other disk is offered');
  assert.doesNotMatch(html, /current location/, 'the default folder is not listed twice');
  assert.match(html, /Free on D:<\/span><b>250\.0 GB<\/b>/, 'the plan reads the same disk');
  assert.deepEqual(planCalls.map((r) => r.library_root), ['D:\\Plinth']);
  // A folder the person chose earlier, which is no disk's proposal, is still the one planned.
  reset('llama_cpp');
  S.hw = { volumes: drives };
  S.settings = { library_root: 'E:\\Models' };
  planMode = folderPlan('E:', 80e9);
  await prepare.render();
  html = prepareEl.innerHTML;
  assert.match(html, /<option value="E:\\Models" selected>E:\\Models · current location<\/option>/, 'the chosen folder is still the current one');
  assert.match(html, /<option value="D:\\Plinth">/, 'and the proposals are still offered beside it');
  assert.match(html, /Free on E:<\/span><b>80\.0 GB<\/b>/);
  assert.deepEqual(planCalls.map((r) => r.library_root), ['E:\\Models'], 'the plan is for the folder that was chosen');
});

test('a native pack with no usable build blocks Start before downloading but keeps Download Only', async () => {
  reset('ninfer');
  planDelay = 0;
  planMode = (req) => ({
    ...planFor(req),
    native_download: {
      start_problems: [{ code: 'qeng_ninfer_missing', params: { engine: 'NInfer' } }],
      start_confirm: { required: false },
    },
    engine_install: { needed: true, label: 'NInfer', size_mb: 0, download_available: false, launch_ready: false, preparable: false },
  });
  await prepare.render();
  assert.match(prepareEl.innerHTML, /NInfer has no usable build yet/, 'the missing-build notice is shown');
  assert.match(prepareEl.innerHTML, /id="btn-run"[^>]*aria-disabled="true"/, 'Start is blocked visibly for a missing NInfer build');
  assert.doesNotMatch(prepareEl.innerHTML, /data-mode="download_only"[^>]*aria-disabled/, 'Download Only stays enabled');
  await assert.rejects(prepare.start('prepare_and_start'), /NInfer has no usable build yet/);
  assert.equal(calls.filter(([cmd]) => cmd === 'prepare_run').length, 0, 'no download task was created for a refused Start');
  await prepare.start('download_only');
  assert.equal(calls.filter(([cmd]) => cmd === 'prepare_run').length, 1, 'Download Only still creates its task');
  assert.equal(calls.find(([cmd]) => cmd === 'prepare_run')[1].mode, 'download_only');
});

test('Prepare uses the existing builds list: neutral default, explicit build, missing build kept visible', async () => {
  reset('ninfer');
  S.engines = [
    { id: 'ninfer', name: 'NInfer', installed: true, builds: [
      { version: '120a', backend: 'cuda13', value: '120a-cuda13' },
      { version: '86', backend: 'cuda13', value: '86-cuda13' },
    ] },
  ];
  const withSelected = (req) => ({
    ...planFor(req),
    selected_build: { version: req.build ? req.build.split('-')[0] : '120a', backend: 'cuda13' },
  });
  planDelay = 0;
  planMode = withSelected;
  await prepare.render();
  assert.match(prepareEl.innerHTML, /id="build"/, 'the Prepare page offers the build selector');
  assert.match(prepareEl.innerHTML, /Engine default \(follows the active build\)/, 'default is described without guessing a build role');
  assert.doesNotMatch(prepareEl.innerHTML, /120a · cuda13 \(active\)/, 'array order alone does not label the first build active');
  assert.match(prepareEl.innerHTML, /86 · cuda13/, 'other installed builds are listed');
  assert.equal(planCalls.at(-1).build, undefined, 'no explicit choice leaves the engine default');

  planCalls.length = 0;
  await prepare.onChange({ target: { id: 'build', value: '86-cuda13', disabled: false } });
  await sleep(0);
  await prepare.ensurePlan();
  assert.equal(S.current.build, '86-cuda13', 'the explicit build is stored on the selection');
  assert.equal(planCalls.length, 1, 'switching build clears the old plan and requests one new plan');
  assert.equal(planCalls[0].build, '86-cuda13', 'the explicit non-active build reaches prepare_plan');
  assert.equal(prepare.currentPlan().selected_build.version, '86', 'the shown plan belongs to the chosen build');
  assert.match(prepareEl.innerHTML, /86 · cuda13/, 'the chosen build stays selected');

  // A saved build that is gone must stay named and selected, never silently replaced by the first listed one.
  S.current = { ...S.current, build: 'gone-cuda13' };
  prepare.invalidatePlan();
  planCalls.length = 0;
  await prepare.render();
  await prepare.ensurePlan();
  assert.match(prepareEl.innerHTML, /Selected build gone-cuda13 is not installed/, 'a missing saved build is shown explicitly');
  assert.equal(planCalls.at(-1).build, 'gone-cuda13', 'a missing explicit build is still sent as the choice');
});

test('Prepare marks a build active only from an explicit unique boolean flag, never from list order', async () => {
  reset('ninfer');
  planDelay = 0;
  planMode = (req) => ({ ...planFor(req), selected_build: { version: req.build ? req.build.split('-')[0] : '120a', backend: 'cuda13' } });
  S.engines = [{ id: 'ninfer', name: 'NInfer', installed: true, builds: [
    { version: '120a', backend: 'cuda13', value: '120a-cuda13' },
    { version: '86', backend: 'cuda13', value: '86-cuda13', active: true },
  ] }];
  await prepare.render();
  assert.doesNotMatch(prepareEl.innerHTML, /120a · cuda13 \(active\)/, 'the first listed build is not called active without a flag');
  assert.match(prepareEl.innerHTML, /86 · cuda13 \(active\)/, 'the explicitly flagged build is labelled active regardless of position');

  prepare.invalidatePlan();
  planCalls.length = 0;
  S.engines = [{ id: 'ninfer', name: 'NInfer', installed: true, builds: [
    { version: '120a', backend: 'cuda13', value: '120a-cuda13', active: true },
    { version: '86', backend: 'cuda13', value: '86-cuda13', active: true },
  ] }];
  await prepare.render();
  assert.doesNotMatch(prepareEl.innerHTML, / · cuda13 \(active\)/, 'multiple active flags are ambiguous and label nothing');

  prepare.invalidatePlan();
  planCalls.length = 0;
  S.engines = [{ id: 'ninfer', name: 'NInfer', installed: true, builds: [
    { version: '120a', backend: 'cuda13', value: '120a-cuda13', active: 'yes' },
  ] }];
  await prepare.render();
  assert.match(prepareEl.innerHTML, /120a · cuda13/, 'the build stays listed');
  assert.doesNotMatch(prepareEl.innerHTML, / \(active\)/, 'a non-boolean active value is not treated as reliable');
});

test('Prepare marks no active build when one entry claims both active and previous', async () => {
  reset('ninfer');
  planDelay = 0;
  planMode = (req) => ({ ...planFor(req), selected_build: { version: req.build ? req.build.split('-')[0] : '120a', backend: 'cuda13' } });
  S.engines = [{ id: 'ninfer', name: 'NInfer', installed: true, builds: [
    { version: '120a', backend: 'cuda13', value: '120a-cuda13', active: true, previous: true },
    { version: '86', backend: 'cuda13', value: '86-cuda13' },
  ] }];
  await prepare.render();
  assert.match(prepareEl.innerHTML, /120a · cuda13/, 'the contradictory build stays listed');
  assert.doesNotMatch(prepareEl.innerHTML, /120a · cuda13 \(active\)/, 'a build claiming both active and previous is not labelled active');
  assert.doesNotMatch(prepareEl.innerHTML, / \(active\)/, 'no build is labelled active from the contradictory entry');
});

test('Prepare survives a non-array builds list while keeping selection and cache invalidation behavior', async () => {
  reset('ninfer');
  planDelay = 0;
  planMode = (req) => ({ ...planFor(req), selected_build: { version: req.build ? req.build.split('-')[0] : '120a', backend: 'cuda13' } });
  const cur = { repo, file: 'm.gguf', engine: 'ninfer' };
  S.engines = [
    { id: 'llama_cpp', name: 'llama.cpp', installed: true, builds: {} },
    { id: 'ninfer', name: 'NInfer', installed: true, builds: {} },
  ];
  const keyBefore = prepare.planKeyOf(cur);
  await prepare.render();
  assert.doesNotMatch(prepareEl.innerHTML, /id="build"/, 'a non-array builds list does not crash or show options');
  assert.equal(planCalls.length, 1, 'the page still makes one plan for the current model');
  S.engines = [{ id: 'ninfer', name: 'NInfer', installed: true, builds: [
    { version: '120a', backend: 'cuda13', value: '120a-cuda13' },
    { version: '86', backend: 'cuda13', value: '86-cuda13' },
  ] }];
  const keyAfter = prepare.planKeyOf(cur);
  assert.notEqual(keyAfter, keyBefore, 'a changed valid builds list still invalidates the plan cache key');
  prepare.invalidatePlan();
  planCalls.length = 0;
  await prepare.render();
  assert.match(prepareEl.innerHTML, /id="build"/, 'normal build choices remain available');
  assert.match(prepareEl.innerHTML, /86 · cuda13/, 'the valid build is still rendered as an option');
});

test('redirecting a Hub selection to its local import preserves the explicit build', async () => {
  reset('ninfer');
  planDelay = 0;
  S.engines = [
    { id: 'ninfer', name: 'NInfer', installed: true, builds: [
      { version: '120a', backend: 'cuda13', value: '120a-cuda13' },
      { version: '86', backend: 'cuda13', value: '86-cuda13' },
    ] },
  ];
  S.current = { ...S.current, build: '86-cuda13' };
  planMode = (req) => req.repo === repo
    ? { ...planFor(req), preferred_local: 'local/Matched' }
    : planFor(req);
  S.cards.set('local/Matched', { ...card, repo: 'local/Matched' });
  await prepare.render();
  await sleep(10);
  assert.equal(S.current.repo, 'local/Matched', 'the plan redirects to the local import');
  assert.equal(S.current.build, '86-cuda13', 'the explicit build survives the preferred_local redirect');
  assert.deepEqual(planCalls.map((r) => [r.repo, r.build]), [
    [repo, '86-cuda13'],
    ['local/Matched', '86-cuda13'],
  ], 'both the Hub plan and the redirected local plan use the selected build');
});

test('an engine import refreshes a cached missing-build Prepare plan', async () => {
  reset('ninfer');
  planDelay = 0;
  const missing = (req) => ({
    ...planFor(req),
    native_download: {
      start_problems: [{ code: 'qeng_ninfer_missing', params: { engine: 'NInfer' } }],
      start_confirm: { required: false },
    },
    engine_install: { needed: true, label: 'NInfer', size_mb: 0, download_available: false, launch_ready: false, preparable: false },
  });
  planMode = missing;
  const off = store.subscribe((what) => prepare.update(what));
  try {
    await prepare.render();
    assert.match(prepareEl.innerHTML, /NInfer has no usable build yet/, 'the missing-build refusal is shown');
    assert.match(prepareEl.innerHTML, /id="btn-run"[^>]*aria-disabled="true"/, 'Start is blocked before the import');
    assert.equal(planCalls.length, 1);
    S.engines = [{ id: 'ninfer', name: 'NInfer', installed: true, builds: [{ version: '120a', backend: 'cuda13', value: '120a-cuda13' }] }];
    planMode = (req) => ({ ...planFor(req), selected_build: { engine: 'ninfer', version: '120a', backend: 'cuda13' } });
    await store.refresh(['engines']);
    await sleep(30);
    assert.equal(planCalls.length, 2, 'the settled plan is refreshed after the import');
    assert.doesNotMatch(prepareEl.innerHTML, /NInfer has no usable build yet/, 'the old refusal is gone');
    assert.match(prepareEl.innerHTML, /id="btn-run"[^>]*data-mode="prepare_and_start"/, 'Prepare and Start is offered again');
    assert.ok(prepare.currentPlan(), 'the fresh plan is settled');
  } finally {
    off();
  }
});

test('an engine import refreshes a cached Prepare planning error', async () => {
  reset('ninfer');
  planDelay = 0;
  planMode = 'needs';
  const off = store.subscribe((what) => prepare.update(what));
  try {
    await prepare.render();
    assert.match(prepareEl.innerHTML, /needs the model files/, 'the planning error is shown');
    assert.equal(prepare.currentPlan(), null);
    assert.equal(planCalls.length, 1);
    S.engines = [{ id: 'ninfer', name: 'NInfer', installed: true, builds: [{ version: '120a', backend: 'cuda13', value: '120a-cuda13' }] }];
    planMode = (req) => planFor(req);
    await store.refresh(['engines']);
    await sleep(30);
    assert.equal(planCalls.length, 2, 'the cached error does not suppress the fresh plan');
    assert.doesNotMatch(prepareEl.innerHTML, /needs the model files/, 'the old error is gone');
    assert.match(prepareEl.innerHTML, /Ready to start/, 'the fresh plan is drawn');
    assert.ok(prepare.currentPlan());
  } finally {
    off();
  }
});

test('a plan answer from before an engine import cannot overwrite the refreshed plan', async () => {
  reset('ninfer');
  planDelay = 0;
  let release;
  let asked = 0;
  planMode = (req) => {
    asked += 1;
    if (asked === 1) {
      return new Promise((resolve) => {
        release = () => resolve({
          ...planFor(req),
          native_download: {
            start_problems: [{ code: 'qeng_ninfer_missing', params: { engine: 'NInfer' } }],
            start_confirm: { required: false },
          },
          engine_install: { needed: true, label: 'NInfer', size_mb: 0, download_available: false, launch_ready: false, preparable: false },
        });
      });
    }
    return planFor(req);
  };
  const off = store.subscribe((what) => prepare.update(what));
  try {
    const firstRender = prepare.render();
    await sleep(0);
    assert.equal(planCalls.length, 1, 'the pre-import request is in flight');
    S.engines = [{ id: 'ninfer', name: 'NInfer', installed: true, builds: [{ version: '120a', backend: 'cuda13', value: '120a-cuda13' }] }];
    await store.refresh(['engines']);
    await sleep(30);
    assert.equal(planCalls.length, 2, 'the import refreshes the plan instead of reusing the old flight');
    assert.ok(prepare.currentPlan(), 'the fresh plan is settled');
    assert.doesNotMatch(prepareEl.innerHTML, /NInfer has no usable build yet/);
    release();
    await firstRender.catch(() => {});
    await sleep(10);
    assert.equal(planCalls.length, 2, 'the late answer starts no extra request');
    assert.ok(prepare.currentPlan(), 'the late answer does not clear the fresh plan');
    assert.match(prepareEl.innerHTML, /id="btn-run"[^>]*data-mode="prepare_and_start"/);
    assert.doesNotMatch(prepareEl.innerHTML, /NInfer has no usable build yet/, 'the stale refusal is discarded');
  } finally {
    off();
  }
});

// #631 follow-up: a failed plan can be re-fetched explicitly (plan only, never a download/run), an
// unpinned selection's old success/failure is invalidated by the effective source policy/endpoints,
// and late answers from old settings/selections cannot overwrite the current plan.
test('a failed plan offers an explicit manual replan that preserves source, version and file and never starts a run', async () => {
  reset('llama_cpp');
  planDelay = 0;
  const selection = { ...S.current, source: 'modelscope', revision: '1'.repeat(40) };
  S.current = selection;
  let fail = true;
  planMode = (req) => {
    if (fail) { fail = false; throw '{"code":"hub_not_found","params":{"what":"ModelScope file list of test/model@master"}}'; }
    return planFor(req);
  };
  await prepare.render();
  await sleep(20);
  assert.equal(planCalls.length, 1);
  assert.match(prepareEl.innerHTML, /data-action="prep-replan"/, 'a plan failure offers an explicit manual replan');
  assert.doesNotMatch(prepareEl.innerHTML, /data-action="prep-retry"/, 'a plan retry never routes through the run retry');
  assert.match(prepareEl.innerHTML, />Retry<\/button>/, 'the existing act.retry copy is reused');
  const saved = planCalls[0];
  await prepare.render();
  prepare.update('refresh');
  await sleep(20);
  assert.equal(planCalls.length, 1, 'the failed plan is not retried automatically');
  await prepare.actions['prep-replan']();
  await sleep(20);
  assert.equal(planCalls.length, 2, 'the explicit replan asks exactly once');
  const retried = planCalls[1];
  for (const k of ['repo', 'file', 'engine', 'source', 'revision', 'library_root']) assert.equal(retried[k], saved[k], `manual replan preserves ${k}`);
  assert.deepEqual({ ...S.current }, selection, 'manual replan keeps the selection');
  assert.equal(calls.filter(([cmd]) => cmd === 'prepare_run' || cmd === 'download_start').length, 0, 'manual replan starts no download or run');
  assert.ok(prepare.currentPlan(), 'the fresh plan is published');
});

test('rapid manual replan clicks share one request and a failed retry stays cached', async () => {
  reset('llama_cpp');
  planDelay = 0;
  const fail = () => { throw '{"code":"hub_not_found","params":{"what":"ModelScope file list of test/model@master"}}'; };
  planMode = fail;
  await prepare.render();
  await sleep(20);
  assert.equal(planCalls.length, 1);
  let release;
  planMode = (req) => new Promise((resolve) => { release = () => resolve(planFor(req)); });
  const a = prepare.actions['prep-replan']();
  const b = prepare.actions['prep-replan']();
  await sleep(0);
  assert.equal(planCalls.length, 2, 'rapid clicks share the one in-flight replan');
  const joined = prepare.ensurePlan();
  await sleep(0);
  assert.equal(planCalls.length, 2, 'same-selection calls join the retry flight');
  release();
  await Promise.all([a, b, joined]);
  await sleep(20);
  assert.equal(planCalls.length, 2);
  assert.ok(prepare.currentPlan());
  assert.equal(calls.filter(([cmd]) => cmd === 'prepare_run' || cmd === 'download_start').length, 0, 'no download or run starts');
  reset('llama_cpp');
  planDelay = 0;
  planMode = fail;
  await prepare.render();
  await sleep(20);
  assert.equal(planCalls.length, 1);
  await prepare.actions['prep-replan']();
  await sleep(20);
  assert.equal(planCalls.length, 2);
  await prepare.render();
  prepare.update('refresh');
  await sleep(20);
  assert.equal(planCalls.length, 2, 'a failed manual retry is not retried automatically');
});

test('unpinned source settings invalidate old success and failure only when the effective source plan changes', async () => {
  reset('llama_cpp');
  planDelay = 0;
  S.settings = { ...S.settings, source_order: 'modelscope_only', endpoints: ['https://hf-a.test'], modelscope_endpoints: [], smart_source: false };
  planMode = (req) => ({ ...planFor(req), marker: `plan-${planCalls.length}` });
  await prepare.render();
  await sleep(20);
  assert.equal(planCalls.length, 1);
  const p1 = prepare.currentPlan();
  S.settings = { ...S.settings, endpoints: ['https://hf-b.test'] };
  await prepare.render();
  await sleep(20);
  assert.equal(planCalls.length, 1, 'an ineffective endpoint does not invalidate the plan');
  assert.equal(prepare.currentPlan(), p1);
  S.settings = { ...S.settings, modelscope_endpoints: ['https://ms-a.test'] };
  await prepare.render();
  await sleep(20);
  assert.equal(planCalls.length, 2, 'an effective endpoint change re-plans');
  const p2 = prepare.currentPlan();
  assert.notEqual(p2, p1, 'the old success is invalidated');
  S.settings = { ...S.settings, source_order: 'huggingface_first' };
  await prepare.render();
  await sleep(20);
  assert.equal(planCalls.length, 3, 'an effective policy change re-plans');
  assert.notEqual(prepare.currentPlan(), p2);
  S.settings = { ...S.settings, smart_source: true };
  await prepare.render();
  await sleep(20);
  assert.equal(planCalls.length, 4, 'toggling Smart Source re-plans');
  reset('llama_cpp');
  planDelay = 0;
  S.settings = { ...S.settings, source_order: 'modelscope_only', endpoints: ['https://hf-a.test'], modelscope_endpoints: [], smart_source: false };
  planMode = () => { throw '{"code":"hub_not_found","params":{"what":"ModelScope file list of test/model@master"}}'; };
  await prepare.render();
  await sleep(20);
  assert.equal(planCalls.length, 1);
  S.settings = { ...S.settings, endpoints: ['https://hf-c.test'] };
  await prepare.render();
  await sleep(20);
  assert.equal(planCalls.length, 1, 'an ineffective change keeps the cached failure');
  planMode = (req) => ({ ...planFor(req), marker: 'recovered' });
  S.settings = { ...S.settings, modelscope_endpoints: ['https://ms-b.test'] };
  await prepare.render();
  await sleep(20);
  assert.equal(planCalls.length, 2, 'an effective change invalidates the old failure');
  assert.equal(prepare.currentPlan()?.marker, 'recovered');
});

test('a late plan answer from old source settings cannot overwrite the current plan', async () => {
  reset('llama_cpp');
  planDelay = 0;
  S.settings = { ...S.settings, source_order: 'modelscope_only', endpoints: [], modelscope_endpoints: ['https://ms-one.test'], smart_source: false };
  let release;
  planMode = (req) => new Promise((resolve) => { release = () => resolve({ ...planFor(req), marker: 'old-settings' }); });
  const pending = prepare.render();
  await sleep(0);
  assert.equal(planCalls.length, 1);
  S.settings = { ...S.settings, modelscope_endpoints: ['https://ms-two.test'] };
  release();
  await pending;
  await sleep(20);
  assert.equal(prepare.currentPlan(), null, 'the old-settings answer is dropped');
  assert.equal(planCalls.length, 1, 'dropping the late answer does not auto-request');
  planMode = (req) => ({ ...planFor(req), marker: 'new-settings' });
  await prepare.render();
  await sleep(20);
  assert.equal(planCalls.length, 2, 'the next render asks under the new effective settings');
  assert.equal(prepare.currentPlan()?.marker, 'new-settings');
});

test('A to B to A with changed source settings rejects the stale A answer', async () => {
  reset('llama_cpp');
  planDelay = 0;
  S.settings = { ...S.settings, source_order: 'modelscope_only', endpoints: [], modelscope_endpoints: ['https://ms-a.test'], smart_source: false };
  let release;
  planMode = (req) => new Promise((resolve) => { release = () => resolve({ ...planFor(req), marker: 'old-A' }); });
  const pending = prepare.ensurePlan();
  await sleep(0);
  assert.equal(planCalls.length, 1);
  S.current = { ...S.current, file: 'other.gguf' };
  S.current = { ...S.current, file: 'm.gguf' };
  S.settings = { ...S.settings, modelscope_endpoints: ['https://ms-b.test'] };
  release();
  await pending;
  await sleep(20);
  assert.equal(prepare.currentPlan(), null, 'the old A answer under old settings is rejected');
  assert.equal(planCalls.length, 1);
  planMode = (req) => ({ ...planFor(req), marker: 'new-A' });
  await prepare.render();
  await sleep(20);
  assert.equal(planCalls.length, 2);
  assert.equal(prepare.currentPlan()?.marker, 'new-A');
});

test('a late location-A answer cannot clear the settled location-B plan', async () => {
  reset('llama_cpp');
  planDelay = 0;
  let releaseA;
  let asked = 0;
  planMode = (req) => {
    asked += 1;
    if (asked === 1) return new Promise((resolve) => { releaseA = () => resolve({ ...planFor(req), library_root: req.library_root, marker: 'A-late' }); });
    return { ...planFor(req), library_root: req.library_root, marker: 'B-current' };
  };
  const pendingA = prepare.ensurePlan();
  await sleep(0);
  assert.equal(planCalls.length, 1, 'location A plan is in flight');
  S.settings = { ...S.settings, library_root: 'E:\\Plinth' };
  const planB = await prepare.ensurePlan();
  await sleep(0);
  assert.equal(planCalls.length, 2, 'location B starts one new plan');
  assert.equal(planCalls[1].library_root, 'E:\\Plinth');
  assert.equal(planB?.marker, 'B-current', 'the B plan is settled');
  assert.equal(prepare.currentPlan(), planB, 'the B plan is current');
  releaseA();
  const lateResult = await pendingA;
  await sleep(20);
  assert.equal(prepare.currentPlan(), planB, 'the late A answer keeps the settled B plan');
  assert.equal(prepare.currentPlan()?.library_root, 'E:\\Plinth');
  assert.equal(lateResult, planB, 'the superseded caller is handed the settled B plan');
  assert.equal(planCalls.length, 2, 'the late A answer starts no extra plan request');
  assert.equal(calls.filter(([cmd]) => cmd === 'prepare_run' || cmd === 'download_start').length, 0, 'no download or run starts');
  await prepare.render();
  await sleep(20);
  assert.equal(prepare.currentPlan(), planB, 'a re-render still uses the settled B plan');
  assert.equal(planCalls.length, 2, 'a re-render starts no extra plan request');
  assert.match(prepareEl.innerHTML, /Ready to start/);
});

test('a late location-A failure cannot clear the settled location-B plan', async () => {
  reset('llama_cpp');
  planDelay = 0;
  let rejectA;
  let asked = 0;
  planMode = (req) => {
    asked += 1;
    if (asked === 1) return new Promise((_, reject) => { rejectA = () => reject('{"code":"hub_not_found","params":{"what":"old location"}}'); });
    return { ...planFor(req), library_root: req.library_root, marker: 'B-current' };
  };
  const pendingA = prepare.ensurePlan();
  await sleep(0);
  assert.equal(planCalls.length, 1, 'location A plan is in flight');
  S.settings = { ...S.settings, library_root: 'E:\\Plinth' };
  const planB = await prepare.ensurePlan();
  await sleep(0);
  assert.equal(planCalls.length, 2, 'location B starts one new plan');
  assert.equal(prepare.currentPlan(), planB, 'the B plan is current');
  rejectA();
  const lateResult = await pendingA;
  await sleep(20);
  assert.equal(lateResult, planB, 'the superseded caller is handed the settled B plan');
  assert.equal(prepare.currentPlan(), planB, 'the late old-root failure keeps the settled B plan');
  assert.equal(planCalls.length, 2, 'the late failure starts no extra plan request');
  assert.equal(calls.filter(([cmd]) => cmd === 'prepare_run' || cmd === 'download_start').length, 0, 'no download or run starts');
  await prepare.render();
  await sleep(20);
  assert.equal(prepare.currentPlan(), planB, 'a re-render still uses the settled B plan');
  assert.equal(planCalls.length, 2, 'a re-render starts no extra plan request');
  assert.match(prepareEl.innerHTML, /Ready to start/);
  assert.doesNotMatch(prepareEl.innerHTML, /old location/, 'the dropped old failure is not shown');
});

test('a late location-A answer leaves the in-flight location-B plan to finish', async () => {
  reset('llama_cpp');
  planDelay = 0;
  let releaseA;
  let releaseB;
  let asked = 0;
  planMode = (req) => {
    asked += 1;
    if (asked === 1) return new Promise((resolve) => { releaseA = () => resolve({ ...planFor(req), library_root: req.library_root, marker: 'A-late' }); });
    return new Promise((resolve) => { releaseB = () => resolve({ ...planFor(req), library_root: req.library_root, marker: 'B-current' }); });
  };
  const pendingA = prepare.ensurePlan();
  await sleep(0);
  assert.equal(planCalls.length, 1, 'location A plan is in flight');
  S.settings = { ...S.settings, library_root: 'E:\\Plinth' };
  const pendingB = prepare.ensurePlan();
  await sleep(0);
  assert.equal(planCalls.length, 2, 'location B starts its own plan request');
  let aSettled = false;
  pendingA.then(() => { aSettled = true; }, () => { aSettled = true; });
  releaseA();
  await sleep(10);
  assert.equal(planCalls.length, 2, 'the late A answer starts no extra plan request');
  assert.equal(aSettled, false, 'the superseded caller still waits for the in-flight B plan');
  assert.equal(prepare.currentPlan(), null, 'the late A answer does not publish plan A');
  const drawB = prepare.render();
  await sleep(0);
  assert.match(prepareEl.innerHTML, /Making the plan/, 'the in-flight B plan stays shown as loading');
  assert.equal(planCalls.length, 2, 'a re-render joins the in-flight B request');
  releaseB();
  const [resultA, resultB] = await Promise.all([pendingA, pendingB]);
  await drawB;
  await sleep(20);
  assert.equal(resultA, resultB, 'the superseded caller is handed the B plan');
  assert.equal(prepare.currentPlan()?.marker, 'B-current', 'the in-flight B plan settles as current');
  assert.equal(prepare.currentPlan()?.library_root, 'E:\\Plinth');
  assert.equal(planCalls.length, 2, 'no extra plan request after B settles');
  assert.equal(calls.filter(([cmd]) => cmd === 'prepare_run' || cmd === 'download_start').length, 0, 'no download or run starts');
});

test('selecting a new location keeps its settled plan when the old-root request answers late', async () => {
  reset('llama_cpp');
  planDelay = 0;
  S.settings = { library_root: 'D:\\Plinth' };
  let releaseA;
  let asked = 0;
  planMode = (req) => {
    asked += 1;
    if (asked === 1) return new Promise((resolve) => { releaseA = () => resolve({ ...planFor(req), library_root: req.library_root, marker: 'A-late' }); });
    return { ...planFor(req), library_root: req.library_root, marker: 'B-current' };
  };
  try {
    const pendingA = prepare.ensurePlan();
    await sleep(0);
    assert.equal(planCalls.length, 1, 'location A plan is in flight');
    const select = { id: 'loc', value: 'E:\\Plinth', disabled: false };
    await prepare.onChange({ target: select });
    await sleep(20);
    assert.equal(planCalls.length, 2, 'changing the location requests the new root once');
    assert.equal(planCalls[1].library_root, 'E:\\Plinth');
    const planB = prepare.currentPlan();
    assert.equal(planB?.marker, 'B-current', 'the new location plan is settled');
    releaseA();
    const lateResult = await pendingA;
    await sleep(20);
    assert.equal(prepare.currentPlan(), planB, 'the settled new-location plan survives the late old-root answer');
    assert.equal(lateResult, planB, 'the superseded caller is handed the settled new-location plan');
    assert.equal(planCalls.length, 2, 'the late answer starts no extra plan request');
    assert.equal(calls.filter(([cmd]) => cmd === 'prepare_run' || cmd === 'download_start').length, 0, 'no download or run starts');
    assert.match(prepareEl.innerHTML, /Ready to start/);
  } finally {
    // Put the location choice back so it does not leak into the next test.
    planDelay = 0;
    await prepare.onChange({ target: { id: 'loc', value: '' } });
    await prepare.ensurePlan();
    await sleep(0);
    prepare.invalidatePlan();
  }
});
// Kept last: the location choice is page state that no reset of this file clears, so the test puts it back.
test('a new source is planned for the same folder, and a new location keeps the source and the reused files', async () => {
  reset('llama_cpp');
  S.hw = { volumes: [unixVolume] };
  S.settings = { library_root: '/srv/models' };
  S.current = { repo, file: 'm.gguf', engine: 'llama_cpp', source: 'modelscope' };
  const asked = (r) => [r.library_root, r.source];
  const savedLocations = () => calls.filter(([cmd]) => cmd === 'settings_set').map(([, req]) => req.patch).filter((p) => p && 'library_root' in p).map((p) => p.library_root);
  try {
    planMode = (req) => ({ ...folderPlan('/srv', 9e9)(req), downloads: [{ name: 'm.gguf', size_gb: 1, reuse: true, source: 'modelscope' }] });
    await prepare.render();
    assert.deepEqual(planCalls.map(asked), [['/srv/models', 'modelscope']], 'the folder chosen earlier is planned, with its source');
    // Another source: a new plan for the same folder, never a move of the library.
    planCalls.length = 0;
    await store.setCurrent({ ...S.current, source: 'huggingface' });
    await prepare.render();
    assert.deepEqual(planCalls.map(asked), [['/srv/models', 'huggingface']], 'the source changes, the folder stays');
    assert.match(prepareEl.innerHTML, /<option value="\/srv\/models" selected>/);
    // Another location, the proposal on the list: saved as the location, and the plan follows with the source.
    planCalls.length = 0;
    await prepare.onChange({ target: { id: 'loc', value: '/home/someone/Plinth' } });
    await prepare.ensurePlan();
    await prepare.render();
    assert.deepEqual(savedLocations().slice(-1), ['/home/someone/Plinth'], 'the choice is saved as the location');
    assert.deepEqual(planCalls.map(asked), [['/home/someone/Plinth', 'huggingface']], 'one new plan, for the proposed folder, with the source kept');
    assert.match(prepareEl.innerHTML, /<option value="\/home\/someone\/Plinth" selected>/, 'the list follows the choice');
    assert.match(prepareEl.innerHTML, /Already here, fingerprint matches, reused as is/, 'the reused file is still a row of the plan');
    assert.match(prepareEl.innerHTML, /badge sage">Reuse · 1\.00 GB<\/span>/, 'with its reuse badge');
    assert.match(prepareEl.innerHTML, /Free on \/srv<\/span><b>9\.00 GB<\/b>/, 'the plan reads the folder it was asked for');
  } finally {
    // Put the location back the way it was, and let the page's own redraw settle before the next test.
    planDelay = 0;
    await prepare.onChange({ target: { id: 'loc', value: '' } });
    await prepare.ensurePlan();
    await sleep(0);
    prepare.invalidatePlan();
  }
});
