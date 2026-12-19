// task_active owns live attempts and per-library history. Older windows kept a small local list.
import { partialsBlock } from './prepare.js';
import { spaceRows } from '../prepare-space.js';
import { confirmBig, $, esc, ico, toast, go, later, fmtEta, fmtTime, openDlg, confirmDialog, applyVars, patchBar, patchText, hint, errorBlock, ENGINE_NAME } from '../util.js';
import { flip, revealActions } from '../motion.js';
import { S, setCurrent, liveDownloads, syncDownloads } from '../store.js';
import { api } from '../api.js';
import { phaseOf, transferView, fmtBps, fmtBytes } from '../downloadphase.js';
import { duplicateOf } from '../downloadreg.js';
import { launchNotice } from '../launchcheck.js';
import { clearRecords, loadRecords, saveRecords, upgradeRecords, RECENT_MAX } from '../downloadreg.js';
import { sameLibrary } from '../libroot.js';
import { t, th, ta, raw, msgText } from '../i18n.js';

const el = () => $('[data-view=downloads]');

/** What the page knows besides the state: the duplicate note of a repeated download, and the row to point at. */
const D = { limit: 20, dup: null, highlight: null };

/** The ended task whose row the page must point at, and the sentence that says why (`prepare` calls this when the same
 *  file is asked for twice: no second task is created, the existing row is shown instead — the rule of #235). */
export function jumpToDuplicate(run) {
  const p = run?.plan || {};
  D.dup = { id: String(run?.task_id || ''), name: p.name || String(p.repo || '').split('/').pop() || p.file || '' };
  D.highlight = D.dup.id;
  go('downloads');
  later(() => {
    const row = document.getElementById(`download-${D.highlight}`);
    row?.scrollIntoView({ block: 'center' });
    row?.classList.add('is-highlighted');
    later(() => row?.classList.remove('is-highlighted'), 3200);
  }, 260);
}

/** The phases of a transfer, worded. Same phase names the backend sends (js/downloadphase.js). */
const PHASE = {
  preparing: 'downloads.phase_preparing',
  queued: 'downloads.phase_queued',
  connecting: 'downloads.phase_connecting',
  engine: 'downloads.phase_engine',
  downloading: 'downloads.phase_downloading',
  verifying: 'downloads.phase_verifying',
  importing: 'downloads.phase_importing',
  retrying: 'downloads.phase_retrying',
  paused: 'downloads.phase_paused',
  done: 'downloads.phase_done',
  error: 'downloads.outcome_failed',
};
export const phaseText = (phase) => t(PHASE[phase] || PHASE.downloading);
/** The phase badge beside the task name. */
const PHASE_BADGE = { preparing: 'mist', queued: 'mist', connecting: 'sand', engine: 'sand', downloading: 'sand', verifying: 'lavender', importing: 'lavender', retrying: 'sand', paused: 'mist' };
const PHASE_CLASS = { preparing: 'is-verifying', queued: 'is-paused', connecting: 'is-downloading', engine: 'is-downloading', downloading: 'is-downloading', verifying: 'is-verifying', importing: 'is-verifying', retrying: 'is-downloading', paused: 'is-paused' };

const OUTCOME = {
  interrupted: { badge: 'mist', key: 'downloads.interrupted', tone: 'is-cancelled', icon: 'stop' },
  done: { badge: 'sage', key: 'downloads.outcome_done', tone: 'is-complete', icon: 'success' },
  failed: { badge: 'rose', key: 'downloads.outcome_failed', tone: 'is-failed', icon: 'error' },
  cancelled: { badge: 'mist', key: 'downloads.outcome_cancelled', tone: 'is-cancelled', icon: 'stop' },
  startup_failed: { badge: 'rose', key: 'downloads.outcome_startup_failed', tone: 'is-startup-failed', icon: 'warning' },
};

/** The mode a run was started with, in words. */
const modeText = (mode) => t(mode === 'prepare_and_start' ? 'downloads.mode_prepare_and_start' : mode === 'pack_only' ? 'downloads.mode_pack_only' : 'downloads.mode_download_only');

/** Bytes and percent of a row, only from what was reported: a total of zero is "not known", not "0 GB". */
function amountText(done, total, pct) {
  const d = Number(done) || 0, tot = Number(total) || 0;
  if (tot > 0) return `${fmtBytes(d)} / ${fmtBytes(tot)}`;
  return d > 0 ? fmtBytes(d) : `—`;
}

