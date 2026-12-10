// The Studio's view of a found build's start-up test (issue #55): while the test runs the row shows an honest busy state
// with elapsed time (a step list once the backend has reported steps), and the finish is the command's own result, not a
// guess. The mapping is pure (ui/js/foundtest.js); this pins it without a browser.
// Run: node --test tools/test-found-test.mjs
import assert from 'node:assert/strict';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { foundTestView } from '../ui/js/foundtest.js';

const here = path.dirname(fileURLToPath(import.meta.url));
const started = 1_800_000_000_000;

test('nothing asked yet is idle, with no progress and no result', () => {
  assert.equal(foundTestView(null, started).state, 'idle');
  assert.equal(foundTestView({}, started).state, 'idle');
});

test('a running test is indeterminate before the first step and counts the seconds it has taken', () => {
  const v = foundTestView({ root: 'C:\engines\b1', state: 'running', stage: 'import', started, steps: [] }, started + 42_900);
  assert.equal(v.state, 'running');
  assert.equal(v.busy, true);
  assert.equal(v.determinate, false, 'no stages reported yet: the bar is indeterminate');
  assert.equal(v.stage, 'import');
  assert.equal(v.elapsed_s, 42);
});

test('reported stages make a determinate step list and keep their order', () => {
  const steps = [{ name: 'version', ok: true }, { name: 'start', ok: true }];
  const v = foundTestView({ root: 'C:\engines\b1', state: 'running', stage: 'test', started, steps }, started + 61_000);
  assert.equal(v.determinate, true);
  assert.deepEqual(v.steps.map((s) => s.name), ['version', 'start']);
  assert.equal(v.elapsed_s, 61);
  assert.equal(v.stage, 'test');
});

test('a passed command is a pass, with the smoke steps and no error', () => {
  const result = { ok: true, smoke: { passed: true, steps: [{ name: 'version', ok: true }, { name: 'ready', ok: true }] } };
  const v = foundTestView({ root: 'C:\engines\b1', state: 'done', started, ended: started + 12_400, result }, started + 20_000);
  assert.equal(v.state, 'passed');
  assert.equal(v.busy, false);
  assert.equal(v.ok, true);
  assert.equal(v.elapsed_s, 12, 'the finish time is used once the test is over');
  assert.equal(v.smoke.steps.length, 2);
  assert.equal(v.error, null);
});

test('a failed start-up test keeps the engine error for the same row', () => {
  const result = { ok: false, smoke: { passed: false, steps: [{ name: 'version', ok: false }], failure: 'llama-server did not run' } };
  const v = foundTestView({ root: 'C:\engines\b1', state: 'done', started, ended: started + 3_000, result }, started + 5_000);
  assert.equal(v.state, 'failed');
  assert.equal(v.ok, false);
  assert.equal(v.smoke.passed, false);
  assert.match(v.smoke.failure, /did not run/);
});

test('a passed smoke test whose activation failed is still a failure, and its error is shown', () => {
  const result = { ok: false, smoke: { passed: true, steps: [{ name: 'version', ok: true }] }, error: 'active.json was not written' };
  const v = foundTestView({ root: 'C:\engines\b1', state: 'done', started, ended: started + 4_000, result }, started);
  assert.equal(v.state, 'failed');
  assert.equal(v.ok, false);
  assert.equal(v.error, 'active.json was not written');
});

test('a command that threw is a failure with that message, even without a smoke report', () => {
  const v = foundTestView({ root: 'C:\engines\b1', state: 'done', started, ended: started + 2_000, error: { code: 'engine_update_needs_stop', params: { model: 'm' } } }, started);
  assert.equal(v.state, 'failed');
  assert.equal(v.smoke, null);
  assert.equal(v.error.code, 'engine_update_needs_stop');
});
