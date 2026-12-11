// Using a library model (issue #163): choosing which weight file of a multi-file entry to prepare, and switching the
// running model to another one — stop A, wait until the engine really is stopped, then start B, with the progress and
// the failure where the person can see them.
//
// The two dialogs live in index.html (`#dlg-files`, `#dlg-switch`). `SW` is exported so a screen can ask whether a
// switch is running and refuse a second one; the actions are registered in main.js like a screen's own.
import { $, esc, ico, toast, go, fmtGb, openDlg, closeDlg, applyVars, errorBlock, ENGINE_NAME } from './util.js';
import { S, card, realFileName, setCurrent, instanceBusy } from './store.js';
import { api } from './api.js';
import { defaultProfileFor } from './hub.js';
import { fileChoices, firstChoice, defaultFile, weightFiles } from './modelfiles.js';
import { libraryIdentity } from './modelidentity.js';
import { t, th, ta, raw, msgText } from './i18n.js';

/** The switch machine: `idle` | `confirm` | `stopping` | `starting` | `done` | `error`. One at a time. `phase` says
 *  which half a failure belongs to: `stop` (the old model may still be running; nothing was started) or `start` (the
 *  old model is confirmed stopped and the new one failed to load). */
export const SW = { state: 'idle', phase: 'stop', from: null, to: null, sel: null, error: null };
export const switchBusy = () => SW.state === 'stopping' || SW.state === 'starting';

/** The chooser's own state: the entry, the file ticked, and where "use" goes when the model is not running. */
const CH = { lib: null, file: '', then: 'prepare' };

const base = (n) => String(n || '').split('/').pop();
const engineName = (id) => ENGINE_NAME?.[id] || id || '';

/* ---------- choosing the weight file ---------- */

/** Opens the chooser for a library entry with several weight files. `then` is the page "use" goes to (prepare). */
export function openFileChooser(l, { then = 'prepare' } = {}) {
  if (!l) return;
  CH.lib = l;
  CH.then = then;
  CH.file = firstChoice(l, S.hw, S.settings);
  drawChooser();
  openDlg($('#dlg-files'));
}

function chooserHtml() {
  const l = CH.lib;
  if (!l) return '';
  const id = libraryIdentity(l, S.cards.get(l.repo)?.name || '');
  const rows = fileChoices(l, S.hw, S.settings);
  const row = (r) => `<button class="row${r.name === CH.file ? ' sel' : ''}" role="radio" aria-checked="${r.name === CH.file}" data-action="file-choice" data-file="${esc(r.name)}">
      <span class="grow"><span class="t-item mono">${esc(r.name)}</span><span class="t-meta">${esc(r.quant || t('lib.local_file'))} · ${fmtGb(r.size_gb)}</span></span>
      <span class="tail">${r.recommended ? `<span class="badge sage">${ico('check', true)}${t('modeluse.recommended')}</span>` : ''}${r.remembered ? `<span class="badge mist plain">${t('modeluse.remembered')}</span>` : ''}${r.fallback ? `<span class="badge mist plain">${t('modeluse.current_default')}</span>` : ''}</span>
    </button>`;
  return `<div class="in">
    <header class="dm-head"><div class="grow"><p class="t-eyebrow mono">${esc(l.path || l.repo)}</p><h2 class="t-section" id="df-t">${t('modeluse.choose_the_file')}</h2></div><button class="icon-btn" data-action="file-cancel" aria-label="${ta('common.close')}">${ico('close')}</button></header>
    <p class="t-meta">${th('modeluse.this_model_has_files', { name: esc(id.name), n: raw(rows.length) })}</p>
    <div class="file-list" role="radiogroup" aria-label="${ta('modeluse.weight_files')}">${rows.map(row).join('')}</div>
    <p class="t-meta">${t('modeluse.recommended_hint')}</p>
    <div class="foot"><button class="btn btn-ghost" data-action="file-cancel">${t('common.cancel')}</button><button class="btn btn-primary" data-action="file-use" data-file="${esc(CH.file)}">${ico('start', true)}${t('modeluse.use_and_prepare')}</button></div>
  </div>`;
}

function drawChooser() {
  const dlg = $('#dlg-files');
  if (!dlg) return;
  dlg.innerHTML = chooserHtml();
  applyVars(dlg);
}

/* ---------- selecting the model (no engine action) ---------- */

