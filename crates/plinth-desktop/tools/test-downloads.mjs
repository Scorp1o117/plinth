// The downloads manager (0.1.9, #235 v1): the persistent top-bar entry, the ended-run registry, the duplicate rule and
// the fact that nothing here invents a total, a task or a resume. The page's own markup needs a webview; the mapping and
// the registry are plain modules, so they are pinned here. Run: node --test tools/test-downloads.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const js = path.join(ui, 'js');
const load = (name) => import(pathToFileURL(path.join(js, name)).href);
const { downloadEntryView, runActive } = await load('downloadbadge.js');
const reg = await load('downloadreg.js');
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));

/** A run as the page holds it: the check done, the download step in the given state. */
const run = (download, extra = {}) => ({
  task_id: 'task-1',
  plan: { repo: 'o/r', file: 'f.gguf', engine: 'llama_cpp', name: 'Model' },
  mode: 'prepare_and_start',
  steps: { check: { state: 'done' }, download, convert: { state: 'todo' }, launch: { state: 'todo' } },
  error: null,
  finished: false,
  cancelled: false,
  started: 1_700_000_000_000,
  ...extra,
});

test('the top-bar entry counts active tasks and only draws a bar from a total the backend reported', () => {
  assert.deepEqual(downloadEntryView([]), { count: 0, state: 'idle', pct: null, percent: null });
  assert.deepEqual(downloadEntryView([null]), { count: 0, state: 'idle', pct: null, percent: null });
  // A percent without a total is not a share of anything: no bar, no invented denominator.
  const noTotal = downloadEntryView([run({ state: 'running', phase: 'downloading', pct: 0.4, rate_bps: 5e6, bytes_done: 4e8, bytes_total: 0 })]);
  assert.equal(noTotal.count, 1);
  assert.equal(noTotal.pct, null, 'a pct without a total draws no aggregate bar');
  const known = downloadEntryView([run({ state: 'running', phase: 'downloading', bytes_done: 5e8, bytes_total: 1e9, rate_bps: 5e6 })]);
  assert.equal(known.count, 1);
  assert.equal(known.pct, 0.5);
  assert.equal(known.percent, 50);
  // Two tasks: the aggregate is over the bytes of the tasks that have a total, not over an assumed one.
  const two = downloadEntryView([
    run({ state: 'running', phase: 'downloading', bytes_done: 1e9, bytes_total: 2e9 }),
    run({ state: 'running', phase: 'downloading', bytes_done: 1e9, bytes_total: 1e9, pct: 1 }, { task_id: 'task-2' }),
  ]);
  assert.equal(two.count, 2);
  assert.equal(two.percent, 67);
  // An ended task is not active: it becomes a recent record instead.
  assert.equal(downloadEntryView([run({ state: 'done' })]).count, 1, 'launch is pending');
  assert.equal(downloadEntryView([run({ state: 'done' }, { finished: true })]).count, 0);
  // Every task paused reads as paused; one moving task makes the entry active again.
  const paused = run({ state: 'paused', phase: 'paused', bytes_done: 5e8, bytes_total: 1e9 });
  assert.equal(downloadEntryView([paused]).state, 'paused');
  assert.equal(downloadEntryView([paused, run({ state: 'running', phase: 'verifying', bytes_done: 1e9, bytes_total: 1e9 }, { task_id: 't2' })]).state, 'active');
});

