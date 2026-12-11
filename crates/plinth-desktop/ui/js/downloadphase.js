// What a download is doing right now (issue #228): the phase the backend reported, the bytes, the speed and the ETA.
//
// The backend names its phase in every `task://progress` event (`phase`): queued (waiting for a slot), connecting
// (reaching the source), downloading, verifying (size and SHA-256), importing (moving the checked file into the store),
// retrying (the endpoint that failed is being replaced), paused. The prepare layer adds `engine` while the engine build
// is fetched, and a run that ended carries its own end (done, failed, cancelled) on the run. Nothing here invents a
// phase the backend did not send: a step without one reads as `downloading`, which is what older backends meant.
//
// Speed and ETA are samples, not states. The downloader reports a rate on every progress tick (250 ms in the real
// one), and 0 in the phases in between. This module keeps the last measured sample in view for a short window, so a
// repaint between two ticks does not flicker the number away, and says `calculating` until a sample exists. A step whose
// bytes have not moved for longer than STALL_MS reads as stalled, and then the numbers stand down to an explicit "—".
// No DOM and no catalogs here, so tools/test-download-phase.mjs can pin it without a webview.

/** The last measured speed stays on screen this long: two ticks of the real downloader are 250 ms apart. */
export const SPEED_WINDOW_MS = 3000;
/** No byte moved for this long while the step says it is running: the transfer reads as stalled, not as 0 B/s. */
export const STALL_MS = 8000;

/** The phase names the backend uses, and the old ones that mean the same (a `starting` event of an older build). */
const NAMED = {
  queued: 'queued',
  starting: 'connecting',
  connecting: 'connecting',
  downloading: 'downloading',
  verifying: 'verifying',
  importing: 'importing',
  retrying: 'retrying',
  paused: 'paused',
  engine: 'engine',
};
/** The phases in which bytes are expected to flow and the runtime reports a rate (a speed can be measured). The
 *  engine build reports bytes but no rate of its own, so its numbers stay an explicit "—" rather than a guess. */
const MOVING = new Set(['downloading', 'retrying']);

/**
 * The phase of the run's download step. `preparing` is the stretch before the step is reached (the check, or the plan
 * read), and the end states are the run's own: failed (with the coded reason on `run.error`), cancelled, done. The task
 * itself is the source of this: without a `task_id` there is nothing to show.
 */
export function phaseOf(run) {
  if (!run?.task_id) return '';
  const dl = run.steps?.download || {};
  if (run.error || dl.state === 'error') return 'failed';
  if (run.cancelled || dl.state === 'cancelled') return 'cancelled';
  if (run.finished || dl.state === 'done' || dl.state === 'skipped') return 'done';
  if (dl.state === 'paused') return 'paused';
  if (!dl.state || dl.state === 'todo') return 'preparing';
  return NAMED[dl.phase] || 'downloading';
}

/** Bytes and bytes per second, plain (the units are the ones the rest of the UI uses, so numbers compare). */
export const fmtBytes = (n) => {
  const v = Math.max(0, Number(n) || 0);
  return v >= 1e9 ? `${(v / 1e9).toFixed(v < 10e9 ? 2 : 1)} GB` : v >= 1e6 ? `${(v / 1e6).toFixed(1)} MB` : `${Math.round(v / 1e3)} kB`;
};
export const fmtBps = (bps) => {
  const v = Math.max(0, Number(bps) || 0);
  return v >= 1e9 ? `${(v / 1e9).toFixed(1)} GB/s` : v >= 1e6 ? `${(v / 1e6).toFixed(1)} MB/s` : `${Math.round(v / 1e3)} kB/s`;
};

/**
 * One download step as the prepare page and the top bar show it. `step` is what the store holds: `state` (running,
 * paused, done, error, todo), `phase`, bytes_done / bytes_total (total 0 or absent = not known), pct, rate_bps,
 * rate_ts / bytes_ts (when the speed and the bytes last moved, see `foldProgress` in store.js), eta_s, retry.
 *
 * The answer never depends on a catalog: `speed.state` and `eta.state` are `ok` (with a number), `calculating`
 * (no sample yet), `stalled` (bytes stopped moving), `unknown` (the total is missing, so an ETA has no meaning) or
 * `idle` ("—": paused, verifying, finished). The caller words them.
 */
export function transferView(step, now = Date.now()) {
  const s = step || {};
  const done = Math.max(0, Number(s.bytes_done) || 0);
  const total = Math.max(0, Number(s.bytes_total) || 0);
  const hasTotal = total > 0;
  const phase = NAMED[s.phase] || s.phase || 'downloading';
  const running = (s.state || '') === 'running';
  const moving = running && MOVING.has(phase);
  const rate = Number(s.rate_bps) || 0;
  const rateTs = Number(s.rate_ts) || 0;
  const bytesTs = Number(s.bytes_ts) || 0;
  const n = Number(now) || Date.now();
  // The last measured sample is the speed now only inside the window; before the first one there is nothing to show yet.
  const fresh = moving && rate > 0 && rateTs > 0 && n - rateTs <= SPEED_WINDOW_MS;
  const stalled = moving && done > 0 && bytesTs > 0 && n - bytesTs > STALL_MS;
  const speedState = !moving || stalled ? 'idle' : rate > 0 ? (fresh ? 'ok' : 'idle') : rateTs > 0 ? 'idle' : 'calculating';
  // A percent can be reported without a total (the engine build is measured as a share of the download step): the bar
  // follows the percent, the bytes line only follows a total.
  const rawPct = s.pct != null && Number.isFinite(Number(s.pct)) ? Number(s.pct) : null;
  const pct = hasTotal
    ? Math.max(0, Math.min(1, Number(rawPct != null ? rawPct : done / total) || 0))
    : rawPct == null ? null : Math.max(0, Math.min(1, rawPct));
  const etaS = Number(s.eta_s);
  const etaState = !moving
    ? 'idle'
    : stalled
      ? 'stalled'
      : !hasTotal
        ? 'unknown'
        : speedState === 'calculating'
          ? 'calculating'
          : speedState === 'ok' && Number.isFinite(etaS) && etaS > 0
            ? 'ok'
            : 'idle';
  return {
    phase,
    running,
    done,
    total,
    hasTotal,
    pct,
    percent: pct == null ? null : Math.round(pct * 100),
    speed: { state: stalled ? 'stalled' : speedState, bps: speedState === 'ok' ? rate : null },
    eta: { state: etaState, seconds: etaState === 'ok' ? etaS : null },
    stalled,
  };
}
