// The "downloading" pill in the top-right (issue #130) — the prepare run's second face, next to the update badge (#79).
//
// A prepare run keeps downloading in the backend while the page only holds `S.run`. The pill is drawn from that same
// state, so the run is reachable from every page, and it disappears the moment the run ends, fails or is cancelled:
// there is no second status of its own to get out of step. Since #228 the pill carries the speed as well as the
// percent, and words the phase it is in (connecting, waiting for a slot, verifying, retrying, paused), so a top-bar
// entry is not just "some download" after a page switch. The mapping is kept free of DOM writes so
// tools/test-download-badge.mjs can pin it without a webview.

import { phaseOf, transferView, fmtBps } from './downloadphase.js';

/** Whether a run is still going: the same test the prepare screen and the top bar use for `busy`, plus the id of the
 *  task behind it (a run without one is not something the backend has). */
export const runActive = (run) => !!run?.task_id && !run.finished && !run.error && !run.cancelled;

/** The catalog entries of each phase: with a percent first, the bare words when the total is not known yet. The
 *  transfer phases keep "downloading" and add the speed sample, `—` while there is none. */
const LABELS = {
  preparing: ['app.download_preparing_pct', 'app.download_preparing'],
  queued: ['app.download_waiting_slot_pct', 'app.download_waiting_slot'],
  connecting: ['app.download_connecting_pct', 'app.download_connecting'],
  engine: ['app.download_engine_pct', 'app.download_engine'],
  verifying: ['app.download_verifying', 'app.download_verifying_bare'],
  importing: ['app.download_finishing', 'app.download_finishing_bare'],
  retrying: ['app.download_retrying', 'app.download_retrying_bare'],
  paused: ['app.download_paused', 'app.download_paused_bare'],
};

/**
 * What the pill shows for one run (issues #130 and #228). Hidden without an active run (a finished or failed one
 * leaves nothing behind). `percent` is null until the total is known; `speedText` is the last measured sample inside
 * its window, or "—" while there is none — never an empty part. `labelKey`/`labelParams` are the catalog entry the
 * shell words, never a sentence built here.
 */
export function downloadBadgeView(run, now = Date.now()) {
  const out = { visible: false, downloadPct: null, percent: null, speedText: '', labelKey: '', labelParams: {}, state: '', phase: '' };
  if (!runActive(run)) return out;
  const phase = phaseOf(run);
  const v = transferView(run.steps?.download, now);
  const pct = v.percent;
  const speedText = v.speed.state === 'ok' ? fmtBps(v.speed.bps) : '—';
  let labelKey, labelParams = {};
  const pair = LABELS[phase];
  if (pair) {
    labelKey = pct == null ? pair[1] : pair[0];
    if (pct != null) labelParams = { pct };
  } else if (pct != null) {
    labelKey = 'app.downloading_pct_speed';
    labelParams = { pct, speed: speedText };
  } else {
    labelKey = 'app.downloading_speed_nopct';
    labelParams = { speed: speedText };
  }
  return { visible: true, downloadPct: v.pct, percent: pct, speedText, labelKey, labelParams, state: run.steps?.download?.state || '', phase };
}
