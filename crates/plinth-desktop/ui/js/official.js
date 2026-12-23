// The explicit official-folder check of a Basalt release folder (issue #281 follow-up 2), from the Engines page.
//
// A folder the scan lists as "found, not yet usable" is never started, never downloaded for and never imported by the
// page itself. This dialog is the explicit operation: the person names the release (and, optionally, a package already
// on this PC), sees what the check would do - where the checksum comes from, what fetching the package would transfer,
// what is compared and what the next step is - and only then confirms. No engine package is downloaded and nothing is
// imported before that (the release and its checksum may be looked up online), a cancel does nothing, and the backend
// checks the confirmation against what the run would do now.
import { $, esc, ico, openDlg, closeDlg, errorBlock, applyVars } from './util.js';
import { S, notify, refresh } from './store.js';
import { api, listen } from './api.js';
import { t, th, ta, raw, msgText } from './i18n.js';

/** The inputs an offer belongs to. A confirmation is only used for the offer that was made for exactly these. */
const keyOf = (o) => `${o.root}|${(o.release || '').trim()}|${(o.package || '').trim()}`;

/** The task ids of runs that are no longer the one this dialog shows. A late event of one of them is never taken for
 *  the current run's, and such an id is never cancelled again. */
const retired = new Set();

/** The run of `o` is no longer the one shown: remember its id (so nothing of it can reach the next run) and forget it. */
function retire(o) {
  if (o?.task_id) retired.add(o.task_id);
  if (o) o.task_id = null;
}

/** Stops the run this dialog is showing, and only that run. While the id of the run that was just started has not come
 *  back from the backend yet, the stop is remembered and sent as soon as it does: a stale id is never cancelled. */
async function stopCurrent(o) {
  if (!o || o.state !== 'running' || o.importing) return;
  if (!o.task_id) { o.stopWanted = true; return; }
  await api.engineOfficialCancel(o.task_id).catch(() => {});
}

/** The run's events are listened for when the dialog is first opened: nothing here runs before a person asks for it. */
let wired = false;

export function openOfficial(root) {
  if (!wired) { wired = true; listen('official://state', onState); }
  S.official = { root, engine: 'basalt', release: '', package: '', state: 'form', busy: false, offer: null, offerKey: '', error: null, result: null, task_id: null, stopWanted: false, stage: 'lookup', pct: null, importing: false, formError: '' };
  draw();
  $('#official-release')?.focus();
}

