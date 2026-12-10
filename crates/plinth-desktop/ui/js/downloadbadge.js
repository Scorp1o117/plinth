// The "downloading" pill in the top-right (issue #130) — the prepare run's second face, next to the update badge (#79).
//
// A prepare run keeps downloading in the backend while the page only holds `S.run`. The pill is drawn from that same
// state, so the run is reachable from every page, and it disappears the moment the run ends, fails or is cancelled:
// there is no second status of its own to get out of step. The mapping is kept free of DOM writes so
// tools/test-download-badge.mjs can pin it without a webview.

/** Whether a run is still going: the same test the prepare screen and the top bar use for `busy`, plus the id of the
 *  task behind it (a run without one is not something the backend has). */
export const runActive = (run) => !!run?.task_id && !run.finished && !run.error && !run.cancelled;

/**
 * What the pill shows for one run. Hidden without an active run (a finished or failed one leaves nothing behind);
 * `downloadPct` is null until the download step has reported bytes, and the pill says "downloading" without a number
 * then. `labelKey`/`labelParams` are the catalog entry the shell words, never a sentence built here.
 */
export function downloadBadgeView(run) {
  const out = { visible: false, downloadPct: null, percent: null, labelKey: '', labelParams: {}, state: '' };
  if (!runActive(run)) return out;
  const dl = run.steps?.download || {};
  const total = Number(dl.bytes_total) || 0;
  const done = Number(dl.bytes_done) || 0;
  const known = total > 0 ? Math.max(0, Math.min(1, Number(dl.pct ?? done / total) || 0)) : null;
  const percent = known == null ? null : Math.round(known * 100);
  return {
    visible: true,
    downloadPct: known,
    percent,
    // The brace for the check step (and the engine install before the files): the run is going, no bytes yet.
    labelKey: percent == null ? 'app.downloading' : 'app.downloading_pct',
    labelParams: percent == null ? {} : { pct: percent },
    state: dl.state || '',
  };
}