test('an ended run becomes one record, and its ending is the one the backend reported', () => {
  assert.equal(reg.outcomeOf(null), null);
  assert.equal(reg.outcomeOf(run({ state: 'running', phase: 'downloading', bytes_done: 1, bytes_total: 10 })), null, 'a run still going has no outcome');
  assert.equal(reg.outcomeOf(run({ state: 'done' }, { finished: true })), 'done');
  assert.equal(reg.outcomeOf(run({ state: 'running' }, { cancelled: true })), 'cancelled');
  assert.equal(reg.outcomeOf(run({ state: 'error' }, { error: { code: 'download_failed', step: 'download' } })), 'failed');
  // The files arrived and verified; the engine refused to start them: never worded as a download failure.
  assert.equal(reg.outcomeOf(run({ state: 'done' }, { error: { code: 'engine_start_failed', step: 'launch' } })), 'startup_failed');
  assert.equal(reg.outcomeOf(run({ state: 'done' }, { error: { code: 'x', step: 'convert' } })), 'startup_failed');
  // A download-only run never starts an engine, so a failure there is always the download's.
  assert.equal(reg.outcomeOf(run({ state: 'done' }, { error: { code: 'x', step: 'launch' }, mode: 'download_only' })), 'failed');

  const rec = reg.recordOf(run({ state: 'error', phase: 'downloading', bytes_done: 7e8, bytes_total: 1e9, endpoint: 'https://example.invalid/f.gguf' }, { error: { code: 'download_failed', step: 'download' } }), 1_700_000_500_000);
  assert.equal(rec.outcome, 'failed');
  assert.equal(rec.id, 'task-1');
  assert.equal(rec.file, 'f.gguf');
  assert.equal(rec.repo, 'o/r');
  assert.equal(rec.name, 'Model');
  assert.equal(rec.bytes_total, 1e9);
  assert.equal(rec.pct, 0.7);
  assert.equal(rec.endpoint, 'https://example.invalid/f.gguf');
  assert.deepEqual(rec.error, { code: 'download_failed', params: {}, step: 'download' });
  // A total of zero stays "not known", never "0 bytes of 0".
  const unknown = reg.recordOf(run({ state: 'error' }, { error: { code: 'download_failed' } }));
  assert.equal(unknown.bytes_total, 0);
  assert.equal(unknown.pct, null);
  assert.equal(reg.recordOf(run({ state: 'running' })), null, 'a run still going is not a record');
});

test('the recent registry keeps the newest ending once per task, and clears without touching anything else', () => {
  const a = { id: 'a', ended_ms: 1 };
  const b = { id: 'b', ended_ms: 3 };
  assert.deepEqual(reg.foldRecords([a], b), [b, a], 'newest first');
  assert.deepEqual(reg.foldRecords([a, b], { id: 'a', ended_ms: 5 }), [{ id: 'a', ended_ms: 5 }, b], 'one task keeps one record');
  const many = Array.from({ length: reg.RECENT_MAX + 5 }, (_, i) => ({ id: `t${i}`, ended_ms: i }));
  const capped = reg.foldRecords(many, { id: 'newest', ended_ms: reg.RECENT_MAX + 100 });
  assert.equal(capped.length, reg.RECENT_MAX);
  assert.deepEqual(capped[0], { id: 'newest', ended_ms: reg.RECENT_MAX + 100 }, 'the cap keeps the newest');

  const mem = new Map();
  const storage = { getItem: (k) => (mem.has(k) ? mem.get(k) : null), setItem: (k, v) => mem.set(k, v), removeItem: (k) => mem.delete(k) };
  const list = reg.recordRun(run({ state: 'done' }, { finished: true }), { storage, now: 10 });
  assert.equal(list.length, 1);
  assert.equal(list[0].outcome, 'done');
  assert.equal(reg.loadRecords(storage).length, 1, 'a reload reads the same records back');
  // Recording the same task again replaces the record instead of adding a second row.
  const again = reg.recordRun(run({ state: 'done' }, { finished: true }), { storage, now: 20 });
  assert.equal(again.length, 1);
  assert.equal(again[0].ended_ms, 20);
  assert.equal(reg.recordRun(run({ state: 'running' }), { storage }).length, 1, 'an active run adds nothing');
  reg.clearRecords(storage);
  assert.equal(reg.loadRecords(storage).length, 0);
  // A damaged profile reads as "no records" and never stops the page from opening.
  assert.deepEqual(reg.loadRecords({ getItem: () => '{not json', setItem: () => {}, removeItem: () => {} }), []);
});