/** The bar of a row: a percent if there is one, nothing when the total is unknown (never a fake fill). */
function barHtml(pct, label) {
  if (pct == null) return '';
  const p = Math.max(0, Math.min(1, Number(pct) || 0));
  return `<div class="bar download-progress" data-p="${p.toFixed(3)}" role="progressbar" aria-valuenow="${Math.round(p * 100)}" aria-valuemin="0" aria-valuemax="100" aria-label="${label}"><i></i></div>`;
}

/** One live run's row: phase, file, bytes, speed, ETA and the actions that act on this task only. */
function activeView(run) {
  const dl = run.steps?.download || {};
  const v = transferView(dl);
  const phase = phaseOf(run) === 'done' && !run.finished ? 'preparing' : phaseOf(run);
  const name = (run.plan?.name || String(run.plan?.repo || '').split('/').pop() || dl.file || t('downloads.this_download'));
  const source = dl.endpoint ? esc(dl.endpoint) : esc(dl.source === 'modelscope' ? t('prepare.source_modelscope') : t('prepare.source_huggingface'));
  const speed = v.speed.state === 'ok' ? fmtBps(v.speed.bps) : v.speed.state === 'stalled' ? t('downloads.speed_stalled') : v.speed.state === 'calculating' ? t('downloads.speed_calculating') : '—';
  const eta = v.eta.state === 'ok' ? fmtEta(v.eta.seconds) : v.eta.state === 'calculating' ? t('downloads.speed_calculating') : '—';
  const paused = phase === 'paused' || dl.state === 'paused';
  const verifying = phase === 'verifying' || phase === 'importing';
  const file = [run.plan?.quant, dl.file || run.plan?.file].filter(Boolean).join(' · ');
  const note = dl.smart_source ? msgText(dl.smart_source) : null;
  // Changes to context or actions need a redraw; ordinary telemetry does not.
  const shape = JSON.stringify([phase, name, run.mode, file, source, dl.source, paused, verifying, note, !!dl.smart_cross, v.pct != null]);
  return { dl, v, phase, name, source, speed, eta, paused, verifying, file, note, shape };
}

const activeShapes = new WeakMap();

function activeRow(run) {
  const { dl, v, phase, name, source, speed, eta, paused, verifying, file, note } = activeView(run);
  return `<article class="download-row ${PHASE_CLASS[phase] || 'is-downloading'}" id="download-${esc(run.task_id)}" data-download-row="${esc(run.task_id)}">
    <div class="download-row-main">
      <span class="thumb th-${PHASE_BADGE[phase] || 'mist'}">${ico(PHASE_BADGE[phase] === 'lavender' ? 'verify' : paused ? 'pause' : verifying ? 'cache' : 'download')}</span>
      <div class="download-copy">
        <div class="download-titleline"><strong>${esc(name)}</strong><span class="badge ${PHASE_BADGE[phase] || 'mist'} plain">${phaseText(phase)}</span>${run.mode ? `<span class="badge mist plain">${esc(modeText(run.mode))}</span>` : ''}</div>
        <span class="download-file mono">${esc(file)}</span>
        <span class="t-meta">${th('downloads.active_meta', { source: raw(source) })}${dl.source ? ` · ${esc(t(dl.source === 'modelscope' ? 'prepare.source_modelscope' : 'prepare.source_huggingface'))}` : ''}</span>
      </div>
      <div class="download-percent"><strong>${v.percent == null ? '—' : `${v.percent}%`}</strong><span>${esc(amountText(v.done, v.total, v.percent))}</span></div>
    </div>
    <div class="download-progress-block">
      ${barHtml(v.pct, ta('downloads.row_progress', { name }))}
      <div class="download-metrics">
        <span><b>${esc(speed)}</b><small>${t('downloads.metric_speed')}</small></span>
        <span><b>${esc(eta)}</b><small>${t('downloads.metric_eta')}</small></span>
        <span><b>${esc(phaseText(phase))}</b><small>${t('downloads.metric_stage')}</small></span>
      </div>
    </div>
    ${dl.smart_source ? `<div class="download-note-line">${ico('info')}<span>${dl.smart_cross ? `${t('smart_source.cross')} · ` : ''}${esc(note)}</span></div>` : ''}
    ${verifying ? `<div class="download-note-line">${ico('info')}<span>${t('downloads.verifying_note')}</span></div>` : ''}
    <footer class="download-actions">
      <div class="row-action-buttons" role="group" aria-label="${ta('downloads.row_actions', { name })}">
        ${paused ? `<button class="btn btn-primary sm" data-action="dl-resume" data-task="${esc(run.task_id)}">${ico('resume', true)}${t('downloads.resume')}</button>`
    : `<button class="btn btn-pebble sm" data-action="dl-pause" data-task="${esc(run.task_id)}">${ico('pause', true)}${t('downloads.pause')}</button>`}
        <button class="btn btn-outline sm" data-action="dl-cancel" data-task="${esc(run.task_id)}">${t('prepare.cancel_keep_whats_downloaded')}</button>
        <button class="btn btn-ghost sm" data-action="dl-details" data-task="${esc(run.task_id)}">${t('downloads.details')}</button>
      </div>
    </footer>
  </article>`;
}