function html(o) {
  const head = (title) => `<p class="t-eyebrow">${t('official.eyebrow')}</p><h2 class="t-section" id="do-t">${title}</h2>`;
  if (o.state === 'running') {
    const bar = o.pct != null
      ? `<div class="bar" data-p="${Number(o.pct).toFixed(3)}" role="progressbar" aria-valuenow="${Math.round(o.pct * 100)}" aria-valuemin="0" aria-valuemax="100" aria-label="${ta('official.progress')}"><i></i></div>`
      : `<div class="bar indet" role="progressbar" aria-label="${ta('official.progress')}"><i></i></div>`;
    return `<div class="in">${head(t('official.running_title'))}
      <div class="notice" id="official-run" data-stage="${esc(o.stage)}" role="status" aria-live="polite">${ico('loader').replace('class="icon', 'class="icon spin')}<div class="grow"><p class="t-item">${esc(t(`official.stage.${o.stage}`))}</p>${bar}${o.importing ? `<p class="t-meta">${t('official.import_started')}</p>` : ''}</div></div>
      <div class="foot"><button class="btn btn-ghost" id="official-stop" data-action="official-stop" ${o.importing ? 'aria-disabled="true"' : ''}>${ico('stop', true)}${t('official.stop')}</button></div>
    </div>`;
  }
  if (o.state === 'offer' && o.offer) {
    const f = o.offer;
    return `<div class="in">${head(t('official.offer_title'))}
      <dl class="kv">
        <dt>${t('official.folder')}</dt><dd class="mono">${esc(f.folder)}</dd>
        <dt>${t('official.row_release')}</dt><dd>${esc(f.release)}</dd>
        <dt>${t('official.row_source')}</dt><dd>${esc(t(`official.source.${f.source}`))}</dd>
        <dt>${t('official.row_package')}</dt><dd>${th('official.package_row', { name: f.package.name, size: raw(f.package.size || 0) })}<br><span class="t-meta mono">${esc(f.package.path)}</span></dd>
        <dt>${t('official.row_checksum')}</dt><dd class="mono">${esc(f.package.sha256)}</dd>
        <dt>${t('official.row_answered')}</dt><dd class="mono">${esc(f.metadata_via)}</dd>
        <dt>${t('official.row_traffic')}</dt><dd>${f.download_bytes > 0 ? th('official.traffic_some', { size: raw(f.download_bytes) }) : t('official.traffic_none')}</dd>
      </dl>
      <p class="t-meta">${t('official.compare_note')}</p>
      <p class="t-item" id="official-next">${f.package.ready ? t('official.next_step_ready') : t('official.next_step')}</p>
      <div class="foot"><button class="btn btn-ghost" data-action="official-change">${t('official.change')}</button><button class="btn btn-ghost" data-action="official-close">${t('common.cancel')}</button><button class="btn btn-primary" data-action="official-verify">${ico('verify', true)}${t('official.confirm')}</button></div>
    </div>`;
  }
  if (o.state === 'done' && o.result) {
    const r = o.result;
    // The shared summary stays generic; only the Basalt import adds the Basalt-specific serving/GGUF note.
    const missingKey = (r.imported?.engine || o.engine) === 'basalt' ? 'official.missing_parts_basalt' : 'official.missing_parts';
    return `<div class="in">${head(t('official.done_title'))}
      <p class="t-item" id="official-verified">${esc(msgText(r.verified))}</p>
      <dl class="kv">
        <dt>${t('official.row_release')}</dt><dd>${esc(r.release)}</dd>
        <dt>${t('official.row_files')}</dt><dd>${th('official.files_compared', { files: raw(r.files) })}</dd>
        <dt>${t('official.row_imported')}</dt><dd class="mono">${esc(r.imported?.root || r.folder)}</dd>
      </dl>
      ${(r.missing || []).length ? `<p class="t-meta">${th(missingKey, { list: (r.missing || []).join('; ') })}</p>` : ''}
      ${(r.notes || []).map((n) => `<p class="t-meta">${th('official.note', { text: n })}</p>`).join('')}
      <p class="t-item" id="official-next">${t('official.done_next')}</p>
      <div class="foot"><button class="btn btn-primary" data-action="official-close">${t('official.close')}</button></div>
    </div>`;
  }
  if (o.state === 'failed' || o.state === 'cancelled') {
    return `<div class="in">${head(t('official.title'))}
      ${o.state === 'cancelled' ? `<p class="t-item" id="official-cancelled">${t('official.cancelled')}</p>` : ''}
      ${o.error ? errorBlock(o.error) : ''}
      <p class="t-meta" id="official-next">${t('official.failed_next')}</p>
      <div class="foot"><button class="btn btn-ghost" data-action="official-close">${t('official.close')}</button><button class="btn btn-outline" data-action="official-change">${t('official.try_again')}</button></div>
    </div>`;
  }
  // the form: what to check the folder against
  return `<div class="in">${head(t('official.title'))}
    <p class="t-meta">${t('official.intro')}</p>
    <dl class="kv"><dt>${t('official.folder')}</dt><dd class="mono">${esc(o.root)}</dd></dl>
    <div class="field">
      <label for="official-release">${t('official.release_label')}</label>
      <input class="input mono" id="official-release" value="${esc(o.release)}" placeholder="v0.7.4" autocomplete="off" aria-describedby="official-release-hint" ${o.busy ? 'disabled' : ''}>
      <p class="t-meta" id="official-release-hint">${t('official.release_hint')}</p>
    </div>
    <div class="field">
      <label for="official-package">${t('official.package_label')}</label>
      <div class="input-row">
        <input class="input mono" id="official-package" value="${esc(o.package)}" autocomplete="off" aria-describedby="official-package-hint" ${o.busy ? 'disabled' : ''}>
        <button class="btn btn-outline" data-action="official-pick" ${o.busy ? 'aria-disabled="true"' : ''}>${ico('folder', true)}${t('official.choose_package')}</button>
        ${o.package ? `<button class="btn btn-ghost" data-action="official-clear-package" ${o.busy ? 'aria-disabled="true"' : ''}>${t('official.clear_package')}</button>` : ''}
      </div>
      <p class="t-meta" id="official-package-hint">${t('official.package_hint')}</p>
    </div>
    <p class="t-meta">${t('official.compare_note')}</p>
    ${o.formError ? `<p class="t-item" id="official-form-error" role="alert">${esc(o.formError)}</p>` : ''}
    ${o.error ? errorBlock(o.error) : ''}
    <div class="foot"><button class="btn btn-ghost" data-action="official-close">${t('common.cancel')}</button><button class="btn btn-primary" data-action="official-preview" ${o.busy ? 'aria-disabled="true"' : ''}>${ico('search', true)}${t('official.preview')}</button></div>
  </div>`;
}

