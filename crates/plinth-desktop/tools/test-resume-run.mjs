// Issue #130: a reloaded page binds to the prepare / download task the backend still runs, and a `task://progress`
// event is never dropped just because the page has no run yet. The store is imported for real (window and the Tauri
// bridge are stubbed), so the tests exercise `resumeRun` and the listener in `wire()` rather than a copy of them.
// Run: node --test tools/test-resume-run.mjs
import assert from 'node:assert/strict';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const js = path.join(here, '..', 'ui', 'js');

/* ---------- the bridge ---------- */
const noop = () => {};
const listeners = new Map();
let answers = {}; // command -> answer of the stubbed backend
let asked = []; // the commands the page asked for
globalThis.window = {
  addEventListener: noop,
  matchMedia: () => ({ matches: false, addEventListener: noop, removeEventListener: noop }),
  __TAURI__: {
    core: { invoke: async (cmd) => { asked.push(cmd); if (!(cmd in answers)) throw new Error(`no stub for ${cmd}`); return answers[cmd]; } },
    event: { listen: (ev, fn) => { listeners.set(ev, fn); return Promise.resolve(noop); } },
  },
};
globalThis.document = {
  hidden: false,
  documentElement: { dataset: {}, style: {} },
  addEventListener: noop,
  querySelector: () => null,
  querySelectorAll: () => [],
};

const url = (f) => pathToFileURL(path.join(js, f)).href;
const { S, newRun, resumeRun, wire, subscribe, foldProgress } = await import(url('store.js'));
const { downloadBadgeView } = await import(url('downloadbadge.js'));

/** An active prepare task as `task_active` answers it. */
const task = (over = {}) => ({
  task_id: 'task-7',
  kind: 'prepare',
  mode: 'download_only',
  plan: { repo: 'o/r', file: 'f.gguf', engine: 'llama_cpp', revision: null, reuse_gb: 0 },
  repo: 'o/r',
  revision: 'main',
  engine: 'llama_cpp',
  library_root: 'D:\\Plinth',
  started_ms: 1700000000000,
  paused: false,
  can_pause: true,
  can_resume: false,
  can_cancel: true,
  progress: { state: 'running', bytes_done: 42e6, bytes_total: 100e6, pct: 0.42, rate_bps: 12e6 },
  steps: { check: { state: 'done' }, download: { state: 'running', step: 'download', bytes_done: 42e6, bytes_total: 100e6, pct: 0.42, rate_bps: 12e6 } },
  ...over,
});

/** A clean page: no run, no leftovers, no model chosen. */
const reset = () => {
  S.downloads.clear(); S.history = null;
  S.run = null; S.partials = []; S.current = null;
  answers = {
    // the commands `refresh()` asks for when a run ends
    library_list: [], engine_list: [], instance_status: { instance: { state: 'stopped' }, launch_spec: null }, gateway_status: {},
  };
  asked = [];
};

const tick = () => new Promise((r) => setTimeout(r, 0));

test('no active task: no run, no badge, leftovers kept read-only', async () => {
  reset();
  answers.task_active = { tasks: [], partials: [{ repo: 'o/r', file: 'g.gguf', size: 10, done: 4 }] };
  await resumeRun();
  assert.equal(S.run, null);
  assert.deepEqual(S.partials, [{ repo: 'o/r', file: 'g.gguf', size: 10, done: 4 }]);
  assert.equal(downloadBadgeView(S.run).visible, false);
  assert.equal(asked.includes('task_active'), true);
});