/** One ended record's row: what happened, why, and the one next step that is real on today's backend. */
function verificationFailed(phase, error) {
  return phase === 'verifying' || ['download_hash_mismatch', 'download_size_mismatch'].includes(error?.code);
}

function recentRow(rec) {
  const o = OUTCOME[rec.outcome] || OUTCOME.failed;
  const name = rec.name || String(rec.repo || '').split('/').pop() || rec.file || t('downloads.this_download');
  const pct = rec.pct == null ? null : rec.pct;
  const failed = rec.outcome === 'failed' || rec.outcome === 'startup_failed';
  const startup = rec.outcome === 'startup_failed';
  const verification = failed && !startup && verificationFailed(rec.phase, rec.error);
  const next = startup ? t('downloads.startup_reason_lead') : verification ? t('downloads.verify_next') : t('downloads.failed_reason_lead');
  const bytes = amountText(rec.bytes_done, rec.bytes_total, pct);
  const kept = verification ? t('downloads.detail_bytes') : rec.outcome === 'done' || startup ? t('downloads.metric_imported') : t('downloads.metric_partial_saved');
  const when = rec.ended_ms ? fmtTime(rec.ended_ms) : '';
  // A finished transfer offers the one next step that is real: its model when the library on screen can be shown to
  // hold that version, else the folder to look in — never a button that only reports a failure. While the library is
  // still being read nothing is known yet, so the row says nothing rather than something untrue.
  const openable = rec.outcome === 'done' || startup;
  const verdict = openable ? historyVerdict(rec) : null;
  const blocked = openable && !verdict.model && !S.libraryIndexing;
  return `<article class="download-row ${o.tone}" id="download-${esc(rec.id)}" data-record-id="${esc(rec.id)}">
    <div class="download-row-main">
      <span class="thumb th-${o.badge === 'rose' ? 'sand' : o.badge}">${ico(o.icon)}</span>
      <div class="download-copy">
        <div class="download-titleline"><strong>${esc(name)}</strong><span class="badge ${o.badge} plain">${verification ? t('downloads.verify_failed') : t(o.key)}</span>${startup ? `<span class="badge sage plain">${t('downloads.outcome_download_finished')}</span>` : ''}</div>
        <span class="download-file mono">${esc([rec.quant, rec.file].filter(Boolean).join(' · '))}</span>
        <span class="t-meta">${th('downloads.recent_meta', { mode: raw(esc(modeText(rec.mode))), time: raw(esc(when)) })}</span>
      </div>
      <div class="download-percent"><strong>${pct == null ? '—' : `${Math.round(pct * 100)}%`}</strong><span>${esc(bytes)}</span></div>
    </div>
    <div class="download-progress-block">
      ${barHtml(pct, ta('downloads.row_progress', { name }))}
      <div class="download-metrics">
        <span><b>${esc(bytes)}</b><small>${kept}</small></span>
        <span><b>${esc(rec.engine ? (ENGINE_NAME[rec.engine] || rec.engine) : '—')}</b><small>${t('downloads.metric_engine')}</small></span>
        <span><b>${esc(startup ? t(o.key) : rec.phase ? phaseText(rec.phase) : t(o.key))}</b><small>${t('downloads.metric_last_stage')}</small></span>
      </div>
    </div>
    ${startup && rec.error?.step === 'launch' ? launchNotice(rec.error, { downloaded: true, button: false })
    : failed ? `<div class="download-reason${startup ? ' startup' : ''}">${ico('warning')}<span><strong>${next}</strong> ${esc(rec.error?.code || '')}</span></div>` : ''}
    ${rec.outcome === 'cancelled' ? `<div class="download-note-line">${ico('info')}<span>${t('downloads.cancelled_note')}</span></div>` : ''}
    ${blocked ? `<div class="download-note-line">${ico('info')}<span>${t(verdict.reason)}</span></div>` : ''}
    <footer class="download-actions">
      <div class="row-action-buttons" role="group" aria-label="${ta('downloads.row_actions', { name })}">
        ${failed && !startup ? `<button class="btn btn-primary sm" data-action="dl-retry" data-record="${esc(rec.id)}">${ico('restart', true)}${t('downloads.retry')}</button>`
     : ['cancelled', 'interrupted'].includes(rec.outcome) ? `<button class="btn btn-primary sm" data-action="dl-retry" data-record="${esc(rec.id)}">${ico('resume', true)}${t('downloads.resume_download')}</button>` : ''}
        ${openable && verdict.model ? `<button class="btn ${startup ? 'btn-primary' : 'btn-outline'} sm" data-action="dl-open-model" data-record="${esc(rec.id)}">${ico('assets', true)}${t('downloads.open_model')}</button>` : ''}
        ${blocked ? `<button class="btn ${startup ? 'btn-primary' : 'btn-outline'} sm" data-action="dl-locate" data-record="${esc(rec.id)}">${ico('folder', true)}${t('downloads.locate_in_folder')}</button>` : ''}
        <button class="btn btn-ghost sm" data-action="dl-details" data-record="${esc(rec.id)}">${t('downloads.details')}</button>
      </div>
    </footer>
  </article>`;
}

