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
/** What `task_active` answers: the backend resolves the active library and each task's root (`resolved_display`), and
 *  the page binds a task by that identity. A fixture that already carries the fields keeps its own values, so a test can
 *  name one folder two ways (a junction and its target, another case, a trailing separator). */
const resolveRoot = (p) => String(p || '').trim().replace(/[\\/]+$/, '').replaceAll('/', '\\').toLowerCase();
const taskActive = (answer) => ({
  ...answer,
  ...(answer?.library_root && !answer.library_root_resolved ? { library_root_resolved: resolveRoot(answer.library_root) } : {}),
  tasks: (answer?.tasks || []).map((t) => {
    const root = t.library_root || t.plan?.library_root;
    return root && !t.library_root_resolved ? { ...t, library_root_resolved: resolveRoot(root) } : t;
  }),
});
globalThis.window = {
  addEventListener: noop,
  matchMedia: () => ({ matches: false, addEventListener: noop, removeEventListener: noop }),
  __TAURI__: {
    core: { invoke: async (cmd) => {
      asked.push(cmd);
      if (!(cmd in answers)) throw new Error(`no stub for ${cmd}`);
      return cmd === 'task_active' ? taskActive(answers[cmd]) : answers[cmd];
    } },
    event: { listen: (ev, fn) => { listeners.set(ev, fn); return Promise.resolve(noop); } },
  },
};
const fakeEl = () => ({
  className: '', innerHTML: '', children: [],
  append() {}, remove() {}, setAttribute() {}, closest: () => null,
  classList: { add() {}, remove() {}, contains: () => false },
  matches: () => false, hidePopover() {}, showPopover() {}, querySelector: () => null, querySelectorAll: () => [],
  animate: () => ({ finished: Promise.resolve() }),
});
const toasts = fakeEl();
globalThis.document = {
  hidden: false,
  documentElement: { dataset: {}, style: {} },
  addEventListener: noop,
  createElement: fakeEl,
  querySelector: (sel) => (sel === '#toasts' ? toasts : null),
  querySelectorAll: () => [],
};
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });

const url = (f) => pathToFileURL(path.join(js, f)).href;
const { S, newRun, resumeRun, syncDownloads, wire, subscribe, foldProgress } = await import(url('store.js'));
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
  answers.task_active = { library_root: 'D:\\Plinth', tasks: [task()], partials: [] };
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
  answers.task_active = { library_root: 'D:\\Plinth', tasks: [task()] };
  await resumeRun();
  assert.deepEqual(S.current, { repo: 'o/r', file: 'f.gguf', engine: 'llama_cpp' });
  reset();
  S.current = { repo: 'a/b', file: 'x.gguf', engine: 'llama_cpp' };
  answers.task_active = { library_root: 'D:\\Plinth', tasks: [task()] };
  await resumeRun();
  assert.equal(S.current.repo, 'a/b');
});

test('a run the page already has takes the backend snapshot, not a second binding', async () => {
  reset();
  newRun('task-7', { repo: 'o/r', file: 'f.gguf' }, 'download_only');
  S.run.steps.download = { state: 'running', bytes_done: 1e6, bytes_total: 100e6, pct: 0.01 };
  answers.task_active = { library_root: 'D:\\Plinth', tasks: [task()] };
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
  answers.task_active = { library_root: 'D:\\Plinth', tasks: [task()] };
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
  answers.task_active = { library_root: 'D:\\Plinth', tasks: [task()] };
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
    library_root: 'D:\\Plinth',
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
  const main = { repo, id: repo + '@main', files: [{ name: file, id: `${repo}/main/${file}` }] };
  const b = { ...main, id: repo + '@' + revision, revision, files: [{ name: file, id: `${repo}/${revision}/${file}` }] };
  // The library the page shows: what the settings card names it, and what `task_active` answered for the same root.
  S.settings = { library_root: 'D:\\Plinth', library_roots_info: [{ path: 'D:\\Plinth', resolved: 'D:\\Plinth', active: true }] };
  S.historyRoot = 'D:\\Plinth';
  S.historyRootResolved = 'D:\\Plinth';
  S.historyError = false;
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
  // A row of another library never opens a model of this one, whatever that library is called.
  assert.equal(historyModel({ ...a, library_root: 'Y', ended_ms: 30 }), null);
});