test('after a reload the page binds to the running task and keeps its progress', async () => {
  reset();
  answers.task_active = { tasks: [task()], partials: [] };
  await resumeRun();
  assert.equal(S.run.task_id, 'task-7');
  assert.equal(S.run.mode, 'download_only');
  assert.equal(S.run.plan.repo, 'o/r');
  assert.equal(S.run.steps.check.state, 'done');
  assert.equal(S.run.steps.download.state, 'running');
  assert.equal(S.run.steps.launch.state, 'todo'); // steps the backend has not reached are still todo
  assert.equal(S.run.started, 1700000000000); // the backend's start time, not this page's
  const badge = downloadBadgeView(S.run);
  assert.equal(badge.visible, true);
  assert.deepEqual(badge.labelParams, { pct: 42, speed: '—' }, 'the snapshot has no rate sample here');
  // the pause/cancel buttons of the prepare page read this state (js/screens/prepare.js)
  assert.equal(S.run.steps.download.state, 'running');
});

test('the page keeps the model it has; a run without one takes the task\'s', async () => {
  reset();
  answers.task_active = { tasks: [task()] };
  await resumeRun();
  assert.deepEqual(S.current, { repo: 'o/r', file: 'f.gguf', engine: 'llama_cpp' });
  reset();
  S.current = { repo: 'a/b', file: 'x.gguf', engine: 'llama_cpp' };
  answers.task_active = { tasks: [task()] };
  await resumeRun();
  assert.equal(S.current.repo, 'a/b');
});

test('a run the page already has takes the backend snapshot, not a second binding', async () => {
  reset();
  newRun('task-7', { repo: 'o/r', file: 'f.gguf' }, 'download_only');
  S.run.steps.download = { state: 'running', bytes_done: 1e6, bytes_total: 100e6, pct: 0.01 };
  answers.task_active = { tasks: [task()] };
  const before = S.run;
  await resumeRun();
  assert.equal(S.run.task_id, 'task-7');
  assert.equal(S.run.steps.download.bytes_done, 42e6, 'the newer bytes win');
  assert.notEqual(S.run, before);
});

test('a backend that cannot answer leaves the page as it was', async () => {  reset();
  newRun('task-1', { repo: 'o/r', file: 'f.gguf' }, 'download_only');
  const before = S.run;
  await resumeRun(); // task_active throws: the command is not stubbed
  assert.equal(S.run, before);
});

test('a progress event for an unknown task binds to it instead of being dropped', async () => {
  reset();
  answers.task_active = { tasks: [task()] };
  await wire();
  const seen = [];
  const off = subscribe((what) => seen.push(what));
  // the page has no run at all: the event must not be thrown away (issue #130)
  listeners.get('task://progress')({ payload: { task_id: 'task-7', kind: 'prepare', step: 'download', state: 'running', bytes_done: 42e6, bytes_total: 100e6, pct: 0.42 } });
  await tick();
  off();
  assert.equal(S.run?.task_id, 'task-7');
  assert.equal(asked.filter((c) => c === 'task_active').length, 1, 'one question, not one per event');
  assert.equal(seen.includes('run'), true);
});

test('progress keeps updating the bound run afterwards', async () => {
  reset();
  answers.task_active = { tasks: [task()] };
  await wire();
  await resumeRun();
  listeners.get('task://progress')({ payload: { task_id: 'task-7', kind: 'prepare', step: 'download', state: 'running', bytes_done: 70e6, bytes_total: 100e6, pct: 0.7, rate_bps: 11e6 } });
  assert.equal(S.run.steps.download.bytes_done, 70e6);
  assert.equal(downloadBadgeView(S.run).percent, 70);
  // and the end of the run hides the pill again
  listeners.get('task://progress')({ payload: { task_id: 'task-7', kind: 'prepare', step: 'launch', state: 'ready', finished: true } });
  assert.equal(S.run.finished, true);
  assert.equal(downloadBadgeView(S.run).visible, false);
});