function records() {
  // The records of a build without per-library history name no library. The backend's own history of the library on
  // screen vouches for some of them (same task id): those are stamped with the library the backend resolved and
  // written back, so they open like any row of that library. Nothing else is touched and nothing is dropped.
  const kept = loadRecords();
  const { list, changed } = upgradeRecords(kept, { history: S.history, root: S.historyRootResolved, error: S.historyError });
  if (changed) saveRecords(list);
  const legacy = list.filter(r => !r.ended_ms || Date.now() - r.ended_ms <= 30 * 86400000);
  return [...(S.history || []), ...legacy].sort((a,b) => b.ended_ms - a.ended_ms).slice(0, RECENT_MAX);
}

// task_active replaces its history and partials arrays and emits the same event as progress.
const paintedSnapshots = new WeakMap();
const downloadSnapshot = () => [S.history, S.historyError, S.partials, S.historyRoot, S.historyRootResolved];

export function render() {
  const root = el();
  const active = liveDownloads();
  const all = records();
  const recent = all.slice(0, D.limit);
  const count = { downloading: 0, paused: 0, verifying: 0 };
  for (const run of active) {
    const phase = phaseOf(run);
    if (phase === 'paused') count.paused++;
    else if (phase === 'verifying' || phase === 'importing') count.verifying++;
    else count.downloading++;
  }
  const dup = D.dup;
  const html = `
  <div class="page-head">
    <div>
      <div class="page-title-row"><h1 class="t-display" id="h-downloads" tabindex="-1">${t('common.downloads')}</h1>
      ${count.downloading ? `<span class="badge sand plain">${th('downloads.count_downloading', { n: raw(count.downloading) })}</span>` : ''}
      ${count.paused ? `<span class="badge mist plain">${th('downloads.count_paused', { n: raw(count.paused) })}</span>` : ''}
      ${count.verifying ? `<span class="badge lavender plain">${th('downloads.count_verifying', { n: raw(count.verifying) })}</span>` : ''}</div>
      ${S.historyError ? `<p role="alert">${t('downloads.history_error')}</p>` : ''}
      <p class="t-meta">${t('downloads.intro')}${hint('mirror', '?')}</p>
    </div>
  </div>
  <div class="download-facts" aria-label="${ta('downloads.facts_label')}">
    ${[['refresh', 'recover'], ['clock', 'recent'], ['resume', 'resume']].map(([icon, name]) => `<div class="download-fact">${ico(icon)}<div><strong>${t('downloads.fact_' + name + '_title')}</strong><span>${t('downloads.fact_' + name)}</span></div></div>`).join('')}
  </div>
  ${dup ? `<div class="duplicate-note" id="dl-dup-note" role="status">${ico('info')}<span>${th('downloads.duplicate_note', { name: raw(esc(dup.name || '')) })}</span><button class="btn btn-ghost sm" data-action="dl-dup-close">${t('downloads.duplicate_dismiss')}</button></div>` : ''}
  <section class="download-section" aria-labelledby="h-download-active">
    <div class="download-section-head">
      <div><h2 class="t-section" id="h-download-active">${t('downloads.active')}</h2><p class="t-meta">${t('downloads.active_hint')}</p></div>
      ${active.length ? `<span class="badge mist plain">${th('downloads.count_active', { n: raw(active.length) })}</span>` : ''}
    </div>
    ${active.length ? `<div class="download-list">${active.map(activeRow).join('')}</div>`
    : `<div class="empty"><p class="t-item">${t('downloads.no_active')}</p><p class="t-meta">${t('downloads.no_active_hint')}</p><div class="chips"><button class="btn btn-primary sm" data-action="goto" data-to="prepare">${ico('start', true)}${t('common.prepare_and_start')}</button><button class="btn btn-outline sm" data-action="goto" data-to="models/downloaded">${ico('assets', true)}${t('downloads.open_models_page')}</button></div></div>`}
  </section>
  ${partialsBlock()}
  <section class="download-section" aria-labelledby="h-download-recent">
    <div class="download-section-head">
      <div><h2 class="t-section" id="h-download-recent">${t('downloads.recent')}</h2><p class="t-meta">${t('downloads.recent_hint')}</p></div>
      <div class="engine-actions">${recent.length ? `<span class="badge mist plain">${th('downloads.count_recent', { n: raw(recent.length) })}</span><button class="btn btn-ghost sm" data-action="dl-clear-history">${ico('close', true)}${t('downloads.clear_history')}</button>` : ''}</div>
    </div>
    ${recent.length ? `<div class="download-list recent">${recent.map(recentRow).join('')}</div>`
    : `<div class="empty"><p class="t-item">${t('downloads.no_recent')}</p><p class="t-meta">${t('downloads.no_recent_hint', { max: RECENT_MAX })}</p></div>`}
    ${all.length > recent.length ? `<button class="btn btn-outline" data-action="dl-more">${t('downloads.more')}</button>` : ''}
  </section>`;
  // Byte samples must never restart a row entrance. Only a change to the
  // ordered task IDs earns a FLIP, including an active task becoming history.
  const ids = [...active.map(run => run.task_id), ...recent.map(r => r.id)];
  const rows = [...el().querySelectorAll('.download-row')];
  const focused = document.activeElement;
  const rowId = focused?.closest?.('.download-row')?.id;
  const action = focused?.dataset?.action;
  const paint = () => { root.innerHTML = html; applyVars(root); };
  const unchanged = rows.length === ids.length && rows.every((r, i) =>
    r.id === 'download-' + ids[i] && r.hasAttribute('data-download-row') === (i < active.length));
  if (unchanged) paint();
  else flip(root, '.download-row', 'id', paint);
  paintedSnapshots.set(root, downloadSnapshot());
  // Keep a pause/resume or completion entrance alive across byte samples.
  const oldActive = new Map(rows.filter(r => r.hasAttribute('data-download-row')).map(r => [r.id, r]));
  for (const run of active) {
    const row = document.getElementById(`download-${run.task_id}`);
    if (!row) continue;
    activeShapes.set(row, activeView(run).shape);
    const old = oldActive.get(row.id);
    if (old) revealActions(old, row);
  }
  if (rowId && action && document.activeElement === document.body) {
    const buttons = [...(document.getElementById(rowId)?.querySelectorAll('button') || [])];
    const counterpart = { 'dl-pause': 'dl-resume', 'dl-resume': 'dl-pause' }[action];
    const next = buttons.find(b => b.dataset.action === action || b.dataset.action === counterpart)
      || buttons.find(b => b.dataset.action === 'dl-details');
    next?.focus({ preventScroll: true });
  }
  // A row the page was asked to point at (a repeated download) is marked once, on the draw that shows it.
  const row = document.getElementById(`download-${D.highlight}`);
  if (row && !row.classList.contains('is-highlighted')) {
    row.classList.add('is-highlighted');
    later(() => row.classList.remove('is-highlighted'), 3200);
  }
}

