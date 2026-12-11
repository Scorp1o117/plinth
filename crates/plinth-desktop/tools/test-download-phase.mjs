// Issue #228: the download phase, the speed/ETA formatter and the sample window.
//
// The mapping is imported from the real modules (no copy), so a change in the UI's download block breaks this test
// rather than drifting away from it. Run: node --test tools/test-download-phase.mjs
import assert from 'node:assert/strict';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const js = path.join(here, '..', 'ui', 'js');
const url = (f) => pathToFileURL(path.join(js, f)).href;
const { phaseOf, transferView, fmtBytes, fmtBps, SPEED_WINDOW_MS, STALL_MS } = await import(url('downloadphase.js'));
const { downloadBadgeView } = await import(url('downloadbadge.js'));

/** A run as the store holds it after the backend's events: the download step in the given shape. */
const run = (dl, extra = {}) => ({
  task_id: 'task-1',
  plan: { repo: 'o/r', file: 'f.gguf', engine: 'llama_cpp', source_plan: [{ kind: 'huggingface', endpoint: 'https://hf-mirror.com' }] },
  mode: 'download_only',
  steps: { check: { state: 'done' }, download: dl, convert: { state: 'todo' }, launch: { state: 'todo' } },
  error: null,
  finished: false,
  cancelled: false,
  ...extra,
});
const T0 = 1700000000000;

test('the phase is the one the backend reported, and the ends are the run\'s own', () => {
  assert.equal(phaseOf(null), '');
  assert.equal(phaseOf({ task_id: 't' }), 'preparing');
  assert.equal(phaseOf(run({ state: 'todo' })), 'preparing');
  for (const [phase, want] of [
    ['queued', 'queued'], ['connecting', 'connecting'], ['starting', 'connecting'], ['downloading', 'downloading'],
    ['verifying', 'verifying'], ['importing', 'importing'], ['retrying', 'retrying'], ['paused', 'paused'], ['engine', 'engine'],
  ]) assert.equal(phaseOf(run({ state: 'running', phase })), want, phase);
  // a step without a phase (an older backend) reads as downloading, never as an invented one
  assert.equal(phaseOf(run({ state: 'running' })), 'downloading');
  assert.equal(phaseOf(run({ state: 'paused' })), 'paused');
  assert.equal(phaseOf(run({ state: 'done' })), 'done');
  assert.equal(phaseOf(run({ state: 'error' })), 'failed');
  assert.equal(phaseOf(run({ state: 'cancelled' })), 'cancelled');
  assert.equal(phaseOf(run({ state: 'running' }, { finished: true })), 'done');
  assert.equal(phaseOf(run({ state: 'running' }, { cancelled: true })), 'cancelled');
  assert.equal(phaseOf(run({ state: 'running' }, { error: { code: 'all_endpoints_failed' } })), 'failed');
});

test('a known total: percent, speed and ETA from a fresh sample', () => {
  const v = transferView({ state: 'running', phase: 'downloading', bytes_done: 42e6, bytes_total: 100e6, rate_bps: 12e6, eta_s: 4.8, rate_ts: T0 - 500, bytes_ts: T0 - 300 }, T0);
  assert.equal(v.hasTotal, true);
  assert.equal(v.percent, 42);
  assert.equal(v.pct, 0.42);
  assert.equal(v.speed.state, 'ok');
  assert.equal(v.speed.bps, 12e6);
  assert.equal(v.eta.state, 'ok');
  assert.equal(v.eta.seconds, 4.8);
  assert.equal(v.stalled, false);
});

test('an unknown total: the downloaded amount only, no percent, no ETA', () => {
  for (const step of [
    { state: 'running', phase: 'downloading', bytes_done: 42e6, rate_bps: 12e6, rate_ts: T0 },
    { state: 'running', phase: 'downloading', bytes_done: 42e6, bytes_total: 0, rate_bps: 12e6, rate_ts: T0 },
  ]) {
    const v = transferView(step, T0);
    assert.equal(v.hasTotal, false);
    assert.equal(v.percent, null);
    assert.equal(v.done, 42e6);
    assert.equal(v.speed.state, 'ok');
    assert.equal(v.eta.state, 'unknown', 'an ETA without a total is a guess, so none is shown');
  }
  assert.equal(fmtBytes(42e6), '42.0 MB');
});

test('no sample yet: speed and ETA say calculating, never nothing', () => {
  for (const step of [
    { state: 'running', phase: 'downloading' },
    { state: 'running', phase: 'downloading', bytes_done: 0, bytes_total: 0, rate_bps: 0 },
  ]) {
    const v = transferView(step, T0);
    assert.equal(v.speed.state, 'calculating', JSON.stringify(step));
    assert.equal(v.eta.state, 'unknown', 'no total, no ETA');
  }
  // a total but no sample yet: the ETA says it is being measured, not a number
  const noSample = transferView({ state: 'running', phase: 'downloading', bytes_done: 0, bytes_total: 100 }, T0);
  assert.equal(noSample.speed.state, 'calculating');
  assert.equal(noSample.eta.state, 'calculating');
  // a phase that is not transferring says nothing rather than "calculating" (its numbers are an explicit "—")
  for (const phase of ['connecting', 'queued']) {
    const v = transferView({ state: 'running', phase, bytes_total: 100 }, T0);
    assert.equal(v.speed.state, 'idle', phase);
    assert.equal(v.eta.state, 'idle', phase);
  }
});