test('issue #228: the snapshot keeps the phase and the last speed sample of the download', async () => {
  reset();
  const ts = 1700000000000;
  answers.task_active = {
    tasks: [task({
      steps: {
        check: { state: 'done', ts_ms: ts - 900 },
        download: {
          step: 'download', state: 'running', phase: 'retrying', ts_ms: ts,
          retry: { from: 'hf-mirror.com', to: 'huggingface.co', reason: 'HTTP 404' },
          bytes_done: 42e6, bytes_total: 100e6, pct: 0.42, rate_bps: 12e6, eta_s: 4, endpoint: 'huggingface.co',
        },
      },
      progress: { state: 'running', phase: 'retrying', bytes_done: 42e6, bytes_total: 100e6, pct: 0.42, rate_bps: 12e6, ts_ms: ts },
    })],
  };
  await resumeRun();
  const dl = S.run.steps.download;
  assert.equal(dl.phase, 'retrying');
  assert.deepEqual(dl.retry, { from: 'hf-mirror.com', to: 'huggingface.co', reason: 'HTTP 404' });
  // the snapshot's event time is the sample clock: half a second later the speed is still the measured one
  assert.equal(dl.rate_ts, ts);
  assert.equal(dl.bytes_ts, ts);
  const badge = downloadBadgeView(S.run, ts + 500);
  assert.equal(badge.phase, 'retrying');
  assert.equal(badge.labelKey, 'app.download_retrying');
  assert.deepEqual(badge.labelParams, { pct: 42 });
});

test('issue #228: a tick between two samples keeps the last speed, and stopped bytes age out', () => {
  const prev = { state: 'running', phase: 'downloading', bytes_done: 10e6, bytes_total: 100e6, rate_bps: 5e6, rate_ts: 1000, bytes_ts: 1000 };
  // a tick that carries neither a rate nor new bytes (the runtime reports 0 in the phases in between)
  const quiet = foldProgress(prev, { step: 'download', state: 'running', phase: 'downloading', bytes_done: 10e6, bytes_total: 100e6, rate_bps: 0, ts_ms: 1300 });
  assert.equal(quiet.rate_bps, 5e6);
  assert.equal(quiet.rate_ts, 1000);
  assert.equal(quiet.bytes_ts, 1000);
  assert.equal(quiet.last_ts, 1300);
  // a new sample replaces it, and moving bytes restart the stall clock
  const moving = foldProgress(quiet, { step: 'download', state: 'running', phase: 'downloading', bytes_done: 14e6, bytes_total: 100e6, rate_bps: 8e6, ts_ms: 1600 });
  assert.equal(moving.rate_bps, 8e6);
  assert.equal(moving.rate_ts, 1600);
  assert.equal(moving.bytes_ts, 1600);
  // the speed stays up for the window even when the newer tick says 0
  const aged = foldProgress(moving, { step: 'download', state: 'running', phase: 'downloading', bytes_done: 14e6, bytes_total: 100e6, rate_bps: 0, ts_ms: 1600 + 5000 });
  assert.equal(aged.rate_bps, 8e6);
  assert.equal(aged.rate_ts, 1600);
});

test('two restored attempts stay independent after detaching Prepare and cancelling one', async () => {
  reset();
  const { liveDownloads, abandonRun } = await import(url('store.js'));
  const a = task(), b = task({task_id:'task-8',plan:{repo:'o/b',file:'b.gguf'}});
  answers.task_active = {tasks:[a,b],history:[]};
  await wire();
  await resumeRun();
  await abandonRun();
  assert.equal(asked.includes('download_cancel'),false);
  const emit = (task_id,state,bytes_done) => listeners.get('task://progress')({payload:{task_id,kind:'prepare',step:'download',state,bytes_done}});
  emit('task-7','paused',42e6);
  emit('task-8','running',80e6);
  assert.deepEqual(liveDownloads().map(r=>[r.steps.download.state,r.steps.download.bytes_done]),[['paused',42e6],['running',80e6]]);
  answers.task_active = {tasks:[b],history:[{id:'a',outcome:'cancelled'}]};
  emit('task-7','cancelled',42e6);
  await tick();
  assert.deepEqual(liveDownloads().map(r=>r.task_id),['task-8']);
  assert.equal(S.history[0].outcome,'cancelled');
});