test('a row opens only when the backend resolved its library to the one on screen', async () => {
  reset();
  globalThis.location = { hash: '' };
  const { historyModel } = await import(url('screens/downloads.js'));
  const repo = 'o/r', file = 'f.gguf';
  const main = { repo, id: repo + '@main', files: [{ name: file }] };
  const row = (over = {}) => ({ id: 'A', repo, file, smart_source_commit: 'a'.repeat(40), outcome: 'done', ended_ms: 10, ...over });
  S.library = [main];
  S.history = [row()];
  S.historyError = false;
  S.settings = {
    library_root: 'D:\\real\\Plinth',
    library_roots_info: [
      { path: 'D:\\alias\\Plinth', resolved: 'D:\\real\\Plinth', active: true },
      { path: 'E:\\Other', resolved: 'E:\\Other', active: false },
    ],
  };
  // One library, spelled four ways: what `task_active` answered is the stored spelling, the settings card shows the
  // resolved one. Both name the same folder, so the row opens.
  for (const stored of ['D:\\alias\\Plinth', 'D:\\REAL\\PLINTH', 'D:\\alias\\Plinth\\', 'D:/alias/Plinth']) {
    S.historyRoot = stored;
    S.historyRootResolved = 'D:\\real\\Plinth';
    assert.equal(historyModel(row())?.id, main.id, `${stored} is this library`);
  }
  // A row that names another library is refused, even though this library holds a model of the same repo and file.
  S.historyRoot = 'D:\\alias\\Plinth';
  S.historyRootResolved = 'D:\\real\\Plinth';
  assert.equal(historyModel(row({ library_root: 'E:\\Other' })), null, 'another library never opens this one');
  assert.equal(historyModel(row({ library_root: 'e:\\other\\' })), null, 'not by another spelling either');
  assert.equal(historyModel(row({ library_root: 'F:\\Gone' })), null, 'a library nobody knows is not this one');
  assert.equal(historyModel(row({ library_root: 'D:\\alias\\Plinth' }))?.id, main.id, 'the row of this library does open');
  // Switching the library: the rows of the old one stay closed, the new snapshot's rows open.
  S.settings.library_root = 'E:\\Other';
  S.settings.library_roots_info[0].active = false;
  S.settings.library_roots_info[1].active = true;
  assert.equal(historyModel(row()), null, 'the old library is not the one on screen any more');
  S.historyRoot = 'E:\\Other';
  S.historyRootResolved = 'E:\\Other';
  S.history = [row({ id: 'A' })];
  assert.equal(historyModel(row())?.id, main.id, 'the row of the library now on screen opens');
});

test('a row whose history the backend could not read never opens a version', async () => {
  reset();
  globalThis.location = { hash: '' };
  const { actions } = await import(url('screens/downloads.js'));
  const repo = 'o/r', file = 'f.gguf';
  const main = { repo, id: repo + '@main', files: [{ name: file }] };
  const old = { id: 'A', repo, file, smart_source_commit: 'a'.repeat(40), outcome: 'done', ended_ms: Date.now() - 3600e3 };
  const saved = { ...globalThis.window, localStorage: undefined };
  const kept = new Map([['plinth.downloads.recent', JSON.stringify([old])]]);
  globalThis.window.localStorage = {
    getItem: (k) => (kept.has(k) ? kept.get(k) : null),
    setItem: (k, v) => kept.set(k, String(v)),
    removeItem: (k) => kept.delete(k),
  };
  try {
    S.library = [main];
    S.settings = { library_root: 'D:\\Plinth', library_roots_info: [{ path: 'D:\\Plinth', resolved: 'D:\\Plinth', active: true }] };
    S.historyRoot = 'D:\\Plinth';
    S.historyRootResolved = 'D:\\Plinth';
    // The backend history is unreadable: the page shows the old localStorage record, and nothing says which library
    // it came from or whether a newer transfer replaced the directory it names.
    S.history = [];
    S.historyError = true;
    S.modelsFocus = null;
    actions['dl-open-model']({ dataset: { record: 'A' } });
    assert.equal(S.modelsFocus, null, 'an unverifiable row opens nothing');
    // The same old record next to a readable history is still a record of no library.
    S.historyError = false;
    S.history = [];
    S.modelsFocus = null;
    actions['dl-open-model']({ dataset: { record: 'A' } });
    assert.equal(S.modelsFocus, null, 'a legacy record names no library');
    // With the row in the backend's own history it is this library's row, and it opens.
    S.history = [old];
    S.modelsFocus = null;
    actions['dl-open-model']({ dataset: { record: 'A' } });
    assert.equal(S.modelsFocus, main.id);
  } finally {
    globalThis.window = saved;
  }
});

test('several matching downloads are listed, none is bound', async () => {
  reset();
  const a = task({ plan: { ...task().plan, smart_source_commit: 'a'.repeat(40) } });
  const b = task({ task_id: 'task-8', plan: { ...task().plan, smart_source_commit: 'b'.repeat(40) } });
  const other = task({ task_id: 'task-9', library_root: 'E:\\Other', plan: { ...task().plan, smart_source_commit: 'c'.repeat(40) } });
  S.current = { repo: a.repo, file: a.plan.file, engine: a.engine };
  answers.task_active = { library_root: a.library_root, tasks: [a, b, other] };
  await resumeRun();
  assert.equal(S.run, null, 'no task is picked when several match');
  assert.deepEqual(S.ambiguousTasks, ['task-7', 'task-8'], 'the tasks of this library that match, and no other');
  // One of them ends: the remaining one is the page's run again.
  answers.task_active = { library_root: a.library_root, tasks: [b, other] };
  await resumeRun();
  assert.equal(S.run?.task_id, 'task-8');
  assert.deepEqual(S.ambiguousTasks, []);
  // Two tasks of two libraries never make this selection ambiguous.
  answers.task_active = { library_root: a.library_root, tasks: [a, other] };
  await resumeRun();
  assert.equal(S.run?.task_id, 'task-7');
  assert.deepEqual(S.ambiguousTasks, []);
});