function patchActiveProgress(root, active) {
  if (!root || !active.length) return false;
  const painted = paintedSnapshots.get(root);
  if (!painted || downloadSnapshot().some((item, i) => item !== painted[i])) return false;
  const rows = [...root.querySelectorAll('[data-download-row]')];
  if (rows.length !== active.length) return false;
  const patches = active.map((run, i) => {
    const row = rows[i], view = activeView(run);
    if (row.dataset.downloadRow !== String(run.task_id) || activeShapes.get(row) !== view.shape) return null;
    const bar = row.querySelector('.download-progress');
    if ((view.v.pct != null) !== !!bar) return null;
    return { row, bar, view };
  });
  if (patches.some(p => !p)) return false;
  for (const { row, bar, view: { speed, eta, v } } of patches) {
    if (bar) patchBar(bar, v.pct);
    patchText(row.querySelector('.download-percent strong'), v.percent == null ? '—' : `${v.percent}%`);
    patchText(row.querySelector('.download-percent span'), amountText(v.done, v.total, v.percent));
    patchText(row.querySelector('.download-metrics > span:first-child b'), speed);
    patchText(row.querySelector('.download-metrics > span:nth-child(2) b'), eta);
  }
  return true;
}

export function update(what) {
  if (what === 'run' && patchActiveProgress(el(), liveDownloads())) return;
  if (what === 'run' || what === 'refresh' || what === 'library' || what === 'partials') render();
}