async function remember(l, f) {
  // Only a real choice is remembered: an entry with one weight file has nothing to choose, and writing the settings
  // file for it would be a write nobody asked for.
  if (!l?.id || !f?.name || weightFiles(l).length < 2) return;
  const map = { ...(S.settings?.model_files || {}) };
  if (map[l.id] === f.name) return;
  map[l.id] = f.name;
  try {
    const s = await api.setSettings({ model_files: map });
    if (s && typeof s === 'object') S.settings = { ...S.settings, ...s };
  } catch { /* the choice still applies for this use */ }
}

/** The selection `use` would set for this entry and file: the real file name and the engine, from the card when the
 *  entry carries no commit (a local import), as the model page resolves it. */
async function selectionFor(l, f) {
  if (!l || !f) return null;
  const same = (file) => S.current?.repo === l.repo && S.current?.file === file && (S.current?.revision || null) === (l.revision || null);
  if (l.revision) {
    const remembered = same(f.name) ? S.current.engine : null;
    return { repo: l.repo, file: f.name, engine: l.engine || remembered || 'llama_cpp', revision: l.revision };
  }
  const c = await card(l.repo).catch(() => null);
  const exact = c?.files?.find((x) => x.name === f.name) || c?.files?.find((x) => base(x.name) === base(f.name)) || null;
  const fileName = c && exact ? realFileName(c, exact) : f.name;
  const remembered = same(fileName) ? S.current.engine : null;
  const engine = l.engine || remembered || c?.engine_default || exact?.verdict?.engine || c?.engines?.[0] || 'llama_cpp';
  return { repo: l.repo, file: fileName, engine };
}

/** Whether `sel` is exactly the model the engine has loaded: same repository, file and engine, and the same commit
 *  (`S.current.revision` is the revision the running model was started from). Clicking "use" on that model must not
 *  stop and restart it. An instance that is merely `starting` or `stopping` is not a confirmed running one. */
function alreadyRunning(sel) {
  const i = S.instance || {};
  if (i.state !== 'running' || !sel) return false;
  return i.repo === sel.repo
    && i.file === sel.file
    && i.engine === sel.engine
    && (S.current?.revision || null) === (sel.revision || null);
}

/** Uses one library file: the same selection only navigates (nothing is stopped or started); another model with an
 *  engine loaded asks for the switch first; otherwise it is selected and `then` opens. */
async function useEntry(l, f, then) {
  if (switchBusy()) {
    toast(t('modeluse.switch_running'), 'info');
    return false;
  }
  const sel = await selectionFor(l, f);
  if (!sel) return false;
  if (instanceBusy()) {
    if (alreadyRunning(sel)) {
      // The model is already loaded: "use" means go to it, never a stop and start.
      await remember(l, f);
      if (then) go(then);
      return true;
    }
    openSwitch(l, f, then, sel);
    return true;
  }
  await remember(l, f);
  await setCurrent(sel);
  if (then) go(then);
  return true;
}

/** Uses one file of a library entry: asks about a running model, else selects it and goes to `then`. */
export async function useLibraryEntry(l, file, then = 'prepare') {
  if (!l) return false;
  const f = (file ? (l.files || []).find((x) => x.name === file) : null) || defaultFile(l);
  if (!f) return false;
  return useEntry(l, f, then);
}

/* ---------- switching while a model runs ---------- */

function fromOf() {
  const i = S.instance || {};
  const cur = S.current || {};
  return {
    name: i.name || cur.repo || '',
    file: i.file || cur.file || '',
    engine: i.engine || cur.engine || '',
  };
}

function toOf() {
  const to = SW.to;
  if (!to) return null;
  const c = S.cards.get(to.lib.repo);
  return {
    name: to.lib.name || to.lib.repo,
    file: to.file?.name || '',
    engine: to.lib.engine || c?.engine_default || '',
    quant: to.file?.quant || '',
  };
}

/** The confirmation and the progress of "stop A, load B", in one dialog. */
function openSwitch(l, file, then, sel = null) {
  if (switchBusy()) return;
  SW.state = 'confirm';
  SW.phase = 'stop';
  SW.error = null;
  SW.sel = sel;
  SW.from = fromOf();
  SW.to = { lib: l, file, then: then || 'workspace' };
  drawSwitch();
  openDlg($('#dlg-switch'));
}