/** Draws the dialog. A run in flight marks the dialog busy, so Escape and the backdrop do not dismiss it: stopping is
 *  the explicit button, and a dialog that closed by itself would hide what the run did. While it runs, a progress
 *  redraw must not drop the keyboard out of the dialog: a focus that would fall out of it goes to the Stop button. */
export function draw() {
  const dlg = $('#dlg-official');
  const o = S.official;
  if (!dlg || !o) return;
  const focusId = document.activeElement?.id || '';
  dlg.innerHTML = html(o);
  dlg.dataset.busy = o.state === 'running' ? 'true' : 'false';
  applyVars(dlg);
  openDlg(dlg);
  if (o.state === 'running') {
    if (dlg.contains?.(document.activeElement) !== true) $('#official-stop')?.focus();
  } else if (focusId) $(`#${focusId}`)?.focus();
}

/** The dialog was closed (its own buttons, or the page moved on): a run that is still going is stopped, never left to
 *  import behind a dialog nobody watches. */
function closed() {
  const o = S.official;
  if (o?.state === 'running' && !o.importing) stopCurrent(o);
  S.official = null;
}
document.addEventListener('close', (e) => { if (e.target?.id === 'dlg-official') closed(); });

/** An `official://state` event: the run's stage and bytes, then its result, its refusal or its cancel. */
export function onState(p) {
  const o = S.official;
  if (!o || o.state !== 'running') return;
  const id = p.task_id;
  // a late event of a run this dialog no longer shows is not this run's: it never moves the dialog
  if (id && retired.has(id)) return;
  if (o.task_id && id && id !== o.task_id) return;
  if (id && !o.task_id) o.task_id = id;
  if (p.state === 'running') {
    if (p.stage) o.stage = p.stage;
    if (p.stage === 'import') o.importing = true;
    if (p.pct != null) o.pct = p.pct;
    notify('official');
    return;
  }
  if (p.state === 'done') { o.state = 'done'; o.result = p.result; o.error = null; refresh(['engines']).catch(() => {}); }
  else if (p.state === 'cancelled') { o.state = 'cancelled'; o.error = p.error || null; }
  else { o.state = 'failed'; o.error = p.error || null; }
  notify('official');
}

/** What is typed into the dialog belongs to the state, so a re-render (a refusal, a cancel) keeps it. */
export function onInput(e) {
  const o = S.official;
  if (!o || o.state !== 'form') return;
  if (e.target?.id === 'official-release') o.release = e.target.value;
  if (e.target?.id === 'official-package') o.package = e.target.value;
}