/** The row the person acted on: a live task by its id, or an ended record out of the registry. */
function taskOf(btn) {
  const id = btn.dataset.task;
  if (id) {
    const run = liveDownloads().find(r => r.task_id === id);
    return run ? { kind: 'run', run } : null;
  }
  const rec = records().find((r) => r.id === btn.dataset.record);
  return rec ? { kind: 'record', rec } : null;
}

/** The details dialog of one row: what it is, where it came from, and what really happened. */
function detailHtml(row) {
  const live = row.kind === 'run';
  const x = live ? row.run : row.rec;
  const plan = live ? x.plan || {} : {};
  const dl = live ? x.steps?.download || {} : {};
  const outcome = live ? (x.error ? 'error' : undefined) : x.outcome;
  const o = outcome ? OUTCOME[outcome] : null;
  const rows = [
    ['downloads.detail_id', live ? String(x.task_id) : String(x.id)],
    ...(Array.isArray(x.attempts) ? x.attempts.filter(a => a && typeof a === 'object') : []).map(a => ['downloads.attempt', [fmtTime(a.started_ms), t(OUTCOME[a.outcome]?.key || 'downloads.interrupted'), a.code].filter(Boolean).join(' · ')]),
    ['downloads.detail_model', plan.repo || x.repo || ''],
    ['downloads.detail_file', live ? (dl.file || plan.file || '') : x.file || ''],
    ['downloads.detail_engine', live ? ENGINE_NAME[plan.engine] || plan.engine || '' : ENGINE_NAME[x.engine] || x.engine || ''],
    ['downloads.detail_mode', modeText(live ? x.mode : x.mode)],
    ['downloads.detail_state', live ? phaseText(phaseOf(x)) : `${t(x.outcome === 'failed' && verificationFailed(x.phase, x.error) ? 'downloads.verify_failed' : o?.key || 'downloads.outcome_failed')}${x.phase ? ` · ${phaseText(x.phase === 'starting' ? 'connecting' : x.phase)}` : ''}`],
    ['downloads.detail_bytes', amountText(live ? dl.bytes_done : x.bytes_done, live ? dl.bytes_total : x.bytes_total, live ? dl.pct : x.pct)],
    ['downloads.detail_source', (live ? dl.endpoint : x.endpoint) || (live ? dl.source : x.authority || x.source) || ''],
    ['downloads.detail_time', live ? (Number(x.started) ? fmtTime(x.started) : '') : (x.started_ms ? `${fmtTime(x.started_ms)} → ${fmtTime(x.ended_ms)}` : fmtTime(x.ended_ms))],
  ].filter(([, v]) => v !== '' && v != null);
  const error = live ? x.error : x.error;
  return `<div class="in">
    <header class="dm-head"><div class="grow"><h2 class="t-section" id="dd-t">${t('downloads.detail_title')}</h2></div><button class="icon-btn" data-action="dlg-close" data-dlg="dlg-download" aria-label="${ta('common.close')}">${ico('close')}</button></header>
    <div class="kv">${rows.map(([k, v]) => `<div><span class="kv-k">${t(k)}</span><span class="kv-v mono">${esc(v)}</span></div>`).join('')}</div>
    ${error?.step === 'launch' ? launchNotice(error, { downloaded: true, button: false }) : error ? errorBlock(error, {}) : ''}
    <p class="t-meta">${t('downloads.detail_note')}</p>
    <div class="foot"><button class="btn btn-ghost" data-action="dlg-close" data-dlg="dlg-download">${t('common.close')}</button></div>
  </div>`;
}

