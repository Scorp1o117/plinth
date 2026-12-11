// Issue #130: the "downloading" pill in the top bar. A prepare run keeps going in the backend while the page holds only
// S.run, so the pill is drawn from that run: it shows while a run is active, says how far the download is (or just that
// it is downloading before any bytes are reported), and leaves nothing behind once the run ends. Issue #228 adds the
// speed and the phase, so the pill after a page switch says what the task is doing, not just that something is.
// The wording keys are checked against the real catalogs, the way test-update-badge.mjs does it, so the pill cannot
// invent a sentence. Run: node --test tools/test-download-badge.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const { downloadBadgeView, runActive } = await import(pathToFileURL(path.join(ui, 'js/downloadbadge.js')).href);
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

test('before any bytes: the pill says downloading, with an explicit "—" for the speed', () => {
  const v = downloadBadgeView(run({ state: 'running', phase: 'downloading' }));
  assert.equal(v.visible, true);
  assert.equal(v.percent, null);
  assert.equal(v.labelKey, 'app.downloading_speed_nopct');
  assert.deepEqual(v.labelParams, { speed: '—' });
  assert.equal(v.phase, 'downloading');
  // a finished run's download step never keeps the pill up
  assert.equal(downloadBadgeView(run({ state: 'done', bytes_done: 10, bytes_total: 10 }, { finished: true })).visible, false);
});

test('the percent and the speed follow the bytes the backend reported', () => {
  const v = downloadBadgeView(run({ state: 'running', phase: 'downloading', bytes_done: 42e6, bytes_total: 100e6, pct: 0.42 }));
  assert.equal(v.visible, true);
  assert.equal(v.labelKey, 'app.downloading_pct_speed');
  assert.deepEqual(v.labelParams, { pct: 42, speed: '—' }, 'no rate sample yet: the percent stands, the speed says so');
  // a measured rate: both numbers, the way the top bar reads after a page switch
  const measured = downloadBadgeView(run({ state: 'running', phase: 'downloading', bytes_done: 42e6, bytes_total: 100e6, rate_bps: 12e6, rate_ts: 1700000000000 }), 1700000000500);
  assert.deepEqual(measured.labelParams, { pct: 42, speed: '12.0 MB/s' });
  assert.equal(measured.speedText, '12.0 MB/s');
  // no pct in the event: the bytes are the answer
  assert.equal(downloadBadgeView(run({ state: 'running', bytes_done: 1e6, bytes_total: 4e6 })).percent, 25);
  // clamped, and never NaN
  assert.equal(downloadBadgeView(run({ state: 'running', pct: 3, bytes_total: 1 })).percent, 100);
  assert.equal(downloadBadgeView(run({ state: 'running', pct: -1, bytes_total: 1 })).percent, 0);
});

test('a paused run keeps its entry (the task is still there)', () => {
  const v = downloadBadgeView(run({ state: 'paused', phase: 'paused', bytes_done: 5e6, bytes_total: 10e6, pct: 0.5 }));
  assert.equal(v.visible, true);
  assert.deepEqual(v.labelParams, { pct: 50 });
  assert.equal(v.labelKey, 'app.download_paused');
  assert.equal(v.state, 'paused');
  assert.equal(v.phase, 'paused');
});

test('a retrying run says so, so a mirror switch is not a silent stall', () => {
  const v = downloadBadgeView(run({ state: 'running', phase: 'retrying', retry: { from: 'a', to: 'b', reason: 'HTTP 404' }, bytes_done: 5e6, bytes_total: 10e6, pct: 0.5 }));
  assert.equal(v.labelKey, 'app.download_retrying');
  assert.deepEqual(v.labelParams, { pct: 50 });
  assert.equal(v.phase, 'retrying');
});

test('both catalogs word every pill the mapping can produce', () => {
  const views = [
    downloadBadgeView(run({ state: 'running', phase: 'preparing' })),
    downloadBadgeView(run({ state: 'running', phase: 'queued' })),
    downloadBadgeView(run({ state: 'running', phase: 'queued', pct: 0.1, bytes_total: 10 })),
    downloadBadgeView(run({ state: 'running', phase: 'connecting' })),
    downloadBadgeView(run({ state: 'running', phase: 'engine', pct: 0.03 })),
    downloadBadgeView(run({ state: 'running', phase: 'downloading' })),
    downloadBadgeView(run({ state: 'running', phase: 'downloading', bytes_done: 1, bytes_total: 2 })),
    downloadBadgeView(run({ state: 'running', phase: 'verifying', pct: 1, bytes_total: 10 })),
    downloadBadgeView(run({ state: 'running', phase: 'importing', pct: 1, bytes_total: 10 })),
    downloadBadgeView(run({ state: 'running', phase: 'retrying', pct: 0.4, bytes_total: 10 })),
    downloadBadgeView(run({ state: 'paused', phase: 'paused', pct: 0.4, bytes_total: 10 })),
  ];
  for (const v of views) {
    assert.equal(v.visible, true, JSON.stringify(v));
    for (const cat of [en, zh]) {
      assert.equal(typeof cat[v.labelKey], 'string', `${v.labelKey} exists`);
      // every parameter the mapping fills is one the template uses, so no sentence is built here
      for (const k of Object.keys(v.labelParams)) assert.ok(cat[v.labelKey].includes(`{${k}}`), `${v.labelKey} uses {${k}}`);
    }
  }
  assert.equal(en['app.downloading'], 'Downloading');
  assert.equal(zh['app.downloading'], '下载中');
  assert.equal(en['app.downloading_pct'], 'Downloading {pct}%');
  assert.equal(zh['app.downloading_pct'], '下载中 {pct}%');
  assert.equal(en['app.downloading_pct_speed'], 'Downloading {pct}% · {speed}');
  assert.equal(zh['app.download_paused'], '已暂停 · {pct}%');
});
