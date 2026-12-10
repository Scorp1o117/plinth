// Issue #130: the "downloading" pill in the top bar. A prepare run keeps going in the backend while the page holds only
// S.run, so the pill is drawn from that run: it shows while a run is active, says how far the download is (or just that
// it is downloading before any bytes are reported), and leaves nothing behind once the run ends. The wording keys are
// checked against the real catalogs, the way test-update-badge.mjs does it, so the pill cannot invent a sentence.
// Run: node --test tools/test-download-badge.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const source = readFileSync(path.join(ui, 'js/downloadbadge.js'), 'utf8');
const { downloadBadgeView, runActive } = await import('data:text/javascript;base64,' + Buffer.from(source).toString('base64'));
const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));

/** A run as the page holds it: the check done, the download step in the given state. */
const run = (download, extra = {}) => ({
  task_id: 'task-1',
  plan: { repo: 'o/r', file: 'f.gguf' },
  mode: 'download_only',
  steps: { check: { state: 'done' }, download, convert: { state: 'todo' }, launch: { state: 'todo' } },
  error: null,
  finished: false,
  cancelled: false,
  ...extra,
});

test('nothing to show without an active run', () => {
  for (const r of [null, undefined, {}, { finished: true }, { error: { code: 'x' } }, { cancelled: true }, { steps: {} }])
    assert.equal(downloadBadgeView(r).visible, false, `${JSON.stringify(r)} stays hidden`);
  assert.equal(runActive(null), false);
  assert.equal(runActive({}), false);
  assert.equal(runActive({ task_id: 'task-1' }), true);
  assert.equal(runActive({ task_id: 'task-1', finished: true }), false);
  assert.equal(runActive({ task_id: 'task-1', error: {} }), false);
  assert.equal(runActive({ task_id: 'task-1', cancelled: true }), false);
});

test('before any bytes: the pill says downloading, with no number', () => {
  const v = downloadBadgeView(run({ state: 'running' }));
  assert.equal(v.visible, true);
  assert.equal(v.percent, null);
  assert.equal(v.labelKey, 'app.downloading');
  assert.deepEqual(v.labelParams, {});
  // a finished run's download step never keeps the pill up
  assert.equal(downloadBadgeView(run({ state: 'done', bytes_done: 10, bytes_total: 10 }, { finished: true })).visible, false);
});

test('the percent follows the bytes the backend reported', () => {
  const v = downloadBadgeView(run({ state: 'running', bytes_done: 42e6, bytes_total: 100e6, pct: 0.42 }));
  assert.equal(v.visible, true);
  assert.equal(v.labelKey, 'app.downloading_pct');
  assert.deepEqual(v.labelParams, { pct: 42 });
  // no pct in the event: the bytes are the answer
  assert.deepEqual(downloadBadgeView(run({ state: 'running', bytes_done: 1e6, bytes_total: 4e6 })).labelParams, { pct: 25 });
  // clamped, and never NaN
  assert.deepEqual(downloadBadgeView(run({ state: 'running', pct: 3, bytes_total: 1 })).labelParams, { pct: 100 });
  assert.deepEqual(downloadBadgeView(run({ state: 'running', pct: -1, bytes_total: 1 })).labelParams, { pct: 0 });
});

test('a paused run keeps its entry (the task is still there)', () => {
  const v = downloadBadgeView(run({ state: 'paused', bytes_done: 5e6, bytes_total: 10e6, pct: 0.5 }));
  assert.equal(v.visible, true);
  assert.deepEqual(v.labelParams, { pct: 50 });
  assert.equal(v.state, 'paused');
});

test('both catalogs word the pill', () => {
  for (const v of [downloadBadgeView(run({ state: 'running' })), downloadBadgeView(run({ state: 'running', bytes_done: 1, bytes_total: 2 }))]) {
    for (const cat of [en, zh]) assert.equal(typeof cat[v.labelKey], 'string', `${v.labelKey} exists`);
  }
  assert.equal(en['app.downloading'], 'Downloading');
  assert.equal(zh['app.downloading'], '下载中');
  assert.equal(en['app.downloading_pct'], 'Downloading {pct}%');
  assert.equal(zh['app.downloading_pct'], '下载中 {pct}%');
});