function drawDetails(row) {
  const dlg = $('#dlg-download');
  if (!dlg) return;
  dlg.innerHTML = detailHtml(row);
  applyVars(dlg);
  openDlg(dlg);
}

/** Selects the model of a row for the prepare page, so a retry continues the same plan (and the partial file it left).
 *  `false` is the record without a model (the caller keeps its old fallback), `null` a model whose save was refused
 *  (setCurrent has worded it and the page already shows the saved one, so the retry must not go on). */
async function selectRowModel(x) {
  if (!x?.repo || !x?.file) return false;
  const saved = await setCurrent({ repo: x.repo, file: x.file, engine: x.engine || S.current?.engine || 'llama_cpp', ...(!x.revision && x.smart_source_commit ? { smart_source_commit: x.smart_source_commit } : {}), ...(x.revision ? { revision: x.revision } : {}), ...(x.authority ? { source: x.authority } : {}) });
  return saved.ok ? true : null;
}

/** The library a row belongs to, as the backend resolved it; `null` when nothing reliable says which library it is. */
function rowLibrary(x) {
  // The history the row would be checked against is unreadable: what the page shows then are old localStorage records,
  // and neither their library nor the version they produced can be established.
  if (S.historyError) return null;
  // A record the upgrade stamped with the library the backend's own history vouched for.
  if (x?.library_root_resolved) return x.library_root_resolved;
  if (x?.library_root) {
    // A row that names a library is trusted only through a spelling the backend resolved: the history root it came
    // from, or one of the known roots of the storage card.
    if (sameLibrary(x.library_root, S.historyRoot)) return S.historyRootResolved || null;
    const known = (S.settings?.library_roots_info || []).find((r) => sameLibrary(r.path, x.library_root));
    return known?.resolved || null;
  }
  // Only the backend's own per-library history says where a row came from; a legacy record names no library.
  return Array.isArray(S.history) && S.history.some((r) => r.id === x?.id) ? (S.historyRootResolved || null) : null;
}

/** Opens the model of a row in the library, with that row selected (the page reads `S.modelsFocus` once). */
export function historyModel(x) {
  return historyVerdict(x).model;
}

/**
 * The model a row opens, and the catalog key that says why it opens none. Every reason is one the row itself can show:
 * the row stays in the list either way, and never keeps a button that only says "unavailable".
 */
export function historyVerdict(x) {
  if (!x?.repo || !x.file) return { model: null, reason: 'downloads.row_incomplete' };
  // Cross-library protection: a row of another library never opens a model of this one, and a row whose library cannot
  // be established is treated the same way instead of being guessed.
  if (S.historyError) return { model: null, reason: 'downloads.row_history_unreadable' };
  const mine = rowLibrary(x);
  const active = S.settings?.library_root || null;
  if (!mine || !active) return { model: null, reason: 'downloads.row_library_unknown' };
  if (!sameLibrary(mine, active)) return { model: null, reason: 'downloads.row_other_library' };
  // Automatic commits share the mutable main directory. A newer completed
  // transfer can supersede it, whereas explicit commits have their own paths.
  if (!x.revision && S.history?.some(r => r.repo === x.repo && r.file === x.file && !r.revision
    && ['done', 'startup_failed'].includes(r.outcome) && r.ended_ms >= x.ended_ms
    && (r.smart_source_commit || '') !== (x.smart_source_commit || ''))) return { model: null, reason: 'downloads.row_superseded' };
  const matches = S.library.filter(l => l.repo === x.repo && l.files.some(f => f.name === x.file)
    && (x.revision ? l.revision === x.revision : !l.revision && l.id === x.repo + '@main'));
  if (!matches.length) return { model: null, reason: 'downloads.row_missing' };
  if (matches.length > 1) return { model: null, reason: 'downloads.row_ambiguous' };
  return { model: matches[0], reason: null };
}

/** Where a person can look for a row's files by hand: the library the row came from when it is another one, else the
 *  folder of the one model of the library on screen that matches it, else that library itself. */
function locatePath(x, verdict) {
  if (verdict?.reason === 'downloads.row_other_library') {
    const other = rowLibrary(x);
    if (other) return other;
  }
  const same = (S.library || []).filter((l) => l.repo === x?.repo && (l.files || []).some((f) => f.name === x?.file));
  return (same.length === 1 && same[0].path) || S.settings?.library_root || '';
}