function progressText() {
  if (SW.state === 'stopping') return t('modeluse.stopping_a', { name: SW.from?.name || SW.from?.file || '' });
  if (SW.state === 'starting') return t('modeluse.starting_b', { name: SW.to?.lib?.name || SW.to?.file?.name || '' });
  if (SW.state === 'done') return t('modeluse.switched');
  return '';
}

function switchHtml() {
  const from = SW.from, to = toOf();
  if (!from || !to) return '';
  const busy = switchBusy();
  const where = (x) => [x.file ? base(x.file) : '', engineName(x.engine)].filter(Boolean).join(' · ');
  const bar = busy ? `<div class="bar indet" role="progressbar" aria-label="${ta('modeluse.switch_progress')}"><i></i></div>` : '';
  const notice = busy ? `<div class="notice" role="status" aria-live="polite">${ico('loader').replace('class="icon', 'class="icon spin')}<div class="grow"><p class="t-item">${esc(progressText())}</p><p class="t-meta">${t('modeluse.switch_note')}</p>${bar}</div></div>` : '';
  const failed = SW.state === 'error';
  return `<div class="in">
    <header class="dm-head"><div class="grow"><p class="t-eyebrow">${t('modeluse.switch_eyebrow')}</p><h2 class="t-section" id="ds-t">${failed ? t('modeluse.switch_failed_title') : busy ? t('modeluse.switching') : t('modeluse.switch_title')}</h2></div><button class="icon-btn" data-action="switch-cancel" aria-label="${ta('common.close')}" ${busy ? 'aria-disabled="true"' : ''}>${ico('close')}</button></header>
    <div class="stack-sm">
      <ul class="items">
        <li>${ico('stop', true)}<span class="grow"><span class="t-item">${esc(from.name)}</span><span class="t-meta">${esc(where(from))}</span></span><span class="badge mist">${t('modeluse.stop_a')}</span></li>
        <li>${ico('start', true)}<span class="grow"><span class="t-item">${esc(to.name)}</span><span class="t-meta">${esc(where(to))}</span></span><span class="badge sage">${t('modeluse.load_b')}</span></li>
      </ul>
      ${notice}
      ${failed ? errorBlock({ what: t('modeluse.switch_failed_title'), why: SW.error || t('modeluse.start_failed'), next: [] }) : ''}
      <p class="t-meta">${failed ? t(SW.phase === 'stop' ? 'modeluse.a_still_running' : 'modeluse.a_is_stopped') : t('modeluse.one_at_a_time')}</p>
    </div>
    <div class="foot">
      <button class="btn btn-ghost" data-action="switch-cancel" ${busy ? 'aria-disabled="true"' : ''}>${t('common.cancel')}</button>
      ${failed ? `<button class="btn btn-primary" data-action="switch-retry">${ico('restart', true)}${t('modeluse.try_again_b')}</button>` : `<button class="btn btn-primary" data-action="switch-go" ${busy ? 'aria-disabled="true"' : ''}>${ico('start', true)}${t('modeluse.stop_a_load_b')}</button>`}
    </div>
  </div>`;
}

