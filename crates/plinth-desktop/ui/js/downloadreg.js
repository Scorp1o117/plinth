// Compatibility reader and fallback for backends without per-library history.
const KEY = 'plinth.downloads.recent';
/** How many ended records are kept: the page's recent list, newest first. */
export const RECENT_MAX = 200;

const noStore = { getItem: () => null, setItem: () => {}, removeItem: () => {} };

/** The window's storage, or a throw-away one where there is none (a node test, a hardened window). */
export function storageOf(win = typeof window === 'undefined' ? null : window) {
  try {
    return win?.localStorage || noStore;
  } catch {
    return noStore; // storage disabled by the profile: the page still shows the run that is going
  }
}

const downloadStep = (run) => run?.steps?.download || {};

/** The bytes a step really reported, never an estimate from a percent. */
const bytes = (n) => {
  const v = Number(n);
  return Number.isFinite(v) && v > 0 ? v : 0;
};

/**
 * How a prepare run ended, in the words the downloads page groups by (see the row states of the breakdown of #235):
 * `done`, `cancelled`, `failed` (the download link itself), or `startup_failed` (the files arrived and verified, and the
 * engine refused to start them). A run that has not ended has no outcome.
 */
export function outcomeOf(run) {
  if (!run?.task_id) return null;
  const dl = downloadStep(run);
  if (run.cancelled || dl.state === 'cancelled') return 'cancelled';
  if (run.error || dl.state === 'error') {
    // The start-up phases: the download step is finished (done, skipped or ready) and the failure came later, from
    // conversion or launch. A download-only run never starts an engine, so its failure is always the download's.
    const started = ['done', 'skipped', 'ready'].includes(dl.state) || ['convert', 'launch'].includes(run.error?.step);
    const starting = run.mode === 'prepare_and_start' || run.mode === 'pack_only';
    return started && starting ? 'startup_failed' : 'failed';
  }
  if (run.finished || (run.mode !== 'prepare_and_start' && ['done', 'skipped'].includes(dl.state))) return 'done';
  return null;
}

/** Whether a run has ended: the one test `recordOf` uses (it is also `runActive`'s opposite, kept local to avoid a cycle). */
export const ended = (run) => !!outcomeOf(run);

/**
 * One ended run as the record the downloads page keeps. `null` while the run is still going (or was never a backend
 * task). The coded error is stored as it came ({ code, params }) and worded when it is drawn, so the record is not tied
 * to the language it was made in.
 */
export function recordOf(run, now = Date.now()) {
  const outcome = outcomeOf(run);
  if (!outcome) return null;
  const dl = downloadStep(run);
  const plan = run.plan || {};
  const repo = plan.repo || '';
  const done = bytes(dl.bytes_done);
  const total = bytes(dl.bytes_total);
  return {
    id: String(run.task_id),
    repo,
    file: plan.file || dl.file || '',
    ...(!plan.revision && plan.smart_source_commit ? { smart_source_commit: plan.smart_source_commit } : {}),
    ...(plan.revision ? { revision: plan.revision } : {}),
    ...((plan.source_locked || plan.source_explicit || plan.revision) && plan.source_authority
      ? { authority: plan.source_authority } : {}),
    engine: plan.engine || run.engine || '',
    name: plan.name || (repo ? repo.split('/').pop() : '') || plan.file || dl.file || '',
    mode: run.mode || 'download_only',
    outcome,
    ended_ms: Number(now) || Date.now(),
    started_ms: Number(run.started) || 0,
    bytes_done: done,
    bytes_total: total,
    pct: total > 0 ? Math.min(1, done / total) : dl.pct == null ? null : Math.max(0, Math.min(1, Number(dl.pct) || 0)),
    phase: dl.phase || '',
    endpoint: dl.endpoint || '',
    source: dl.source || plan.source_authority || '',
    error: run.error ? { code: run.error.code || '', params: run.error.params || {}, step: run.error.step || '' } : null,
  };
}

/** The same record, kept once: a record that ends twice (a cancelled run whose error arrived later) reads as its last ending. */
export function foldRecords(list, rec) {
  if (!rec?.id) return Array.isArray(list) ? list : [];
  const rest = (Array.isArray(list) ? list : []).filter((r) => r && r.id !== rec.id);
  return [rec, ...rest].sort((a, b) => (Number(b.ended_ms) || 0) - (Number(a.ended_ms) || 0)).slice(0, RECENT_MAX);
}

/** The kept records, oldest storage damage treated as "no records" (a page must still open). */
export function loadRecords(storage = storageOf()) {
  try {
    const raw = storage.getItem(KEY);
    if (!raw) return [];
    const list = JSON.parse(raw);
    return Array.isArray(list) ? list.filter((r) => r && typeof r === 'object' && r.id) : [];
  } catch {
    return [];
  }
}

/**
 * Stamps the records of a build that had no per-library history with the library the backend vouches for: a record
 * whose task id is in the history `task_active` answered for the library on screen is that library's row, and it is
 * written back so the row no longer depends on that history being readable. Nothing is dropped and nothing is guessed:
 * a record nothing vouches for stays exactly as it is, so it keeps being shown with the reason it cannot be opened.
 */
export function upgradeRecords(list, { history = null, root = null, error = false } = {}) {
  const rows = Array.isArray(list) ? list : [];
  if (error || !root || !Array.isArray(history)) return { list: rows, changed: false };
  const vouched = new Set(history.map((r) => r?.id).filter(Boolean));
  let changed = false;
  const out = rows.map((r) => {
    if (!r || typeof r !== 'object' || r.library_root_resolved || !vouched.has(r.id)) return r;
    changed = true;
    return { ...r, library_root: root, library_root_resolved: root };
  });
  return { list: out, changed };
}

export function saveRecords(list, storage = storageOf()) {
  try { storage.setItem(KEY, JSON.stringify((list || []).slice(0, RECENT_MAX).map(r => ({
    ...r, endpoint: '', error: r.error ? {code:r.error.code, step:r.error.step, params:{}} : null,
  })))); } catch { /* a full profile still shows the active run */ }
  return list || [];
}

export function clearRecords(storage = storageOf()) {
  try { storage.removeItem(KEY); } catch { /* nothing to clear */ }
}

/**
 * Records one ended run and returns the kept list. Called once per ending (the store observes `S.run` when it ends);
 * calling it twice with the same task id is harmless, the record is folded.
 */
export function recordRun(run, { storage = storageOf(), now = Date.now() } = {}) {
  const rec = recordOf(run, now);
  if (!rec) return loadRecords(storage);
  return saveRecords(foldRecords(loadRecords(storage), rec), storage);
}

// Explicit revisions own separate local paths. Automatic HF plans share
// main, but their network commit still identifies the requested bytes.
export function sameVersion(a, b) {
  return (a.revision || '') === (b.revision || '') &&
    (!!a.revision || (a.smart_source_commit || '') === (b.smart_source_commit || ''));
}

export function duplicateOf(runs, repo, file, plan) {
  if (!repo || !file) return null;
  for (const r of Array.isArray(runs) ? runs : [runs]) {
    if (!r?.task_id || ended(r)) continue;
    const p = r.plan || {};
    if (p.repo === repo && p.file === file && (!plan ||
      (sameVersion(p, plan) && (p.library_root || r.library_root || '') === (plan.library_root || '')))) return r;
  }
  return null;
}