function openModel(x) {
  const verdict = historyVerdict(x);
  S.modelsFocus = verdict.model?.id || null;
  if (!verdict.model) { toast(t(verdict.reason), 'info'); return; }
  go('models/downloaded');
}

export const actions = {
  'dl-more'() { D.limit += 20; render(); },
  async 'dl-pause'(b) {
    const row = taskOf(b);
    if (!row || !row.run) return;
    try { await api.downloadPause(row.run.task_id, true); } catch (e) { toast(e.message, 'error'); }
  },
  async 'dl-resume'(b) {
    const row = taskOf(b);
    if (!row || !row.run) return;
    try { await api.downloadPause(row.run.task_id, false); } catch (e) { toast(e.message, 'error'); }
  },
  async 'dl-cancel'(b) {
    const row = taskOf(b);
    if (!row || !row.run) return;
    try { await api.downloadCancel(row.run.task_id); } catch (e) { toast(e.message, 'error'); }
  },
  'dl-details'(b) {
    const row = taskOf(b);
    if (row) drawDetails(row);
  },
  'dl-open-model'(b) {
    const row = taskOf(b);
    if (!row) return;
    openModel(row.kind === 'run' ? row.run.plan : row.rec);
  },
  /** The folder to look in by hand when a row cannot open a model: the row stays, and its files can be found. */
  async 'dl-locate'(b) {
    const row = taskOf(b);
    if (!row) return;
    const x = row.kind === 'run' ? row.run.plan : row.rec;
    const path = locatePath(x, historyVerdict(x));
    if (!path) { toast(t('downloads.locate_failed'), 'error'); return; }
    try { await api.reveal(path); } catch (e) { toast(e.message || t('downloads.locate_failed'), 'error'); }
  },
  async 'dl-retry'(b) {
    const row = taskOf(b);
    if (!row || row.kind !== 'record') return;
    const rec = row.rec;
    const active = duplicateOf(liveDownloads(), rec.repo, rec.file, { ...rec, library_root: S.historyRoot });
    if (active) { jumpToDuplicate(active); return; }
    if (rec.manifest) {
      if (b.disabled) return;
      b.disabled = true;
      try {
        const plan = await api.retryPlan(rec.id);
        const existing = duplicateOf(liveDownloads(), plan.repo, plan.file, plan);
        if (existing) { jumpToDuplicate(existing); return; }
        const start = rec.mode === 'prepare_and_start' && plan.native_download;
        const problem = (start ? start.start_problems : plan.problems)?.[0];
        if (problem) throw new Error(msgText(problem));
        const confirm = start?.start_confirm || plan.confirm;
        if (confirm?.required && !await confirmBig(confirm, {
          diskRows: plan.space && spaceRows(plan.space), title: t('downloads.retry'),
          intro: confirm.reasons?.map(msgText).join(t('prepare.text_2')), ok: t('common.confirm_and_start'),
        })) return;
        await api.run(plan.id, rec.mode, !!confirm?.required);
        await syncDownloads();
      } catch (e) { toast(e.message, 'error'); }
      finally { b.disabled = false; }
      return;
    }
    if (rec.outcome === 'startup_failed') { openModel(rec); return; }
    const picked = await selectRowModel(rec);
    // The record has no model to select (its old fallback): open Prepare. A selection that could not be saved is already
    // worded and the page is on the saved model; retrying that row now would prepare a model the page does not show.
    if (picked === false) { go('prepare'); return; }
    if (picked !== true) return;
    // A retry is a new run through the ordinary prepare page, not a hidden queue entry: the plan is made again from the
    // same selection, the downloader reuses the partial file it kept, and the person sees the sizes again before starting.
    if (!verificationFailed(rec.phase, rec.error)) toast(t('downloads.retry_hint'));
    go('prepare');
  },
  async 'dl-clear-history'() {
    const yes = await confirmDialog({ title: t('downloads.clear_history_title'), body: t('downloads.clear_history_body'), ok: t('downloads.clear_history') });
    if (!yes) return;
    if (S.history !== null) {
      try { await api.clearDownloadHistory(); await syncDownloads(); }
      catch (e) { toast(e.message, 'error'); return; }
    }
    clearRecords();
    D.dup = null;
    render();
    toast(t('downloads.history_cleared'));
  },
  'dl-dup-close'() {
    D.dup = null;
    render();
  },
};