test('the duplicate rule: the same model file already downloading is one task, not two', () => {
  const active = run({ state: 'running', phase: 'downloading', bytes_done: 1, bytes_total: 10 });
  assert.equal(reg.duplicateOf([active], 'o/r', 'f.gguf'), active);
  assert.equal(reg.duplicateOf(active, 'o/r', 'f.gguf'), active, 'a single run is also a list');
  assert.equal(reg.duplicateOf([active], 'o/r', 'other.gguf'), null, 'another file is another download');
  assert.equal(reg.duplicateOf([active], 'o/other', 'f.gguf'), null, 'another model is another download');
  assert.equal(reg.duplicateOf([active], '', ''), null, 'no identity, no duplicate');
  assert.equal(reg.duplicateOf([run({ state: 'done' }, { finished: true })], 'o/r', 'f.gguf'), null, 'an ended task is no duplicate');
  assert.equal(reg.runActive ? reg.runActive(active) : true, true);
});

test('the page, the entry and the registry are drawn in both languages, never in literals', () => {
  // Every key the downloads page asks for exists in zh-CN (check-i18n pins both catalogs; this pins the names this
  // module cannot ask at import time, because they are chosen by phase and outcome).
  const page = readFileSync(path.join(js, 'screens/downloads.js'), 'utf8');
  const keys = [...page.matchAll(/t\('([\w.]+)'\)/g)].map((m) => m[1]);
  for (const k of keys) assert.ok(zh[k] !== undefined, `${k} is in the catalog`);
  for (const k of ['downloads.phase_preparing', 'downloads.phase_verifying', 'downloads.outcome_startup_failed', 'downloads.mode_prepare_and_start']) assert.ok(zh[k] !== undefined, `${k} is in the catalog`);
});

test('retry retains the locked authority and revision independently of the serving endpoint', () => {
  const plan = { repo: 'o/r', file: 'a.gguf', revision: 'a'.repeat(40), source_locked: true, source_authority: 'huggingface' };
  const rec = reg.recordOf(run({ state: 'error', source: 'modelscope' }, { plan, error: { step: 'download' } }));
  assert.equal(rec.authority, 'huggingface');
  assert.equal(rec.revision, plan.revision);
  assert.equal(rec.source, 'modelscope');
  assert.equal(reg.recordOf(run({ state: 'error' }, { plan, error: {} })).source, 'huggingface');
});

test('automatic HF retries pin the network without changing the main library key', () => {
  const smart_source_commit = 'd'.repeat(40);
  const rec = reg.recordOf({ task_id: 't', cancelled: true, plan: { repo:'org/model', file:'q.gguf', smart_source_commit } });
  assert.equal(rec.smart_source_commit, smart_source_commit);
  assert.equal(rec.revision, undefined);
});

test('a record of a build without per-library history is stamped only when the backend history vouches for it', () => {
  const old = { id: 'A', repo: 'o/r', file: 'f.gguf', outcome: 'done', ended_ms: 10 };
  const other = { id: 'B', repo: 'o/r', file: 'g.gguf', outcome: 'done', ended_ms: 20 };
  // The backend's own history of the library on screen names the same task: that row is this library's.
  const vouched = reg.upgradeRecords([old, other], { history: [{ id: 'A' }], root: 'D:\\Plinth' });
  assert.equal(vouched.changed, true);
  assert.deepEqual(vouched.list[0], { ...old, library_root: 'D:\\Plinth', library_root_resolved: 'D:\\Plinth' });
  assert.deepEqual(vouched.list[1], other, 'a record nothing vouches for is left exactly as it is');
  // Nothing is dropped: a record without evidence is still a record.
  assert.equal(vouched.list.length, 2);
  // A history the backend could not read vouches for nothing, and a page with no library stamps nothing.
  assert.deepEqual(reg.upgradeRecords([old], { history: [], root: 'D:\\Plinth', error: true }), { list: [old], changed: false });
  assert.deepEqual(reg.upgradeRecords([old], { history: [{ id: 'A' }], root: null }), { list: [old], changed: false });
  assert.deepEqual(reg.upgradeRecords([old], { history: null, root: 'D:\\Plinth' }), { list: [old], changed: false });
  assert.deepEqual(reg.upgradeRecords(null, { history: [], root: 'D:\\Plinth' }), { list: [], changed: false });
  // A record that already names its library is not stamped again.
  const stamped = { ...old, library_root: 'E:\\Other', library_root_resolved: 'E:\\Other' };
  assert.deepEqual(reg.upgradeRecords([stamped], { history: [{ id: 'A' }], root: 'D:\\Plinth' }), { list: [stamped], changed: false });
});