test('reload matches root, revision and automatic commit, and drops missed terminal tasks', async () => {
  const { liveDownloads, syncDownloads } = await import(url('store.js'));
  const { duplicateOf } = await import(url('downloadreg.js'));
  for (const key of ['revision', 'smart_source_commit']) {
    reset();
    const job = (task_id, library_root, pin) => task({ task_id, library_root,
      plan: { ...task().plan, library_root, [key]: pin.repeat(40) } });
    const a = job('A', 'X', 'a'), b = job('B', 'X', 'b');
    S.current = { repo: b.plan.repo, file: b.plan.file, [key]: b.plan[key] };
    answers.task_active = { library_root: 'X', tasks: [job('Y', 'Y', 'b'), a, b] };
    await resumeRun();
    assert.equal(S.run?.task_id, 'B');
    assert.equal(duplicateOf([a], b.plan.repo, b.plan.file, b.plan), null);
    answers.task_active.tasks = [a];
    await syncDownloads();
    assert.equal(S.run, null);
    assert.deepEqual(liveDownloads().map(r => r.task_id), ['A']);
    await resumeRun();
    assert.equal(S.run, null);
  }
});

test('plain HF selection resumes only a unique automatic main in this library', async () => {
  reset();
  const a = task({ plan: { ...task().plan, smart_source_commit: 'a'.repeat(40) } });
  const b = task({ task_id: 'B', plan: { ...task().plan, revision: 'b'.repeat(40) } });
  S.current = { repo: a.repo, file: a.plan.file, engine: a.engine };
  answers.task_active = { library_root: a.library_root, tasks: [b, { ...a, library_root: 'Y', task_id: 'Y' }, a] };
  await resumeRun();
  assert.equal(S.run?.task_id, a.task_id);
  assert.equal(S.current.smart_source_commit, undefined);
  S.run = null;
  answers.task_active.tasks.push({ ...a, task_id: 'moved', plan: { ...a.plan, smart_source_commit: 'c'.repeat(40) } });
  await resumeRun();
  assert.equal(S.run, null);
});

test('history opens main even when explicit B is listed first', async () => {
  reset();
  globalThis.location = { hash: '' };
  const { actions, historyModel } = await import(url('screens/downloads.js'));
  const assets = await import(url('screens/assets.js'));
  const studio = await import(url('screens/workspace.js'));
  const { api } = await import(url('api.js'));
  const starts = [];
  const start = api.start;
  api.start = async (...args) => starts.push(args);
  answers.settings_set = null;
  const repo = 'o/r', file = 'f.gguf', revision = 'b'.repeat(40);
  const main = { repo, id: repo + '@main', files: [{ name: file }] };
  const b = { ...main, id: repo + '@' + revision, revision };
  S.library = [b, main];
  S.history = [{ id: 'A', repo, file, smart_source_commit: 'a'.repeat(40) }, { id: 'B', repo, file, revision }];
  for (const [record, expected] of [['A', main], ['B', b]]) {
    actions['dl-open-model']({ dataset: { record } });
    assert.equal(S.modelsFocus, expected.id);
    await assets.actions['asset-use']({ dataset: { id: S.modelsFocus } });
    await studio.actions['ws-main']({});
    assert.equal(starts.at(-1)[5], expected.revision);
  }
  api.start = start;
  assert.equal(starts.length, 2);
  const a = { ...S.history[0], ended_ms: 10 };
  S.library = [b];
  assert.equal(historyModel(a), null);
  S.library = [main, main];
  assert.equal(historyModel(a), null);
  S.library = [main];
  S.history.push({ ...a, smart_source_commit: 'c'.repeat(40), outcome: 'done', ended_ms: 20 });
  assert.equal(historyModel(a), null);
  S.settings = { library_root: 'X' };
  assert.equal(historyModel({ ...a, library_root: 'Y', ended_ms: 30 }), null);
});