test('a task of the library on screen is bound however its root is spelled (R3)', async () => {
  const before = S.settings;
  try {
    // One library stored through a junction. The page sends the resolved folder with its plan (`S.settings.library_root`),
    // `task_active` answers the stored spelling, and the settings card shows the resolved one again: three spellings of
    // one folder, and the running download must stay on the page.
    const settings = {
      library_root: 'D:\\real\\Plinth',
      library_roots_info: [{ path: 'D:\\alias\\Plinth', resolved: 'D:\\real\\Plinth', active: true }],
    };
    for (const root of ['D:\\real\\Plinth', 'D:\\REAL\\PLINTH', 'D:\\real\\Plinth\\', 'D:/real/Plinth', 'D:\\alias\\Plinth']) {
      reset();
      S.settings = settings;
      S.current = { repo: 'o/r', file: 'f.gguf', engine: 'llama_cpp' };
      const mine = task({ library_root: root, plan: { ...task().plan, library_root: root }, library_root_resolved: 'D:\\real\\Plinth' });
      answers.task_active = { library_root: 'D:\\alias\\Plinth', library_root_resolved: 'D:\\real\\Plinth', tasks: [mine] };
      await resumeRun();
      assert.equal(S.run?.task_id, 'task-7', `${root} is this library`);
      // The next snapshot keeps it too: the run is not dropped by the same comparison.
      await syncDownloads();
      assert.equal(S.run?.task_id, 'task-7', `${root} survives a snapshot`);
    }
    // A task of another library is never this page's, whatever that library is called.
    reset();
    S.settings = settings;
    S.current = { repo: 'o/r', file: 'f.gguf', engine: 'llama_cpp' };
    const theirs = task({ task_id: 'task-9', library_root: 'E:\\Other', library_root_resolved: 'E:\\Other', plan: { ...task().plan, library_root: 'E:\\Other' } });
    answers.task_active = { library_root: 'D:\\alias\\Plinth', library_root_resolved: 'D:\\real\\Plinth', tasks: [theirs] };
    await resumeRun();
    assert.equal(S.run, null, 'another library never binds');
    // A task whose root nothing can resolve is not this library either (no guessing).
    reset();
    S.settings = settings;
    S.current = { repo: 'o/r', file: 'f.gguf', engine: 'llama_cpp' };
    const unknown = task({ task_id: 'task-8', library_root: 'F:\\Gone', library_root_resolved: null, plan: { ...task().plan, library_root: 'F:\\Gone' } });
    answers.task_active = { library_root: 'D:\\alias\\Plinth', library_root_resolved: 'D:\\real\\Plinth', tasks: [unknown] };
    await resumeRun();
    assert.equal(S.run, null, 'a root nothing resolves is not this library');
  } finally {
    S.settings = before;
  }
});

test('a library switch in flight never binds a task of the library that is not on screen (R3)', async () => {
  const before = S.settings;
  try {
    const theirs = (root) => task({ task_id: 'task-9', library_root: root, library_root_resolved: root, plan: { ...task().plan, library_root: root } });
    const page = (root) => ({ library_root: root, library_roots_info: [{ path: root, resolved: root, active: true }] });
    // The answer is newer than the settings the page still shows: the task is the old library's.
    reset();
    S.settings = page('E:\\Other');
    S.current = { repo: 'o/r', file: 'f.gguf', engine: 'llama_cpp' };
    answers.task_active = { library_root: 'D:\\Plinth', library_root_resolved: 'D:\\Plinth', tasks: [theirs('D:\\Plinth')] };
    await resumeRun();
    assert.equal(S.run, null, 'a task of the library the page no longer shows is not bound');
    // The answer is older than the settings the page already shows: the task belongs to a library this page has not
    // answered for yet.
    reset();
    S.settings = page('D:\\Plinth');
    S.current = { repo: 'o/r', file: 'f.gguf', engine: 'llama_cpp' };
    answers.task_active = { library_root: 'E:\\Other', library_root_resolved: 'E:\\Other', tasks: [theirs('E:\\Other')] };
    await resumeRun();
    assert.equal(S.run, null, 'a task of a library the page never answered for is not bound');
    // Both settled on the new library: it is bound again.
    reset();
    S.settings = page('E:\\Other');
    S.current = { repo: 'o/r', file: 'f.gguf', engine: 'llama_cpp' };
    answers.task_active = { library_root: 'E:\\Other', library_root_resolved: 'E:\\Other', tasks: [theirs('E:\\Other')] };
    await resumeRun();
    assert.equal(S.run?.task_id, 'task-9');
    // No library is known at all (settings not read yet, none chosen): nothing is bound rather than anything.
    reset();
    S.settings = null;
    S.current = { repo: 'o/r', file: 'f.gguf', engine: 'llama_cpp' };
    answers.task_active = { library_root: null, library_root_resolved: null, tasks: [theirs('E:\\Other')] };
    await resumeRun();
    assert.equal(S.run, null, 'with no library to compare, no task is this page\'s');
  } finally {
    S.settings = before;
  }
});