/** Enter in one of the two fields asks for the offer, the same as the button. */
export function onKey(e) {
  const o = S.official;
  if (!o || o.state !== 'form' || e.key !== 'Enter') return;
  if (!['official-release', 'official-package'].includes(e.target?.id)) return;
  e.preventDefault();
  actions['official-preview'](e.target);
}

export const actions = {
  'official-open'(b) { openOfficial(b.dataset.root); },
  async 'official-preview'() {
    const o = S.official;
    if (!o || o.state !== 'form' || o.busy) return;
    const release = (o.release || '').trim(), pkg = (o.package || '').trim();
    if (!release) {
      o.formError = t('official.release_needed');
      draw();
      $('#official-release')?.focus();
      return;
    }
    o.release = release;
    o.package = pkg;
    o.formError = '';
    o.error = null;
    o.busy = true;
    draw();
    try {
      // no engine package is downloaded by this: the backend answers what the check would do (the release and its
      // checksum may be looked up online for it)
      o.offer = await api.engineOfficialOffer('basalt', o.root, release, pkg);
      o.offerKey = keyOf(o);
      o.state = 'offer';
    } catch (e) {
      o.error = e.coded || { what: String(e.message) };
      o.state = 'form';
    }
    o.busy = false;
    draw();
  },
  'official-change'() {
    const o = S.official;
    if (!o || o.state === 'running') return;
    // the next run is a new run: the id of this one is retired, so its late events cannot reach the next one
    retire(o);
    o.stopWanted = false;
    o.stage = 'lookup';
    o.pct = null;
    o.importing = false;
    o.state = 'form';
    o.offer = null;
    o.offerKey = '';
    o.error = null;
    o.result = null;
    draw();
    $('#official-release')?.focus();
  },
  async 'official-verify'() {
    const o = S.official;
    if (!o || o.state !== 'offer' || !o.offer) return;
    if (keyOf(o) !== o.offerKey) {
      // the inputs are not the ones the offer was made for: show the offer again, never run on an old confirmation
      o.state = 'form';
      o.offer = null;
      o.offerKey = '';
      draw();
      return;
    }
    // a new run: nothing of an earlier one belongs to it
    retire(o);
    o.stopWanted = false;
    o.state = 'running';
    o.stage = 'lookup';
    o.pct = null;
    o.importing = false;
    o.error = null;
    o.result = null;
    draw();
    try {
      const r = await api.engineOfficialVerify('basalt', o.root, o.release, o.package, o.offer.confirm);
      if (S.official !== o) {
        // the dialog moved on while the id was on its way: that run is nobody's now, and must not import unseen
        retired.add(r.task_id);
        await api.engineOfficialCancel(r.task_id).catch(() => {});
        return;
      }
      if (o.task_id && o.task_id !== r.task_id) retired.add(o.task_id);
      o.task_id = r.task_id;
      if (o.stopWanted && o.state === 'running' && !o.importing) await api.engineOfficialCancel(o.task_id).catch(() => {});
    } catch (e) {
      if (S.official !== o) return;
      o.state = 'failed';
      o.error = e.coded || { what: String(e.message) };
      draw();
    }
  },
  async 'official-stop'() { await stopCurrent(S.official); },
  async 'official-pick'() {
    const o = S.official;
    if (!o || o.state !== 'form' || o.busy) return;
    const p = await api.pickOfficialPackage().catch(() => null);
    if (!p || S.official !== o) return;
    o.package = p;
    draw();
  },
  'official-clear-package'() {
    const o = S.official;
    if (!o || o.state !== 'form') return;
    o.package = '';
    draw();
    $('#official-package')?.focus();
  },
  'official-close'() {
    // a run in flight keeps its dialog: Escape, the backdrop and this action cannot hide what the run is doing
    if (S.official?.state === 'running') return;
    closeDlg($('#dlg-official'));
  },
};
