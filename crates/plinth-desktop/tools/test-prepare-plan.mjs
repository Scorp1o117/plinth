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
globalThis.window = {
  addEventListener() {},
  matchMedia: () => ({ matches: false }),
  __TAURI__: {
    event: { listen: async () => () => {} },
    core: {
      invoke: async (cmd, args) => {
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
        return {};
      },
    },
  },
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
  S.cards.delete(repo);
  S.current = { repo, file: 'm.gguf', engine };
  S.settings = { library_root: 'D:\\Plinth' };
  S.library = [];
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