function drawSwitch() {
  const dlg = $('#dlg-switch');
  if (!dlg) return;
  dlg.innerHTML = switchHtml();
  applyVars(dlg);
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** The instance's state now, refreshed from the backend; a failed status call keeps the last known state. */
async function readState() {
  try {
    const r = await api.status();
    if (r?.instance) S.instance = r.instance;
  } catch { /* the last known state stands */ }
  return S.instance?.state || 'stopped';
}

/** Waits for one of `allowed`, polling the instance every 300 ms; returns the last state seen. */
async function waitState(allowed, tries) {
  let state = await readState();
  for (let i = 0; i < tries; i++) {
    if (allowed.includes(state)) return state;
    await sleep(300);
    state = await readState();
  }
  return state;
}

function fail(message) {
  SW.state = 'error';
  SW.error = message || t('modeluse.start_failed');
  drawSwitch();
  toast(SW.error, 'error');
}

async function startOnly() {
  const sel = SW.sel;
  if (!sel) return fail(t('modeluse.cannot_select'));
  SW.state = 'starting';
  SW.error = null;
  drawSwitch();
  const preset = S.settings?.presets?.[sel.repo]?.[sel.file] ?? null;
  const profile = await defaultProfileFor(sel.repo, sel.file, sel.engine, sel.revision).catch(() => null);
  try {
    await api.start(sel.repo, sel.file, sel.engine, preset, profile, sel.revision);
  } catch (e) {
    return fail(e.message);
  }
  // The backend sets "starting" itself; give it a moment to be seen before watching for the end.
  const began = await waitState(['starting', 'running', 'error'], 100);
  if (began === 'error') return fail(S.instance?.message ? msgText(S.instance.message) : null);
  const end = began === 'running' ? 'running' : await waitState(['running', 'error', 'stopped'], 4000);
  if (end !== 'running') return fail(S.instance?.message ? msgText(S.instance.message) : null);
  SW.state = 'done';
  drawSwitch();
  toast(t('modeluse.switched_to', { name: SW.to?.lib?.name || sel.repo }), 'success');
  closeDlg($('#dlg-switch'));
  // The model is running now: Studio is the page that shows it. `then` belongs to the no-switch path (prepare).
  go('workspace');
}

async function stopThenStart() {
  const to = SW.to;
  if (!to) return;
  SW.state = 'stopping';
  SW.phase = 'stop';
  SW.error = null;
  // A target from the confirmation is not yet a selection: only a confirmed stop makes it one, and a failure before
  // that must retry the whole path instead of starting something half-selected.
  SW.sel = null;
  drawSwitch();
  try {
    await remember(to.lib, to.file);
    if (S.instance?.state !== 'stopped') {
      await api.stop();
      const stopped = await waitState(['stopped'], 600);
      if (stopped !== 'stopped') return fail(t('modeluse.stop_timeout'));
    }
    // The old model is confirmed stopped (or was not running): a start failure now belongs to the new one.
    SW.phase = 'start';
    const sel = await selectionFor(to.lib, to.file);
    if (!sel) return fail(t('modeluse.cannot_select'));
    SW.sel = sel;
    await setCurrent(sel);
    await startOnly();
  } catch (e) {
    // A stop that threw leaves the phase at `stop`: the old model may still be running and nothing was started.
    fail(e.message);
  }
}

async function retrySwitch() {
  if (SW.state !== 'error') return;
  // A stop-phase failure (or a start with no selection yet) redoes the whole path: the old model is asked to stop
  // again, then the new one is selected and started. Only a confirmed stop retries the start alone.
  if (SW.phase === 'stop' || !SW.sel) return stopThenStart();
  await startOnly();
}

/* ---------- keyboard ---------- */

/** Arrow keys move between the chooser's files, and Enter/Space take the ticked one where the focus is. */
export function onKey(e) {
  const dlg = $('#dlg-files');
  if (!dlg?.open) return;
  const keys = ['ArrowDown', 'ArrowUp', 'Home', 'End'];
  if (!keys.includes(e.key)) return;
  const rows = [...dlg.querySelectorAll('[data-action="file-choice"]')];
  if (!rows.length) return;
  const at = rows.findIndex((r) => r.dataset.file === CH.file);
  const next = e.key === 'Home' ? 0 : e.key === 'End' ? rows.length - 1 : (at + (e.key === 'ArrowDown' ? 1 : -1) + rows.length) % rows.length;
  e.preventDefault();
  CH.file = rows[next].dataset.file;
  drawChooser();
  $('#dlg-files')?.querySelector(`[data-action="file-choice"][data-file="${CSS.escape(CH.file)}"]`)?.focus();
}

export const actions = {
  'file-choice'(b) {
    CH.file = b.dataset.file;
    drawChooser();
    $('#dlg-files')?.querySelector(`[data-action="file-choice"][data-file="${CSS.escape(CH.file)}"]`)?.focus();
  },
  'file-cancel'() { closeDlg($('#dlg-files')); },
  async 'file-use'() {
    const l = CH.lib, file = CH.file, then = CH.then;
    closeDlg($('#dlg-files'));
    if (!l) return;
    const f = (l.files || []).find((x) => x.name === file) || defaultFile(l);
    if (!f) return;
    await useEntry(l, f, then);
  },
  'switch-go'() { if (SW.state === 'confirm') return stopThenStart(); },
  'switch-cancel'() { if (!switchBusy()) closeDlg($('#dlg-switch')); },
  'switch-retry'() { if (SW.state === 'error') return retrySwitch(); },
};
