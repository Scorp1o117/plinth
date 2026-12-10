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
const { S, newRun, resumeRun, wire, subscribe } = await import(url('store.js'));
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
  assert.deepEqual(badge.labelParams, { pct: 42 });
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

test('a backend that cannot answer leaves the page as it was', async () => {
  reset();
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
  assert.deepEqual(downloadBadgeView(S.run).labelParams, { pct: 70 });
  // and the end of the run hides the pill again
  listeners.get('task://progress')({ payload: { task_id: 'task-7', kind: 'prepare', step: 'launch', state: 'ready', finished: true } });
  assert.equal(S.run.finished, true);
  assert.equal(downloadBadgeView(S.run).visible, false);
});