test('the last sample survives a tick between samples, and ages out after the window', () => {
  const step = { state: 'running', phase: 'downloading', bytes_done: 50e6, bytes_total: 100e6, rate_bps: 10e6, eta_s: 5, rate_ts: T0, bytes_ts: T0 };
  // a repaint 200 ms later, with no new event: the same speed and ETA stay up (no flicker to an empty block)
  assert.equal(transferView(step, T0 + 200).speed.state, 'ok');
  // still inside the window
  assert.equal(transferView(step, T0 + SPEED_WINDOW_MS).speed.state, 'ok');
  // past the window with no byte moving: it reads as stalled, and the numbers stand down
  const stale = transferView(step, T0 + STALL_MS + 1000);
  assert.equal(stale.speed.state, 'stalled');
  assert.equal(stale.speed.bps, null);
  assert.equal(stale.eta.state, 'stalled');
  assert.equal(stale.stalled, true);
  // past the window but bytes did move since (a stalled speed meter, e.g. the runtime's sample is old): "—", not a guess
  const aged = transferView({ ...step, bytes_ts: T0 + STALL_MS + 500 }, T0 + STALL_MS + 1000);
  assert.equal(aged.speed.state, 'idle');
  assert.equal(aged.stalled, false);
});

test('phases that do not transfer show an explicit "—", not a stale speed', () => {
  for (const phase of ['verifying', 'importing', 'paused', 'queued', 'connecting', 'engine']) {
    const v = transferView({ state: 'running', phase, bytes_done: 100e6, bytes_total: 100e6, rate_bps: 9e6, rate_ts: T0, eta_s: 1 }, T0);
    assert.equal(v.speed.state, 'idle', phase);
    assert.equal(v.speed.bps, null, phase);
    assert.equal(v.eta.state, 'idle', phase);
  }
  // paused keeps its amounts and its bar, so the progress is still readable
  const paused = transferView({ state: 'paused', phase: 'paused', bytes_done: 40e6, bytes_total: 100e6, pct: 0.4 }, T0);
  assert.equal(paused.percent, 40);
});

test('the formatters keep their units and never print NaN', () => {
  assert.equal(fmtBytes(0), '0 kB');
  assert.equal(fmtBytes(1500), '2 kB');
  assert.equal(fmtBytes(42e6), '42.0 MB');
  assert.equal(fmtBytes(1.25e9), '1.25 GB');
  assert.equal(fmtBytes(12.5e9), '12.5 GB');
  assert.equal(fmtBytes(NaN), '0 kB');
  assert.equal(fmtBps(0), '0 kB/s');
  assert.equal(fmtBps(250e3), '250 kB/s');
  assert.equal(fmtBps(12.4e6), '12.4 MB/s');
  assert.equal(fmtBps(1.5e9), '1.5 GB/s');
  assert.equal(fmtBps(null), '0 kB/s');
});

test('the top bar carries the phase and the speed beside the percent', () => {
  const badge = (dl, now = T0, extra = {}) => downloadBadgeView(run(dl, extra), now);
  // first tick: percent and an explicit "—" for the speed, never an empty segment
  const first = badge({ state: 'running', phase: 'downloading', bytes_done: 1e6, bytes_total: 10e6, pct: 0.1, rate_ts: 0 });
  assert.equal(first.labelKey, 'app.downloading_pct_speed');
  assert.deepEqual(first.labelParams, { pct: 10, speed: '—' });
  // a fresh sample: progress and speed
  const moving = badge({ state: 'running', phase: 'downloading', bytes_done: 4e6, bytes_total: 10e6, rate_bps: 12e6, rate_ts: T0 - 100, bytes_ts: T0 - 100 });
  assert.deepEqual(moving.labelParams, { pct: 40, speed: '12.0 MB/s' });
  // an old sample, still inside the window: the same number (no flicker between ticks)
  assert.deepEqual(badge({ state: 'running', phase: 'downloading', bytes_done: 4e6, bytes_total: 10e6, rate_bps: 12e6, rate_ts: T0 - 100, bytes_ts: T0 - 100 }, T0 + 2000).labelParams.speed, '12.0 MB/s');
  // a phase with its own words
  assert.equal(badge({ state: 'running', phase: 'retrying', retry: { from: 'a', to: 'b', reason: 'HTTP 404' }, bytes_total: 10e6, pct: 0.4 }).labelKey, 'app.download_retrying');
  assert.equal(badge({ state: 'paused', phase: 'paused', bytes_total: 10e6, pct: 0.4 }).labelKey, 'app.download_paused');
  assert.equal(badge({ state: 'running', phase: 'verifying', bytes_total: 10e6, pct: 1 }).labelKey, 'app.download_verifying');
  assert.equal(badge({ state: 'running', phase: 'connecting' }).labelKey, 'app.download_connecting');
  assert.equal(badge({ state: 'running', phase: 'queued' }).labelKey, 'app.download_waiting_slot');
  assert.equal(badge({ state: 'running', phase: 'engine', pct: 0.03 }).labelKey, 'app.download_engine_pct');
  assert.equal(badge({ state: 'running', phase: 'engine' }).labelKey, 'app.download_engine');
  // without a total, the percent-less wording (a still-visible speed)
  const noTotal = badge({ state: 'running', phase: 'downloading', bytes_done: 4e6, rate_bps: 8e6, rate_ts: T0 });
  assert.equal(noTotal.labelKey, 'app.downloading_speed_nopct');
  assert.deepEqual(noTotal.labelParams, { speed: '8.0 MB/s' });
  // ended runs leave nothing behind
  for (const r of [run({ state: 'running' }, { finished: true }), run({ state: 'error' }, { error: { code: 'all_endpoints_failed' } }), run({ state: 'running' }, { cancelled: true }), null])
    assert.equal(downloadBadgeView(r, T0).visible, false);
});
